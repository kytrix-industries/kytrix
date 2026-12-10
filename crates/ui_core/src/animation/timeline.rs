use ahash::AHashMap;

use crate::{
    animation::spring::{AnalyticSpring, SpringConfig},
    color::{Color, ColorSpace},
    math::Vec2,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationHandle {
    index: u32,
    generation: u32,
}

impl AnimationHandle {
    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
}

impl Easing {
    pub fn eval(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t * t,
            Self::EaseOut => {
                let inv = 1.0 - t;
                1.0 - inv * inv * inv
            }
            Self::EaseInOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
                }
            }
            Self::CubicBezier(x1, y1, x2, y2) => eval_cubic_bezier(x1, y1, x2, y2, t),
        }
    }
}

fn eval_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sample_x = |u: f32| ((ax * u + bx) * u + cx) * u;
    let sample_dx = |u: f32| (3.0 * ax * u + 2.0 * bx) * u + cx;
    let mut u = x;
    for _ in 0..8 {
        let err = sample_x(u) - x;
        if err.abs() < 1e-6 {
            break;
        }
        let d = sample_dx(u);
        if d.abs() < 1e-6 {
            break;
        }
        u = (u - err / d).clamp(0.0, 1.0);
    }
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    if (sample_x(u) - x).abs() > 1e-4 {
        u = x;
        for _ in 0..16 {
            let sx = sample_x(u);
            if sx < x {
                lo = u;
            } else {
                hi = u;
            }
            u = 0.5 * (lo + hi);
        }
    }
    ((ay * u + by) * u + cy) * u
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    Once,
    Count(u32),
    PingPong(u32),
    Infinite,
    InfinitePingPong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PropertyKind {
    Opacity,
    TranslateX,
    TranslateY,
    ScaleX,
    ScaleY,
    Rotate,
    Fill,
    BorderColor,
    Foreground,
    RimBoost,
    CustomScalar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationValue {
    Scalar(f32),
    Color(Color),
}

impl AnimationValue {
    pub fn as_scalar(self) -> f32 {
        match self {
            Self::Scalar(v) => v,
            Self::Color(c) => c.alpha(),
        }
    }

    pub fn as_color(self) -> Color {
        match self {
            Self::Color(c) => c,
            Self::Scalar(v) => Color::srgb(v, v, v, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransitionCurve {
    Timed {
        duration_s: f64,
        easing: Easing,
        repeat: RepeatMode,
    },
    Spring(SpringConfig),
}

#[derive(Clone, Copy, Debug)]
enum TrackState {
    TimedScalar {
        from: f32,
        to: f32,
        duration_s: f64,
        easing: Easing,
        repeat: RepeatMode,
    },
    TimedColor {
        from: Color,
        to: Color,
        space: ColorSpace,
        duration_s: f64,
        easing: Easing,
        repeat: RepeatMode,
    },
    SpringScalar {
        spring: AnalyticSpring,
    },
}

#[derive(Clone, Copy, Debug)]
struct TrackEntry {
    generation: u32,
    active: bool,
    node: Option<NodeId>,
    property: PropertyKind,
    start_s: f64,
    delay_s: f64,
    current: AnimationValue,
    velocity: f64,
    finished: bool,
    state: TrackState,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeMotionSnapshot {
    pub opacity: Option<f32>,
    pub translate: Vec2,
    pub scale: Vec2,
    pub rotate_rad: f32,
    pub fill: Option<Color>,
    pub border_color: Option<Color>,
    pub foreground: Option<Color>,
    pub rim_boost: Option<f32>,
}

impl Default for NodeMotionSnapshot {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl NodeMotionSnapshot {
    pub const IDENTITY: Self = Self {
        opacity: None,
        translate: Vec2::ZERO,
        scale: Vec2::ONE,
        rotate_rad: 0.0,
        fill: None,
        border_color: None,
        foreground: None,
        rim_boost: None,
    };

    pub fn is_identity(self) -> bool {
        self.opacity.is_none()
            && self.translate == Vec2::ZERO
            && self.scale == Vec2::ONE
            && self.rotate_rad == 0.0
            && self.fill.is_none()
            && self.border_color.is_none()
            && self.foreground.is_none()
            && self.rim_boost.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletedAnimation {
    pub handle: AnimationHandle,
    pub node: Option<NodeId>,
    pub property: PropertyKind,
}

pub struct AnimationTimeline {
    entries: Vec<TrackEntry>,
    free_list: Vec<u32>,
    node_bindings: AHashMap<(NodeId, PropertyKind), AnimationHandle>,
    now_s: f64,
    reduce_motion: bool,
    completed_queue: Vec<CompletedAnimation>,
    max_steps_per_tick: u32,
}

impl Default for AnimationTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimationTimeline {
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(64),
            free_list: Vec::new(),
            node_bindings: AHashMap::with_capacity(64),
            now_s: 0.0,
            reduce_motion: false,
            completed_queue: Vec::new(),
            max_steps_per_tick: 64,
        }
    }

    pub fn now_s(&self) -> f64 {
        self.now_s
    }

    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    pub fn set_reduce_motion(&mut self, enabled: bool) {
        if self.reduce_motion == enabled {
            return;
        }
        self.reduce_motion = enabled;
        if enabled {
            for (idx, entry) in self.entries.iter_mut().enumerate() {
                if !entry.active || entry.finished {
                    continue;
                }
                entry.current = target_value_of(entry.state);
                entry.velocity = 0.0;
                entry.finished = true;
                self.completed_queue.push(CompletedAnimation {
                    handle: AnimationHandle {
                        index: idx as u32,
                        generation: entry.generation,
                    },
                    node: entry.node,
                    property: entry.property,
                });
            }
        }
    }

    pub fn has_active(&self) -> bool {
        self.entries.iter().any(|e| e.active && !e.finished)
    }

    pub fn active_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.active && !e.finished)
            .count()
    }

    pub fn has_active_for(&self, node: NodeId) -> bool {
        self.node_bindings
            .iter()
            .any(|(&(n, _), &h)| n == node && self.entry_ref(h).is_some_and(|e| !e.finished))
    }

    pub fn has_any_for(&self, node: NodeId) -> bool {
        self.node_bindings.keys().any(|&(n, _)| n == node)
    }

    pub fn cancel_property(&mut self, node: NodeId, property: PropertyKind) {
        if let Some(handle) = self.node_bindings.get(&(node, property)).copied() {
            self.cancel(handle);
        }
    }

    pub fn start_scalar(
        &mut self,
        node: Option<NodeId>,
        property: PropertyKind,
        from: f32,
        to: f32,
        curve: TransitionCurve,
        delay_s: f64,
    ) -> AnimationHandle {
        let mut initial_from = from;
        let mut initial_vel = 0.0;
        if let Some(n) = node
            && let Some(prev) = self.node_bindings.get(&(n, property)).copied()
            && let Some(entry) = self.entry_ref(prev)
        {
            initial_from = entry.current.as_scalar();
            initial_vel = entry.velocity;
            self.cancel(prev);
        }

        let state = match curve {
            TransitionCurve::Timed {
                duration_s,
                easing,
                repeat,
            } => TrackState::TimedScalar {
                from: initial_from,
                to,
                duration_s: duration_s.max(0.0),
                easing,
                repeat,
            },
            TransitionCurve::Spring(config) => TrackState::SpringScalar {
                spring: AnalyticSpring::new(config, initial_from as f64, to as f64, initial_vel),
            },
        };

        let finished = self.reduce_motion
            || matches!(
                state,
                TrackState::TimedScalar { duration_s, .. } if duration_s <= 0.0
            )
            || matches!(
                state,
                TrackState::SpringScalar { spring } if spring.settle_duration() <= 0.0
            );
        let current = if finished {
            AnimationValue::Scalar(to)
        } else {
            AnimationValue::Scalar(initial_from)
        };
        let handle = self.insert_entry(TrackEntry {
            generation: 0,
            active: true,
            node,
            property,
            start_s: self.now_s,
            delay_s: delay_s.max(0.0),
            current,
            velocity: if finished { 0.0 } else { initial_vel },
            finished,
            state,
        });
        if let Some(n) = node {
            self.node_bindings.insert((n, property), handle);
        }
        if finished {
            self.completed_queue.push(CompletedAnimation {
                handle,
                node,
                property,
            });
        }
        handle
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_color(
        &mut self,
        node: Option<NodeId>,
        property: PropertyKind,
        from: Color,
        to: Color,
        space: ColorSpace,
        duration_s: f64,
        easing: Easing,
        repeat: RepeatMode,
        delay_s: f64,
    ) -> AnimationHandle {
        let mut initial_from = from;
        if let Some(n) = node
            && let Some(prev) = self.node_bindings.get(&(n, property)).copied()
            && let Some(entry) = self.entry_ref(prev)
        {
            initial_from = entry.current.as_color();
            self.cancel(prev);
        }
        let duration_s = duration_s.max(0.0);
        let finished = self.reduce_motion || duration_s <= 0.0;
        let current = if finished {
            AnimationValue::Color(to)
        } else {
            AnimationValue::Color(initial_from)
        };
        let handle = self.insert_entry(TrackEntry {
            generation: 0,
            active: true,
            node,
            property,
            start_s: self.now_s,
            delay_s: delay_s.max(0.0),
            current,
            velocity: 0.0,
            finished,
            state: TrackState::TimedColor {
                from: initial_from,
                to,
                space,
                duration_s,
                easing,
                repeat,
            },
        });
        if let Some(n) = node {
            self.node_bindings.insert((n, property), handle);
        }
        if finished {
            self.completed_queue.push(CompletedAnimation {
                handle,
                node,
                property,
            });
        }
        handle
    }

    pub fn cancel(&mut self, handle: AnimationHandle) {
        let Some(entry) = self.entries.get_mut(handle.index as usize) else {
            return;
        };
        if !entry.active || entry.generation != handle.generation {
            return;
        }
        if let Some(n) = entry.node
            && self.node_bindings.get(&(n, entry.property)) == Some(&handle)
        {
            self.node_bindings.remove(&(n, entry.property));
        }
        entry.active = false;
        entry.finished = true;
        entry.generation = entry.generation.wrapping_add(1);
        self.free_list.push(handle.index);
    }

    pub fn cancel_node(&mut self, node: NodeId) {
        let handles: Vec<AnimationHandle> = self
            .node_bindings
            .iter()
            .filter_map(|(&(n, _), &h)| (n == node).then_some(h))
            .collect();
        for handle in handles {
            self.cancel(handle);
        }
    }

    pub fn value(&self, handle: AnimationHandle) -> Option<AnimationValue> {
        self.entry_ref(handle).map(|e| e.current)
    }

    pub fn is_finished(&self, handle: AnimationHandle) -> bool {
        self.entry_ref(handle).is_none_or(|e| e.finished)
    }

    pub fn advance(&mut self, now_s: f64) -> usize {
        if !now_s.is_finite() {
            return 0;
        }
        let clamped_now = now_s.max(self.now_s);
        self.now_s = clamped_now;
        let mut updated = 0usize;
        let max_cycles = self.max_steps_per_tick;

        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if !entry.active || entry.finished {
                continue;
            }
            if self.reduce_motion {
                entry.current = target_value_of(entry.state);
                entry.velocity = 0.0;
                entry.finished = true;
                self.completed_queue.push(CompletedAnimation {
                    handle: AnimationHandle {
                        index: idx as u32,
                        generation: entry.generation,
                    },
                    node: entry.node,
                    property: entry.property,
                });
                updated += 1;
                continue;
            }
            let elapsed = clamped_now - entry.start_s - entry.delay_s;
            if elapsed < 0.0 {
                continue;
            }
            match entry.state {
                TrackState::TimedScalar {
                    from,
                    to,
                    duration_s,
                    easing,
                    repeat,
                } => {
                    let (t, done) = resolve_timed_progress(elapsed, duration_s, repeat, max_cycles);
                    let eased = easing.eval(t as f32);
                    let next_val = from + (to - from) * eased;
                    entry.velocity = if done || duration_s <= 1e-6 {
                        0.0
                    } else {
                        ((to - from) as f64) / duration_s
                    };
                    entry.current = AnimationValue::Scalar(next_val);
                    entry.finished = done;
                }
                TrackState::TimedColor {
                    from,
                    to,
                    space,
                    duration_s,
                    easing,
                    repeat,
                } => {
                    let (t, done) = resolve_timed_progress(elapsed, duration_s, repeat, max_cycles);
                    let eased = easing.eval(t as f32);
                    entry.current = AnimationValue::Color(from.lerp(to, eased, space));
                    entry.velocity = 0.0;
                    entry.finished = done;
                }
                TrackState::SpringScalar { spring } => {
                    let sample = spring.sample(elapsed);
                    entry.current = AnimationValue::Scalar(sample.value as f32);
                    entry.velocity = sample.velocity;
                    entry.finished = elapsed >= spring.settle_duration();
                }
            }
            if entry.finished {
                self.completed_queue.push(CompletedAnimation {
                    handle: AnimationHandle {
                        index: idx as u32,
                        generation: entry.generation,
                    },
                    node: entry.node,
                    property: entry.property,
                });
            }
            updated += 1;
        }
        updated
    }

    pub fn drain_completed(&mut self) -> Vec<CompletedAnimation> {
        std::mem::take(&mut self.completed_queue)
    }

    pub fn node_motion(&self, node: NodeId) -> NodeMotionSnapshot {
        let mut snap = NodeMotionSnapshot::IDENTITY;
        for (&(bound_node, prop), &handle) in &self.node_bindings {
            if bound_node != node {
                continue;
            }
            let Some(entry) = self.entry_ref(handle) else {
                continue;
            };
            match prop {
                PropertyKind::Opacity => {
                    snap.opacity = Some(entry.current.as_scalar().clamp(0.0, 1.0))
                }
                PropertyKind::TranslateX => snap.translate.x = entry.current.as_scalar(),
                PropertyKind::TranslateY => snap.translate.y = entry.current.as_scalar(),
                PropertyKind::ScaleX => snap.scale.x = entry.current.as_scalar(),
                PropertyKind::ScaleY => snap.scale.y = entry.current.as_scalar(),
                PropertyKind::Rotate => snap.rotate_rad = entry.current.as_scalar(),
                PropertyKind::Fill => snap.fill = Some(entry.current.as_color()),
                PropertyKind::BorderColor => snap.border_color = Some(entry.current.as_color()),
                PropertyKind::Foreground => snap.foreground = Some(entry.current.as_color()),
                PropertyKind::RimBoost => snap.rim_boost = Some(entry.current.as_scalar().max(0.0)),
                PropertyKind::CustomScalar => {}
            }
        }
        snap
    }

    pub fn animated_nodes(&self) -> Vec<NodeId> {
        let mut nodes = Vec::new();
        for &(node, _) in self.node_bindings.keys() {
            if !nodes.contains(&node) {
                nodes.push(node);
            }
        }
        nodes
    }

    fn insert_entry(&mut self, mut entry: TrackEntry) -> AnimationHandle {
        if let Some(index) = self.free_list.pop() {
            let slot = &mut self.entries[index as usize];
            entry.generation = slot.generation;
            *slot = entry;
            AnimationHandle {
                index,
                generation: slot.generation,
            }
        } else {
            let index = self.entries.len() as u32;
            entry.generation = 1;
            self.entries.push(entry);
            AnimationHandle {
                index,
                generation: 1,
            }
        }
    }

    fn entry_ref(&self, handle: AnimationHandle) -> Option<&TrackEntry> {
        let entry = self.entries.get(handle.index as usize)?;
        (entry.active && entry.generation == handle.generation).then_some(entry)
    }
}

fn target_value_of(state: TrackState) -> AnimationValue {
    match state {
        TrackState::TimedScalar { to, .. } => AnimationValue::Scalar(to),
        TrackState::TimedColor { to, .. } => AnimationValue::Color(to),
        TrackState::SpringScalar { spring } => AnimationValue::Scalar(spring.target() as f32),
    }
}

fn resolve_timed_progress(
    elapsed: f64,
    duration_s: f64,
    repeat: RepeatMode,
    max_cycles: u32,
) -> (f64, bool) {
    if duration_s <= 1e-9 {
        return (1.0, true);
    }
    let raw_cycles = elapsed / duration_s;
    match repeat {
        RepeatMode::Once => {
            if raw_cycles >= 1.0 {
                (1.0, true)
            } else {
                (raw_cycles.clamp(0.0, 1.0), false)
            }
        }
        RepeatMode::Count(n) => {
            let total = n.max(1).min(max_cycles.max(1)) as f64;
            if raw_cycles >= total {
                (1.0, true)
            } else {
                (raw_cycles.fract().clamp(0.0, 1.0), false)
            }
        }
        RepeatMode::PingPong(n) => {
            let total = n.max(1).min(max_cycles.max(1)) as f64;
            if raw_cycles >= total {
                let odd = (n % 2) == 1;
                (if odd { 1.0 } else { 0.0 }, true)
            } else {
                let cycle = raw_cycles.floor() as u64;
                let frac = raw_cycles.fract().clamp(0.0, 1.0);
                if cycle % 2 == 1 {
                    (1.0 - frac, false)
                } else {
                    (frac, false)
                }
            }
        }
        RepeatMode::Infinite => (raw_cycles.fract().clamp(0.0, 1.0), false),
        RepeatMode::InfinitePingPong => {
            let cycle = raw_cycles.floor() as u64;
            let frac = raw_cycles.fract().clamp(0.0, 1.0);
            if cycle % 2 == 1 {
                (1.0 - frac, false)
            } else {
                (frac, false)
            }
        }
    }
}
