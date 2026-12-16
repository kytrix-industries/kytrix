use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use smallvec::SmallVec;

use crate::{
    color::Color,
    math::{Affine2D, Vec2, fin_f32},
    reactive::GenSlab,
    scene::DisplayList,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringConfig {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
    pub rest_displacement: f64,
    pub rest_velocity: f64,
}

impl Default for SpringConfig {
    fn default() -> Self {
        Self::SNAPPY
    }
}

impl SpringConfig {
    pub const SNAPPY: Self = Self::new(380.0, 32.0, 1.0);
    pub const GENTLE: Self = Self::new(170.0, 26.0, 1.0);
    pub const BOUNCY: Self = Self::new(300.0, 18.0, 1.0);

    pub const fn new(stiffness: f64, damping: f64, mass: f64) -> Self {
        Self {
            stiffness,
            damping,
            mass,
            rest_displacement: 0.001,
            rest_velocity: 0.001,
        }
    }

    pub fn critical(stiffness: f64, mass: f64) -> Self {
        let k = if stiffness.is_finite() && stiffness > 1e-6 {
            stiffness
        } else {
            380.0
        };
        let m = if mass.is_finite() && mass > 1e-6 {
            mass
        } else {
            1.0
        };
        Self::new(k, 2.0 * (k * m).sqrt(), m)
    }

    pub fn sanitized(self) -> Self {
        let f = |v: f64, m: f64, lo: f64, hi: f64, fb: f64| {
            if v.is_finite() && v > m {
                v.clamp(lo, hi)
            } else {
                fb
            }
        };
        Self {
            stiffness: f(self.stiffness, 1e-6, 1e-3, 1e8, 170.0),
            damping: if self.damping.is_finite() && self.damping >= 0.0 {
                self.damping.clamp(1e-4, 1e8)
            } else {
                26.0
            },
            mass: f(self.mass, 1e-6, 1e-3, 1e6, 1.0),
            rest_displacement: f(self.rest_displacement, 1e-9, 1e-9, 1e6, 0.001),
            rest_velocity: f(self.rest_velocity, 1e-9, 1e-9, 1e6, 0.001),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SpringRegime {
    Under(f64, f64, f64, f64),
    Critical(f64, f64, f64),
    Over(f64, f64, f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticSpring {
    target: f64,
    regime: SpringRegime,
    settled: f64,
}

impl AnalyticSpring {
    const MAX_SETTLE_S: f64 = 30.0;

    pub fn new(config: SpringConfig, from: f64, to: f64, init_v: f64) -> Self {
        let cfg = config.sanitized();
        let clean = |v: f64| {
            if v.is_finite() {
                v.clamp(-1e12, 1e12)
            } else {
                0.0
            }
        };
        let (target, v0) = (clean(to), clean(init_v));
        let x0 = clean(from) - target;
        let omega0 = (cfg.stiffness / cfg.mass).sqrt();
        let zeta = cfg.damping / (2.0 * (cfg.stiffness * cfg.mass).sqrt());
        let regime = if (zeta - 1.0).abs() < 1e-6 {
            SpringRegime::Critical(omega0, x0, v0 + omega0 * x0)
        } else if zeta < 1.0 {
            let (decay, wd) = (zeta * omega0, omega0 * (1.0 - zeta * zeta).sqrt());
            SpringRegime::Under(decay, wd, x0, (v0 + decay * x0) / wd)
        } else {
            let r1 = -omega0 * (zeta + (zeta * zeta - 1.0).sqrt());
            let r2 = -(omega0 * omega0) / (-r1);
            let d = r1 - r2;
            SpringRegime::Over(r1, r2, (v0 - r2 * x0) / d, (r1 * x0 - v0) / d)
        };
        Self {
            target,
            regime,
            settled: Self::settle_bound(cfg, omega0, x0, v0, regime),
        }
    }

    fn settle_bound(cfg: SpringConfig, omega0: f64, x0: f64, v0: f64, r: SpringRegime) -> f64 {
        if x0.hypot(v0 / omega0) <= cfg.rest_displacement
            && v0.hypot(omega0 * x0) <= cfg.rest_velocity
        {
            return 0.0;
        }
        let lt = |a: f64, e: f64, rate: f64| if a > e { (a / e).ln() / rate } else { 0.0 };
        let b = match r {
            SpringRegime::Under(d, wd, c1, c2) => {
                lt(c1.hypot(c2), cfg.rest_displacement, d).max(lt(
                    (wd * c2 - d * c1).hypot(wd * c1 + d * c2),
                    cfg.rest_velocity,
                    d,
                ))
            }
            SpringRegime::Critical(w, c1, c2) => {
                let (rate, pt) = (0.5 * w, 2.0 / (std::f64::consts::E * w));
                lt(c1.abs() + c2.abs() * pt, cfg.rest_displacement, rate).max(lt(
                    (c2 - w * c1).abs() + (w * c2).abs() * pt,
                    cfg.rest_velocity,
                    rate,
                ))
            }
            SpringRegime::Over(r1, r2, c1, c2) => {
                let rate = (-r2).max(1e-9);
                lt(c1.abs() + c2.abs(), cfg.rest_displacement, rate).max(lt(
                    (c1 * r1).abs() + (c2 * r2).abs(),
                    cfg.rest_velocity,
                    rate,
                ))
            }
        };
        0.0f64.max(Self::MAX_SETTLE_S.min(b))
    }

    pub fn sample(&self, t: f64) -> (f64, f64) {
        if t.is_nan() || t <= 0.0 {
            self.eval_raw(0.0)
        } else if t >= self.settled || !t.is_finite() {
            (self.target, 0.0)
        } else {
            self.eval_raw(t)
        }
    }

    fn eval_raw(&self, t: f64) -> (f64, f64) {
        let (d, v) = match self.regime {
            SpringRegime::Under(d, wd, c1, c2) => {
                let (env, (s, c)) = ((-d * t).exp(), (wd * t).sin_cos());
                (
                    env * (c1 * c + c2 * s),
                    env * ((wd * c2 - d * c1) * c - (wd * c1 + d * c2) * s),
                )
            }
            SpringRegime::Critical(w, c1, c2) => {
                let env = (-w * t).exp();
                let x = env * (c1 + c2 * t);
                (x, env * c2 - w * x)
            }
            SpringRegime::Over(r1, r2, c1, c2) => {
                let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
                (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
            }
        };
        (self.target + d, v)
    }

    pub fn settle_duration(&self) -> f64 {
        self.settled
    }
    pub fn target(&self) -> f64 {
        self.target
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationHandle {
    index: u32,
    generation: u32,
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
        let t = fin_f32(t, 0.0).clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t * t,
            Self::EaseOut => 1.0 - (1.0 - t).powi(3),
            Self::EaseInOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
                }
            }
            Self::CubicBezier(x1, y1, x2, y2) => eval_bezier(x1, y1, x2, y2, t),
        }
    }
}

fn eval_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if x <= 0.0 || x >= 1.0 {
        return x.clamp(0.0, 1.0);
    }
    let (x1, x2, y1, y2) = (
        fin_f32(x1, 0.0).clamp(0.0, 1.0),
        fin_f32(x2, 1.0).clamp(0.0, 1.0),
        fin_f32(y1, 0.0),
        fin_f32(y2, 1.0),
    );
    let (cx, cy) = (3.0 * x1, 3.0 * y1);
    let (bx, by) = (3.0 * (x2 - x1) - cx, 3.0 * (y2 - y1) - cy);
    let (ax, ay) = (1.0 - cx - bx, 1.0 - cy - by);
    let sx = |u: f32| ((ax * u + bx) * u + cx) * u;
    let dx = |u: f32| (3.0 * ax * u + 2.0 * bx) * u + cx;
    let mut u = x;
    for _ in 0..8 {
        let (err, d) = (sx(u) - x, dx(u));
        if err.abs() < 1e-6 || d.abs() < 1e-6 {
            break;
        }
        u = (u - err / d).clamp(0.0, 1.0);
    }
    if (sx(u) - x).abs() > 1e-4 {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..16 {
            u = 0.5 * (lo + hi);
            if sx(u) < x {
                lo = u
            } else {
                hi = u
            };
        }
    }
    ((ay * u + by) * u + cy) * u
}

macro_rules! anim_enum {
    ($($name:ident { $($v:tt)* })*) => {
        $(#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum $name { $($v)* })*
    };
}

anim_enum! {
    RepeatMode { Once, Infinite }
    PropertyKind { Opacity, TranslateX, TranslateY, ScaleX, ScaleY, Rotate, Fill, BorderColor, RectX, RectY, RectW, RectH, CustomScalar }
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
enum TimedKind {
    Scalar(f32, f32),
    Color(Color, Color),
}

#[derive(Clone, Copy, Debug)]
enum TrackState {
    Timed(f64, Easing, RepeatMode, TimedKind),
    Spring(AnalyticSpring),
}

#[derive(Clone, Copy, Debug)]
struct TrackEntry {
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
    pub rect_x: Option<f32>,
    pub rect_y: Option<f32>,
    pub rect_w: Option<f32>,
    pub rect_h: Option<f32>,
    pub custom_scalar: Option<f32>,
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
        rect_x: None,
        rect_y: None,
        rect_w: None,
        rect_h: None,
        custom_scalar: None,
    };

    pub fn rect_override(self) -> Option<[f32; 4]> {
        match (self.rect_x, self.rect_y, self.rect_w, self.rect_h) {
            (Some(x), Some(y), Some(w), Some(h)) => Some([
                fin_f32(x, 0.0),
                fin_f32(y, 0.0),
                fin_f32(w, 0.0).max(0.0),
                fin_f32(h, 0.0).max(0.0),
            ]),
            _ => None,
        }
    }

    pub fn is_effective_identity(self) -> bool {
        self.translate.x.abs() <= 1e-5
            && self.translate.y.abs() <= 1e-5
            && (self.scale.x - 1.0).abs() <= 1e-5
            && (self.scale.y - 1.0).abs() <= 1e-5
            && self.rotate_rad.abs() <= 1e-5
            && self.opacity.is_none_or(|o| (o - 1.0).abs() <= 1e-5)
            && self.fill.is_none()
            && self.border_color.is_none()
            && self.rect_x.is_none()
            && self.rect_y.is_none()
            && self.rect_w.is_none()
            && self.rect_h.is_none()
            && self.custom_scalar.is_none()
    }
}

#[derive(Default)]
pub struct AnimationTimeline {
    tracks: GenSlab<TrackEntry>,
    active_running: Vec<u32>,
    node_bindings: AHashMap<NodeId, SmallVec<[(PropertyKind, AnimationHandle); 4]>>,
    now_s: f64,
    reduce_motion: bool,
}

impl AnimationTimeline {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn now_s(&self) -> f64 {
        self.now_s
    }
    pub fn sync_clock(&mut self, now_s: f64) {
        if now_s.is_finite() {
            self.now_s = now_s.max(self.now_s);
        }
    }
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }
    pub fn has_active(&self) -> bool {
        !self.active_running.is_empty()
    }
    pub fn has_active_matching(&self, pred: impl Fn(NodeId) -> bool) -> bool {
        self.active_running.iter().any(|&idx| {
            self.tracks
                .get_by_index(idx)
                .is_some_and(|(_, e)| !e.finished && e.node.is_none_or(&pred))
        })
    }
    pub fn node_has_affine_track(&self, node: NodeId) -> bool {
        self.node_bindings.get(&node).is_some_and(|list| {
            list.iter().any(|&(p, _)| {
                matches!(
                    p,
                    PropertyKind::TranslateX
                        | PropertyKind::TranslateY
                        | PropertyKind::ScaleX
                        | PropertyKind::ScaleY
                        | PropertyKind::Rotate
                        | PropertyKind::RectX
                        | PropertyKind::RectY
                        | PropertyKind::RectW
                        | PropertyKind::RectH
                )
            })
        })
    }
    pub fn node_has_active_opacity(&self, node: NodeId) -> bool {
        self.node_bindings.get(&node).is_some_and(|list| {
            list.iter().any(|&(p, h)| {
                p == PropertyKind::Opacity && self.entry_ref(h).is_some_and(|e| !e.finished)
            })
        })
    }
    pub fn set_scalar(&mut self, node: NodeId, prop: PropertyKind, value: f32) -> bool {
        let v = fin_f32(value, 0.0);
        if let Some(h) = self
            .node_bindings
            .get(&node)
            .and_then(|list| list.iter().find_map(|&(p, h)| (p == prop).then_some(h)))
        {
            let e = self
                .tracks
                .get_mut(h.index, h.generation)
                .expect("bound animation track");
            if e.finished && (e.current.as_scalar() - v).abs() <= 1e-5 {
                return false;
            }
            let was_running = !e.finished;
            e.start_s = self.now_s;
            e.delay_s = 0.0;
            e.current = AnimationValue::Scalar(v);
            e.velocity = 0.0;
            e.finished = true;
            e.state = TrackState::Timed(
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                TimedKind::Scalar(v, v),
            );
            if was_running && let Some(pos) = self.active_running.iter().position(|&i| i == h.index)
            {
                self.active_running.swap_remove(pos);
            }
            return true;
        }
        let state = TrackState::Timed(
            0.0,
            Easing::Linear,
            RepeatMode::Once,
            TimedKind::Scalar(v, v),
        );
        let (index, generation) = self.tracks.insert(TrackEntry {
            node: Some(node),
            property: prop,
            start_s: self.now_s,
            delay_s: 0.0,
            current: AnimationValue::Scalar(v),
            velocity: 0.0,
            finished: true,
            state,
        });
        let h = AnimationHandle { index, generation };
        self.node_bindings.entry(node).or_default().push((prop, h));
        true
    }
    pub fn set_rect(&mut self, node: NodeId, rect: [f32; 4]) -> bool {
        let vals = [
            (PropertyKind::RectX, fin_f32(rect[0], 0.0)),
            (PropertyKind::RectY, fin_f32(rect[1], 0.0)),
            (PropertyKind::RectW, fin_f32(rect[2], 0.0).max(0.0)),
            (PropertyKind::RectH, fin_f32(rect[3], 0.0).max(0.0)),
        ];
        let list = self.node_bindings.entry(node).or_default();
        let mut changed = false;
        for (prop, v) in vals {
            let state = TrackState::Timed(
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                TimedKind::Scalar(v, v),
            );
            if let Some(h) = list.iter().find_map(|&(p, h)| (p == prop).then_some(h)) {
                let e = self
                    .tracks
                    .get_mut(h.index, h.generation)
                    .expect("bound animation track");
                if e.finished && (e.current.as_scalar() - v).abs() <= 1e-5 {
                    continue;
                }
                let was_running = !e.finished;
                e.start_s = self.now_s;
                e.delay_s = 0.0;
                e.current = AnimationValue::Scalar(v);
                e.velocity = 0.0;
                e.finished = true;
                e.state = state;
                if was_running
                    && let Some(pos) = self.active_running.iter().position(|&i| i == h.index)
                {
                    self.active_running.swap_remove(pos);
                }
                changed = true;
            } else {
                let (index, generation) = self.tracks.insert(TrackEntry {
                    node: Some(node),
                    property: prop,
                    start_s: self.now_s,
                    delay_s: 0.0,
                    current: AnimationValue::Scalar(v),
                    velocity: 0.0,
                    finished: true,
                    state,
                });
                list.push((prop, AnimationHandle { index, generation }));
                changed = true;
            }
        }
        changed
    }
    pub fn clear_property(&mut self, node: NodeId, prop: PropertyKind) -> bool {
        let Some(h) = self
            .node_bindings
            .get(&node)
            .and_then(|list| list.iter().find_map(|&(p, h)| (p == prop).then_some(h)))
        else {
            return false;
        };
        self.cancel(h);
        true
    }
    pub fn has_any_for(&self, n: NodeId) -> bool {
        self.node_bindings.get(&n).is_some_and(|l| !l.is_empty())
    }
    pub fn has_active_for(&self, n: NodeId) -> bool {
        self.node_motion_state(n).is_some_and(|(_, a)| a)
    }
    pub fn any_animated_node(&self, f: impl Fn(NodeId) -> bool) -> bool {
        self.node_bindings.keys().any(|&n| f(n))
    }
    pub fn set_reduce_motion(&mut self, en: bool) {
        if self.reduce_motion == en {
            return;
        }
        self.reduce_motion = en;
        if en {
            for idx in self.active_running.drain(..) {
                let e = self.tracks.active_mut(idx);
                (e.current, e.velocity, e.finished) = (target_of(e.state), 0.0, true);
            }
        }
    }

    pub fn start_scalar(
        &mut self,
        node: Option<NodeId>,
        prop: PropertyKind,
        from: f32,
        to: f32,
        curve: TransitionCurve,
        delay_s: f64,
    ) -> AnimationHandle {
        let (f0, v0) = self
            .take_prev(node, prop)
            .map_or((fin_f32(from, 0.0), 0.0), |e| {
                (e.current.as_scalar(), e.velocity)
            });
        let t0 = fin_f32(to, 0.0);
        let state = match curve {
            TransitionCurve::Timed {
                duration_s,
                easing,
                repeat,
            } => TrackState::Timed(
                fin64_pos(duration_s),
                easing,
                repeat,
                TimedKind::Scalar(f0, t0),
            ),
            TransitionCurve::Spring(cfg) => {
                TrackState::Spring(AnalyticSpring::new(cfg, f64::from(f0), f64::from(t0), v0))
            }
        };
        self.register(node, prop, delay_s, AnimationValue::Scalar(f0), v0, state)
    }

    pub fn start_scalar_phase_locked(
        &mut self,
        node: Option<NodeId>,
        prop: PropertyKind,
        from: f32,
        to: f32,
        period_s: f64,
        easing: Easing,
    ) -> AnimationHandle {
        let _ = self.take_prev(node, prop);
        let (f0, t0, dur) = (fin_f32(from, 0.0), fin_f32(to, 0.0), fin64_pos(period_s));
        let state = TrackState::Timed(dur, easing, RepeatMode::Infinite, TimedKind::Scalar(f0, t0));
        let done = self.reduce_motion || dur <= 0.0;
        let cur = if done {
            AnimationValue::Scalar(t0)
        } else {
            let (t, _) = timed_progress(self.now_s, dur, RepeatMode::Infinite);
            AnimationValue::Scalar(f0 + (t0 - f0) * easing.eval(t as f32))
        };
        let (index, generation) = self.tracks.insert(TrackEntry {
            node,
            property: prop,
            start_s: 0.0,
            delay_s: 0.0,
            current: cur,
            velocity: 0.0,
            finished: done,
            state,
        });
        let h = AnimationHandle { index, generation };
        if let Some(n) = node {
            self.node_bindings.entry(n).or_default().push((prop, h));
        }
        if !done {
            self.active_running.push(index);
        }
        h
    }

    pub fn start_color(
        &mut self,
        node: Option<NodeId>,
        prop: PropertyKind,
        from: Color,
        to: Color,
        dur_s: f64,
        easing: Easing,
        repeat: RepeatMode,
        delay_s: f64,
    ) -> AnimationHandle {
        let f0 = self
            .take_prev(node, prop)
            .map_or(from, |e| e.current.as_color());
        let st = TrackState::Timed(fin64_pos(dur_s), easing, repeat, TimedKind::Color(f0, to));
        self.register(node, prop, delay_s, AnimationValue::Color(f0), 0.0, st)
    }

    fn take_prev(&mut self, node: Option<NodeId>, prop: PropertyKind) -> Option<TrackEntry> {
        let prev = self
            .node_bindings
            .get(&node?)?
            .iter()
            .find_map(|&(p, h)| (p == prop).then_some(h))?;
        let snap = *self.entry_ref(prev).expect("bound track");
        self.cancel(prev);
        Some(snap)
    }

    fn register(
        &mut self,
        node: Option<NodeId>,
        prop: PropertyKind,
        delay_s: f64,
        from: AnimationValue,
        vel: f64,
        state: TrackState,
    ) -> AnimationHandle {
        let delay = fin64_pos(delay_s);
        let instant = delay <= 0.0
            && match state {
                TrackState::Timed(d, ..) => d <= 0.0,
                TrackState::Spring(s) => s.settle_duration() <= 0.0,
            };
        let done = self.reduce_motion || instant;
        let (index, generation) = self.tracks.insert(TrackEntry {
            node,
            property: prop,
            start_s: self.now_s,
            delay_s: delay,
            current: if done { target_of(state) } else { from },
            velocity: if done { 0.0 } else { vel },
            finished: done,
            state,
        });
        let h = AnimationHandle { index, generation };
        if let Some(n) = node {
            self.node_bindings.entry(n).or_default().push((prop, h));
        }
        if !done {
            self.active_running.push(index);
        }
        h
    }

    pub fn cancel(&mut self, h: AnimationHandle) {
        let Some(e) = self.tracks.remove(h.index, h.generation) else {
            return;
        };
        if let Some(n) = e.node
            && self.node_bindings.get_mut(&n).is_some_and(|l| {
                let p = l
                    .iter()
                    .position(|&(pr, x)| pr == e.property && x == h)
                    .expect("bound track");
                l.swap_remove(p);
                l.is_empty()
            })
        {
            self.node_bindings.remove(&n);
        }
        if !e.finished
            && let Some(p) = self.active_running.iter().position(|&i| i == h.index)
        {
            self.active_running.swap_remove(p);
        }
    }

    pub fn cancel_node(&mut self, node: NodeId) {
        if let Some(list) = self.node_bindings.remove(&node) {
            list.into_iter().for_each(|(_, h)| self.cancel(h));
        }
    }

    pub fn value(&self, h: AnimationHandle) -> Option<AnimationValue> {
        self.entry_ref(h).map(|e| e.current)
    }
    pub fn is_finished(&self, h: AnimationHandle) -> bool {
        self.entry_ref(h).is_none_or(|e| e.finished)
    }

    pub fn advance(&mut self, now_s: f64) -> usize {
        if !now_s.is_finite() {
            return 0;
        }
        self.now_s = now_s.max(self.now_s);
        let (mut updated, mut i) = (0usize, 0usize);
        while i < self.active_running.len() {
            let e = self.tracks.active_mut(self.active_running[i]);
            let elapsed = self.now_s - e.start_s - e.delay_s;
            if elapsed < 0.0 {
                i += 1;
                continue;
            }
            match e.state {
                TrackState::Timed(dur, easing, repeat, kind) => {
                    let (t, done) = timed_progress(elapsed, dur, repeat);
                    let et = easing.eval(t as f32);
                    match kind {
                        TimedKind::Scalar(from, to) => {
                            e.velocity = if done || dur <= 1e-6 {
                                0.0
                            } else {
                                let (t0, t1) = (
                                    (t as f32 - 1e-4).clamp(0.0, 1.0),
                                    (t as f32 + 1e-4).clamp(0.0, 1.0),
                                );
                                f64::from(to - from) * f64::from(easing.eval(t1) - easing.eval(t0))
                                    / (f64::from((t1 - t0).max(1e-6)) * dur)
                            };
                            e.current = AnimationValue::Scalar(from + (to - from) * et);
                        }
                        TimedKind::Color(from, to) => {
                            (e.current, e.velocity) =
                                (AnimationValue::Color(from.lerp(to, et)), 0.0);
                        }
                    }
                    e.finished = done;
                }
                TrackState::Spring(sp) => {
                    let (val, vel) = sp.sample(elapsed);
                    (e.current, e.velocity, e.finished) = (
                        AnimationValue::Scalar(val as f32),
                        vel,
                        elapsed >= sp.settle_duration(),
                    );
                }
            }
            if e.finished {
                self.active_running.swap_remove(i);
            } else {
                i += 1;
            }
            updated += 1;
        }
        updated
    }

    pub fn node_motion_state(&self, node: NodeId) -> Option<(NodeMotionSnapshot, bool)> {
        let list = self.node_bindings.get(&node)?;
        let (mut snap, mut active) = (NodeMotionSnapshot::IDENTITY, false);
        for &(prop, h) in list {
            let e = self.entry_ref(h).expect("bound track");
            active |= !e.finished;
            let s = |fb: f32| fin_f32(e.current.as_scalar(), fb);
            match prop {
                PropertyKind::Opacity => snap.opacity = Some(s(1.0).clamp(0.0, 1.0)),
                PropertyKind::TranslateX => snap.translate.x = s(0.0),
                PropertyKind::TranslateY => snap.translate.y = s(0.0),
                PropertyKind::ScaleX => snap.scale.x = s(1.0).max(0.0),
                PropertyKind::ScaleY => snap.scale.y = s(1.0).max(0.0),
                PropertyKind::Rotate => snap.rotate_rad = s(0.0),
                PropertyKind::Fill => snap.fill = Some(e.current.as_color()),
                PropertyKind::BorderColor => snap.border_color = Some(e.current.as_color()),
                PropertyKind::RectX => snap.rect_x = Some(s(0.0)),
                PropertyKind::RectY => snap.rect_y = Some(s(0.0)),
                PropertyKind::RectW => snap.rect_w = Some(s(0.0).max(0.0)),
                PropertyKind::RectH => snap.rect_h = Some(s(0.0).max(0.0)),
                PropertyKind::CustomScalar => snap.custom_scalar = Some(s(0.0)),
            }
        }
        Some((snap, active))
    }

    pub fn node_motion(&self, node: NodeId) -> NodeMotionSnapshot {
        self.node_motion_state(node)
            .map_or(NodeMotionSnapshot::IDENTITY, |(s, _)| s)
    }

    fn entry_ref(&self, h: AnimationHandle) -> Option<&TrackEntry> {
        self.tracks.get(h.index, h.generation)
    }
}

#[inline]
fn fin64_pos(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn target_of(state: TrackState) -> AnimationValue {
    match state {
        TrackState::Timed(_, _, _, TimedKind::Scalar(_, to)) => AnimationValue::Scalar(to),
        TrackState::Timed(_, _, _, TimedKind::Color(_, to)) => AnimationValue::Color(to),
        TrackState::Spring(s) => AnimationValue::Scalar(s.target() as f32),
    }
}

fn timed_progress(elapsed: f64, dur: f64, repeat: RepeatMode) -> (f64, bool) {
    if dur <= 1e-9 {
        return (1.0, true);
    }
    let raw = elapsed / dur;
    match repeat {
        RepeatMode::Once if raw >= 1.0 => (1.0, true),
        RepeatMode::Once => (raw.clamp(0.0, 1.0), false),
        RepeatMode::Infinite => (raw.fract().clamp(0.0, 1.0), false),
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuMotionSlot {
    pub affine_row0: [f32; 4],
    pub affine_row1: [f32; 4],
    pub color_override: [f32; 4],
    pub border_override: [f32; 4],
    pub rect_override: [f32; 4],
    pub params: [f32; 4],
}

impl Default for GpuMotionSlot {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl GpuMotionSlot {
    pub const IDENTITY: Self = Self {
        affine_row0: [1.0, 0.0, 0.0, 0.0],
        affine_row1: [0.0, 1.0, 0.0, 0.0],
        color_override: [0.0; 4],
        border_override: [0.0; 4],
        rect_override: [0.0; 4],
        params: [1.0, 0.0, 0.0, 0.0],
    };

    fn with_affine(mut self, xf: Affine2D) -> Self {
        let xf = if xf.is_finite() {
            xf
        } else {
            Affine2D::IDENTITY
        };
        self.affine_row0 = [xf.m00, xf.m10, xf.tx, self.affine_row0[3]];
        self.affine_row1 = [xf.m01, xf.m11, xf.ty, 0.0];
        self
    }

    pub fn from_snapshot_scaled(snap: NodeMotionSnapshot, pivot: Vec2, dpr: f32) -> Self {
        let dpr = sanitize_dpr(dpr);
        let (px, py) = (fin_f32(pivot.x, 0.0), fin_f32(pivot.y, 0.0));
        let (sx, sy) = (
            fin_f32(snap.scale.x, 1.0).max(0.0),
            fin_f32(snap.scale.y, 1.0).max(0.0),
        );
        let (rot, tx, ty) = (
            fin_f32(snap.rotate_rad, 0.0),
            fin_f32(snap.translate.x, 0.0),
            fin_f32(snap.translate.y, 0.0),
        );
        let has_s = (sx - 1.0).abs() > 1e-6 || (sy - 1.0).abs() > 1e-6;
        let xf = if rot != 0.0 || has_s {
            let mut m = Affine2D::translate(-px, -py);
            if has_s {
                m = m.then(Affine2D::scale(sx, sy));
            }
            if rot != 0.0 {
                m = m.then(Affine2D::rotate(rot));
            }
            m.then(Affine2D::translate(px + tx * dpr, py + ty * dpr))
        } else if tx != 0.0 || ty != 0.0 {
            Affine2D::translate(tx * dpr, ty * dpr)
        } else {
            Affine2D::IDENTITY
        };
        let (rect_override, has_rect) = match snap.rect_override() {
            Some([x, y, w, h]) => ([x * dpr, y * dpr, w * dpr, h * dpr], 1.0),
            None => ([0.0; 4], 0.0),
        };
        Self {
            affine_row0: [
                1.0,
                0.0,
                0.0,
                fin_f32(snap.custom_scalar.unwrap_or(0.0), 0.0),
            ],
            color_override: snap.fill.map_or([0.0; 4], Color::to_premul_linear),
            border_override: snap.border_color.map_or([0.0; 4], Color::to_premul_linear),
            rect_override,
            params: [
                fin_f32(snap.opacity.unwrap_or(1.0), 1.0).clamp(0.0, 1.0),
                f32::from(u8::from(snap.fill.is_some())),
                f32::from(u8::from(snap.border_color.is_some())),
                has_rect,
            ],
            ..Self::IDENTITY
        }
        .with_affine(xf)
    }

    pub fn compose_with_parent(mut self, parent: Self) -> Self {
        let xf = self.affine().then(parent.affine());
        self.params[0] = (parent.opacity() * self.opacity()).clamp(0.0, 1.0);
        self.with_affine(xf)
    }

    pub fn without_paint_overrides(mut self) -> Self {
        self.affine_row0[3] = 0.0;
        (
            self.color_override,
            self.border_override,
            self.rect_override,
            self.params,
        ) = (
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [self.params[0], 0.0, 0.0, 0.0],
        );
        self
    }

    pub fn without_opacity(mut self) -> Self {
        self.params[0] = 1.0;
        self
    }

    pub fn without_opacity_and_overrides(mut self) -> Self {
        self.affine_row0[3] = 0.0;
        (
            self.color_override,
            self.border_override,
            self.rect_override,
            self.params,
        ) = ([0.0; 4], [0.0; 4], [0.0; 4], [1.0, 0.0, 0.0, 0.0]);
        self
    }

    pub fn custom_scalar(&self) -> f32 {
        self.affine_row0[3]
    }

    pub fn has_rect_override(&self) -> bool {
        self.params[3] > 0.5
    }

    pub fn affine(&self) -> Affine2D {
        Affine2D {
            m00: self.affine_row0[0],
            m10: self.affine_row0[1],
            tx: self.affine_row0[2],
            m01: self.affine_row1[0],
            m11: self.affine_row1[1],
            ty: self.affine_row1[2],
        }
    }
    pub fn opacity(&self) -> f32 {
        self.params[0]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotRole {
    Own,
    Inherit,
    LayerOwn,
    LayerInherit,
}

#[derive(Clone, Copy, Debug)]
struct SlotMeta {
    node: Option<NodeId>,
    parent_slot: u32,
    pivot: Vec2,
    dpr: f32,
    role: SlotRole,
    affine_animated: bool,
    base_rect: [f32; 4],
    static_tf: Affine2D,
    outset: [f32; 4],
    extra_rect: Option<[f32; 4]>,
}

impl SlotMeta {
    const ROOT: Self = Self {
        node: None,
        parent_slot: 0,
        pivot: Vec2::ZERO,
        dpr: 1.0,
        role: SlotRole::Inherit,
        affine_animated: false,
        base_rect: [0.0; 4],
        static_tf: Affine2D::IDENTITY,
        outset: [0.0; 4],
        extra_rect: None,
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MotionRefresh {
    pub changed: bool,
    pub affine_changed: bool,
    pub hitbox_changed: bool,
    pub damage: Option<[f32; 4]>,
}

#[derive(Clone, Debug)]
pub struct MotionTable {
    slots: Vec<GpuMotionSlot>,
    meta: Vec<SlotMeta>,
    node_slots: AHashMap<NodeId, (u32, u32, u32)>,
    generation: u64,
}

impl Default for MotionTable {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionTable {
    pub fn new() -> Self {
        Self {
            slots: vec![GpuMotionSlot::IDENTITY],
            meta: vec![SlotMeta::ROOT],
            node_slots: AHashMap::new(),
            generation: 1,
        }
    }

    pub fn clear(&mut self) {
        self.slots.truncate(1);
        self.meta.truncate(1);
        self.slots[0] = GpuMotionSlot::IDENTITY;
        self.node_slots.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn remove_node(&mut self, node: NodeId) {
        if let Some((o, i, l)) = self.node_slots.remove(&node) {
            for id in [o, i, l] {
                if id == 0 {
                    continue;
                }
                let m = &mut self.meta[id as usize];
                (
                    m.node,
                    m.parent_slot,
                    m.affine_animated,
                    self.slots[id as usize],
                ) = (None, 0, false, GpuMotionSlot::IDENTITY);
            }
        }
    }

    fn compose_local(
        &self,
        vp: u32,
        snap: NodeMotionSnapshot,
        pivot: Vec2,
        dpr: f32,
        static_tf: Affine2D,
    ) -> GpuMotionSlot {
        let mut loc = GpuMotionSlot::from_snapshot_scaled(snap, pivot, dpr);
        if !static_tf.is_identity() {
            loc = loc.with_affine(static_tf.then(loc.affine()));
        }
        if vp != 0 && (vp as usize) < self.slots.len() {
            loc.compose_with_parent(self.slots[vp as usize])
        } else {
            loc
        }
    }

    pub fn bind_node_with_parent(
        &mut self,
        node: NodeId,
        parent_slot: u32,
        pivot: Vec2,
        dpr: f32,
        snap: NodeMotionSnapshot,
    ) -> (u32, u32) {
        let (o, i, _) = self.bind_node_full(
            node,
            parent_slot,
            pivot,
            dpr,
            snap,
            false,
            [0.0; 4],
            Affine2D::IDENTITY,
            false,
        );
        (o, i)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn bind_node_full(
        &mut self,
        node: NodeId,
        parent_slot: u32,
        pivot: Vec2,
        dpr: f32,
        snap: NodeMotionSnapshot,
        affine_animated: bool,
        base_rect: [f32; 4],
        static_tf: Affine2D,
        is_layer: bool,
    ) -> (u32, u32, u32) {
        let vp = if (parent_slot as usize) < self.slots.len() {
            parent_slot
        } else {
            0
        };
        let eff_affine = affine_animated || self.meta[vp as usize].affine_animated;
        let comp = self.compose_local(vp, snap, pivot, dpr, static_tf);
        let own_m = SlotMeta {
            node: Some(node),
            parent_slot: vp,
            pivot,
            dpr,
            role: SlotRole::Own,
            affine_animated: eff_affine,
            base_rect,
            static_tf,
            outset: [0.0; 4],
            extra_rect: None,
        };
        if is_layer {
            let (o, i, l) = match self.node_slots.get(&node).copied() {
                Some((o, i, l)) if l != 0 && vp < l => (o, i, l),
                _ => {
                    let l = self.slots.len() as u32;
                    let o = l + 1;
                    let i = l + 2;
                    self.slots.extend_from_slice(&[comp, comp, comp]);
                    self.meta.extend_from_slice(&[own_m, own_m, own_m]);
                    self.node_slots.insert(node, (o, i, l));
                    (o, i, l)
                }
            };
            (self.slots[l as usize], self.meta[l as usize]) = (comp, own_m);
            (self.slots[o as usize], self.meta[o as usize]) = (
                comp.without_opacity(),
                SlotMeta {
                    node: None,
                    parent_slot: l,
                    pivot,
                    dpr,
                    role: SlotRole::LayerOwn,
                    affine_animated: eff_affine,
                    base_rect,
                    static_tf: Affine2D::IDENTITY,
                    outset: [0.0; 4],
                    extra_rect: None,
                },
            );
            (self.slots[i as usize], self.meta[i as usize]) = (
                comp.without_opacity_and_overrides(),
                SlotMeta {
                    node: None,
                    parent_slot: l,
                    pivot,
                    dpr,
                    role: SlotRole::LayerInherit,
                    affine_animated: eff_affine,
                    base_rect,
                    static_tf: Affine2D::IDENTITY,
                    outset: [0.0; 4],
                    extra_rect: None,
                },
            );
            self.generation = self.generation.wrapping_add(1);
            return (o, i, l);
        }
        let (o, i) = match self.node_slots.get(&node).copied() {
            Some((o, i, 0)) if vp < o => (o, i),
            _ => {
                let o = self.slots.len() as u32;
                self.slots.extend_from_slice(&[comp, comp]);
                self.meta.extend_from_slice(&[own_m, own_m]);
                self.node_slots.insert(node, (o, o + 1, 0));
                (o, o + 1)
            }
        };
        (self.slots[o as usize], self.meta[o as usize]) = (comp, own_m);
        (self.slots[i as usize], self.meta[i as usize]) = (
            comp.without_paint_overrides(),
            SlotMeta {
                node: None,
                parent_slot: o,
                pivot,
                dpr,
                role: SlotRole::Inherit,
                affine_animated: eff_affine,
                base_rect,
                static_tf: Affine2D::IDENTITY,
                outset: [0.0; 4],
                extra_rect: None,
            },
        );
        self.generation = self.generation.wrapping_add(1);
        (o, i, 0)
    }

    pub fn has_slot(&self, n: NodeId) -> bool {
        self.node_slots.contains_key(&n)
    }
    pub fn is_layer_slot(&self, n: NodeId) -> bool {
        self.node_slots.get(&n).is_some_and(|&(_, _, l)| l != 0)
    }
    pub fn slot_of(&self, n: NodeId) -> u32 {
        self.node_slots
            .get(&n)
            .map_or(0, |&(o, _, l)| if l != 0 { l } else { o })
    }
    pub fn inherit_slot_of(&self, n: NodeId) -> u32 {
        self.node_slots.get(&n).map_or(0, |&(_, i, _)| i)
    }
    pub fn is_affine_animated(&self, slot: u32) -> bool {
        self.meta
            .get(slot as usize)
            .is_some_and(|m| m.affine_animated)
    }

    pub fn logical_affine(&self, id: u32, dpr: f32) -> Affine2D {
        let mut a = self.get(id).affine();
        let s = sanitize_dpr(dpr);
        a.tx /= s;
        a.ty /= s;
        a
    }

    pub fn logical_rect_override(&self, id: u32, dpr: f32) -> Option<crate::math::LogicalRect> {
        let slot = self.get(id);
        if !slot.has_rect_override() {
            return None;
        }
        let s = sanitize_dpr(dpr);
        let [x, y, w, h] = slot.rect_override;
        Some(crate::math::LogicalRect::new(
            crate::math::px(x / s),
            crate::math::px(y / s),
            crate::math::px(w / s),
            crate::math::px(h / s),
        ))
    }

    fn own_slot_for(&self, id: u32) -> u32 {
        let Some(m) = self.meta.get(id as usize) else {
            return 0;
        };
        match m.role {
            SlotRole::Own => id,
            SlotRole::Inherit | SlotRole::LayerOwn | SlotRole::LayerInherit => {
                let p = m.parent_slot;
                if self
                    .meta
                    .get(p as usize)
                    .is_some_and(|pm| pm.role == SlotRole::Own)
                {
                    p
                } else {
                    0
                }
            }
        }
    }

    fn clamp_to_same_motion_clip(
        &self,
        dl: &DisplayList,
        own: u32,
        clip_id: u32,
        mut r: [f32; 4],
    ) -> [f32; 4] {
        let mut cid = clip_id as i32;
        for _ in 0..64 {
            if cid <= 0 {
                break;
            }
            let Some(c) = dl.clips.get(cid as usize) else {
                break;
            };
            if self.own_slot_for(c.motion_id) != own {
                break;
            }
            let cr = outset_rect_raw(c.rect, [2.0; 4]);
            let x0 = r[0].max(cr[0]);
            let y0 = r[1].max(cr[1]);
            let x1 = (r[0] + r[2]).min(cr[0] + cr[2]);
            let y1 = (r[1] + r[3]).min(cr[1] + cr[3]);
            r = if x1 > x0 && y1 > y0 {
                [x0, y0, x1 - x0, y1 - y0]
            } else {
                [0.0; 4]
            };
            cid = c.parent;
        }
        r
    }

    pub(crate) fn sync_bounds_from_display_list(&mut self, dl: &DisplayList) {
        for m in &mut self.meta {
            m.outset = [0.0; 4];
            m.extra_rect = None;
        }
        for q in &dl.quads {
            let own = self.own_slot_for(q.meta[2]);
            if own == 0 {
                continue;
            }
            let pad = if q.flags() == 0 {
                [2.0; 4]
            } else {
                let bw = fin_f32(q.metrics[0], 0.0).max(0.0);
                let blur = fin_f32(q.metrics[1], 0.0).max(0.0) * 2.5;
                let spread = fin_f32(q.metrics[2], 0.0).abs();
                let ox = fin_f32(q.metrics[4], 0.0);
                let oy = fin_f32(q.metrics[5], 0.0);
                [
                    (blur + spread + (-ox).max(0.0) + bw + 2.0).max(2.0),
                    (blur + spread + (-oy).max(0.0) + bw + 2.0).max(2.0),
                    (blur + spread + ox.max(0.0) + bw + 2.0).max(2.0),
                    (blur + spread + oy.max(0.0) + bw + 2.0).max(2.0),
                ]
            };
            let base = self.meta[own as usize].base_rect;
            let same_base = (q.rect[0] - base[0]).abs() <= 0.5
                && (q.rect[1] - base[1]).abs() <= 0.5
                && (q.rect[2] - base[2]).abs() <= 0.5
                && (q.rect[3] - base[3]).abs() <= 0.5;
            if same_base {
                for (dst, src) in self.meta[own as usize].outset.iter_mut().zip(pad) {
                    *dst = dst.max(src);
                }
            } else {
                let r = self.clamp_to_same_motion_clip(
                    dl,
                    own,
                    q.meta[1],
                    outset_rect_raw(q.rect, pad),
                );
                self.meta[own as usize].extra_rect =
                    union_phys_rect(self.meta[own as usize].extra_rect, r);
            }
        }
        for tq in &dl.tex_quads {
            let own = self.own_slot_for(tq.meta[1]);
            if own != 0 {
                let r = self.clamp_to_same_motion_clip(
                    dl,
                    own,
                    tq.meta[0],
                    outset_rect_raw(tq.rect, [2.0; 4]),
                );
                self.meta[own as usize].extra_rect =
                    union_phys_rect(self.meta[own as usize].extra_rect, r);
            }
        }
        for c in &dl.charts {
            let own = self.own_slot_for(c.motion_id);
            if own != 0 && !c.tess.vertices.is_empty() {
                let (mut x0, mut y0, mut x1, mut y1) = (
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                );
                for v in &c.tess.vertices {
                    x0 = x0.min(v.pos[0]);
                    y0 = y0.min(v.pos[1]);
                    x1 = x1.max(v.pos[0]);
                    y1 = y1.max(v.pos[1]);
                }
                let r = self.clamp_to_same_motion_clip(
                    dl,
                    own,
                    c.clip_id,
                    outset_rect_raw([x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)], [2.0; 4]),
                );
                self.meta[own as usize].extra_rect =
                    union_phys_rect(self.meta[own as usize].extra_rect, r);
            }
        }
        for g in &dl.chart_glows {
            let own = self.own_slot_for(g.motion_id);
            if own != 0 {
                let raw = [
                    g.bounds[0],
                    g.bounds[1],
                    (g.bounds[2] - g.bounds[0]).max(0.0),
                    (g.bounds[3] - g.bounds[1]).max(0.0),
                ];
                let pad = fin_f32(g.max_r, 0.0).max(2.0);
                let r = self.clamp_to_same_motion_clip(
                    dl,
                    own,
                    g.clip_id,
                    outset_rect_raw(raw, [pad; 4]),
                );
                self.meta[own as usize].extra_rect =
                    union_phys_rect(self.meta[own as usize].extra_rect, r);
            }
        }
        for bd in &dl.backdrop_blurs {
            let own = self.own_slot_for(bd.motion_id);
            if own != 0 {
                let pad = (fin_f32(bd.blur_px, 0.0).max(0.0) * 2.5).ceil().max(16.0);
                let r = self.clamp_to_same_motion_clip(
                    dl,
                    own,
                    bd.clip_id,
                    outset_rect_raw(bd.rect, [pad; 4]),
                );
                self.meta[own as usize].extra_rect =
                    union_phys_rect(self.meta[own as usize].extra_rect, r);
            }
        }
        for bl in &dl.brand_loaders {
            let own = self.own_slot_for(bl.motion_id);
            if own != 0 {
                let r = self.clamp_to_same_motion_clip(
                    dl,
                    own,
                    bl.clip_id,
                    outset_rect_raw(bl.rect, [2.0; 4]),
                );
                self.meta[own as usize].extra_rect =
                    union_phys_rect(self.meta[own as usize].extra_rect, r);
            }
        }
    }

    pub fn refresh_from_timeline(&mut self, tl: &AnimationTimeline) -> bool {
        self.refresh_from_timeline_damage(tl).changed
    }

    pub fn refresh_from_timeline_damage(&mut self, tl: &AnimationTimeline) -> MotionRefresh {
        let mut chg = false;
        let mut affine_chg = false;
        let mut hitbox_chg = false;
        let mut dmg: Option<[f32; 4]> = None;
        for idx in 1..self.slots.len() {
            let m = self.meta[idx];
            let vp = m.parent_slot;
            let next = match m.role {
                SlotRole::Own => {
                    let n = m.node.expect("own slot node");
                    self.compose_local(vp, tl.node_motion(n), m.pivot, m.dpr, m.static_tf)
                }
                SlotRole::Inherit => self.slots[vp as usize].without_paint_overrides(),
                SlotRole::LayerOwn => self.slots[vp as usize].without_opacity(),
                SlotRole::LayerInherit => self.slots[vp as usize].without_opacity_and_overrides(),
            };
            if self.slots[idx] != next {
                let aff_diff = self.slots[idx].affine_row0[..3] != next.affine_row0[..3]
                    || self.slots[idx].affine_row1[..3] != next.affine_row1[..3];
                affine_chg |= aff_diff;
                hitbox_chg |= aff_diff
                    || self.slots[idx].rect_override != next.rect_override
                    || self.slots[idx].has_rect_override() != next.has_rect_override();
                if m.role == SlotRole::Own {
                    let old_base = if self.slots[idx].has_rect_override() {
                        self.slots[idx].rect_override
                    } else {
                        m.base_rect
                    };
                    let new_base = if next.has_rect_override() {
                        next.rect_override
                    } else {
                        m.base_rect
                    };
                    let old_local =
                        union_phys_rect(m.extra_rect, outset_rect_raw(old_base, m.outset))
                            .unwrap_or([0.0; 4]);
                    let new_local =
                        union_phys_rect(m.extra_rect, outset_rect_raw(new_base, m.outset))
                            .unwrap_or([0.0; 4]);
                    let old_r = outset_rect_raw(
                        transform_phys_rect(old_local, self.slots[idx].affine()),
                        [2.0; 4],
                    );
                    let new_r =
                        outset_rect_raw(transform_phys_rect(new_local, next.affine()), [2.0; 4]);
                    dmg = union_phys_rect(union_phys_rect(dmg, old_r), new_r);
                }
                self.slots[idx] = next;
                chg = true;
            }
        }
        if chg {
            self.generation = self.generation.wrapping_add(1);
        }
        MotionRefresh {
            changed: chg,
            affine_changed: affine_chg,
            hitbox_changed: hitbox_chg,
            damage: dmg,
        }
    }

    pub fn slots(&self) -> &[GpuMotionSlot] {
        &self.slots
    }
    pub fn get(&self, id: u32) -> GpuMotionSlot {
        self.slots
            .get(id as usize)
            .copied()
            .unwrap_or(GpuMotionSlot::IDENTITY)
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

fn sanitize_dpr(dpr: f32) -> f32 {
    if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    }
}

fn outset_rect_raw(r: [f32; 4], outset: [f32; 4]) -> [f32; 4] {
    if r[2] <= 0.0 || r[3] <= 0.0 {
        return [0.0; 4];
    }
    [
        r[0] - outset[0],
        r[1] - outset[1],
        r[2] + outset[0] + outset[2],
        r[3] + outset[1] + outset[3],
    ]
}

fn transform_phys_rect(r: [f32; 4], aff: Affine2D) -> [f32; 4] {
    if aff.is_identity() {
        return r;
    }
    let lr = crate::math::LogicalRect::new(
        crate::math::px(r[0]),
        crate::math::px(r[1]),
        crate::math::px(r[2]),
        crate::math::px(r[3]),
    );
    let tr = aff.transform_rect(lr);
    [
        tr.origin.x.0,
        tr.origin.y.0,
        tr.size.width.0,
        tr.size.height.0,
    ]
}

pub(crate) fn union_phys_rect(acc: Option<[f32; 4]>, r: [f32; 4]) -> Option<[f32; 4]> {
    if !(r[0].is_finite() && r[1].is_finite() && r[2].is_finite() && r[3].is_finite())
        || r[2] <= 0.0
        || r[3] <= 0.0
    {
        return acc;
    }
    Some(match acc {
        None => r,
        Some(a) => {
            let x0 = a[0].min(r[0]);
            let y0 = a[1].min(r[1]);
            let x1 = (a[0] + a[2]).max(r[0] + r[2]);
            let y1 = (a[1] + a[3]).max(r[1] + r[3]);
            [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
        }
    })
}
