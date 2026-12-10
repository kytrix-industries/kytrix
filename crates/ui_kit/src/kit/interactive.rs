use std::{cell::RefCell, rc::Rc};

use ui_core::{
    animation::{AnimationHandle, PropertyKind},
    app::Window,
    color::Color,
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    style::{NodeStateStyle, StateStyleTarget},
    tree::NodeId,
};

use crate::{
    kit::UiContext,
    theme::{Theme, blend_over},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractiveState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub selected: bool,
    pub disabled: bool,
    pub invalid: bool,
}

impl InteractiveState {
    pub const fn enabled() -> Self {
        Self {
            hovered: false,
            pressed: false,
            focused: false,
            selected: false,
            disabled: false,
            invalid: false,
        }
    }

    pub const fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn with_selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub const fn with_focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub const fn with_invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }
}

pub fn wire_click_handler(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: bool,
    on_activate: impl FnMut() + 'static,
) {
    wire_click_handler_boxed(ctx, node, disabled, Box::new(on_activate));
}

fn wire_click_handler_boxed(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: bool,
    on_activate: Box<dyn FnMut()>,
) {
    if disabled {
        return;
    }
    let cb: Rc<RefCell<Box<dyn FnMut()>>> = Rc::new(RefCell::new(on_activate));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb_clone = Rc::clone(&cb);
        ctx.window
            .interaction
            .on_event(node, phase, move |ev, _| match ev.event {
                RoutedEvent::Click { .. } => {
                    (cb_clone.borrow_mut())();
                    Propagation::Stop
                }
                RoutedEvent::KeyDown {
                    key: KeyCode::Enter | KeyCode::Space,
                    repeat: false,
                    ..
                } => {
                    (cb_clone.borrow_mut())();
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });
    }
}

pub fn attach_button_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    rest_border: Option<Color>,
    has_rim: bool,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let p = ctx.theme.palette;
    let m = ctx.theme.motion;
    let is_primary = rest_bg == p.accent;
    let is_control = rest_bg == p.control;
    let hover_bg = if is_primary {
        p.accent_hover
    } else if is_control {
        Color::hex(0x4B4A57)
    } else if rest_bg.is_transparent() {
        p.hover_veil
    } else {
        blend_over(p.hover_veil, rest_bg)
    };
    let press_bg = if is_primary {
        p.accent_press
    } else if is_control {
        Color::hex(0x34333D)
    } else if rest_bg.is_transparent() {
        p.active_veil
    } else {
        blend_over(p.active_veil, rest_bg)
    };

    let mut rest = StateStyleTarget::default()
        .with_fill(rest_bg)
        .with_scale(1.0);
    let mut hover = StateStyleTarget::default()
        .with_fill(hover_bg)
        .with_scale(1.0);
    let mut pressed = StateStyleTarget::default()
        .with_fill(press_bg)
        .with_scale(m.press_scale);

    if let Some(rb) = rest_border {
        let hover_b = blend_over(Color::srgb(1.0, 1.0, 1.0, 0.03), rb);
        let press_b = blend_over(Color::srgb(0.0, 0.0, 0.0, 0.12), rb);
        rest = rest.with_border_color(rb);
        hover = hover.with_border_color(hover_b);
        pressed = pressed.with_border_color(press_b);
    }

    if has_rim {
        rest = rest.with_rim_boost(1.0);
        hover = hover.with_rim_boost(m.rim_boost_hover);
        pressed = pressed.with_rim_boost(m.rim_boost_press);
    }

    ctx.window.set_state_style(
        node,
        NodeStateStyle::default()
            .with_rest(rest)
            .with_hover(hover)
            .with_pressed(pressed)
            .with_focus_ring(ctx.theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
}

pub fn attach_row_motion(ctx: &mut UiContext<'_>, node: NodeId, rest_bg: Color, disabled: bool) {
    if disabled {
        return;
    }
    let p = ctx.theme.palette;
    let m = ctx.theme.motion;
    let hover_bg = if rest_bg.is_transparent() {
        p.hover_veil
    } else {
        blend_over(p.hover_veil, rest_bg)
    };
    let press_bg = if rest_bg.is_transparent() {
        p.active_veil
    } else {
        blend_over(p.active_veil, rest_bg)
    };
    ctx.window.set_state_style(
        node,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(rest_bg))
            .with_hover(StateStyleTarget::default().with_fill(hover_bg))
            .with_pressed(StateStyleTarget::default().with_fill(press_bg))
            .with_focus_ring(ctx.theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
}

pub fn attach_input_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    rest_border: Color,
    invalid: bool,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let p = ctx.theme.palette;
    let m = ctx.theme.motion;
    let hover_border = if invalid {
        p.danger
    } else {
        p.text_muted.with_opacity(0.48)
    };
    let focus_border = if invalid { p.danger } else { p.accent };
    let hover_bg = blend_over(Color::srgb(1.0, 1.0, 1.0, 0.012), rest_bg);
    ctx.window.set_state_style(
        node,
        NodeStateStyle::default()
            .with_rest(
                StateStyleTarget::default()
                    .with_fill(rest_bg)
                    .with_border_color(rest_border),
            )
            .with_hover(
                StateStyleTarget::default()
                    .with_fill(hover_bg)
                    .with_border_color(hover_border),
            )
            .with_focused(
                StateStyleTarget::default()
                    .with_fill(rest_bg)
                    .with_border_color(focus_border),
            )
            .with_focus_ring(ctx.theme.focus_ring())
            .with_focus_within(true)
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
}

pub fn attach_swatch_motion(ctx: &mut UiContext<'_>, node: NodeId, disabled: bool) {
    if disabled {
        return;
    }
    let m = ctx.theme.motion;
    ctx.window.set_state_style(
        node,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_scale(1.0))
            .with_hover(StateStyleTarget::default().with_scale(1.08))
            .with_pressed(StateStyleTarget::default().with_scale(0.95))
            .with_focus_ring(ctx.theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayDirection {
    #[default]
    Center,
    FromTop,
    FromBottom,
    FromLeft,
    FromRight,
}

impl OverlayDirection {
    fn enter_offset(self, dist: f32) -> (f32, f32) {
        match self {
            Self::Center => (0.0, dist),
            Self::FromTop => (0.0, -dist),
            Self::FromBottom => (0.0, dist),
            Self::FromLeft => (-dist, 0.0),
            Self::FromRight => (dist, 0.0),
        }
    }

    fn exit_offset(self, dist: f32) -> (f32, f32) {
        self.enter_offset(dist)
    }
}

pub struct OverlayTransition;

impl OverlayTransition {
    pub fn animate_enter(
        ctx: &mut UiContext<'_>,
        node: NodeId,
        direction: OverlayDirection,
    ) -> AnimationHandle {
        let m = ctx.theme.motion;
        let curve = m.overlay_curve;
        let (dx, dy) = direction.enter_offset(m.overlay_enter_offset_px);
        let h_op = ctx.window.timeline.start_scalar(
            Some(node),
            PropertyKind::Opacity,
            0.0,
            1.0,
            curve,
            0.0,
        );
        ctx.window.timeline.start_scalar(
            Some(node),
            PropertyKind::ScaleX,
            m.overlay_scale_from,
            1.0,
            curve,
            0.0,
        );
        ctx.window.timeline.start_scalar(
            Some(node),
            PropertyKind::ScaleY,
            m.overlay_scale_from,
            1.0,
            curve,
            0.0,
        );
        if dx.abs() > 0.01 {
            ctx.window.timeline.start_scalar(
                Some(node),
                PropertyKind::TranslateX,
                dx,
                0.0,
                curve,
                0.0,
            );
        }
        if dy.abs() > 0.01 {
            ctx.window.timeline.start_scalar(
                Some(node),
                PropertyKind::TranslateY,
                dy,
                0.0,
                curve,
                0.0,
            );
        }
        ctx.window.mark_scene_dirty();
        h_op
    }

    pub fn animate_scrim_enter(ctx: &mut UiContext<'_>, scrim: NodeId) -> AnimationHandle {
        let curve = ctx.theme.motion.overlay_curve;
        let handle = ctx.window.timeline.start_scalar(
            Some(scrim),
            PropertyKind::Opacity,
            0.0,
            1.0,
            curve,
            0.0,
        );
        ctx.window.mark_scene_dirty();
        handle
    }

    pub fn animate_exit_and_remove(
        window: &mut Window,
        node: NodeId,
        theme: &Theme,
        direction: OverlayDirection,
    ) {
        if !window.tree.is_alive(node) {
            return;
        }
        if theme.config.reduce_motion || window.timeline.reduce_motion() {
            window.remove_node(node);
            return;
        }
        let m = theme.motion;
        let curve = m.overlay_exit_curve;
        let snap = window.timeline.node_motion(node);
        let from_op = snap.opacity.unwrap_or(1.0);
        let (dx, dy) = direction.exit_offset(m.overlay_exit_offset_px);
        let handle = window.timeline.start_scalar(
            Some(node),
            PropertyKind::Opacity,
            from_op,
            0.0,
            curve,
            0.0,
        );
        window.timeline.start_scalar(
            Some(node),
            PropertyKind::ScaleX,
            snap.scale.x,
            m.overlay_scale_from,
            curve,
            0.0,
        );
        window.timeline.start_scalar(
            Some(node),
            PropertyKind::ScaleY,
            snap.scale.y,
            m.overlay_scale_from,
            curve,
            0.0,
        );
        if dx.abs() > 0.01 {
            window.timeline.start_scalar(
                Some(node),
                PropertyKind::TranslateX,
                snap.translate.x,
                dx,
                curve,
                0.0,
            );
        }
        if dy.abs() > 0.01 {
            window.timeline.start_scalar(
                Some(node),
                PropertyKind::TranslateY,
                snap.translate.y,
                dy,
                curve,
                0.0,
            );
        }
        window.schedule_exit_removal(node, handle);
    }

    pub fn animate_scrim_exit_and_remove(
        window: &mut Window,
        scrim: NodeId,
        panel: Option<NodeId>,
        theme: &Theme,
        direction: OverlayDirection,
    ) {
        if !window.tree.is_alive(scrim) {
            return;
        }
        if theme.config.reduce_motion || window.timeline.reduce_motion() {
            window.remove_node(scrim);
            return;
        }
        let m = theme.motion;
        let curve = m.overlay_exit_curve;
        let scrim_snap = window.timeline.node_motion(scrim);
        let handle = window.timeline.start_scalar(
            Some(scrim),
            PropertyKind::Opacity,
            scrim_snap.opacity.unwrap_or(1.0),
            0.0,
            curve,
            0.0,
        );
        if let Some(p) = panel
            && window.tree.is_alive(p)
        {
            let snap = window.timeline.node_motion(p);
            let (dx, dy) = direction.exit_offset(m.overlay_exit_offset_px);
            window.timeline.start_scalar(
                Some(p),
                PropertyKind::ScaleX,
                snap.scale.x,
                m.overlay_scale_from,
                curve,
                0.0,
            );
            window.timeline.start_scalar(
                Some(p),
                PropertyKind::ScaleY,
                snap.scale.y,
                m.overlay_scale_from,
                curve,
                0.0,
            );
            if dx.abs() > 0.01 {
                window.timeline.start_scalar(
                    Some(p),
                    PropertyKind::TranslateX,
                    snap.translate.x,
                    dx,
                    curve,
                    0.0,
                );
            }
            if dy.abs() > 0.01 {
                window.timeline.start_scalar(
                    Some(p),
                    PropertyKind::TranslateY,
                    snap.translate.y,
                    dy,
                    curve,
                    0.0,
                );
            }
        }
        window.schedule_exit_removal(scrim, handle);
    }
}
