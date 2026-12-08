use std::time::{Duration, Instant};

use taffy::style::Dimension;

use super::{
    AnimatedFrom, AnimationCompletion, AnimationEndKind, AnimationSlot, AnimationTrack, App,
    ColorHandoffBoundary, ColorHandoffBoundaryCounts,
};
use crate::{
    error::EngineError,
    interaction::{
        AnimationHandle, AnimationId, AnimationSpec, AnimationTarget, animation as anim,
    },
    math::{LogicalPoint, LogicalPx, px},
    node::{
        id::NodeId,
        signal::{Signal, SignalScope},
        tree::ColorPatchSlot,
    },
    paint::{color::Color, style::Style},
    render::motion::{ColorChannel, MotionBinding, MotionTable, MotionTrack, MotionValue},
    window::WindowId,
};

type ScopedCompletionHandler = Box<dyn FnMut(&mut App, AnimationCompletion)>;

pub(crate) struct AnimationState {
    pub animations: Vec<AnimationSlot>,
    pub next_animation: u32,
    pub reduce_motion: bool,
    pub reduce_motion_source: Option<Signal<bool>>,
    pub scroll_momenta: Vec<super::scroll::ScrollMomentum>,
    pub completions: std::collections::VecDeque<AnimationCompletion>,
    pub complete_handler: Option<ScopedCompletionHandler>,
    pub scoped_complete_handlers: Vec<(SignalScope, ScopedCompletionHandler)>,
    pub dispatching_completions: bool,
    pub timers: Vec<super::timer::TimerEntry>,
    pub next_timer: u32,
    pub caret_blink: crate::text_edit::CaretBlink,
    pub motion_tables: ahash::HashMap<WindowId, std::sync::Arc<MotionTable>>,
    pub color_boundaries: ColorHandoffBoundaryCounts,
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
            scoped_complete_handlers: Vec::new(),
            dispatching_completions: false,
            timers: Vec::new(),
            next_timer: 1,
            caret_blink: crate::text_edit::CaretBlink::new(now),
            motion_tables: ahash::HashMap::default(),
            color_boundaries: ColorHandoffBoundaryCounts::default(),
        }
    }
}

fn lerp_point(from: LogicalPoint, to: LogicalPoint, eased: f32) -> LogicalPoint {
    LogicalPoint::new(
        px(anim::curve_lerp(from.x.value(), to.x.value(), eased)),
        px(anim::curve_lerp(from.y.value(), to.y.value(), eased)),
    )
}

fn queue_completion(
    app: &mut App,
    id: AnimationId,
    kind: AnimationEndKind,
    owner: Option<SignalScope>,
) {
    let finished_at = app.frame_time;
    app.animation_state
        .completions
        .push_back(super::AnimationCompletion {
            id,
            kind,
            owner,
            finished_at,
        });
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

fn slot_color_at(slot: &AnimationSlot, channel: ColorChannel, now: Instant) -> Option<Color> {
    let AnimationTrack::Node { target, from, .. } = &slot.track else {
        return None;
    };
    let (to, from) = match (target, from, channel) {
        (AnimationTarget::Fill(to), AnimatedFrom::Fill(from), ColorChannel::Fill) => (to, from),
        (AnimationTarget::Border(to), AnimatedFrom::Border(from), ColorChannel::Border) => {
            (to, from)
        }
        (
            AnimationTarget::Foreground(to),
            AnimatedFrom::Foreground(from),
            ColorChannel::Foreground,
        ) => (to, from),
        _ => return None,
    };
    let progress = slot.curve.sample(now.saturating_duration_since(slot.start));
    Some(anim::lerp_color(
        from.unwrap_or(Color::TRANSPARENT),
        *to,
        progress,
    ))
}

fn color_channel_of(target: AnimationTarget) -> Option<ColorChannel> {
    match target {
        AnimationTarget::Fill(_) => Some(ColorChannel::Fill),
        AnimationTarget::Border(_) => Some(ColorChannel::Border),
        AnimationTarget::Foreground(_) => Some(ColorChannel::Foreground),
        _ => None,
    }
}

fn target_value(target: AnimationTarget) -> Option<f32> {
    match target {
        AnimationTarget::Opacity(value) | AnimationTarget::Rotate(value) => Some(value),
        AnimationTarget::Width(value)
        | AnimationTarget::Height(value)
        | AnimationTarget::Padding(value)
        | AnimationTarget::Gap(value) => Some(value.value()),
        _ => None,
    }
}

fn slot_handle_sample(slot: &AnimationSlot, eased: f32) -> Option<f32> {
    match &slot.track {
        AnimationTrack::Node { target, from, .. } => {
            interpolate(*target, *from, eased).and_then(target_value)
        }
        AnimationTrack::Progress { .. } => Some(eased.clamp(0.0, 1.0)),
    }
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

fn current_motion_color(app: &App, slot: &AnimationSlot, channel: ColorChannel) -> Option<Color> {
    slot.handoff.as_ref()?;
    slot_color_at(slot, channel, app.frame_time)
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

fn motion_visual_color(
    app: &App,
    window: WindowId,
    node: NodeId,
    channel: ColorChannel,
) -> Option<Color> {
    let slot = app.animation_state.animations.iter().find(|slot| {
        slot.window == window
            && slot.handoff.is_some()
            && matches!(
                &slot.track,
                AnimationTrack::Node { node: tracked, target, .. }
                    if *tracked == node && color_channel_of(*target) == Some(channel)
            )
    })?;
    current_motion_color(app, slot, channel)
}

fn chunk_rotation_pivot(chunk: &crate::paint::scene::Chunk) -> crate::math::LogicalPoint {
    let bounds = chunk.painted_bounds_local;
    crate::math::LogicalPoint::new(
        px(bounds.origin.x.value() + bounds.size.width.value() * 0.5 - chunk.bake.x.value()),
        px(bounds.origin.y.value() + bounds.size.height.value() * 0.5 - chunk.bake.y.value()),
    )
}

fn rotation_pivot_slot(
    app: &App,
    window: WindowId,
    node: NodeId,
) -> Option<(
    u32,
    crate::math::LogicalPoint,
    crate::math::DevicePixelRatio,
)> {
    let state = app.window_set.windows.get(&window)?;
    let tree = state.tree();
    let chunk = tree.chunk_of(node)?;
    let data = tree.chunks.get(chunk)?;
    let index = tree.chunks.chunk_translate(chunk);
    if index == crate::paint::scene::CHUNK_TRANSLATE_NONE {
        return None;
    }
    Some((index, chunk_rotation_pivot(data), state.scale()))
}

fn rotation_pivot_relative(app: &App, window: WindowId, node: NodeId) -> Option<[f32; 2]> {
    let (index, pivot, scale) = rotation_pivot_slot(app, window, node)?;
    app.window_set
        .windows
        .get(&window)?
        .tree()
        .chains()
        .rotation_pivot_relative(index, pivot, scale)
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
                let Some(pivot) = rotation_pivot_relative(app, window, *node) else {
                    continue;
                };
                MotionValue::Rotation {
                    from: *from,
                    to: *to,
                    pivot,
                }
            }
            (
                MotionBinding::Color {
                    channel: ColorChannel::Fill,
                    ..
                },
                AnimationTarget::Fill(to),
                AnimatedFrom::Fill(_),
            ) => MotionValue::Color {
                channel: ColorChannel::Fill,
                to: crate::paint::color::ColorResolver.resolve(*to).components,
            },
            (
                MotionBinding::Color {
                    channel: ColorChannel::Border,
                    ..
                },
                AnimationTarget::Border(to),
                AnimatedFrom::Border(_),
            ) => MotionValue::Color {
                channel: ColorChannel::Border,
                to: crate::paint::color::ColorResolver.resolve(*to).components,
            },
            (
                MotionBinding::Color {
                    channel: ColorChannel::Foreground,
                    ..
                },
                AnimationTarget::Foreground(to),
                AnimatedFrom::Foreground(_),
            ) => MotionValue::Color {
                channel: ColorChannel::Foreground,
                to: crate::paint::color::ColorResolver.resolve(*to).components,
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
            if slot
                .handoff
                .as_ref()
                .is_some_and(|binding| binding.color_slot().is_some())
            {
                dirty = true;
                keep.push(slot);
                continue;
            }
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
        AnimationTarget::Fill(_) => {
            let Some(value) = current_motion_color(app, slot, ColorChannel::Fill) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Fill(value));
        }
        AnimationTarget::Border(_) => {
            let Some(value) = current_motion_color(app, slot, ColorChannel::Border) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Border(value));
        }
        AnimationTarget::Foreground(_) => {
            let Some(value) = current_motion_color(app, slot, ColorChannel::Foreground) else {
                return;
            };
            let _ = apply_node_target(app, slot.window, *node, AnimationTarget::Foreground(value));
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
        ) => stored == current,
        (
            Some(MotionBinding::Color {
                slot: stored_slot,
                generation: stored_generation,
                channel: stored_channel,
            }),
            Some(MotionBinding::Color {
                slot: current_slot,
                generation: current_generation,
                channel: current_channel,
            }),
        ) => {
            stored_slot == current_slot
                && stored_generation == current_generation
                && stored_channel == current_channel
        }
        (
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
        (
            MotionBinding::Color {
                slot: bound,
                generation: bound_generation,
                channel,
            },
            target,
        ) => {
            if color_channel_of(*target) != Some(*channel) {
                return false;
            }
            let Some(state) = app.window_set.windows.get(&window) else {
                return false;
            };
            let tree = state.tree();
            if tree.chunk_of(*node).is_none() {
                return false;
            }
            tree.color_patch(*node)
                == (ColorPatchSlot {
                    palette_slot: *bound,
                    generation: *bound_generation,
                })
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
    let mut invalidated_color_nodes: Vec<NodeId> = Vec::new();
    for mut slot in slots {
        if slot.window != window {
            keep.push(slot);
            continue;
        }
        let node = match &slot.track {
            AnimationTrack::Node { node, .. } => Some(*node),
            AnimationTrack::Progress { .. } => None,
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
        if binding.color_slot().is_some()
            && let Some(node) = node
        {
            app.animation_state
                .color_boundaries
                .record(ColorHandoffBoundary::Invalidated);
            invalidated_color_nodes.push(node);
        }
        invalidated = true;
        if let Some(node) = node {
            invalidated_nodes.push(node);
        }
        keep.push(slot);
    }
    app.animation_state.animations = keep;
    for node in invalidated_color_nodes {
        release_color_patch_if_idle(app, window, node);
    }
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
    let mut finished_color_nodes: Vec<NodeId> = Vec::new();
    for mut slot in slots {
        if slot.window != window || slot.handoff.is_none() {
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
                AnimationTarget::Fill(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Fill(*to));
                }
                AnimationTarget::Border(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Border(*to));
                }
                AnimationTarget::Foreground(to) => {
                    let _ = apply_node_target(app, window, *node, AnimationTarget::Foreground(*to));
                }
                _ => {}
            }
            if color_channel_of(*target).is_some() {
                finished_color_nodes.push(*node);
            }
        }
        finished.push((AnimationId::new(slot.window, slot.id), slot.owner));
    }
    let converged = !finished.is_empty();
    app.animation_state.animations = keep;
    for node in finished_color_nodes {
        release_color_patch_if_idle(app, window, node);
    }
    if converged {
        sync_motion_table(app, window);
    }
    for (id, owner) in finished {
        queue_completion(app, id, AnimationEndKind::Finished, owner);
    }
    converged
}

fn take_same_target_slots(
    app: &mut App,
    track: &AnimationTrack,
) -> Vec<(AnimationId, Option<SignalScope>)> {
    let mut replaced = Vec::new();
    let mut caught_up: smallvec::SmallVec<[WindowId; 2]> = smallvec::SmallVec::new();
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.track.same_target(track) {
            catch_up_handoff(app, &slot);
            if !caught_up.contains(&slot.window) {
                caught_up.push(slot.window);
            }
            replaced.push((AnimationId::new(slot.window, slot.id), slot.owner));
        } else {
            keep.push(slot);
        }
    }
    app.animation_state.animations = keep;
    for window in caught_up {
        sync_motion_table(app, window);
    }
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
    let mut global = app.animation_state.complete_handler.take();
    let mut scoped = std::mem::take(&mut app.animation_state.scoped_complete_handlers);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        loop {
            let next = app
                .animation_state
                .completions
                .iter()
                .position(|event| window.is_none_or(|window| event.id.window() == window));
            let Some(index) = next else {
                break;
            };
            let event = app
                .animation_state
                .completions
                .remove(index)
                .expect("completion index is live");
            if let Some(owner) = event.owner {
                for (registered, handler) in scoped.iter_mut() {
                    if *registered == owner && app.store.scope_live(owner) {
                        handler(app, event);
                    }
                }
                continue;
            }
            if let Some(handler) = global.as_mut() {
                handler(app, event);
            }
            for (scope, handler) in scoped.iter_mut() {
                if app.store.scope_live(*scope) {
                    handler(app, event);
                }
            }
        }
    }));
    if app.animation_state.complete_handler.is_none() {
        app.animation_state.complete_handler = global;
    }
    let mut registered = std::mem::take(&mut app.animation_state.scoped_complete_handlers);
    scoped.retain(|(scope, _)| app.store.scope_live(*scope));
    for (scope, handler) in registered.drain(..) {
        if let Some(existing) = scoped
            .iter_mut()
            .find(|(registered, _)| *registered == scope)
        {
            existing.1 = handler;
        } else {
            scoped.push((scope, handler));
        }
    }
    app.animation_state.scoped_complete_handlers = scoped;
    app.animation_state.dispatching_completions = false;
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

pub(crate) fn release_scope_completion_handlers(app: &mut App, scope: SignalScope) {
    app.animation_state
        .scoped_complete_handlers
        .retain(|(registered, _)| *registered != scope);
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
    let mut cancelled: Vec<(AnimationId, Option<SignalScope>)> = Vec::new();
    let mut motion_dirty = false;
    let mut released: Vec<MotionBinding> = Vec::new();
    app.animation_state.animations.retain_mut(|slot| {
        if slot.window != window {
            return true;
        }
        let alive = match &mut slot.track {
            AnimationTrack::Progress { nodes } => {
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
            cancelled.push((AnimationId::new(slot.window, slot.id), slot.owner));
            count += 1;
            false
        }
    });
    for binding in &released {
        release_layer_alpha_slot(app, window, binding);
        if let Some((slot, generation)) = binding.color_slot() {
            release_color_slot_binding(app, window, slot, generation);
        }
    }
    if motion_dirty {
        sync_motion_table(app, window);
    }
    for (id, owner) in cancelled {
        queue_completion(app, id, AnimationEndKind::Removed, owner);
    }
    count
}

pub(crate) fn animate_node(
    app: &mut App,
    owner: Option<SignalScope>,
    window: WindowId,
    node: NodeId,
    target: AnimationTarget,
    spec: AnimationSpec,
    layout: bool,
    handle: Option<AnimationHandle>,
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
    if matches!(target, AnimationTarget::Rotate(_)) {
        let geometry_node = tree
            .get(node)
            .is_ok_and(|target| matches!(target.kind(), crate::node::tree::NodeKind::Geometry(_)));
        let detail = if !tree.children(node).is_empty() {
            Some("rotation cannot move a subtree; rotate a childless leaf node")
        } else if tree.popup_transform(node).is_some() {
            Some("rotation is not supported on popup-transformed nodes")
        } else if tree.layer_scale(node).is_some() {
            Some("rotation is not supported on composite-layer nodes")
        } else if geometry_node {
            Some("rotation is not supported on geometry nodes")
        } else {
            None
        };
        if let Some(detail) = detail {
            return Err(EngineError::AnimationTargetInvalid {
                node,
                detail: smol_str::SmolStr::new_static(detail),
            });
        }
    }
    let from = match target {
        AnimationTarget::Opacity(_) => AnimatedFrom::Opacity(current_opacity(app, window, node)),
        AnimationTarget::Fill(_) => AnimatedFrom::Fill(
            motion_visual_color(app, window, node, ColorChannel::Fill).or_else(|| {
                app.window_set
                    .windows
                    .get(&window)
                    .and_then(|state| tree_fill(state.tree(), node))
            }),
        ),
        AnimationTarget::Border(_) => AnimatedFrom::Border(
            motion_visual_color(app, window, node, ColorChannel::Border).or_else(|| {
                app.window_set
                    .windows
                    .get(&window)
                    .and_then(|state| tree_border(state.tree(), node))
            }),
        ),
        AnimationTarget::Foreground(_) => {
            let visual = motion_visual_color(app, window, node, ColorChannel::Foreground);
            let base = visual.or_else(|| {
                let state = app.window_set.windows.get_mut(&window)?;
                let tree = state.tree_mut();
                tree.effective_foreground(node).or_else(|| {
                    tree.get(node).ok().and_then(|target| {
                        matches!(target.kind(), crate::node::tree::NodeKind::Text(_))
                            .then_some(Color::BLACK)
                    })
                })
            });
            AnimatedFrom::Foreground(base)
        }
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
    if handle.is_some() && target_value(target).is_none() {
        return Err(EngineError::AnimationTargetInvalid {
            node,
            detail: smol_str::SmolStr::new_static("animation handles only sample numeric targets"),
        });
    }
    if let Some(handle) = &handle
        && let Some(value) = interpolate(target, from, 0.0).and_then(target_value)
    {
        handle.store(value);
    }
    let track = AnimationTrack::Node { node, target, from };
    let id = app.animation_state.next_animation;
    app.animation_state.next_animation = app.animation_state.next_animation.wrapping_add(1);
    let animation = AnimationId::new(window, id);
    let curve = spec.curve();
    if app.reduce_motion() || curve.duration().is_zero() {
        settle_immediately(app, &track, window, animation, owner, handle.as_ref());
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
        owner,
        handle,
    });
    app.wake();
    for (id, owner) in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced, owner);
    }
    Ok(animation)
}

pub(crate) fn animate_progress(
    app: &mut App,
    owner: Option<SignalScope>,
    window: WindowId,
    nodes: &[NodeId],
    spec: AnimationSpec,
    handle: AnimationHandle,
) -> Result<AnimationId, EngineError> {
    let Some(state) = app.window_set.windows.get(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    for node in nodes {
        state
            .tree()
            .get(*node)
            .map_err(|_| EngineError::StaleNode { node: *node })?;
    }
    let track = AnimationTrack::Progress {
        nodes: nodes.to_vec(),
    };
    let id = app.animation_state.next_animation;
    app.animation_state.next_animation = app.animation_state.next_animation.wrapping_add(1);
    let animation = AnimationId::new(window, id);
    handle.store(0.0);
    let curve = spec.curve();
    if app.reduce_motion() || curve.duration().is_zero() {
        settle_immediately(app, &track, window, animation, owner, Some(&handle));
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
        owner,
        handle: Some(handle),
    });
    app.wake();
    for (id, owner) in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced, owner);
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

fn tree_border(tree: &crate::node::tree::NodeTree, node: NodeId) -> Option<Color> {
    if let Some(border) = tree.animated_border_at(node.index() as usize) {
        return Some(border);
    }
    let Ok(target) = tree.get(node) else {
        return None;
    };
    if let Some(border) = target.style_patch().border {
        return Some(border.color);
    }
    target
        .paint_spec()
        .and_then(|paint| paint.border)
        .map(|border| border.color)
}

fn tree_fill(tree: &crate::node::tree::NodeTree, node: NodeId) -> Option<Color> {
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
        (AnimationTarget::Border(to), AnimatedFrom::Border(from)) => Some(AnimationTarget::Border(
            anim::lerp_color(from.unwrap_or(Color::TRANSPARENT), to, eased),
        )),
        (AnimationTarget::Foreground(to), AnimatedFrom::Foreground(from)) => {
            Some(AnimationTarget::Foreground(anim::lerp_color(
                from.unwrap_or(Color::TRANSPARENT),
                to,
                eased,
            )))
        }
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
        AnimationTarget::Border(color) => {
            tree.set_animated_border(node, Some(color));
            tree.mark_paint(node);
            true
        }
        AnimationTarget::Foreground(color) => {
            tree.set_animated_foreground(node, Some(color));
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
                tree.set_animated_rotation(node, angle);
                tree.mark_paint(node);
                return true;
            };
            let Some(data) = tree.chunks.get(chunk) else {
                return false;
            };
            let pivot = chunk_rotation_pivot(data);
            let index = tree.chunks.chunk_translate(chunk);
            let external = index != crate::paint::scene::CHUNK_TRANSLATE_NONE
                && tree.chunk_origin_at(node.index() as usize).is_some();
            let stored = tree.chains().rotation_at(index);
            if old == angle
                && (!external
                    || stored == Some(crate::render::chain::TransformRotation { angle, pivot }))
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
            if external {
                let base = tree
                    .chains()
                    .translate_base_at(index)
                    .unwrap_or(LogicalPoint::ZERO);
                let animated = tree.animated_translate_at(node.index() as usize);
                let scale = tree.animated_scale_at(node.index() as usize);
                let pivot_world = LogicalPoint::new(
                    px(base.x.value() + animated.x.value() + pivot.x.value() * scale.x),
                    px(base.y.value() + animated.y.value() + pivot.y.value() * scale.y),
                );
                let center = LogicalPoint::new(
                    extent.origin.x + extent.size.width * 0.5,
                    extent.origin.y + extent.size.height * 0.5,
                );
                let damage =
                    rotation_sweep_bounds(extent, center, pivot_world, scale).union(extent);
                if angle == 0.0 {
                    tree.chains_mut().clear_rotation_at(index);
                } else {
                    tree.chains_mut().set_rotation_at(index, angle, pivot);
                }
                tree.note_damage(node, damage);
                tree.mark_translate_change(node);
            } else {
                let animated = tree.animated_translate_at(node.index() as usize);
                let scale = tree.animated_scale_at(node.index() as usize);
                let layout_origin =
                    LogicalPoint::new(extent.origin.x - animated.x, extent.origin.y - animated.y);
                let center = LogicalPoint::new(
                    extent.origin.x + extent.size.width * 0.5,
                    extent.origin.y + extent.size.height * 0.5,
                );
                let sweep_center = LogicalPoint::new(
                    px(layout_origin.x.value()
                        + (center.x.value() - layout_origin.x.value()) * scale.x),
                    px(layout_origin.y.value()
                        + (center.y.value() - layout_origin.y.value()) * scale.y),
                );
                let damage = rotation_sweep_bounds(extent, center, sweep_center, scale)
                    .union(extent.scaled_about(layout_origin, scale))
                    .union(extent);
                tree.note_damage(node, damage);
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
        AnimationTarget::Clip(_) => false,
    }
}

fn settle_immediately(
    app: &mut App,
    track: &AnimationTrack,
    window: WindowId,
    id: AnimationId,
    owner: Option<SignalScope>,
    handle: Option<&AnimationHandle>,
) {
    let replaced = take_same_target_slots(app, track);
    match track {
        AnimationTrack::Node {
            node, target, from, ..
        } => {
            if let Some(value) = interpolate(*target, *from, 1.0) {
                let _ = apply_node_target(app, window, *node, value);
            }
            if let (Some(handle), Some(value)) = (handle, target_value(*target)) {
                handle.store(value);
            }
            if color_channel_of(*target).is_some() {
                release_color_patch_if_idle(app, window, *node);
            }
        }
        AnimationTrack::Progress { nodes } => {
            if let Some(handle) = handle {
                handle.store(1.0);
            }
            mark_nodes_paint(app, window, nodes);
        }
    }
    app.wake();
    for (id, owner) in replaced {
        queue_completion(app, id, AnimationEndKind::Replaced, owner);
    }
    queue_completion(app, id, AnimationEndKind::Finished, owner);
}

pub(crate) fn cancel_animation(app: &mut App, id: &AnimationId) -> bool {
    let before = app.animation_state.animations.len();
    let mut cancelled = Vec::new();
    let mut color_nodes: Vec<NodeId> = Vec::new();
    let mut caught_up = false;
    let slots = std::mem::take(&mut app.animation_state.animations);
    let mut keep = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.window == id.window() && slot.id == id.generation() {
            catch_up_handoff(app, &slot);
            caught_up = true;
            if let AnimationTrack::Node { node, .. } = &slot.track
                && slot
                    .handoff
                    .as_ref()
                    .is_some_and(|binding| binding.color_slot().is_some())
            {
                color_nodes.push(*node);
            }
            cancelled.push((AnimationId::new(slot.window, slot.id), slot.owner));
        } else {
            keep.push(slot);
        }
    }
    app.animation_state.animations = keep;
    if caught_up {
        sync_motion_table(app, id.window());
    }
    for node in color_nodes {
        release_color_patch_if_idle(app, id.window(), node);
    }
    for (id, owner) in cancelled {
        queue_completion(app, id, AnimationEndKind::Cancelled, owner);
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
    let mut finished: Vec<(AnimationId, Option<SignalScope>)> = Vec::new();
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
        if let Some(handle) = &slot.handle
            && let Some(value) = slot_handle_sample(&slot, eased)
        {
            handle.store(value);
        }
        let mut alive = true;
        let trackable = match &slot.track {
            AnimationTrack::Node { node, target, from } => Some((*node, *target, *from)),
            _ => None,
        };
        let color_channel = trackable.and_then(|(_, target, _)| color_channel_of(target));
        let color_binding = if done || !compositor || slot.handle.is_some() {
            None
        } else if let (Some(channel), Some((node, _, _))) = (color_channel, trackable) {
            match color_handoff_binding(app, window, node, channel) {
                Ok(binding) => Some(binding),
                Err(boundary) => {
                    app.animation_state.color_boundaries.record(boundary);
                    None
                }
            }
        } else {
            None
        };
        match &slot.track {
            AnimationTrack::Node {
                node, target, from, ..
            } => {
                if color_binding.is_some() {
                    if let Some(value) = frozen_color_target(*target, *from) {
                        alive = apply_node_target(app, window, *node, value);
                    }
                } else if let Some(value) = interpolate(*target, *from, eased) {
                    alive = apply_node_target(app, window, *node, value);
                }
                if slot.handle.is_some() {
                    mark_nodes_paint(app, window, &[*node]);
                }
            }
            AnimationTrack::Progress { nodes } => {
                mark_nodes_paint(app, window, nodes);
            }
        }
        if !alive {
            continue;
        }
        if let Some(binding) = color_binding {
            slot.handoff = Some(binding);
            motion_dirty = true;
            keep.push(slot);
            continue;
        }
        if !done
            && compositor
            && color_channel.is_none()
            && slot.handle.is_none()
            && let Some((node, target, _)) = trackable
            && let Some(binding) = handoff_binding(app, window, node, target)
        {
            slot.handoff = Some(binding);
            motion_dirty = true;
            keep.push(slot);
            continue;
        }
        if !done {
            if trackable.is_some() || slot.handle.is_some() {
                app.wake();
            }
            keep.push(slot);
        } else {
            finished.push((AnimationId::new(slot.window, slot.id), slot.owner));
        }
    }
    app.animation_state.animations = keep;
    if motion_dirty {
        sync_motion_table(app, window);
        app.wake();
    }
    for (id, owner) in finished {
        queue_completion(app, id, AnimationEndKind::Finished, owner);
    }
    dispatch_completions(app);
}

fn frozen_color_target(target: AnimationTarget, from: AnimatedFrom) -> Option<AnimationTarget> {
    match (target, from) {
        (AnimationTarget::Fill(_), AnimatedFrom::Fill(from)) => {
            Some(AnimationTarget::Fill(from.unwrap_or(Color::TRANSPARENT)))
        }
        (AnimationTarget::Border(_), AnimatedFrom::Border(from)) => {
            Some(AnimationTarget::Border(from.unwrap_or(Color::TRANSPARENT)))
        }
        (AnimationTarget::Foreground(_), AnimatedFrom::Foreground(from)) => Some(
            AnimationTarget::Foreground(from.unwrap_or(Color::TRANSPARENT)),
        ),
        _ => None,
    }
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
        AnimationTarget::Rotate(_) => {
            let state = app.window_set.windows.get(&window)?;
            Some(MotionBinding::Rotate {
                slot: palette_transform_slot(state.tree(), node)?,
            })
        }
        AnimationTarget::Fill(_) | AnimationTarget::Border(_) | AnimationTarget::Foreground(_) => {
            let channel = color_channel_of(target)?;
            color_handoff_binding(app, window, node, channel).ok()
        }
        _ => None,
    }
}

fn rotation_sweep_bounds(
    extent: crate::math::LogicalRect,
    center: LogicalPoint,
    sweep_center: LogicalPoint,
    scale: crate::math::Vec2,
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
        let dx = (x - center.x.value()) * scale.x;
        let dy = (y - center.y.value()) * scale.y;
        radius.max(dx.hypot(dy))
    });
    let radius = px(radius.ceil());
    crate::math::LogicalRect::new(
        sweep_center.x - radius,
        sweep_center.y - radius,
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

fn palette_transform_slot(tree: &crate::node::tree::NodeTree, node: NodeId) -> Option<u32> {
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

fn color_handoff_binding(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    channel: ColorChannel,
) -> Result<MotionBinding, ColorHandoffBoundary> {
    let Some(state) = app.window_set.windows.get_mut(&window) else {
        return Err(ColorHandoffBoundary::MissingChunk);
    };
    let tree = state.tree_mut();
    let Ok(node_ref) = tree.get(node) else {
        return Err(ColorHandoffBoundary::MissingChunk);
    };
    if matches!(node_ref.kind(), crate::node::tree::NodeKind::Geometry(_)) {
        return Err(ColorHandoffBoundary::GeometryNode);
    }
    if tree.chunk_of(node).is_none() {
        return Err(ColorHandoffBoundary::MissingChunk);
    }
    let existing = tree.color_patch(node);
    let patch = if existing.is_none() {
        let (palette_slot, generation) = tree.chains_mut().alloc_color_slot();
        let patch = ColorPatchSlot {
            palette_slot,
            generation,
        };
        tree.set_color_patch(node, patch);
        patch
    } else {
        existing
    };
    Ok(MotionBinding::Color {
        slot: patch.palette_slot,
        generation: patch.generation,
        channel,
    })
}

fn release_color_slot_binding(app: &mut App, window: WindowId, slot: u32, generation: u32) {
    let Some(state) = app.window_set.windows.get_mut(&window) else {
        return;
    };
    state
        .tree_mut()
        .chains_mut()
        .release_color_slot(slot, generation);
}

fn release_color_patch_if_idle(app: &mut App, window: WindowId, node: NodeId) {
    let busy = app.animation_state.animations.iter().any(|slot| {
        slot.window == window
            && slot
                .handoff
                .as_ref()
                .is_some_and(|binding| binding.color_slot().is_some())
            && matches!(&slot.track, AnimationTrack::Node { node: tracked, .. } if *tracked == node)
    });
    if busy {
        return;
    }
    let Some(state) = app.window_set.windows.get_mut(&window) else {
        return;
    };
    let tree = state.tree_mut();
    if tree.get(node).is_err() {
        return;
    }
    let patch = tree.color_patch(node);
    if patch.is_none() {
        return;
    }
    tree.set_color_patch(node, ColorPatchSlot::NONE);
    tree.chains_mut()
        .release_color_slot(patch.palette_slot, patch.generation);
    tree.mark_paint(node);
}

fn translate_handoff_binding(app: &App, window: WindowId, node: NodeId) -> Option<MotionBinding> {
    let state = app.window_set.windows.get(&window)?;
    if let Some(slot) = palette_transform_slot(state.tree(), node) {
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
    let state = app.window_set.windows.get(&window)?;
    if let Some(slot) = palette_transform_slot(state.tree(), node) {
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
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            color::{Color, ColorResolver},
            style::PaintSpec,
            style_builder::StyleBuilder,
        },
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

    fn clipped_box() -> (TestApp, crate::node::id::NodeId, crate::node::id::NodeId) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let (container, node) = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            let container = NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(60.0))
                        .top(px(60.0))
                        .size(px(160.0), px(160.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("container");
            let node = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(40.0), px(40.0), px(80.0), px(40.0)))
                .paint(PaintSpec {
                    background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                    ..PaintSpec::default()
                })
                .build(tree, container)
                .expect("node");
            (container, node)
        };
        let _ = app.drain().expect("warm frame");
        (app, container, node)
    }

    #[test]
    fn a_rotate_target_rejects_a_subtree_but_accepts_a_clipped_leaf() {
        let (mut app, _container, node) = clipped_box();
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec(),
            )
            .expect("裁剪子树里的叶子必须可以旋转");
        let mut container_app = TestApp::new();
        let window = container_app.window_id();
        let root = container_app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .root();
        let container = {
            let tree = container_app
                .app_mut()
                .window_mut(window)
                .expect("window")
                .tree_mut();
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
            let _child = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(tree, container)
                .expect("child");
            container
        };
        let _ = container_app.drain().expect("warm frame");
        let error = container_app
            .app_mut()
            .animate(
                window,
                container,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec(),
            )
            .expect_err("有子节点的容器必须拒绝旋转");
        assert!(
            matches!(error, EngineError::AnimationTargetInvalid { node: rejected, .. } if rejected == container),
            "必须是强类型 AnimationTargetInvalid：{error}"
        );
        assert!(
            error.to_string().contains("childless leaf"),
            "错误 detail 必须说明旋转只支持无子节点叶子：{error}"
        );
    }

    #[test]
    fn a_baked_rotation_rebuilds_the_chunk_into_a_rotation_only_transform_slot() {
        let (mut app, _container, node) = clipped_box();
        let window = app.window_id();
        let chunk = {
            let tree = app.app().window(window).expect("window").tree();
            tree.chunk_of(node).expect("chunk")
        };
        {
            let tree = app.app().window(window).expect("window").tree();
            assert!(
                tree.chunk_origin(node).is_none(),
                "前置：裁剪子树里的 chunk 不得外部化"
            );
            assert_eq!(
                tree.chunks.chunk_translate(chunk),
                crate::paint::scene::CHUNK_TRANSLATE_NONE,
                "前置：烘焙通道初始没有变换槽位"
            );
        }
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::PI),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(100),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let mid = app.drain().expect("mid frame").clone();
        let tree = app.app().window(window).expect("window").tree();
        let rotation = tree.animated_rotation_at(node.index() as usize);
        assert!(
            (rotation - std::f32::consts::FRAC_PI_2).abs() < 1e-4,
            "烘焙通道也必须按曲线推进角度：{rotation}"
        );
        let index = tree.chunks.chunk_translate(chunk);
        assert_ne!(
            index,
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "烘焙通道必须在 chunk 重建时挂上变换槽位"
        );
        assert_eq!(
            tree.chains().rotation_at(index),
            Some(crate::render::chain::TransformRotation {
                angle: std::f32::consts::FRAC_PI_2,
                pivot: LogicalPoint::new(px(140.0), px(120.0)),
            }),
            "烘焙枢轴必须是节点在 chunk 坐标系里的中心"
        );
        let entry = tree.chains().palettes().slot_rotation(index + 1);
        assert!(
            (entry[0] - std::f32::consts::FRAC_PI_2.cos()).abs() < 1e-4
                && (entry[1] - std::f32::consts::FRAC_PI_2.sin()).abs() < 1e-4,
            "调色板必须携带烘焙旋转：{entry:?}"
        );
        assert_eq!(
            [entry[2], entry[3]],
            [140.0, 120.0],
            "旋转枢轴在设备空间必须是节点中心"
        );
        assert!(
            mid.stats.painted_chunks > 0,
            "烘焙通道必须每帧重建 chunk（实际 {}）",
            mid.stats.painted_chunks
        );
        let swept = crate::math::DeviceRect::new(
            crate::math::dp(95),
            crate::math::dp(75),
            crate::math::dp(185),
            crate::math::dp(165),
        );
        assert!(
            mid.damage.iter().any(|rect| rect.x0 <= swept.x0
                && rect.y0 <= swept.y0
                && rect.x1 >= swept.x1
                && rect.y1 >= swept.y1),
            "damage 必须覆盖整圆扫掠 AABB {swept:?}（实际 {:?}）",
            mid.damage
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        let tree = app.app().window(window).expect("window").tree();
        assert!(
            (tree.animated_rotation_at(node.index() as usize) - std::f32::consts::PI).abs() < 1e-4,
            "完成时必须精确落到终值角度"
        );
        assert!(
            !app.app().animations_running(window),
            "完成后不得留下动画槽"
        );
        assert_eq!(
            tree.chains().rotation_at(index),
            Some(crate::render::chain::TransformRotation {
                angle: std::f32::consts::PI,
                pivot: LogicalPoint::new(px(140.0), px(120.0)),
            }),
            "完成时烘焙必须停在终值角度"
        );

        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(0.0),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(100),
                    easing: Easing::Linear,
                },
            )
            .expect("animate back");
        app.app_mut().advance_clock(Duration::from_millis(120));
        let _ = app.drain().expect("back frame");
        let tree = app.app().window(window).expect("window").tree();
        assert_eq!(
            tree.animated_rotation_at(node.index() as usize),
            0.0,
            "回到 0 必须精确落位"
        );
        assert_eq!(
            tree.chunks.chunk_translate(chunk),
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "角度回到 0 后必须释放烘焙变换槽位"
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
    fn border_animation_interpolates_the_border_color_on_the_ui_tier() {
        let (mut app, node) = app_with_box(PaintSpec {
            background: Color::WHITE,
            border: Some(crate::paint::primitive::Border {
                width: px(2.0),
                color: Color::WHITE,
            }),
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Border(Color::BLACK), spec())
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let _ = app.drain().expect("mid frame");
        let frame = app.rendered().expect("frame");
        let quad = frame
            .quads
            .iter()
            .find(|quad| quad.node == node)
            .expect("quad");
        let (_, border) = quad.border.expect("border");
        let components = border.to_array();
        assert!(
            components[0] > 0.01 && components[0] < 0.99,
            "UI 路径的边框色必须被插值：{components:?}"
        );
        assert_eq!(
            quad.fill.to_array(),
            ColorResolver.resolve(Color::WHITE).components,
            "border 动画不得改动填充色"
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        let frame = app.rendered().expect("frame");
        let quad = frame
            .quads
            .iter()
            .find(|quad| quad.node == node)
            .expect("quad");
        let (_, border) = quad.border.expect("border");
        let components = border.to_array();
        assert!(
            components[0] < 0.001 && components[3] > 0.99,
            "UI 路径的边框终值必须是黑色：{components:?}"
        );
    }

    #[test]
    fn foreground_animation_interpolates_the_glyph_color_on_the_ui_tier() {
        use crate::text::TextStylePatch;

        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::text(
            smol_str::SmolStr::new_static("Kytrix"),
            TextStylePatch::new(px(14.0)),
        )
        .layout_override(LogicalRect::new(px(10.0), px(10.0), px(120.0), px(24.0)))
        .build(
            app.app_mut().window_mut(window).expect("window").tree_mut(),
            root,
        )
        .expect("text node");
        let _ = app.drain().expect("warm frame");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Foreground(Color::srgb(1.0, 0.0, 0.0, 1.0)),
                spec(),
            )
            .expect("animate");
        app.app_mut().advance_clock(Duration::from_millis(50));
        let _ = app.drain().expect("mid frame");
        let color = first_glyph_run_color(&app, node);
        assert!(
            (color[0] - 0.5).abs() < 0.05 && color[1] < 0.05,
            "UI 路径的字形墨色必须从黑色插值到红色：{color:?}"
        );

        app.app_mut().advance_clock(Duration::from_millis(60));
        let _ = app.drain().expect("end frame");
        let color = first_glyph_run_color(&app, node);
        assert!(
            color[0] > 0.95 && color[3] > 0.99,
            "UI 路径的字形终值必须是红色：{color:?}"
        );
    }

    fn first_glyph_run_color(app: &TestApp, node: NodeId) -> [f32; 4] {
        let window = app.app().window(app.window_id()).expect("window");
        let tree = window.tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        tree.chunks
            .chunk_primitives(chunk)
            .expect("payload")
            .iter()
            .find_map(|primitive| match primitive {
                crate::paint::primitive::Primitive::GlyphRun(run) => {
                    Some(ColorResolver.resolve(run.color).components)
                }
                _ => None,
            })
            .expect("glyph run")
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
        interaction::{AnimationSpec, Easing},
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

        app.animate_progress(
            window,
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
        assert_eq!(pivot, [20.0, 20.0], "交棒相对枢轴 = 节点盒中心设备坐标");
        let scene = Arc::clone(app.pending_scene().expect("scene"));
        let expanded = crate::render::compose::expand_at(&scene, deadline).expect("expand_at");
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
                AnimationSpec::Tween {
                    duration: Duration::from_secs(10),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "旋转必须交棒");
        let slot = palette_slot_of(&app, node);
        let pivot_before = motion_table(&app)
            .evaluate(app.app().clock())
            .rotation_for(slot)
            .expect("rotation track")
            .1;
        assert_eq!(pivot_before, [20.0, 20.0], "交棒相对枢轴 = 节点盒中心");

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
        assert_eq!(pivot_after, [20.0, 20.0], "纯布局移动不得改变节点相对枢轴");
        let scene = Arc::clone(app.pending_scene().expect("scene"));
        let now = app.app().clock();
        let expanded = crate::render::compose::expand_at(&scene, now).expect("expand_at");
        let entry = expanded
            .payload
            .palette()
            .expect("palette")
            .slot_rotation(slot);
        assert_eq!(
            [entry[2], entry[3]],
            [70.0, 40.0],
            "调色板旋转枢轴必须跟随新的设备中心（相对枢轴 + 仿射平移）"
        );
        for _ in 0..4 {
            tick(&mut app, 16);
        }
        let pivot_later = motion_table(&app)
            .evaluate(app.app().clock())
            .rotation_for(slot)
            .expect("rotation track after ticks")
            .1;
        assert_eq!(pivot_later, pivot_after, "交棒旋转不得随帧漂移枢轴");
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
                AnimationSpec::Tween {
                    duration: Duration::from_secs(10),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "平移必须交棒");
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
            "palette 绑定失效不得取消动画"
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
        assert_ne!(before, after, "绑定失效后 UI 回退路径必须继续推进动画");
    }

    #[test]
    fn a_rebaked_rotation_falls_back_to_the_baked_tier_and_keeps_turning() {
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
                AnimationTarget::Rotate(std::f32::consts::TAU),
                AnimationSpec::Tween {
                    duration: Duration::from_secs(10),
                    easing: Easing::Linear,
                },
            )
            .expect("animate");
        assert!(drive_until(&mut app, has_handoff), "旋转必须交棒");
        let chunk = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .chunk_of(node)
            .expect("chunk");
        {
            let tree = app.app().window(window).expect("window").tree();
            assert!(
                tree.chunk_origin(node).is_some(),
                "交棒前提：chunk 必须已外部化"
            );
            let slot = crate::render::chain::translate_slot(tree.chunks.chunk_translate(chunk))
                .expect("palette slot");
            assert!(
                tree.chains().palettes().slot_rotation(slot) != [1.0, 0.0, 0.0, 0.0],
                "交棒前提：调色板必须携带旋转"
            );
        }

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
        assert!(!has_handoff(&app), "重烘焙后必须丢弃失效的 palette 交棒");
        assert!(motion_table(&app).is_empty(), "失效交棒不得留在 motion 表");
        assert!(
            app.app().animations_running(window),
            "交棒失效不得取消旋转动画"
        );

        let (index, angle_before, pivot) = {
            let tree = app.app().window(window).expect("window").tree();
            assert!(
                tree.chunk_origin(node).is_none(),
                "祖先裁剪后 chunk 必须重烘焙为非外部"
            );
            let index = tree.chunks.chunk_translate(chunk);
            assert_ne!(
                index,
                crate::paint::scene::CHUNK_TRANSLATE_NONE,
                "烘焙通道必须挂上旋转专用变换槽位"
            );
            assert_eq!(
                tree.chains().palettes().slot_transform(index + 1),
                [0.0, 0.0, 1.0, 1.0],
                "烘焙旋转槽位不得携带仿射平移/缩放"
            );
            let stored = tree.chains().rotation_at(index).expect("烘焙旋转");
            (
                index,
                tree.animated_rotation_at(node.index() as usize),
                stored.pivot,
            )
        };
        assert_eq!(
            pivot,
            LogicalPoint::new(px(20.0), px(20.0)),
            "烘焙枢轴必须是节点在 chunk 坐标系里的中心"
        );
        tick(&mut app, 16);
        tick(&mut app, 16);
        let tree = app.app().window(window).expect("window").tree();
        let angle_after = tree.animated_rotation_at(node.index() as usize);
        assert!(
            angle_after > angle_before,
            "重烘焙后回退路径必须继续推进旋转（{angle_before} -> {angle_after}）"
        );
        let stored = tree.chains().rotation_at(index).expect("烘焙旋转");
        assert!(
            (stored.angle - angle_after).abs() < 1e-4,
            "每帧重烘焙必须把最新角度写回变换槽位"
        );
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
            let expanded = crate::render::compose::expand_at(&scene, deadline).expect("expand_at");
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
        let _ = crate::render::compose::expand_at(&scene, start).expect("late expand");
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
        let expanded =
            crate::render::compose::expand_at(&restored_scene, deadline).expect("取消后采样");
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
        let _ =
            crate::render::compose::expand_at(&replacement_scene, deadline).expect("替换后采样");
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
        let expanded = request.expand().expect("展开取消后的 Scene");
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

    fn combined_spec(millis: u64) -> AnimationSpec {
        AnimationSpec::Tween {
            duration: Duration::from_millis(millis),
            easing: Easing::Linear,
        }
    }

    #[test]
    fn a_combined_translate_and_rotate_covers_the_swept_translated_circle_in_damage() {
        use crate::math::{DeviceRect, dp};

        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("暖帧");
        let spec = combined_spec(1000);
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(0.0), px(100.0))),
                spec,
            )
            .expect("translate");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec,
            )
            .expect("rotate");
        app.advance(Duration::from_millis(500));
        let record = app.drain().expect("mid").clone();
        let required = DeviceRect::new(dp(95), dp(125), dp(185), dp(215));
        assert!(
            record.damage.iter().any(|rect| rect.x0 <= required.x0
                && rect.y0 <= required.y0
                && rect.x1 >= required.x1
                && rect.y1 >= required.y1),
            "组合 平移+旋转 的 damage 必须覆盖绕动画后中心扫掠的区域 {required:?}，实际 {:?}",
            record.damage
        );
    }

    #[test]
    fn a_rotate_handoff_rotation_center_follows_the_animated_translate() {
        use crate::render::compose::expand_at;

        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("暖帧");
        let spec = combined_spec(2000);
        let translation = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(0.0), px(100.0))),
                spec,
            )
            .expect("translate");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec,
            )
            .expect("rotate");
        assert!(drive_until(&mut app, has_handoff), "组合动画必须交棒");
        let start = slot_start(&app, translation);
        let slot = palette_slot_of(&app, node);
        let scene = Arc::clone(app.pending_scene().expect("scene"));
        let motion = Arc::clone(scene.motion().expect("motion table"));
        assert_eq!(
            motion
                .evaluate(start)
                .rotation_for(slot)
                .expect("rotation")
                .1,
            [40.0, 20.0],
            "交棒相对枢轴 = 盒中心相对布局原点的设备偏移"
        );
        for millis in [200u64, 500, 900, 1400, 1800] {
            let at = start + Duration::from_millis(millis);
            let translate = 100.0 * millis as f32 / 2000.0;
            let expanded = expand_at(&scene, at).expect("expand_at");
            let entry = expanded
                .payload
                .palette()
                .expect("palette")
                .slot_rotation(slot);
            let expected = [140.0, 120.0 + translate];
            assert!(
                (entry[2] - expected[0]).abs() < 0.6 && (entry[3] - expected[1]).abs() < 0.6,
                "t={millis}ms 调色板旋转中心必须跟随动画平移 {expected:?}，实际 {:?}",
                [entry[2], entry[3]]
            );
        }
    }

    #[test]
    fn a_rotate_handoff_rotation_center_follows_the_animated_scale() {
        use crate::render::compose::expand_at;

        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("window").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node");
        let _ = app.drain().expect("暖帧");
        let spec = combined_spec(2000);
        let scaling = app
            .app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Scale(crate::math::Vec2::new(2.0, 2.0)),
                spec,
            )
            .expect("scale");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec,
            )
            .expect("rotate");
        assert!(drive_until(&mut app, has_handoff), "组合动画必须交棒");
        let start = slot_start(&app, scaling);
        let slot = palette_slot_of(&app, node);
        let scene = Arc::clone(app.pending_scene().expect("scene"));
        assert_eq!(
            scene
                .motion()
                .expect("motion table")
                .evaluate(start)
                .rotation_for(slot)
                .expect("rotation")
                .1,
            [40.0, 20.0],
            "相对枢轴是盒中心在缩放前的设备偏移"
        );
        for millis in [400u64, 900, 1600] {
            let at = start + Duration::from_millis(millis);
            let scale = 1.0 + millis as f32 / 2000.0;
            let expanded = expand_at(&scene, at).expect("expand_at");
            let entry = expanded
                .payload
                .palette()
                .expect("palette")
                .slot_rotation(slot);
            let expected = [100.0 + 40.0 * scale, 100.0 + 20.0 * scale];
            assert!(
                (entry[2] - expected[0]).abs() < 0.6 && (entry[3] - expected[1]).abs() < 0.6,
                "t={millis}ms 调色板旋转中心必须跟随动画缩放 {expected:?}，实际 {:?}",
                [entry[2], entry[3]]
            );
        }
    }

    #[test]
    fn a_rotated_leaf_hits_its_rendered_pixels_on_palette_and_baked_tiers() {
        use crate::paint::style_builder::StyleBuilder;

        let hit_pattern = |hits: &[(f32, f32)], node: Option<NodeId>, app: &TestApp| -> Vec<bool> {
            hits.iter()
                .map(|(x, y)| {
                    app.probe()
                        .hit(LogicalPoint::new(px(*x), px(*y)))
                        .is_some_and(|hit| Some(hit.node) == node)
                })
                .collect()
        };

        let mut palette = TestApp::new();
        let window = palette.window_id();
        let root = palette.app().window(window).expect("window").tree().root();
        let palette_node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(100.0), px(100.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                palette
                    .app_mut()
                    .window_mut(window)
                    .expect("window")
                    .tree_mut(),
                root,
            )
            .expect("palette node");
        let _ = palette.drain().expect("暖帧");
        palette
            .app_mut()
            .animate(
                window,
                palette_node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("rotate");
        let _ = palette.drain().expect("rotated frame");

        let mut baked = TestApp::new();
        let window = baked.window_id();
        let root = baked.app().window(window).expect("window").tree().root();
        let clip = {
            let tree = baked
                .app_mut()
                .window_mut(window)
                .expect("window")
                .tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(60.0))
                        .top(px(60.0))
                        .size(px(160.0), px(160.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("clip")
        };
        let baked_node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(40.0), px(40.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 0.0, 1.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                baked
                    .app_mut()
                    .window_mut(window)
                    .expect("window")
                    .tree_mut(),
                clip,
            )
            .expect("baked node");
        let _ = baked.drain().expect("暖帧");
        baked
            .app_mut()
            .animate(
                window,
                baked_node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("rotate");
        let _ = baked.drain().expect("rotated frame");

        let points = [
            (140.0, 85.0),
            (140.0, 120.0),
            (175.0, 120.0),
            (105.0, 120.0),
            (140.0, 155.0),
        ];
        let palette_hits = hit_pattern(&points, Some(palette_node), &palette);
        let baked_hits = hit_pattern(&points, Some(baked_node), &baked);
        assert_eq!(
            palette_hits,
            vec![true, true, false, false, true],
            "palette 层命中必须与旋转后的渲染一致"
        );
        assert_eq!(
            baked_hits, palette_hits,
            "baked 层与 palette 层的旋转命中必须一致"
        );
    }

    #[test]
    fn replacing_one_handoff_keeps_the_other_tracks_in_the_window_motion_table() {
        let (mut app, node_a, _sink, _log) = setup();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node_b = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(100.0), px(100.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 1.0, 0.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node b");
        let _ = app.drain().expect("node b warm frame");
        animate_opacity(&mut app, node_a, 0.25, 400);
        animate_opacity(&mut app, node_b, 0.5, 400);
        assert!(
            drive_until(&mut app, |app| {
                let window = app.window_id();
                app.app()
                    .animation_state
                    .animations
                    .iter()
                    .filter(|slot| slot.window == window && slot.handoff.is_some())
                    .count()
                    >= 2
            }),
            "两个透明度动画都必须交棒"
        );
        let replaced_track = AnimationTrack::Node {
            node: node_b,
            target: AnimationTarget::Opacity(0.9),
            from: AnimatedFrom::Opacity(0.5),
        };
        let replaced = super::take_same_target_slots(app.app_mut(), &replaced_track);
        assert_eq!(replaced.len(), 1, "替换必须只命中 B 的交棒槽位");
        let table = app
            .app_mut()
            .window_mut(window)
            .expect("window")
            .take_motion()
            .expect("motion table after replace");
        assert!(
            !table.is_empty(),
            "替换 B 时不得在 animations 清空窗口内重建 motion 表（A 的补丁会丢一帧）"
        );
    }

    #[test]
    fn cancelling_one_handoff_keeps_the_other_tracks_in_the_window_motion_table() {
        let (mut app, node_a, _sink, _log) = setup();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let node_b = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(100.0), px(100.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::srgb(0.0, 1.0, 0.0, 1.0),
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("node b");
        let _ = app.drain().expect("node b warm frame");
        animate_opacity(&mut app, node_a, 0.25, 400);
        let cancelled = animate_opacity(&mut app, node_b, 0.5, 400);
        assert!(
            drive_until(&mut app, |app| {
                let window = app.window_id();
                app.app()
                    .animation_state
                    .animations
                    .iter()
                    .filter(|slot| slot.window == window && slot.handoff.is_some())
                    .count()
                    >= 2
            }),
            "两个透明度动画都必须交棒"
        );
        assert!(
            app.app_mut().cancel_animation(&cancelled),
            "取消必须命中 B 的交棒槽位"
        );
        let table = app
            .app_mut()
            .window_mut(window)
            .expect("window")
            .take_motion()
            .expect("motion table after cancel");
        assert!(
            !table.is_empty(),
            "取消 B 时不得在 animations 清空窗口内重建 motion 表（A 的补丁会丢一帧）"
        );
    }

    #[test]
    fn hit_testing_samples_the_handoff_motion_mid_animation() {
        let (mut app, node, _sink, _log) = setup();
        let window = app.window_id();
        let spec = AnimationSpec::Tween {
            duration: Duration::from_millis(400),
            easing: Easing::Linear,
        };
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(100.0), px(0.0))),
                spec,
            )
            .expect("translate");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Rotate(std::f32::consts::FRAC_PI_2),
                spec,
            )
            .expect("rotate");
        assert!(
            drive_until(&mut app, has_handoff),
            "translate+rotate 必须交棒"
        );
        app.advance(Duration::from_millis(200));
        let slot = app
            .app()
            .animation_state
            .animations
            .iter()
            .find(|slot| {
                slot.handoff.is_some()
                    && matches!(&slot.track, AnimationTrack::Node { node: tracked, .. } if *tracked == node)
            })
            .expect("handoff slot");
        let elapsed = app.app().frame_time().saturating_duration_since(slot.start);
        let progress = (elapsed.as_secs_f32() / 0.4).clamp(0.0, 1.0);
        let visual_center = LogicalPoint::new(px(100.0 * progress + 20.0), px(20.0));
        let outcome = app.inject(crate::event::InputEvent::pointer_move(
            visual_center,
            crate::event::Modifiers::empty(),
        ));
        assert_eq!(
            outcome.hit.map(|hit| hit.node),
            Some(node),
            "交棒期间 hit-test 必须使用运动表采样后的视觉位置 {visual_center:?}"
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod scoped_completion_tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    use crate::{
        app::{AnimationCompletion, AnimationEndKind},
        interaction::{AnimationId, AnimationSpec, AnimationTarget, Easing},
        math::{LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId, signal::SignalScope},
        paint::{color::Color, style::PaintSpec},
        test_support::app::TestApp,
        window::WindowId,
    };

    fn spec(millis: u64) -> AnimationSpec {
        AnimationSpec::Tween {
            duration: Duration::from_millis(millis),
            easing: Easing::Linear,
        }
    }

    fn mount(app: &mut TestApp, window: WindowId) -> NodeId {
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
            .expect("node")
    }

    fn animate(app: &mut TestApp, window: WindowId, node: NodeId, millis: u64) -> AnimationId {
        app.app_mut()
            .animate_progress(window, &[node], spec(millis))
            .expect("animate")
            .0
    }

    fn drive(app: &mut TestApp, window: WindowId, mut predicate: impl FnMut(&TestApp) -> bool) {
        for _ in 0..400 {
            if predicate(app) {
                return;
            }
            app.app_mut().advance_clock(Duration::from_millis(16));
            let _ = app.app_mut().frame(window).expect("window");
        }
        assert!(predicate(app), "驱动 400 帧后条件仍未满足");
    }

    #[test]
    fn scoped_handlers_rearm_only_their_own_animation_and_the_global_handler_still_fires() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node_a = mount(&mut app, window);
        let node_b = mount(&mut app, window);
        let scope_a = app.app_mut().signal_scope();
        let scope_b = app.app_mut().signal_scope();

        let current_a = Rc::new(Cell::new(None::<AnimationId>));
        let current_b = Rc::new(Cell::new(None::<AnimationId>));
        let count_a = Rc::new(Cell::new(0u32));
        let count_b = Rc::new(Cell::new(0u32));
        let global_finished = Rc::new(Cell::new(0u32));

        {
            let tracked = Rc::clone(&current_a);
            let count = Rc::clone(&count_a);
            app.app_mut()
                .on_animation_complete_scoped(scope_a, move |app, event| {
                    if event.kind != AnimationEndKind::Finished || tracked.get() != Some(event.id) {
                        return;
                    }
                    count.set(count.get() + 1);
                    if count.get() < 3 {
                        let next = app
                            .animate_progress(window, &[node_a], spec(20))
                            .expect("re-arm a")
                            .0;
                        tracked.set(Some(next));
                    }
                });
        }
        {
            let tracked = Rc::clone(&current_b);
            let count = Rc::clone(&count_b);
            app.app_mut()
                .on_animation_complete_scoped(scope_b, move |app, event| {
                    if event.kind != AnimationEndKind::Finished || tracked.get() != Some(event.id) {
                        return;
                    }
                    count.set(count.get() + 1);
                    if count.get() < 3 {
                        let next = app
                            .animate_progress(window, &[node_b], spec(20))
                            .expect("re-arm b")
                            .0;
                        tracked.set(Some(next));
                    }
                });
        }
        {
            let global = Rc::clone(&global_finished);
            app.app_mut().on_animation_complete(move |_app, event| {
                if event.kind == AnimationEndKind::Finished {
                    global.set(global.get() + 1);
                }
            });
        }

        current_a.set(Some(animate(&mut app, window, node_a, 20)));
        current_b.set(Some(animate(&mut app, window, node_b, 20)));
        drive(&mut app, window, |_app| {
            count_a.get() == 3 && count_b.get() == 3
        });
        assert_eq!(count_a.get(), 3, "scope A 必须独立自迭代三次");
        assert_eq!(count_b.get(), 3, "scope B 必须独立自迭代三次");
        assert_eq!(
            global_finished.get(),
            6,
            "全局单槽 handler 必须继续收到所有完成事件"
        );
        assert!(!app.app().animations_running(window));
    }

    #[test]
    fn a_released_scope_stops_receiving_completions() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, window);
        let kept_scope = app.app_mut().signal_scope();
        let released_scope = app.app_mut().signal_scope();
        let _released_signal = app.app_mut().signal_scoped(released_scope, 0u32);

        let kept = Rc::new(RefCell::new(Vec::<AnimationCompletion>::new()));
        let released = Rc::new(RefCell::new(Vec::<AnimationCompletion>::new()));
        {
            let log = Rc::clone(&kept);
            app.app_mut()
                .on_animation_complete_scoped(kept_scope, move |_app, event| {
                    log.borrow_mut().push(event);
                });
        }
        {
            let log = Rc::clone(&released);
            app.app_mut()
                .on_animation_complete_scoped(released_scope, move |_app, event| {
                    log.borrow_mut().push(event);
                });
        }
        let _first = animate(&mut app, window, node, 20);
        drive(&mut app, window, |_app| !released.borrow().is_empty());
        assert!(
            !kept.borrow().is_empty(),
            "两个作用域的 handler 都必须收到完成事件"
        );
        assert!(app.app_mut().release_scope(released_scope) > 0);
        released.borrow_mut().clear();
        let events_before = kept.borrow().len();
        let _second = animate(&mut app, window, node, 20);
        drive(&mut app, window, |_app| kept.borrow().len() > events_before);
        assert!(
            released.borrow().is_empty(),
            "已释放作用域的 handler 不得再被调用：{:?}",
            released.borrow()
        );
        assert!(
            kept.borrow().len() > events_before,
            "存活作用域的 handler 必须继续收到完成事件"
        );
    }

    #[test]
    fn a_scoped_handler_sees_completions_from_every_window_and_rearms_in_its_window() {
        let mut app = TestApp::new();
        let first = app.window_id();
        let second = app
            .app_mut()
            .try_create_window(crate::window::WindowOptions::default())
            .expect("second window");
        let node_first = mount(&mut app, first);
        let node_second = mount(&mut app, second);
        let scope = app.app_mut().signal_scope();

        let windows = Rc::new(RefCell::new(Vec::<WindowId>::new()));
        let rearmed = Rc::new(Cell::new(0u32));
        {
            let windows = Rc::clone(&windows);
            let rearmed = Rc::clone(&rearmed);
            app.app_mut()
                .on_animation_complete_scoped(scope, move |app, event| {
                    if event.kind != AnimationEndKind::Finished {
                        return;
                    }
                    windows.borrow_mut().push(event.id.window());
                    if rearmed.get() >= 2 {
                        return;
                    }
                    rearmed.set(rearmed.get() + 1);
                    let node = if event.id.window() == first {
                        node_first
                    } else {
                        node_second
                    };
                    let _ = app
                        .animate_progress(event.id.window(), &[node], spec(20))
                        .expect("re-arm");
                });
        }
        animate(&mut app, first, node_first, 20);
        animate(&mut app, second, node_second, 20);
        for _ in 0..400 {
            app.app_mut().advance_clock(Duration::from_millis(16));
            for window in [first, second] {
                let _ = app.app_mut().frame(window).expect("window");
            }
            if rearmed.get() == 2 && windows.borrow().len() >= 2 {
                break;
            }
        }
        let seen = windows.borrow().clone();
        assert!(
            seen.contains(&first) && seen.contains(&second),
            "同一 scoped handler 必须收到两个窗口的完成事件：{seen:?}"
        );
        assert_eq!(rearmed.get(), 2, "两个窗口都必须完成一次独立的 re-arm");
    }

    #[test]
    fn a_scoped_animation_reports_only_to_its_owner_scope() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, window);
        let other = mount(&mut app, window);
        let scope = app.app_mut().signal_scope();
        let owner = Rc::new(Cell::new(None::<SignalScope>));
        let scoped_for_scoped = Rc::new(Cell::new(0u32));
        let global_for_scoped = Rc::new(Cell::new(0u32));
        let global_for_normal = Rc::new(Cell::new(0u32));
        let scoped_for_normal = Rc::new(Cell::new(0u32));
        let scoped_id = Rc::new(Cell::new(None::<AnimationId>));
        let normal_id = Rc::new(Cell::new(None::<AnimationId>));
        {
            let owner = Rc::clone(&owner);
            let scoped_for_scoped = Rc::clone(&scoped_for_scoped);
            let scoped_for_normal = Rc::clone(&scoped_for_normal);
            let scoped_id = Rc::clone(&scoped_id);
            let normal_id = Rc::clone(&normal_id);
            app.app_mut()
                .on_animation_complete_scoped(scope, move |_app, event| {
                    if event.kind != AnimationEndKind::Finished {
                        return;
                    }
                    owner.set(event.owner);
                    if scoped_id.get() == Some(event.id) {
                        scoped_for_scoped.set(scoped_for_scoped.get() + 1);
                    }
                    if normal_id.get() == Some(event.id) {
                        scoped_for_normal.set(scoped_for_normal.get() + 1);
                    }
                });
        }
        {
            let global_for_scoped = Rc::clone(&global_for_scoped);
            let global_for_normal = Rc::clone(&global_for_normal);
            let scoped_id = Rc::clone(&scoped_id);
            let normal_id = Rc::clone(&normal_id);
            app.app_mut().on_animation_complete(move |_app, event| {
                if event.kind != AnimationEndKind::Finished {
                    return;
                }
                if scoped_id.get() == Some(event.id) {
                    global_for_scoped.set(global_for_scoped.get() + 1);
                }
                if normal_id.get() == Some(event.id) {
                    global_for_normal.set(global_for_normal.get() + 1);
                }
            });
        }
        let scoped = app
            .app_mut()
            .animate_scoped(scope, window, node, AnimationTarget::Rotate(1.0), spec(40))
            .expect("scoped");
        scoped_id.set(Some(scoped));
        drive(&mut app, window, |_app| scoped_for_scoped.get() >= 1);
        assert_eq!(owner.get(), Some(scope), "完成事件必须携带 owner scope");
        assert_eq!(
            global_for_scoped.get(),
            0,
            "scope 拥有的动画不得泄漏到全局 handler"
        );
        let normal = app
            .app_mut()
            .animate(window, other, AnimationTarget::Rotate(1.0), spec(40))
            .expect("normal");
        normal_id.set(Some(normal));
        drive(&mut app, window, |_app| global_for_normal.get() >= 1);
        assert_eq!(
            scoped_for_normal.get(),
            1,
            "普通动画的语义不变（全局 + scoped 都收到）"
        );
        assert_eq!(global_for_scoped.get(), 0);
    }

    #[test]
    fn re_registering_a_scope_replaces_its_completion_handler() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, window);
        let scope = app.app_mut().signal_scope();
        let first = Rc::new(Cell::new(0u32));
        let second = Rc::new(Cell::new(0u32));
        {
            let first = Rc::clone(&first);
            app.app_mut()
                .on_animation_complete_scoped(scope, move |_app, event| {
                    if event.kind == AnimationEndKind::Finished {
                        first.set(first.get() + 1);
                    }
                });
        }
        {
            let second = Rc::clone(&second);
            app.app_mut()
                .on_animation_complete_scoped(scope, move |_app, event| {
                    if event.kind == AnimationEndKind::Finished {
                        second.set(second.get() + 1);
                    }
                });
        }
        app.app_mut()
            .animate_scoped(scope, window, node, AnimationTarget::Rotate(1.0), spec(40))
            .expect("scoped");
        drive(&mut app, window, |_app| second.get() >= 1);
        assert_eq!(first.get(), 0, "同一 scope 的旧 handler 必须被替换");
        assert_eq!(second.get(), 1, "同一事件只派发一次");
    }

    #[test]
    fn a_panicking_completion_handler_does_not_disable_later_dispatch() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, window);
        let scope = app.app_mut().signal_scope();
        let panicked = Rc::new(Cell::new(false));
        {
            let panicked = Rc::clone(&panicked);
            app.app_mut()
                .on_animation_complete_scoped(scope, move |_app, event| {
                    if event.kind == AnimationEndKind::Finished && !panicked.get() {
                        panicked.set(true);
                        panic!("handler panic");
                    }
                });
        }
        app.app_mut()
            .animate_scoped(scope, window, node, AnimationTarget::Rotate(1.0), spec(40))
            .expect("scoped");
        let mut observed_panic = false;
        for _ in 0..10 {
            app.app_mut().advance_clock(Duration::from_millis(16));
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let _ = app.app_mut().frame(window);
            }));
            if outcome.is_err() {
                observed_panic = true;
                break;
            }
        }
        assert!(observed_panic, "handler panic 必须上抛");
        let seen = Rc::new(Cell::new(0u32));
        {
            let seen = Rc::clone(&seen);
            app.app_mut().on_animation_complete(move |_app, event| {
                if event.kind == AnimationEndKind::Finished {
                    seen.set(seen.get() + 1);
                }
            });
        }
        app.app_mut()
            .animate(window, node, AnimationTarget::Rotate(0.0), spec(40))
            .expect("later animation");
        for _ in 0..6 {
            app.app_mut().advance_clock(Duration::from_millis(16));
            let _ = app.app_mut().frame(window);
        }
        assert!(
            seen.get() >= 1,
            "一次 handler panic 不得永久禁用完成事件派发"
        );
    }

    #[test]
    fn a_completion_carries_the_sampling_time_of_its_frame() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, window);
        let dispatch_clock = Rc::new(Cell::new(None));
        {
            let dispatch_clock = Rc::clone(&dispatch_clock);
            app.app_mut().on_animation_complete(move |app, event| {
                if event.kind == AnimationEndKind::Finished {
                    dispatch_clock.set(Some(app.clock()));
                }
            });
        }
        let captured = Rc::new(Cell::new(None));
        {
            let captured = Rc::clone(&captured);
            let scope = app.app_mut().signal_scope();
            app.app_mut()
                .on_animation_complete_scoped(scope, move |_app, event| {
                    if event.kind == AnimationEndKind::Finished {
                        captured.set(Some(event.finished_at));
                    }
                });
        }
        app.app_mut()
            .animate(window, node, AnimationTarget::Rotate(1.0), spec(40))
            .expect("animate");
        drive(&mut app, window, |_app| captured.get().is_some());
        assert_eq!(
            captured.get(),
            dispatch_clock.get(),
            "事件携带的采样时刻必须等于完成判定帧的 App 帧时间"
        );
    }

    #[test]
    fn closing_a_window_prunes_its_scoped_completion_handlers() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let scope = *app
            .app()
            .window_set
            .scopes
            .get(&window)
            .expect("window scope");
        app.app_mut()
            .on_animation_complete_scoped(scope, |_app, _event| {});
        assert_eq!(
            app.app().animation_state.scoped_complete_handlers.len(),
            1,
            "前置条件：窗口 scope 上注册了完成 handler"
        );
        assert!(app.app_mut().close_window(window), "窗口必须关闭");
        assert!(
            app.app()
                .animation_state
                .scoped_complete_handlers
                .is_empty(),
            "关闭窗口必须清理其 scope 的完成 handler"
        );
    }

    #[test]
    fn re_registering_during_dispatch_keeps_one_handler_per_scope() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, window);
        let scope = app.app_mut().signal_scope();
        let calls = Rc::new(Cell::new(0u32));
        {
            let calls = Rc::clone(&calls);
            app.app_mut()
                .on_animation_complete_scoped(scope, move |app, event| {
                    if event.kind != AnimationEndKind::Finished {
                        return;
                    }
                    let count = calls.get();
                    calls.set(count + 1);
                    if count == 0 {
                        let handler_calls = Rc::clone(&calls);
                        app.on_animation_complete_scoped(scope, move |_app, event| {
                            if event.kind == AnimationEndKind::Finished {
                                handler_calls.set(handler_calls.get() + 1);
                            }
                        });
                    }
                });
        }
        animate(&mut app, window, node, 20);
        drive(&mut app, window, |_app| calls.get() >= 1);
        animate(&mut app, window, node, 20);
        drive(&mut app, window, |current| {
            !current.app().animations_running(window) && calls.get() >= 2
        });
        assert_eq!(
            calls.get(),
            2,
            "dispatch 期间重注册同一 scope 不得让后续事件重复派发"
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod color_motion_tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use crate::{
        app::AnimationEndKind,
        interaction::{AnimationSpec, AnimationTarget, Easing},
        math::{DeviceRect, LogicalRect, dp, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            color::{Color, ColorResolver},
            primitive::{Border, Primitive},
            style::PaintSpec,
        },
        render::motion::{ColorChannel, MotionTable},
        test_support::{
            app::TestApp,
            recording_sink::{RecordingSink, recording_sink},
        },
    };

    const BLUE: Color = Color::srgb(0.0, 0.0, 1.0, 1.0);
    const RED: Color = Color::srgb(1.0, 0.0, 0.0, 1.0);
    const GREEN: Color = Color::srgb(0.0, 1.0, 0.0, 1.0);
    const WHITE: Color = Color::srgb(1.0, 1.0, 1.0, 1.0);

    fn spec(millis: u64) -> AnimationSpec {
        AnimationSpec::Tween {
            duration: Duration::from_millis(millis),
            easing: Easing::Linear,
        }
    }

    fn boxed(paint: PaintSpec) -> (TestApp, NodeId, Arc<RecordingSink>) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink.clone());
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(20.0), px(30.0), px(80.0), px(40.0)))
            .paint(paint)
            .build(
                app.app_mut().window_mut(window).expect("窗口").tree_mut(),
                root,
            )
            .expect("节点");
        let _ = app.drain().expect("暖帧");
        (app, node, sink)
    }

    fn setup(paint: PaintSpec) -> (TestApp, NodeId, Arc<RecordingSink>) {
        boxed(paint)
    }

    fn tick(app: &mut TestApp, millis: u64) {
        app.advance(Duration::from_millis(millis));
        let _ = app.drain().expect("帧");
    }

    fn drive_until(app: &mut TestApp, mut predicate: impl FnMut(&TestApp) -> bool) -> bool {
        for _ in 0..300 {
            if predicate(app) {
                return true;
            }
            tick(app, 16);
        }
        predicate(app)
    }

    fn color_handoff_active(app: &TestApp) -> bool {
        app.app().animation_state.animations.iter().any(|slot| {
            slot.handoff
                .as_ref()
                .is_some_and(|b| b.color_slot().is_some())
        })
    }

    fn handoff_timing(app: &TestApp) -> (Instant, Duration) {
        let slot = app
            .app()
            .animation_state
            .animations
            .iter()
            .find(|slot| slot.handoff.is_some())
            .expect("handoff slot");
        (slot.start, slot.curve.duration())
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

    fn slot_of(app: &TestApp, node: NodeId) -> u32 {
        let tree = app.app().window(app.window_id()).expect("窗口").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        let slot = tree.chunks.chunk_color_slot(chunk);
        assert_ne!(
            slot,
            crate::paint::scene::CHUNK_COLOR_SLOT_NONE,
            "chunk 必须已 stamp 颜色补丁槽位"
        );
        slot
    }

    fn roles_of(app: &TestApp, node: NodeId) -> Vec<u8> {
        let tree = app.app().window(app.window_id()).expect("窗口").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        tree.chunks.chunk_color_roles(chunk).to_vec()
    }

    fn primitive_kinds_of(app: &TestApp, node: NodeId) -> Vec<&'static str> {
        let tree = app.app().window(app.window_id()).expect("窗口").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        tree.chunks
            .chunk_primitives(chunk)
            .expect("payload")
            .iter()
            .map(|primitive| match primitive {
                Primitive::Quad(_) => "quad",
                Primitive::GlyphRun(_) => "glyph_run",
                Primitive::Image(_) => "image",
                Primitive::Shadow(_) => "shadow",
                Primitive::Path(_) => "path",
                Primitive::Geometry(_) => "geometry",
                Primitive::Canvas(_) => "canvas",
                Primitive::Text(_) => "text",
            })
            .collect()
    }

    fn animated_fill(app: &TestApp, node: NodeId) -> Option<Color> {
        app.app()
            .window(app.window_id())
            .expect("窗口")
            .tree()
            .animated_fill_at(node.index() as usize)
    }

    fn animated_border(app: &TestApp, node: NodeId) -> Option<Color> {
        app.app()
            .window(app.window_id())
            .expect("窗口")
            .tree()
            .animated_border_at(node.index() as usize)
    }

    fn animated_foreground(app: &TestApp, node: NodeId) -> Option<Color> {
        app.app()
            .window(app.window_id())
            .expect("窗口")
            .tree()
            .animated_foreground_at(node.index() as usize)
    }

    fn first_glyph_run_color(app: &TestApp, node: NodeId) -> [f32; 4] {
        let tree = app.app().window(app.window_id()).expect("窗口").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        tree.chunks
            .chunk_primitives(chunk)
            .expect("payload")
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::GlyphRun(run) => Some(ColorResolver.resolve(run.color).components),
                _ => None,
            })
            .expect("glyph run")
    }

    fn expand_at(app: &TestApp, at: Instant) -> crate::render::frame::ExpandedFrame {
        let scene = Arc::clone(app.pending_scene().expect("场景"));
        crate::render::compose::expand_at(&scene, at).expect("expand")
    }

    fn palette_channel(
        app: &TestApp,
        at: Instant,
        slot: u32,
        channel: ColorChannel,
    ) -> ([f32; 4], [f32; 4]) {
        let expanded = expand_at(app, at);
        expanded
            .payload
            .palette()
            .expect("palette")
            .slot_color(slot, channel)
    }

    fn lerp_color(from: Color, to: Color, progress: f32) -> Color {
        crate::interaction::animation::lerp_color(from, to, progress)
    }

    fn completion_log(app: &mut TestApp) -> Arc<std::sync::Mutex<Vec<AnimationEndKind>>> {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = Arc::clone(&log);
        app.app_mut().on_animation_complete(move |_app, event| {
            observed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.kind);
        });
        log
    }

    fn mount_text(app: &mut TestApp, text: &'static str) -> NodeId {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = NodeBuilder::text(
            smol_str::SmolStr::new_static(text),
            crate::text::TextStylePatch::new(px(14.0)),
        )
        .layout_override(LogicalRect::new(px(20.0), px(30.0), px(120.0), px(24.0)))
        .build(
            app.app_mut().window_mut(window).expect("窗口").tree_mut(),
            root,
        )
        .expect("文本节点");
        let _ = app.drain().expect("暖帧");
        node
    }

    fn chunk_roles_include(app: &TestApp, node: NodeId, role: u8) -> bool {
        roles_of(app, node)
            .iter()
            .any(|candidate| candidate & role != 0)
    }

    #[test]
    fn a_fill_handoff_follows_a_layout_move_without_dropping_the_patch() {
        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(RED),
                AnimationSpec::Tween {
                    duration: Duration::from_secs(2),
                    easing: Easing::Linear,
                },
            )
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "fill 必须交棒");
        let slot = slot_of(&app, node);
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_layout_override(
                node,
                Some(crate::layout::LayoutOverride::new(LogicalRect::new(
                    px(260.0),
                    px(30.0),
                    px(80.0),
                    px(40.0),
                ))),
            )
            .expect("移动节点");
        tick(&mut app, 16);
        tick(&mut app, 16);
        assert!(
            color_handoff_active(&app),
            "布局移动后颜色补丁仍必须有效（基色未变）"
        );
        assert_eq!(
            slot_of(&app, node),
            slot,
            "重烘焙必须把同一颜色槽位重新 stamp 到 chunk"
        );
        let tree = app.app().window(window).expect("窗口").tree();
        assert_eq!(
            tree.chunk_origin(node)
                .map(|origin| [origin.x.value(), origin.y.value()]),
            Some([260.0, 30.0]),
            "外部化 chunk 必须跟随新的布局位置"
        );
        let (start, _) = handoff_timing(&app);
        let (mul, _) = motion_table(&app)
            .evaluate(start + Duration::from_millis(500))
            .color_for(slot, ColorChannel::Fill)
            .expect("布局移动后 motion 表必须保留 fill 补丁");
        assert!((mul - 0.75).abs() < 1e-6, "布局移动不得重置补丁进度：{mul}");
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "布局移动后 fill 动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
    }

    #[test]
    fn a_fill_animation_hands_off_the_frozen_base_and_the_render_thread_patch() {
        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let log = completion_log(&mut app);
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(200))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "无裁剪的叶子必须交棒到颜色通道");
        assert_eq!(
            animated_fill(&app, node),
            Some(BLUE),
            "交棒帧必须把 UI 烘焙基色冻结在 from（不能提前烘到中间色）"
        );
        let slot = slot_of(&app, node);
        assert!(
            chunk_roles_include(&app, node, crate::paint::instance::COLOR_ROLE_FILL),
            "背景 quad 必须标记 fill 角色"
        );
        let (start, duration) = handoff_timing(&app);
        assert_eq!(duration, Duration::from_millis(200));
        let deadline = start + Duration::from_millis(50);
        let (mul, add) = motion_table(&app)
            .evaluate(deadline)
            .color_for(slot, ColorChannel::Fill)
            .expect("motion 表必须携带 fill 补丁");
        assert!((mul - 0.75).abs() < 1e-6, "mul = 1 - t：{mul}");
        let expected_add = ColorResolver
            .resolve(RED)
            .components
            .map(|value| value * 0.25);
        assert_eq!(add, expected_add, "add = target * t（线性预乘）");
        let (palette_mul, palette_add) = palette_channel(&app, deadline, slot, ColorChannel::Fill);
        assert!((palette_mul[0] - 0.75).abs() < 1e-6);
        assert_eq!(palette_add, expected_add);
        assert_eq!(
            palette_mul,
            [0.75, 0.75, 0.75, 0.75],
            "颜色补丁是逐通道标量乘"
        );
        let base_scene_palette = app.pending_scene().expect("场景").palette().clone();
        let expanded = expand_at(&app, deadline);
        let patched = expanded.payload.palette().expect("palette");
        assert_eq!(
            patched.slot_transform(slot),
            base_scene_palette.slot_transform(slot),
            "颜色补丁不得改动仿射入口"
        );
        assert_eq!(
            patched.slot_rotation(slot),
            base_scene_palette.slot_rotation(slot),
            "颜色补丁不得改动旋转入口"
        );
        for channel in [ColorChannel::Border, ColorChannel::Foreground] {
            assert_eq!(
                base_scene_palette.slot_color(slot, channel),
                ([1.0; 4], [0.0; 4]),
                "未被动画的颜色通道必须恒等"
            );
        }
        assert_ne!(
            patched.epoch(),
            base_scene_palette.epoch(),
            "补丁必须产生新的 palette epoch（否则 GPU 不重传）"
        );

        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "fill 动画必须收敛"
        );
        assert_eq!(
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            &[AnimationEndKind::Finished],
            "fill 动画必须恰好完成一次"
        );
        assert_eq!(
            animated_fill(&app, node),
            Some(RED),
            "完成后 UI 权威样式必须落到终值颜色"
        );
        let after = expand_at(&app, start + duration);
        assert_eq!(
            after
                .payload
                .palette()
                .expect("palette")
                .slot_color(slot, ColorChannel::Fill),
            ([1.0; 4], [0.0; 4]),
            "完成后必须清除颜色补丁"
        );
        let tree = app.app().window(window).expect("窗口").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        assert_eq!(
            tree.chunks.chunk_color_slot(chunk),
            crate::paint::scene::CHUNK_COLOR_SLOT_NONE,
            "完成后 chunk 不得再 stamp 颜色槽位"
        );
        assert!(
            tree.color_patch(node).is_none(),
            "完成后节点颜色槽位必须释放"
        );
        let scene = app.pending_scene().expect("场景");
        assert!(
            scene.motion().is_none_or(|motion| motion.is_empty()),
            "完成后 Scene 不得保留颜色 motion 表"
        );
    }

    #[test]
    fn fill_palette_patches_multiple_nodes_independently() {
        let (mut app, first, _sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let second = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(140.0), px(30.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("窗口").tree_mut(),
                root,
            )
            .expect("第二个节点");
        let _ = app.drain().expect("第二节点暖帧");
        app.app_mut()
            .animate(window, first, AnimationTarget::Fill(RED), spec(200))
            .expect("第一个 fill");
        app.app_mut()
            .animate(window, second, AnimationTarget::Fill(BLUE), spec(400))
            .expect("第二个 fill");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "两个节点都必须交棒");
        let first_slot = slot_of(&app, first);
        let second_slot = slot_of(&app, second);
        assert_ne!(first_slot, second_slot, "两个节点必须使用独立颜色槽位");
        let table = motion_table(&app);
        let start = app
            .app()
            .animation_state
            .animations
            .iter()
            .map(|slot| slot.start)
            .min()
            .expect("动画槽");
        let deadline = start + Duration::from_millis(50);
        let evaluation = table.evaluate(deadline);
        let (first_mul, _) = evaluation
            .color_for(first_slot, ColorChannel::Fill)
            .expect("第一个槽");
        let (second_mul, _) = evaluation
            .color_for(second_slot, ColorChannel::Fill)
            .expect("第二个槽");
        assert!((first_mul - 0.75).abs() < 1e-6, "first t=0.25：{first_mul}");
        assert!(
            (second_mul - 0.875).abs() < 1e-6,
            "second t=50/400=0.125：{second_mul}"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "两个 fill 动画都必须收敛"
        );
        assert_eq!(animated_fill(&app, first), Some(RED));
        assert_eq!(animated_fill(&app, second), Some(BLUE));
    }

    #[test]
    fn a_fill_handoff_survives_a_dpr_change_and_lands_the_final_color() {
        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(1000))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "fill 必须交棒");
        let slot = slot_of(&app, node);
        app.set_dpr(crate::math::DevicePixelRatio::new(2.0).expect("2x"));
        let _ = app.drain().expect("DPI 帧");
        assert!(
            color_handoff_active(&app),
            "颜色补丁与 DPR 无关：DPI 变化不得丢弃 fill 交棒"
        );
        assert_eq!(slot_of(&app, node), slot, "DPI 变化后槽位保持稳定");
        let (start, _) = handoff_timing(&app);
        let (mul, _) = motion_table(&app)
            .evaluate(start + Duration::from_millis(250))
            .color_for(slot, ColorChannel::Fill)
            .expect("DPI 后 motion 表仍须携带 fill 补丁");
        assert!((mul - 0.75).abs() < 1e-6, "DPI 后补丁继续按曲线推进：{mul}");
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "DPI 变化后 fill 动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
    }

    #[test]
    fn a_rebaked_fill_chunk_restamps_the_slot_and_keeps_animating() {
        use crate::paint::style_builder::StyleBuilder;

        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let container = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let root = tree.root();
            NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(200.0), px(200.0)).build())
                .build(tree, root)
                .expect("容器")
        };
        let node = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(40.0), px(40.0)).build())
                .paint(PaintSpec {
                    background: BLUE,
                    ..PaintSpec::default()
                })
                .build(tree, container)
                .expect("节点")
        };
        let _ = app.drain().expect("暖帧");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(RED),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(500),
                    easing: Easing::Linear,
                },
            )
            .expect("fill 动画");
        assert!(drive_until(&mut app, color_handoff_active), "fill 必须交棒");
        let slot = slot_of(&app, node);
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .tree_mut()
            .set_style(
                container,
                StyleBuilder::new()
                    .size(px(200.0), px(200.0))
                    .overflow_hidden()
                    .build(),
            )
            .expect("裁剪祖先");
        let _ = app.drain().expect("重烘焙帧");
        let _ = app.drain().expect("重验证帧");
        assert!(
            color_handoff_active(&app),
            "chunk 重烘焙后颜色交棒必须保持（槽位由节点映射重新 stamp）"
        );
        assert_eq!(slot_of(&app, node), slot, "重烘焙必须保持同一颜色槽位");
        assert!(
            !motion_table(&app).is_empty(),
            "重烘焙后 motion 表仍必须携带颜色补丁"
        );
        let tree = app.app().window(window).expect("窗口").tree();
        assert!(
            tree.chunk_origin(node).is_none(),
            "裁剪祖先下 chunk 必须是烘焙路径"
        );
        let (start, duration) = handoff_timing(&app);
        let deadline = start + duration / 2;
        let (mul, _) = motion_table(&app)
            .evaluate(deadline)
            .color_for(slot, ColorChannel::Fill)
            .expect("重烘焙后补丁仍在推进");
        assert!((mul - 0.5).abs() < 1e-6, "重烘焙不得重置进度：{mul}");
        let mut muls = Vec::new();
        for _ in 0..3 {
            app.advance(Duration::from_millis(16));
            let rendered = app.drain().expect("空闲帧").rendered;
            assert!(!rendered, "交棒后的 UI 帧必须空转（不得逐帧重建场景）");
            let expanded = expand_at(&app, app.app().frame_time());
            muls.push(
                expanded
                    .payload
                    .palette()
                    .expect("palette")
                    .slot_color(slot, ColorChannel::Fill)
                    .0[0],
            );
        }
        assert!(
            muls.windows(2).all(|pair| pair[1] < pair[0]),
            "重烘焙后的渲染线程补丁必须继续推进：{muls:?}"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "裁剪祖先下 fill 动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
    }

    #[test]
    fn a_cancelled_fill_handoff_catches_up_the_sample_and_clears_the_patch() {
        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let log = completion_log(&mut app);
        let window = app.window_id();
        let id = app
            .app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(1000))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "fill 必须交棒");
        tick(&mut app, 16);
        tick(&mut app, 16);
        let (start, duration) = handoff_timing(&app);
        let fraction = app
            .app()
            .clock()
            .saturating_duration_since(start)
            .as_secs_f32()
            / duration.as_secs_f32();
        let expected = lerp_color(BLUE, RED, fraction);
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("取消帧");
        assert_eq!(
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            &[AnimationEndKind::Cancelled],
            "取消必须恰好派发一次 Cancelled"
        );
        assert_eq!(
            animated_fill(&app, node),
            Some(expected),
            "取消必须先 catch-up 取消时刻的曲线颜色"
        );
        let tree = app.app().window(window).expect("窗口").tree();
        assert!(tree.color_patch(node).is_none(), "取消后必须释放颜色槽位");
        let scene = app.pending_scene().expect("场景");
        assert!(
            scene.motion().is_none_or(|motion| motion.is_empty()),
            "取消后的 Scene 不得保留颜色补丁"
        );
    }

    #[test]
    fn idle_pump_frames_advance_the_fill_patch_without_a_ui_frame() {
        let (mut app, node, sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(RED),
                AnimationSpec::Tween {
                    duration: Duration::from_secs(4),
                    easing: Easing::Linear,
                },
            )
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "fill 必须交棒");
        let slot = slot_of(&app, node);
        assert_eq!(
            animated_fill(&app, node),
            Some(BLUE),
            "空闲推帧期间 UI 不得重烘焙交棒基色"
        );
        let mut muls = Vec::new();
        for _ in 0..4 {
            app.advance(Duration::from_millis(16));
            let rendered = app.drain().expect("空闲帧").rendered;
            assert!(!rendered, "交棒后的 UI 帧必须空转（不得逐帧重建场景）");
            assert_eq!(
                animated_fill(&app, node),
                Some(BLUE),
                "空闲推帧不得改写 UI 权威基色"
            );
            let palette = sink.last_palette().expect("pump 帧必须发布 palette");
            muls.push(palette.slot_color(slot, ColorChannel::Fill).0[0]);
        }
        assert!(
            muls.windows(2).all(|pair| pair[1] < pair[0]),
            "scene pump 的 successive deadline 必须让颜色补丁单调推进：{muls:?}"
        );
        assert!(muls[0] < 1.0, "pump 帧必须真的采样到动画中段");
    }

    #[test]
    fn a_fill_on_a_gradient_node_hands_off_without_a_fill_role() {
        let (mut app, node, _sink) = setup(PaintSpec {
            gradient: Some(crate::paint::primitive::Gradient {
                from: WHITE,
                to: Color::BLACK,
                kind: crate::paint::primitive::GradientKind::Horizontal,
            }),
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(200))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(
            color_handoff_active(&app),
            "渐变节点也必须交棒：不能用 UI 逐帧回退"
        );
        assert!(
            !chunk_roles_include(&app, node, crate::paint::instance::COLOR_ROLE_FILL),
            "渐变 quad 不得标记 fill 角色（Fill 对渐变是 no-op）"
        );
        let slot = slot_of(&app, node);
        let (start, duration) = handoff_timing(&app);
        let (mul, _) = motion_table(&app)
            .evaluate(start + duration / 2)
            .color_for(slot, ColorChannel::Fill)
            .expect("渐变节点的 fill 通道补丁仍然存在（不上屏）");
        assert!((mul - 0.5).abs() < 1e-6);
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "渐变节点的 fill 动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
    }

    #[test]
    fn a_fill_on_a_border_only_node_patches_the_transparent_base() {
        let (mut app, node, _sink) = setup(PaintSpec {
            border: Some(Border {
                width: px(2.0),
                color: WHITE,
            }),
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(200))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(
            color_handoff_active(&app),
            "无背景但有边框的节点必须交棒（透明基色可被补丁加色）"
        );
        assert_eq!(
            animated_fill(&app, node),
            Some(Color::TRANSPARENT),
            "交棒帧的冻结基色必须是透明（from=None 的 UI 语义）"
        );
        assert!(
            chunk_roles_include(&app, node, crate::paint::instance::COLOR_ROLE_FILL),
            "透明基色 quad 必须存在 fill 角色"
        );
        assert!(
            chunk_roles_include(&app, node, crate::paint::instance::COLOR_ROLE_BORDER),
            "边框 quad 必须标记 border 角色"
        );
        let slot = slot_of(&app, node);
        let (start, duration) = handoff_timing(&app);
        let (mul, add) = palette_channel(&app, start + duration / 2, slot, ColorChannel::Fill);
        assert!((mul[0] - 0.5).abs() < 1e-6);
        assert_eq!(add, [0.5, 0.0, 0.0, 0.5], "透明基色 + 50% 目标预乘色");
        assert_eq!(
            palette_channel(&app, start + duration / 2, slot, ColorChannel::Border).0,
            [1.0; 4],
            "fill 动画不得染色 border 通道"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "边框节点的 fill 动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
    }

    #[test]
    fn a_fill_on_a_text_node_patches_the_background_not_the_glyph_ink() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let node = mount_text(&mut app, "Kytrix");
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(200))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(
            color_handoff_active(&app),
            "文本节点也必须交棒（背景填充由补丁通道绘制）"
        );
        let kinds = primitive_kinds_of(&app, node);
        let roles = roles_of(&app, node);
        assert_eq!(kinds.len(), roles.len(), "角色表必须与图元一一对应");
        let fill_kinds: Vec<&str> = kinds
            .iter()
            .zip(&roles)
            .filter(|(_, role)| **role & crate::paint::instance::COLOR_ROLE_FILL != 0)
            .map(|(kind, _)| *kind)
            .collect();
        assert_eq!(
            fill_kinds,
            vec!["quad"],
            "只有背景 quad 能获得 fill 角色，glyph run 不得被 fill 染色"
        );
        let glyph_roles: Vec<u8> = kinds
            .iter()
            .zip(&roles)
            .filter(|(kind, _)| **kind == "glyph_run")
            .map(|(_, role)| *role)
            .collect();
        assert!(
            glyph_roles
                .iter()
                .all(|role| role & crate::paint::instance::COLOR_ROLE_FILL == 0),
            "glyph run 不得标记 fill 角色"
        );
        let slot = slot_of(&app, node);
        let (start, duration) = handoff_timing(&app);
        assert_eq!(
            palette_channel(&app, start + duration / 2, slot, ColorChannel::Foreground).0,
            [1.0; 4],
            "fill 动画不得染色前景墨色"
        );
        assert!(
            palette_channel(&app, start + duration / 2, slot, ColorChannel::Fill).0[0] < 1.0,
            "fill 通道必须真的在推进"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "文本节点的 fill 动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
    }

    #[test]
    fn a_border_animation_hands_off_and_patches_the_border_channel() {
        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            border: Some(Border {
                width: px(4.0),
                color: WHITE,
            }),
            ..PaintSpec::default()
        });
        let log = completion_log(&mut app);
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Border(RED), spec(200))
            .expect("border 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "border 必须交棒");
        assert_eq!(
            animated_border(&app, node),
            Some(WHITE),
            "交棒帧必须冻结边框基色"
        );
        assert!(
            chunk_roles_include(&app, node, crate::paint::instance::COLOR_ROLE_BORDER),
            "边框 quad 必须标记 border 角色"
        );
        let slot = slot_of(&app, node);
        let (start, duration) = handoff_timing(&app);
        let deadline = start + duration / 2;
        let (palette_mul, palette_add) =
            palette_channel(&app, deadline, slot, ColorChannel::Border);
        assert!((palette_mul[0] - 0.5).abs() < 1e-6);
        assert_eq!(palette_add, [0.5, 0.0, 0.0, 0.5], "border 通道按预乘色加色");
        assert_eq!(
            palette_channel(&app, deadline, slot, ColorChannel::Fill).0,
            [1.0; 4],
            "border 动画不得染色 fill 通道"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "border 动画必须收口"
        );
        assert_eq!(
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            &[AnimationEndKind::Finished]
        );
        assert_eq!(animated_border(&app, node), Some(RED));
        assert_eq!(
            animated_fill(&app, node),
            None,
            "border 动画不得写 fill 覆盖"
        );
        let tree = app.app().window(window).expect("窗口").tree();
        assert!(tree.color_patch(node).is_none(), "完成后必须释放颜色槽位");
    }

    #[test]
    fn a_foreground_animation_on_a_text_node_patches_the_glyph_channel() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let node = mount_text(&mut app, "Kytrix");
        app.app_mut()
            .animate(window, node, AnimationTarget::Foreground(RED), spec(200))
            .expect("foreground 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "文本前景色必须交棒");
        assert_eq!(
            animated_foreground(&app, node),
            Some(Color::BLACK),
            "交棒帧必须冻结文本默认墨色"
        );
        let kinds = primitive_kinds_of(&app, node);
        let roles = roles_of(&app, node);
        let glyph_roles: Vec<u8> = kinds
            .iter()
            .zip(&roles)
            .filter(|(kind, _)| **kind == "glyph_run")
            .map(|(_, role)| *role)
            .collect();
        assert!(!glyph_roles.is_empty(), "文本节点必须产出 glyph run");
        assert!(
            glyph_roles
                .iter()
                .all(|role| role & crate::paint::instance::COLOR_ROLE_FOREGROUND != 0),
            "glyph run 必须标记 foreground 角色"
        );
        let slot = slot_of(&app, node);
        let (start, duration) = handoff_timing(&app);
        let deadline = start + duration / 2;
        let (palette_mul, palette_add) =
            palette_channel(&app, deadline, slot, ColorChannel::Foreground);
        assert!((palette_mul[0] - 0.5).abs() < 1e-6);
        assert_eq!(palette_add, [0.5, 0.0, 0.0, 0.5]);
        assert_eq!(
            palette_channel(&app, deadline, slot, ColorChannel::Fill).0,
            [1.0; 4],
            "foreground 动画不得染色背景 fill"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "foreground 动画必须收口"
        );
        assert_eq!(animated_foreground(&app, node), Some(RED));
    }

    #[test]
    fn independent_color_channels_share_one_slot_and_patch_independently() {
        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            border: Some(Border {
                width: px(4.0),
                color: WHITE,
            }),
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(400))
            .expect("fill");
        app.app_mut()
            .animate(window, node, AnimationTarget::Border(GREEN), spec(200))
            .expect("border");
        tick(&mut app, 16);
        let slot = slot_of(&app, node);
        assert!(color_handoff_active(&app), "两个通道都必须交棒");
        let handoff_count = app
            .app()
            .animation_state
            .animations
            .iter()
            .filter(|slot| slot.handoff.is_some())
            .count();
        assert_eq!(handoff_count, 2, "两条独立动画必须各自交棒");
        use crate::render::motion::MotionBinding;
        let bindings: Vec<(u32, u32, ColorChannel)> = app
            .app()
            .animation_state
            .animations
            .iter()
            .filter_map(|slot| match slot.handoff.as_ref() {
                Some(MotionBinding::Color {
                    slot: bound,
                    generation,
                    channel,
                }) => Some((*bound, *generation, *channel)),
                _ => None,
            })
            .collect();
        assert_eq!(bindings.len(), 2);
        let tree = app.app().window(window).expect("窗口").tree();
        for (bound, generation, _) in &bindings {
            assert_eq!(
                tree.color_patch(node),
                crate::node::tree::ColorPatchSlot {
                    palette_slot: *bound,
                    generation: *generation,
                },
                "同一节点上的多个颜色通道必须共享同一个颜色槽位"
            );
            assert_eq!(*bound, slot);
        }
        let table = motion_table(&app);
        let start = app
            .app()
            .animation_state
            .animations
            .iter()
            .map(|slot| slot.start)
            .min()
            .expect("动画槽");
        let deadline = start + Duration::from_millis(50);
        let evaluation = table.evaluate(deadline);
        let (fill_mul, _) = evaluation
            .color_for(slot, ColorChannel::Fill)
            .expect("fill 通道");
        let (border_mul, _) = evaluation
            .color_for(slot, ColorChannel::Border)
            .expect("border 通道");
        assert!((fill_mul - 0.875).abs() < 1e-6, "fill t=0.125：{fill_mul}");
        assert!(
            (border_mul - 0.75).abs() < 1e-6,
            "border t=0.25：{border_mul}"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "两个颜色动画都必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
        assert_eq!(animated_border(&app, node), Some(GREEN));
    }

    #[test]
    fn a_clipped_multi_primitive_chunk_animates_colors_on_the_render_thread() {
        use crate::paint::style_builder::StyleBuilder;

        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink.clone());
        let container = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let root = tree.root();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(40.0))
                        .top(px(40.0))
                        .size(px(200.0), px(200.0))
                        .overflow_hidden()
                        .build(),
                )
                .build(tree, root)
                .expect("裁剪容器")
        };
        let node = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .size(px(120.0), px(60.0))
                        .build(),
                )
                .paint(PaintSpec {
                    background: BLUE,
                    border: Some(Border {
                        width: px(4.0),
                        color: WHITE,
                    }),
                    ..PaintSpec::default()
                })
                .build(tree, container)
                .expect("交互块")
        };
        let _ = app.drain().expect("暖帧");
        {
            let tree = app.app().window(window).expect("窗口").tree();
            assert!(
                tree.chunk_origin(node).is_none(),
                "前置：裁剪祖先下的交互块必须走烘焙路径"
            );
        }
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(400))
            .expect("fill");
        app.app_mut()
            .animate(window, node, AnimationTarget::Border(GREEN), spec(400))
            .expect("border");
        tick(&mut app, 16);
        assert!(
            color_handoff_active(&app),
            "裁剪/多图元交互块的颜色过渡必须交渲染线程，不得回退 UI 重绘"
        );
        let slot = slot_of(&app, node);
        let (mul, _) = motion_table(&app)
            .evaluate(app.app().frame_time())
            .color_for(slot, ColorChannel::Fill)
            .expect("裁剪块必须有 fill 补丁");
        assert!(mul < 1.0);
        {
            let scene = Arc::clone(app.pending_scene().expect("场景"));
            let expanded =
                crate::render::compose::expand_at(&scene, app.app().frame_time()).expect("expand");
            let crate::render::compositor::Plan::Partial(rects) = expanded.plan else {
                panic!("裁剪颜色补丁帧必须是 Partial plan");
            };
            let expected = DeviceRect::new(dp(60), dp(60), dp(180), dp(120));
            let rects = rects.as_slice();
            assert!(
                rects.iter().any(|rect| rect.x0 <= expected.x0
                    && rect.y0 <= expected.y0
                    && rect.x1 >= expected.x1
                    && rect.y1 >= expected.y1),
                "裁剪颜色补丁的 damage 必须覆盖交互块屏幕矩形 {expected:?}，实际 {rects:?}"
            );
        }
        let mut fills = Vec::new();
        let mut borders = Vec::new();
        for _ in 0..3 {
            app.advance(Duration::from_millis(16));
            let rendered = app.drain().expect("空闲帧").rendered;
            assert!(!rendered, "交棒后的 UI 帧必须空转（不得逐帧重建场景）");
            let palette = sink.last_palette().expect("pump 帧必须发布 palette");
            fills.push(palette.slot_color(slot, ColorChannel::Fill).0[0]);
            borders.push(palette.slot_color(slot, ColorChannel::Border).0[0]);
        }
        assert!(
            fills.windows(2).all(|pair| pair[1] < pair[0]),
            "裁剪块的 fill 补丁必须在渲染线程推进：{fills:?}"
        );
        assert!(
            borders.windows(2).all(|pair| pair[1] < pair[0]),
            "裁剪块的 border 补丁必须在渲染线程推进：{borders:?}"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "裁剪块的颜色动画必须收口"
        );
        assert_eq!(animated_fill(&app, node), Some(RED));
        assert_eq!(animated_border(&app, node), Some(GREEN));
    }

    #[test]
    fn idle_pump_frames_advance_fill_border_and_foreground_channels() {
        let (mut app, boxed_node, sink) = setup(PaintSpec {
            background: BLUE,
            border: Some(Border {
                width: px(4.0),
                color: WHITE,
            }),
            ..PaintSpec::default()
        });
        let window = app.window_id();
        let text_node = mount_text(&mut app, "Kytrix");
        app.app_mut()
            .animate(window, boxed_node, AnimationTarget::Fill(RED), spec(4000))
            .expect("fill");
        app.app_mut()
            .animate(
                window,
                boxed_node,
                AnimationTarget::Border(GREEN),
                spec(4000),
            )
            .expect("border");
        app.app_mut()
            .animate(
                window,
                text_node,
                AnimationTarget::Foreground(RED),
                spec(4000),
            )
            .expect("foreground");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "三通道都必须交棒");
        let box_slot = slot_of(&app, boxed_node);
        let text_slot = slot_of(&app, text_node);
        let mut fills = Vec::new();
        let mut borders = Vec::new();
        let mut foregrounds = Vec::new();
        for _ in 0..4 {
            app.advance(Duration::from_millis(16));
            let rendered = app.drain().expect("空闲帧").rendered;
            assert!(!rendered, "交棒后的 UI 帧必须空转（不得逐帧重建场景）");
            let palette = sink.last_palette().expect("pump 帧必须发布 palette");
            fills.push(palette.slot_color(box_slot, ColorChannel::Fill).0[0]);
            borders.push(palette.slot_color(box_slot, ColorChannel::Border).0[0]);
            foregrounds.push(palette.slot_color(text_slot, ColorChannel::Foreground).0[0]);
        }
        for (label, values) in [
            ("fill", fills.as_slice()),
            ("border", borders.as_slice()),
            ("foreground", foregrounds.as_slice()),
        ] {
            assert!(
                values.windows(2).all(|pair| pair[1] < pair[0]),
                "{label} 通道必须在 successive pump deadline 上单调推进：{values:?}"
            );
            assert!(values[0] < 1.0, "{label} 通道必须采样到动画中段");
        }
    }

    #[test]
    fn a_foreground_animation_on_a_geometry_node_reports_the_typed_ui_boundary() {
        use crate::paint::{
            geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
            style_builder::StyleBuilder,
        };

        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(10.0));
        let points = [[0.0f32, 0.0, -1.0], [20.0, 0.0, -1.0], [0.0, 10.0, -1.0]];
        let vertex_bytes: Vec<u8> = points
            .iter()
            .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
            .collect();
        let geometry = app
            .app_mut()
            .geometry_mut()
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from(vertex_bytes),
                index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds,
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册三角形几何");
        let node = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let root = tree.root();
            NodeBuilder::geometry(geometry)
                .style(
                    StyleBuilder::new()
                        .absolute()
                        .left(px(20.0))
                        .top(px(30.0))
                        .size(px(20.0), px(10.0))
                        .build(),
                )
                .build(tree, root)
                .expect("几何节点")
        };
        let _ = app.drain().expect("暖帧");
        app.app_mut()
            .animate(window, node, AnimationTarget::Foreground(RED), spec(200))
            .expect("前景动画");
        tick(&mut app, 16);
        assert!(
            !color_handoff_active(&app),
            "几何节点只有独立 geometry draw 颜色，没有调色板补丁通道：必须回退 UI"
        );
        let counts = app.app().color_handoff_boundary_counts();
        assert!(
            counts.geometry_node > 0,
            "几何节点的结构性回退必须计入 typed 边界计数"
        );
        assert_eq!(counts.missing_chunk, 0, "chunk 已存在，不得计缺失边界");
        assert!(app.app().animations_running(window));
        let before = animated_foreground(&app, node);
        tick(&mut app, 32);
        tick(&mut app, 32);
        let after = animated_foreground(&app, node);
        assert_ne!(before, after, "UI 回退路径必须继续推进几何墨色");
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "几何节点的前景动画必须收口"
        );
        assert_eq!(animated_foreground(&app, node), Some(RED));
    }

    #[test]
    fn a_color_animation_before_the_first_chunk_reports_the_missing_chunk_boundary() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(20.0), px(30.0), px(80.0), px(40.0)))
            .paint(PaintSpec {
                background: BLUE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("窗口").tree_mut(),
                root,
            )
            .expect("节点");
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(200))
            .expect("fill 动画");
        let _ = app.drain().expect("首帧");
        let counts = app.app().color_handoff_boundary_counts();
        assert!(
            counts.missing_chunk >= 1,
            "首帧 chunk 尚未建立时必须计入 typed 边界"
        );
        let counted = counts.missing_chunk;
        tick(&mut app, 16);
        assert!(
            color_handoff_active(&app),
            "chunk 建立后颜色动画必须在下一帧交渲染线程"
        );
        assert_eq!(
            app.app().color_handoff_boundary_counts().missing_chunk,
            counted,
            "交棒建立后不得继续累计缺失边界"
        );
    }

    #[test]
    fn a_zero_duration_color_animation_releases_the_patch_slot() {
        use crate::interaction::AnimationSpec;

        let (mut app, node, _sink) = setup(PaintSpec {
            background: BLUE,
            ..PaintSpec::default()
        });
        let window = app.window_id();
        app.app_mut()
            .animate(window, node, AnimationTarget::Fill(RED), spec(1000))
            .expect("fill 动画");
        tick(&mut app, 16);
        assert!(color_handoff_active(&app), "前置：长动画必须交棒");
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Fill(GREEN),
                AnimationSpec::Tween {
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
            )
            .expect("零时长 fill");
        let _ = app.drain().expect("落位帧");
        assert!(
            !color_handoff_active(&app),
            "零时长动画必须立即落位并撤销交棒"
        );
        let tree = app.app().window(window).expect("窗口").tree();
        assert!(
            tree.color_patch(node).is_none(),
            "零时长动画完成后必须释放颜色槽位"
        );
        let chunk = tree.chunk_of(node).expect("chunk");
        assert_eq!(
            tree.chunks.chunk_color_slot(chunk),
            crate::paint::scene::CHUNK_COLOR_SLOT_NONE,
            "撤销交棒后 chunk 不得再 stamp 颜色槽位"
        );
        assert_eq!(animated_fill(&app, node), Some(GREEN));
        let scene = app.pending_scene().expect("场景");
        assert!(
            scene.motion().is_none_or(|motion| motion.is_empty()),
            "零时长动画不得留下颜色 motion 表"
        );
    }

    #[test]
    fn a_foreground_animation_on_explicitly_colored_text_is_a_no_op_on_both_paths() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = NodeBuilder::text(
            smol_str::SmolStr::new_static("Kytrix"),
            crate::text::TextStylePatch {
                size: Some(px(14.0)),
                color: Some(BLUE),
                ..crate::text::TextStylePatch::default()
            },
        )
        .layout_override(LogicalRect::new(px(20.0), px(30.0), px(120.0), px(24.0)))
        .build(
            app.app_mut().window_mut(window).expect("窗口").tree_mut(),
            root,
        )
        .expect("文本节点");
        let _ = app.drain().expect("暖帧");
        let before = first_glyph_run_color(&app, node);
        app.app_mut()
            .animate(window, node, AnimationTarget::Foreground(RED), spec(200))
            .expect("foreground 动画");
        tick(&mut app, 16);
        let kinds = primitive_kinds_of(&app, node);
        let roles = roles_of(&app, node);
        let explicit_roles: Vec<u8> = kinds
            .iter()
            .zip(&roles)
            .filter(|(kind, _)| **kind == "glyph_run")
            .map(|(_, role)| *role)
            .collect();
        assert!(
            explicit_roles
                .iter()
                .all(|role| role & crate::paint::instance::COLOR_ROLE_FOREGROUND == 0),
            "显式 run 颜色会压过前景覆盖：glyph run 不得获得 foreground 角色"
        );
        let slot = slot_of(&app, node);
        let (start, duration) = handoff_timing(&app);
        let (palette_mul, _) =
            palette_channel(&app, start + duration / 2, slot, ColorChannel::Foreground);
        assert!(
            palette_mul[0] < 1.0,
            "前景通道补丁仍然存在（但没有图元带 foreground 角色消费它）"
        );
        assert_eq!(
            first_glyph_run_color(&app, node),
            before,
            "补丁路径不得改写显式文本颜色"
        );
        assert!(
            drive_until(&mut app, |app| !app
                .app()
                .animations_running(app.window_id())),
            "前景动画必须收口"
        );
        assert_eq!(
            first_glyph_run_color(&app, node),
            before,
            "完成后显式文本颜色仍然胜出"
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod handle_tests {
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use crate::{
        app::{AnimationCompletion, AnimationEndKind},
        error::EngineError,
        interaction::{AnimationHandle, AnimationId, AnimationSpec, AnimationTarget, Easing},
        math::{LogicalPoint, LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            canvas::Canvas,
            color::Color,
            primitive::{Quad, QuadPaint},
            style::PaintSpec,
            style_builder::StyleBuilder,
        },
        test_support::{app::TestApp, recording_sink::recording_sink},
        window::{WindowId, WindowOptions},
    };

    type CompletionLog = Rc<RefCell<Vec<AnimationCompletion>>>;

    fn completion_log(app: &mut TestApp) -> CompletionLog {
        let log: CompletionLog = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&log);
        app.app_mut().on_animation_complete(move |_, event| {
            observed.borrow_mut().push(event);
        });
        log
    }

    fn kinds(log: &CompletionLog) -> Vec<AnimationEndKind> {
        log.borrow().iter().map(|event| event.kind).collect()
    }

    fn tween(millis: u64) -> AnimationSpec {
        AnimationSpec::Tween {
            duration: Duration::from_millis(millis),
            easing: Easing::Linear,
        }
    }

    fn attach_sink(app: &mut TestApp, window: WindowId) {
        app.app_mut()
            .window_mut(window)
            .expect("window")
            .attach_frame_sink(recording_sink());
    }

    fn mount_box(app: &mut TestApp, window: WindowId) -> NodeId {
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("boxed node")
    }

    fn mount_styled_box(app: &mut TestApp, window: WindowId) -> NodeId {
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::boxed()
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
            .expect("styled node")
    }

    fn canvas_of_width(width: f32) -> Canvas {
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(width), px(40.0));
        let mut canvas = Canvas::new(bounds);
        canvas.push_quad(Quad {
            bounds,
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        });
        canvas
    }

    fn mount_canvas(
        app: &mut TestApp,
        window: WindowId,
        bind: impl Fn(&mut crate::node::dependency::ReadCtx<'_>) -> Canvas + 'static,
    ) -> NodeId {
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::canvas(Canvas::default())
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .bind_canvas(bind)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("canvas node")
    }

    fn canvas_width(app: &TestApp, window: WindowId, node: NodeId) -> f32 {
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .canvas(node)
            .expect("canvas")
            .bounds()
            .size
            .width
            .value()
    }

    fn animated_opacity(app: &TestApp, window: WindowId, node: NodeId) -> f32 {
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .animated_opacity_at(node.index() as usize)
    }

    fn animated_rotation(app: &TestApp, window: WindowId, node: NodeId) -> f32 {
        app.app()
            .window(window)
            .expect("window")
            .tree()
            .animated_rotation_at(node.index() as usize)
    }

    fn slot_start(app: &TestApp, window: WindowId, id: AnimationId) -> Instant {
        app.app()
            .animation_state
            .animations
            .iter()
            .find(|slot| slot.window == window && slot.id == id.generation())
            .expect("animation slot")
            .start
    }

    fn slot_handoff(app: &TestApp, window: WindowId, node: NodeId) -> Option<bool> {
        app.app()
            .animation_state
            .animations
            .iter()
            .filter(|slot| slot.window == window)
            .find_map(|slot| {
                matches!(
                    &slot.track,
                    crate::app::AnimationTrack::Node { node: tracked, .. } if *tracked == node
                )
                .then_some(slot.handoff.is_some())
            })
    }

    fn palette_slot_of(app: &TestApp, window: WindowId, node: NodeId) -> u32 {
        let tree = app.app().window(window).expect("window").tree();
        let chunk = tree.chunk_of(node).expect("chunk");
        crate::render::chain::translate_slot(tree.chunks.chunk_translate(chunk))
            .expect("palette transform slot")
    }

    fn begin_frame_at(app: &mut TestApp, window: WindowId, present_deadline: Instant) -> bool {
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
    fn a_tracked_animation_samples_exactly_at_the_present_deadline() {
        let mut app = TestApp::new();
        let window = app.window_id();
        attach_sink(&mut app, window);
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let (id, handle) = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Opacity(0.0), tween(40_000))
            .expect("tracked animation");
        let start = slot_start(&app, window, id);
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_secs(10)
        ));
        assert!(
            (handle.value() - 0.75).abs() < 1e-4,
            "40s 线性动画在 deadline=start+10s 时必须采样 0.75，实际 {}",
            handle.value()
        );
        assert!(
            (animated_opacity(&app, window, node) - 0.75).abs() < 1e-4,
            "UI 应用值必须与 handle 采样同源"
        );
        assert_eq!(
            slot_handoff(&app, window, node),
            Some(false),
            "被 handle 观察的槽不得交棒 palette"
        );
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_secs(20)
        ));
        assert!(
            (handle.value() - 0.5).abs() < 1e-4,
            "第二帧必须在它自己的 deadline 采样，实际 {}",
            handle.value()
        );
    }

    #[test]
    fn a_tracked_animation_completes_at_the_deadline_with_the_target_value() {
        let mut app = TestApp::new();
        let window = app.window_id();
        attach_sink(&mut app, window);
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let log = completion_log(&mut app);
        let (id, handle) = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Opacity(0.25), tween(100))
            .expect("tracked animation");
        let start = slot_start(&app, window, id);
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_millis(99)
        ));
        assert!(kinds(&log).is_empty(), "未到 deadline 不得判定完成");
        assert!(
            handle.value() > 0.25,
            "完成前一帧必须仍在插值区间内，实际 {}",
            handle.value()
        );
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_millis(100)
        ));
        assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
        assert!(
            (handle.value() - 0.25).abs() < 1e-4,
            "完成帧的 handle 必须读到终值，实际 {}",
            handle.value()
        );
        assert!(!app.app().animations_running(window));
        app.advance(Duration::from_millis(500));
        let _ = app.drain().expect("steady frame");
        assert!(
            (handle.value() - 0.25).abs() < 1e-4,
            "完成后 handle 必须持续返回终值"
        );
    }

    #[test]
    fn cancelling_a_tracked_animation_keeps_the_last_sampled_value() {
        let mut app = TestApp::new();
        let window = app.window_id();
        attach_sink(&mut app, window);
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let log = completion_log(&mut app);
        let (id, handle) = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Opacity(0.0), tween(40_000))
            .expect("tracked animation");
        let start = slot_start(&app, window, id);
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_secs(10)
        ));
        let sampled = handle.value();
        assert!((sampled - 0.75).abs() < 1e-4);
        assert!(app.app_mut().cancel_animation(&id));
        let _ = app.drain().expect("cancel frame");
        assert_eq!(kinds(&log), vec![AnimationEndKind::Cancelled]);
        assert_eq!(
            handle.value(),
            sampled,
            "取消后 handle 必须保留最后一次采样值"
        );
        app.advance(Duration::from_millis(500));
        let _ = app.drain().expect("steady frame");
        assert_eq!(handle.value(), sampled, "取消后的 handle 不得再变化");
    }

    #[test]
    fn removing_the_node_keeps_the_last_sampled_value() {
        let mut app = TestApp::new();
        let window = app.window_id();
        attach_sink(&mut app, window);
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let log = completion_log(&mut app);
        let (id, handle) = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Opacity(0.0), tween(40_000))
            .expect("tracked animation");
        let start = slot_start(&app, window, id);
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_secs(10)
        ));
        let sampled = handle.value();
        let outcome = app
            .app_mut()
            .remove_node(window, node)
            .expect("remove node");
        assert_eq!(outcome.animations, 1);
        let _ = app.drain().expect("removal frame");
        assert!(kinds(&log).contains(&AnimationEndKind::Removed));
        assert_eq!(handle.value(), sampled, "移除节点后 handle 保留最后采样值");
    }

    #[test]
    fn tracked_layout_targets_sample_their_interpolated_lengths() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount_styled_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let cases = [
            (AnimationTarget::Width(px(120.0)), 80.0f32),
            (AnimationTarget::Height(px(120.0)), 80.0),
            (AnimationTarget::Padding(px(20.0)), 10.0),
            (AnimationTarget::Gap(px(20.0)), 10.0),
        ];
        let mut handles = Vec::new();
        let mut last = None;
        for (target, _) in cases {
            let (id, handle) = app
                .app_mut()
                .animate_layout_with_handle(window, node, target, tween(100))
                .expect("layout animation");
            last = Some(id);
            handles.push(handle);
        }
        let start = slot_start(&app, window, last.expect("slot"));
        assert!(begin_frame_at(
            &mut app,
            window,
            start + Duration::from_millis(50)
        ));
        for (handle, (target, expected)) in handles.iter().zip(cases) {
            assert!(
                (handle.value() - expected).abs() < 1e-4,
                "{target:?} 在 50% 必须采样 {expected}，实际 {}",
                handle.value()
            );
        }
    }

    #[test]
    fn a_handle_only_accepts_numeric_targets() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        for target in [
            AnimationTarget::Translate(LogicalPoint::new(px(10.0), px(0.0))),
            AnimationTarget::scale(1.5),
            AnimationTarget::Fill(Color::WHITE),
            AnimationTarget::Border(Color::WHITE),
            AnimationTarget::Foreground(Color::WHITE),
        ] {
            let error = app
                .app_mut()
                .animate_with_handle(window, node, target, tween(100))
                .expect_err("非数值属性必须拒绝 handle");
            assert!(
                matches!(error, EngineError::AnimationTargetInvalid { .. }),
                "{target:?} -> {error}"
            );
        }
        let error = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Width(px(80.0)), tween(100))
            .expect_err("布局属性必须走 animate_layout");
        assert!(matches!(
            error,
            EngineError::AnimationLayoutRequiresOptIn { .. }
        ));
        let unknown = WindowId::for_test(9999);
        let error = app
            .app_mut()
            .animate_progress(unknown, &[node], tween(100))
            .expect_err("未知窗口必须拒绝");
        assert!(
            matches!(error, EngineError::UnknownWindow { window: reported } if reported == unknown)
        );
        let stale = NodeId::for_test(9999, 1);
        let error = app
            .app_mut()
            .animate_progress(window, &[stale], tween(100))
            .expect_err("过期节点必须拒绝");
        assert!(matches!(error, EngineError::StaleNode { node: reported } if reported == stale));
    }

    #[test]
    fn a_progress_handle_drives_bind_canvas_at_frame_time() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let slot: Rc<RefCell<Option<AnimationHandle>>> = Rc::new(RefCell::new(None));
        let capture = Rc::clone(&slot);
        let node = mount_canvas(&mut app, window, move |cx| {
            let progress = capture
                .borrow()
                .as_ref()
                .map_or(0.0, |handle| cx.read_animation(handle.clone()));
            canvas_of_width(progress * 40.0)
        });
        let _ = app.drain().expect("warm frame");
        let log = completion_log(&mut app);
        let (_, handle) = app
            .app_mut()
            .animate_progress(window, &[node], tween(100))
            .expect("progress animation");
        slot.borrow_mut().replace(handle.clone());
        let first = app.drain().expect("progress frame");
        assert!(
            first.stats.styles.canvas_evaluated >= 1,
            "progress 必须每帧重算 bind_canvas"
        );
        assert_eq!(canvas_width(&app, window, node), 0.0);
        app.advance(Duration::from_millis(50));
        let middle = app.drain().expect("progress frame");
        assert!(middle.stats.styles.canvas_evaluated >= 1);
        assert!((handle.value() - 0.5).abs() < 1e-6);
        assert!(
            (canvas_width(&app, window, node) - 20.0).abs() < 1e-4,
            "bind_canvas 必须读到该帧时间的进度值"
        );
        app.advance(Duration::from_millis(50));
        let completion = app.drain().expect("completion frame");
        assert!(completion.stats.styles.canvas_evaluated >= 1);
        assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
        assert!((handle.value() - 1.0).abs() < 1e-6);
        assert!(
            (canvas_width(&app, window, node) - 40.0).abs() < 1e-4,
            "完成帧的 bind_canvas 必须读到 1.0"
        );
        assert!(!app.app().animations_running(window));
        app.advance(Duration::from_millis(100));
        let steady = app.drain().expect("steady frame");
        assert!(!steady.rendered, "progress 完成后必须回到零帧稳态");
    }

    #[test]
    fn a_tracked_node_handle_drives_bind_canvas_at_frame_time() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let slot: Rc<RefCell<Option<AnimationHandle>>> = Rc::new(RefCell::new(None));
        let capture = Rc::clone(&slot);
        let node = mount_canvas(&mut app, window, move |cx| {
            let opacity = capture
                .borrow()
                .as_ref()
                .map_or(1.0, |handle| cx.read_animation(handle.clone()));
            canvas_of_width(opacity * 40.0)
        });
        let _ = app.drain().expect("warm frame");
        let (_, handle) = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Opacity(0.0), tween(100))
            .expect("tracked animation");
        slot.borrow_mut().replace(handle.clone());
        app.advance(Duration::from_millis(50));
        let _ = app.drain().expect("frame");
        assert!((handle.value() - 0.5).abs() < 1e-6);
        assert!(
            (canvas_width(&app, window, node) - 20.0).abs() < 1e-4,
            "bind_canvas 必须读到该帧的 handle 值，实际 {}",
            canvas_width(&app, window, node)
        );
    }

    #[test]
    fn a_progress_handle_drives_bind_style_at_frame_time() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let slot: Rc<RefCell<Option<AnimationHandle>>> = Rc::new(RefCell::new(None));
        let capture = Rc::clone(&slot);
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
            .bind_style(move |cx| crate::paint::style::StylePatch {
                opacity: Some(
                    1.0 - capture
                        .borrow()
                        .as_ref()
                        .map_or(0.0, |handle| cx.read_animation(handle.clone())),
                ),
                ..crate::paint::style::StylePatch::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("styled node");
        let _ = app.drain().expect("warm frame");
        let (_, handle) = app
            .app_mut()
            .animate_progress(window, &[node], tween(100))
            .expect("progress animation");
        slot.borrow_mut().replace(handle);
        app.advance(Duration::from_millis(50));
        let _ = app.drain().expect("progress frame");
        let opacity = app
            .app()
            .window(window)
            .expect("window")
            .tree()
            .get(node)
            .expect("node")
            .style_patch()
            .opacity
            .expect("opacity patch");
        assert!(
            (opacity - 0.5).abs() < 1e-4,
            "bind_style 必须读到该帧时间的进度值，实际 {opacity}"
        );
    }

    #[test]
    fn a_progress_animation_replaces_retries_and_cancels_with_its_last_value() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let log = completion_log(&mut app);
        let (first_id, first_handle) = app
            .app_mut()
            .animate_progress(window, &[node], tween(100))
            .expect("first progress");
        app.advance(Duration::from_millis(30));
        let _ = app.drain().expect("frame");
        let sampled = first_handle.value();
        assert!((sampled - 0.3).abs() < 1e-4);
        let (second_id, second_handle) = app
            .app_mut()
            .animate_progress(window, &[node], tween(100))
            .expect("retry progress");
        let _ = app.drain().expect("replace frame");
        let replaced: Vec<AnimationId> = log
            .borrow()
            .iter()
            .filter(|event| event.kind == AnimationEndKind::Replaced)
            .map(|event| event.id)
            .collect();
        assert_eq!(replaced, vec![first_id], "重试必须替换旧 progress 槽");
        assert_eq!(
            first_handle.value(),
            sampled,
            "被替换的 handle 保留最后采样值"
        );
        assert_eq!(second_handle.value(), 0.0);
        app.advance(Duration::from_millis(50));
        let _ = app.drain().expect("frame");
        assert!((second_handle.value() - 0.5).abs() < 1e-4);
        assert!(app.app_mut().cancel_animation(&second_id));
        let _ = app.drain().expect("cancel frame");
        assert!(kinds(&log).contains(&AnimationEndKind::Cancelled));
        let cancelled_at = second_handle.value();
        app.advance(Duration::from_millis(100));
        let _ = app.drain().expect("steady frame");
        assert_eq!(second_handle.value(), cancelled_at);
        assert!(!app.app().animations_running(window));
    }

    #[test]
    fn a_scoped_progress_animation_reports_only_to_its_owner_scope() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let global = completion_log(&mut app);
        let scope = app.app_mut().signal_scope();
        let scoped: CompletionLog = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&scoped);
        app.app_mut()
            .on_animation_complete_scoped(scope, move |_, event| observed.borrow_mut().push(event));
        let (id, _handle) = app
            .app_mut()
            .animate_progress_scoped(scope, window, &[node], tween(50))
            .expect("scoped progress");
        app.advance(Duration::from_millis(60));
        let _ = app.drain().expect("completion frame");
        assert_eq!(
            scoped
                .borrow()
                .iter()
                .filter(|event| event.id == id && event.kind == AnimationEndKind::Finished)
                .count(),
            1,
            "owner scope 必须收到一次 Finished"
        );
        assert!(
            global.borrow().is_empty(),
            "scoped progress 的完成不得泄漏到全局 handler"
        );
    }

    #[test]
    fn handles_sample_each_windows_own_present_deadline() {
        let mut app = TestApp::new();
        let first = app.window_id();
        let second = app
            .app_mut()
            .try_create_window(WindowOptions::default())
            .expect("second window");
        let first_node = mount_box(&mut app, first);
        let second_node = mount_box(&mut app, second);
        let _ = app.app_mut().frame(first).expect("first window");
        let _ = app.app_mut().frame(second).expect("second window");
        let (_, first_handle) = app
            .app_mut()
            .animate_with_handle(first, first_node, AnimationTarget::Opacity(0.0), tween(400))
            .expect("first animation");
        let (_, second_handle) = app
            .app_mut()
            .animate_with_handle(
                second,
                second_node,
                AnimationTarget::Opacity(0.0),
                tween(400),
            )
            .expect("second animation");
        let start = app.app().frame_time();
        for (window, deadline) in [
            (first, start + Duration::from_millis(100)),
            (second, start + Duration::from_millis(300)),
        ] {
            let period = Duration::from_millis(8);
            let clock = app
                .app()
                .window(window)
                .expect("window")
                .frame_clock()
                .clone();
            assert!(clock.request_frame());
            assert!(clock.note_vsync(deadline - period, period));
        }
        let report = app.app_mut().begin_frame_tick().expect("begin frame tick");
        assert_eq!(report.built, 2, "两个窗口都必须按各自 deadline 构建");
        assert!(
            (first_handle.value() - 0.75).abs() < 1e-4,
            "第一个窗口必须在其 deadline=+100ms 采样 0.75，实际 {}",
            first_handle.value()
        );
        assert!(
            (second_handle.value() - 0.25).abs() < 1e-4,
            "第二个窗口必须在其 deadline=+300ms 采样 0.25，实际 {}",
            second_handle.value()
        );
    }

    #[test]
    fn a_handle_observed_animation_skips_palette_handoff() {
        let mut app = TestApp::new();
        let window = app.window_id();
        attach_sink(&mut app, window);
        let observed = mount_box(&mut app, window);
        let plain = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let _ = app
            .app_mut()
            .animate_with_handle(
                window,
                observed,
                AnimationTarget::Opacity(0.25),
                tween(1000),
            )
            .expect("tracked animation");
        app.app_mut()
            .animate(window, plain, AnimationTarget::Opacity(0.25), tween(1000))
            .expect("plain animation");
        for _ in 0..4 {
            app.advance(Duration::from_millis(16));
            let _ = app.drain().expect("frame");
        }
        assert_eq!(
            slot_handoff(&app, window, observed),
            Some(false),
            "被观察的槽必须保持 UI tick"
        );
        assert_eq!(
            slot_handoff(&app, window, plain),
            Some(true),
            "未观察的同类动画仍然交棒 palette"
        );
    }

    #[test]
    fn a_tracked_rotation_matches_the_applied_rotation_on_baked_and_palette_tiers() {
        for composited in [false, true] {
            let mut app = TestApp::new();
            let window = app.window_id();
            if composited {
                app.app_mut()
                    .window_mut(window)
                    .expect("window")
                    .attach_frame_sink(recording_sink());
            }
            let node = mount_box(&mut app, window);
            let _ = app.drain().expect("warm frame");
            let log = completion_log(&mut app);
            let (id, handle) = app
                .app_mut()
                .animate_with_handle(
                    window,
                    node,
                    AnimationTarget::Rotate(std::f32::consts::TAU),
                    tween(900),
                )
                .expect("rotation animation");
            let start = slot_start(&app, window, id);
            assert!(
                begin_frame_at(&mut app, window, start + Duration::from_millis(450)),
                "composited={composited}"
            );
            let half = handle.value();
            assert!(
                (half - std::f32::consts::PI).abs() < 1e-3,
                "composited={composited}: 半圈必须采样 π，实际 {half}"
            );
            assert!(
                (animated_rotation(&app, window, node) - half).abs() < 1e-6,
                "composited={composited}: 应用旋转必须等于 handle 角度"
            );
            assert_eq!(
                slot_handoff(&app, window, node),
                Some(false),
                "composited={composited}: 被观察的旋转不得交棒 palette"
            );
            if composited {
                let scene = app.pending_scene().expect("pending scene");
                let rotation = scene
                    .palette()
                    .slot_rotation(palette_slot_of(&app, window, node));
                assert!(
                    (rotation[0] - half.cos()).abs() < 1e-3
                        && (rotation[1] - half.sin()).abs() < 1e-3,
                    "composited={composited}: 渲染线程调色板旋转必须等于 handle 角度，实际 {rotation:?}"
                );
            }
            assert!(begin_frame_at(
                &mut app,
                window,
                start + Duration::from_millis(900)
            ));
            assert_eq!(kinds(&log), vec![AnimationEndKind::Finished]);
            assert!(
                (handle.value() - std::f32::consts::TAU).abs() < 1e-4,
                "composited={composited}: 完成帧必须落在一整圈"
            );
            let (next_id, next) = app
                .app_mut()
                .animate_with_handle(
                    window,
                    node,
                    AnimationTarget::Rotate(2.0 * std::f32::consts::TAU),
                    tween(900),
                )
                .expect("second turn");
            let next_start = slot_start(&app, window, next_id);
            assert!(
                next.value() >= handle.value() - 1e-6,
                "composited={composited}: 下一圈必须从当前累计角继续"
            );
            assert!(begin_frame_at(
                &mut app,
                window,
                next_start + Duration::from_millis(450)
            ));
            assert!(
                (next.value() - 1.5 * std::f32::consts::TAU).abs() < 1e-3,
                "composited={composited}: 第二圈半程必须是 1.5 圈，实际 {}",
                next.value()
            );
            assert!(
                next.value() > handle.value(),
                "composited={composited}: raw 角度必须跨圈单调"
            );
        }
    }

    #[test]
    fn reduce_motion_settles_tracked_animations_without_a_slot() {
        let mut app = TestApp::new();
        let window = app.window_id();
        app.app_mut().set_reduce_motion(true);
        let node = mount_box(&mut app, window);
        let _ = app.drain().expect("warm frame");
        let log = completion_log(&mut app);
        let (_, handle) = app
            .app_mut()
            .animate_with_handle(window, node, AnimationTarget::Opacity(0.25), tween(100))
            .expect("instant animation");
        assert_eq!(handle.value(), 0.25, "reduce_motion 必须立即落终值");
        assert!(!app.app().animations_running(window));
        let (_, progress) = app
            .app_mut()
            .animate_progress(window, &[node], tween(100))
            .expect("instant progress");
        assert_eq!(progress.value(), 1.0, "reduce_motion 下进度立即到 1");
        assert!(!app.app().animations_running(window));
        let _ = app.drain().expect("completion frame");
        assert_eq!(
            kinds(&log),
            vec![AnimationEndKind::Finished, AnimationEndKind::Finished]
        );
    }
}
