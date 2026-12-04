#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;
use std::time::Instant;

use taffy::style::Dimension;

use super::{AnimatedFrom, AnimationEndKind, AnimationSlot, AnimationTrack, App, TransientTrack};
use crate::{
    error::EngineError,
    interaction::{AnimatedValue, AnimationId, AnimationSpec, AnimationTarget, animation as anim},
    math::{LogicalPoint, LogicalPx, px},
    node::{id::NodeId, signal::SignalId},
    paint::{color::Color, style::Style},
    render::motion::{MotionBinding, MotionTable, MotionTrack, MotionValue},
    window::WindowId,
};

fn lerp_point(from: LogicalPoint, to: LogicalPoint, eased: f32) -> LogicalPoint {
    LogicalPoint::new(
        px(anim::curve_lerp(from.x.value(), to.x.value(), eased)),
        px(anim::curve_lerp(from.y.value(), to.y.value(), eased)),
    )
}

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
    let progress = slot.curve.sample(now.saturating_duration_since(slot.start));
    Some(anim::curve_lerp(*from, *to, progress))
}

fn slot_translate_at(slot: &AnimationSlot, now: Instant) -> Option<LogicalPoint> {
    let AnimationTrack::Node { target, from, .. } = &slot.track else {
        return None;
    };
    let (AnimationTarget::Translate(to), AnimatedFrom::Translate(from)) = (target, from) else {
        return None;
    };
    let progress = slot.curve.sample(now.saturating_duration_since(slot.start));
    Some(LogicalPoint::new(
        px(anim::curve_lerp(from.x.value(), to.x.value(), progress)),
        px(anim::curve_lerp(from.y.value(), to.y.value(), progress)),
    ))
}

fn slot_scale_at(slot: &AnimationSlot, now: Instant) -> Option<crate::math::Vec2> {
    let AnimationTrack::Node { target, from, .. } = &slot.track else {
        return None;
    };
    let (AnimationTarget::Scale(to), AnimatedFrom::Scale(from)) = (target, from) else {
        return None;
    };
    let progress = slot.curve.sample(now.saturating_duration_since(slot.start));
    Some(crate::math::Vec2::new(
        crate::render::motion::scale_sample(from.x, to.x, progress),
        crate::render::motion::scale_sample(from.y, to.y, progress),
    ))
}

fn motion_value(window: WindowId, effect: u32) -> Option<f32> {
    let report = crate::render::motion_state::motion_report(window)?;
    report.value_for(effect)
}

fn motion_layer_value(window: WindowId, layer_slot: u32) -> Option<f32> {
    let report = crate::render::motion_state::motion_report(window)?;
    report.layer_value_for(layer_slot)
}

fn motion_scale(window: WindowId, palette_slot: u32) -> Option<[f32; 2]> {
    let report = crate::render::motion_state::motion_report(window)?;
    report.scale_for(palette_slot)
}

fn current_motion_value(app: &App, slot: &AnimationSlot) -> Option<f32> {
    let binding = slot.handoff.as_ref()?;
    match binding {
        MotionBinding::Alpha { effect, .. } => {
            motion_value(slot.window, *effect).or_else(|| slot_value_at(slot, app.clock))
        }
        MotionBinding::LayerAlpha { layer_slot, .. } => {
            motion_layer_value(slot.window, *layer_slot).or_else(|| slot_value_at(slot, app.clock))
        }
        MotionBinding::Translate { .. }
        | MotionBinding::Scale { .. }
        | MotionBinding::LayerTranslate { .. }
        | MotionBinding::LayerScale { .. } => None,
    }
}

fn current_motion_scale(app: &App, slot: &AnimationSlot) -> Option<crate::math::Vec2> {
    let palette_slot = match slot.handoff.as_ref()? {
        MotionBinding::Scale { slot } | MotionBinding::LayerScale { slot } => *slot,
        _ => return None,
    };
    motion_scale(slot.window, palette_slot)
        .map(|value| crate::math::Vec2::new(value[0], value[1]))
        .or_else(|| slot_scale_at(slot, app.clock))
}

fn chunk_base_translate(app: &App, window: WindowId, node: NodeId) -> Option<LogicalPoint> {
    let tree = app.windows.get(&window)?.tree();
    if tree.layer_scale(node).is_some() {
        return Some(LogicalPoint::ZERO);
    }
    tree.chunk_origin(node)?;
    let chunk = tree.chunk_of(node)?;
    let index = tree.chunks.chunk_translate(chunk);
    tree.chains().translate_base_at(index)
}

fn reported_translate(
    app: &App,
    window: WindowId,
    palette_slot: u32,
    base: LogicalPoint,
) -> Option<LogicalPoint> {
    let report = crate::render::motion_state::motion_report(window)?;
    let device = report.translate_for(palette_slot)?;
    let factor = app.windows.get(&window)?.scale().factor();
    if factor <= 0.0 {
        return None;
    }
    Some(LogicalPoint::new(
        px(device[0] / factor - base.x.value()),
        px(device[1] / factor - base.y.value()),
    ))
}

fn current_motion_translate(app: &App, slot: &AnimationSlot, node: NodeId) -> Option<LogicalPoint> {
    let palette_slot = match slot.handoff.as_ref()? {
        MotionBinding::Translate { slot } | MotionBinding::LayerTranslate { slot } => *slot,
        _ => return None,
    };
    let base = chunk_base_translate(app, slot.window, node)?;
    reported_translate(app, slot.window, palette_slot, base)
        .or_else(|| slot_translate_at(slot, app.clock))
}

fn node_handoff_slot(app: &App, window: WindowId, node: NodeId) -> Option<&AnimationSlot> {
    app.animations.iter().find(|slot| {
        slot.window == window
            && slot.handoff.is_some()
            && matches!(&slot.track, AnimationTrack::Node { node: tracked, .. } if *tracked == node)
    })
}

fn motion_visual_opacity(app: &App, window: WindowId, node: NodeId) -> Option<f32> {
    let slot = node_handoff_slot(app, window, node)?;
    current_motion_value(app, slot)
}

fn motion_visual_translate(app: &App, window: WindowId, node: NodeId) -> Option<LogicalPoint> {
    let slot = node_handoff_slot(app, window, node)?;
    current_motion_translate(app, slot, node)
}

fn motion_visual_scale(app: &App, window: WindowId, node: NodeId) -> Option<crate::math::Vec2> {
    let slot = node_handoff_slot(app, window, node)?;
    current_motion_scale(app, slot)
}

fn translate_device(
    app: &App,
    window: WindowId,
    node: NodeId,
    value: LogicalPoint,
) -> Option<[f32; 2]> {
    let base = chunk_base_translate(app, window, node)?;
    let factor = app.windows.get(&window)?.scale().factor();
    Some([
        (base.x.value() + value.x.value()) * factor,
        (base.y.value() + value.y.value()) * factor,
    ])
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
        let AnimationTrack::Node { target, from, node } = &slot.track else {
            continue;
        };
        let value = match (binding, target, from) {
            (
                MotionBinding::Alpha { .. },
                AnimationTarget::Opacity(to),
                AnimatedFrom::Opacity(from),
            )
            | (
                MotionBinding::LayerAlpha { .. },
                AnimationTarget::Opacity(to),
                AnimatedFrom::Opacity(from),
            ) => MotionValue::Scalar {
                from: *from,
                to: *to,
            },
            (
                MotionBinding::Translate { .. },
                AnimationTarget::Translate(to),
                AnimatedFrom::Translate(from),
            )
            | (
                MotionBinding::LayerTranslate { .. },
                AnimationTarget::Translate(to),
                AnimatedFrom::Translate(from),
            ) => {
                let Some(from_device) = translate_device(app, window, *node, *from) else {
                    continue;
                };
                let Some(to_device) = translate_device(app, window, *node, *to) else {
                    continue;
                };
                MotionValue::DevicePair {
                    from: from_device,
                    to: to_device,
                }
            }
            (
                MotionBinding::Scale { .. },
                AnimationTarget::Scale(to),
                AnimatedFrom::Scale(from),
            )
            | (
                MotionBinding::LayerScale { .. },
                AnimationTarget::Scale(to),
                AnimatedFrom::Scale(from),
            ) => MotionValue::ScalePair {
                from: from.to_array(),
                to: to.to_array(),
            },
            _ => continue,
        };
        tracks.push(MotionTrack {
            binding: binding.clone(),
            value,
            start: slot.start,
            curve: slot.curve,
        });
    }
    let generation = app.next_motion_generation;
    app.next_motion_generation = app.next_motion_generation.wrapping_add(1).max(1);
    if let Some(state) = app.windows.get_mut(&window) {
        state.set_motion(std::sync::Arc::new(MotionTable::new(tracks, generation)));
    }
}
pub(crate) fn sync_motion_visual(app: &mut App, window: WindowId) {
    let mut translates: smallvec::SmallVec<[(NodeId, LogicalPoint); 4]> = smallvec::SmallVec::new();
    let mut scales: smallvec::SmallVec<[(NodeId, crate::math::Vec2); 4]> =
        smallvec::SmallVec::new();
    for slot in app.animations.iter() {
        if slot.window != window {
            continue;
        }
        let AnimationTrack::Node { node, target, .. } = &slot.track else {
            continue;
        };
        match target {
            AnimationTarget::Translate(_) => {
                if let Some(value) = current_motion_translate(app, slot, *node) {
                    translates.push((*node, value));
                }
            }
            AnimationTarget::Scale(_) => {
                if let Some(value) = current_motion_scale(app, slot) {
                    scales.push((*node, value));
                }
            }
            _ => {}
        }
    }
    if translates.is_empty() && scales.is_empty() {
        return;
    }
    if let Some(state) = app.windows.get_mut(&window) {
        for (node, value) in translates {
            state.tree_mut().set_animated_translate(node, value);
        }
        for (node, value) in scales {
            state.tree_mut().set_animated_scale(node, value);
        }
    }
}
pub(crate) fn catch_up_handoffs_on_scale_change(app: &mut App, window: WindowId) {
    let stale = app
        .windows
        .get(&window)
        .is_some_and(crate::window::Window::motion_scale_stale);
    if !stale {
        return;
    }
    crate::render::motion_state::clear_motion_report(window);
    let mut dirty = false;
    let slots = std::mem::take(&mut app.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for mut slot in slots {
        if slot.window == window && slot.handoff.is_some() {
            if let Some(binding) = slot.handoff.take() {
                release_layer_alpha_slot(app, window, &binding);
            }
            dirty = true;
            catch_up_handoff(app, &slot);
        }
        keep.push(slot);
    }
    app.animations = keep;
    if dirty {
        sync_motion_table(app, window);
    }
}

fn catch_up_handoff(app: &mut App, slot: &AnimationSlot) {
    let Some(binding) = slot.handoff.clone() else {
        return;
    };
    let AnimationTrack::Node { node, target, .. } = &slot.track else {
        return;
    };
    match target {
        AnimationTarget::Opacity(_) => {
            let Some(value) = current_motion_value(app, slot) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Opacity(value));
        }
        AnimationTarget::Translate(_) => {
            let Some(value) = current_motion_translate(app, slot, *node) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Translate(value));
        }
        AnimationTarget::Scale(_) => {
            let Some(value) = current_motion_scale(app, slot) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Scale(value));
        }
        _ => return,
    }
    sync_motion_table(app, slot.window);
    release_layer_alpha_slot(app, slot.window, &binding);
}

pub(crate) fn sync_compositor_motion(app: &mut App, completed: bool) -> bool {
    if !completed {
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
        let Some(report) = crate::render::motion_state::motion_report(window) else {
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
            if let Some(binding) = slot.handoff.take() {
                release_layer_alpha_slot(app, window, &binding);
            }
            if let AnimationTrack::Node { node, target, .. } = &slot.track {
                match target {
                    AnimationTarget::Opacity(to) => {
                        let _ =
                            apply_node_target(app, window, *node, AnimationTarget::Opacity(*to));
                    }
                    AnimationTarget::Translate(to) => {
                        let _ =
                            apply_node_target(app, window, *node, AnimationTarget::Translate(*to));
                    }
                    AnimationTarget::Scale(to) => {
                        let _ = apply_node_target(app, window, *node, AnimationTarget::Scale(*to));
                    }
                    _ => {}
                }
            }
            finished.push(AnimationId::new(slot.window, slot.id));
        }
        app.animations = keep;
        crate::render::motion_state::clear_motion_report(window);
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
    let mut released: Vec<MotionBinding> = Vec::new();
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
            if let Some(binding) = slot.handoff.take() {
                motion_dirty = true;
                released.push(binding);
            }
            cancelled.push(AnimationId::new(slot.window, slot.id));
            count += 1;
            false
        }
    });
    for binding in &released {
        release_layer_alpha_slot(app, window, binding);
    }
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
    let curve = spec.curve();
    if app.reduce_motion() || curve.duration().is_zero() {
        settle_immediately(app, &track, window, animation);
        return Ok(animation);
    }
    let replaced = take_same_target_slots(app, &track);
    app.animations.push(AnimationSlot {
        id,
        window,
        track,
        start: app.clock,
        curve,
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
    if let AnimationTarget::Scale(value) = target
        && !value.is_uniform()
        && tree.get(node).is_ok_and(|target| {
            matches!(
                target.kind(),
                crate::node::tree::NodeKind::Canvas(_) | crate::node::tree::NodeKind::Geometry(_)
            )
        })
    {
        return Err(EngineError::AnimationTargetInvalid {
            node,
            detail: smol_str::SmolStr::new_static(
                "non-uniform scale needs a composite layer; canvas and geometry nodes stay baked",
            ),
        });
    }
    let from = match target {
        AnimationTarget::Opacity(_) => AnimatedFrom::Opacity(current_opacity(app, window, node)),
        AnimationTarget::Fill(_) => AnimatedFrom::Fill(current_fill(tree, node)),
        AnimationTarget::Translate(_) => {
            AnimatedFrom::Translate(current_translate(app, window, node))
        }
        AnimationTarget::Scale(_) => AnimatedFrom::Scale(current_scale(app, window, node)),
        AnimationTarget::Width(_) | AnimationTarget::Height(_) => {
            AnimatedFrom::Length(current_size(tree, node, target))
        }
        AnimationTarget::Padding(_) => AnimatedFrom::Length(current_padding(tree, node)),
        AnimationTarget::Gap(_) => AnimatedFrom::Length(current_gap(tree, node)),
        AnimationTarget::Rotate(_) | AnimationTarget::Clip(_) => {
            return Err(EngineError::AnimationTargetInvalid {
                node,
                detail: smol_str::SmolStr::new_static(
                    "rotation and clip targets need the P6b-2b transform palette channel",
                ),
            });
        }
    };
    let track = AnimationTrack::Node { node, target, from };
    let id = app.next_animation;
    app.next_animation = app.next_animation.wrapping_add(1);
    let animation = AnimationId::new(window, id);
    let curve = spec.curve();
    if app.reduce_motion() || curve.duration().is_zero() {
        settle_immediately(app, &track, window, animation);
        return Ok(animation);
    }
    let replaced = take_same_target_slots(app, &track);
    app.animations.push(AnimationSlot {
        id,
        window,
        track,
        start: app.clock,
        curve,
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

fn current_translate(app: &App, window: WindowId, node: NodeId) -> LogicalPoint {
    if let Some(value) = motion_visual_translate(app, window, node) {
        return value;
    }
    app.windows
        .get(&window)
        .map_or(LogicalPoint::ZERO, |state| {
            state.tree().animated_translate_at(node.index() as usize)
        })
}

fn current_scale(app: &App, window: WindowId, node: NodeId) -> crate::math::Vec2 {
    if let Some(value) = motion_visual_scale(app, window, node) {
        return value;
    }
    app.windows
        .get(&window)
        .map_or(crate::math::Vec2::ONE, |state| {
            state.tree().animated_scale_at(node.index() as usize)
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
            Some(AnimationTarget::Opacity(anim::curve_lerp(from, to, eased)))
        }
        (AnimationTarget::Translate(to), AnimatedFrom::Translate(from)) => {
            Some(AnimationTarget::Translate(lerp_point(from, to, eased)))
        }
        (AnimationTarget::Scale(to), AnimatedFrom::Scale(from)) => {
            Some(AnimationTarget::Scale(crate::math::Vec2::new(
                crate::render::motion::scale_sample(from.x, to.x, eased),
                crate::render::motion::scale_sample(from.y, to.y, eased),
            )))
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
        AnimationTarget::Translate(value) => {
            let old = tree.animated_translate_at(node.index() as usize);
            if old == value {
                return true;
            }
            if let Some(layer) = tree.layer_scale(node) {
                let scale = tree.chains().palettes().transform_scale(layer.transform);
                tree.set_animated_translate(node, value);
                tree.note_damage(
                    node,
                    layer
                        .composite_box(scale, old)
                        .union(layer.composite_box(scale, value)),
                );
                tree.chains_mut()
                    .set_translate_at(layer.transform.index(), value);
                tree.mark_translate_change(node);
                return true;
            }
            let extent = tree.painted_extent(node).map_or_else(
                || {
                    tree.get(node)
                        .map_or(crate::math::LogicalRect::default(), |target| {
                            target.layout().bounds
                        })
                },
                |extent| extent.layout_bounds(),
            );
            tree.set_animated_translate(node, value);
            tree.note_damage(node, extent.translate(old).union(extent.translate(value)));
            if tree.composite_eligible(node) {
                tree.force_full_paint();
                tree.mark_paint(node);
            } else if tree.chunk_origin(node).is_some() {
                tree.mark_translate_change(node);
            } else {
                tree.mark_paint(node);
            }
            true
        }
        AnimationTarget::Scale(value) => {
            let old = tree.animated_scale_at(node.index() as usize);
            if old == value {
                return true;
            }
            if let Some(layer) = tree.layer_scale(node) {
                if tree
                    .popup_transform(node)
                    .is_some_and(|transform| transform.paint_scale() != 1.0)
                {
                    tree.set_animated_scale(node, value);
                    tree.force_full_paint();
                    tree.mark_paint(node);
                    return true;
                }
                let translate = tree.animated_translate_at(node.index() as usize);
                tree.set_animated_scale(node, value);
                tree.note_damage(
                    node,
                    layer
                        .composite_box(old, translate)
                        .union(layer.composite_box(value, translate)),
                );
                tree.chains_mut()
                    .set_scale_at(layer.transform.index(), value);
                tree.mark_translate_change(node);
                return true;
            }
            let extent = tree.painted_extent(node).map_or_else(
                || {
                    tree.get(node)
                        .map_or(crate::math::LogicalRect::default(), |target| {
                            target.layout().bounds
                        })
                },
                |extent| extent.layout_bounds(),
            );
            tree.set_animated_scale(node, value);
            tree.note_damage(
                node,
                extent
                    .scaled_about_origin(old)
                    .union(extent.scaled_about_origin(value)),
            );
            if !value.is_uniform() || !tree.children(node).is_empty() {
                tree.force_full_paint();
                tree.mark_paint(node);
            } else if tree.chunk_origin(node).is_some() {
                tree.mark_translate_change(node);
            } else {
                tree.mark_paint(node);
            }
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
        AnimationTarget::Rotate(_) | AnimationTarget::Clip(_) => false,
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

#[must_use]
pub(crate) fn needs_service(app: &App, window: WindowId) -> bool {
    animations_running(app, window)
        || app
            .animation_completions
            .iter()
            .any(|event| event.id.window() == window)
        || app
            .windows
            .get(&window)
            .is_some_and(|target| !target.scroll_handoffs().is_empty())
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(crate) fn has_animations(app: &App) -> bool {
    !app.animations.is_empty()
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(crate) fn needs_continuous_frames(app: &App) -> bool {
    has_animations(app)
        || app
            .windows
            .values()
            .any(|window| !window.scroll_handoffs().is_empty())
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
        .is_some_and(crate::window::Window::frames_via_sink);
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
        let curve = slot.curve;
        let elapsed = now.saturating_duration_since(slot.start);
        let eased = curve.sample(elapsed);
        let done = elapsed >= curve.duration();
        let mut alive = true;
        let trackable = match &slot.track {
            AnimationTrack::Node { node, target, .. } => Some((*node, *target)),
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
                            .set_transient(transient.id(), anim::curve_lerp(*from, *to, eased));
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
        if !done
            && compositor
            && let Some((node, target)) = trackable
            && let Some(binding) = handoff_binding(app, window, node, target)
        {
            slot.handoff = Some(binding);
            motion_dirty = true;
            keep.push(slot);
            continue;
        }
        if !done {
            if trackable.is_some() {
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

fn handoff_binding(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    target: AnimationTarget,
) -> Option<MotionBinding> {
    match target {
        AnimationTarget::Opacity(_) => opacity_handoff_binding(app, window, node),
        AnimationTarget::Translate(_) => translate_handoff_binding(app, window, node),
        AnimationTarget::Scale(_) => scale_handoff_binding(app, window, node),
        _ => None,
    }
}

fn opacity_handoff_binding(app: &mut App, window: WindowId, node: NodeId) -> Option<MotionBinding> {
    let state = app.windows.get_mut(&window)?;
    let tree = state.tree_mut();
    let channel = tree.animated_opacity_at(node.index() as usize);
    let chain = tree
        .render_slots
        .get(node.index() as usize)
        .map_or(crate::paint::scene::ChainId::NONE, |slot| slot.chain);
    let layer = tree.chains().chain_effect(chain);
    if tree.chains().effect_is_layer(layer) {
        let binding = tree.chains().motion_binding(layer.index(), channel)?;
        let slot = crate::render::chain::layer_alpha_slot(layer.index());
        tree.chains_mut().set_effect_alpha_slot(layer, slot);
        return Some(binding);
    }
    let chunk = tree.chunk_of(node)?;
    let effect = tree.chunks.chunk_effect(chunk);
    if effect == crate::paint::scene::CHUNK_EFFECT_NONE {
        return None;
    }
    tree.chains().motion_binding(effect, channel)
}

fn release_layer_alpha_slot(app: &mut App, window: WindowId, binding: &MotionBinding) {
    let MotionBinding::LayerAlpha { layer_slot, .. } = binding else {
        return;
    };
    let Some(state) = app.windows.get_mut(&window) else {
        return;
    };
    state
        .tree_mut()
        .chains_mut()
        .clear_layer_alpha_slot(*layer_slot);
}

fn palette_transform_slot(app: &App, window: WindowId, node: NodeId) -> Option<u32> {
    let state = app.windows.get(&window)?;
    let tree = state.tree();
    if !matches!(
        tree.get(node).map(|target| target.kind()),
        Ok(crate::node::tree::NodeKind::Box | crate::node::tree::NodeKind::Image(_))
    ) {
        return None;
    }
    if !tree.children(node).is_empty() {
        return None;
    }
    if tree.chunk_count(node) != 1 {
        return None;
    }
    if tree.popup_transform(node).is_some() {
        return None;
    }
    tree.chunk_origin(node)?;
    let chunk = tree.chunk_of(node)?;
    if tree.chunks.chunk_effect(chunk) != crate::paint::scene::CHUNK_EFFECT_NONE {
        return None;
    }
    crate::render::chain::translate_slot(tree.chunks.chunk_translate(chunk))
}

fn translate_handoff_binding(app: &App, window: WindowId, node: NodeId) -> Option<MotionBinding> {
    if let Some(slot) = palette_transform_slot(app, window, node) {
        return Some(MotionBinding::Translate { slot });
    }
    Some(MotionBinding::LayerTranslate {
        slot: layer_transform_slot(app, window, node)?,
    })
}

fn layer_transform_slot(app: &App, window: WindowId, node: NodeId) -> Option<u32> {
    let state = app.windows.get(&window)?;
    let entry = state.tree().layer_scale(node)?;
    crate::render::chain::translate_slot(entry.transform.index())
}

fn scale_handoff_binding(app: &App, window: WindowId, node: NodeId) -> Option<MotionBinding> {
    if let Some(slot) = palette_transform_slot(app, window, node) {
        return Some(MotionBinding::Scale { slot });
    }
    Some(MotionBinding::LayerScale {
        slot: layer_transform_slot(app, window, node)?,
    })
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
        interaction::{AnimationSpec, AnimationTarget, Easing, Spring},
        math::{LogicalPoint, LogicalRect, LogicalSize, Vec2, px},
        node::builder::NodeBuilder,
        paint::{color::Color, style::PaintSpec, style_builder::StyleBuilder},
        test_support::app::TestApp,
    };

    fn spec() -> AnimationSpec {
        AnimationSpec::Tween {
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
        assert!(
            matches!(            error,            EngineError::AnimationLayoutRequiresOptIn { node: rejected } if rejected == node        )
        );
        let error = app
            .app_mut()
            .animate_layout(window, node, AnimationTarget::Opacity(0.5), spec())
            .expect_err("animate_layout must reject visual targets");
        assert!(
            matches!(            error,            EngineError::AnimationTargetInvalid { node: rejected, .. } if rejected == node        )
        );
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
            AnimationTarget::scale(-1.0),
            AnimationTarget::Scale(crate::math::Vec2::new(-1.0, 2.0)),
            AnimationTarget::scale(f32::NAN),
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
            .animate(window, node, AnimationTarget::Rotate(0.5), spec())
            .expect_err("旋转目标仍必须显式拒绝");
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

    fn animated_translate(app: &TestApp, node: crate::node::id::NodeId) -> LogicalPoint {
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .animated_translate_at(node.index() as usize)
    }

    #[test]
    fn a_spring_animation_overshoots_then_settles_exactly_on_the_target() {
        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        let spring = Spring::new(220.0, 26.0, 1.0).expect("合法 spring");
        let settle = spring.settle_duration();
        let crate::interaction::MotionCurve::Spring {
            spring: coefficients,
            ..
        } = AnimationSpec::spring(spring).curve()
        else {
            panic!("spring 规格必须求值为 spring 曲线");
        };
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(100.0), px(0.0))),
                AnimationSpec::spring(spring),
            )
            .expect("animate");
        assert!(app.app().animations_running(window), "spring 槽必须注册");

        app.app_mut().advance_clock(settle / 4);
        let _ = app.drain().expect("quarter frame");
        let quarter = animated_translate(&app, node).x.value();
        assert!(
            quarter > 0.0 && quarter < 100.0,
            "欠阻尼前段必须在起点与目标之间：{quarter}"
        );

        let peak = Duration::from_secs_f64(std::f64::consts::PI / f64::from(coefficients.b));
        app.app_mut().advance_clock(peak - settle / 4);
        let _ = app.drain().expect("peak frame");
        let overshoot = animated_translate(&app, node).x.value();
        assert!(overshoot > 100.0, "欠阻尼必须越过目标：{overshoot}");
        assert!(app.app().animations_running(window), "越过目标不等于结束");

        app.app_mut().advance_clock(settle);
        let _ = app.drain().expect("settle frame");
        assert_eq!(
            animated_translate(&app, node).x.value(),
            100.0,
            "settle clamp 必须精确落在终值"
        );
        assert!(
            !app.app().animations_running(window),
            "settle 之后动画必须结束"
        );
    }

    fn animated_scale(app: &TestApp, node: crate::node::id::NodeId) -> Vec2 {
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .animated_scale_at(node.index() as usize)
    }

    #[test]
    fn a_non_uniform_tween_scale_on_a_leaf_composites_per_axis() {
        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        let dpr = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio();
        let target = Vec2::new(0.5, 1.5);
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Scale(target),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(100),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let mid_frame = app.drain().expect("mid frame").clone();
        let mid = animated_scale(&app, node);
        assert!(
            (mid.x - 0.75).abs() < 1e-6 && (mid.y - 1.25).abs() < 1e-6,
            "非均匀 tween 必须逐轴插值：{mid:?}"
        );
        assert!(
            mid_frame.stats.painted_chunks > 0,
            "首次非均匀缩放帧必须重建内容一次（建层）"
        );
        let tree = app.app().window(window).expect("window").tree();
        let slot = tree
            .layer_scale(node)
            .expect("非均匀缩放的叶子必须强制层合成");
        let bounds = tree.get(node).expect("node").layout().bounds;
        let layer = tree
            .layers()
            .ops()
            .iter()
            .find(|layer| layer.transform == slot.transform)
            .expect("合成层");
        assert_eq!(
            layer.pivot,
            [bounds.origin.x.value(), bounds.origin.y.value()],
            "叶子非均匀缩放枢轴 = 布局原点"
        );
        assert_eq!(
            tree.chains().palettes().transform_scale(slot.transform),
            mid,
            "层调色板必须逐轴携带 tween 中段值"
        );
        assert_eq!(
            layer.target,
            crate::render::layer::LayerTarget::bucket(bounds, dpr),
            "层 target 是 1:1 内容桶（与缩放无关）"
        );
        assert!(
            app.probe()
                .hit(LogicalPoint::new(px(15.0), px(40.0)))
                .is_some_and(|hit| hit.node == node),
            "非均匀缩放后的视觉区域必须可命中"
        );
        assert_ne!(
            app.probe()
                .hit(LogicalPoint::new(px(35.0), px(15.0)))
                .map(|hit| hit.node),
            Some(node),
            "旧布局位置（x 收窄后视觉之外）不得命中"
        );

        app.app_mut().advance_clock(Duration::from_millis(25));
        let palette_frame = app.drain().expect("palette frame").clone();
        assert_eq!(
            palette_frame.stats.painted_chunks, 0,
            "非均匀缩放后续帧只改层调色板（零重发射）"
        );
        let advanced = animated_scale(&app, node);
        assert!(advanced.x < mid.x && advanced.y > mid.y, "曲线必须继续推进");
        assert_eq!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .chains()
                .palettes()
                .transform_scale(slot.transform),
            advanced,
            "层调色板与 UI 权威值同源"
        );

        app.app_mut().advance_clock(Duration::from_millis(100));
        let _ = app.drain().expect("end frame");
        assert_eq!(animated_scale(&app, node), target, "终值必须精确落位");
        assert!(!app.app().animations_running(window), "结束后动画必须停止");
    }

    fn group_with_child(app: &mut TestApp) -> crate::node::id::NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let group = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(80.0), px(80.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("group");
        let _ = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(10.0))
                    .top(px(10.0))
                    .size(px(20.0), px(20.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("child");
        let _ = app.drain().expect("warm frame");
        group
    }

    #[test]
    fn a_non_uniform_spring_scale_on_a_group_overshoots_per_axis_and_settles() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let group = group_with_child(&mut app);
        let spring = Spring::new(220.0, 26.0, 1.0).expect("合法 spring");
        let settle = spring.settle_duration();
        let target = Vec2::new(1.5, 0.5);
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Scale(target),
                AnimationSpec::spring(spring),
            )
            .expect("spring scale");

        app.app_mut().advance_clock(settle / 4);
        let quarter_frame = app.drain().expect("quarter frame").clone();
        let quarter = animated_scale(&app, group);
        assert!(
            quarter.x > 1.0 && quarter.x < 1.5,
            "sx 必须从 1 向 1.5 单调推进：{quarter:?}"
        );
        assert!(
            quarter.y < 1.0 && quarter.y > 0.5,
            "sy 必须从 1 向 0.5 单调推进：{quarter:?}"
        );
        assert!(
            quarter_frame.stats.painted_chunks > 0,
            "首个 spring 帧必须一次性建层"
        );
        let tree = app.app().window(window).expect("window").tree();
        let slot = tree.layer_scale(group).expect("组必须走层合成");
        assert_eq!(
            tree.chains().palettes().transform_scale(slot.transform),
            quarter
        );
        let child_chunk = tree
            .layers()
            .ops()
            .iter()
            .find(|layer| layer.transform == slot.transform)
            .and_then(|layer| layer.content.first())
            .map(|content| content.chunk)
            .expect("层内容必须包含子 chunk");
        let payload = std::sync::Arc::as_ptr(&tree.chunks.get(child_chunk).expect("chunk").payload);

        app.app_mut().advance_clock(Duration::from_millis(16));
        let palette_frame = app.drain().expect("palette frame").clone();
        assert_eq!(
            palette_frame.stats.painted_chunks, 0,
            "spring 中段必须零重发射（只改层调色板）"
        );
        let tree = app.app().window(window).expect("window").tree();
        assert_eq!(
            std::sync::Arc::as_ptr(&tree.chunks.get(child_chunk).expect("chunk").payload),
            payload,
            "层内容 chunk 不得重建"
        );

        app.app_mut().advance_clock(settle);
        let _ = app.drain().expect("settle frame");
        assert_eq!(animated_scale(&app, group), target, "spring 必须精确收敛");
        assert!(
            !app.app().animations_running(window),
            "settle 后动画必须结束"
        );
        let tree = app.app().window(window).expect("window").tree();
        let slot = tree.layer_scale(group).expect("层保留到下一次全量帧");
        assert_eq!(
            tree.chains().palettes().transform_scale(slot.transform),
            target,
            "收敛后层调色板停在终值"
        );
    }

    #[test]
    fn a_spring_scale_toward_zero_never_applies_a_negative_scale() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let group = group_with_child(&mut app);
        let spring = Spring::new(220.0, 10.0, 1.0).expect("合法 spring");
        let settle = spring.settle_duration();
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Scale(Vec2::ZERO),
                AnimationSpec::spring(spring),
            )
            .expect("spring scale");
        let steps = 24u32;
        for step in 1..=steps {
            app.app_mut().advance_clock(settle / steps);
            let _ = app.drain().expect("spring frame");
            let scale = animated_scale(&app, group);
            assert!(
                scale.x >= 0.0 && scale.y >= 0.0,
                "spring 过冲帧不得把负 scale 施加到节点：step={step} {scale:?}"
            );
            let tree = app.app().window(window).expect("window").tree();
            let slot = tree.layer_scale(group).expect("组必须走层合成");
            let palette = tree.chains().palettes().transform_scale(slot.transform);
            assert!(
                palette.x >= 0.0 && palette.y >= 0.0,
                "层调色板不得携带负 scale：step={step} {palette:?}"
            );
        }
        app.app_mut().advance_clock(settle);
        let _ = app.drain().expect("settle frame");
        assert_eq!(
            animated_scale(&app, group),
            Vec2::ZERO,
            "spring 必须精确收敛到 0"
        );
        assert!(
            !app.app().animations_running(window),
            "settle 之后动画必须结束"
        );
    }

    #[test]
    fn a_non_uniform_scale_on_a_canvas_node_is_rejected() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::canvas(crate::paint::canvas::Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(20.0),
            px(20.0),
        )))
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size(px(20.0), px(20.0))
                .build(),
        )
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("canvas");
        let _ = app.drain().expect("warm frame");
        let error = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Scale(Vec2::new(0.5, 1.5)),
                spec(),
            )
            .expect_err("Canvas 逐图元烘焙路径不支持非均匀 scale");
        assert!(
            matches!(error, EngineError::AnimationTargetInvalid { node: rejected, .. } if rejected == node)
        );
        app.app_mut()
            .animate(window, node, AnimationTarget::scale(2.0), spec())
            .expect("均匀 scale 仍必须被接受");
    }

    #[test]
    fn a_bound_reduce_motion_signal_is_the_single_source_of_the_engine_flag() {
        let (mut app, _node) = app_with_styled_box();
        let signal = app.app_mut().signal(false);
        app.app_mut().bind_reduce_motion(signal);
        assert!(!app.app().reduce_motion(), "绑定初值来自信号");

        assert!(app.app_mut().write(&signal, true));
        assert!(
            app.app().reduce_motion(),
            "应用层写信号必须立即驱动引擎 reduce_motion"
        );

        app.app_mut().set_reduce_motion(false);
        assert!(!app.app().reduce_motion());
        assert!(
            !*app.app().read(&signal),
            "set_reduce_motion 必须写回绑定的信号"
        );
    }

    #[test]
    fn reduce_motion_settles_spring_and_tween_animations_immediately() {
        use std::{cell::Cell, rc::Rc};

        let (mut app, node) = app_with_styled_box();
        let window = app.window_id();
        app.app_mut().set_reduce_motion(true);
        assert!(app.app().reduce_motion());
        let completions = Rc::new(Cell::new(0u32));
        let observed = Rc::clone(&completions);
        app.app_mut()
            .on_animation_complete(move |_, _| observed.set(observed.get() + 1));

        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(100.0), px(0.0))),
                AnimationSpec::spring(Spring::new(220.0, 26.0, 1.0).expect("合法 spring")),
            )
            .expect("spring animate");
        assert!(
            !app.app().animations_running(window),
            "reduce_motion 必须跳过活动动画槽"
        );
        assert_eq!(
            animated_translate(&app, node).x.value(),
            100.0,
            "reduce_motion 必须直接落终值"
        );
        let _ = app.drain().expect("frame");
        assert_eq!(completions.get(), 1, "Finished 只派发一次");

        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(0.0), px(0.0))),
                AnimationSpec::tween(Duration::from_millis(400), Easing::Linear),
            )
            .expect("tween animate");
        assert!(
            !app.app().animations_running(window),
            "reduce_motion 对 tween 同样直接落终值"
        );
        assert_eq!(animated_translate(&app, node).x.value(), 0.0);

        app.app_mut().set_reduce_motion(false);
        assert!(!app.app().reduce_motion());
    }
}

#[cfg(all(test, feature = "hud"))]
mod tests {
    use std::time::Duration;

    use super::{has_animations, needs_continuous_frames};
    use crate::{
        app::App,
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
            AnimationSpec::Tween {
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
        time::Duration,
    };

    use super::{AnimatedFrom, AnimationTrack};
    use crate::{
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{LogicalPoint, LogicalRect, Vec2, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            color::Color, scene::CHUNK_EFFECT_NONE, style::PaintSpec, style_builder::StyleBuilder,
        },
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
        last_index: AtomicUsize,
        alphas: Mutex<Vec<f32>>,
        palette: Mutex<Option<Arc<Palettes>>>,
        chunked: Mutex<Option<FrameRequest>>,
        surface: Mutex<Option<((u32, u32), f32)>>,
        bounds_reliable: Mutex<Option<bool>>,
    }

    impl MotionSink {
        fn frames(&self) -> usize {
            self.frames.load(Ordering::Acquire)
        }

        fn consumed(&self, index: u32) -> bool {
            self.last_index.load(Ordering::Acquire) >= index as usize
        }

        fn bounds_reliable(&self) -> Option<bool> {
            *self
                .bounds_reliable
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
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

        fn has_chunked(&self) -> bool {
            self.chunked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
        }

        fn snapshot(&self) -> Option<(FrameRequest, Arc<Palettes>)> {
            let mut chunked = self.chunked.lock().unwrap_or_else(PoisonError::into_inner);
            let palette = self.palette.lock().unwrap_or_else(PoisonError::into_inner);
            let mut request = chunked.take()?;
            let palette = palette.clone()?;
            request.payload.set_palette(Some(Arc::clone(&palette)));
            Some((request, palette))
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
            self.last_index
                .store(request.index.get() as usize, Ordering::Release);
            *self
                .bounds_reliable
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(request.payload.bounds_reliable());
            if !request.payload.chunks().is_empty() {
                *self.chunked.lock().unwrap_or_else(PoisonError::into_inner) = Some(request);
            }
            self.frames.fetch_add(1, Ordering::AcqRel);
            true
        }
    }

    fn pump_frame(app: &mut TestApp) {
        let window = app.window_id();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .pump_motion_frame();
    }

    fn wait_frames(app: &mut TestApp, mut predicate: impl FnMut() -> bool) -> bool {
        let window = app.window_id();
        let virtual_ms = app
            .app()
            .animations
            .iter()
            .filter(|slot| slot.window == window)
            .map(|slot| slot.curve.duration().as_millis())
            .max()
            .unwrap_or(0);
        let steps = usize::try_from(virtual_ms / 2 + 400).unwrap_or(usize::MAX);
        for _ in 0..steps {
            if predicate() {
                return true;
            }
            pump_frame(app);
        }
        predicate()
    }

    fn has_handoff(app: &TestApp) -> bool {
        app.app()
            .animations
            .iter()
            .any(|slot| slot.handoff.is_some())
    }

    fn setup() -> (TestApp, NodeId, Arc<MotionSink>) {
        setup_at(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
    }

    fn setup_at(bounds: LogicalRect) -> (TestApp, NodeId, Arc<MotionSink>) {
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
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(bounds)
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
        let spec = AnimationSpec::Tween {
            duration: Duration::from_millis(millis),
            easing: Easing::Linear,
        };
        animate_opacity_spec(app, node, to, spec);
    }

    fn animate_opacity_spec(app: &mut TestApp, node: NodeId, to: f32, spec: AnimationSpec) {
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Opacity(to), spec)
            .expect("animate");
    }

    fn drive_until_handoff(app: &mut TestApp) -> bool {
        let window = app.window_id();
        for _ in 0..12 {
            app.app_mut().advance_clock(Duration::from_millis(16));
            let _ = app.app_mut().frame(window).expect("window");
            if has_handoff(app) {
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
            wait_frames(&mut app, || sink.frames() >= frames_at_handoff + 3),
            "合成线程必须按 120 Hz 固定间隔轮询出帧（8.33 ms，与 vsync 解耦）（{} -> {}）",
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
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "动画必须收敛到完成"
        );
        let report = crate::render::motion_state::motion_report(window).expect("report");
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
    fn the_frame_tick_pump_converges_a_compositor_handoff() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, _sink) = setup();
        let window = app.window_id();
        animate_opacity(&mut app, node, 0.25, 80);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "合成器必须收敛到完成"
        );
        let effect = effect_of(&app, node);
        let completed = Rc::new(Cell::new(0u32));
        let observed = Rc::clone(&completed);
        app.app_mut().on_animation_complete(move |_, _| {
            observed.set(observed.get() + 1);
        });
        let report = app.app_mut().frame_tick().expect("pump tick");
        assert_eq!(
            report.built, 1,
            "交棒收敛必须由 frame_tick 泵出提交帧（不能只按窗口脏位过滤候选）"
        );
        assert_eq!(completed.get(), 1, "完成事件必须派发一次");
        assert!(
            !app.app().animations_running(window),
            "收敛后不得残留动画槽"
        );
        let tree = app.app().window(window).expect("window").tree();
        assert!(
            (tree.chains().palettes().alpha(effect) - 0.25).abs() < 1e-4,
            "收敛后权威调色板必须停在终值：{}",
            tree.chains().palettes().alpha(effect)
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
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .and_then(|report| report.value_for(effect))
            .is_some_and(|value| value < 0.95)),
            "合成器必须先报告一个中间视觉值"
        );
        let reported = crate::render::motion_state::motion_report(window)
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
            "中断必须从合成器报告的当前视觉值起算（from={from:?}, reported={reported:?}）"
        );
    }

    fn spring_spec(stiffness: f32, damping: f32, mass: f32) -> AnimationSpec {
        AnimationSpec::spring(
            crate::interaction::Spring::new(stiffness, damping, mass).expect("合法 spring 参数"),
        )
    }

    #[test]
    fn a_spring_handoff_keeps_the_ui_idle_and_converges_to_the_settle_value() {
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
        animate_opacity_spec(&mut app, node, 0.25, spring_spec(220.0, 26.0, 1.0));
        assert!(
            drive_until_handoff(&mut app),
            "spring opacity 轨道必须交给合成器求值"
        );
        let effect = effect_of(&app, node);
        assert_ne!(effect, CHUNK_EFFECT_NONE, "交棒前必须已经建立调色板组");
        let frames_at_handoff = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "spring 交棒之后 UI 帧必须是空闲：{outcome:?}"
        );
        app.app_mut().run_frame_hook();
        assert_eq!(
            hook_calls.get(),
            hook_before,
            "spring 动画期间 hook 调用必须为 0"
        );
        assert!(
            wait_frames(&mut app, || sink.frames() >= frames_at_handoff + 3),
            "合成线程必须继续出帧（{} -> {}）",
            frames_at_handoff,
            sink.frames()
        );
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "spring 必须收敛（settle clamp）"
        );
        let report = crate::render::motion_state::motion_report(window).expect("report");
        assert_eq!(
            report.value_for(effect),
            Some(0.25),
            "报告终值必须是 settle 终值"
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
    fn interrupting_a_spring_track_starts_from_the_reported_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, _sink) = setup();
        let window = app.window_id();
        animate_opacity_spec(&mut app, node, 0.1, spring_spec(220.0, 26.0, 1.0));
        assert!(drive_until_handoff(&mut app), "spring 必须交棒");
        let effect = effect_of(&app, node);
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .and_then(|report| report.value_for(effect))
            .is_some_and(|value| value < 0.95)),
            "合成器必须先报告一个中间视觉值"
        );
        let reported = crate::render::motion_state::motion_report(window)
            .and_then(|report| report.value_for(effect))
            .expect("report");
        animate_opacity_spec(&mut app, node, 1.0, spring_spec(220.0, 26.0, 1.0));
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
        let from = replacement.expect("new spring slot");
        assert!(
            (from - reported).abs() < 1e-4,
            "spring 中断必须从合成器报告的当前视觉值起算（from={from}, reported={reported}）"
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
                AnimationSpec::Tween {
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
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "动画必须收敛"
        );
        let (base, _palette) = sink.snapshot().expect("必须有一帧携带节点 chunk");
        let surface = sink.surface();
        let payload = base.payload;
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
    fn styled_box(tree: &mut crate::node::tree::NodeTree, root: NodeId) -> NodeId {
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("node")
    }

    fn styled_setup(
        style_alpha: Option<f32>,
        popup_alpha: Option<f32>,
    ) -> (TestApp, NodeId, Arc<MotionSink>) {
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
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let node = styled_box(tree, root);
        if let Some(alpha) = style_alpha {
            assert!(tree.set_style_patch(
                node,
                crate::paint::style::StylePatch {
                    opacity: Some(alpha),
                    ..crate::paint::style::StylePatch::default()
                }
            ));
        }
        if let Some(alpha) = popup_alpha {
            tree.set_popup_transform(
                node,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: alpha,
                    scale: 1.0,
                    pivot: LogicalPoint::new(px(20.0), px(20.0)),
                    blocked: false,
                }),
            );
        }
        let _ = app.drain().expect("warm frame");
        (app, node, sink)
    }

    fn styled_reference_pixels(
        opacity: f32,
        style_alpha: Option<f32>,
        popup_alpha: Option<f32>,
    ) -> crate::test_support::snapshot::SnapshotImage {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let node = styled_box(tree, root);
        if let Some(alpha) = style_alpha {
            assert!(tree.set_style_patch(
                node,
                crate::paint::style::StylePatch {
                    opacity: Some(alpha),
                    ..crate::paint::style::StylePatch::default()
                }
            ));
        }
        if let Some(alpha) = popup_alpha {
            tree.set_popup_transform(
                node,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: alpha,
                    scale: 1.0,
                    pivot: LogicalPoint::new(px(20.0), px(20.0)),
                    blocked: false,
                }),
            );
        }
        let _ = app.drain().expect("warm reference frame");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Opacity(opacity),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("settle reference opacity");
        let _ = app.drain().expect("reference frame");
        let view = app.app().window(window).expect("window");
        let surface = view.physical_surface();
        let scale = view.device_pixel_ratio();
        crate::test_support::pixels::render_offscreen(app.app(), view, surface, scale, &[])
            .expect("render reference")
    }

    fn assert_handoff_pixels_match_reference(
        app: &mut TestApp,
        node: NodeId,
        sink: &Arc<MotionSink>,
        expected_alpha: f32,
        style_alpha: Option<f32>,
        popup_alpha: Option<f32>,
    ) {
        let window = app.window_id();
        assert!(drive_until_handoff(app), "必须交棒");
        assert!(
            wait_frames(app, || crate::render::motion_state::motion_report(window)
                .is_some_and(|report| report.done)),
            "动画必须收敛"
        );
        let effect = effect_of(app, node);
        assert_ne!(effect, CHUNK_EFFECT_NONE, "必须已建立调色板组");
        let (base, palette) = sink.snapshot().expect("必须有一帧携带节点 chunk");
        let surface = sink.surface();
        let alpha = palette.alphas()[effect as usize];
        assert!(
            (alpha - expected_alpha).abs() < 1e-4,
            "合成器终值调色板 α 必须保留样式/弹层基础 α（期望 {expected_alpha}，实际 {alpha}）"
        );
        let payload = base.payload;
        let motion_pixels =
            crate::test_support::pixels::render_payload(app.app(), surface, &payload)
                .expect("render compositor frame");
        let reference_pixels = styled_reference_pixels(0.25, style_alpha, popup_alpha);
        assert_eq!(
            motion_pixels.width, reference_pixels.width,
            "回读尺寸必须一致"
        );
        let diff =
            crate::test_support::pixels::compare_pixels(&motion_pixels, &reference_pixels, &[]);
        assert!(
            diff.span <= 1,
            "合成器求值帧与 UI 权威值帧必须逐像素一致（≤1 LSB，Δ={} @ {:?}）",
            diff.span,
            diff.at
        );
    }

    #[test]
    fn compositor_opacity_pixels_keep_a_style_alpha_base() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = styled_setup(Some(0.5), None);
        animate_opacity(&mut app, node, 0.25, 400);
        assert_handoff_pixels_match_reference(&mut app, node, &sink, 0.125, Some(0.5), None);
    }

    #[test]
    fn compositor_opacity_pixels_keep_a_popup_alpha_base_during_a_fade() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = styled_setup(None, Some(0.5));
        animate_opacity(&mut app, node, 0.25, 400);
        assert_handoff_pixels_match_reference(&mut app, node, &sink, 0.125, None, Some(0.5));
    }

    fn nested_tree(app: &mut TestApp) -> (NodeId, NodeId) {
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let parent = NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .size(px(60.0), px(60.0))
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
            .expect("parent");
        let child = NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .top(px(10.0))
                    .left(px(10.0))
                    .size(px(30.0), px(30.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::from_rgba8([0xF0, 0x30, 0x30, 0xFF]),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                parent,
            )
            .expect("child");
        (parent, child)
    }

    fn nested_setup() -> (TestApp, NodeId, NodeId, Arc<MotionSink>) {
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
            .attach_frame_sink(sink.clone());
        let (parent, child) = nested_tree(&mut app);
        let _ = app.drain().expect("warm frame");
        (app, parent, child, sink)
    }

    #[test]
    fn nested_parent_child_opacity_pixels_match_the_ui_authoritative_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, parent, child, sink) = nested_setup();
        animate_opacity(&mut app, parent, 0.4, 400);
        animate_opacity(&mut app, child, 0.4, 400);
        assert!(drive_until_handoff(&mut app), "父子同时动画必须都交棒");
        let parent_effect = effect_of(&app, parent);
        let child_effect = effect_of(&app, child);
        assert_ne!(parent_effect, CHUNK_EFFECT_NONE, "外层组必须有调色板槽位");
        assert_ne!(child_effect, CHUNK_EFFECT_NONE, "内层组必须有调色板槽位");
        assert!(
            wait_frames(&mut app, || sink
                .alphas()
                .iter()
                .any(|alpha| *alpha < 0.75 && *alpha > 0.45)),
            "必须出现中段 α 的合成器帧：{:?}",
            sink.alphas()
        );
        let (base, palette) = sink.snapshot().expect("必须有一帧携带节点 chunk");
        let surface = sink.surface();
        let parent_local = palette.effects()[parent_effect as usize].local;
        let child_local = palette.effects()[child_effect as usize].local;
        assert!(
            (0.4..0.75).contains(&parent_local),
            "外层中段 local：{parent_local}"
        );
        assert!(
            (0.4..0.75).contains(&child_local),
            "内层中段 local：{child_local}"
        );
        let payload = base.payload;
        let motion_pixels =
            crate::test_support::pixels::render_payload(app.app(), surface, &payload)
                .expect("render nested compositor frame");

        let mut reference = TestApp::new();
        let reference_window = reference.window_id();
        reference
            .app_mut()
            .window_mut(reference_window)
            .expect("reference window")
            .enable_offscreen_renderer()
            .expect("reference offscreen renderer");
        let (reference_parent, reference_child) = nested_tree(&mut reference);
        let _ = reference.drain().expect("warm reference frame");
        for (node, local) in [
            (reference_parent, parent_local),
            (reference_child, child_local),
        ] {
            reference
                .app_mut()
                .animate(
                    reference_window,
                    node,
                    AnimationTarget::Opacity(local),
                    AnimationSpec::Tween {
                        duration: Duration::ZERO,
                        easing: Easing::Linear,
                    },
                )
                .expect("settle nested opacity");
        }
        let _ = reference.drain().expect("reference frame");
        let view = reference
            .app()
            .window(reference_window)
            .expect("reference window");
        let reference_surface = view.physical_surface();
        let scale = view.device_pixel_ratio();
        assert_eq!(
            surface, reference_surface,
            "两侧渲染面必须一致才能做像素 A/B"
        );
        let reference_pixels = crate::test_support::pixels::render_offscreen(
            reference.app(),
            view,
            surface,
            scale,
            &[],
        )
        .expect("render nested reference");
        let diff =
            crate::test_support::pixels::compare_pixels(&motion_pixels, &reference_pixels, &[]);
        assert!(
            diff.span <= 1,
            "父子同时动画的合成器求值帧必须与 UI 权威值帧逐像素一致（≤1 LSB，Δ={} @ {:?}）",
            diff.span,
            diff.at
        );
    }

    fn translate_slot_of(app: &TestApp, node: NodeId) -> u32 {
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        crate::render::chain::translate_slot(tree.chunks.chunk_translate(chunk)).expect("slot")
    }
    fn visual_translate(app: &TestApp, node: NodeId) -> crate::math::LogicalPoint {
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .animated_translate_at(node.index() as usize)
    }
    fn animate_translate(
        app: &mut TestApp,
        node: NodeId,
        to: crate::math::LogicalPoint,
        millis: u64,
    ) {
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(to),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(millis),
                    easing: Easing::Linear,
                },
            )
            .expect("animate translate");
    }
    fn reference_translated_pixels(
        offset: crate::math::LogicalPoint,
    ) -> crate::test_support::snapshot::SnapshotImage {
        let mut app = TestApp::new();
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
                AnimationTarget::Translate(offset),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("settle translate");
        let _ = app.drain().expect("reference frame");
        let view = app.app().window(window).expect("window");
        let surface = view.physical_surface();
        let scale = view.device_pixel_ratio();
        crate::test_support::pixels::render_offscreen(app.app(), view, surface, scale, &[])
            .expect("render reference")
    }
    #[test]
    fn the_compositor_evaluates_translate_tracks_and_the_ui_goes_idle() {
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
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(120.0), px(0.0)),
            2000,
        );
        assert!(
            drive_until_handoff(&mut app),
            "translate 轨道必须交给合成器求值"
        );
        let slot = translate_slot_of(&app, node);
        let ui_palette_at_handoff = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .chains()
            .palettes()
            .slot_translate(slot);
        assert!(
            ui_palette_at_handoff[0].abs() < 4.0,
            "交棒时 UI 权威调色板只应停在最早的一两个像素上：{ui_palette_at_handoff:?}"
        );
        let frames_at_handoff = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "交棒之后 UI 帧必须是空闲：{outcome:?}"
        );
        app.app_mut().run_frame_hook();
        assert_eq!(hook_calls.get(), hook_before, "动画期间 hook 调用必须为 0");
        assert!(
            wait_frames(&mut app, || sink.frames() >= frames_at_handoff + 3),
            "合成线程必须按 120 Hz 固定间隔轮询出帧（8.33 ms，与 vsync 解耦）（{} -> {}）",
            frames_at_handoff,
            sink.frames()
        );
        let advanced = sink.palette().expect("动画面必须带调色板");
        let device = advanced.slot_translate(slot);
        assert!(
            device[0] > 0.0 && device[0] < 120.0,
            "调色板槽位必须沿曲线推进（实际 {device:?}）"
        );
        assert_eq!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .chains()
                .palettes()
                .slot_translate(slot),
            ui_palette_at_handoff,
            "交棒期间 UI 权威调色板必须冻结（视觉推进全部由合成器完成）"
        );
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "动画必须收敛到完成"
        );
        let report = crate::render::motion_state::motion_report(window).expect("report");
        assert_eq!(
            report.translate_for(slot),
            Some([120.0, 0.0]),
            "报告终值必须是权威终值（设备像素）"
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
        assert_eq!(
            visual_translate(&app, node),
            crate::math::LogicalPoint::new(px(120.0), px(0.0)),
            "收敛后权威视觉偏移必须是终值"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "收敛之后不得再要求连续帧"
        );
    }
    #[test]
    fn compositor_translate_pixels_match_the_ui_authoritative_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(120.0), px(0.0)),
            4000,
        );
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_translate(slot)[0] > 24.0)),
            "必须先出现中段调色板平移"
        );
        let (base, palette) = sink.snapshot().expect("必须有一帧携带节点 chunk");
        let surface = sink.surface();
        let device = palette.slot_translate(slot);
        assert!(
            device[0] > 0.0 && device[0] < 120.0,
            "A/B 必须取中段值（实际 {device:?}）"
        );
        let payload = base.payload;
        let motion_pixels =
            crate::test_support::pixels::render_payload(app.app(), surface, &payload)
                .expect("render compositor frame");
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        let offset = crate::math::LogicalPoint::new(px(device[0] / factor), px(device[1] / factor));
        let reference_pixels = reference_translated_pixels(offset);
        assert_eq!(
            motion_pixels.width, reference_pixels.width,
            "回读尺寸必须一致"
        );
        let diff =
            crate::test_support::pixels::compare_pixels(&motion_pixels, &reference_pixels, &[]);
        assert!(
            diff.span <= 1,
            "合成器平移帧与 UI 权威值帧必须逐像素一致（≤1 LSB，Δ={} @ {:?}）",
            diff.span,
            diff.at
        );
        app.move_pointer(crate::math::LogicalPoint::new(px(400.0), px(400.0)));
        let visual = visual_translate(&app, node);
        assert!(
            visual.x.value() > 0.0,
            "命中前必须已经从报告同步到视觉偏移（实际 {visual:?}）"
        );
        let visual_center = crate::math::LogicalPoint::new(
            px(20.0 + visual.x.value()),
            px(20.0 + visual.y.value()),
        );
        let outcome = app.inject(crate::event::InputEvent::pointer_down(
            visual_center,
            crate::event::PointerButton::Primary,
            crate::event::Modifiers::empty(),
        ));
        assert_eq!(
            outcome.hit.map(|hit| hit.node),
            Some(node),
            "动画期间点击视觉中心必须命中该节点（点击=视觉）"
        );
        let layout_center = crate::math::LogicalPoint::new(px(20.0), px(20.0));

        let outcome = app.inject(crate::event::InputEvent::pointer_down(
            layout_center,
            crate::event::PointerButton::Primary,
            crate::event::Modifiers::empty(),
        ));
        assert_ne!(
            outcome.hit.map(|hit| hit.node),
            Some(node),
            "节点已移开：点击旧布局位置不得命中（反向门禁）"
        );
        let _ = app.inject(crate::event::InputEvent::pointer_up(
            layout_center,
            crate::event::PointerButton::Primary,
            crate::event::Modifiers::empty(),
        ));
        let device_center = (
            (20.0 * factor + device[0]) as u32,
            (20.0 * factor + device[1]) as u32,
        );
        let background = ((300.0 * factor) as u32, (300.0 * factor) as u32);
        let visible =
            crate::test_support::pixels::pixel(&motion_pixels, device_center.0, device_center.1);
        let clear = crate::test_support::pixels::pixel(&motion_pixels, background.0, background.1);
        assert_ne!(visible, clear, "中段帧必须在视觉位置画出节点（帧不是空的）");
        let stale = crate::test_support::pixels::pixel(&motion_pixels, 20, 20);
        assert_eq!(stale, clear, "旧布局位置必须是背景（节点真的移动了）");
    }
    #[test]
    fn interrupting_a_translate_track_starts_from_the_reported_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(200.0), px(0.0)),
            4000,
        );
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_translate(slot)[0] > 32.0)),
            "合成器必须先报告一个中间视觉值"
        );
        let device = sink.palette().expect("palette").slot_translate(slot);
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        let reported = device[0] / factor;
        let stale = visual_translate(&app, node);
        assert!(
            (stale.x.value() - reported).abs() > 1.0,
            "前置条件：报告值已领先 UI 权威快照（tree={stale:?}, reported={reported}）"
        );
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(0.0), px(0.0)),
            400,
        );
        let mut replacement = None;
        for slot in app.app().animations.iter() {
            if let AnimationTrack::Node {
                node: tracked,
                from: AnimatedFrom::Translate(from),
                ..
            } = &slot.track
                && *tracked == node
            {
                replacement = Some(*from);
            }
        }
        let from = replacement.expect("new slot").x.value();
        assert!(
            (from - reported).abs() <= 1.0,
            "中断必须从合成器报告的当前视觉值起算（from={from}, reported={reported}）"
        );
    }
    #[test]
    fn a_second_translate_animation_starts_from_the_authoritative_layout_position() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, _sink) =
            setup_at(LogicalRect::new(px(100.0), px(60.0), px(40.0), px(40.0)));
        let window = app.window_id();
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(60.0), px(30.0)),
            40,
        );
        assert!(drive_until_handoff(&mut app), "第一次 translate 必须交棒");
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "第一次 translate 必须收敛"
        );
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Committed(_))),
            "第一次 translate 必须收敛出一帧：{outcome:?}"
        );
        assert_eq!(
            visual_translate(&app, node),
            crate::math::LogicalPoint::new(px(60.0), px(30.0)),
            "第一次 translate 的终值必须是视觉偏移"
        );

        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(150.0), px(20.0)),
            400,
        );
        assert!(drive_until_handoff(&mut app), "第二次 translate 必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .and_then(|report| report.translate_for(slot))
            .is_some()),
            "合成器必须报告第二次平移的设备值"
        );
        let device = crate::render::motion_state::motion_report(window)
            .and_then(|report| report.translate_for(slot))
            .expect("report");
        app.move_pointer(LogicalPoint::new(px(760.0), px(560.0)));
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        let visual = visual_translate(&app, node);
        assert!(
            visual.x.value() > 50.0 && visual.x.value() < 150.0,
            "命中前视觉偏移必须来自合成器报告（实际 {visual:?}）"
        );
        assert!(
            (device[0] / factor - 100.0 - visual.x.value()).abs() <= 4.0,
            "第二次平移的设备值必须等于「布局原点 + 视觉偏移」（不得把上一次动画偏移再叠加一次）：device={device:?} visual={visual:?}"
        );
        assert!(
            (device[1] / factor - 60.0 - visual.y.value()).abs() <= 4.0,
            "第二次平移的设备 y 值同样不得双计历史偏移：device={device:?} visual={visual:?}"
        );
        let visual_center = LogicalPoint::new(
            px(100.0 + visual.x.value() + 20.0),
            px(60.0 + visual.y.value() + 20.0),
        );
        assert_eq!(
            app.probe().hit(visual_center).map(|hit| hit.node),
            Some(node),
            "动画期间命中必须落在视觉位置"
        );
        assert_ne!(
            app.probe()
                .hit(LogicalPoint::new(px(120.0), px(80.0)))
                .map(|hit| hit.node),
            Some(node),
            "节点已移开：旧布局中心不得命中（碰撞=视觉）"
        );
    }

    #[test]
    fn a_dpi_change_during_a_translate_handoff_reports_device_pixels_at_the_new_ratio() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) =
            setup_at(LogicalRect::new(px(100.0), px(60.0), px(40.0), px(40.0)));
        let window = app.window_id();
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(60.0), px(30.0)),
            40,
        );
        assert!(drive_until_handoff(&mut app), "第一次 translate 必须交棒");
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "第一次 translate 必须收敛"
        );
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Committed(_))),
            "第一次 translate 必须收敛出一帧：{outcome:?}"
        );
        assert_eq!(
            visual_translate(&app, node),
            crate::math::LogicalPoint::new(px(60.0), px(30.0))
        );

        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(150.0), px(20.0)),
            4000,
        );
        assert!(drive_until_handoff(&mut app), "第二次 translate 必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_translate(slot)[0] > 168.0)),
            "必须先出现第二次动画的中间视觉值"
        );
        app.set_dpr(crate::math::DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("dpi frame");
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .and_then(|report| report.translate_for(slot))
            .is_some()),
            "DPI 变化后必须重新交棒并报告设备平移"
        );
        app.move_pointer(LogicalPoint::new(px(760.0), px(560.0)));
        let device = crate::render::motion_state::motion_report(window)
            .and_then(|report| report.translate_for(slot))
            .expect("report");
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        assert_eq!(factor, 2.0, "前置条件：窗口已切到 2x");
        assert!(
            device[0] >= 300.0 && device[1] >= 160.0,
            "重交棒的设备值必须落在新 DPR 的空间里：device={device:?}"
        );
        let visual = visual_translate(&app, node);
        assert!(
            (device[0] / factor - 100.0 - visual.x.value()).abs() <= 4.0,
            "DPI 重交棒必须用新 DPR 重算设备值（基准不得含历史动画偏移）：device={device:?} visual={visual:?}"
        );
        assert!(
            (device[1] / factor - 60.0 - visual.y.value()).abs() <= 4.0,
            "DPI 重交棒的设备 y 值同样不得双计历史偏移：device={device:?} visual={visual:?}"
        );
        let visual_center = LogicalPoint::new(
            px(100.0 + visual.x.value() + 20.0),
            px(60.0 + visual.y.value() + 20.0),
        );
        assert_eq!(
            app.probe().hit(visual_center).map(|hit| hit.node),
            Some(node),
            "2x 下命中必须落在视觉位置（设备值/视觉值同源）"
        );
    }

    #[test]
    fn a_translate_motion_frame_shows_a_node_that_slides_in_from_offscreen() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) =
            setup_at(LogicalRect::new(px(-120.0), px(60.0), px(40.0), px(40.0)));
        let warm = {
            assert!(
                wait_frames(&mut app, || sink.has_chunked()),
                "预热帧必须被合成器消费并携带节点 chunk"
            );
            sink.chunked().expect("预热帧必须携带节点 chunk")
        };
        let window = app.window_id();
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(200.0), px(0.0)),
            200,
        );
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_translate(slot)[0] > 10.0)),
            "节点必须已经滑入视口"
        );
        let palette = sink.palette().expect("motion palette");
        assert_eq!(
            sink.bounds_reliable(),
            Some(false),
            "含 translate 求值的帧必须标记 op 包围盒不可信（否则屏外包围盒会把滑入节点剔除）"
        );
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        let translate = palette.slot_translate(slot);
        let center = (
            (translate[0] + 20.0 * factor) as u32,
            (translate[1] + 20.0 * factor) as u32,
        );
        let background = (700u32, 560u32);
        let surface = sink.surface();
        let mut payload = warm.payload;
        payload.set_palette(Some(palette));
        payload.set_bounds_reliable(true);
        let culled = crate::test_support::pixels::render_payload(app.app(), surface, &payload)
            .expect("render culled");
        payload.set_bounds_reliable(false);
        let visible = crate::test_support::pixels::render_payload(app.app(), surface, &payload)
            .expect("render visible");
        assert_eq!(
            crate::test_support::pixels::pixel(&culled, center.0, center.1),
            crate::test_support::pixels::pixel(&culled, background.0, background.1),
            "反向门禁：包围盒可信时陈旧包围盒必须剔除屏外起步的节点"
        );
        assert_ne!(
            crate::test_support::pixels::pixel(&visible, center.0, center.1),
            crate::test_support::pixels::pixel(&visible, background.0, background.1),
            "动画面必须把滑入节点画在视觉位置（WARP 可见像素）"
        );
    }

    fn drive_frames(app: &mut TestApp, frames: usize) {
        let window = app.window_id();
        for _ in 0..frames {
            app.app_mut().advance_clock(Duration::from_millis(8));
            let _ = app.app_mut().frame(window).expect("window");
        }
    }

    #[test]
    fn a_dpi_change_during_a_translate_handoff_restarts_from_the_local_curve() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_translate(
            &mut app,
            node,
            crate::math::LogicalPoint::new(px(160.0), px(0.0)),
            4000,
        );
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_translate(slot)[0] > 8.0)),
            "必须先出现中间视觉值"
        );
        app.set_dpr(crate::math::DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("dpi frame");
        let expected = app
            .app()
            .animations
            .iter()
            .find(|slot| slot.window == window)
            .and_then(|slot| super::slot_translate_at(slot, app.app().clock))
            .expect("仍有 slot");
        assert_eq!(
            visual_translate(&app, node),
            expected,
            "DPR 变化必须回落到同曲线本地求值（不得沿用旧设备像素值）"
        );
    }

    fn mount_translated_text(app: &mut TestApp) -> NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::text("WWWW", crate::text::TextStylePatch::new(px(16.0)))
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("text")
    }
    #[test]
    fn a_text_node_translate_animation_falls_back_to_ui_evaluation() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, _sink) = setup();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let text = mount_translated_text(&mut app);
        let _ = app.drain().expect("text frame");
        let _ = root;
        animate_translate(
            &mut app,
            text,
            crate::math::LogicalPoint::new(px(40.0), px(8.0)),
            96,
        );
        drive_frames(&mut app, 6);
        assert!(
            app.app().needs_continuous_frames(),
            "文本 chunk 不得外提给合成器求值（回退 UI 连续出帧）"
        );
        let mid = visual_translate(&app, text);
        assert!(
            mid.x.value() > 0.0 && mid.x.value() < 40.0,
            "回退路径必须由 UI 逐步求值（实际 {mid:?}）"
        );
        app.advance(Duration::from_millis(110));
        let _ = app.drain().expect("end frame");
        assert_eq!(
            visual_translate(&app, text),
            crate::math::LogicalPoint::new(px(40.0), px(8.0)),
            "回退路径必须由 UI 把权威视觉偏移走到终值"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "动画结束后不得再要求连续帧"
        );
        let center = crate::math::LogicalPoint::new(px(60.0), px(28.0));
        assert_eq!(
            app.probe().hit(center).map(|hit| hit.node),
            Some(text),
            "回退路径的命中必须落在视觉位置（含文本）"
        );
        assert_ne!(
            app.probe()
                .hit(crate::math::LogicalPoint::new(px(20.0), px(20.0)))
                .map(|hit| hit.node),
            Some(text),
            "旧布局位置不得命中"
        );
        let _ = node;
    }
    #[test]
    fn a_translate_fallback_repaints_incrementally_without_stale_pixels() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(400.0), px(300.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("backdrop");
        let text = mount_translated_text(&mut app);
        let _ = app.drain().expect("warm frame");
        let mut persistent = crate::test_support::pixels::PersistentPixels::new(app.app(), window)
            .expect("persistent target");
        assert!(
            matches!(
                persistent
                    .present(app.app(), window)
                    .expect("first present"),
                crate::test_support::pixels::PixelFrame::Full(_)
            ),
            "首帧必须整帧建立持久目标"
        );
        animate_translate(
            &mut app,
            text,
            crate::math::LogicalPoint::new(px(40.0), px(8.0)),
            96,
        );
        let mut incremental = 0;
        for step in 0..9 {
            app.advance(Duration::from_millis(12));
            let rendered = app.drain().expect("frame").rendered;
            if !rendered {
                continue;
            }
            let frame = persistent
                .present(app.app(), window)
                .expect("present frame");
            let pixels = match &frame {
                crate::test_support::pixels::PixelFrame::Incremental { pixels, .. } => {
                    incremental += 1;
                    pixels
                }
                crate::test_support::pixels::PixelFrame::Full(pixels) => pixels,
                crate::test_support::pixels::PixelFrame::Idle => continue,
            };
            let baseline = app.read_pixels().expect("baseline readback");
            let diff = crate::test_support::pixels::compare_pixels(&baseline, pixels, &[]);
            assert!(
                diff.span <= 1,
                "回退路径第 {step} 帧的增量像素必须与整帧基线一致：span={} at {:?}",
                diff.span,
                diff.at
            );
        }
        assert!(incremental > 0, "回退路径的动画帧必须走增量 damage 通路");
    }
    fn visual_scale(app: &TestApp, node: NodeId) -> Vec2 {
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .animated_scale_at(node.index() as usize)
    }

    fn animate_scale(app: &mut TestApp, node: NodeId, to: f32, millis: u64) {
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::scale(to),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(millis),
                    easing: Easing::Linear,
                },
            )
            .expect("animate scale");
    }

    fn reference_scaled_pixels(scale: f32) -> crate::test_support::snapshot::SnapshotImage {
        let mut app = TestApp::new();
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
                AnimationTarget::scale(scale),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("settle scale");
        let _ = app.drain().expect("reference frame");
        let view = app.app().window(window).expect("window");
        let surface = view.physical_surface();
        let dpr = view.device_pixel_ratio();
        crate::test_support::pixels::render_offscreen(app.app(), view, surface, dpr, &[])
            .expect("render reference")
    }

    #[test]
    fn a_container_scale_target_goes_through_the_composite_slot_without_reemission() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let group = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(80.0), px(80.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .size(px(20.0), px(20.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("child");
        let _ = app.drain().expect("warm frame");
        assert!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .layer_scale(group)
                .is_none(),
            "未缩放的组不得有合成槽位"
        );
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::scale(0.5),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("scale 动画");
        let _ = app.drain().expect("scale frame");
        let tree = app.app().window(window).expect("window").tree();
        let entry = tree.layer_scale(group).expect("组 scale 必须走合成槽位");
        assert_eq!(
            tree.chains().palettes().transform_scale(entry.transform),
            Vec2::splat(0.5),
            "调色板槽位必须拿到动画缩放"
        );
        assert_eq!(
            entry.pivot,
            tree.get(group).expect("group").layout().bounds.origin
        );
        let child_chunk = tree.chunk_of(child).expect("child chunk");
        let group_chunk = tree.chunk_of(group).expect("group chunk");
        let child_payload =
            std::sync::Arc::as_ptr(&tree.chunks.get(child_chunk).expect("chunk").payload);
        let group_payload =
            std::sync::Arc::as_ptr(&tree.chunks.get(group_chunk).expect("chunk").payload);

        assert!(super::apply_node_target(
            app.app_mut(),
            window,
            group,
            AnimationTarget::scale(0.25)
        ));
        let _ = app.drain().expect("palette frame");
        let tree = app.app().window(window).expect("window").tree();
        assert_eq!(
            tree.chains()
                .palettes()
                .transform_scale(tree.layer_scale(group).expect("slot").transform),
            Vec2::splat(0.25),
            "后续缩放必须只改调色板"
        );
        assert_eq!(
            std::sync::Arc::as_ptr(&tree.chunks.get(child_chunk).expect("chunk").payload),
            child_payload,
            "子节点 chunk 不得重建（scale 走合成）"
        );
        assert_eq!(
            std::sync::Arc::as_ptr(&tree.chunks.get(group_chunk).expect("chunk").payload),
            group_payload,
            "组自身 chunk 不得重建（scale 走合成）"
        );
    }

    #[test]
    fn a_container_translate_target_goes_through_the_composite_slot_without_reemission() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let group = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(80.0), px(80.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .size(px(20.0), px(20.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("child");
        let _ = app.drain().expect("warm frame");
        assert!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .layer_scale(group)
                .is_none(),
            "未平移的组不得有合成槽位"
        );
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::Translate(LogicalPoint::new(px(24.0), px(0.0))),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("translate 动画");
        let _ = app.drain().expect("translate frame");
        let tree = app.app().window(window).expect("window").tree();
        let entry = tree
            .layer_scale(group)
            .expect("组 translate 必须走合成槽位");
        assert_eq!(
            tree.chains()
                .palettes()
                .composite_translate(entry.transform),
            [24.0, 0.0],
            "调色板槽位必须拿到动画平移"
        );
        assert_eq!(
            tree.chains().palettes().transform_scale(entry.transform),
            Vec2::splat(1.0),
            "纯平移不得引入合成缩放"
        );
        assert_eq!(
            entry.pivot,
            tree.get(group).expect("group").layout().bounds.origin
        );
        let child_chunk = tree.chunk_of(child).expect("child chunk");
        let group_chunk = tree.chunk_of(group).expect("group chunk");
        let child_payload =
            std::sync::Arc::as_ptr(&tree.chunks.get(child_chunk).expect("chunk").payload);
        let group_payload =
            std::sync::Arc::as_ptr(&tree.chunks.get(group_chunk).expect("chunk").payload);

        assert!(super::apply_node_target(
            app.app_mut(),
            window,
            group,
            AnimationTarget::Translate(LogicalPoint::new(px(48.0), px(0.0)))
        ));
        let record = app.drain().expect("palette frame").clone();
        assert_eq!(
            record.stats.painted_chunks, 0,
            "组平移必须零重发射（不重建任何 chunk）"
        );
        let tree = app.app().window(window).expect("window").tree();
        assert_eq!(
            tree.chains()
                .palettes()
                .composite_translate(tree.layer_scale(group).expect("slot").transform),
            [48.0, 0.0],
            "后续平移必须只改调色板"
        );
        assert_eq!(
            std::sync::Arc::as_ptr(&tree.chunks.get(child_chunk).expect("chunk").payload),
            child_payload,
            "子节点 chunk 不得重建（translate 走合成）"
        );
        assert_eq!(
            std::sync::Arc::as_ptr(&tree.chunks.get(group_chunk).expect("chunk").payload),
            group_payload,
            "组自身 chunk 不得重建（translate 走合成）"
        );
    }

    #[test]
    fn a_combined_popup_and_animated_scale_repaints_fully_when_either_scale_changes() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let group = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(80.0), px(80.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("group");
        let _child = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .size(px(20.0), px(20.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("child");
        let _ = app.drain().expect("warm frame");
        let pivot = LogicalPoint::new(px(40.0), px(40.0));
        let popup = |scale: f32| {
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 1.0,
                scale,
                pivot,
                blocked: false,
            })
        };
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_popup_transform(group, popup(0.9));
        let _ = app.drain().expect("popup frame");
        let origin = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .get(group)
            .expect("group")
            .layout()
            .bounds
            .origin;

        assert!(super::apply_node_target(
            app.app_mut(),
            window,
            group,
            AnimationTarget::scale(0.5)
        ));
        let record = app.drain().expect("combined frame").clone();
        assert!(record.rendered, "组合缩放帧必须出帧");
        let combined_pivot = |popup_scale: f32, animated_scale: f32| {
            let combined = popup_scale * animated_scale;
            let residual_x = pivot.x.value() * (1.0 - popup_scale)
                + popup_scale * origin.x.value() * (1.0 - animated_scale);
            let residual_y = pivot.y.value() * (1.0 - popup_scale)
                + popup_scale * origin.y.value() * (1.0 - animated_scale);
            [residual_x / (1.0 - combined), residual_y / (1.0 - combined)]
        };
        let tree = app.app().window(window).expect("window").tree();
        let slot = tree.layer_scale(group).expect("合成槽位");
        assert_eq!(
            tree.chains().palettes().transform_scale(slot.transform),
            Vec2::splat(0.9 * 0.5),
            "调色板 sx/sy 必须是两个缩放的乘积"
        );
        let layer = tree
            .layers()
            .ops()
            .iter()
            .find(|layer| layer.transform == slot.transform)
            .expect("合成层");
        assert_eq!(
            layer.pivot,
            combined_pivot(0.9, 0.5),
            "动画缩放变化后层图必须换成新的等效枢轴"
        );

        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_popup_transform(group, popup(0.8));
        let record = app.drain().expect("popup change frame").clone();
        assert!(record.rendered, "弹层缩放变化帧必须出帧");
        let tree = app.app().window(window).expect("window").tree();
        let slot = tree.layer_scale(group).expect("合成槽位");
        assert_eq!(
            tree.chains().palettes().transform_scale(slot.transform),
            Vec2::splat(0.8 * 0.5),
            "弹层缩放变化后调色板 sx/sy 必须重算"
        );
        let layer = tree
            .layers()
            .ops()
            .iter()
            .find(|layer| layer.transform == slot.transform)
            .expect("合成层");
        assert_eq!(
            layer.pivot,
            combined_pivot(0.8, 0.5),
            "弹层缩放变化后层图必须换成新的等效枢轴"
        );
    }

    #[test]
    fn the_compositor_evaluates_scale_tracks_and_the_ui_goes_idle() {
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
        animate_scale(&mut app, node, 2.0, 2000);
        assert!(
            drive_until_handoff(&mut app),
            "scale 轨道必须交给合成器求值"
        );
        let slot = translate_slot_of(&app, node);
        let ui_scale_at_handoff = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .chains()
            .palettes()
            .slot_scale(slot);
        assert!(
            (ui_scale_at_handoff.x - 1.0).abs() < 0.05,
            "交棒时 UI 权威调色板只应停在最早的一两帧上：{:?}",
            ui_scale_at_handoff
        );
        let handoff_frame = app.app().window(window).expect("window").frame_index();
        assert!(
            wait_frames(&mut app, || sink.consumed(handoff_frame.get())),
            "交棒帧必须先被合成器消费（否则清空 sink 后它会被误算成动画面）"
        );
        let _ = sink.chunked();
        let frames_at_handoff = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "交棒之后 UI 帧必须是空闲：{outcome:?}"
        );
        app.app_mut().run_frame_hook();
        assert_eq!(hook_calls.get(), hook_before, "动画期间 hook 调用必须为 0");
        assert!(
            wait_frames(&mut app, || sink.frames() >= frames_at_handoff + 3),
            "合成线程必须按 120 Hz 固定间隔轮询出帧（8.33 ms，与 vsync 解耦）（{} -> {}）",
            frames_at_handoff,
            sink.frames()
        );
        assert!(
            sink.chunked().is_none(),
            "缩放动画面不得重传任何 chunk（只改调色板）"
        );
        let advanced = sink.palette().expect("动画面必须带调色板");
        let device = advanced.slot_scale(slot);
        assert!(
            device.x > 1.0 && device.x < 2.0,
            "调色板缩放必须沿曲线推进（实际 {device:?}）"
        );
        assert_eq!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .chains()
                .palettes()
                .slot_scale(slot),
            ui_scale_at_handoff,
            "交棒期间 UI 权威调色板必须冻结（视觉推进全部由合成器完成）"
        );
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "动画必须收敛到完成"
        );
        assert_eq!(
            crate::render::motion_state::motion_report(window)
                .expect("report")
                .scale_for(slot),
            Some([2.0, 2.0]),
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
        assert_eq!(
            visual_scale(&app, node),
            Vec2::splat(2.0),
            "收敛后权威缩放必须是终值"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "收敛之后不得再要求连续帧"
        );
    }

    #[test]
    fn compositor_scale_pixels_match_the_ui_authoritative_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_scale(&mut app, node, 2.0, 4000);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_scale(slot).x > 1.3)),
            "必须先出现中段缩放"
        );
        let (base, palette) = sink.snapshot().expect("必须有一帧携带节点 chunk");
        let surface = sink.surface();
        let scale = palette.slot_scale(slot).x;
        assert!(
            scale > 1.0 && scale < 2.0,
            "A/B 必须取中段值（实际 {scale}）"
        );
        let payload = base.payload;
        let motion_pixels =
            crate::test_support::pixels::render_payload(app.app(), surface, &payload)
                .expect("render compositor frame");
        let reference_pixels = reference_scaled_pixels(scale);
        assert_eq!(
            motion_pixels.width, reference_pixels.width,
            "回读尺寸必须一致"
        );
        let diff =
            crate::test_support::pixels::compare_pixels(&motion_pixels, &reference_pixels, &[]);
        assert!(
            diff.span <= 1,
            "合成器缩放帧与 UI 权威值帧必须逐像素一致（≤1 LSB，Δ={} @ {:?}）",
            diff.span,
            diff.at
        );
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        app.move_pointer(LogicalPoint::new(px(400.0), px(400.0)));
        let visual = visual_scale(&app, node).x;
        assert!(
            visual > 1.025,
            "命中前必须已经从报告同步到视觉缩放（实际 {visual}）"
        );
        let far_edge = LogicalPoint::new(px(40.0 * visual - 4.0), px(40.0 * visual - 4.0));
        assert_eq!(
            app.probe().hit(far_edge).map(|hit| hit.node),
            Some(node),
            "缩放后新增的视觉区域必须命中（点击=视觉）"
        );
        let beyond = LogicalPoint::new(px(40.0 * visual + 8.0), px(40.0 * visual + 8.0));
        assert_ne!(
            app.probe().hit(beyond).map(|hit| hit.node),
            Some(node),
            "视觉包围盒之外不得命中"
        );
        let center = LogicalPoint::new(px(20.0 * visual), px(20.0 * visual));
        assert_eq!(
            app.probe().hit(center).map(|hit| hit.node),
            Some(node),
            "视觉中心必须命中"
        );
        let painted = (
            (20.0 * factor * visual) as u32,
            (20.0 * factor * visual) as u32,
        );
        let clear = ((320.0 * factor) as u32, (320.0 * factor) as u32);
        let visible = crate::test_support::pixels::pixel(&motion_pixels, painted.0, painted.1);
        let background = crate::test_support::pixels::pixel(&motion_pixels, clear.0, clear.1);
        assert_ne!(
            visible, background,
            "中段帧必须在视觉位置画出节点（帧不是空的）"
        );
        assert_eq!(
            crate::test_support::pixels::pixel(&motion_pixels, 38, 38),
            visible,
            "缩放后新增的视觉区域必须在帧里被填充"
        );
    }

    #[test]
    fn a_scale_down_animation_wins_the_hit_test_over_the_layout_box() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        animate_scale(&mut app, node, 0.5, 4000);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_scale(slot).x < 0.8)),
            "必须先出现中段缩小"
        );
        app.move_pointer(LogicalPoint::new(px(400.0), px(400.0)));
        let visual = visual_scale(&app, node).x;
        assert!(
            visual < 0.8,
            "命中前必须已经从报告同步到视觉缩放（实际 {visual}）"
        );
        let visual_center = LogicalPoint::new(px(20.0 * visual), px(20.0 * visual));
        assert_eq!(
            app.probe().hit(visual_center).map(|hit| hit.node),
            Some(node),
            "缩小后的视觉中心必须命中"
        );
        let layout_only = LogicalPoint::new(px(35.0), px(35.0));
        assert_ne!(
            app.probe().hit(layout_only).map(|hit| hit.node),
            Some(node),
            "缩小后视觉之外的布局位置不得命中（点击=视觉）"
        );
    }

    #[test]
    fn interrupting_a_scale_track_starts_from_the_reported_value() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_scale(&mut app, node, 2.0, 4000);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .and_then(|report| report.scale_for(slot))
            .is_some_and(|value| value[0] > 1.2)),
            "合成器必须先报告一个中间视觉值"
        );
        let reported = crate::render::motion_state::motion_report(window)
            .and_then(|report| report.scale_for(slot))
            .expect("report");
        let reported = Vec2::new(reported[0], reported[1]);
        let stale = visual_scale(&app, node);
        assert!(
            (stale.x - reported.x).abs() > 0.01 || (stale.y - reported.y).abs() > 0.01,
            "前置条件：报告值已领先 UI 权威快照（tree={stale:?}, reported={reported:?}）"
        );
        animate_scale(&mut app, node, 1.0, 400);
        let mut replacement = None;
        for slot in app.app().animations.iter() {
            if let AnimationTrack::Node {
                node: tracked,
                from: AnimatedFrom::Scale(from),
                ..
            } = &slot.track
                && *tracked == node
            {
                replacement = Some(*from);
            }
        }
        let from = replacement.expect("new slot");
        assert!(
            (from.x - reported.x).abs() < 1e-4 && (from.y - reported.y).abs() < 1e-4,
            "中断必须从合成器报告的当前视觉值起算（from={from:?}, reported={reported:?}）"
        );
        let _ = sink;
    }

    #[test]
    fn a_dpi_change_during_a_scale_handoff_restarts_from_the_local_curve() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, node, sink) = setup();
        let window = app.window_id();
        animate_scale(&mut app, node, 2.0, 4000);
        assert!(drive_until_handoff(&mut app), "必须交棒");
        let slot = translate_slot_of(&app, node);
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_scale(slot).x > 1.1)),
            "必须先出现中间视觉值"
        );
        app.set_dpr(crate::math::DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("dpi frame");
        let expected = app
            .app()
            .animations
            .iter()
            .find(|slot| slot.window == window)
            .and_then(|slot| super::slot_scale_at(slot, app.app().clock))
            .expect("仍有 slot");
        assert_eq!(
            visual_scale(&app, node),
            expected,
            "DPR 变化必须回落到同曲线本地求值"
        );
    }

    #[test]
    fn a_text_node_scale_animation_falls_back_to_ui_evaluation() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, _node, _sink) = setup();
        let text = mount_translated_text(&mut app);
        let _ = app.drain().expect("text frame");
        animate_scale(&mut app, text, 2.0, 96);
        drive_frames(&mut app, 6);
        assert!(
            app.app().needs_continuous_frames(),
            "文本 chunk 不得外提给合成器求值（回退 UI 连续出帧）"
        );
        let mid = visual_scale(&app, text).x;
        assert!(
            mid > 1.0 && mid < 2.0,
            "回退路径必须由 UI 逐步求值（实际 {mid}）"
        );
        let visual_corner = LogicalPoint::new(px(120.0 * mid - 6.0), px(40.0 * mid - 6.0));
        assert_eq!(
            app.probe().hit(visual_corner).map(|hit| hit.node),
            Some(text),
            "回退路径的命中必须落在视觉位置（含文本）"
        );
        app.advance(Duration::from_millis(110));
        let _ = app.drain().expect("end frame");
        assert_eq!(
            visual_scale(&app, text),
            Vec2::splat(2.0),
            "回退路径必须由 UI 把权威视觉缩放走到终值"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "动画结束后不得再要求连续帧"
        );
        let layout_only = LogicalPoint::new(px(200.0), px(60.0));
        assert_eq!(
            app.probe().hit(layout_only).map(|hit| hit.node),
            Some(text),
            "终值视觉包围盒（240×80）之内的位置必须命中"
        );
    }

    #[test]
    fn a_scale_fallback_repaints_incrementally_without_stale_pixels() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(400.0), px(300.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("backdrop");
        let text = mount_translated_text(&mut app);
        let _ = app.drain().expect("warm frame");
        let mut persistent = crate::test_support::pixels::PersistentPixels::new(app.app(), window)
            .expect("persistent target");
        assert!(
            matches!(
                persistent
                    .present(app.app(), window)
                    .expect("first present"),
                crate::test_support::pixels::PixelFrame::Full(_)
            ),
            "首帧必须整帧建立持久目标"
        );
        animate_scale(&mut app, text, 2.0, 96);
        let mut incremental = 0;
        for step in 0..9 {
            app.advance(Duration::from_millis(12));
            let rendered = app.drain().expect("frame").rendered;
            if !rendered {
                continue;
            }
            let frame = persistent
                .present(app.app(), window)
                .expect("present frame");
            let pixels = match &frame {
                crate::test_support::pixels::PixelFrame::Incremental { pixels, .. } => {
                    incremental += 1;
                    pixels
                }
                crate::test_support::pixels::PixelFrame::Full(pixels) => pixels,
                crate::test_support::pixels::PixelFrame::Idle => continue,
            };
            let baseline = app.read_pixels().expect("baseline readback");
            let diff = crate::test_support::pixels::compare_pixels(&baseline, pixels, &[]);
            assert!(
                diff.span <= 1,
                "回退路径第 {step} 帧的增量像素必须与整帧基线一致：span={} at {:?}",
                diff.span,
                diff.at
            );
        }
        assert!(incremental > 0, "回退路径的动画帧必须走增量 damage 通路");
    }

    #[test]
    fn a_node_with_children_scale_animation_hands_off_through_the_composite_slot() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, _node, sink) = setup();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let parent = NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .left(px(200.0))
                    .top(px(200.0))
                    .size(px(60.0), px(60.0))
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
            .expect("parent");
        NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .size(px(10.0), px(10.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                parent,
            )
            .expect("child");
        let _ = app.drain().expect("warm frame");
        assert!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .layer_scale(parent)
                .is_none(),
            "未缩放的容器不得有合成槽位"
        );
        animate_scale(&mut app, parent, 2.0, 2000);
        assert!(
            drive_until_handoff(&mut app),
            "有子节点的 scale 动画必须交棒给合成器（层合成槽位）"
        );
        let tree = app.app().window(window).expect("window").tree();
        let entry = tree.layer_scale(parent).expect("层合成槽位");
        let slot =
            crate::render::chain::translate_slot(entry.transform.index()).expect("调色板槽位");
        assert!(
            app.app().animations.iter().any(|state| matches!(
                &state.handoff,
                Some(crate::render::motion::MotionBinding::LayerScale { slot: bound })
                    if *bound == slot
            )),
            "交棒绑定必须指向层合成调色板槽位"
        );
        let handoff_frame = app.app().window(window).expect("window").frame_index();
        assert!(
            wait_frames(&mut app, || sink.consumed(handoff_frame.get())),
            "交棒帧必须先被合成器消费"
        );
        let _ = sink.chunked();
        let frames = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "交棒之后 UI 帧必须是空闲：{outcome:?}"
        );
        assert!(
            wait_frames(&mut app, || sink.frames() >= frames + 3),
            "合成线程必须继续出帧"
        );
        assert!(
            sink.chunked().is_none(),
            "组 scale 动画面不得重传任何 chunk（只改调色板）"
        );
        let advanced = sink.palette().expect("动画面必须带调色板").slot_scale(slot);
        assert!(
            advanced.x > 1.0 && advanced.x < 2.0,
            "调色板缩放必须沿曲线推进（实际 {advanced:?}）"
        );
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_scale(slot).x > advanced.x)),
            "交棒后合成器必须继续推进组缩放（UI 不得再出帧）"
        );
        assert!(visual_scale(&app, parent).x > 1.0);
    }

    #[test]
    fn a_non_uniform_scale_animation_hands_off_through_the_layer_transform_slot() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let (mut app, _node, sink) = setup();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let parent = NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .left(px(200.0))
                    .top(px(200.0))
                    .size(px(60.0), px(60.0))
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
            .expect("parent");
        NodeBuilder::boxed()
            .style(
                crate::paint::style_builder::StyleBuilder::new()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .size(px(10.0), px(10.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::BLACK,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                parent,
            )
            .expect("child");
        let _ = app.drain().expect("warm frame");
        let target = Vec2::new(1.5, 0.5);
        app.app_mut()
            .animate(
                window,
                parent,
                AnimationTarget::Scale(target),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(2000),
                    easing: Easing::Linear,
                },
            )
            .expect("非均匀 scale 动画");
        assert!(
            drive_until_handoff(&mut app),
            "非均匀 scale 必须交棒给合成器（层变换表逐轴）"
        );
        let tree = app.app().window(window).expect("window").tree();
        let entry = tree.layer_scale(parent).expect("层合成槽位");
        let slot =
            crate::render::chain::translate_slot(entry.transform.index()).expect("调色板槽位");
        assert!(
            app.app().animations.iter().any(|state| matches!(
                &state.handoff,
                Some(crate::render::motion::MotionBinding::LayerScale { slot: bound })
                    if *bound == slot
            )),
            "非均匀缩放交棒必须绑定 LayerScale（GPU 层变换表逐轴写入）"
        );
        let handoff_frame = app.app().window(window).expect("window").frame_index();
        assert!(
            wait_frames(&mut app, || sink.consumed(handoff_frame.get())),
            "交棒帧必须先被合成器消费"
        );
        let _ = sink.chunked();
        let frames = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "交棒之后 UI 帧必须是空闲：{outcome:?}"
        );
        assert!(
            wait_frames(&mut app, || sink.frames() >= frames + 3),
            "合成线程必须继续出帧"
        );
        assert!(
            sink.chunked().is_none(),
            "非均匀缩放动画面不得重传任何 chunk"
        );
        let advanced = sink.palette().expect("动画面必须带调色板").slot_scale(slot);
        assert!(
            advanced.x > 1.0 && advanced.x <= target.x + 0.05,
            "sx 必须沿曲线向 1.5 推进（实际 {advanced:?}）"
        );
        assert!(
            advanced.y < 1.0 && advanced.y >= target.y - 0.05,
            "sy 必须沿曲线向 0.5 推进（实际 {advanced:?}）"
        );
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "非均匀缩放必须收敛到完成"
        );
        assert_eq!(
            crate::render::motion_state::motion_report(window)
                .expect("report")
                .scale_for(slot),
            Some([1.5, 0.5]),
            "报告终值必须逐轴等于权威终值"
        );
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Committed(_))),
            "完成通知之后必须跑一帧收敛：{outcome:?}"
        );
        assert_eq!(
            visual_scale(&app, parent),
            target,
            "收敛后权威缩放必须逐轴等于终值"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "收敛之后不得再要求连续帧"
        );
    }

    #[test]
    fn a_container_translate_animation_hands_off_through_the_layer_palette_slot() {
        let _guard = crate::render::windows::device::gpu_test_lock();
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
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        let group = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(100.0))
                    .top(px(100.0))
                    .size(px(80.0), px(80.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .size(px(20.0), px(20.0))
                    .build(),
            )
            .paint(PaintSpec {
                background: Color::from_rgba8([0xF0, 0x30, 0x30, 0xFF]),
                ..PaintSpec::default()
            })
            .build(tree, group)
            .expect("child");
        let _ = app.drain().expect("warm frame");
        app.app_mut()
            .animate(
                window,
                group,
                AnimationTarget::scale(2.0),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("settled scale");
        let _ = app.drain().expect("scale frame");
        let hook_calls = Rc::new(Cell::new(0u32));
        let counted = Rc::clone(&hook_calls);
        app.app_mut().on_frame(move |_| {
            counted.set(counted.get() + 1);
        });
        app.app_mut().run_frame_hook();
        animate_translate(
            &mut app,
            group,
            crate::math::LogicalPoint::new(px(160.0), px(0.0)),
            1600,
        );
        assert!(
            drive_until_handoff(&mut app),
            "有子节点的 translate 动画必须交棒给合成器（层合成槽位）"
        );
        let tree = app.app().window(window).expect("window").tree();
        let entry = tree.layer_scale(group).expect("层合成槽位");
        let slot =
            crate::render::chain::translate_slot(entry.transform.index()).expect("调色板槽位");
        assert_eq!(
            tree.chains().palettes().transform_scale(entry.transform),
            Vec2::splat(2.0),
            "translate 交棒必须复用已有组 scale 的同一合成槽位"
        );
        assert!(
            app.app().animations.iter().any(|state| matches!(
                &state.handoff,
                Some(crate::render::motion::MotionBinding::LayerTranslate { slot: bound })
                    if *bound == slot
            )),
            "交棒绑定必须指向层合成调色板槽位"
        );
        let hook_before = hook_calls.get();
        let frames_at_handoff = sink.frames();
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(outcome, Ok(FrameOutcome::Idle)),
            "交棒之后 UI 帧必须是空闲：{outcome:?}"
        );
        app.app_mut().run_frame_hook();
        assert_eq!(
            hook_calls.get(),
            hook_before,
            "组 translate 交棒后帧 hook 调用必须为 0"
        );
        let factor = app
            .app()
            .window(window)
            .expect("window")
            .device_pixel_ratio()
            .factor();
        let child_origin = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .get(child)
            .expect("child")
            .layout()
            .bounds
            .origin;
        assert!(
            wait_frames(&mut app, || sink
                .palette()
                .is_some_and(|palette| palette.slot_translate(slot)[0] > 20.0)),
            "调色板平移必须沿曲线推进"
        );
        let (base, palette) = sink.snapshot().expect("必须有一帧携带节点 chunk");
        let _ = sink.chunked();
        let device = palette.slot_translate(slot);
        assert!(
            device[0] > 0.0 && device[0] < 160.0 * factor,
            "像素 A/B 必须取中段平移（实际 {device:?}）"
        );
        let surface = sink.surface();
        let motion_pixels =
            crate::test_support::pixels::render_payload(app.app(), surface, &base.payload)
                .expect("render compositor frame");
        let scale = 2.0f32;
        let scaled_child = LogicalPoint::new(
            px(100.0 + (child_origin.x.value() - 100.0) * scale),
            px(100.0 + (child_origin.y.value() - 100.0) * scale),
        );
        let visual_x = (scaled_child.x.value() * factor + device[0]) as u32;
        let visual_y = (scaled_child.y.value() * factor) as u32;
        let clear = crate::test_support::pixels::pixel(&motion_pixels, 2, 2);
        assert_ne!(
            crate::test_support::pixels::pixel(&motion_pixels, visual_x + 4, visual_y + 4),
            clear,
            "中段帧必须在视觉位置画出子节点"
        );
        let stale_x = ((child_origin.x.value() + 10.0) * factor) as u32;
        let stale_y = ((child_origin.y.value() + 10.0) * factor) as u32;
        assert_eq!(
            crate::test_support::pixels::pixel(&motion_pixels, stale_x, stale_y),
            clear,
            "旧布局位置必须是背景（子节点真的随平移+缩放移开了）"
        );
        assert!(
            wait_frames(&mut app, || sink.frames() >= frames_at_handoff + 3),
            "合成线程必须按固定间隔继续出帧"
        );
        assert!(
            sink.chunked().is_none(),
            "组 translate 交棒后不得重传任何 chunk"
        );
        let _ = app.app_mut().frame(window).expect("window");
        let visual = visual_translate(&app, group);
        assert!(
            visual.x.value() > 0.0 && visual.x.value() < 160.0,
            "命中前必须已经从报告同步到中段视觉偏移（实际 {visual:?}）"
        );
        let child_center = crate::math::LogicalPoint::new(
            px(scaled_child.x.value() + 20.0 + visual.x.value()),
            px(scaled_child.y.value() + 20.0 + visual.y.value()),
        );
        let outcome = app.inject(crate::event::InputEvent::pointer_down(
            child_center,
            crate::event::PointerButton::Primary,
            crate::event::Modifiers::empty(),
        ));
        assert_eq!(
            outcome.hit.map(|hit| hit.node),
            Some(child),
            "动画期间点击视觉位置必须命中子节点（点击=视觉）"
        );
        let layout_probe = crate::math::LogicalPoint::new(
            px(child_origin.x.value() + 1.0),
            px(child_origin.y.value() + 1.0),
        );
        let outcome = app.inject(crate::event::InputEvent::pointer_down(
            layout_probe,
            crate::event::PointerButton::Primary,
            crate::event::Modifiers::empty(),
        ));
        assert_ne!(
            outcome.hit.map(|hit| hit.node),
            Some(child),
            "子节点已随组移开：旧布局位置不得命中"
        );
        let _ = app.inject(crate::event::InputEvent::pointer_up(
            layout_probe,
            crate::event::PointerButton::Primary,
            crate::event::Modifiers::empty(),
        ));
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .and_then(|report| report.translate_for(slot))
            .is_some_and(|value| value[0] > 0.0)),
            "MotionReport 必须报告 translate 中间值"
        );
        assert!(
            wait_frames(&mut app, || crate::render::motion_state::motion_report(
                window
            )
            .is_some_and(|report| report.done)),
            "translate 轨道必须收敛到完成"
        );
        let report = crate::render::motion_state::motion_report(window).expect("report");
        assert_eq!(
            report.translate_for(slot),
            Some([160.0 * factor, 0.0]),
            "报告终值必须是权威终值"
        );
        let completed = Rc::new(Cell::new(0u32));
        let observed = Rc::clone(&completed);
        app.app_mut().on_animation_complete(move |_, _| {
            observed.set(observed.get() + 1);
        });
        let outcome = app.app_mut().frame(window).expect("window");
        assert!(
            matches!(
                outcome,
                Ok(FrameOutcome::Committed(_)) | Ok(FrameOutcome::Idle)
            ),
            "完成通知之后必须处理收敛帧：{outcome:?}"
        );
        assert_eq!(completed.get(), 1, "完成事件只派发一次");
        assert_eq!(
            visual_translate(&app, group),
            crate::math::LogicalPoint::new(px(160.0), px(0.0)),
            "收敛后权威视觉平移必须是终值"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "收敛之后不得再要求连续帧"
        );
    }
}
