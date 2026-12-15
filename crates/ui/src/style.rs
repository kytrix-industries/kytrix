use std::{
    rc::Rc,
    sync::{Arc, OnceLock},
};

use smol_str::SmolStr;
use taffy::{
    Rect as TaffyRect, Size,
    style::{
        AlignItems, Dimension, Display, FlexDirection, FlexWrap, JustifyContent, LengthPercentage,
        LengthPercentageAuto, Overflow, Position,
    },
};

use crate::{
    color::Color,
    math::{Affine2D, CornerRadii, LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, Vec2, px},
    tree::{DirtyFlags, DomTree, NodeId, NodeKind},
};

macro_rules! builder_methods {
    ($(val $m:ident($a:ident: $ty:ty) => $f:ident;)* $(opt $om:ident($oa:ident: $oty:ty) => $of:ident;)*) => {
        $(pub fn $m(mut self, $a: $ty) -> Self { self.$f = $a; self })*
        $(pub fn $om(mut self, $oa: $oty) -> Self { self.$of = Some($oa); self })*
    };
}

macro_rules! taffy_builders {
    ($(const $cm:ident => $cf:ident = $cv:expr;)* $(fn $m:ident($($a:ident: $t:ty),*) => |$s:ident| $body:block)*) => {
        $(pub fn $cm(mut self) -> Self { self.taffy.$cf = $cv; self })*
        $(pub fn $m(mut self, $($a: $t),*) -> Self { let $s = &mut self; $body self })*
    };
}

macro_rules! def_enum {
    ($($name:ident { $($(#[$m:meta])* $v:ident),* $(,)? })*) => {
        $(#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)] pub enum $name { $($(#[$m])* $v,)* })*
    };
}

def_enum! {
    Cursor { #[default] Default, Pointer, Text, Move, Grab, Grabbing, NotAllowed, ResizeEw, ResizeNs, ResizeNwse, ResizeNesw, Crosshair, RowResize }
    FontSlant { #[default] Normal, Italic }
    FontFamilyRole { #[default] Sans, Mono }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Clip {
    #[default]
    None,
    Bounds,
    Rounded(CornerRadii),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum InheritValue<T> {
    #[default]
    Unset,
    Inherit,
    Value(T),
}

impl<T: Clone> InheritValue<T> {
    pub fn resolve<'a>(&'a self, parent: &'a T) -> &'a T {
        match self {
            Self::Unset | Self::Inherit => parent,
            Self::Value(v) => v,
        }
    }
    pub fn merge_from(&mut self, other: &Self) {
        if !matches!(other, Self::Unset) {
            *self = other.clone();
        }
    }
}

macro_rules! define_inherited {
    (
        resolve { $($rf:ident : $rt:ty = $rd:expr),* $(,)? }
        and_bool { $($bf:ident = $bd:expr),* $(,)? }
    ) => {
        #[derive(Clone, Debug, Default, PartialEq)]
        pub struct InheritedPatch { $(pub $rf: InheritValue<$rt>,)* $(pub $bf: InheritValue<bool>,)* }
        impl InheritedPatch {
            pub fn is_empty(&self) -> bool {
                $(matches!(self.$rf, InheritValue::Unset) &&)* $(matches!(self.$bf, InheritValue::Unset) &&)* true
            }
            pub fn merge(&mut self, o: &Self) {
                $(self.$rf.merge_from(&o.$rf);)* $(self.$bf.merge_from(&o.$bf);)*
            }
        }
        #[derive(Clone, Debug, PartialEq)]
        pub struct InheritedStyle { $(pub $rf: $rt,)* $(pub $bf: bool,)* }
        impl Default for InheritedStyle {
            fn default() -> Self { Self { $($rf: $rd,)* $($bf: $bd,)* } }
        }
        impl InheritedStyle {
            pub fn root_default() -> Arc<Self> {
                static ROOT: OnceLock<Arc<InheritedStyle>> = OnceLock::new();
                Arc::clone(ROOT.get_or_init(|| Arc::new(Self::default())))
            }
            pub fn derive(parent: &Arc<Self>, patch: &InheritedPatch) -> Arc<Self> {
                if patch.is_empty() { return Arc::clone(parent); }
                let next = Self {
                    $($rf: patch.$rf.resolve(&parent.$rf).clone(),)*
                    $($bf: parent.$bf && *patch.$bf.resolve(&true),)*
                };
                if next == **parent { Arc::clone(parent) } else { Arc::new(next) }
            }
            pub fn text_metrics_changed(&self, o: &Self) -> bool {
                self.font_family_role != o.font_family_role
                    || self.font_family != o.font_family
                    || self.font_size.0.to_bits() != o.font_size.0.to_bits()
                    || self.font_weight != o.font_weight
                    || self.font_slant != o.font_slant
                    || self.line_height.map(f32::to_bits) != o.line_height.map(f32::to_bits)
                    || self.letter_spacing.0.to_bits() != o.letter_spacing.0.to_bits()
            }
        }
    };
}

define_inherited! {
    resolve {
        foreground: Color = Color::WHITE,
        font_family_role: FontFamilyRole = FontFamilyRole::Sans,
        font_family: Option<SmolStr> = None,
        font_size: LogicalPx = px(13.0),
        font_weight: u16 = 400,
        font_slant: FontSlant = FontSlant::Normal,
        line_height: Option<f32> = None,
        letter_spacing: LogicalPx = LogicalPx::ZERO,
        pointer_events: bool = true,
        cursor: Cursor = Cursor::Default,
    }
    and_bool { visible = true, enabled = true }
}

macro_rules! copy_structs {
    ($($(#[$m:meta])* $name:ident { $($f:ident: $t:ty),* $(,)? })*) => {
        $($(#[$m])* #[derive(Clone, Copy, Debug, PartialEq)] pub struct $name { $(pub $f: $t,)* })*
    };
}

copy_structs! {
    #[derive(Default)] BorderStyle { width: LogicalPx, color: Color }
    #[derive(Default)] ShadowStyle { offset: LogicalPoint, blur: LogicalPx, spread: LogicalPx, color: Color }
    GradientStyle { kind: GradientKind, start: Color, end: Color }
    #[derive(Default)] FocusRingStyle { width: LogicalPx, offset: LogicalPx, color: Color }
    TransformStyle { translate: LogicalPoint, scale: Vec2, rotate_rad: f32, pivot_norm: Vec2 }
    AmbientSpotlight { origin_norm: Vec2, spread_norm: Vec2, color: Color, core_intensity: f32, glow_intensity: f32, falloff_power: f32 }
    ProgressiveFrost { top_height: LogicalPx, bottom_height: LogicalPx, top_tint: Color, top_diffusion: f32, bottom_bounce: Color, bottom_bounce_intensity: f32, bottom_arch: f32, top_rim: f32, bottom_rim: f32, rim_width: LogicalPx, grain: f32 }
    CanvasBackdrop { base: Color, spotlight: AmbientSpotlight, frost: ProgressiveFrost }
    #[derive(Default)] StateStyleTarget { fill: Option<Color>, border_color: Option<Color>, shadow: Option<ShadowStyle>, scale: Option<f32>, translate_y: Option<f32>, opacity: Option<f32> }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    Horizontal,
    Vertical,
    Radial,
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
    pub fn to_affine(self, rect: LogicalRect) -> Affine2D {
        if self.is_identity() {
            return Affine2D::IDENTITY;
        }
        use crate::math::fin_f32;
        let (x, y) = (
            fin_f32(rect.origin.x.0, 0.0)
                + fin_f32(rect.size.width.0, 0.0) * fin_f32(self.pivot_norm.x, 0.5),
            fin_f32(rect.origin.y.0, 0.0)
                + fin_f32(rect.size.height.0, 0.0) * fin_f32(self.pivot_norm.y, 0.5),
        );
        Affine2D::translate(-x, -y)
            .then(Affine2D::scale(
                fin_f32(self.scale.x, 1.0),
                fin_f32(self.scale.y, 1.0),
            ))
            .then(Affine2D::rotate(fin_f32(self.rotate_rad, 0.0)))
            .then(Affine2D::translate(
                x + fin_f32(self.translate.x.0, 0.0),
                y + fin_f32(self.translate.y.0, 0.0),
            ))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VisualStyle {
    pub background: Color,
    pub gradient: Option<GradientStyle>,
    pub border: BorderStyle,
    pub corner_radius: CornerRadii,
    pub shadow: Option<ShadowStyle>,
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
            corner_radius: CornerRadii::ZERO,
            shadow: None,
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
    builder_methods! {
        val with_background(color: Color) => background;
        val with_transform(transform: TransformStyle) => transform;
        opt with_shadow(shadow: ShadowStyle) => shadow;
        opt with_gradient(gradient: GradientStyle) => gradient;
        opt with_focus_ring(ring: FocusRingStyle) => focus_ring;
    }
    pub fn with_border(mut self, width: LogicalPx, color: Color) -> Self {
        self.border = BorderStyle { width, color };
        self
    }
    pub fn with_backdrop_blur(mut self, blur: LogicalPx) -> Self {
        self.backdrop_blur = px(if blur.0.is_finite() {
            blur.0.max(0.0)
        } else {
            0.0
        });
        self
    }
    pub fn with_radius(mut self, radius: LogicalPx) -> Self {
        self.corner_radius = CornerRadii::all(radius);
        self
    }
    pub fn with_opacity(mut self, op: f32) -> Self {
        self.opacity = if op.is_finite() {
            op.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self
    }
}

fn rect_edges<T>(e: LogicalEdges, f: fn(f32) -> T) -> TaffyRect<T> {
    TaffyRect {
        left: f(e.left.0),
        right: f(e.right.0),
        top: f(e.top.0),
        bottom: f(e.bottom.0),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutStyle {
    pub taffy: taffy::Style<SmolStr>,
    pub clip: Clip,
    pub hide_overflow_children: bool,
    pub parity_align: bool,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            taffy: taffy::Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                ..Default::default()
            },
            clip: Clip::None,
            hide_overflow_children: false,
            parity_align: false,
        }
    }
}

impl LayoutStyle {
    pub fn default_rc() -> Rc<Self> {
        thread_local! { static DEFAULT: Rc<LayoutStyle> = Rc::new(LayoutStyle::default()); }
        DEFAULT.with(Rc::clone)
    }
    pub const fn is_display_none(&self) -> bool {
        matches!(self.taffy.display, Display::None)
    }
    pub const fn parity_align(mut self) -> Self {
        self.parity_align = true;
        self
    }
    taffy_builders! {
        const row => flex_direction = FlexDirection::Row;
        const column => flex_direction = FlexDirection::Column;
        const column_reverse => flex_direction = FlexDirection::ColumnReverse;
        const wrap => flex_wrap = FlexWrap::Wrap;
        const display_none => display = Display::None;
        const relative => position = Position::Relative;
        const absolute => position = Position::Absolute;
        const justify_center => justify_content = JustifyContent::CENTER;
        const justify_between => justify_content = JustifyContent::SPACE_BETWEEN;
        const justify_end => justify_content = JustifyContent::FLEX_END;
        const align_center => align_items = AlignItems::CENTER;
        const fill => size = Size { width: Dimension::percent(1.0), height: Dimension::percent(1.0) };
        fn display(v: Display) => |s| { s.taffy.display = v; }
        fn clip(clip: Clip) => |s| { s.clip = clip; }
        fn width(w: LogicalPx) => |s| { s.taffy.size.width = Dimension::length(w.0); }
        fn height(h: LogicalPx) => |s| { s.taffy.size.height = Dimension::length(h.0); }
        fn size(w: LogicalPx, h: LogicalPx) => |s| { s.taffy.size = Size { width: Dimension::length(w.0), height: Dimension::length(h.0) }; }
        fn width_percent(p: f32) => |s| { s.taffy.size.width = Dimension::percent(p); }
        fn height_percent(p: f32) => |s| { s.taffy.size.height = Dimension::percent(p); }
        fn min_width(w: LogicalPx) => |s| { s.taffy.min_size.width = LengthPercentageAuto::length(w.0); }
        fn min_height(h: LogicalPx) => |s| { s.taffy.min_size.height = LengthPercentageAuto::length(h.0); }
        fn min_size(w: LogicalPx, h: LogicalPx) => |s| { s.taffy.min_size = Size { width: LengthPercentageAuto::length(w.0), height: LengthPercentageAuto::length(h.0) }; }
        fn max_size(w: LogicalPx, h: LogicalPx) => |s| { s.taffy.max_size = Size { width: LengthPercentageAuto::length(w.0), height: LengthPercentageAuto::length(h.0) }; }
        fn inset_xy(x: LogicalPx, y: LogicalPx) => |s| { (s.taffy.inset.left, s.taffy.inset.top) = (LengthPercentageAuto::length(x.0), LengthPercentageAuto::length(y.0)); }
        fn inset_right_top(r: LogicalPx, t: LogicalPx) => |s| { (s.taffy.inset.right, s.taffy.inset.top) = (LengthPercentageAuto::length(r.0), LengthPercentageAuto::length(t.0)); }
        fn inset_all(i: LogicalPx) => |s| { s.taffy.inset = TaffyRect::length(i.0); }
        fn flex_basis(b: LogicalPx) => |s| { s.taffy.flex_basis = Dimension::length(b.0); }
        fn aspect_ratio(r: f32) => |s| { s.taffy.aspect_ratio = (r.is_finite() && r > 0.0).then_some(r); }
        fn flex_grow(v: f32) => |s| { s.taffy.flex_grow = if v.is_finite() { v.max(0.0) } else { 0.0 }; }
        fn flex_shrink(v: f32) => |s| { s.taffy.flex_shrink = if v.is_finite() { v.max(0.0) } else { 0.0 }; }
        fn gap(h: LogicalPx, v: LogicalPx) => |s| { s.taffy.gap = Size { width: LengthPercentage::length(h.0), height: LengthPercentage::length(v.0) }; }
        fn padding(e: LogicalEdges) => |s| { s.taffy.padding = rect_edges(e, LengthPercentage::length); }
        fn margin(e: LogicalEdges) => |s| { s.taffy.margin = rect_edges(e, LengthPercentageAuto::length); }
        fn overflow_hidden() => |s| { s.set_overflow(Overflow::Hidden); }
        fn overflow_scroll() => |s| { s.set_overflow(Overflow::Scroll); }
        fn hide_overflow_children() => |s| {
            s.hide_overflow_children = true;
            s.set_overflow(Overflow::Hidden);
        }
    }
    fn set_overflow(&mut self, o: Overflow) {
        (self.taffy.overflow.x, self.taffy.overflow.y) = (o, o);
        if matches!(self.clip, Clip::None) {
            self.clip = Clip::Bounds;
        }
    }
}

impl StateStyleTarget {
    builder_methods! {
        opt with_fill(c: Color) => fill;
        opt with_border_color(c: Color) => border_color;
        opt with_shadow(s: ShadowStyle) => shadow;
        opt with_scale(s: f32) => scale;
        opt with_opacity(o: f32) => opacity;
    }
    pub fn overlay(self, o: Self) -> Self {
        Self {
            fill: o.fill.or(self.fill),
            border_color: o.border_color.or(self.border_color),
            shadow: o.shadow.or(self.shadow),
            scale: o.scale.or(self.scale),
            translate_y: o.translate_y.or(self.translate_y),
            opacity: o.opacity.or(self.opacity),
        }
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
    pub state_source: Option<NodeId>,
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
    builder_methods! {
        val with_focus_within(enabled: bool) => match_focus_within;
        val with_rest(t: StateStyleTarget) => rest;
        opt with_state_source(s: NodeId) => state_source;
        opt with_hover(t: StateStyleTarget) => hover;
        opt with_pressed(t: StateStyleTarget) => pressed;
        opt with_focused(t: StateStyleTarget) => focused;
        opt with_focus_ring(r: FocusRingStyle) => focus_ring;
    }
    pub fn with_durations(mut self, hover_s: f64, press_s: f64) -> Self {
        (self.hover_duration_s, self.press_duration_s) = (hover_s.max(0.0), press_s.max(0.0));
        self
    }
    pub(crate) fn targets(&self) -> impl Iterator<Item = StateStyleTarget> {
        [Some(self.rest), self.hover, self.pressed, self.focused]
            .into_iter()
            .flatten()
    }
    pub fn animates_border(&self) -> bool {
        self.targets().any(|t| t.border_color.is_some())
    }
    pub fn animates_fill(&self) -> bool {
        self.targets().any(|t| t.fill.is_some())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CascadeReport {
    pub visited: usize,
    pub updated: usize,
    pub text_dirtied: usize,
    pub paint_dirtied: usize,
}

pub fn resolve_dirty_subtrees(tree: &mut DomTree) -> CascadeReport {
    let mut report = CascadeReport::default();
    let mut stack: Vec<_> = tree
        .drain_dirty(false)
        .into_iter()
        .map(|n| (n, false))
        .collect();
    while let Some((node, parent_changed)) = stack.pop() {
        let Some((prev, patch, stale)) = tree.cascade_inputs(node) else {
            continue;
        };
        let pstyle = tree
            .parent(node)
            .and_then(|p| tree.inherited_style(p).cloned())
            .unwrap_or_else(InheritedStyle::root_default);
        report.visited += 1;
        let next = InheritedStyle::derive(&pstyle, &patch);
        let changed = !Arc::ptr_eq(&prev, &next) && *prev != *next;
        if !changed && !parent_changed && !stale {
            continue;
        }
        let (became_vis, text_chg) = (
            !prev.visible && next.visible,
            prev.text_metrics_changed(&next),
        );
        tree.commit_inherited_style(node, Arc::clone(&next));
        report.updated += usize::from(changed);
        if !next.visible {
            if text_chg {
                tree.set_hidden_text_stale(node, true);
            }
        } else if text_chg || (became_vis && stale) {
            tree.set_hidden_text_stale(node, false);
            if matches!(tree.kind(node), Some(NodeKind::Text(_))) {
                tree.mark_dirty(node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                report.text_dirtied += 1;
            }
        }
        if prev.foreground != next.foreground || prev.visible != next.visible {
            tree.mark_dirty(node, DirtyFlags::PAINT);
            report.paint_dirtied += 1;
        }
        if changed || became_vis {
            stack.extend(tree.children_slice(node).iter().rev().map(|&ch| (ch, true)));
        }
    }
    report
}
