use ahash::AHashMap;
use ui::{
    animation::{
        AnalyticSpring, AnimationHandle, Easing, PropertyKind, RepeatMode, SpringConfig,
        TransitionCurve,
    },
    app::Window,
    tree::NodeId,
};

use crate::{
    identity::{PaneId, SplitId},
    pane::tree::{SplitNode, SplitSide, SplitTree},
    persistence::SplitOrientation,
};

pub const PANE_ENTER_SCALE_FROM: f32 = 0.93;
pub const PANE_EXIT_SCALE_TO: f32 = 0.93;
pub const PANE_ENTER_DURATION_S: f64 = 0.15;
pub const PANE_EXIT_DURATION_S: f64 = 0.12;
pub const SPLIT_ENTER_REVEAL_THRESHOLD_T: f32 = 0.18;
pub const SPLIT_PIXEL_DEADBAND_PX: f32 = 0.5;
pub const SPLIT_SETTLE_VEL_PX_S: f32 = 12.0;

const MIN_REVERSE_EXIT_FRACTION: f32 = 0.35;

pub fn reflow_split_spring() -> SpringConfig {
    let mut cfg = SpringConfig::critical(680.0, 1.0);
    cfg.rest_displacement = 0.005;
    cfg.rest_velocity = 0.08;
    cfg
}

#[derive(Clone, Copy, Debug)]
pub struct SplitFlexSpec {
    pub split_id: SplitId,
    pub collapsed_side: SplitSide,
    pub orientation: SplitOrientation,
    pub full_side_grow: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct SplitFlexAnim {
    pub spec: SplitFlexSpec,
    start_s: f64,
    spring: AnalyticSpring,
    current_t: f32,
    last_applied_t: f32,
    current_vel: f64,
    finished: bool,
}

impl SplitFlexAnim {
    pub fn new(
        spec: SplitFlexSpec,
        from_t: f32,
        to_t: f32,
        now_s: f64,
        reduce_motion: bool,
    ) -> Self {
        let spring = AnalyticSpring::new(
            reflow_split_spring(),
            f64::from(from_t),
            f64::from(to_t),
            0.0,
        );
        let finished = reduce_motion || spring.settle_duration() <= 0.0;
        let current_t = if finished { to_t } else { from_t };
        Self {
            spec,
            start_s: now_s,
            spring,
            current_t,
            last_applied_t: f32::NAN,
            current_vel: 0.0,
            finished,
        }
    }

    pub fn retarget(&mut self, to_t: f32, now_s: f64, reduce_motion: bool) {
        let _ = self.sample(now_s, reduce_motion);
        self.spring = AnalyticSpring::new(
            reflow_split_spring(),
            f64::from(self.current_t),
            f64::from(to_t),
            self.current_vel,
        );
        self.start_s = now_s;
        self.finished = reduce_motion || self.spring.settle_duration() <= 0.0;
        if self.finished {
            self.current_t = to_t;
            self.current_vel = 0.0;
        }
    }

    pub fn sample(&mut self, now_s: f64, reduce_motion: bool) -> f32 {
        self.sample_with_extent(now_s, reduce_motion, 0.0).0
    }

    pub fn sample_with_extent(
        &mut self,
        now_s: f64,
        reduce_motion: bool,
        extent_phys_px: f32,
    ) -> (f32, bool) {
        if self.finished {
            let needs = !self.last_applied_t.is_finite()
                || (self.current_t - self.last_applied_t).abs() > 1e-5;
            if needs {
                self.last_applied_t = self.current_t;
            }
            return (self.current_t, needs);
        }
        if reduce_motion {
            self.current_t = (self.spring.target() as f32).clamp(0.0, 1.0);
            self.current_vel = 0.0;
            self.finished = true;
            self.last_applied_t = self.current_t;
            return (self.current_t, true);
        }
        let elapsed = (now_s - self.start_s).max(0.0);
        let (val, vel) = self.spring.sample(elapsed);
        let target = self.spring.target();
        let px_scale = f64::from(extent_phys_px) * f64::from(self.spec.full_side_grow.max(0.05));
        let pixel_settled = extent_phys_px > 1.0
            && (val - target).abs() * px_scale <= f64::from(SPLIT_PIXEL_DEADBAND_PX)
            && vel.abs() * px_scale <= f64::from(SPLIT_SETTLE_VEL_PX_S);

        if elapsed >= self.spring.settle_duration() || pixel_settled {
            self.current_t = (target as f32).clamp(0.0, 1.0);
            self.current_vel = 0.0;
            self.finished = true;
            let needs = !self.last_applied_t.is_finite()
                || (self.current_t - self.last_applied_t).abs() > 1e-5;
            if needs {
                self.last_applied_t = self.current_t;
            }
            return (self.current_t, needs);
        }

        self.current_t = (val as f32).clamp(0.0, 1.0);
        self.current_vel = vel;
        let needs = !self.last_applied_t.is_finite()
            || if extent_phys_px > 1.0 {
                f64::from((self.current_t - self.last_applied_t).abs()) * px_scale
                    >= f64::from(SPLIT_PIXEL_DEADBAND_PX)
            } else {
                (self.current_t - self.last_applied_t).abs() > 1e-4
            };
        if needs {
            self.last_applied_t = self.current_t;
        }
        (self.current_t, needs)
    }

    pub fn mark_applied(&mut self, t: f32) {
        self.last_applied_t = t;
    }

    pub const fn current_t(&self) -> f32 {
        self.current_t
    }

    pub fn target_t(&self) -> f32 {
        (self.spring.target() as f32).clamp(0.0, 1.0)
    }

    pub const fn is_finished(&self) -> bool {
        self.finished
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAnimKind {
    Expanding,
    Collapsing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneEnterPhase {
    WaitingForSpace { split_id: SplitId },
    FadingIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneClosePhase {
    FadingOut,
    FadedOut,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneLifecycleSnapshot {
    pub entering_panes: Vec<(PaneId, PaneEnterPhase)>,
    pub closing_panes: Vec<(PaneId, PaneClosePhase)>,
    pub active_splits: Vec<(SplitId, SplitAnimKind, f32)>,
    pub is_animating: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum EnteringPhaseState {
    WaitingForSpace {
        split_id: SplitId,
    },
    FadingIn {
        handles: [AnimationHandle; 3],
    },
}

#[derive(Clone, Copy, Debug)]
pub struct EnteringPane {
    pub phase: EnteringPhaseState,
}

#[derive(Clone, Copy, Debug)]
pub enum ClosingPhaseState {
    FadingOut { handles: [AnimationHandle; 3] },
    FadedOut,
}

pub struct ClosingPane<R> {
    pub runtime: Option<R>,
    pub phase: ClosingPhaseState,
}

#[derive(Clone, Copy, Debug)]
pub struct LifecycleSplitAnim {
    pub anim: SplitFlexAnim,
    pub kind: SplitAnimKind,
    pub container_extent_logical: f32,
}

pub struct PaneLifecycleState<R> {
    pub entering: AHashMap<PaneId, EnteringPane>,
    pub closing: AHashMap<PaneId, ClosingPane<R>>,
    pub split_anims: AHashMap<SplitId, LifecycleSplitAnim>,
}

impl<R> Default for PaneLifecycleState<R> {
    fn default() -> Self {
        Self {
            entering: AHashMap::new(),
            closing: AHashMap::new(),
            split_anims: AHashMap::new(),
        }
    }
}

impl<R> PaneLifecycleState<R> {
    pub fn is_active(&self) -> bool {
        !self.entering.is_empty() || !self.closing.is_empty() || !self.split_anims.is_empty()
    }

    pub fn is_animating(&self) -> bool {
        self.is_active()
    }

    pub fn snapshot(&self) -> PaneLifecycleSnapshot {
        let mut entering_panes: Vec<_> = self
            .entering
            .iter()
            .map(|(id, e)| {
                let phase = match e.phase {
                    EnteringPhaseState::WaitingForSpace { split_id } => {
                        PaneEnterPhase::WaitingForSpace { split_id }
                    }
                    EnteringPhaseState::FadingIn { .. } => PaneEnterPhase::FadingIn,
                };
                (id.clone(), phase)
            })
            .collect();
        entering_panes.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

        let mut closing_panes: Vec<_> = self
            .closing
            .iter()
            .map(|(id, c)| {
                let phase = match c.phase {
                    ClosingPhaseState::FadingOut { .. } => PaneClosePhase::FadingOut,
                    ClosingPhaseState::FadedOut => PaneClosePhase::FadedOut,
                };
                (id.clone(), phase)
            })
            .collect();
        closing_panes.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

        let mut active_splits: Vec<_> = self
            .split_anims
            .iter()
            .map(|(sid, s)| (*sid, s.kind, s.anim.current_t()))
            .collect();
        active_splits.sort_by_key(|(sid, _, _)| *sid);

        PaneLifecycleSnapshot {
            entering_panes,
            closing_panes,
            active_splits,
            is_animating: self.is_animating(),
        }
    }
}

pub fn handles_finished(window: &Window, handles: [AnimationHandle; 3]) -> bool {
    handles.iter().all(|&h| window.is_animation_finished(h))
}

pub fn start_pane_enter_motion(window: &mut Window, node: NodeId) -> [AnimationHandle; 3] {
    clear_pane_transition_motion(window, node);
    let curve = TransitionCurve::Timed {
        duration_s: PANE_ENTER_DURATION_S,
        easing: Easing::EaseOut,
        repeat: RepeatMode::Once,
    };
    let h_op = window.animate_scalar(Some(node), PropertyKind::Opacity, 0.0, 1.0, curve, 0.0);
    let h_sx = window.animate_scalar(
        Some(node),
        PropertyKind::ScaleX,
        PANE_ENTER_SCALE_FROM,
        1.0,
        curve,
        0.0,
    );
    let h_sy = window.animate_scalar(
        Some(node),
        PropertyKind::ScaleY,
        PANE_ENTER_SCALE_FROM,
        1.0,
        curve,
        0.0,
    );
    [h_op, h_sx, h_sy]
}

pub fn start_pane_exit_motion(window: &mut Window, node: NodeId) -> [AnimationHandle; 3] {
    let snap = window.node_motion(node);
    let cur_op = snap.opacity.unwrap_or(1.0).clamp(0.0, 1.0);
    let cur_sx = snap.scale.x;
    let cur_sy = snap.scale.y;
    let dur = PANE_EXIT_DURATION_S * f64::from(cur_op.clamp(MIN_REVERSE_EXIT_FRACTION, 1.0));
    let curve = TransitionCurve::Timed {
        duration_s: dur,
        easing: Easing::EaseIn,
        repeat: RepeatMode::Once,
    };
    let h_op = window.animate_scalar(Some(node), PropertyKind::Opacity, cur_op, 0.0, curve, 0.0);
    let h_sx = window.animate_scalar(
        Some(node),
        PropertyKind::ScaleX,
        cur_sx,
        PANE_EXIT_SCALE_TO,
        curve,
        0.0,
    );
    let h_sy = window.animate_scalar(
        Some(node),
        PropertyKind::ScaleY,
        cur_sy,
        PANE_EXIT_SCALE_TO,
        curve,
        0.0,
    );
    [h_op, h_sx, h_sy]
}

pub fn clear_pane_transition_motion(window: &mut Window, node: NodeId) {
    let _ = window.clear_motion_property(node, PropertyKind::Opacity);
    let _ = window.clear_motion_property(node, PropertyKind::ScaleX);
    let _ = window.clear_motion_property(node, PropertyKind::ScaleY);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyCollapse {
    pub split_id: SplitId,
    pub collapsed_side: SplitSide,
    pub orientation: SplitOrientation,
}

#[derive(Clone, Copy)]
struct SubtreeFlags {
    has_live: bool,
    has_fading: bool,
}

pub fn find_ready_collapses(
    tree: &SplitTree,
    is_live: &impl Fn(&PaneId) -> bool,
    is_fading_out: &impl Fn(&PaneId) -> bool,
    is_collapsing_side: &impl Fn(SplitId, SplitSide) -> bool,
) -> Vec<ReadyCollapse> {
    fn walk(
        node: &SplitNode,
        is_live: &impl Fn(&PaneId) -> bool,
        is_fading_out: &impl Fn(&PaneId) -> bool,
        is_collapsing_side: &impl Fn(SplitId, SplitSide) -> bool,
        out: &mut Vec<ReadyCollapse>,
    ) -> SubtreeFlags {
        match node {
            SplitNode::Leaf { pane_id } => SubtreeFlags {
                has_live: is_live(pane_id),
                has_fading: is_fading_out(pane_id),
            },
            SplitNode::Split {
                id,
                orientation,
                head,
                tail,
                ..
            } => {
                let h = walk(head, is_live, is_fading_out, is_collapsing_side, out);
                let t = walk(tail, is_live, is_fading_out, is_collapsing_side, out);
                if h.has_live && !t.has_live && !t.has_fading {
                    if !is_collapsing_side(*id, SplitSide::Tail) {
                        out.push(ReadyCollapse {
                            split_id: *id,
                            collapsed_side: SplitSide::Tail,
                            orientation: *orientation,
                        });
                    }
                } else if t.has_live
                    && !h.has_live
                    && !h.has_fading
                    && !is_collapsing_side(*id, SplitSide::Head)
                {
                    out.push(ReadyCollapse {
                        split_id: *id,
                        collapsed_side: SplitSide::Head,
                        orientation: *orientation,
                    });
                }
                SubtreeFlags {
                    has_live: h.has_live || t.has_live,
                    has_fading: h.has_fading || t.has_fading,
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(
        tree.root(),
        is_live,
        is_fading_out,
        is_collapsing_side,
        &mut out,
    );
    out
}
