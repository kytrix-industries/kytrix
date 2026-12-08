use std::time::{Duration, Instant};

use taffy::style::Dimension;

use super::{
    AnimatedFrom, AnimationCompletion, AnimationEndKind, AnimationSlot, AnimationTrack, App,
    TransientTrack,
};
use crate::{
    error::EngineError,
    interaction::{AnimatedValue, AnimationId, AnimationSpec, AnimationTarget, animation as anim},
    math::{LogicalPoint, LogicalPx, px},
    node::{
        id::NodeId,
        signal::{Signal, SignalId},
    },
    paint::{color::Color, style::Style},
    render::motion::{MotionBinding, MotionTable, MotionTrack, MotionValue},
    window::WindowId,
};

pub(crate) struct AnimationState {
    pub animations: Vec<AnimationSlot>,
    pub next_animation: u32,
    pub reduce_motion: bool,
    pub reduce_motion_source: Option<Signal<bool>>,
    pub scroll_momenta: Vec<super::scroll::ScrollMomentum>,
    pub completions: std::collections::VecDeque<AnimationCompletion>,
    pub complete_handler: Option<Box<dyn FnMut(&mut App, AnimationCompletion)>>,
    pub dispatching_completions: bool,
    pub timers: Vec<super::timer::TimerEntry>,
    pub next_timer: u32,
    pub caret_blink: crate::text_edit::CaretBlink,
    pub motion_tables: ahash::HashMap<WindowId, std::sync::Arc<MotionTable>>,
}

impl AnimationState {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            animations: Vec::new(),
            next_animation: 1,
            reduce_motion: false,
            reduce_motion_source: None,
            scroll_momenta: Vec::new(),
            completions: std::collections::VecDeque::new(),
            complete_handler: None,
            dispatching_completions: false,
            timers: Vec::new(),
            next_timer: 1,
            caret_blink: crate::text_edit::CaretBlink::new(now),
            motion_tables: ahash::HashMap::default(),
        }
    }
}

fn lerp_point(from: LogicalPoint, to: LogicalPoint, eased: f32) -> LogicalPoint {
    LogicalPoint::new(
        px(anim::curve_lerp(from.x.value(), to.x.value(), eased)),
        px(anim::curve_lerp(from.y.value(), to.y.value(), eased)),
    )
}

fn queue_completion(app: &mut App, id: AnimationId, kind: AnimationEndKind) {
    app.animation_state
        .completions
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

fn slot_rotation_at(slot: &AnimationSlot, now: Instant) -> Option<f32> {
    let AnimationTrack::Node { target, from, .. } = &slot.track else {
        return None;
    };
    let (AnimationTarget::Rotate(to), AnimatedFrom::Rotate(from)) = (target, from) else {
        return None;
    };
    let progress = slot.curve.sample(now.saturating_duration_since(slot.start));
    Some(anim::curve_lerp(*from, *to, progress))
}

fn current_motion_value(app: &App, slot: &AnimationSlot) -> Option<f32> {
    slot.handoff.as_ref()?;
    slot_value_at(slot, app.frame_time)
}

fn current_motion_scale(app: &App, slot: &AnimationSlot) -> Option<crate::math::Vec2> {
    slot.handoff.as_ref()?;
    slot_scale_at(slot, app.frame_time)
}

fn current_motion_rotation(app: &App, slot: &AnimationSlot) -> Option<f32> {
    slot.handoff.as_ref()?;
    slot_rotation_at(slot, app.frame_time)
}

fn chunk_base_translate(app: &App, window: WindowId, node: NodeId) -> Option<LogicalPoint> {
    let tree = app.window_set.windows.get(&window)?.tree();
    if tree.layer_scale(node).is_some() {
        return Some(LogicalPoint::ZERO);
    }
    tree.chunk_origin(node)?;
    let chunk = tree.chunk_of(node)?;
    let index = tree.chunks.chunk_translate(chunk);
    tree.chains().translate_base_at(index)
}

fn current_motion_translate(app: &App, slot: &AnimationSlot) -> Option<LogicalPoint> {
    slot.handoff.as_ref()?;
    slot_translate_at(slot, app.frame_time)
}

fn node_handoff_slot(app: &App, window: WindowId, node: NodeId) -> Option<&AnimationSlot> {
    app.animation_state.animations.iter().find(|slot| {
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
    current_motion_translate(app, slot)
}

fn motion_visual_scale(app: &App, window: WindowId, node: NodeId) -> Option<crate::math::Vec2> {
    let slot = node_handoff_slot(app, window, node)?;
    current_motion_scale(app, slot)
}

fn motion_visual_rotation(app: &App, window: WindowId, node: NodeId) -> Option<f32> {
    let slot = node_handoff_slot(app, window, node)?;
    current_motion_rotation(app, slot)
}

fn chunk_rotation_pivot(chunk: &crate::paint::scene::Chunk) -> crate::math::LogicalPoint {
    let bounds = chunk.painted_bounds_local;
    crate::math::LogicalPoint::new(
        px(bounds.origin.x.value() + bounds.size.width.value() * 0.5 - chunk.bake.x.value()),
        px(bounds.origin.y.value() + bounds.size.height.value() * 0.5 - chunk.bake.y.value()),
    )
}

fn rotation_pivot_device(app: &App, window: WindowId, node: NodeId) -> Option<[f32; 2]> {
    let state = app.window_set.windows.get(&window)?;
    let tree = state.tree();
    let chunk = tree.chunk_of(node)?;
    let data = tree.chunks.get(chunk)?;
    let index = tree.chunks.chunk_translate(chunk);
    if index == crate::paint::scene::CHUNK_TRANSLATE_NONE {
        return None;
    }
    tree.chains()
        .rotation_pivot_device(index, chunk_rotation_pivot(data), state.scale())
}

fn translate_device(
    app: &App,
    window: WindowId,
    node: NodeId,
    value: LogicalPoint,
) -> Option<[f32; 2]> {
    let base = chunk_base_translate(app, window, node)?;
    let factor = app.window_set.windows.get(&window)?.scale().factor();
    Some([
        (base.x.value() + value.x.value()) * factor,
        (base.y.value() + value.y.value()) * factor,
    ])
}

pub(crate) fn sync_motion_table(app: &mut App, window: WindowId) -> bool {
    let mut tracks: Vec<MotionTrack> = Vec::new();
    for slot in app.animation_state.animations.iter() {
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
            (
                MotionBinding::Rotate { .. },
                AnimationTarget::Rotate(to),
                AnimatedFrom::Rotate(from),
            ) => {
                let Some(pivot) = rotation_pivot_device(app, window, *node) else {
                    continue;
                };
                MotionValue::Rotation {
                    from: *from,
                    to: *to,
                    pivot,
                }
            }
            _ => continue,
        };
        tracks.push(MotionTrack {
            binding: binding.clone(),
            value,
            start: slot.start,
            curve: slot.curve,
        });
    }
    let table = std::sync::Arc::new(MotionTable::new(tracks));
    let changed = app
        .animation_state
        .motion_tables
        .get(&window)
        .is_none_or(|cached| cached.as_ref() != table.as_ref());
    if table.is_empty() {
        app.animation_state.motion_tables.remove(&window);
    } else {
        app.animation_state
            .motion_tables
            .insert(window, std::sync::Arc::clone(&table));
    }
    if let Some(state) = app.window_set.windows.get_mut(&window) {
        state.set_motion(table);
    }
    changed
}
pub(crate) fn sync_motion_visual(app: &mut App, window: WindowId) {
    let mut translates: smallvec::SmallVec<[(NodeId, LogicalPoint); 4]> = smallvec::SmallVec::new();
    let mut scales: smallvec::SmallVec<[(NodeId, crate::math::Vec2); 4]> =
        smallvec::SmallVec::new();
    let mut rotations: smallvec::SmallVec<[(NodeId, f32); 4]> = smallvec::SmallVec::new();
    for slot in app.animation_state.animations.iter() {
        if slot.window != window {
            continue;
        }
        let AnimationTrack::Node { node, target, .. } = &slot.track else {
            continue;
        };
        match target {
            AnimationTarget::Translate(_) => {
                if let Some(value) = current_motion_translate(app, slot) {
                    translates.push((*node, value));
                }
            }
            AnimationTarget::Scale(_) => {
                if let Some(value) = current_motion_scale(app, slot) {
                    scales.push((*node, value));
                }
            }
            AnimationTarget::Rotate(_) => {
                if let Some(value) = current_motion_rotation(app, slot) {
                    rotations.push((*node, value));
                }
            }
            _ => {}
        }
    }
    if translates.is_empty() && scales.is_empty() && rotations.is_empty() {
        return;
    }
    if let Some(state) = app.window_set.windows.get_mut(&window) {
        for (node, value) in translates {
            state.tree_mut().set_animated_translate(node, value);
        }
        for (node, value) in scales {
            state.tree_mut().set_animated_scale(node, value);
        }
        for (node, value) in rotations {
            state.tree_mut().set_animated_rotation(node, value);
        }
    }
}
pub(crate) fn catch_up_handoffs_on_scale_change(app: &mut App, window: WindowId) {
    let stale = app
        .window_set
        .windows
        .get(&window)
        .is_some_and(crate::window::Window::motion_scale_stale);
    if !stale {
        return;
    }
    let mut dirty = false;
    let slots = std::mem::take(&mut app.animation_state.animations);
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
    app.animation_state.animations = keep;
    if dirty {
        sync_motion_table(app, window);
    }
}

fn catch_up_handoff(app: &mut App, slot: &AnimationSlot) {
    let Some(binding) = slot.handoff.clone() else {
        return;
    };
    apply_handoff_value(app, slot);
    sync_motion_table(app, slot.window);
    release_layer_alpha_slot(app, slot.window, &binding);
}

fn apply_handoff_value(app: &mut App, slot: &AnimationSlot) {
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
            let Some(value) = current_motion_translate(app, slot) else {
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
        AnimationTarget::Rotate(_) => {
            let Some(value) = current_motion_rotation(app, slot) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Rotate(value));
        }
        _ => {}
    }
}

fn same_motion_binding(stored: Option<&MotionBinding>, current: Option<&MotionBinding>) -> bool {
    match (stored, current) {
        (None, None) => true,
        (
            Some(MotionBinding::Alpha {
                effect: stored_effect,
                local: stored_local,
                divisor: stored_divisor,
                alpha: stored_alpha,
                linear_up: stored_linear_up,
            }),
            Some(MotionBinding::Alpha {
                effect: current_effect,
                local: current_local,
                divisor: current_divisor,
                alpha: current_alpha,
                linear_up: current_linear_up,
            }),
        ) => {
            stored_effect == current_effect
                && stored_local == current_local
                && stored_divisor == current_divisor
                && stored_alpha.as_ref() == current_alpha.as_ref()
                && stored_linear_up.as_ref() == current_linear_up.as_ref()
        }
        (
            Some(MotionBinding::LayerAlpha {
                layer_slot: stored_slot,
                alpha: stored_alpha,
                local: stored_local,
            }),
            Some(MotionBinding::LayerAlpha {
                layer_slot: current_slot,
                alpha: current_alpha,
                local: current_local,
            }),
        ) => {
            stored_slot == current_slot
                && stored_local == current_local
                && stored_alpha.as_ref() == current_alpha.as_ref()
        }
        (
            Some(MotionBinding::Translate { slot: stored }),
            Some(MotionBinding::Translate { slot: current }),
        )
        | (
            Some(MotionBinding::Scale { slot: stored }),
            Some(MotionBinding::Scale { slot: current }),
        )
        | (
            Some(MotionBinding::Rotate { slot: stored }),
            Some(MotionBinding::Rotate { slot: current }),
        )
        | (
            Some(MotionBinding::LayerTranslate { slot: stored }),
            Some(MotionBinding::LayerTranslate { slot: current }),
        )
        | (
            Some(MotionBinding::LayerScale { slot: stored }),
            Some(MotionBinding::LayerScale { slot: current }),
        ) => stored == current,
        _ => false,
    }
}

fn stored_handoff_is_current(app: &mut App, window: WindowId, slot: &AnimationSlot) -> bool {
    let Some(binding) = slot.handoff.as_ref() else {
        return true;
    };
    let AnimationTrack::Node { node, target, .. } = &slot.track else {
        return false;
    };
    match (binding, target) {
        (MotionBinding::Alpha { effect, .. }, AnimationTarget::Opacity(_)) => {
            let Some(state) = app.window_set.windows.get_mut(&window) else {
                return false;
            };
            let tree = state.tree_mut();
            let chain = tree
                .render_slots
                .get(node.index() as usize)
                .map_or(crate::paint::scene::ChainId::NONE, |slot| slot.chain);
            let layer = tree.chains().chain_effect(chain);
            if tree.chains().effect_is_layer(layer) {
                return false;
            }
            tree.chunk_of(*node)
                .is_some_and(|chunk| tree.chunks.chunk_effect(chunk) == *effect)
        }
        (MotionBinding::LayerAlpha { layer_slot, .. }, AnimationTarget::Opacity(_)) => {
            let Some(state) = app.window_set.windows.get_mut(&window) else {
                return false;
            };
            let tree = state.tree_mut();
            let chain = tree
                .render_slots
                .get(node.index() as usize)
                .map_or(crate::paint::scene::ChainId::NONE, |slot| slot.chain);
            let layer = tree.chains().chain_effect(chain);
            if !tree.chains().effect_is_layer(layer) {
                return false;
            }
            crate::render::chain::layer_alpha_slot(layer.index()) == *layer_slot
        }
        (_, target) => {
            let expected = handoff_binding(app, window, *node, *target);
            same_motion_binding(Some(binding), expected.as_ref())
        }
    }
}

pub(crate) fn refresh_handoff_motion(app: &mut App, window: WindowId) {
    let had_handoff = app
        .animation_state
        .animations
        .iter()
        .any(|slot| slot.window == window && slot.handoff.is_some());
    if !had_handoff {
        return;
    }
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    let mut invalidated = false;
    let mut handoff_nodes: Vec<NodeId> = Vec::with_capacity(slots.len());
    let mut invalidated_nodes: Vec<NodeId> = Vec::new();
    for mut slot in slots {
        if slot.window != window {
            keep.push(slot);
            continue;
        }
        let node = match &slot.track {
            AnimationTrack::Node { node, .. } => Some(*node),
            AnimationTrack::Transient { .. } => None,
        };
        if slot.handoff.is_none() {
            keep.push(slot);
            continue;
        }
        if stored_handoff_is_current(app, window, &slot) {
            if let Some(node) = node {
                handoff_nodes.push(node);
            }
            keep.push(slot);
            continue;
        }
        let Some(binding) = slot.handoff.clone() else {
            keep.push(slot);
            continue;
        };
        apply_handoff_value(app, &slot);
        slot.handoff = None;
        release_layer_alpha_slot(app, window, &binding);
        invalidated = true;
        if let Some(node) = node {
            invalidated_nodes.push(node);
        }
        keep.push(slot);
    }
    app.animation_state.animations = keep;
    let table_changed = sync_motion_table(app, window);
    if table_changed || invalidated {
        if let Some(state) = app.window_set.windows.get_mut(&window) {
            let tree = state.tree_mut();
            for node in handoff_nodes {
                tree.mark_paint(node);
            }
            for node in invalidated_nodes {
                tree.mark_paint(node);
            }
        }
        app.wake();
    }
}

pub(crate) fn sync_handoff_completions(app: &mut App, window: WindowId, now: Instant) -> bool {
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    let mut finished = Vec::new();
    for mut slot in slots {
        if slot.window != window || slot.handoff.is_none() {
            keep.push(slot);
            continue;
        }
        if slot.curve.is_loop() {
            keep.push(slot);
            continue;
        }
        if now.saturating_duration_since(slot.start) < slot.curve.duration() {
            keep.push(slot);
            continue;
        }
        if let Some(binding) = slot.handoff.take() {
            release_layer_alpha_slot(app, window, &binding);
        }
        if let AnimationTrack::Node { node, target, .. } = &slot.track {
            match target {
                AnimationTarget::Opacity(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Opacity(*to));
                }
                AnimationTarget::Translate(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Translate(*to));
                }
                AnimationTarget::Scale(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Scale(*to));
                }
                AnimationTarget::Rotate(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Rotate(*to));
                }
                _ => {}
            }
        }
        finished.push(AnimationId::new(slot.window, slot.id));
    }
    let converged = !finished.is_empty();
    app.animation_state.animations = keep;
    if converged {
        sync_motion_table(app, window);
    }
    for id in finished {
        queue_completion(app, id, AnimationEndKind::Finished);
    }
    converged
}

fn take_same_target_slots(app: &mut App, track: &AnimationTrack) -> Vec<AnimationId> {
    let mut replaced = Vec::new();
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.track.same_target(track) {
            catch_up_handoff(app, &slot);
            replaced.push(AnimationId::new(slot.window, slot.id));
        } else {
            keep.push(slot);
        }
    }
    app.animation_state.animations = keep;
    replaced
}

pub(crate) fn dispatch_completions(app: &mut App) {
    dispatch_completions_filtered(app, None);
}

fn dispatch_completions_for_window(app: &mut App, window: WindowId) {
    dispatch_completions_filtered(app, Some(window));
}

fn dispatch_completions_filtered(app: &mut App, window: Option<WindowId>) {
    if app.animation_state.dispatching_completions || app.animation_state.completions.is_empty() {
        return;
    }
    app.note_frame_hook_trigger(crate::app::frame_hook::FrameHookTrigger::AppDirty);
    app.animation_state.dispatching_completions = true;
    if let Some(mut handler) = app.animation_state.complete_handler.take() {
        let mut index = 0;
        while index < app.animation_state.completions.len() {
            let belongs = window
                .is_none_or(|window| app.animation_state.completions[index].id.window() == window);
            if belongs {
                let event = app
                    .animation_state
                    .completions
                    .remove(index)
                    .expect("completion index is live");
                handler(app, event);
            } else {
                index += 1;
            }
        }
        if app.animation_state.complete_handler.is_none() {
            app.animation_state.complete_handler = Some(handler);
        }
    } else if let Some(window) = window {
        app.animation_state
            .completions
            .retain(|event| event.id.window() != window);
    } else {
        app.animation_state.completions.clear();
    }
    app.animation_state.dispatching_completions = false;
}

pub(crate) fn release_scope_animations(app: &mut App, signals: &[SignalId]) {
    let mut released = Vec::new();
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.track.targets_any(signals) {
            catch_up_handoff(app, &slot);
            released.push(AnimationId::new(slot.window, slot.id));
        } else {
            keep.push(slot);
        }
    }
    app.animation_state.animations = keep;
    for id in released {
        queue_completion(app, id, AnimationEndKind::Released);
    }
}

pub(crate) fn drop_completions_for_window(app: &mut App, window: WindowId) {
    app.animation_state
        .completions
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
    app.animation_state.animations.retain_mut(|slot| {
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
    if !app.window_set.windows.contains_key(&window) {
        return Err(EngineError::UnknownWindow { window });
    }
    let id = app.animation_state.next_animation;
    app.animation_state.next_animation = app.animation_state.next_animation.wrapping_add(1);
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
        settle_immediately(app, &track, window, animation, curve.is_loop());
        return Ok(animation);
    }
    let replaced = take_same_target_slots(app, &track);
    app.animation_state.animations.push(AnimationSlot {
        id,
        window,
        track,
        start: app.frame_time,
        curve,
        handoff: None,
    });
    app.wake();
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
    if !app.window_set.windows.contains_key(&window) {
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
    let Some(state) = app.window_set.windows.get(&window) else {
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
    if matches!(target, AnimationTarget::Rotate(_))
        && palette_transform_slot(app, window, node).is_none()
    {
        return Err(EngineError::AnimationTargetInvalid {
            node,
            detail: smol_str::SmolStr::new_static(
                "rotation needs a childless single-chunk palette transform slot",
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
        AnimationTarget::Rotate(_) => AnimatedFrom::Rotate(current_rotation(app, window, node)),
        AnimationTarget::Width(_) | AnimationTarget::Height(_) => {
            AnimatedFrom::Length(current_size(tree, node, target))
        }
        AnimationTarget::Padding(_) => AnimatedFrom::Length(current_padding(tree, node)),
        AnimationTarget::Gap(_) => AnimatedFrom::Length(current_gap(tree, node)),
        AnimationTarget::Clip(_) => {
            return Err(EngineError::AnimationTargetInvalid {
                node,
                detail: smol_str::SmolStr::new_static("clip targets are not implemented"),
            });
        }
    };
    let track = AnimationTrack::Node { node, target, from };
    let id = app.animation_state.next_animation;
    app.animation_state.next_animation = app.animation_state.next_animation.wrapping_add(1);
    let animation = AnimationId::new(window, id);
    let curve = spec.curve();
    if app.reduce_motion() || curve.duration().is_zero() {
        settle_immediately(app, &track, window, animation, curve.is_loop());
        return Ok(animation);
    }
    let replaced = take_same_target_slots(app, &track);
    app.animation_state.animations.push(AnimationSlot {
        id,
        window,
        track,
        start: app.frame_time,
        curve,
        handoff: None,
    });
    app.wake();
    for id in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced);
    }
    Ok(animation)
}

fn current_opacity(app: &App, window: WindowId, node: NodeId) -> f32 {
    if let Some(value) = motion_visual_opacity(app, window, node) {
        return value;
    }
    let Some(tree) = app
        .window_set
        .windows
        .get(&window)
        .map(|state| state.tree())
    else {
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
    app.window_set
        .windows
        .get(&window)
        .map_or(LogicalPoint::ZERO, |state| {
            state.tree().animated_translate_at(node.index() as usize)
        })
}

fn current_scale(app: &App, window: WindowId, node: NodeId) -> crate::math::Vec2 {
    if let Some(value) = motion_visual_scale(app, window, node) {
        return value;
    }
    app.window_set
        .windows
        .get(&window)
        .map_or(crate::math::Vec2::ONE, |state| {
            state.tree().animated_scale_at(node.index() as usize)
        })
}

fn current_rotation(app: &App, window: WindowId, node: NodeId) -> f32 {
    if let Some(value) = motion_visual_rotation(app, window, node) {
        return value;
    }
    app.window_set.windows.get(&window).map_or(0.0, |state| {
        state.tree().animated_rotation_at(node.index() as usize)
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
        (AnimationTarget::Rotate(to), AnimatedFrom::Rotate(from)) => {
            Some(AnimationTarget::Rotate(anim::curve_lerp(from, to, eased)))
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
    let Some(state) = app.window_set.windows.get_mut(&window) else {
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
        AnimationTarget::Rotate(angle) => {
            let old = tree.animated_rotation_at(node.index() as usize);
            let Some(chunk) = tree.chunk_of(node) else {
                return false;
            };
            let Some(data) = tree.chunks.get(chunk) else {
                return false;
            };
            let pivot = chunk_rotation_pivot(data);
            let index = tree.chunks.chunk_translate(chunk);
            let stored = tree.chains().rotation_at(index);
            if old == angle
                && stored == Some(crate::render::chain::TransformRotation { angle, pivot })
            {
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
            tree.set_animated_rotation(node, angle);
            if index == crate::paint::scene::CHUNK_TRANSLATE_NONE {
                tree.force_full_paint();
                tree.mark_paint(node);
                return false;
            }
            let base = tree
                .chains()
                .translate_base_at(index)
                .unwrap_or(LogicalPoint::ZERO);
            let scale = tree.animated_scale_at(node.index() as usize);
            let pivot_world = LogicalPoint::new(
                px(base.x.value() + pivot.x.value() * scale.x),
                px(base.y.value() + pivot.y.value() * scale.y),
            );
            let damage = rotation_sweep_bounds(extent, pivot_world).union(extent);
            if angle == 0.0 {
                tree.chains_mut().clear_rotation_at(index);
            } else {
                tree.chains_mut().set_rotation_at(index, angle, pivot);
            }
            tree.note_damage(node, damage);
            tree.mark_translate_change(node);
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
        AnimationTarget::Clip(_) => false,
    }
}

fn settle_immediately(
    app: &mut App,
    track: &AnimationTrack,
    window: WindowId,
    id: AnimationId,
    is_loop: bool,
) {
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
    app.wake();
    for id in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced);
    }
    if !is_loop {
        queue_completion(app, id, AnimationEndKind::Finished);
    }
}

pub(crate) fn cancel_animation(app: &mut App, id: &AnimationId) -> bool {
    let before = app.animation_state.animations.len();
    let mut cancelled = Vec::new();
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.window == id.window() && slot.id == id.generation() {
            catch_up_handoff(app, &slot);
            cancelled.push(AnimationId::new(slot.window, slot.id));
        } else {
            keep.push(slot);
        }
    }
    app.animation_state.animations = keep;
    for id in cancelled {
        queue_completion(app, id, AnimationEndKind::Cancelled);
    }
    app.animation_state.animations.len() != before
}

#[must_use]
pub(crate) fn animations_running(app: &App, window: WindowId) -> bool {
    app.animation_state
        .animations
        .iter()
        .any(|slot| slot.window == window)
}

#[must_use]
pub(crate) fn needs_service(app: &App, window: WindowId) -> bool {
    animations_running(app, window)
        || app
            .animation_state
            .completions
            .iter()
            .any(|event| event.id.window() == window)
        || super::scroll::has_momentum(app, window)
}

#[cfg(test)]
pub(crate) fn has_animations(app: &App) -> bool {
    !app.animation_state.animations.is_empty()
}

#[cfg(test)]
pub(crate) fn needs_continuous_frames(app: &App) -> bool {
    has_animations(app) || !app.animation_state.scroll_momenta.is_empty()
}

fn finish_at(start: Instant, duration: Duration) -> Option<Instant> {
    start.checked_add(duration)
}

pub(crate) fn completion_deadline(app: &App) -> Option<Instant> {
    let mut deadline: Option<Instant> = None;
    for slot in app.animation_state.animations.iter() {
        if slot.curve.is_loop() {
            continue;
        }
        let Some(finish_at) = finish_at(slot.start, slot.curve.duration()) else {
            continue;
        };
        deadline = Some(deadline.map_or(finish_at, |current| current.min(finish_at)));
    }
    deadline
}

pub(crate) fn deadline_tick(app: &mut App, clock_time: Instant) {
    let previous = app.frame_time;
    let windows: Vec<WindowId> = app.window_set.windows.keys().copied().collect();
    let mut touched = false;
    for window in windows {
        let frame_time = app
            .window_set
            .windows
            .get(&window)
            .and_then(|target| {
                target
                    .frame_clock()
                    .peek_begin_frame()
                    .map(|frame| frame.present_deadline())
            })
            .unwrap_or(clock_time);
        let due = app.animation_state.animations.iter().any(|slot| {
            slot.window == window
                && !slot.curve.is_loop()
                && frame_time.saturating_duration_since(slot.start) >= slot.curve.duration()
        });
        if !due {
            continue;
        }
        app.frame_time = frame_time;
        tick_animations(app, window, frame_time);
        sync_handoff_completions(app, window, frame_time);
        dispatch_completions_for_window(app, window);
        touched = true;
    }
    if touched {
        app.wake();
    }
    app.frame_time = previous;
}

pub(crate) fn mark_nodes_paint(app: &mut App, window: WindowId, nodes: &[NodeId]) {
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        for node in nodes {
            target.tree_mut().mark_bind(*node);
            target.tree_mut().mark_paint(*node);
        }
    }
}

pub(crate) fn tick_animations(app: &mut App, window: WindowId, frame_time: Instant) {
    if !app.animations_running(window) {
        return;
    }
    let compositor = app
        .window_set
        .windows
        .get(&window)
        .is_some_and(crate::window::Window::frames_via_sink);
    let now = frame_time;
    let slots = std::mem::take(&mut app.animation_state.animations);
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
        let done = !curve.is_loop() && elapsed >= curve.duration();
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
                app.wake();
            }
            keep.push(slot);
        } else {
            finished.push(AnimationId::new(slot.window, slot.id));
        }
    }
    app.animation_state.animations = keep;
    if motion_dirty {
        sync_motion_table(app, window);
        app.wake();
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
        AnimationTarget::Rotate(_) => Some(MotionBinding::Rotate {
            slot: palette_transform_slot(app, window, node)?,
        }),
        _ => None,
    }
}

fn rotation_sweep_bounds(
    extent: crate::math::LogicalRect,
    pivot: LogicalPoint,
) -> crate::math::LogicalRect {
    let corners = [
        (extent.origin.x.value(), extent.origin.y.value()),
        (
            extent.origin.x.value() + extent.size.width.value(),
            extent.origin.y.value(),
        ),
        (
            extent.origin.x.value(),
            extent.origin.y.value() + extent.size.height.value(),
        ),
        (
            extent.origin.x.value() + extent.size.width.value(),
            extent.origin.y.value() + extent.size.height.value(),
        ),
    ];
    let radius = corners.iter().fold(0.0f32, |radius, (x, y)| {
        radius.max((x - pivot.x.value()).hypot(y - pivot.y.value()))
    });
    let radius = px(radius.ceil());
    crate::math::LogicalRect::new(
        pivot.x - radius,
        pivot.y - radius,
        radius * 2.0,
        radius * 2.0,
    )
}

fn opacity_handoff_binding(app: &mut App, window: WindowId, node: NodeId) -> Option<MotionBinding> {
    let state = app.window_set.windows.get_mut(&window)?;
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
    let Some(state) = app.window_set.windows.get_mut(&window) else {
        return;
    };
    state
        .tree_mut()
        .chains_mut()
        .clear_layer_alpha_slot(*layer_slot);
}

fn palette_transform_slot(app: &App, window: WindowId, node: NodeId) -> Option<u32> {
    let state = app.window_set.windows.get(&window)?;
    let tree = state.tree();
    if !matches!(
        tree.get(node).map(|target| target.kind()),
        Ok(crate::node::tree::NodeKind::Box
            | crate::node::tree::NodeKind::Image(_)
            | crate::node::tree::NodeKind::Canvas(_))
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
    let state = app.window_set.windows.get(&window)?;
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
            AnimationTarget::Rotate(f32::NAN),
            AnimationTarget::Rotate(f32::INFINITY),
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
    }

    #[test]
    fn a_rotate_target_needs_a_childless_single_chunk_palette_slot() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let (container, _child) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let container = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .size(px(80.0), px(40.0))
                        .build(),
                )
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(tree, root)
                .expect("container");
            let child = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(tree, container)
                .expect("child");
            (container, child)
        };
        let _ = app.drain().expect("warm frame");
        let error = app
            .app_mut()
            .animate(
                window,
                container,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec(),
            )
            .expect_err("有子节点的容器没有调色板旋转通道");
        assert!(
            matches!(error, EngineError::AnimationTargetInvalid { node: rejected, .. } if rejected == container)
        );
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
                .intersects(crate::node::dirty::DirtyFlags::BIND),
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
            app.app_mut()
                .note_frame_hook_trigger(crate::app::frame_hook::FrameHookTrigger::Explicit);
            app.app_mut().run_frame_hook();
        }
        assert_eq!(
            hook_calls.get(),
            5,
            "反向门禁：强制每轮请求 hook ⇒ 计数必须增长（计数器能发现变异）"
        );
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

    #[test]
    fn a_rotate_animation_interpolates_about_the_node_center_and_holds_the_palette_entry() {
        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        let chunk = {
            let tree = app.app().window(window).expect("window").tree();
            tree.chunk_of(node).expect("chunk")
        };
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::PI),
                spec(),
            )
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let _ = app.drain().expect("mid frame");
        let tree = app.app().window(window).expect("window").tree();
        let rotation = tree.animated_rotation_at(node.index() as usize);
        assert!(
            (rotation - std::f32::consts::FRAC_PI_2).abs() < 1e-4,
            "旋转必须按线性曲线插值：{rotation}"
        );
        let index = tree.chunks.chunk_translate(chunk);
        assert_ne!(index, crate::paint::scene::CHUNK_TRANSLATE_NONE);
        let entry = tree.chains().palettes().slot_rotation(index + 1);
        assert!(
            entry[0].abs() < 1e-4 && (entry[1] - 1.0).abs() < 1e-4,
            "调色板旋转入口必须携带 90° 的 cos/sin：{entry:?}"
        );
        assert_eq!(
            [entry[2], entry[3]],
            [20.0, 20.0],
            "枢轴必须是节点盒中心的设备坐标"
        );
        assert_eq!(
            tree.chains().palettes().slot_transform(index + 1),
            [0.0, 0.0, 1.0, 1.0],
            "旋转不得改动仿射入口"
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        let tree = app.app().window(window).expect("window").tree();
        let rotation = tree.animated_rotation_at(node.index() as usize);
        assert!(
            (rotation - std::f32::consts::PI).abs() < 1e-4,
            "终值必须精确落位：{rotation}"
        );
        let entry = tree.chains().palettes().slot_rotation(index + 1);
        assert!(
            (entry[0] + 1.0).abs() < 1e-4 && entry[1].abs() < 1e-4,
            "终值调色板入口必须携带 180° 的 cos/sin：{entry:?}"
        );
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

#[cfg(all(test, feature = "test-support"))]
mod cpu_motion_tests {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::Arc,
        time::{Duration, Instant},
    };

    use crate::{
        app::{AnimatedFrom, AnimationCompletion, AnimationEndKind, AnimationTrack},
        interaction::{AnimationId, AnimationSpec, AnimationTarget, Easing},
        math::{DevicePixelRatio, LogicalPoint, LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{color::Color, style::PaintSpec},
        render::motion::{MotionEvaluation, MotionTable},
        test_support::{
            app::TestApp,
            recording_sink::{RecordingSink, recording_sink},
        },
    };

    type CompletionLog = Rc<RefCell<Vec<AnimationCompletion>>>;

    fn setup() -> (TestApp, NodeId, Arc<RecordingSink>, CompletionLog) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let log: CompletionLog = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&log);
        app.app_mut().on_animation_complete(move |_, event| {
            observed.borrow_mut().push(event);
        });
        let _ = app.drain().expect("warm frame");
        (app, node, sink, log)
    }

    fn animate_opacity(app: &mut TestApp, node: NodeId, to: f32, millis: u64) -> AnimationId {
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Opacity(to),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(millis),
                    easing: Easing::Linear,
                },
            )
            .expect("animate")
    }

    fn tick(app: &mut TestApp, millis: u64) {
        app.app_mut().advance_clock(Duration::from_millis(millis));
        let window = app.window_id();
        let _ = app.app_mut().frame(window).expect("window");
    }

    fn drive_until(app: &mut TestApp, predicate: impl Fn(&TestApp) -> bool) -> bool {
        for _ in 0..200 {
            if predicate(app) {
                return true;
            }
            tick(app, 16);
        }
        predicate(app)
    }

    fn has_handoff(app: &TestApp) -> bool {
        app.app()
            .animation_state
            .animations
            .iter()
            .any(|slot| slot.handoff.is_some())
    }

    fn motion_table(app: &TestApp) -> Arc<MotionTable> {
        app.app()
            .window(app.window_id())
            .and_then(|window| {
                window
                    .pending_scene()
                    .and_then(|scene| scene.motion())
                    .cloned()
            })
            .unwrap_or_default()
    }

    fn palette_slot_of(app: &TestApp, node: NodeId) -> u32 {
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        crate::render::chain::translate_slot(tree.chunks.chunk_translate(chunk))
            .expect("palette transform slot")
    }

    fn evaluation(app: &TestApp) -> MotionEvaluation {
        motion_table(app).evaluate(app.app().clock())
    }

    fn effect_of(app: &TestApp, node: NodeId) -> u32 {
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        tree.chunk_of(node)
            .map_or(crate::paint::scene::CHUNK_EFFECT_NONE, |chunk| {
                tree.chunks.chunk_effect(chunk)
            })
    }

    fn kinds(log: &CompletionLog) -> Vec<AnimationEndKind> {
        log.borrow().iter().map(|event| event.kind).collect()
    }

    fn slot_start(app: &TestApp, id: AnimationId) -> Instant {
        app.app()
            .animation_state
            .animations
            .iter()
            .find(|slot| slot.window == app.window_id() && slot.id == id.generation())
            .expect("animation slot")
            .start
    }

    fn begin_frame_at(app: &mut TestApp, present_deadline: Instant) -> bool {
        let window = app.window_id();
        let period = Duration::from_millis(8);
        let clock = app
            .app()
            .window(window)
            .expect("window")
            .frame_clock()
            .clone();
        assert!(clock.request_frame());
        assert!(clock.note_vsync(present_deadline - period, period));
        app.app_mut()
            .begin_frame_tick()
            .expect("begin frame tick")
            .built
            > 0
    }

    #[test]
    fn an_opacity_animation_hands_off_to_cpu_motion_frames() {
        let (mut app, node, sink, _log) = setup();
        animate_opacity(&mut app, node, 0.25, 400);
        assert!(
            drive_until(&mut app, has_handoff),
            "opacity 动画必须交棒给 CPU 运动求值"
        );
        let effect = effect_of(&app, node);
        assert_ne!(effect, crate::paint::scene::CHUNK_EFFECT_NONE);
        let frames_before = sink.frames();
        tick(&mut app, 16);
        tick(&mut app, 16);
        assert!(
            sink.frames() > frames_before,
            "交棒之后 UI 泵必须持续提交 CPU 求值的动画面"
        );
        let alphas = sink.first_alphas();
        let motion: Vec<f32> = alphas
            .iter()
            .copied()
            .filter(|alpha| *alpha < 0.999)
            .collect();
        assert!(motion.len() >= 2, "必须出现多个中间 α：{alphas:?}");
        assert!(
            motion.windows(2).all(|pair| pair[1] <= pair[0]),
            "调色板 α 必须单调下降：{motion:?}"
        );
    }

    #[test]
    fn a_handed_off_animation_completes_analytically_exactly_once() {
        let (mut app, node, _sink, log) = setup();
        animate_opacity(&mut app, node, 0.25, 80);
        assert!(drive_until(&mut app, has_handoff));
        assert!(
            drive_until(&mut app, |_app| !kinds(&log).is_empty()),
            "到达解析完成时刻必须派发完成"
        );
        let window = app.window_id();
        let effect = effect_of(&app, node);
        assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
        let tree = app.app().window(window).expect("window").tree();
        assert!(
            (tree.chains().palettes().alpha(effect) - 0.25).abs() < 1e-4,
            "收敛后权威调色板必须停在终值"
        );
        assert!(
            app.app().animation_state.animations.is_empty(),
            "完成的动画槽必须移除"
        );
        assert!(
            !app.app().needs_continuous_frames(),
            "收敛之后不得再要求连续帧"
        );
        tick(&mut app, 16);
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "完成只允许派发一次"
        );
    }

    #[test]
    fn completion_fires_with_the_clock_paused() {
        let (mut app, node, _sink, log) = setup();
        animate_opacity(&mut app, node, 0.25, 100);
        tick(&mut app, 16);
        tick(&mut app, 16);
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .frame_clock()
            .pause();
        app.app_mut().advance_clock(Duration::from_millis(200));
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "最小化/遮挡（无 BeginFrame）也必须按解析时刻完成"
        );
        app.app_mut().advance_clock(Duration::from_millis(200));
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "完成不得重复"
        );
    }

    #[test]
    fn cancelling_a_handed_off_animation_delivers_cancelled_once() {
        let (mut app, node, _sink, log) = setup();
        let id = animate_opacity(&mut app, node, 0.25, 1000);
        assert!(drive_until(&mut app, has_handoff));
        tick(&mut app, 16);
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("frame");
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Cancelled],
            "取消必须恰好派发一次 Cancelled"
        );
    }

    #[test]
    fn replacing_a_handed_off_animation_delivers_replaced_then_finished() {
        let (mut app, node, _sink, log) = setup();
        let first = animate_opacity(&mut app, node, 0.25, 1000);
        assert!(drive_until(&mut app, has_handoff));
        let second = animate_opacity(&mut app, node, 0.5, 100);
        let _ = app.drain().expect("replace frame");
        let replaced: Vec<_> = log
            .borrow()
            .iter()
            .filter(|event| event.kind == AnimationEndKind::Replaced)
            .map(|event| event.id)
            .collect();
        assert_eq!(replaced, vec![first], "旧动画必须恰好派发一次 Replaced");
        assert!(
            drive_until(&mut app, |_app| {
                log.borrow()
                    .iter()
                    .any(|event| event.id == second && event.kind == AnimationEndKind::Finished)
            }),
            "替换后的动画必须完成"
        );
        assert_eq!(
            log.borrow()
                .iter()
                .filter(|event| event.id == second)
                .count(),
            1,
            "新动画必须恰好完成一次"
        );
    }

    #[test]
    fn removing_the_node_delivers_removed_once() {
        let (mut app, node, _sink, log) = setup();
        let _id = animate_opacity(&mut app, node, 0.25, 1000);
        assert!(drive_until(&mut app, has_handoff));
        let window = app.window_id();
        let _ = app.app_mut().remove_node(window, node);
        let _ = app.drain().expect("remove frame");
        assert_eq!(kinds(&log), vec![AnimationEndKind::Removed]);
    }

    #[test]
    fn a_translate_animation_hands_off_through_the_palette_transform_slot() {
        let (mut app, node, sink, log) = setup();
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(16.0), px(0.0))),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(200),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "平移必须交棒");
        tick(&mut app, 16);
        let ids = sink.requests();
        assert!(
            ids.iter().any(|request| !request.bounds_reliable),
            "平移交棒后的 CPU 动画面必须标记 bounds 不可靠"
        );
        tick(&mut app, 16);
        let frame = sink.requests().pop().expect("motion frame");
        let palette = frame.palette.expect("交棒帧必须发布调色板补丁");
        assert!(
            palette.transform_epoch() > 0,
            "平移必须写入调色板 transform 表"
        );
        assert!(
            drive_until(&mut app, |_app| !kinds(&log).is_empty()),
            "平移动画必须完成"
        );
    }

    #[test]
    fn a_spring_scale_handoff_settles_to_the_target_and_completes() {
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        let spring = crate::interaction::Spring::new(220.0, 10.0, 1.0).expect("spring");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::scale(2.0),
                AnimationSpec::spring(spring),
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "spring 必须交棒");
        let _ = evaluation(&app);
        assert!(
            drive_until(&mut app, |_app| !kinds(&log).is_empty()),
            "spring 必须完成"
        );
        let tree = app.app().window(window).expect("window").tree();
        let scale = tree.animated_scale_at(node.index() as usize);
        assert!(
            (scale.x - 2.0).abs() < 1e-3 && (scale.y - 2.0).abs() < 1e-3,
            "spring 收敛后必须钉在目标缩放：{scale:?}"
        );
    }

    #[test]
    fn a_rotate_animation_hands_off_and_samples_exactly_at_the_present_deadline() {
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        let duration = Duration::from_millis(200);
        let id = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::PI),
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "旋转必须交棒");
        let start = slot_start(&app, id);
        let slot = palette_slot_of(&app, node);
        let expected = std::f32::consts::PI * 33.0 / 200.0;
        let deadline = start + Duration::from_millis(33);
        let table = motion_table(&app);
        let (angle, pivot) = table
            .evaluate(deadline)
            .rotation_for(slot)
            .expect("motion 表必须携带旋转轨道");
        assert!(
            (angle - expected).abs() < 1e-4,
            "motion 表必须在任意帧时刻精确采样角（不取整）：{angle} vs {expected}"
        );
        assert_eq!(pivot, [20.0, 20.0], "枢轴在交棒时固定为节点盒中心设备坐标");
        let scene = Arc::clone(app.pending_scene().expect("scene"));
        let expanded =
            crate::render::compose::expand_at(&scene, deadline, deadline).expect("expand_at");
        let entry = expanded
            .payload
            .palette()
            .expect("palette")
            .slot_rotation(slot);
        assert!(
            (entry[0] - expected.cos()).abs() < 1e-4 && (entry[1] - expected.sin()).abs() < 1e-4,
            "调色板 patched 入口必须按 present_deadline 写 cos/sin：{entry:?}"
        );
        assert_eq!([entry[2], entry[3]], [20.0, 20.0]);
        assert!(
            drive_until(&mut app, |_app| !kinds(&log).is_empty()),
            "旋转必须完成"
        );
        assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
        let tree = app.app().window(window).expect("window").tree();
        let rotation = tree.animated_rotation_at(node.index() as usize);
        assert!(
            (rotation - std::f32::consts::PI).abs() < 1e-4,
            "完成后 UI 权威值必须落终值：{rotation}"
        );
    }

    #[test]
    fn a_loop_rotation_never_completes_and_wraps_seamlessly() {
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        let period = Duration::from_millis(400);
        let id = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::TAU),
                AnimationSpec::loop_tween(period),
            )
            .expect("animate loop");
        assert!(drive_until(&mut app, has_handoff), "循环旋转必须交棒");
        let start = slot_start(&app, id);
        assert!(
            super::completion_deadline(app.app()).is_none(),
            "循环动画不得产生完成期限（否则会伪造一次唤醒）"
        );
        for _ in 0..30 {
            tick(&mut app, 16);
        }
        assert!(app.app().animations_running(window), "循环动画必须持续存活");
        assert!(
            kinds(&log).is_empty(),
            "循环动画不得派发 Finished：{:?}",
            kinds(&log)
        );
        let table = motion_table(&app);
        let slot = palette_slot_of(&app, node);
        let before = table
            .evaluate(start + period - Duration::from_millis(1))
            .rotation_for(slot)
            .expect("loop rotation")
            .0;
        let after = table
            .evaluate(start + period + Duration::from_millis(1))
            .rotation_for(slot)
            .expect("loop rotation")
            .0;
        assert!(
            (before - std::f32::consts::TAU * 0.9975).abs() < 1.0e-3,
            "周期末尾必须逼近一整圈：{before}"
        );
        assert!(
            after < std::f32::consts::TAU * 0.01,
            "越过周期终点必须无缝回绕：{after}"
        );
        let delta = (before - after).abs() % std::f32::consts::TAU;
        let wrapped = delta.min(std::f32::consts::TAU - delta);
        assert!(
            wrapped < 0.05,
            "回绕前后角度必须对模 TAU 连续：{before} -> {after}（模差 {wrapped}）"
        );
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("cancel frame");
        assert!(!app.app().animations_running(window), "取消后不得再服务");
        assert_eq!(kinds(&log), vec![AnimationEndKind::Cancelled]);
    }

    #[test]
    fn a_loop_settled_by_reduce_motion_does_not_report_finished() {
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        app.app_mut().set_reduce_motion(true);
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::TAU),
                AnimationSpec::loop_tween(Duration::from_millis(400)),
            )
            .expect("reduce-motion loop lands immediately");
        super::dispatch_completions(app.app_mut());
        assert!(
            kinds(&log).is_empty(),
            "无限循环在 reduce_motion 下落终值不得派发 Finished：{:?}",
            kinds(&log)
        );
        assert!(
            !app.app().animations_running(window),
            "reduce_motion 的循环不得留下动画槽"
        );
        let tree = app.app().window(window).expect("window").tree();
        let rotation = tree.animated_rotation_at(node.index() as usize);
        assert!(
            (rotation - std::f32::consts::TAU).abs() < 1.0e-4,
            "reduce_motion 必须精确落到循环终值：{rotation}"
        );
    }

    #[test]
    fn a_rotate_handoff_catches_up_the_pivot_to_the_new_dpr() {
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::PI),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "旋转必须交棒");
        let slot = palette_slot_of(&app, node);
        app.set_dpr(DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("dpi frame");
        let table = motion_table(&app);
        let evaluation = table.evaluate(app.app().clock());
        let (_, pivot) = evaluation.rotation_for(slot).expect("rotation track");
        assert_eq!(
            pivot,
            [40.0, 40.0],
            "DPR 变更后旋转枢轴必须按新 DPR 重算（节点中心 20,20 × 2）"
        );
        assert!(
            drive_until(&mut app, |_app| !kinds(&log).is_empty()),
            "DPR 变更后旋转交棒必须收口且完成"
        );
        assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
    }

    #[test]
    fn a_rotate_handoff_follows_a_layout_move_without_drifting() {
        let (mut app, node, _sink, _log) = setup();
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::TAU),
                AnimationSpec::loop_tween(Duration::from_millis(400)),
            )
            .expect("animate loop");
        assert!(drive_until(&mut app, has_handoff), "循环旋转必须交棒");
        let slot = palette_slot_of(&app, node);
        let pivot_before = motion_table(&app)
            .evaluate(app.app().clock())
            .rotation_for(slot)
            .expect("rotation track")
            .1;
        assert_eq!(pivot_before, [20.0, 20.0], "交棒枢轴 = 节点中心");

        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_layout_override(
                node,
                Some(crate::layout::LayoutOverride::new(LogicalRect::new(
                    px(50.0),
                    px(20.0),
                    px(40.0),
                    px(40.0),
                ))),
            )
            .expect("move node");
        tick(&mut app, 16);
        tick(&mut app, 16);
        let slot = palette_slot_of(&app, node);
        let pivot_after = motion_table(&app)
            .evaluate(app.app().clock())
            .rotation_for(slot)
            .expect("rotation track after move")
            .1;
        assert_eq!(
            pivot_after,
            [70.0, 40.0],
            "布局移动后旋转枢轴必须跟随新的设备中心"
        );
        for _ in 0..4 {
            tick(&mut app, 16);
        }
        let pivot_later = motion_table(&app)
            .evaluate(app.app().clock())
            .rotation_for(slot)
            .expect("rotation track after loop")
            .1;
        assert_eq!(pivot_later, pivot_after, "循环旋转不得随帧漂移枢轴");
    }

    #[test]
    fn a_rebaked_chunk_invalidates_its_palette_handoff() {
        use crate::paint::style_builder::StyleBuilder;

        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink);
        let container = {
            let w = app.app_mut().window_mut(window).expect("window");
            let root = w.tree().root();
            NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(200.0), px(200.0)).build())
                .build(w.tree_mut(), root)
                .expect("container")
        };
        let node = {
            let w = app.app_mut().window_mut(window).expect("window");
            NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(40.0), px(40.0)).build())
                .paint(crate::paint::style::PaintSpec {
                    background: Color::WHITE,
                    ..crate::paint::style::PaintSpec::default()
                })
                .build(w.tree_mut(), container)
                .expect("node")
        };
        let _ = app.drain().expect("warm frame");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(40.0), px(0.0))),
                AnimationSpec::loop_tween(Duration::from_millis(400)),
            )
            .expect("animate loop");
        assert!(drive_until(&mut app, has_handoff), "平移循环必须交棒");
        let chunk = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .chunk_of(node)
            .expect("chunk");
        assert_ne!(
            app.app()
                .window(window)
                .expect("window")
                .tree()
                .chunks
                .chunk_translate(chunk),
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "交棒前提：chunk 必须已外部化"
        );

        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style(
                container,
                StyleBuilder::new()
                    .size(px(200.0), px(200.0))
                    .overflow_hidden()
                    .build(),
            )
            .expect("clip container");
        let _ = app.drain().expect("rebake frame");
        let _ = app.drain().expect("revalidate frame");

        let tree = app.app().window(window).expect("window").tree();
        assert_eq!(
            tree.chunks.chunk_translate(chunk),
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "祖先裁剪后 chunk 必须重烘焙为非外部"
        );
        assert!(
            !has_handoff(&app),
            "chunk 重烘焙后必须丢弃失效的 palette 绑定"
        );
        assert!(
            app.app().animations_running(window),
            "palette 绑定失效不得取消循环动画"
        );
        assert!(motion_table(&app).is_empty(), "失效绑定不得留在 motion 表");

        let before = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .animated_translate_at(node.index() as usize);
        tick(&mut app, 16);
        tick(&mut app, 16);
        let after = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .animated_translate_at(node.index() as usize);
        assert_ne!(before, after, "绑定失效后 UI 回退路径必须继续推进循环动画");
    }

    #[test]
    fn a_dpi_change_catches_up_the_handoff_and_completes() {
        let (mut app, node, _sink, log) = setup();
        animate_opacity(&mut app, node, 0.25, 400);
        assert!(drive_until(&mut app, has_handoff));
        app.set_dpr(DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("dpi frame");
        assert!(
            drive_until(&mut app, |_app| !kinds(&log).is_empty()),
            "DPR 变更后交棒必须收口且完成"
        );
        assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
    }

    #[test]
    fn a_window_without_a_frame_sink_finishes_on_the_frame_path() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let log: CompletionLog = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&log);
        app.app_mut().on_animation_complete(move |_, event| {
            observed.borrow_mut().push(event);
        });
        let _ = app.drain().expect("warm frame");
        animate_opacity(&mut app, node, 0.25, 100);
        for _ in 0..12 {
            tick(&mut app, 16);
        }
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "无 sink 的窗口必须在 UI 帧路径上按解析时刻完成"
        );
        assert!(!app.app().needs_continuous_frames());
    }

    #[test]
    fn a_stalled_handed_off_animation_completes_from_the_deadline_tick() {
        let (mut app, node, sink, log) = setup();
        animate_opacity(&mut app, node, 0.25, 100);
        assert!(drive_until(&mut app, has_handoff));
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .frame_clock()
            .pause();
        let frames = sink.frames();
        app.app_mut().advance_clock(Duration::from_millis(120));
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "交棒动画在无帧窗口上必须由完成期限收口"
        );
        assert_eq!(sink.frames(), frames, "完成本身不得伪造动画面");
    }

    #[test]
    fn an_animation_samples_exactly_at_the_begin_frame_present_deadline() {
        let (mut app, node, _sink, _log) = setup();
        let id = animate_opacity(&mut app, node, 0.0, 40_000);
        let start = slot_start(&app, id);
        let deadline = start + Duration::from_secs(10);
        assert!(
            begin_frame_at(&mut app, deadline),
            "持 token 的窗口必须构建帧"
        );
        let opacity = animated_opacity(&app, node);
        assert!(
            (opacity - 0.75).abs() < 1e-4,
            "40s 线性动画在 deadline=start+10s 时必须采样为 0.75，实际 {opacity}"
        );
    }

    #[test]
    fn an_animation_completes_at_the_present_deadline_not_at_the_wall_clock() {
        let (mut app, node, _sink, log) = setup();
        let id = animate_opacity(&mut app, node, 0.25, 100);
        let start = slot_start(&app, id);
        assert!(
            begin_frame_at(&mut app, start + Duration::from_millis(99)),
            "第一帧必须构建"
        );
        assert!(kinds(&log).is_empty(), "deadline 早于完成时刻不得判定完成");
        assert!(
            begin_frame_at(&mut app, start + Duration::from_millis(100)),
            "完成帧必须构建"
        );
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "完成必须在 present_deadline == 解析完成时刻的帧上判定"
        );
        let opacity = animated_opacity(&app, node);
        assert!(
            (opacity - 0.25).abs() < 1e-4,
            "完成帧必须落在终值：{opacity}"
        );
    }

    #[test]
    fn the_deadline_pump_uses_the_pending_begin_frame_deadline() {
        let (mut app, node, _sink, log) = setup();
        let id = animate_opacity(&mut app, node, 0.25, 100);
        let window = app.window_id();
        let start = slot_start(&app, id);
        let period = Duration::from_millis(8);
        let deadline = start + Duration::from_secs(5) + period;
        let clock = app
            .app()
            .window(window)
            .expect("window")
            .frame_clock()
            .clone();
        assert!(clock.request_frame());
        assert!(clock.note_vsync(deadline - period, period));
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "有 BeginFrame 时完成判定必须用其 present_deadline，而不是未推进的 wall clock"
        );
        assert_eq!(
            app.app().clock(),
            start,
            "墙钟未推进也必须完成：完成判定不得读 wall clock"
        );
    }

    #[test]
    fn a_plain_animation_cancelled_before_handoff_reports_cancelled_once() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let log: CompletionLog = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&log);
        app.app_mut().on_animation_complete(move |_, event| {
            observed.borrow_mut().push(event);
        });
        let _ = app.drain().expect("warm frame");
        let id = animate_opacity(&mut app, node, 0.25, 400);
        tick(&mut app, 16);
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("frame");
        assert_eq!(kinds(&log), vec![AnimationEndKind::Cancelled]);
    }

    #[test]
    fn two_windows_keep_independent_cpu_motion_tables() {
        let mut app = TestApp::new();
        let first = app.window_id();
        let second = app
            .app_mut()
            .try_create_window(crate::window::WindowOptions::default())
            .expect("second window");
        for window in [first, second] {
            let sink = recording_sink();
            app.app_mut()
                .window_mut(window)
                .expect("window")
                .attach_frame_sink(sink);
            let root = app.app().window(window).expect("window").tree().root();
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(
                    app.app_mut().window_mut(window).expect("window").tree_mut(),
                    root,
                )
                .expect("node");
        }
        let _ = app.drain().expect("warm first");
        let log: CompletionLog = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&log);
        app.app_mut().on_animation_complete(move |_, event| {
            observed.borrow_mut().push(event);
        });
        for window in [first, second] {
            let root = app.app().window(window).expect("window").tree().root();
            let node = app
                .app()
                .window(window)
                .expect("window")
                .tree()
                .child_at(root, 0)
                .expect("node");
            app.app_mut()
                .animate(
                    window,
                    node,
                    AnimationTarget::Opacity(0.25),
                    AnimationSpec::Tween {
                        duration: Duration::from_millis(100),
                        easing: Easing::Linear,
                    },
                )
                .expect("animate");
        }
        for _ in 0..40 {
            let _ = app.app_mut().frame(first).expect("first");
            let _ = app.app_mut().frame(second).expect("second");
            if log.borrow().len() >= 2 {
                break;
            }
            app.app_mut().advance_clock(Duration::from_millis(16));
        }
        assert_eq!(
            log.borrow()
                .iter()
                .filter(|event| event.kind == AnimationEndKind::Finished)
                .count(),
            2,
            "两个窗口的动画面板互不干扰且各自恰好完成一次"
        );
    }

    #[test]
    fn deadline_completion_callbacks_use_their_own_window_frame_time() {
        use std::{cell::Cell, rc::Rc};

        let mut app = TestApp::new();
        let first = app.window_id();
        let second = app
            .app_mut()
            .try_create_window(crate::window::WindowOptions::default())
            .expect("second window");
        for window in [first, second] {
            let root = app.app().window(window).expect("window").tree().root();
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(
                    app.app_mut().window_mut(window).expect("window").tree_mut(),
                    root,
                )
                .expect("node");
        }
        let start = app.app().clock();
        for window in [first, second] {
            let root = app.app().window(window).expect("window").tree().root();
            let node = app
                .app()
                .window(window)
                .expect("window")
                .tree()
                .child_at(root, 0)
                .expect("node");
            app.app_mut()
                .animate(
                    window,
                    node,
                    AnimationTarget::Opacity(0.5),
                    AnimationSpec::Tween {
                        duration: Duration::from_millis(100),
                        easing: Easing::Linear,
                    },
                )
                .expect("animate");
        }
        let seen: Rc<Cell<(Option<Instant>, Option<Instant>)>> = Rc::new(Cell::new((None, None)));
        let observed = Rc::clone(&seen);
        app.app_mut().on_animation_complete(move |app, event| {
            let recorded = app.frame_time();
            let (mut first_seen, mut second_seen) = observed.get();
            if event.id.window() == first {
                first_seen = Some(recorded);
            } else {
                second_seen = Some(recorded);
            }
            observed.set((first_seen, second_seen));
        });
        let period = Duration::from_millis(8);
        let first_deadline = start + Duration::from_secs(1);
        let second_deadline = start + Duration::from_secs(9);
        for (window, deadline) in [(first, first_deadline), (second, second_deadline)] {
            let clock = app
                .app()
                .window(window)
                .expect("window")
                .frame_clock()
                .clone();
            assert!(clock.request_frame());
            assert!(clock.note_vsync(deadline - period, period));
        }
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            seen.get(),
            (Some(first_deadline), Some(second_deadline)),
            "每个窗口的完成回调必须看到自己的 present_deadline"
        );
    }

    fn setup_with_style_opacity(opacity: f32) -> (TestApp, NodeId, Arc<RecordingSink>) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("window").tree().root();
        let style = crate::paint::style_builder::StyleBuilder::new()
            .size(px(40.0), px(40.0))
            .build();
        let node = NodeBuilder::boxed()
            .style(style)
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .set_style_patch(
                node,
                crate::paint::style::StylePatch {
                    opacity: Some(opacity),
                    ..crate::paint::style::StylePatch::default()
                },
            );
        let _ = app.drain().expect("warm frame");
        let _ = app.drain().expect("style warm frame");
        (app, node, sink)
    }

    fn current_handoff_slot(app: &TestApp) -> (Instant, Duration, f32) {
        let slot = app
            .app()
            .animation_state
            .animations
            .iter()
            .find(|slot| slot.handoff.is_some())
            .expect("handoff slot");
        let start = slot.start;
        let duration = slot.curve.duration();
        let elapsed = app.app().clock().saturating_duration_since(start);
        let fraction = if duration.is_zero() {
            1.0
        } else {
            (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
        };
        (start, duration, fraction)
    }

    fn animated_opacity(app: &TestApp, node: NodeId) -> f32 {
        app.app()
            .window(app.window_id())
            .expect("window")
            .tree()
            .animated_opacity_at(node.index() as usize)
    }

    fn tree_palette_alpha(app: &TestApp, effect: u32) -> f32 {
        app.app()
            .window(app.window_id())
            .expect("window")
            .tree()
            .chains()
            .palettes()
            .alpha(effect)
    }

    fn translate_slot_of(app: &TestApp, node: NodeId) -> u32 {
        let tree = app.app().window(app.window_id()).expect("window").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        let translate = tree.chunks.chunk_translate(chunk);
        crate::render::chain::translate_slot(translate).expect("translate slot")
    }

    #[test]
    fn an_extreme_tween_duration_never_panics_the_completion_deadline() {
        let (mut app, node, _sink, _log) = setup();
        let window = app.window_id();
        let id = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Opacity(0.5),
                AnimationSpec::Tween {
                    duration: Duration::MAX,
                    easing: Easing::Linear,
                },
            )
            .expect("extreme duration animation");
        let _ = app.app().next_wake_deadline();
        tick(&mut app, 16);
        app.app_mut().tick_animation_deadlines();
        let _ = app.app().next_wake_deadline();
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("frame");
    }

    #[test]
    fn cancelling_a_handed_off_animation_catches_up_the_current_curve_value() {
        let (mut app, node, _sink, log) = setup();
        let id = animate_opacity(&mut app, node, 0.25, 400);
        assert!(drive_until(&mut app, has_handoff));
        let (handoff_start, handoff_duration) = {
            let slot = app
                .app()
                .animation_state
                .animations
                .iter()
                .find(|slot| slot.handoff.is_some())
                .expect("handoff slot");
            (slot.start, slot.curve.duration())
        };
        let handoff_clock = app.app().clock();
        let handoff_fraction = handoff_clock
            .saturating_duration_since(handoff_start)
            .as_secs_f32()
            / handoff_duration.as_secs_f32();
        let handoff_value = 1.0 + (0.25 - 1.0) * handoff_fraction.clamp(0.0, 1.0);
        let before = animated_opacity(&app, node);
        assert!(
            (before - handoff_value).abs() < 1e-3,
            "交棒瞬间 tree 冻结值必须等于曲线值：{before} vs {handoff_value}"
        );
        tick(&mut app, 16);
        tick(&mut app, 16);
        let (_, _, cancel_fraction) = current_handoff_slot(&app);
        let expected = 1.0 + (0.25 - 1.0) * cancel_fraction;
        let effect = effect_of(&app, node);
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("cancel frame");
        assert_eq!(kinds(&log), vec![AnimationEndKind::Cancelled]);
        let caught_up = animated_opacity(&app, node);
        assert!(
            (caught_up - expected).abs() < 1e-3,
            "取消必须先 catch-up 取消时刻的曲线值（{caught_up} vs {expected}）"
        );
        assert!(
            (caught_up - before).abs() < 0.1,
            "catch-up 不得跳回起点或大跨度跳变（{caught_up} vs 冻结值 {before}）"
        );
        assert!(
            (tree_palette_alpha(&app, effect) - expected).abs() < 1e-3,
            "取消后权威调色板 α 必须等于取消时刻动画值"
        );
    }

    #[test]
    fn replacing_a_handed_off_animation_starts_from_the_current_visual_value() {
        let (mut app, node, _sink, _log) = setup();
        let first = animate_opacity(&mut app, node, 0.25, 400);
        assert!(drive_until(&mut app, has_handoff));
        tick(&mut app, 16);
        tick(&mut app, 16);
        tick(&mut app, 16);
        tick(&mut app, 16);
        let (_, _, replace_fraction) = current_handoff_slot(&app);
        let expected_from = 1.0 + (0.25 - 1.0) * replace_fraction;
        let before = animated_opacity(&app, node);
        let second = animate_opacity(&mut app, node, 0.9, 400);
        assert_ne!(first, second);
        let slot = app
            .app()
            .animation_state
            .animations
            .iter()
            .find(|slot| slot.id == second.generation())
            .expect("new slot");
        let from = {
            let AnimationTrack::Node { from, .. } = &slot.track else {
                panic!("expected node animation")
            };
            let AnimatedFrom::Opacity(from) = from else {
                panic!("expected opacity from")
            };
            *from
        };
        assert!(
            (from - expected_from).abs() < 1e-3,
            "替换后新动画必须从替换时刻的视觉权威值起跳（{from} vs {expected_from}）"
        );
        assert!(
            (from - before).abs() < 0.2 && from <= before + 1e-3,
            "交棒中重新动画必须从当前视觉值继续（{from} vs 冻结值 {before}）"
        );
        tick(&mut app, 16);
        let after = animated_opacity(&app, node);
        assert!(
            (after - from).abs() < 0.05,
            "替换后的第一帧值必须连续：{after} vs {from}"
        );
        assert!(
            after > from - 1e-3,
            "新目标更亮，动画必须从当前视觉值朝新目标推进：{after} vs {from}"
        );
    }

    #[test]
    fn a_dpi_change_during_a_translate_handoff_rescales_without_jumping() {
        let (mut app, node, _sink, _log) = setup();
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(30.0), px(10.0))),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(200),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff));
        tick(&mut app, 16);
        tick(&mut app, 16);
        let (_, _, fraction) = current_handoff_slot(&app);
        let expected = LogicalPoint::new(px(30.0 * fraction), px(10.0 * fraction));
        let tree = app.app().window(window).expect("window").tree();
        let before = tree.animated_translate_at(node.index() as usize);
        assert!(
            (before.x.value() - expected.x.value()).abs() < 1e-3
                && (before.y.value() - expected.y.value()).abs() < 1e-3,
            "交棒中逻辑平移必须等于曲线值：{before:?} vs {expected:?}"
        );
        app.set_dpr(DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("dpi frame");
        let tree = app.app().window(window).expect("window").tree();
        let after = tree.animated_translate_at(node.index() as usize);
        assert!(
            (after.x.value() - expected.x.value()).abs() < 1e-3
                && (after.y.value() - expected.y.value()).abs() < 1e-3,
            "DPR 变化后逻辑平移不得跳变：{after:?} vs {expected:?}"
        );
        for _ in 0..40 {
            tick(&mut app, 16);
            if !has_handoff(&app) {
                break;
            }
        }
        let tree = app.app().window(window).expect("window").tree();
        let end = tree.animated_translate_at(node.index() as usize);
        assert!(
            (end.x.value() - 30.0).abs() < 1e-3 && (end.y.value() - 10.0).abs() < 1e-3,
            "DPR 变化后仍必须收敛到目标平移：{end:?}"
        );
    }

    #[test]
    fn the_handoff_palette_alpha_equals_an_independently_computed_curve_value() {
        let (mut app, node, sink, _log) = setup();
        animate_opacity(&mut app, node, 0.25, 400);
        assert!(drive_until(&mut app, has_handoff));
        tick(&mut app, 16);
        tick(&mut app, 16);
        let effect = effect_of(&app, node);
        let (_, duration, fraction) = current_handoff_slot(&app);
        assert!(!duration.is_zero());
        let expected = 1.0 + (0.25 - 1.0) * fraction;
        let palette = sink.last_palette().expect("motion frame palette");
        let patched = palette.alpha(effect);
        assert!(
            (patched - expected).abs() < 1e-3,
            "调色板 α 必须等于手工计算的曲线值：{patched} vs {expected}（fraction={fraction}）"
        );
        assert!(patched < 1.0 - 1e-3, "交棒中 α 必须已离开起点");
    }

    #[test]
    fn a_style_alpha_base_is_preserved_by_the_cpu_motion_palette() {
        let (mut app, node, _sink) = setup_with_style_opacity(0.5);
        animate_opacity(&mut app, node, 0.25, 80);
        assert!(drive_until(&mut app, has_handoff));
        for _ in 0..40 {
            tick(&mut app, 16);
            if !has_handoff(&app) {
                break;
            }
        }
        let effect = effect_of(&app, node);
        let expected = 0.5 * 0.25;
        let tree = tree_palette_alpha(&app, effect);
        assert!(
            (tree - expected).abs() < 1e-3,
            "终态权威调色板 α = 样式 α 0.5 × 动画通道 0.25 = {expected}，实际 {tree}"
        );
    }

    #[test]
    fn a_translate_handoff_exposes_the_independently_computed_device_value() {
        let (mut app, node, sink, _log) = setup();
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(30.0), px(10.0))),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(200),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff));
        tick(&mut app, 16);
        tick(&mut app, 16);
        let (_, _, fraction) = current_handoff_slot(&app);
        let expected = [30.0 * fraction, 10.0 * fraction];
        let slot = translate_slot_of(&app, node);
        let palette = sink.last_palette().expect("motion frame palette");
        let device = palette.slot_translate(slot);
        assert!(
            (device[0] - expected[0]).abs() <= 0.5 && (device[1] - expected[1]).abs() <= 0.5,
            "调色板 transform 必须等于独立计算的设备平移：{device:?} vs {expected:?}"
        );
        assert!(device[1] > 0.5, "交棒中平移必须已离开起点");
    }

    #[test]
    fn nested_parent_and_child_opacity_handoffs_patch_independent_palette_slots() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("window").tree().root();
        let parent_style = crate::paint::style_builder::StyleBuilder::new()
            .relative()
            .size(px(40.0), px(40.0))
            .build();
        let parent = NodeBuilder::boxed()
            .style(parent_style)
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
            .layout_override(LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)))
            .paint(PaintSpec {
                background: Color::srgb(1.0, 0.0, 0.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                parent,
            )
            .expect("child");
        let _ = app.drain().expect("warm frame");
        for (node, to) in [(parent, 0.4f32), (child, 0.6f32)] {
            app.app_mut()
                .animate(
                    window,
                    node,
                    AnimationTarget::Opacity(to),
                    AnimationSpec::Tween {
                        duration: Duration::from_millis(80),
                        easing: Easing::Linear,
                    },
                )
                .expect("animate");
        }
        for _ in 0..60 {
            tick(&mut app, 16);
            if app.app().animation_state.animations.is_empty() {
                break;
            }
        }
        assert!(
            app.app().animation_state.animations.is_empty(),
            "父子动画必须都收敛"
        );
        let parent_effect = effect_of(&app, parent);
        let child_effect = effect_of(&app, child);
        assert!(
            (tree_palette_alpha(&app, parent_effect) - 0.4).abs() < 1e-3,
            "父节点调色板 α 必须收敛到自身目标"
        );
        let child_alpha = tree_palette_alpha(&app, child_effect);
        assert!(
            (child_alpha - 0.4 * 0.6).abs() < 1e-3,
            "子节点调色板 α = 父 α 0.4 × 子目标 0.6 = 0.24，实际 {child_alpha}"
        );
    }

    #[test]
    fn the_composer_clears_its_motion_table_when_the_handoff_completes() {
        let (mut app, node, sink, _log) = setup();
        animate_opacity(&mut app, node, 0.25, 80);
        assert!(drive_until(&mut app, has_handoff));
        for _ in 0..40 {
            tick(&mut app, 16);
            if !has_handoff(&app) {
                break;
            }
        }
        assert!(!has_handoff(&app), "交棒必须完成");
        let frames = sink.frames();
        for _ in 0..3 {
            tick(&mut app, 16);
        }
        let scene_motion_empty = app
            .app()
            .window(app.window_id())
            .expect("window")
            .pending_scene()
            .and_then(|scene| scene.motion())
            .is_none_or(|table| table.is_empty());
        assert!(
            scene_motion_empty,
            "交棒完成后发布 Scene 的 motion 表必须为空（不依赖下一帧 paint 清表）"
        );
        assert_eq!(
            sink.frames(),
            frames,
            "清表之后不得再提交任何 motion 帧（无冗余 Full 帧）"
        );
    }

    fn animate_translate(
        app: &mut TestApp,
        node: NodeId,
        to: LogicalPoint,
        millis: u64,
    ) -> AnimationId {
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
            .expect("animate translate")
    }

    fn sample_expander(
        app: &TestApp,
        deadlines: impl IntoIterator<Item = Instant>,
    ) -> (Arc<crate::paint::scene::Scene>, usize) {
        let scene = Arc::clone(app.pending_scene().expect("Scene"));
        assert!(
            scene.motion().is_some_and(|motion| !motion.is_empty()),
            "采样前提：交棒后的 Scene 必须携带非空 motion"
        );
        let base_epoch = scene.palette().epoch();
        let mut observed_patch = false;
        let mut count = 0;
        for deadline in deadlines {
            let expanded =
                crate::render::compose::expand_at(&scene, deadline, deadline).expect("expand_at");
            if expanded.payload.palette().expect("palette").epoch() != base_epoch {
                observed_patch = true;
            }
            count += 1;
        }
        assert!(observed_patch, "采样必须至少命中一次 palette patch");
        (scene, count)
    }

    fn deadline_series(start: Instant, step: Duration, count: usize) -> Vec<Instant> {
        (0..count)
            .map(|index| start + step * index as u32)
            .collect()
    }

    #[test]
    fn expander_sampling_is_decoupled_from_analytical_completions() {
        let (mut app, node, _sink, log) = setup();
        animate_opacity(&mut app, node, 0.25, 120);
        assert!(drive_until(&mut app, has_handoff));
        let window = app.window_id();
        app.app()
            .window(window)
            .expect("window")
            .frame_clock()
            .pause();
        let start = app.app().clock();
        let (scene, sampled) =
            sample_expander(&app, deadline_series(start, Duration::from_millis(7), 16));
        assert_eq!(sampled, 16);
        assert!(
            kinds(&log).is_empty(),
            "expand 采样不得派发完成事件（完成判定与渲染完成回执解耦）"
        );
        assert!(
            app.app()
                .window(window)
                .expect("window")
                .frame_clock()
                .peek_begin_frame()
                .is_none(),
            "clock paused 时不得有 BeginFrame"
        );

        app.app_mut().advance_clock(Duration::from_millis(400));
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "最小化/遮挡（无帧、无完成回执）也必须恰好一次完成"
        );
        for _ in 0..3 {
            app.app_mut().tick_animation_deadlines();
        }
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "完成不得重复"
        );
        let _ = crate::render::compose::expand_at(&scene, start, start).expect("late expand");
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished],
            "完成之后继续采样也不得再派发完成"
        );
    }

    #[test]
    fn cancelling_after_expander_sampling_still_delivers_cancelled_once() {
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        let id = animate_translate(&mut app, node, LogicalPoint::new(px(40.0), px(0.0)), 1000);
        assert!(drive_until(&mut app, has_handoff));
        let start = app.app().clock();
        let _ = sample_expander(&app, deadline_series(start, Duration::from_millis(9), 8));
        assert!(kinds(&log).is_empty(), "采样期间不得完成");
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("取消帧");
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Cancelled],
            "取消必须恰好一次"
        );
        app.app_mut()
            .request_node_repaint(window, node)
            .expect("取消后重绘");
        let _ = app.drain().expect("取消重绘帧");
        let restored_scene = Arc::clone(app.pending_scene().expect("取消后的 Scene"));
        assert!(
            restored_scene
                .motion()
                .is_none_or(|motion| motion.is_empty()),
            "取消后的 Scene 必须携带空 motion（不保留旧表）"
        );
        let deadline = start + Duration::from_millis(900);
        let expanded = crate::render::compose::expand_at(&restored_scene, deadline, deadline)
            .expect("取消后采样");
        assert_eq!(
            expanded
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            restored_scene.palette().device_transforms(),
            "取消后的 Scene 不得保留旧 motion patch（S-04）"
        );
        app.app_mut().advance_clock(Duration::from_millis(400));
        app.app_mut().tick_animation_deadlines();
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Cancelled],
            "取消后不得再出现 Finished"
        );
    }

    #[test]
    fn replacing_after_expander_sampling_delivers_replaced_then_finished_once() {
        let (mut app, node, _sink, log) = setup();
        let first = animate_opacity(&mut app, node, 0.25, 1000);
        assert!(drive_until(&mut app, has_handoff));
        let start = app.app().clock();
        let _ = sample_expander(&app, deadline_series(start, Duration::from_millis(8), 6));
        let second = animate_opacity(&mut app, node, 0.5, 100);
        let _ = app.drain().expect("替换帧");
        let replaced: Vec<AnimationId> = log
            .borrow()
            .iter()
            .filter(|event| event.kind == AnimationEndKind::Replaced)
            .map(|event| event.id)
            .collect();
        assert_eq!(replaced, vec![first], "旧动画必须恰好一次 Replaced");
        assert!(drive_until(&mut app, has_handoff));
        let replacement_scene = Arc::clone(app.pending_scene().expect("替换后的 Scene"));
        let deadline = start + Duration::from_millis(150);
        let _ = crate::render::compose::expand_at(&replacement_scene, deadline, deadline)
            .expect("替换后采样");
        app.app_mut().advance_clock(Duration::from_millis(400));
        app.app_mut().tick_animation_deadlines();
        let finished: Vec<AnimationId> = log
            .borrow()
            .iter()
            .filter(|event| event.kind == AnimationEndKind::Finished)
            .map(|event| event.id)
            .collect();
        assert_eq!(finished, vec![second], "新动画必须恰好一次 Finished");
        assert_eq!(
            log.borrow()
                .iter()
                .filter(|event| event.id == second)
                .count(),
            1,
            "新动画完成事件不得重复"
        );
    }

    #[test]
    fn a_cancelled_scene_expands_to_the_base_palette_in_one_frame_on_the_render_path() {
        use crate::render::frame::FrameRequest;
        let (mut app, node, _sink, log) = setup();
        let window = app.window_id();
        let id = animate_translate(&mut app, node, LogicalPoint::new(px(40.0), px(0.0)), 1000);
        assert!(drive_until(&mut app, has_handoff));
        let start = app.app().clock();
        let _ = sample_expander(&app, deadline_series(start, Duration::from_millis(9), 8));
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("取消帧");
        app.app_mut()
            .request_node_repaint(window, node)
            .expect("取消后重绘");
        let _ = app.drain().expect("取消重绘帧");
        assert_eq!(kinds(&log), vec![AnimationEndKind::Cancelled]);
        let scene = Arc::clone(app.pending_scene().expect("取消后的 Scene"));
        let surface = scene.meta().surface;
        let scale = scene.meta().scale.factor();
        let request = FrameRequest::from_scene(
            crate::window::FrameIndex::from_raw(1),
            Arc::clone(&scene),
            start + Duration::from_millis(500),
            surface,
            scale,
            #[cfg(target_os = "linux")]
            crate::math::LogicalSize::new(px(800.0), px(600.0)),
            #[cfg(target_os = "linux")]
            1,
        );
        let expanded = request
            .expand(std::time::Instant::now())
            .expect("展开取消后的 Scene");
        assert_eq!(
            expanded
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            scene.palette().device_transforms(),
            "S-04：取消后的 Scene 在渲染请求展开路径上必须 1 帧归位（无旧 patch）"
        );
        assert!(expanded.payload.bounds_reliable());
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Cancelled],
            "展开不得再派发完成"
        );
    }
}
