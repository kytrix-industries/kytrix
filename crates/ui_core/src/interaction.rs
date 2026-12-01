pub mod animation;
pub mod drag;
pub mod focus;
pub mod scroll;
pub mod style;
pub(crate) mod target;
pub mod virtual_list;

use std::time::{Duration, Instant};

use crate::{
    app::App,
    event::{Action, ActionSource, Modifiers, PointerButton},
    layout::hit_test::HitResult,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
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

    pub(crate) fn states(self) -> impl Iterator<Item = InteractionState> {
        InteractionState::ALL
            .into_iter()
            .filter(move |state| self.contains(*state))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PressRecord {
    pub node: Option<NodeId>,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationSpec {
    pub duration: Duration,
    pub easing: Easing,
}

impl AnimationSpec {
    #[must_use]
    pub fn short() -> Self {
        Self {
            duration: Duration::from_millis(120),
            easing: Easing::EaseOutCubic,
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
    Scale(LogicalPoint),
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
            Self::Scale(point) => {
                if point.x.value().is_finite() && point.y.value().is_finite() {
                    if point.x == point.y {
                        if point.x.value() >= 0.0 {
                            Ok(self)
                        } else {
                            Err(invalid(smol_str::SmolStr::new_static(
                                "scale must be non-negative",
                            )))
                        }
                    } else {
                        Err(invalid(smol_str::SmolStr::new_static(
                            "scale must be uniform on both axes",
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
    node: NodeId,
    hit: Option<HitResult>,
    modifiers: Modifiers,
    source: ActionSource,
}

impl<'a> ActionCtx<'a> {
    pub(crate) fn new(
        app: &'a mut App,
        window: WindowId,
        node: NodeId,
        hit: Option<HitResult>,
        modifiers: Modifiers,
        source: ActionSource,
    ) -> Self {
        Self {
            app,
            window,
            node,
            hit,
            modifiers,
            source,
        }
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
    pub drag: Option<Action>,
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
            drag: None,
            focus_delegate: None,
            scope: None,
            scroll: None,
            scroll_proxy: None,
            virtual_list: None,
            hit_focus_skip: crate::node::tree::HitFocusSkip::None,
        }
    }
}

impl std::fmt::Debug for NodeInteraction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeInteraction")
            .field("action", &self.action)
            .field("drag", &self.drag)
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
