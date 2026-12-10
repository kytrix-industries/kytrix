pub mod cascade;
pub mod computed;

use std::sync::{Arc, OnceLock};

pub use computed::{FontSlant, InheritValue, InheritedPatch, InheritedStyle};
use smol_str::SmolStr;
use taffy::{
    Rect as TaffyRect, Size,
    style::{
        AlignItems, AlignSelf, Dimension, Display, FlexDirection, FlexWrap, JustifyContent,
        LengthPercentage, LengthPercentageAuto, Overflow, Position,
    },
};

use crate::{
    color::Color,
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalPx, Vec2, px},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Text,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    ResizeEw,
    ResizeNs,
    ResizeNwse,
    ResizeNesw,
    Crosshair,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Clip {
    #[default]
    None,
    Bounds,
    Rounded(CornerRadii),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BorderStyle {
    pub width: LogicalPx,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShadowStyle {
    pub offset: LogicalPoint,
    pub blur: LogicalPx,
    pub spread: LogicalPx,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    Horizontal,
    Vertical,
    Radial,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStyle {
    pub kind: GradientKind,
    pub start: Color,
    pub end: Color,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FocusRingStyle {
    pub width: LogicalPx,
    pub offset: LogicalPx,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformStyle {
    pub translate: LogicalPoint,
    pub scale: Vec2,
    pub rotate_rad: f32,
    pub pivot_norm: Vec2,
}

impl Default for TransformStyle {
    fn default() -> Self {
        Self {
            translate: LogicalPoint::ZERO,
            scale: Vec2::ONE,
            rotate_rad: 0.0,
            pivot_norm: Vec2::new(0.5, 0.5),
        }
    }
}

impl TransformStyle {
    pub fn is_identity(self) -> bool {
        self.translate == LogicalPoint::ZERO && self.scale == Vec2::ONE && self.rotate_rad == 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RimLightStyle {
    pub top_highlight: Color,
    pub side_highlight: Color,
    pub bottom_hairline: Color,
    pub inner_top_sheen: Color,
    pub sheen_depth_px: f32,
}

impl RimLightStyle {
    pub const fn new(
        top_highlight: Color,
        side_highlight: Color,
        bottom_hairline: Color,
        inner_top_sheen: Color,
        sheen_depth_px: f32,
    ) -> Self {
        Self {
            top_highlight,
            side_highlight,
            bottom_hairline,
            inner_top_sheen,
            sheen_depth_px,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VisualStyle {
    pub background: Color,
    pub gradient: Option<GradientStyle>,
    pub border: BorderStyle,
    pub rim: Option<RimLightStyle>,
    pub corner_radius: CornerRadii,
    pub shadow: Option<ShadowStyle>,
    pub inner_shadow: Option<ShadowStyle>,
    pub backdrop_blur: LogicalPx,
    pub opacity: f32,
    pub transform: TransformStyle,
    pub focus_ring: Option<FocusRingStyle>,
}

impl Default for VisualStyle {
    fn default() -> Self {
        Self {
            background: Color::TRANSPARENT,
            gradient: None,
            border: BorderStyle::default(),
            rim: None,
            corner_radius: CornerRadii::ZERO,
            shadow: None,
            inner_shadow: None,
            backdrop_blur: LogicalPx::ZERO,
            opacity: 1.0,
            transform: TransformStyle::default(),
            focus_ring: None,
        }
    }
}

impl VisualStyle {
    pub fn default_arc() -> Arc<Self> {
        static DEFAULT: OnceLock<Arc<VisualStyle>> = OnceLock::new();
        Arc::clone(DEFAULT.get_or_init(|| Arc::new(Self::default())))
    }

    pub fn with_background(mut self, color: Color) -> Self {
        self.background = color;
        self
    }

    pub fn with_border(mut self, width: LogicalPx, color: Color) -> Self {
        self.border = BorderStyle { width, color };
        self
    }

    pub fn with_rim(mut self, rim: RimLightStyle) -> Self {
        self.rim = Some(rim);
        if self.border.width.value() <= 0.0 {
            self.border.width = px(1.0);
        }
        self.border.color = rim.bottom_hairline;
        self
    }

    pub fn with_backdrop_blur(mut self, blur: LogicalPx) -> Self {
        self.backdrop_blur = px(blur.value().max(0.0));
        self
    }

    pub fn with_radius(mut self, radius: LogicalPx) -> Self {
        self.corner_radius = CornerRadii::all(radius);
        self
    }

    pub fn with_radii(mut self, radii: CornerRadii) -> Self {
        self.corner_radius = radii;
        self
    }

    pub fn with_shadow(mut self, shadow: ShadowStyle) -> Self {
        self.shadow = Some(shadow);
        self
    }

    pub fn with_inner_shadow(mut self, shadow: ShadowStyle) -> Self {
        self.inner_shadow = Some(shadow);
        self
    }

    pub fn with_gradient(mut self, gradient: GradientStyle) -> Self {
        self.gradient = Some(gradient);
        self
    }

    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self
    }

    pub fn with_transform(mut self, transform: TransformStyle) -> Self {
        self.transform = transform;
        self
    }

    pub fn with_focus_ring(mut self, ring: FocusRingStyle) -> Self {
        self.focus_ring = Some(ring);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutStyle {
    pub taffy: taffy::Style<SmolStr>,
    pub clip: Clip,
}

unsafe impl Send for LayoutStyle {}
unsafe impl Sync for LayoutStyle {}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            taffy: taffy::Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                ..Default::default()
            },
            clip: Clip::None,
        }
    }
}

impl LayoutStyle {
    pub fn default_arc() -> Arc<Self> {
        static DEFAULT: OnceLock<Arc<LayoutStyle>> = OnceLock::new();
        Arc::clone(DEFAULT.get_or_init(|| Arc::new(Self::default())))
    }

    pub fn row(mut self) -> Self {
        self.taffy.flex_direction = FlexDirection::Row;
        self
    }

    pub fn column(mut self) -> Self {
        self.taffy.flex_direction = FlexDirection::Column;
        self
    }

    pub fn wrap(mut self) -> Self {
        self.taffy.flex_wrap = FlexWrap::Wrap;
        self
    }

    pub fn display(mut self, display: Display) -> Self {
        self.taffy.display = display;
        self
    }

    pub fn display_none(mut self) -> Self {
        self.taffy.display = Display::None;
        self
    }

    pub fn relative(mut self) -> Self {
        self.taffy.position = Position::Relative;
        self
    }

    pub fn absolute(mut self) -> Self {
        self.taffy.position = Position::Absolute;
        self
    }

    pub fn inset_xy(mut self, x: LogicalPx, y: LogicalPx) -> Self {
        self.taffy.inset.left = LengthPercentageAuto::length(x.value());
        self.taffy.inset.top = LengthPercentageAuto::length(y.value());
        self
    }

    pub fn inset_right_top(mut self, right: LogicalPx, top: LogicalPx) -> Self {
        self.taffy.inset.right = LengthPercentageAuto::length(right.value());
        self.taffy.inset.top = LengthPercentageAuto::length(top.value());
        self
    }

    pub fn inset_all(mut self, inset: LogicalPx) -> Self {
        let v = LengthPercentageAuto::length(inset.value());
        self.taffy.inset = TaffyRect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        };
        self
    }

    pub fn width(mut self, width: LogicalPx) -> Self {
        self.taffy.size.width = Dimension::length(width.value());
        self
    }

    pub fn height(mut self, height: LogicalPx) -> Self {
        self.taffy.size.height = Dimension::length(height.value());
        self
    }

    pub fn size(mut self, width: LogicalPx, height: LogicalPx) -> Self {
        self.taffy.size = Size {
            width: Dimension::length(width.value()),
            height: Dimension::length(height.value()),
        };
        self
    }

    pub fn width_percent(mut self, pct: f32) -> Self {
        self.taffy.size.width = Dimension::percent(pct);
        self
    }

    pub fn height_percent(mut self, pct: f32) -> Self {
        self.taffy.size.height = Dimension::percent(pct);
        self
    }

    pub fn fill(mut self) -> Self {
        self.taffy.size = Size {
            width: Dimension::percent(1.0),
            height: Dimension::percent(1.0),
        };
        self
    }

    pub fn min_size(mut self, width: LogicalPx, height: LogicalPx) -> Self {
        self.taffy.min_size = Size {
            width: LengthPercentageAuto::length(width.value()),
            height: LengthPercentageAuto::length(height.value()),
        };
        self
    }

    pub fn min_width(mut self, width: LogicalPx) -> Self {
        self.taffy.min_size.width = LengthPercentageAuto::length(width.value());
        self
    }

    pub fn min_height(mut self, height: LogicalPx) -> Self {
        self.taffy.min_size.height = LengthPercentageAuto::length(height.value());
        self
    }

    pub fn flex_basis(mut self, basis: LogicalPx) -> Self {
        self.taffy.flex_basis = Dimension::length(basis.value());
        self
    }

    pub fn display_flex(mut self) -> Self {
        self.taffy.display = Display::Flex;
        self
    }

    pub fn max_size(mut self, width: LogicalPx, height: LogicalPx) -> Self {
        self.taffy.max_size = Size {
            width: LengthPercentageAuto::length(width.value()),
            height: LengthPercentageAuto::length(height.value()),
        };
        self
    }

    pub fn aspect_ratio(mut self, ratio: f32) -> Self {
        self.taffy.aspect_ratio = (ratio.is_finite() && ratio > 0.0).then_some(ratio);
        self
    }

    pub fn flex_grow(mut self, value: f32) -> Self {
        self.taffy.flex_grow = value;
        self
    }

    pub fn flex_shrink(mut self, value: f32) -> Self {
        self.taffy.flex_shrink = value;
        self
    }

    pub fn gap(mut self, horizontal: LogicalPx, vertical: LogicalPx) -> Self {
        self.taffy.gap = Size {
            width: LengthPercentage::length(horizontal.value()),
            height: LengthPercentage::length(vertical.value()),
        };
        self
    }

    pub fn padding(mut self, edges: LogicalEdges) -> Self {
        self.taffy.padding = TaffyRect {
            left: LengthPercentage::length(edges.left.value()),
            right: LengthPercentage::length(edges.right.value()),
            top: LengthPercentage::length(edges.top.value()),
            bottom: LengthPercentage::length(edges.bottom.value()),
        };
        self
    }

    pub fn margin(mut self, edges: LogicalEdges) -> Self {
        self.taffy.margin = TaffyRect {
            left: LengthPercentageAuto::length(edges.left.value()),
            right: LengthPercentageAuto::length(edges.right.value()),
            top: LengthPercentageAuto::length(edges.top.value()),
            bottom: LengthPercentageAuto::length(edges.bottom.value()),
        };
        self
    }

    pub fn border_width(mut self, width: LogicalPx) -> Self {
        let v = LengthPercentage::length(width.value().max(0.0));
        self.taffy.border = TaffyRect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        };
        self
    }

    pub fn justify_content(mut self, value: JustifyContent) -> Self {
        self.taffy.justify_content = value;
        self
    }

    pub fn justify_center(mut self) -> Self {
        self.taffy.justify_content = JustifyContent::CENTER;
        self
    }

    pub fn justify_between(mut self) -> Self {
        self.taffy.justify_content = JustifyContent::SPACE_BETWEEN;
        self
    }

    pub fn justify_end(mut self) -> Self {
        self.taffy.justify_content = JustifyContent::FLEX_END;
        self
    }

    pub fn align_items(mut self, value: AlignItems) -> Self {
        self.taffy.align_items = value;
        self
    }

    pub fn align_center(mut self) -> Self {
        self.taffy.align_items = AlignItems::CENTER;
        self
    }

    pub fn align_self(mut self, value: AlignSelf) -> Self {
        self.taffy.align_self = Some(value);
        self
    }

    pub fn overflow_hidden(mut self) -> Self {
        self.taffy.overflow.x = Overflow::Hidden;
        self.taffy.overflow.y = Overflow::Hidden;
        if matches!(self.clip, Clip::None) {
            self.clip = Clip::Bounds;
        }
        self
    }

    pub fn overflow_scroll(mut self) -> Self {
        self.taffy.overflow.x = Overflow::Scroll;
        self.taffy.overflow.y = Overflow::Scroll;
        if matches!(self.clip, Clip::None) {
            self.clip = Clip::Bounds;
        }
        self
    }

    pub fn clip(mut self, clip: Clip) -> Self {
        self.clip = clip;
        self
    }

    pub fn is_relayout_boundary(&self) -> bool {
        if self.taffy.display == Display::None {
            return false;
        }
        let fixed_w = self.taffy.size.width.into_option().is_some();
        let fixed_h = self.taffy.size.height.into_option().is_some();
        let constrained = matches!(
            self.taffy.overflow.x,
            Overflow::Hidden | Overflow::Scroll | Overflow::Clip
        ) && matches!(
            self.taffy.overflow.y,
            Overflow::Hidden | Overflow::Scroll | Overflow::Clip
        );
        fixed_w && fixed_h && (constrained || self.taffy.position == Position::Absolute)
    }

    pub fn fixed_px_size(&self) -> Option<(LogicalPx, LogicalPx)> {
        let w = self.taffy.size.width.into_option()?;
        let h = self.taffy.size.height.into_option()?;
        Some((px(w), px(h)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StateStyleTarget {
    pub fill: Option<Color>,
    pub border_color: Option<Color>,
    pub rim_boost: Option<f32>,
    pub scale: Option<f32>,
    pub translate_y: Option<f32>,
    pub opacity: Option<f32>,
}

impl StateStyleTarget {
    pub fn with_fill(mut self, color: Color) -> Self {
        self.fill = Some(color);
        self
    }

    pub fn with_border_color(mut self, color: Color) -> Self {
        self.border_color = Some(color);
        self
    }

    pub fn with_rim_boost(mut self, boost: f32) -> Self {
        self.rim_boost = Some(boost);
        self
    }

    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = Some(scale);
        self
    }

    pub fn with_translate_y(mut self, dy: f32) -> Self {
        self.translate_y = Some(dy);
        self
    }

    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = Some(opacity);
        self
    }

    pub fn overlay(mut self, other: Self) -> Self {
        if other.fill.is_some() {
            self.fill = other.fill;
        }
        if other.border_color.is_some() {
            self.border_color = other.border_color;
        }
        if other.rim_boost.is_some() {
            self.rim_boost = other.rim_boost;
        }
        if other.scale.is_some() {
            self.scale = other.scale;
        }
        if other.translate_y.is_some() {
            self.translate_y = other.translate_y;
        }
        if other.opacity.is_some() {
            self.opacity = other.opacity;
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeStateStyle {
    pub rest: StateStyleTarget,
    pub hover: Option<StateStyleTarget>,
    pub pressed: Option<StateStyleTarget>,
    pub focused: Option<StateStyleTarget>,
    pub focus_ring: Option<FocusRingStyle>,
    pub hover_duration_s: f64,
    pub press_duration_s: f64,
    pub match_focus_within: bool,
    pub state_source: Option<crate::tree::NodeId>,
}

impl Default for NodeStateStyle {
    fn default() -> Self {
        Self {
            rest: StateStyleTarget::default(),
            hover: None,
            pressed: None,
            focused: None,
            focus_ring: None,
            hover_duration_s: 0.110,
            press_duration_s: 0.070,
            match_focus_within: false,
            state_source: None,
        }
    }
}

impl NodeStateStyle {
    pub fn with_focus_within(mut self, enabled: bool) -> Self {
        self.match_focus_within = enabled;
        self
    }

    pub fn with_state_source(mut self, source: crate::tree::NodeId) -> Self {
        self.state_source = Some(source);
        self
    }
    pub fn with_rest(mut self, target: StateStyleTarget) -> Self {
        self.rest = target;
        self
    }

    pub fn with_hover(mut self, target: StateStyleTarget) -> Self {
        self.hover = Some(target);
        self
    }

    pub fn with_pressed(mut self, target: StateStyleTarget) -> Self {
        self.pressed = Some(target);
        self
    }

    pub fn with_focused(mut self, target: StateStyleTarget) -> Self {
        self.focused = Some(target);
        self
    }

    pub fn with_focus_ring(mut self, ring: FocusRingStyle) -> Self {
        self.focus_ring = Some(ring);
        self
    }

    pub fn with_durations(mut self, hover_s: f64, press_s: f64) -> Self {
        self.hover_duration_s = hover_s.max(0.0);
        self.press_duration_s = press_s.max(0.0);
        self
    }
}
