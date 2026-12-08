#[cfg(test)]
mod action_tests;
pub mod animation;
pub mod drag;
pub mod focus;
pub mod scroll;
pub mod style;
pub(crate) mod target;
pub mod virtual_list;

use std::time::{Duration, Instant};

use smallvec::SmallVec;

use crate::{
    app::App,
    event::{Action, ActionHandler, ActionSource, Modifiers, PointerButton},
    layout::hit_test::HitResult,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, Vec2, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{color::Color, style::Cursor},
    window::WindowId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InteractionState {
    Focus,
    Hover,
    Press,
}

impl InteractionState {
    pub(crate) const ALL: [Self; 3] = [Self::Focus, Self::Hover, Self::Press];

    const fn bit(self) -> u8 {
        match self {
            Self::Focus => 1,
            Self::Hover => 2,
            Self::Press => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InteractionSubscription(u8);

impl InteractionSubscription {
    pub(crate) const EMPTY: Self = Self(0);

    pub(crate) fn new(reads_focus: bool, reads_hover: bool, reads_pressed: bool) -> Self {
        Self(
            (if reads_focus {
                InteractionState::Focus.bit()
            } else {
                0
            }) | (if reads_hover {
                InteractionState::Hover.bit()
            } else {
                0
            }) | (if reads_pressed {
                InteractionState::Press.bit()
            } else {
                0
            }),
        )
    }

    pub(crate) fn contains(self, state: InteractionState) -> bool {
        self.0 & state.bit() != 0
    }

    pub(crate) fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) fn states(self) -> impl Iterator<Item = InteractionState> {
        InteractionState::ALL
            .into_iter()
            .filter(move |state| self.contains(*state))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PressRecord {
    pub node: Option<NodeId>,
    pub path: SmallVec<[NodeId; 8]>,
    pub position: LogicalPoint,
    pub button: PointerButton,
    pub at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DragSession {
    pub node: NodeId,
    pub action: Action,
    pub origin: LogicalPoint,
    pub current: LogicalPoint,
    pub phase: DragPhase,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingDrag {
    pub node: NodeId,
    pub action: Action,
    pub origin: LogicalPoint,
}

impl DragSession {
    #[must_use]
    pub fn delta(&self) -> LogicalPoint {
        LogicalPoint::new(
            self.current.x - self.origin.x,
            self.current.y - self.origin.y,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPhase {
    Start,
    Move,
    End,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragInfo {
    pub origin: LogicalPoint,
    pub current: LogicalPoint,
    pub delta: LogicalPoint,
    pub phase: DragPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DragState {
    window: WindowId,
    node: NodeId,
}

impl DragState {
    pub(crate) fn new(window: WindowId, node: NodeId) -> Self {
        Self { window, node }
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    #[must_use]
    pub fn node(&self) -> NodeId {
        self.node
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PointerState {
    pub hovered: Option<NodeId>,
    pub cursor: Cursor,
    pub press: Option<PressRecord>,
    pub pending_drag: Option<PendingDrag>,
    pub drag: Option<DragSession>,
    pub capture: Option<NodeId>,
    pub last_hit: Option<HitResult>,
    pub modifiers: Modifiers,
    pub text_edit: Option<crate::text_edit::TextPointerPress>,
    pub suppress_release: bool,
    pub scroll_session: Option<scroll::ScrollSession>,
}

impl PointerState {
    pub(crate) fn new() -> Self {
        Self {
            hovered: None,
            cursor: Cursor::Default,
            press: None,
            pending_drag: None,
            drag: None,
            capture: None,
            last_hit: None,
            modifiers: Modifiers::empty(),
            text_edit: None,
            suppress_release: false,
            scroll_session: None,
        }
    }

    pub(crate) fn end_drag(&mut self) -> Option<DragSession> {
        self.capture = None;
        self.pending_drag = None;
        self.drag.take()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxes {
    Vertical,
    Horizontal,
    Both,
}

impl ScrollAxes {
    #[must_use]
    pub const fn vertical(self) -> bool {
        matches!(self, Self::Vertical | Self::Both)
    }

    #[must_use]
    pub const fn horizontal(self) -> bool {
        matches!(self, Self::Horizontal | Self::Both)
    }

    #[must_use]
    pub(crate) const fn supports(self, axis: Self) -> bool {
        match axis {
            Self::Vertical => self.vertical(),
            Self::Horizontal => self.horizontal(),
            Self::Both => matches!(self, Self::Both),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollConfig {
    pub axes: ScrollAxes,
    pub line_height: LogicalPx,
}

impl Default for ScrollConfig {
    fn default() -> Self {
        Self {
            axes: ScrollAxes::Vertical,
            line_height: px(48.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScrollHandle {
    window: WindowId,
    node: NodeId,
}

impl ScrollHandle {
    pub(crate) fn new(window: WindowId, node: NodeId) -> Self {
        Self { window, node }
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    #[must_use]
    pub fn node(&self) -> NodeId {
        self.node
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollState {
    pub offset: LogicalPoint,
    pub content: LogicalSize,
    pub viewport: LogicalSize,
    pub axes: ScrollAxes,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollSlot {
    pub offset: LogicalPoint,
    pub content: LogicalSize,
    pub axes: ScrollAxes,
    pub line_height: LogicalPx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VirtualList {
    window: WindowId,
    node: NodeId,
}

impl VirtualList {
    pub(crate) fn new(window: WindowId, node: NodeId) -> Self {
        Self { window, node }
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    #[must_use]
    pub fn node(&self) -> NodeId {
        self.node
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualListConfig {
    pub extent: LogicalPx,
    pub extents: Option<Box<[LogicalPx]>>,
    pub overscan: usize,
    pub content_width: Option<LogicalPx>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemAlign {
    Start,
    Center,
    End,
    Nearest,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualListState {
    pub count: usize,
    pub first: usize,
    pub last: usize,
    pub mounted: usize,
    pub offset: LogicalPoint,
    pub viewport: LogicalSize,
}

pub(crate) struct VirtualSlot {
    pub extent: LogicalPx,
    pub extents: Option<Box<[LogicalPx]>>,
    prefix: Vec<LogicalPx>,
    pub overscan: usize,
    pub count: usize,
    pub content_width: Option<LogicalPx>,
    pub builder: Option<Box<dyn FnMut(usize) -> NodeBuilder>>,
    pub mounted: Vec<(usize, NodeId)>,
}

impl VirtualSlot {
    pub(crate) fn new(extent: LogicalPx, overscan: usize) -> Self {
        Self {
            extent,
            extents: None,
            prefix: Vec::new(),
            overscan,
            count: 0,
            content_width: None,
            builder: None,
            mounted: Vec::new(),
        }
    }

    pub(crate) fn set_extents(&mut self, extents: Box<[LogicalPx]>) {
        self.prefix.clear();
        self.prefix.reserve(extents.len() + 1);
        self.prefix.push(LogicalPx::ZERO);
        let mut total = LogicalPx::ZERO;
        for &height in &extents {
            total += height;
            self.prefix.push(total);
        }
        self.extents = Some(extents);
    }

    pub(crate) fn clear_extents(&mut self) {
        self.extents = None;
        self.prefix.clear();
    }

    pub(crate) fn active_extents(&self) -> Option<&[LogicalPx]> {
        self.extents
            .as_deref()
            .filter(|extents| extents.len() == self.count)
    }

    pub(crate) fn prefix(&self) -> &[LogicalPx] {
        &self.prefix
    }
}

impl std::fmt::Debug for VirtualSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualSlot")
            .field("extent", &self.extent)
            .field("extents", &self.extents.as_deref().map(<[LogicalPx]>::len))
            .field("prefix", &self.prefix.len())
            .field("overscan", &self.overscan)
            .field("count", &self.count)
            .field("content_width", &self.content_width)
            .field("builder", &self.builder.as_ref().map(|_| "<closure>"))
            .field("mounted", &self.mounted)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationId {
    window: WindowId,
    generation: u32,
}

impl AnimationId {
    pub(crate) fn new(window: WindowId, generation: u32) -> Self {
        Self { window, generation }
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Easing {
    Linear,
    EaseOutCubic,
}

impl Easing {
    #[must_use]
    pub fn sample(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if t >= 1.0 {
            return 1.0;
        }
        match self {
            Self::Linear => t,
            Self::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
        }
    }
}

const SPRING_CRITICAL_TOLERANCE: f32 = 1e-4;

const SPRING_SETTLE_EPSILON: f64 = 1e-3;

const SPRING_MIN_DURATION: Duration = Duration::from_millis(16);

const SPRING_MAX_DURATION: Duration = Duration::from_millis(2000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpringKind {
    UnderDamped,
    CriticallyDamped,
    OverDamped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    stiffness: f32,
    damping: f32,
    mass: f32,
}

impl Spring {
    pub fn new(stiffness: f32, damping: f32, mass: f32) -> Result<Self, crate::error::EngineError> {
        let invalid = |detail| crate::error::EngineError::AnimationSpringInvalid { detail };
        if !stiffness.is_finite() || stiffness <= 0.0 {
            return Err(invalid(smol_str::SmolStr::new_static(
                "spring stiffness must be finite and greater than zero",
            )));
        }
        if !damping.is_finite() || damping < 0.0 {
            return Err(invalid(smol_str::SmolStr::new_static(
                "spring damping must be finite and non-negative",
            )));
        }
        if !mass.is_finite() || mass <= 0.0 {
            return Err(invalid(smol_str::SmolStr::new_static(
                "spring mass must be finite and greater than zero",
            )));
        }
        Ok(Self {
            stiffness,
            damping,
            mass,
        })
    }

    #[must_use]
    pub const fn stiffness(self) -> f32 {
        self.stiffness
    }

    #[must_use]
    pub const fn damping(self) -> f32 {
        self.damping
    }

    #[must_use]
    pub const fn mass(self) -> f32 {
        self.mass
    }

    #[must_use]
    pub(crate) fn curve(self) -> SpringCurve {
        let omega = (self.stiffness / self.mass).sqrt();
        let zeta = self.damping / (2.0 * (self.stiffness * self.mass).sqrt());
        if (zeta - 1.0).abs() <= SPRING_CRITICAL_TOLERANCE {
            return SpringCurve {
                kind: SpringKind::CriticallyDamped,
                a: omega,
                b: 0.0,
                c: 0.0,
                d: 0.0,
            };
        }
        if zeta < 1.0 {
            let sigma = zeta * omega;
            let omega_d = omega * (1.0 - zeta * zeta).max(0.0).sqrt();
            return SpringCurve {
                kind: SpringKind::UnderDamped,
                a: sigma,
                b: omega_d,
                c: sigma / omega_d,
                d: 0.0,
            };
        }
        let root = (zeta * zeta - 1.0).sqrt();
        let slow = omega * (root - zeta);
        let fast = omega * (-root - zeta);
        let span = fast - slow;
        SpringCurve {
            kind: SpringKind::OverDamped,
            a: fast / span,
            b: slow,
            c: -slow / span,
            d: fast,
        }
    }

    #[must_use]
    pub fn settle_duration(self) -> Duration {
        self.curve().settle_duration()
    }
}

impl Default for Spring {
    fn default() -> Self {
        Self {
            stiffness: 220.0,
            damping: 26.0,
            mass: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpringCurve {
    pub kind: SpringKind,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
}

impl SpringCurve {
    #[must_use]
    pub(crate) fn sample_seconds(self, seconds: f32) -> f32 {
        match self.kind {
            SpringKind::UnderDamped => {
                let phase = self.b * seconds;
                1.0 - (-self.a * seconds).exp() * (phase.cos() + self.c * phase.sin())
            }
            SpringKind::CriticallyDamped => {
                let unit = self.a * seconds;
                1.0 - (-unit).exp() * (1.0 + unit)
            }
            SpringKind::OverDamped => {
                1.0 - (self.a * (self.b * seconds).exp() + self.c * (self.d * seconds).exp())
            }
        }
    }

    #[must_use]
    pub(crate) fn settle_duration(self) -> Duration {
        let epsilon = SPRING_SETTLE_EPSILON;
        let seconds = match self.kind {
            SpringKind::UnderDamped => {
                ((1.0 + f64::from(self.c) * f64::from(self.c)).sqrt() / epsilon).ln()
                    / f64::from(self.a)
            }
            SpringKind::CriticallyDamped => {
                let omega = f64::from(self.a);
                let mut low = 0.0f64;
                let mut high = 64.0f64;
                for _ in 0..64 {
                    let middle = 0.5 * (low + high);
                    if (-middle).exp() * (1.0 + middle) > epsilon {
                        low = middle;
                    } else {
                        high = middle;
                    }
                }
                high / omega
            }
            SpringKind::OverDamped => (1.0 / epsilon).ln() / -f64::from(self.b),
        };
        if !seconds.is_finite() || seconds <= 0.0 {
            return SPRING_MAX_DURATION;
        }
        Duration::from_secs_f64(seconds.clamp(
            SPRING_MIN_DURATION.as_secs_f64(),
            SPRING_MAX_DURATION.as_secs_f64(),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MotionCurve {
    Tween {
        duration: Duration,
        easing: Easing,
    },
    LoopTween {
        duration: Duration,
    },
    Spring {
        duration: Duration,
        spring: SpringCurve,
    },
}

impl MotionCurve {
    #[must_use]
    pub(crate) const fn duration(self) -> Duration {
        match self {
            Self::Tween { duration, .. }
            | Self::LoopTween { duration }
            | Self::Spring { duration, .. } => duration,
        }
    }

    #[must_use]
    pub(crate) const fn is_loop(self) -> bool {
        matches!(self, Self::LoopTween { .. })
    }

    #[must_use]
    pub(crate) fn sample(self, elapsed: Duration) -> f32 {
        match self {
            Self::Tween { duration, easing } => {
                easing.sample(crate::interaction::animation::progress(elapsed, duration))
            }
            Self::LoopTween { duration } => {
                if duration.is_zero() {
                    return 0.0;
                }
                let period = duration.as_secs_f64();
                (elapsed.as_secs_f64() / period).fract() as f32
            }
            Self::Spring { duration, spring } => {
                if elapsed.is_zero() {
                    return 0.0;
                }
                if elapsed >= duration {
                    return 1.0;
                }
                spring.sample_seconds(crate::interaction::animation::seconds(elapsed.as_nanos()))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationSpec {
    Tween { duration: Duration, easing: Easing },
    TweenLoop { duration: Duration },
    Spring { spring: Spring },
}

impl AnimationSpec {
    #[must_use]
    pub const fn short() -> Self {
        Self::Tween {
            duration: Duration::from_millis(120),
            easing: Easing::EaseOutCubic,
        }
    }

    #[must_use]
    pub const fn tween(duration: Duration, easing: Easing) -> Self {
        Self::Tween { duration, easing }
    }

    #[must_use]
    pub const fn loop_tween(duration: Duration) -> Self {
        Self::TweenLoop { duration }
    }

    #[must_use]
    pub const fn spring(spring: Spring) -> Self {
        Self::Spring { spring }
    }

    #[must_use]
    pub fn duration(self) -> Duration {
        match self {
            Self::Tween { duration, .. } | Self::TweenLoop { duration } => duration,
            Self::Spring { spring } => spring.settle_duration(),
        }
    }

    #[must_use]
    pub(crate) fn curve(self) -> MotionCurve {
        match self {
            Self::Tween { duration, easing } => MotionCurve::Tween { duration, easing },
            Self::TweenLoop { duration } => MotionCurve::LoopTween { duration },
            Self::Spring { spring } => MotionCurve::Spring {
                duration: spring.settle_duration(),
                spring: spring.curve(),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub enum AnimatedValue {
    Scalar {
        target: crate::node::signal::Transient<f32>,
        to: f32,
    },
    Color {
        target: crate::node::signal::Transient<Color>,
        to: Color,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationTarget {
    Opacity(f32),
    Translate(LogicalPoint),
    Scale(Vec2),
    Rotate(f32),
    Fill(Color),
    Clip(LogicalRect),
    Width(LogicalPx),
    Height(LogicalPx),
    Padding(LogicalPx),
    Gap(LogicalPx),
}

impl AnimationTarget {
    #[must_use]
    pub fn scale(uniform: f32) -> Self {
        Self::Scale(Vec2::splat(uniform))
    }

    #[must_use]
    pub fn is_layout(self) -> bool {
        matches!(
            self,
            Self::Width(_) | Self::Height(_) | Self::Padding(_) | Self::Gap(_)
        )
    }

    pub(crate) fn validate(
        self,
        node: crate::node::id::NodeId,
    ) -> Result<Self, crate::error::EngineError> {
        let invalid = |detail: smol_str::SmolStr| {
            crate::error::EngineError::AnimationTargetInvalid { node, detail }
        };
        match self {
            Self::Opacity(value) => {
                if value.is_finite() && (0.0..=1.0).contains(&value) {
                    Ok(self)
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "opacity must be finite and within 0..=1",
                    )))
                }
            }
            Self::Translate(point) => {
                if point.x.value().is_finite() && point.y.value().is_finite() {
                    Ok(self)
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "transform components must be finite",
                    )))
                }
            }
            Self::Scale(scale) => {
                if scale.is_finite() {
                    if scale.x >= 0.0 && scale.y >= 0.0 {
                        Ok(self)
                    } else {
                        Err(invalid(smol_str::SmolStr::new_static(
                            "scale must be non-negative",
                        )))
                    }
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "transform components must be finite",
                    )))
                }
            }
            Self::Rotate(radians) => {
                if radians.is_finite() {
                    Ok(self)
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "rotation must be finite",
                    )))
                }
            }
            Self::Fill(color) => {
                if color.is_finite() {
                    Ok(self)
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "fill color components must be finite",
                    )))
                }
            }
            Self::Clip(rect) => {
                if rect.origin.x.value().is_finite()
                    && rect.origin.y.value().is_finite()
                    && rect.size.width.value().is_finite()
                    && rect.size.height.value().is_finite()
                {
                    Ok(self)
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "clip rectangle must be finite",
                    )))
                }
            }
            Self::Width(value) | Self::Height(value) | Self::Padding(value) | Self::Gap(value) => {
                if value.value().is_finite() && value.value() >= 0.0 {
                    Ok(self)
                } else {
                    Err(invalid(smol_str::SmolStr::new_static(
                        "layout lengths must be finite and non-negative",
                    )))
                }
            }
        }
    }

    pub(crate) fn property(self) -> u8 {
        match self {
            Self::Opacity(_) => 0,
            Self::Translate(_) => 1,
            Self::Scale(_) => 2,
            Self::Rotate(_) => 3,
            Self::Fill(_) => 4,
            Self::Clip(_) => 5,
            Self::Width(_) => 6,
            Self::Height(_) => 7,
            Self::Padding(_) => 8,
            Self::Gap(_) => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputThresholds {
    pub double_click_time: Duration,
    pub double_click_distance: f32,
    pub drag_distance: f32,
}

impl Default for InputThresholds {
    fn default() -> Self {
        Self::platform_default()
    }
}

impl InputThresholds {
    #[must_use]
    pub const fn platform_default() -> Self {
        #[cfg(windows)]
        {
            Self {
                double_click_time: Duration::from_millis(500),
                double_click_distance: 4.0,
                drag_distance: 4.0,
            }
        }
        #[cfg(target_os = "macos")]
        {
            Self {
                double_click_time: Duration::from_millis(500),
                double_click_distance: 4.0,
                drag_distance: 4.0,
            }
        }
        #[cfg(target_os = "linux")]
        {
            Self {
                double_click_time: Duration::from_millis(400),
                double_click_distance: 4.0,
                drag_distance: 4.0,
            }
        }
    }
}

pub struct ActionCtx<'a> {
    app: &'a mut App,
    window: WindowId,
    target: NodeId,
    node: NodeId,
    hit: Option<HitResult>,
    modifiers: Modifiers,
    source: ActionSource,
    propagation_stopped: bool,
}

impl<'a> ActionCtx<'a> {
    pub(crate) fn new(
        app: &'a mut App,
        window: WindowId,
        target: NodeId,
        node: NodeId,
        hit: Option<HitResult>,
        modifiers: Modifiers,
        source: ActionSource,
    ) -> Self {
        Self {
            app,
            window,
            target,
            node,
            hit,
            modifiers,
            source,
            propagation_stopped: false,
        }
    }

    pub fn stop_propagation(&mut self) {
        self.propagation_stopped = true;
    }

    #[must_use]
    pub(crate) fn propagation_stopped(&self) -> bool {
        self.propagation_stopped
    }

    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    #[must_use]
    pub fn node(&self) -> NodeId {
        self.node
    }

    #[must_use]
    pub fn target(&self) -> NodeId {
        self.target
    }

    #[must_use]
    pub fn hit(&self) -> Option<HitResult> {
        self.hit
    }

    #[must_use]
    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    #[must_use]
    pub fn source(&self) -> ActionSource {
        self.source
    }

    pub fn read<T: 'static>(
        &self,
        signal: &crate::node::signal::Signal<T>,
    ) -> crate::node::signal::SignalRef<T> {
        self.app.read(signal)
    }

    pub fn write<T: Clone + PartialEq + 'static>(
        &mut self,
        signal: &crate::node::signal::Signal<T>,
        value: T,
    ) -> bool {
        self.app.write(signal, value)
    }

    pub fn update<T: 'static>(
        &mut self,
        signal: &crate::node::signal::Signal<T>,
        update: impl FnOnce(&mut T),
    ) -> bool {
        self.app.update(signal, update)
    }

    pub fn app_mut(&mut self) -> &mut App {
        self.app
    }
}

pub(crate) struct NodeInteraction {
    pub action: Option<Action>,
    pub secondary: Option<Action>,
    pub drag: Option<Action>,
    pub handlers: SmallVec<[(Action, ActionHandler); 2]>,
    pub focus_delegate: Option<crate::focus::behavior::FocusDelegate>,
    pub scope: Option<crate::focus::scope::ScopeState>,
    pub scroll: Option<ScrollSlot>,
    pub scroll_proxy: Option<NodeId>,
    pub virtual_list: Option<VirtualSlot>,
    pub hit_focus_skip: crate::node::tree::HitFocusSkip,
}

impl NodeInteraction {
    pub(crate) fn new() -> Self {
        Self {
            action: None,
            secondary: None,
            drag: None,
            handlers: SmallVec::new(),
            focus_delegate: None,
            scope: None,
            scroll: None,
            scroll_proxy: None,
            virtual_list: None,
            hit_focus_skip: crate::node::tree::HitFocusSkip::None,
        }
    }

    pub(crate) fn take_handler(&mut self, action: &Action) -> Option<ActionHandler> {
        let index = self
            .handlers
            .iter()
            .position(|(existing, _)| existing == action)?;
        Some(self.handlers.remove(index).1)
    }

    pub(crate) fn restore_handler(&mut self, action: Action, handler: ActionHandler) {
        if !self
            .handlers
            .iter()
            .any(|(existing, _)| *existing == action)
        {
            self.handlers.push((action, handler));
        }
    }

    pub(crate) fn set_handler(&mut self, action: Action, handler: ActionHandler) {
        if let Some(slot) = self
            .handlers
            .iter_mut()
            .find(|(existing, _)| *existing == action)
        {
            slot.1 = handler;
        } else {
            self.handlers.push((action, handler));
        }
    }

    pub(crate) fn clear_handler(&mut self, action: &Action) -> bool {
        let Some(index) = self
            .handlers
            .iter()
            .position(|(existing, _)| existing == action)
        else {
            return false;
        };
        let _ = self.handlers.remove(index);
        true
    }

    #[cfg(any(target_os = "macos", test, feature = "test-support"))]
    pub(crate) fn has_handler(&self, action: &Action) -> bool {
        self.handlers.iter().any(|(existing, _)| existing == action)
    }
}

pub(crate) fn press_path(
    tree: &crate::node::tree::NodeTree,
    node: NodeId,
) -> SmallVec<[NodeId; 8]> {
    let mut path = SmallVec::new();
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        path.push(current);
        cursor = tree.parent(current);
    }
    path
}

pub(crate) fn common_ancestor(
    tree: &crate::node::tree::NodeTree,
    press_path: &[NodeId],
    release: NodeId,
) -> Option<NodeId> {
    let mut cursor = Some(release);
    while let Some(current) = cursor {
        if press_path.contains(&current) {
            return Some(current);
        }
        cursor = tree.parent(current);
    }
    None
}

impl std::fmt::Debug for NodeInteraction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeInteraction")
            .field("action", &self.action)
            .field("drag", &self.drag)
            .field(
                "handlers",
                &self
                    .handlers
                    .iter()
                    .map(|(action, _)| action)
                    .collect::<Vec<_>>(),
            )
            .field("focus_delegate", &self.focus_delegate)
            .field("scope", &self.scope)
            .field("scroll", &self.scroll)
            .field("scroll_proxy", &self.scroll_proxy)
            .field("virtual_list", &self.virtual_list)
            .field("hit_focus_skip", &self.hit_focus_skip)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{Easing, InputThresholds, ScrollAxes, ScrollConfig, ScrollSlot};
    use crate::math::{LogicalPoint, px};

    #[test]
    fn easing_is_monotonic_and_exact_at_the_end() {
        let mut last = -1.0;
        for step in 0..=10 {
            let value = Easing::EaseOutCubic.sample(step as f32 / 10.0);
            assert!(value >= last, "缓动必须单调");
            assert!((0.0..=1.0).contains(&value));
            last = value;
        }
        assert_eq!(Easing::EaseOutCubic.sample(1.0), 1.0);
        assert_eq!(Easing::Linear.sample(0.5), 0.5);
    }

    #[test]
    fn thresholds_default_matches_the_platform_defaults() {
        let thresholds = InputThresholds::default();
        let platform = InputThresholds::platform_default();

        assert_eq!(thresholds, platform);
        assert_eq!(thresholds.double_click_distance, 4.0);
        assert_eq!(thresholds.drag_distance, 4.0);
        assert!(
            matches!(thresholds.double_click_time.as_millis(), 400 | 500),
            "双击窗口必须是平台缺省之一（实际 {:?}）",
            thresholds.double_click_time
        );
    }

    #[test]
    fn scroll_config_defaults_to_vertical() {
        let config = ScrollConfig::default();
        let slot = ScrollSlot {
            offset: LogicalPoint::ZERO,
            content: crate::math::LogicalSize::new(px(100.0), px(200.0)),
            axes: config.axes,
            line_height: config.line_height,
        };

        assert_eq!(config.axes, ScrollAxes::Vertical);
        assert_eq!(config.line_height, px(48.0));
        assert_eq!(slot.offset, LogicalPoint::ZERO);
    }

    #[test]
    fn scroll_axes_report_their_enabled_directions() {
        assert!(ScrollAxes::Vertical.vertical());
        assert!(!ScrollAxes::Vertical.horizontal());
        assert!(!ScrollAxes::Horizontal.vertical());
        assert!(ScrollAxes::Horizontal.horizontal());
        assert!(ScrollAxes::Both.vertical());
        assert!(ScrollAxes::Both.horizontal());
    }
}

#[cfg(test)]
mod spring_tests {
    use std::time::Duration;

    use super::{AnimationSpec, Easing, MotionCurve, Spring, SpringKind};
    use crate::error::EngineError;

    fn spring(stiffness: f32, damping: f32, mass: f32) -> Spring {
        Spring::new(stiffness, damping, mass).expect("合法 spring 参数")
    }

    fn curve(spring: Spring) -> MotionCurve {
        AnimationSpec::spring(spring).curve()
    }

    fn sampled(curve: MotionCurve, seconds: f64) -> f32 {
        curve.sample(Duration::from_secs_f64(seconds))
    }

    #[test]
    fn spring_parameters_reject_non_physical_values() {
        for (stiffness, damping, mass) in [
            (0.0, 10.0, 1.0),
            (-1.0, 10.0, 1.0),
            (f32::NAN, 10.0, 1.0),
            (f32::INFINITY, 10.0, 1.0),
            (100.0, -1.0, 1.0),
            (100.0, f32::NAN, 1.0),
            (100.0, 10.0, 0.0),
            (100.0, 10.0, -2.0),
            (100.0, 10.0, f32::NAN),
        ] {
            let error =
                Spring::new(stiffness, damping, mass).expect_err("非法 spring 参数必须拒绝");
            assert!(
                matches!(error, EngineError::AnimationSpringInvalid { .. }),
                "{stiffness}/{damping}/{mass} -> {error}"
            );
        }
        let valid = Spring::new(220.0, 26.0, 1.0).expect("默认参数合法");
        assert_eq!(valid.stiffness(), 220.0);
        assert_eq!(valid.damping(), 26.0);
        assert_eq!(valid.mass(), 1.0);
    }

    #[test]
    fn damping_ratio_selects_the_analytic_regime() {
        assert_eq!(
            spring(220.0, 26.0, 1.0).curve().kind,
            SpringKind::UnderDamped,
            "ζ≈0.876 ⇒ 欠阻尼"
        );
        let critical = spring(100.0, 20.0, 1.0);
        assert_eq!(
            critical.curve().kind,
            SpringKind::CriticallyDamped,
            "damping = 2√(km) ⇒ 临界阻尼"
        );
        assert_eq!(
            spring(100.0, 40.0, 1.0).curve().kind,
            SpringKind::OverDamped,
            "ζ=2 ⇒ 过阻尼"
        );
    }

    #[test]
    fn an_underdamped_spring_overshoots_then_returns_to_the_target() {
        let spring = spring(220.0, 26.0, 1.0);
        let curve = curve(spring);
        let MotionCurve::Spring {
            spring: coefficients,
            ..
        } = curve
        else {
            panic!("spring 规格必须求值为 spring 曲线");
        };
        let peak = std::f64::consts::PI / f64::from(coefficients.b);
        assert!(
            sampled(curve, peak) > 1.0,
            "欠阻尼必须在 π/ωd 越过目标：{}",
            sampled(curve, peak)
        );
        assert_eq!(sampled(curve, 0.0), 0.0, "零初速从 0 起步");
        assert_eq!(
            curve.sample(spring.settle_duration()),
            1.0,
            "settle 点必须精确落在终值"
        );
        assert_eq!(
            curve.sample(spring.settle_duration() + Duration::from_secs(5)),
            1.0,
            "结束后钉在终值"
        );
    }

    #[test]
    fn a_critically_damped_spring_never_overshoots_and_is_monotonic() {
        let spring = spring(100.0, 20.0, 1.0);
        let curve = curve(spring);
        let settle = spring.settle_duration().as_secs_f64();
        let mut previous = 0.0f32;
        for step in 0..=64 {
            let value = sampled(curve, settle * f64::from(step) / 64.0);
            assert!(value <= 1.0 + 1e-6, "临界阻尼不得越过目标：{value}");
            assert!(
                value + 1e-6 >= previous,
                "临界阻尼必须单调不减：{previous} -> {value}"
            );
            previous = value;
        }
    }

    #[test]
    fn an_overdamped_spring_never_overshoots_and_is_slower_than_the_critical_one() {
        let overdamped = spring(100.0, 40.0, 1.0);
        let critical = spring(100.0, 20.0, 1.0);
        let over_curve = curve(overdamped);
        let settle = overdamped.settle_duration().as_secs_f64();
        let mut previous = 0.0f32;
        for step in 0..=64 {
            let value = sampled(over_curve, settle * f64::from(step) / 64.0);
            assert!(value <= 1.0 + 1e-6, "过阻尼不得越过目标：{value}");
            assert!(
                value + 1e-6 >= previous,
                "过阻尼必须单调不减：{previous} -> {value}"
            );
            previous = value;
        }
        assert!(
            sampled(over_curve, settle / 2.0) < sampled(curve(critical), settle / 2.0),
            "同一时刻过阻尼必须落后临界阻尼"
        );
    }

    #[test]
    fn the_settle_duration_is_clamped_to_the_supported_window() {
        let soft = spring(1.0, 1.0, 1.0);
        assert_eq!(
            soft.settle_duration(),
            Duration::from_millis(2000),
            "过软的 spring 必须夹到上限（否则动画永不收敛）"
        );
        let stiff = spring(1_000_000.0, 2000.0, 1.0);
        assert_eq!(
            stiff.settle_duration(),
            Duration::from_millis(16),
            "过硬的 spring 必须夹到下限（否则一帧内结束）"
        );
        assert_eq!(
            AnimationSpec::spring(soft).duration(),
            soft.settle_duration(),
            "spring spec 的时长就是 settle clamp"
        );
    }

    #[test]
    fn spring_and_tween_specs_stay_distinct_and_copyable() {
        let spring_spec = AnimationSpec::spring(spring(220.0, 26.0, 1.0));
        assert!(matches!(spring_spec, AnimationSpec::Spring { .. }));
        assert!(matches!(spring_spec.curve(), MotionCurve::Spring { .. }));
        let tween = AnimationSpec::tween(Duration::from_millis(100), Easing::Linear);
        assert!(!matches!(tween, AnimationSpec::Spring { .. }));
        assert!(
            matches!(tween.curve(), MotionCurve::Tween { .. }),
            "既有 tween 必须仍是 tween 曲线"
        );
        assert_eq!(tween.duration(), Duration::from_millis(100));
    }

    #[test]
    fn a_loop_tween_wraps_each_period_and_is_always_linear() {
        let period = Duration::from_millis(400);
        let spec = AnimationSpec::loop_tween(period);
        let curve = spec.curve();
        assert!(curve.is_loop(), "loop spec 必须求值为循环曲线");
        assert_eq!(spec.duration(), period, "循环时长就是一个周期");
        assert_eq!(curve.sample(Duration::ZERO), 0.0);
        assert_eq!(curve.sample(period / 4), 0.25, "循环按周期相位取模");
        assert_eq!(curve.sample(period / 2), 0.5);
        assert!(
            (curve.sample(period - Duration::from_millis(1)) - 0.9975).abs() < 1.0e-3,
            "周期末尾逼近 1"
        );
        assert!(
            curve.sample(period) < 1.0e-3,
            "越过周期终点必须无缝回绕到起点"
        );
        assert!(
            (curve.sample(period + period / 4) - 0.25).abs() < 1.0e-4,
            "第二个周期的相位必须重复"
        );
    }
}
