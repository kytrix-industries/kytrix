use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{InheritValue, InheritedPatch, LayoutStyle, ShadowStyle, VisualStyle},
    text::shaper::{TextContent, TextStyle, TextWrap},
    tree::{NodeId, TextNodeId},
};

pub const TOOLTIP_SHOW_DELAY_S: f64 = 0.42;
pub const TOOLTIP_WARM_WINDOW_S: f64 = 0.30;
pub const TOOLTIP_Z_INDEX: i32 = 980;
const TOOLTIP_FADE_IN_S: f64 = 0.09;
const TOOLTIP_OFFSET_PX: f32 = 6.0;
const TOOLTIP_MARGIN_PX: f32 = 6.0;
const TOOLTIP_TEXT_ID: TextNodeId = TextNodeId(0xFFFE_0001);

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
        text: SmolStr,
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

pub(crate) fn resolve_tooltip_anchor(window: &Window) -> Option<(NodeId, SmolStr)> {
    let ie = window.interaction();
    if !ie.pointer_inside() || ie.pointer_capture().is_some() || ie.pressed_node.is_some() {
        return None;
    }
    for &node in ie.hovered_chain().iter().rev() {
        if window.tooltip_controller().is_tooltip_node(node) {
            continue;
        }
        if !window.tree().is_alive(node) {
            continue;
        }
        if window
            .tree()
            .inherited_style(node)
            .is_some_and(|s| !s.enabled || !s.visible)
        {
            continue;
        }
        if let Some(text) = window
            .tree()
            .rare(node)
            .and_then(|r| r.tooltip.as_ref())
            .filter(|t| !t.is_empty())
        {
            let owns_open_popup = ie.popups.entries().iter().any(|e| {
                e.owner
                    .is_some_and(|o| window.tree().is_same_or_ancestor(o, node))
            });
            if owns_open_popup {
                return None;
            }
            return Some((node, text.clone()));
        }
    }
    None
}

pub(crate) fn dismiss_tooltip(window: &mut Window, keep_warm: bool) {
    let warm_ts = keep_warm.then(|| window.clock_s());
    if let Some(root) = window.tooltip_controller_mut().hide(warm_ts)
        && window.is_alive(root)
    {
        window.remove_node(root);
    }
}

fn mount_tooltip_nodes(window: &mut Window, anchor: NodeId, text: SmolStr, animate_fade: bool) {
    let style = window.tooltip_controller().style();
    let win_root = window.root();
    let vis = VisualStyle::default()
        .with_background(style.background)
        .with_border(px(1.0), style.border_color)
        .with_radius(style.corner_radius)
        .with_shadow(style.shadow);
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
    window.set_a11y(tip_root, accesskit::Role::Tooltip, text.clone(), None);

    let mut ts = TextStyle::default()
        .with_size(style.font_size)
        .with_weight(500)
        .with_color(style.text_color)
        .with_wrap(TextWrap::NoWrap);
    ts.line_height = 1.25;
    let Ok(label) = window.create_text(
        tip_root,
        TOOLTIP_TEXT_ID,
        LayoutStyle::default().flex_shrink(0.0),
        VisualStyle::default(),
        TextContent {
            text: text.clone(),
            spans: Vec::new(),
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
        text,
    };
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
        Some((anchor, text)) => match window.tooltip_controller().state.clone() {
            TooltipState::Visible {
                anchor: cur_anchor,
                label,
                text: cur_text,
                ..
            } => {
                if cur_anchor == anchor {
                    if cur_text != text {
                        let _ = window.set_text(label, text.clone());
                        if let TooltipState::Visible {
                            root,
                            text: stored,
                            ..
                        } = &mut window.tooltip_controller_mut().state
                        {
                            let r = *root;
                            *stored = text.clone();
                            window.set_a11y_label(r, text);
                        }
                    }
                } else {
                    dismiss_tooltip(window, true);
                    mount_tooltip_nodes(window, anchor, text, false);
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
                    mount_tooltip_nodes(window, anchor, text, false);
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

pub(crate) fn sync_tooltip_text_change(
    window: &mut Window,
    node: NodeId,
    next: Option<&SmolStr>,
) {
    match window.tooltip_controller().state.clone() {
        TooltipState::Visible {
            anchor,
            root,
            label,
            text,
        } if anchor == node => match next.filter(|t| !t.is_empty()) {
            Some(new_text) => {
                if text != *new_text {
                    let _ = window.set_text(label, new_text.clone());
                    window.set_a11y_label(root, new_text.clone());
                    if let TooltipState::Visible { text: stored, .. } =
                        &mut window.tooltip_controller_mut().state
                    {
                        *stored = new_text.clone();
                    }
                }
            }
            None => dismiss_tooltip(window, false),
        },
        TooltipState::Pending { anchor, .. }
            if anchor == node && next.is_none_or(SmolStr::is_empty) =>
        {
            window.tooltip_controller_mut().state = TooltipState::Idle { last_hide_s: None };
        }
        _ => {}
    }
}

pub(crate) fn tick_tooltip(window: &mut Window, now_s: f64) {
    match window.tooltip_controller().state.clone() {
        TooltipState::Pending { anchor, show_at_s } => {
            if now_s + 1e-6 >= show_at_s {
                if let Some((cand, text)) = resolve_tooltip_anchor(window)
                    && cand == anchor
                    && window.is_node_paintable(anchor)
                {
                    mount_tooltip_nodes(window, anchor, text, true);
                } else {
                    window.tooltip_controller_mut().state =
                        TooltipState::Idle { last_hide_s: None };
                }
            }
        }
        TooltipState::Visible { anchor, .. } => {
            let valid = window.is_alive(anchor)
                && window.is_node_paintable(anchor)
                && resolve_tooltip_anchor(window).is_some_and(|(cand, _)| cand == anchor);
            if !valid {
                dismiss_tooltip(window, false);
            }
        }
        TooltipState::Idle { .. } => {}
    }
}
