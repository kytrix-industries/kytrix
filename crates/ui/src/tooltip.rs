use std::{fmt, rc::Rc};

use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{InheritValue, InheritedPatch, LayoutStyle, ShadowStyle, VisualStyle},
    text::shaper::{TextContent, TextSpan, TextStyle, TextWrap},
    tree::{NodeId, TextNodeId},
};

pub const TOOLTIP_SHOW_DELAY_S: f64 = 0.42;
pub const TOOLTIP_WARM_WINDOW_S: f64 = 0.30;
pub const TOOLTIP_Z_INDEX: i32 = 980;
const TOOLTIP_FADE_IN_S: f64 = 0.09;
const TOOLTIP_OFFSET_PX: f32 = 6.0;
const TOOLTIP_MARGIN_PX: f32 = 6.0;
const TOOLTIP_TEXT_ID: TextNodeId = TextNodeId(0xFFFE_0001);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TooltipContent {
    pub text: SmolStr,
    pub spans: Vec<TextSpan>,
    pub tabular_nums: bool,
}

impl TooltipContent {
    pub fn plain(text: impl Into<SmolStr>) -> Self {
        Self {
            text: text.into(),
            spans: Vec::new(),
            tabular_nums: false,
        }
    }

    pub fn rich(text: impl Into<SmolStr>, spans: Vec<TextSpan>) -> Self {
        Self {
            text: text.into(),
            spans,
            tabular_nums: false,
        }
    }

    pub fn with_tabular_nums(mut self, enabled: bool) -> Self {
        self.tabular_nums = enabled;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl From<SmolStr> for TooltipContent {
    fn from(text: SmolStr) -> Self {
        Self::plain(text)
    }
}

impl From<&str> for TooltipContent {
    fn from(text: &str) -> Self {
        Self::plain(text)
    }
}

impl From<String> for TooltipContent {
    fn from(text: String) -> Self {
        Self::plain(text)
    }
}

pub type TooltipBuilder = Rc<dyn Fn() -> Option<TooltipContent>>;

#[derive(Clone)]
pub enum TooltipSource {
    Static(TooltipContent),
    Dynamic(TooltipBuilder),
}

impl fmt::Debug for TooltipSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Static(content) => f.debug_tuple("Static").field(content).finish(),
            Self::Dynamic(_) => f.write_str("Dynamic(..)"),
        }
    }
}

impl TooltipSource {
    pub fn has_potential_content(&self) -> bool {
        match self {
            Self::Static(content) => !content.is_empty(),
            Self::Dynamic(_) => true,
        }
    }

    pub fn resolve(&self) -> Option<TooltipContent> {
        match self {
            Self::Static(content) => (!content.is_empty()).then(|| content.clone()),
            Self::Dynamic(builder) => builder().filter(|c| !c.is_empty()),
        }
    }

    pub fn static_text(&self) -> Option<&str> {
        match self {
            Self::Static(content) if !content.is_empty() => Some(content.text.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TooltipStyle {
    pub background: Color,
    pub border_color: Color,
    pub text_color: Color,
    pub corner_radius: LogicalPx,
    pub font_size: LogicalPx,
    pub shadow: ShadowStyle,
}

impl Default for TooltipStyle {
    fn default() -> Self {
        Self {
            background: Color::hex(0x25242B),
            border_color: Color::srgb(1.0, 1.0, 1.0, 0.08),
            text_color: Color::hex(0xEDEBE6),
            corner_radius: px(3.0),
            font_size: px(11.0),
            shadow: ShadowStyle {
                offset: LogicalPoint::new(px(0.0), px(4.0)),
                blur: px(12.0),
                spread: px(-2.0),
                color: Color::srgb(0.0, 0.0, 0.0, 0.48),
            },
        }
    }
}

#[derive(Clone, Debug)]
enum TooltipState {
    Idle {
        last_hide_s: Option<f64>,
    },
    Pending {
        anchor: NodeId,
        show_at_s: f64,
    },
    Visible {
        anchor: NodeId,
        root: NodeId,
        label: NodeId,
        content: TooltipContent,
    },
}

impl Default for TooltipState {
    fn default() -> Self {
        Self::Idle { last_hide_s: None }
    }
}

#[derive(Default)]
pub(crate) struct TooltipController {
    style: TooltipStyle,
    state: TooltipState,
}

impl TooltipController {
    pub(crate) fn set_style(&mut self, style: TooltipStyle) {
        self.style = style;
    }

    pub(crate) fn active(&self) -> Option<(NodeId, NodeId)> {
        match self.state {
            TooltipState::Visible { anchor, root, .. } => Some((anchor, root)),
            _ => None,
        }
    }

    pub(crate) fn active_label(&self) -> Option<NodeId> {
        match self.state {
            TooltipState::Visible { label, .. } => Some(label),
            _ => None,
        }
    }

    pub(crate) fn next_deadline_s(&self) -> Option<f64> {
        match self.state {
            TooltipState::Pending { show_at_s, .. } => Some(show_at_s),
            _ => None,
        }
    }

    pub(crate) fn is_tooltip_node(&self, node: NodeId) -> bool {
        matches!(self.state, TooltipState::Visible { root, label, .. } if node == root || node == label)
    }

    pub(crate) fn hide(&mut self, now_s: Option<f64>) -> Option<NodeId> {
        let prev = std::mem::replace(&mut self.state, TooltipState::Idle { last_hide_s: now_s });
        match prev {
            TooltipState::Visible { root, .. } => Some(root),
            _ => None,
        }
    }

    pub(crate) fn on_nodes_removed(&mut self, pred: impl Fn(NodeId) -> bool) -> Option<NodeId> {
        match self.state {
            TooltipState::Pending { anchor, .. } if pred(anchor) => {
                self.state = TooltipState::Idle { last_hide_s: None };
                None
            }
            TooltipState::Visible { anchor, root, .. } if pred(anchor) || pred(root) => {
                self.state = TooltipState::Idle { last_hide_s: None };
                (!pred(root)).then_some(root)
            }
            _ => None,
        }
    }

    pub(crate) fn style(&self) -> TooltipStyle {
        self.style
    }

    pub(crate) fn placement_for(&self, anchor_rect: crate::math::LogicalRect) -> PopupPlacement {
        PopupPlacement {
            anchor: anchor_rect,
            side: PopupSide::Bottom,
            align: PopupAlign::Center,
            offset: TOOLTIP_OFFSET_PX,
            margin: TOOLTIP_MARGIN_PX,
        }
    }
}

fn tooltip_text_style(style: TooltipStyle, tabular_nums: bool) -> TextStyle {
    let mut ts = TextStyle::default()
        .with_size(style.font_size)
        .with_weight(500)
        .with_color(style.text_color)
        .with_wrap(TextWrap::NoWrap)
        .with_tabular_nums(tabular_nums);
    ts.line_height = 1.25;
    ts
}

fn tooltip_box_visual(style: TooltipStyle) -> VisualStyle {
    VisualStyle::default()
        .with_background(style.background)
        .with_border(px(1.0), style.border_color)
        .with_radius(style.corner_radius)
        .with_shadow(style.shadow)
}

pub(crate) fn resolve_tooltip_anchor(window: &Window) -> Option<NodeId> {
    let ie = window.interaction();
    if !ie.pointer_inside() || ie.pointer_capture().is_some() || ie.pressed_node.is_some() {
        return None;
    }
    for &node in ie.hovered_chain().iter().rev() {
        if window.tooltip_controller().is_tooltip_node(node) {
            continue;
        }
        if !window.tree().is_alive(node) || !window.is_node_paintable(node) {
            continue;
        }
        if window
            .tree()
            .inherited_style(node)
            .is_some_and(|s| !s.enabled || !s.visible)
        {
            continue;
        }
        if window
            .tree()
            .rare(node)
            .and_then(|r| r.tooltip.as_ref())
            .is_some_and(TooltipSource::has_potential_content)
        {
            let owns_open_popup = ie.popups.entries().iter().any(|e| {
                e.owner
                    .is_some_and(|o| window.tree().is_same_or_ancestor(o, node))
            });
            if owns_open_popup {
                return None;
            }
            return Some(node);
        }
    }
    None
}

pub(crate) fn resolve_tooltip_content(window: &Window, anchor: NodeId) -> Option<TooltipContent> {
    let source = window.tree().rare(anchor)?.tooltip.clone()?;
    source.resolve()
}

pub(crate) fn dismiss_tooltip(window: &mut Window, keep_warm: bool) {
    let warm_ts = keep_warm.then(|| window.clock_s());
    if let Some(root) = window.tooltip_controller_mut().hide(warm_ts)
        && window.is_alive(root)
    {
        window.remove_node(root);
    }
}

fn mount_tooltip_nodes(
    window: &mut Window,
    anchor: NodeId,
    content: TooltipContent,
    animate_fade: bool,
) {
    let style = window.tooltip_controller().style();
    let win_root = window.root();
    let vis = tooltip_box_visual(style);
    let lay = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .row()
        .align_center()
        .padding(LogicalEdges::new(px(7.0), px(4.0), px(7.0), px(4.0)));
    let Ok(tip_root) = window.create_box(win_root, lay, vis) else {
        return;
    };
    window.set_z_index(tip_root, TOOLTIP_Z_INDEX);
    window.set_pointer_transparent(tip_root, true);
    let _ = window.set_inherited_patch(
        tip_root,
        InheritedPatch {
            pointer_events: InheritValue::Value(false),
            ..Default::default()
        },
    );
    window.set_a11y(
        tip_root,
        accesskit::Role::Tooltip,
        content.text.clone(),
        None,
    );

    let ts = tooltip_text_style(style, content.tabular_nums);
    let Ok(label) = window.create_text(
        tip_root,
        TOOLTIP_TEXT_ID,
        LayoutStyle::default().flex_shrink(0.0),
        VisualStyle::default(),
        TextContent {
            text: content.text.clone(),
            spans: content.spans.clone(),
            style_override: Some(ts),
            version: 1,
        },
    ) else {
        window.remove_node(tip_root);
        return;
    };
    window.set_pointer_transparent(label, true);

    if animate_fade && !window.reduce_motion() {
        window.animate_scalar(
            Some(tip_root),
            PropertyKind::Opacity,
            0.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: TOOLTIP_FADE_IN_S,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }

    window.tooltip_controller_mut().state = TooltipState::Visible {
        anchor,
        root: tip_root,
        label,
        content,
    };
}

fn apply_visible_tooltip_content(
    window: &mut Window,
    root: NodeId,
    label: NodeId,
    next: TooltipContent,
) {
    let style = window.tooltip_controller().style();
    let (same_all, same_metrics) = match &window.tooltip_controller().state {
        TooltipState::Visible { content, .. } => (
            *content == next,
            content.text == next.text && content.tabular_nums == next.tabular_nums,
        ),
        _ => return,
    };
    if same_all {
        return;
    }
    if same_metrics {
        window.update_text_spans_paint_only(label, next.spans.clone());
    } else {
        let next_ver = window
            .text_content(label)
            .map_or(1, |c| c.version.wrapping_add(1));
        window.set_text_content(
            label,
            TextContent {
                text: next.text.clone(),
                spans: next.spans.clone(),
                style_override: Some(tooltip_text_style(style, next.tabular_nums)),
                version: next_ver,
            },
        );
        window.set_a11y_label(root, next.text.clone());
    }
    if let TooltipState::Visible { content, .. } = &mut window.tooltip_controller_mut().state {
        *content = next;
    }
}

pub(crate) fn sync_tooltip_style_change(window: &mut Window) {
    let style = window.tooltip_controller().style();
    let TooltipState::Visible {
        root,
        label,
        content,
        ..
    } = window.tooltip_controller().state.clone()
    else {
        return;
    };
    if window.is_alive(root) {
        let _ = window.set_visual_style(root, tooltip_box_visual(style));
    }
    if window.is_alive(label) {
        let next_ver = window
            .text_content(label)
            .map_or(1, |c| c.version.wrapping_add(1));
        window.set_text_content(
            label,
            TextContent {
                text: content.text,
                spans: content.spans,
                style_override: Some(tooltip_text_style(style, content.tabular_nums)),
                version: next_ver,
            },
        );
    }
}

pub(crate) fn sync_tooltip_after_hover(window: &mut Window) {
    let now_s = window.clock_s();
    let candidate = resolve_tooltip_anchor(window);
    match candidate {
        None => {
            let was_visible = matches!(
                window.tooltip_controller().state,
                TooltipState::Visible { .. }
            );
            dismiss_tooltip(window, was_visible);
        }
        Some(anchor) => match window.tooltip_controller().state {
            TooltipState::Visible {
                anchor: cur_anchor,
                root,
                label,
                ..
            } => {
                if cur_anchor == anchor {
                    match resolve_tooltip_content(window, anchor) {
                        Some(next) => apply_visible_tooltip_content(window, root, label, next),
                        None => dismiss_tooltip(window, false),
                    }
                } else {
                    dismiss_tooltip(window, true);
                    if let Some(content) = resolve_tooltip_content(window, anchor) {
                        mount_tooltip_nodes(window, anchor, content, false);
                    }
                }
            }
            TooltipState::Pending {
                anchor: cur_anchor, ..
            } => {
                if cur_anchor != anchor {
                    window.tooltip_controller_mut().state = TooltipState::Pending {
                        anchor,
                        show_at_s: now_s + TOOLTIP_SHOW_DELAY_S,
                    };
                }
            }
            TooltipState::Idle { last_hide_s } => {
                if last_hide_s.is_some_and(|t| (now_s - t).max(0.0) <= TOOLTIP_WARM_WINDOW_S) {
                    if let Some(content) = resolve_tooltip_content(window, anchor) {
                        mount_tooltip_nodes(window, anchor, content, false);
                    }
                } else {
                    window.tooltip_controller_mut().state = TooltipState::Pending {
                        anchor,
                        show_at_s: now_s + TOOLTIP_SHOW_DELAY_S,
                    };
                }
            }
        },
    }
}

pub(crate) fn sync_tooltip_source_change(window: &mut Window, node: NodeId) {
    match window.tooltip_controller().state {
        TooltipState::Visible {
            anchor,
            root,
            label,
            ..
        } if anchor == node => match resolve_tooltip_content(window, anchor) {
            Some(next) => apply_visible_tooltip_content(window, root, label, next),
            None => dismiss_tooltip(window, false),
        },
        TooltipState::Pending { anchor, .. }
            if anchor == node
                && !window
                    .tree()
                    .rare(node)
                    .and_then(|r| r.tooltip.as_ref())
                    .is_some_and(TooltipSource::has_potential_content) =>
        {
            window.tooltip_controller_mut().state = TooltipState::Idle { last_hide_s: None };
        }
        _ => {}
    }
}

pub(crate) fn refresh_active_tooltip(window: &mut Window) {
    let TooltipState::Visible {
        anchor,
        root,
        label,
        ..
    } = window.tooltip_controller().state
    else {
        return;
    };
    if !window.is_alive(anchor) || !window.is_node_paintable(anchor) {
        dismiss_tooltip(window, false);
        return;
    }
    match resolve_tooltip_content(window, anchor) {
        Some(next) => apply_visible_tooltip_content(window, root, label, next),
        None => dismiss_tooltip(window, false),
    }
}

pub(crate) fn tick_tooltip(window: &mut Window, now_s: f64) {
    match window.tooltip_controller().state {
        TooltipState::Pending { anchor, show_at_s } => {
            if now_s + 1e-6 >= show_at_s {
                if resolve_tooltip_anchor(window) == Some(anchor)
                    && window.is_node_paintable(anchor)
                    && let Some(content) = resolve_tooltip_content(window, anchor)
                {
                    mount_tooltip_nodes(window, anchor, content, true);
                } else {
                    window.tooltip_controller_mut().state =
                        TooltipState::Idle { last_hide_s: None };
                }
            }
        }
        TooltipState::Visible { anchor, .. } => {
            let valid = window.is_alive(anchor)
                && window.is_node_paintable(anchor)
                && resolve_tooltip_anchor(window) == Some(anchor);
            if !valid {
                dismiss_tooltip(window, false);
            }
        }
        TooltipState::Idle { .. } => {}
    }
}
