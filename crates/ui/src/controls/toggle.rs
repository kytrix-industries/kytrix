use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::Window,
    color::{Color, ColorSpace},
    kit::{
        context::{UiContext, bg_vis, border_vis, ls, row_c},
        icon::{Icon, IconName},
        interactive::{state_target, wire_click_handler},
    },
    layout::scale_logical_length,
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    theme::{TextRole, Theme, blend_over},
    tree::NodeId,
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

fn build_indicator_style(
    theme: &Theme,
    src: NodeId,
    rest: (Color, Color),
    hover: (Color, Color),
    press_bg: Color,
    press_b: Option<Color>,
) -> NodeStateStyle {
    let m = theme.motion;
    NodeStateStyle::default()
        .with_state_source(src)
        .with_rest(state_target(rest.0, Some(rest.1), Some(1.0), None))
        .with_hover(state_target(hover.0, Some(hover.1), Some(1.0), None))
        .with_pressed(state_target(press_bg, press_b, Some(m.press_scale), None))
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    #[default]
    Unchecked,
    Checked,
    Indeterminate,
}

fn checkbox_palette(
    theme: &Theme,
    state: CheckState,
) -> ((Color, Color), (Color, Color), Color, Color) {
    let p = theme.palette;
    if !matches!(state, CheckState::Unchecked) {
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
    }
}

fn checkbox_box_layout(state: CheckState) -> LayoutStyle {
    let pad = [
        LogicalEdges::ZERO,
        LogicalEdges::all(px(2.0)),
        LogicalEdges::xy(px(3.0), px(6.0)),
    ][state as usize];
    row_c(0.0)
        .size(px(14.0), px(14.0))
        .padding(pad)
        .justify_center()
        .flex_shrink(0.0)
}

fn check_state_toggled(state: CheckState) -> accesskit::Toggled {
    match state {
        CheckState::Unchecked => accesskit::Toggled::False,
        CheckState::Checked => accesskit::Toggled::True,
        CheckState::Indeterminate => accesskit::Toggled::Mixed,
    }
}

fn check_state_a11y(state: CheckState) -> &'static str {
    match state {
        CheckState::Unchecked => "unchecked",
        CheckState::Checked => "checked",
        CheckState::Indeterminate => "mixed",
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CheckboxHandle {
    root: NodeId,
    box_node: NodeId,
    check_node: NodeId,
    dash_node: NodeId,
    disabled: bool,
    state: CheckState,
}

impl CheckboxHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub const fn box_node(&self) -> NodeId {
        self.box_node
    }
    pub const fn check_node(&self) -> NodeId {
        self.check_node
    }
    pub const fn dash_node(&self) -> NodeId {
        self.dash_node
    }
    pub const fn state(&self) -> CheckState {
        self.state
    }

    pub fn set_state(&mut self, window: &mut Window, state: CheckState, theme: &Theme) -> bool {
        if self.state == state || !window.is_alive(self.root) {
            return false;
        }
        self.state = state;
        window.set_a11y_value(
            self.root,
            Some(SmolStr::new_static(check_state_a11y(state))),
        );
        window.set_a11y_toggled(self.root, Some(check_state_toggled(state)));
        let (rest, hover, pbg, pb) = checkbox_palette(theme, state);
        let _ = window.set_layout_style(self.box_node, checkbox_box_layout(state));
        let _ = window.set_visual_style(
            self.box_node,
            border_vis(rest.0, theme.radius.control, rest.1),
        );
        if !self.disabled {
            window.set_state_style(
                self.box_node,
                build_indicator_style(theme, self.root, rest, hover, pbg, Some(pb)),
            );
            let cur = window.node_motion(self.box_node);
            window.animate_color(
                Some(self.box_node),
                PropertyKind::Fill,
                cur.fill.unwrap_or(rest.0),
                rest.0,
                ColorSpace::Oklab,
                theme.motion.hover_duration_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
            window.animate_color(
                Some(self.box_node),
                PropertyKind::BorderColor,
                cur.border_color.unwrap_or(rest.1),
                rest.1,
                ColorSpace::Oklab,
                theme.motion.hover_duration_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
        }
        let check_lay = if matches!(state, CheckState::Checked) {
            ls().fill()
        } else {
            ls().fill().display_none()
        };
        let dash_lay = if matches!(state, CheckState::Indeterminate) {
            ls().fill()
        } else {
            ls().fill().display_none()
        };
        let _ = window.set_layout_style(self.check_node, check_lay);
        let _ = window.set_layout_style(self.dash_node, dash_lay);
        window.mark_layout_dirty(self.box_node);
        true
    }
}

widget_struct! {
    pub struct Checkbox { disabled: bool = false }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into(), state: CheckState => state: CheckState = state)
    setters { const disabled: bool; }
}

impl Checkbox {
    mount_opt!(req_box CheckboxHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
    ) -> CheckboxHandle {
        let row = mount_toggle_row(
            ctx,
            parent,
            accesskit::Role::CheckBox,
            self.label.clone(),
            check_state_a11y(self.state),
            6.0,
            self.disabled,
            on_toggle,
        );
        ctx.set_a11y_toggled(row, Some(check_state_toggled(self.state)));
        let p = ctx.theme.palette;
        let (rest, hover, pbg, pb) = checkbox_palette(&ctx.theme, self.state);
        let box_node = ctx.box_bordered(
            row,
            checkbox_box_layout(self.state),
            rest.0,
            ctx.theme.radius.control,
            rest.1,
        );
        if !self.disabled {
            ctx.window.set_state_style(
                box_node,
                build_indicator_style(&ctx.theme, row, rest, hover, pbg, Some(pb)),
            );
        }
        let dpr = ctx.window.scale().value().max(1.0);
        let inner_px = (scale_logical_length(14.0, dpr) - scale_logical_length(2.0, dpr) * 2.0)
            .round()
            .max(1.0) as u32;
        let check_node = Icon::new(IconName::Check)
            .color(p.on_accent)
            .mount_physical_fill(ctx, box_node, inner_px);
        if !matches!(self.state, CheckState::Checked) {
            ctx.set_layout_style(check_node, ls().fill().display_none());
        }
        let dash_lay = if matches!(self.state, CheckState::Indeterminate) {
            ls().fill()
        } else {
            ls().fill().display_none()
        };
        let dash_node = ctx.box_bg(box_node, dash_lay, p.on_accent, px(1.0));
        ctx.text(row, self.label.clone(), TextRole::Label, p.text_primary);
        CheckboxHandle {
            root: row,
            box_node,
            check_node,
            dash_node,
            disabled: self.disabled,
            state: self.state,
        }
    }
}

fn switch_colors(theme: &Theme, checked: bool) -> (Color, Color, Color, Color) {
    let p = theme.palette;
    if checked {
        (
            p.accent_soft,
            p.accent_border,
            p.accent.with_opacity(0.55),
            p.accent,
        )
    } else {
        (
            p.content,
            UNCHECKED_BORDER,
            UNCHECKED_HOVER_BORDER,
            p.text_secondary,
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SwitchHandle {
    root: NodeId,
    track: NodeId,
    thumb: NodeId,
    travel: f32,
    disabled: bool,
    checked: bool,
}

impl SwitchHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub const fn track(&self) -> NodeId {
        self.track
    }
    pub const fn thumb(&self) -> NodeId {
        self.thumb
    }
    pub const fn checked(&self) -> bool {
        self.checked
    }

    pub fn set_checked(&mut self, window: &mut Window, checked: bool, theme: &Theme) -> bool {
        if self.checked == checked || !window.is_alive(self.root) {
            return false;
        }
        let prev_x = if self.checked { self.travel } else { 0.0 };
        let next_x = if checked { self.travel } else { 0.0 };
        let (prev_tbg, prev_tb, _, prev_thumb) = switch_colors(theme, self.checked);
        let (tbg, tb, hover_b, thumb_col) = switch_colors(theme, checked);
        self.checked = checked;
        window.set_a11y_value(
            self.root,
            Some(SmolStr::new_static(if checked { "on" } else { "off" })),
        );
        window.set_a11y_toggled(
            self.root,
            Some(if checked {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
        let _ = window.set_visual_style(self.track, border_vis(tbg, px(999.0), tb));
        let _ = window.set_visual_style(self.thumb, bg_vis(thumb_col, px(999.0)));
        if !self.disabled {
            let p = theme.palette;
            window.set_state_style(
                self.track,
                build_indicator_style(
                    theme,
                    self.root,
                    (tbg, tb),
                    (blend_over(p.hover_veil, tbg), hover_b),
                    blend_over(p.active_veil, tbg),
                    None,
                ),
            );
        }
        let dur = theme.motion.hover_duration_s;
        let cur_tr = window.node_motion(self.track);
        window.animate_color(
            Some(self.track),
            PropertyKind::Fill,
            cur_tr.fill.unwrap_or(prev_tbg),
            tbg,
            ColorSpace::Oklab,
            dur,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        );
        window.animate_color(
            Some(self.track),
            PropertyKind::BorderColor,
            cur_tr.border_color.unwrap_or(prev_tb),
            tb,
            ColorSpace::Oklab,
            dur,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        );
        let cur_th = window.node_motion(self.thumb);
        window.animate_color(
            Some(self.thumb),
            PropertyKind::Fill,
            cur_th.fill.unwrap_or(prev_thumb),
            thumb_col,
            ColorSpace::Oklab,
            dur,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        );
        window.animate_scalar(
            Some(self.thumb),
            PropertyKind::TranslateX,
            prev_x,
            next_x,
            TransitionCurve::Spring(SpringConfig::SNAPPY),
            0.0,
        );
        window.mark_paint_dirty(self.track);
        window.mark_paint_dirty(self.thumb);
        true
    }
}

widget_struct! {
    pub struct Switch { label: Option<SmolStr> = None, disabled: bool = false }
    const new(checked: bool => checked: bool = checked)
    setters { into_some label: SmolStr; const disabled: bool; }
}

impl Switch {
    mount_opt!(req_box SwitchHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
    ) -> SwitchHandle {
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
        ctx.set_a11y_toggled(
            row,
            Some(if self.checked {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
        let p = ctx.theme.palette;
        let (tbg, tb, hover_b, thumb_col) = switch_colors(&ctx.theme, self.checked);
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
        if !self.disabled {
            ctx.window.set_state_style(
                track,
                build_indicator_style(
                    &ctx.theme,
                    row,
                    (tbg, tb),
                    (blend_over(p.hover_veil, tbg), hover_b),
                    blend_over(p.active_veil, tbg),
                    None,
                ),
            );
        }
        let dpr = ctx.window.scale().value().max(1.0);
        let pad_px = scale_logical_length(2.0, dpr);
        let thumb_d = (scale_logical_length(16.0, dpr) - pad_px * 2.0).max(1.0);
        let travel = (scale_logical_length(30.0, dpr) - pad_px * 2.0 - thumb_d).max(0.0) / dpr;
        let thumb = ctx.mount_box(
            track,
            ls().height_percent(1.0).aspect_ratio(1.0).flex_shrink(0.0),
            bg_vis(thumb_col, px(999.0)),
        );
        let init_x = if self.checked { travel } else { 0.0 };
        ctx.window.animate_scalar(
            Some(thumb),
            PropertyKind::TranslateX,
            init_x,
            init_x,
            TransitionCurve::Timed {
                duration_s: 0.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        if let Some(lbl) = &self.label {
            ctx.text(row, lbl.clone(), TextRole::Label, p.text_primary);
        }
        SwitchHandle {
            root: row,
            track,
            thumb,
            travel,
            disabled: self.disabled,
            checked: self.checked,
        }
    }
}
