use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::Window,
    color::Color,
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::{UiContext, bg_vis, border_vis, col_g, ls, row_c},
        icon::{Icon, IconName},
        interactive::{is_activate, state_target},
    },
    math::{LogicalEdges, LogicalPx, px, scale_logical_length},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};

fn wire_gated_toggle(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: Rc<Cell<bool>>,
    on_toggle: Box<dyn FnMut()>,
) {
    let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_toggle));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        let disabled = Rc::clone(&disabled);
        ctx.window.on_event(node, phase, move |ev, _| {
            if is_activate(&ev.event) {
                if !disabled.get() {
                    (cb.borrow_mut())();
                }
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

fn mount_toggle_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    role: accesskit::Role,
    label: SmolStr,
    value: &'static str,
    gap_x: f32,
    disabled: &Rc<Cell<bool>>,
    on_toggle: Box<dyn FnMut()>,
) -> NodeId {
    let is_dis = disabled.get();
    let vis = if is_dis {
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
        is_dis,
        Cursor::Pointer,
    );
    if !is_dis {
        ctx.set_focus_ring_only(row);
    }
    wire_gated_toggle(ctx, row, Rc::clone(disabled), on_toggle);
    row
}

fn set_row_disabled(window: &mut Window, row: NodeId, disabled: bool, theme: &Theme) {
    let vis = if disabled {
        VisualStyle::default().with_opacity(0.45)
    } else {
        VisualStyle::default()
    };
    let _ = window.set_visual_style(row, vis);
    window.set_focus_policy(
        row,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        row,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
    window.set_state_style(
        row,
        if disabled {
            NodeStateStyle::default()
        } else {
            let m = theme.motion;
            NodeStateStyle::default()
                .with_focus_ring(theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s)
        },
    );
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
        .with_rest(state_target(rest.0, Some(rest.1), Some(1.0)))
        .with_hover(state_target(hover.0, Some(hover.1), Some(1.0)))
        .with_pressed(state_target(press_bg, press_b, Some(m.press_scale)))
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
            (p.input_well, p.border_default),
            (
                blend_over(p.hover_veil, p.input_well),
                p.border_glass_rim_strong,
            ),
            blend_over(p.active_veil, p.input_well),
            p.border_default,
        )
    }
}

fn checkbox_dims(theme: &Theme, size: ControlSize) -> (LogicalPx, LogicalPx, LogicalPx) {
    let g = theme.control_geom;
    match size {
        ControlSize::Xs => (g.check_size_xs, theme.radius.base, px(10.0)),
        ControlSize::Sm | ControlSize::Md => (g.check_size, theme.radius.base, px(12.0)),
    }
}

fn checkbox_box_layout(box_sz: LogicalPx) -> LayoutStyle {
    row_c(0.0)
        .size(box_sz, box_sz)
        .justify_center()
        .align_center()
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

#[derive(Clone, Debug)]
pub struct CheckboxHandle {
    root: NodeId,
    box_node: NodeId,
    check_node: NodeId,
    dash_node: NodeId,
    size: ControlSize,
    disabled: Rc<Cell<bool>>,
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
    pub fn disabled(&self) -> bool {
        self.disabled.get()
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
        let (box_sz, box_r, glyph_sz) = checkbox_dims(theme, self.size);
        let (rest, hover, pbg, pb) = checkbox_palette(theme, state);
        let _ = window.set_layout_style(self.box_node, checkbox_box_layout(box_sz));
        let _ = window.set_visual_style(self.box_node, border_vis(rest.0, box_r, rest.1));
        if !self.disabled.get() {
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
                theme.motion.hover_duration_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
        }
        let show_check = matches!(state, CheckState::Checked);
        let show_dash = matches!(state, CheckState::Indeterminate);
        let _ = window.set_layout_style(
            self.check_node,
            if show_check {
                ls().size(glyph_sz, glyph_sz).flex_shrink(0.0)
            } else {
                ls().size(glyph_sz, glyph_sz)
                    .flex_shrink(0.0)
                    .display_none()
            },
        );
        let _ = window.set_layout_style(
            self.dash_node,
            if show_dash {
                ls().size(glyph_sz, glyph_sz).flex_shrink(0.0)
            } else {
                ls().size(glyph_sz, glyph_sz)
                    .flex_shrink(0.0)
                    .display_none()
            },
        );
        window.mark_layout_dirty(self.box_node);
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        set_row_disabled(window, self.root, disabled, theme);
        if disabled {
            window.set_state_style(self.box_node, NodeStateStyle::default());
        } else {
            let (rest, hover, pbg, pb) = checkbox_palette(theme, self.state);
            window.set_state_style(
                self.box_node,
                build_indicator_style(theme, self.root, rest, hover, pbg, Some(pb)),
            );
        }
        true
    }
}

widget_struct! {
    pub struct Checkbox {
        size: ControlSize = ControlSize::Sm,
        disabled: bool = false,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into(), state: CheckState => state: CheckState = state)
    setters {
        const size: ControlSize;
        const disabled: bool;
    }
}

impl Checkbox {
    mount_opt!(req_box CheckboxHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
    ) -> CheckboxHandle {
        let disabled = Rc::new(Cell::new(self.disabled));
        let row = mount_toggle_row(
            ctx,
            parent,
            accesskit::Role::CheckBox,
            self.label.clone(),
            check_state_a11y(self.state),
            ctx.theme.spacing.sm.0,
            &disabled,
            on_toggle,
        );
        ctx.set_a11y_toggled(row, Some(check_state_toggled(self.state)));
        let p = ctx.theme.palette;
        let (box_sz, box_r, glyph_sz) = checkbox_dims(&ctx.theme, self.size);
        let (rest, hover, pbg, pb) = checkbox_palette(&ctx.theme, self.state);
        let box_node = ctx.box_bordered(row, checkbox_box_layout(box_sz), rest.0, box_r, rest.1);
        ctx.set_pointer_transparent(box_node);
        if !self.disabled {
            ctx.window.set_state_style(
                box_node,
                build_indicator_style(&ctx.theme, row, rest, hover, pbg, Some(pb)),
            );
        }
        let check_node = Icon::new(IconName::Check)
            .size(glyph_sz)
            .color(p.on_accent)
            .mount(ctx, box_node);
        ctx.set_pointer_transparent(check_node);
        if !matches!(self.state, CheckState::Checked) {
            ctx.set_layout_style(
                check_node,
                ls().size(glyph_sz, glyph_sz)
                    .flex_shrink(0.0)
                    .display_none(),
            );
        }
        let dash_node = Icon::new(IconName::Minus)
            .size(glyph_sz)
            .color(p.on_accent)
            .mount(ctx, box_node);
        ctx.set_pointer_transparent(dash_node);
        if !matches!(self.state, CheckState::Indeterminate) {
            ctx.set_layout_style(
                dash_node,
                ls().size(glyph_sz, glyph_sz)
                    .flex_shrink(0.0)
                    .display_none(),
            );
        }
        let lbl = ctx.text(
            row,
            self.label.clone(),
            self.size.text_role(),
            p.text_primary,
        );
        ctx.set_pointer_transparent(lbl);
        CheckboxHandle {
            root: row,
            box_node,
            check_node,
            dash_node,
            size: self.size,
            disabled,
            state: self.state,
        }
    }
}

fn switch_colors(theme: &Theme, checked: bool) -> (Color, Color, Color, Color) {
    let p = theme.palette;
    if checked {
        (p.accent, p.accent, p.accent_hover, p.on_accent)
    } else {
        (
            p.control,
            p.border_default,
            p.border_glass_rim_strong,
            p.text_secondary,
        )
    }
}

fn switch_dims(theme: &Theme, size: ControlSize) -> (LogicalPx, LogicalPx, LogicalPx, LogicalPx) {
    let g = theme.control_geom;
    let w = match size {
        ControlSize::Xs => g.switch_width_xs,
        ControlSize::Sm | ControlSize::Md => g.switch_width,
    };
    (w, g.switch_height, g.switch_thumb, g.switch_inset)
}

#[derive(Clone, Debug)]
pub struct SwitchHandle {
    root: NodeId,
    track: NodeId,
    thumb: NodeId,
    travel: f32,
    disabled: Rc<Cell<bool>>,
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
    pub fn disabled(&self) -> bool {
        self.disabled.get()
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
        let _ = window.set_visual_style(self.track, border_vis(tbg, theme.radius.pill, tb));
        let _ = window.set_visual_style(self.thumb, bg_vis(thumb_col, theme.radius.pill));
        if !self.disabled.get() {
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

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        set_row_disabled(window, self.root, disabled, theme);
        if disabled {
            window.set_state_style(self.track, NodeStateStyle::default());
        } else {
            let p = theme.palette;
            let (tbg, tb, hover_b, _) = switch_colors(theme, self.checked);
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
        true
    }
}

widget_struct! {
    pub struct Switch {
        label: Option<SmolStr> = None,
        size: ControlSize = ControlSize::Sm,
        disabled: bool = false,
    }
    const new(checked: bool => checked: bool = checked)
    setters {
        into_some label: SmolStr;
        const size: ControlSize;
        const disabled: bool;
    }
}

impl Switch {
    mount_opt!(req_box SwitchHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
    ) -> SwitchHandle {
        let disabled = Rc::new(Cell::new(self.disabled));
        let row = mount_toggle_row(
            ctx,
            parent,
            accesskit::Role::Switch,
            self.label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("switch")),
            if self.checked { "on" } else { "off" },
            ctx.theme.spacing.sm.0,
            &disabled,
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
        let (sw_w, sw_h, thumb_sz, inset) = switch_dims(&ctx.theme, self.size);
        let (tbg, tb, hover_b, thumb_col) = switch_colors(&ctx.theme, self.checked);
        let track = ctx.box_bordered(
            row,
            row_c(0.0)
                .size(sw_w, sw_h)
                .padding(LogicalEdges::all(inset))
                .flex_shrink(0.0),
            tbg,
            ctx.theme.radius.pill,
            tb,
        );
        ctx.set_pointer_transparent(track);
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
        let pad_px = scale_logical_length(inset.0, dpr);
        let thumb_d = scale_logical_length(thumb_sz.0, dpr).max(1.0);
        let travel = (scale_logical_length(sw_w.0, dpr) - pad_px * 2.0 - thumb_d).max(0.0) / dpr;
        let thumb = ctx.mount_box(
            track,
            ls().size(thumb_sz, thumb_sz).flex_shrink(0.0),
            bg_vis(thumb_col, ctx.theme.radius.pill),
        );
        ctx.set_pointer_transparent(thumb);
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
            let t = ctx.text(row, lbl.clone(), self.size.text_role(), p.text_primary);
            ctx.set_pointer_transparent(t);
        }
        SwitchHandle {
            root: row,
            track,
            thumb,
            travel,
            disabled,
            checked: self.checked,
        }
    }
}

fn radio_dims(theme: &Theme, size: ControlSize) -> (LogicalPx, LogicalPx) {
    let g = theme.control_geom;
    match size {
        ControlSize::Xs => (g.check_size_xs, px(4.0)),
        ControlSize::Sm | ControlSize::Md => (g.check_size, px(6.0)),
    }
}

fn radio_ring_palette(
    theme: &Theme,
    selected: bool,
) -> ((Color, Color), (Color, Color), Color, Color) {
    let p = theme.palette;
    if selected {
        (
            (p.accent_soft, p.accent),
            (p.accent_soft, p.accent_hover),
            p.accent_soft,
            p.accent_press,
        )
    } else {
        (
            (p.input_well, p.border_default),
            (
                blend_over(p.hover_veil, p.input_well),
                p.border_glass_rim_strong,
            ),
            blend_over(p.active_veil, p.input_well),
            p.border_default,
        )
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct RadioOption {
        description: Option<SmolStr> = None,
        disabled: bool = false,
    }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some description: SmolStr;
        const disabled: bool;
    }
}

#[derive(Clone, Copy, Debug)]
struct RadioItemNodes {
    item: NodeId,
    ring: NodeId,
    dot: NodeId,
    desc_node: Option<NodeId>,
    card_style: bool,
    item_disabled: bool,
}

#[derive(Clone, Debug)]
pub struct RadioGroupHandle {
    root: NodeId,
    items: Vec<RadioItemNodes>,
    size: ControlSize,
    selected: Rc<Cell<Option<usize>>>,
    disabled: Rc<Cell<bool>>,
}

impl RadioGroupHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected.get()
    }

    pub fn disabled(&self) -> bool {
        self.disabled.get()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Option<usize>,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next = selected.filter(|&i| i < self.items.len());
        let prev = self.selected.get();
        if prev == next {
            return false;
        }
        self.selected.set(next);
        let grp_dis = self.disabled.get();
        if let Some(p_idx) = prev {
            apply_radio_item(
                window,
                theme,
                self.items[p_idx],
                self.size,
                false,
                grp_dis || self.items[p_idx].item_disabled,
            );
        }
        if let Some(n_idx) = next {
            apply_radio_item(
                window,
                theme,
                self.items[n_idx],
                self.size,
                true,
                grp_dis || self.items[n_idx].item_disabled,
            );
        }
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        let cur = self.selected.get();
        for (idx, &item) in self.items.iter().enumerate() {
            apply_radio_item(
                window,
                theme,
                item,
                self.size,
                cur == Some(idx),
                disabled || item.item_disabled,
            );
        }
        true
    }
}

fn apply_radio_item(
    window: &mut Window,
    theme: &Theme,
    nodes: RadioItemNodes,
    size: ControlSize,
    selected: bool,
    disabled: bool,
) {
    if !window.is_alive(nodes.item) {
        return;
    }
    let p = theme.palette;
    window.set_a11y_toggled(
        nodes.item,
        Some(if selected {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        }),
    );
    window.set_focus_policy(
        nodes.item,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        nodes.item,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
    let mut item_vis = if nodes.card_style {
        if selected {
            border_vis(p.accent_soft, theme.radius.base, p.accent_border)
        } else {
            theme.surface_visual(SurfaceRole::SectionCard)
        }
    } else {
        VisualStyle::default()
    };
    if disabled {
        item_vis = item_vis.with_opacity(0.45);
    }
    let _ = window.set_visual_style(nodes.item, item_vis);
    let m = theme.motion;
    window.set_state_style(
        nodes.item,
        if disabled {
            NodeStateStyle::default()
        } else {
            NodeStateStyle::default()
                .with_focus_ring(theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s)
        },
    );
    let (rest, hover, pbg, pb) = radio_ring_palette(theme, selected);
    let _ = window.set_visual_style(nodes.ring, border_vis(rest.0, theme.radius.pill, rest.1));
    window.set_state_style(
        nodes.ring,
        if disabled {
            NodeStateStyle::default()
        } else {
            build_indicator_style(theme, nodes.item, rest, hover, pbg, Some(pb))
        },
    );
    let (_, dot_sz) = radio_dims(theme, size);
    let _ = window.set_layout_style(
        nodes.dot,
        if selected {
            ls().size(dot_sz, dot_sz).flex_shrink(0.0)
        } else {
            ls().size(dot_sz, dot_sz).flex_shrink(0.0).display_none()
        },
    );
    if let Some(desc_node) = nodes.desc_node
        && let Some(mut c) = window.text_content(desc_node).cloned()
    {
        let mut style = c.style_override.clone().unwrap_or_default();
        style.color = if selected {
            p.text_secondary
        } else {
            p.text_muted
        };
        c.style_override = Some(style);
        c.version = c.version.wrapping_add(1);
        window.set_text_content_paint_only(desc_node, c);
    }
}

widget_struct! {
    pub struct RadioGroup {
        size: ControlSize = ControlSize::Sm,
        horizontal: bool = false,
        card_style: bool = false,
        disabled: bool = false,
        a11y_label: SmolStr = SmolStr::new_static("radio group"),
    }
    new(options: Vec<RadioOption> => options: Vec<RadioOption> = options, selected: Option<usize> => selected: Option<usize> = selected)
    setters {
        const size: ControlSize;
        const horizontal: bool;
        const card_style: bool;
        const disabled: bool;
        into a11y_label: SmolStr;
    }
}

impl RadioGroup {
    mount_opt!(rc RadioGroupHandle, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> RadioGroupHandle {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let root_lay = if self.horizontal {
            row_c(sp.md.0).wrap()
        } else {
            col_g(sp.sm.0).width_percent(1.0)
        };
        let root = ctx.mount_box_plain(parent, root_lay);
        ctx.set_a11y(
            root,
            accesskit::Role::RadioGroup,
            self.a11y_label.clone(),
            None,
        );
        let group_disabled = Rc::new(Cell::new(self.disabled));
        let sel_cell = Rc::new(Cell::new(self.selected.filter(|&i| i < self.options.len())));
        let (ring_sz, dot_sz) = radio_dims(&ctx.theme, self.size);
        let mut items = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = sel_cell.get() == Some(idx);
            let is_dis = self.disabled || opt.disabled;
            let mut item_vis = if self.card_style {
                if is_sel {
                    border_vis(p.accent_soft, ctx.theme.radius.base, p.accent_border)
                } else {
                    ctx.theme.surface_visual(SurfaceRole::SectionCard)
                }
            } else {
                VisualStyle::default()
            };
            if is_dis {
                item_vis = item_vis.with_opacity(0.45);
            }
            let item_lay = if self.card_style {
                row_c(sp.sm.0)
                    .padding(LogicalEdges::xy(sp.md, sp.sm))
                    .align_center()
            } else {
                row_c(sp.sm.0).align_center()
            };
            let item_lay = if !self.horizontal && self.card_style {
                item_lay.width_percent(1.0)
            } else {
                item_lay
            };
            let item = ctx.mount_box(root, item_lay, item_vis);
            ctx.configure_interactive(
                item,
                accesskit::Role::RadioButton,
                opt.label.clone(),
                None,
                is_dis,
                Cursor::Pointer,
            );
            ctx.set_a11y_toggled(
                item,
                Some(if is_sel {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                }),
            );
            if !is_dis {
                ctx.set_focus_ring_only(item);
            }
            let (rest, hover, pbg, pb) = radio_ring_palette(&ctx.theme, is_sel);
            let ring = ctx.box_bordered(
                item,
                row_c(0.0)
                    .size(ring_sz, ring_sz)
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                rest.0,
                ctx.theme.radius.pill,
                rest.1,
            );
            ctx.set_pointer_transparent(ring);
            if !is_dis {
                ctx.window.set_state_style(
                    ring,
                    build_indicator_style(&ctx.theme, item, rest, hover, pbg, Some(pb)),
                );
            }
            let dot = ctx.box_bg(
                ring,
                if is_sel {
                    ls().size(dot_sz, dot_sz).flex_shrink(0.0)
                } else {
                    ls().size(dot_sz, dot_sz).flex_shrink(0.0).display_none()
                },
                p.accent,
                ctx.theme.radius.pill,
            );
            ctx.set_pointer_transparent(dot);
            let text_col = ctx.mount_box_plain(item, col_g(sp.xxs.0));
            ctx.set_pointer_transparent(text_col);
            let lbl = ctx.text(
                text_col,
                opt.label.clone(),
                self.size.text_role(),
                p.text_primary,
            );
            ctx.set_pointer_transparent(lbl);
            let desc_node = opt.description.as_ref().map(|desc| {
                let desc_col = if is_sel {
                    p.text_secondary
                } else {
                    p.text_muted
                };
                let d = ctx.text(text_col, desc.clone(), TextRole::Meta, desc_col);
                ctx.set_pointer_transparent(d);
                d
            });
            if let Some(cb) = &shared {
                let cb = Rc::clone(cb);
                let grp_dis = Rc::clone(&group_disabled);
                wire_gated_toggle(ctx, item, grp_dis, Box::new(move || (cb.borrow_mut())(idx)));
            }
            items.push(RadioItemNodes {
                item,
                ring,
                dot,
                desc_node,
                card_style: self.card_style,
                item_disabled: opt.disabled,
            });
        }
        if let Some(cb) = shared
            && items.len() > 1
        {
            let count = items.len();
            let grp_dis = Rc::clone(&group_disabled);
            let sel = Rc::clone(&sel_cell);
            let item_nodes: Vec<NodeId> = items.iter().map(|i| i.item).collect();
            let item_disabled: Vec<bool> = items.iter().map(|i| i.item_disabled).collect();
            ctx.window
                .on_event(root, EventPhase::Bubble, move |ev, win| {
                    if grp_dis.get() {
                        return Propagation::Continue;
                    }
                    let RoutedEvent::KeyDown {
                        key, repeat: false, ..
                    } = ev.event
                    else {
                        return Propagation::Continue;
                    };
                    let cur = sel.get().unwrap_or(0).min(count - 1);
                    let step = match key {
                        KeyCode::ArrowDown | KeyCode::ArrowRight => 1isize,
                        KeyCode::ArrowUp | KeyCode::ArrowLeft => -1isize,
                        _ => return Propagation::Continue,
                    };
                    for off in 1..=count {
                        let cand = ((cur as isize + step * off as isize).rem_euclid(count as isize))
                            as usize;
                        if !item_disabled[cand] {
                            let _ = win.focus_node(item_nodes[cand], true);
                            (cb.borrow_mut())(cand);
                            return Propagation::Stop;
                        }
                    }
                    Propagation::Continue
                });
        }
        RadioGroupHandle {
            root,
            items,
            size: self.size,
            selected: sel_cell,
            disabled: group_disabled,
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct RadioCard {
        description: Option<SmolStr> = None,
        selected: bool = false,
        disabled: bool = false,
        size: ControlSize = ControlSize::Sm,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some description: SmolStr;
        const selected: bool;
        const disabled: bool;
        const size: ControlSize;
    }
}

impl RadioCard {
    mount_opt!(box RadioGroupHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Box<dyn FnMut()>>,
    ) -> RadioGroupHandle {
        let mut opt = RadioOption::new(self.label.clone(), self.label.clone());
        opt.description = self.description.clone();
        opt.disabled = self.disabled;
        let group = RadioGroup::new(vec![opt], self.selected.then_some(0))
            .size(self.size)
            .card_style(true)
            .disabled(self.disabled);
        match on_select {
            Some(mut cb) => group.mount_with(ctx, parent, move |_| cb()),
            None => group.mount(ctx, parent),
        }
    }
}
