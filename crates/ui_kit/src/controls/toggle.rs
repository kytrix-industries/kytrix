use smol_str::SmolStr;
use ui_core::{
    color::Color,
    layout::scale_logical_length,
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, NodeStateStyle, TransformStyle, VisualStyle},
    tree::NodeId,
};

use crate::{
    kit::{
        context::{UiContext, bg_vis, ls, row_c},
        icon::{Icon, IconName},
        interactive::{state_target, wire_click_handler},
    },
    theme::{TextRole, blend_over},
};

const UNCHECKED_BORDER: Color = Color::srgb(1.0, 1.0, 1.0, 0.095);
const UNCHECKED_HOVER_BORDER: Color = Color::srgb(1.0, 1.0, 1.0, 0.20);

fn mount_toggle_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    role: accesskit::Role,
    label: SmolStr,
    value: &'static str,
    gap_x: f32,
    disabled: bool,
    on_toggle: Box<dyn FnMut()>,
) -> NodeId {
    let vis = if disabled {
        VisualStyle::default().with_opacity(0.45)
    } else {
        VisualStyle::default()
    };
    let row = ctx.mount_box(parent, row_c(gap_x), vis);
    ctx.configure_interactive(
        row,
        role,
        label,
        Some(SmolStr::new_static(value)),
        disabled,
        Cursor::Pointer,
    );
    if !disabled {
        ctx.set_focus_ring_only(row);
        wire_click_handler(ctx, row, false, on_toggle);
    }
    row
}

fn attach_indicator(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    src: NodeId,
    rest: (Color, Color),
    hover: (Color, Color),
    press_bg: Color,
    press_b: Option<Color>,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let sc = ctx.theme.motion.press_scale;
    ctx.set_state(
        node,
        NodeStateStyle::default()
            .with_state_source(src)
            .with_rest(state_target(rest.0, Some(rest.1), Some(1.0), None))
            .with_hover(state_target(hover.0, Some(hover.1), Some(1.0), None))
            .with_pressed(state_target(press_bg, press_b, Some(sc), None)),
    );
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    #[default]
    Unchecked,
    Checked,
    Indeterminate,
}

widget_struct! {
    pub struct Checkbox { disabled: bool = false }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into(), state: CheckState => state: CheckState = state)
    setters { const disabled: bool; }
}

impl Checkbox {
    mount_opt!(req_box NodeId, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
    ) -> NodeId {
        let val = match self.state {
            CheckState::Unchecked => "unchecked",
            CheckState::Checked => "checked",
            CheckState::Indeterminate => "mixed",
        };
        let row = mount_toggle_row(
            ctx,
            parent,
            accesskit::Role::CheckBox,
            self.label.clone(),
            val,
            6.0,
            self.disabled,
            on_toggle,
        );
        let p = ctx.theme.palette;
        let (rest, hover, pbg, pb) = if !matches!(self.state, CheckState::Unchecked) {
            (
                (p.accent, p.accent),
                (p.accent_hover, p.accent_hover),
                p.accent_press,
                p.accent_press,
            )
        } else {
            (
                (p.content, UNCHECKED_BORDER),
                (blend_over(p.hover_veil, p.content), UNCHECKED_HOVER_BORDER),
                blend_over(p.active_veil, p.content),
                UNCHECKED_BORDER,
            )
        };
        let pad = [
            LogicalEdges::ZERO,
            LogicalEdges::all(px(2.0)),
            LogicalEdges::xy(px(3.0), px(6.0)),
        ][self.state as usize];
        let box_node = ctx.box_bordered(
            row,
            row_c(0.0)
                .size(px(14.0), px(14.0))
                .padding(pad)
                .justify_center()
                .flex_shrink(0.0),
            rest.0,
            ctx.theme.radius.control,
            rest.1,
        );
        attach_indicator(
            ctx,
            box_node,
            row,
            rest,
            hover,
            pbg,
            Some(pb),
            self.disabled,
        );
        match self.state {
            CheckState::Checked => {
                let dpr = ctx.window.scale.value().max(1.0);
                let inner_px = (scale_logical_length(14.0, dpr)
                    - scale_logical_length(2.0, dpr) * 2.0)
                    .round()
                    .max(1.0) as u32;
                Icon::new(IconName::Check)
                    .color(p.on_accent)
                    .mount_physical_fill(ctx, box_node, inner_px);
            }
            CheckState::Indeterminate => {
                ctx.box_bg(box_node, ls().fill(), p.on_accent, px(1.0));
            }
            CheckState::Unchecked => {}
        }
        ctx.text(row, self.label.clone(), TextRole::Label, p.text_primary);
        row
    }
}

widget_struct! {
    pub struct Switch { label: Option<SmolStr> = None, disabled: bool = false }
    const new(checked: bool => checked: bool = checked)
    setters { into_some label: SmolStr; const disabled: bool; }
}

impl Switch {
    mount_opt!(req_box(NodeId, NodeId), FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
    ) -> (NodeId, NodeId) {
        let row = mount_toggle_row(
            ctx,
            parent,
            accesskit::Role::Switch,
            self.label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("switch")),
            if self.checked { "on" } else { "off" },
            8.0,
            self.disabled,
            on_toggle,
        );
        let p = ctx.theme.palette;
        let (tbg, tb) = if self.checked {
            (p.accent_soft, p.accent_border)
        } else {
            (p.content, UNCHECKED_BORDER)
        };
        let track = ctx.box_bordered(
            row,
            row_c(0.0)
                .size(px(30.0), px(16.0))
                .padding(LogicalEdges::all(px(2.0)))
                .flex_shrink(0.0),
            tbg,
            px(999.0),
            tb,
        );
        attach_indicator(
            ctx,
            track,
            row,
            (tbg, tb),
            (
                blend_over(p.hover_veil, tbg),
                if self.checked {
                    p.accent.with_opacity(0.55)
                } else {
                    UNCHECKED_HOVER_BORDER
                },
            ),
            blend_over(p.active_veil, tbg),
            None,
            self.disabled,
        );
        let dpr = ctx.window.scale.value().max(1.0);
        let pad_px = scale_logical_length(2.0, dpr);
        let thumb_d = (scale_logical_length(16.0, dpr) - pad_px * 2.0).max(1.0);
        let travel = (scale_logical_length(30.0, dpr) - pad_px * 2.0 - thumb_d).max(0.0) / dpr;
        let mut tvis = bg_vis(
            if self.checked {
                p.accent
            } else {
                p.text_secondary
            },
            px(999.0),
        );
        if self.checked {
            tvis = tvis.with_transform(TransformStyle {
                translate: LogicalPoint::new(px(travel), px(0.0)),
                ..Default::default()
            });
        }
        let thumb = ctx.mount_box(
            track,
            ls().height_percent(1.0).aspect_ratio(1.0).flex_shrink(0.0),
            tvis,
        );
        if let Some(lbl) = &self.label {
            ctx.text(row, lbl.clone(), TextRole::Label, p.text_primary);
        }
        (row, thumb)
    }
}
