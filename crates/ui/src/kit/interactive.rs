use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{
    animation::{AnimationHandle, PropertyKind, TransitionCurve},
    app::Window,
    color::Color,
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalPoint, px},
    style::{NodeStateStyle, ShadowStyle, StateStyleTarget},
    theme::{Theme, blend_over},
    tree::NodeId,
};

pub(crate) fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click { .. }
            | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                repeat: false,
                ..
            }
    )
}

pub fn wire_click_handler(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: bool,
    on_activate: impl FnMut() + 'static,
) {
    wire_click_dyn(ctx, node, disabled, Rc::new(RefCell::new(on_activate)));
}

fn wire_click_dyn(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: bool,
    cb: Rc<RefCell<dyn FnMut()>>,
) {
    if disabled {
        return;
    }
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        ctx.window.on_event(node, phase, move |ev, _| {
            if is_activate(&ev.event) {
                (cb.borrow_mut())();
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

pub(crate) fn wire_scroll_bubble(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    cb: Rc<RefCell<dyn FnMut(f32)>>,
) {
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        ctx.window.on_event(node, phase, move |ev, _| {
            if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                && delta_y.is_finite()
                && delta_y != 0.0
            {
                (cb.borrow_mut())(delta_y);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }
}

pub(crate) fn wire_roving_keys(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    count: usize,
    current: Rc<Cell<usize>>,
    cb: Rc<RefCell<dyn FnMut(usize)>>,
) {
    if count <= 1 {
        return;
    }
    ctx.window.on_event(node, EventPhase::Bubble, move |ev, _| {
        if let RoutedEvent::KeyDown {
            key, repeat: false, ..
        } = ev.event
        {
            let cur = current.get().min(count - 1);
            let next = match key {
                KeyCode::ArrowRight => Some((cur + 1) % count),
                KeyCode::ArrowLeft => Some((cur + count - 1) % count),
                KeyCode::Home => Some(0),
                KeyCode::End => Some(count - 1),
                _ => None,
            };
            if let Some(n) = next {
                (cb.borrow_mut())(n);
                return Propagation::Stop;
            }
        }
        Propagation::Continue
    });
}

pub(crate) fn state_target(
    fill: Color,
    border: Option<Color>,
    scale: Option<f32>,
) -> StateStyleTarget {
    StateStyleTarget {
        fill: Some(fill),
        border_color: border,
        scale,
        ..Default::default()
    }
}
pub(crate) fn st_bg(fill: Color) -> StateStyleTarget {
    state_target(fill, None, None)
}
pub(crate) fn st_b(fill: Color, border: Color) -> StateStyleTarget {
    state_target(fill, Some(border), None)
}

fn resolve_glass_interaction_fills(theme: &Theme, rest_bg: Color) -> (Color, Color) {
    let p = theme.palette;
    if rest_bg == p.accent {
        (p.accent_hover, p.accent_press)
    } else if rest_bg == p.control {
        (p.control_hover, p.control_press)
    } else if rest_bg == p.accent_soft {
        (p.accent_soft_hover, p.accent_soft_press)
    } else if rest_bg == p.market_up_soft {
        (
            p.market_up.with_opacity(0.15),
            p.market_up.with_opacity(0.05),
        )
    } else if rest_bg == p.market_down_soft {
        (
            p.market_down.with_opacity(0.15),
            p.market_down.with_opacity(0.05),
        )
    } else if rest_bg == p.danger_soft {
        (p.danger.with_opacity(0.15), p.danger.with_opacity(0.05))
    } else if rest_bg.is_transparent() {
        (p.hover_veil, p.active_veil)
    } else {
        (
            blend_over(p.hover_veil, rest_bg),
            blend_over(p.active_veil, rest_bg),
        )
    }
}

pub(crate) fn build_button_state_style(
    theme: &Theme,
    rest_bg: Color,
    rest_b: Option<Color>,
) -> NodeStateStyle {
    let m = theme.motion;
    let (hbg, pbg) = resolve_glass_interaction_fills(theme, rest_bg);
    NodeStateStyle::default()
        .with_rest(state_target(rest_bg, rest_b, None))
        .with_hover(state_target(hbg, rest_b, None))
        .with_pressed(state_target(pbg, rest_b, None))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

pub fn attach_button_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    rest_b: Option<Color>,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let st = build_button_state_style(&ctx.theme, rest_bg, rest_b);
    ctx.window.set_state_style(node, st);
}

pub fn attach_row_motion(ctx: &mut UiContext<'_>, node: NodeId, rest_bg: Color, disabled: bool) {
    if disabled {
        return;
    }
    let (hbg, pbg) = resolve_glass_interaction_fills(&ctx.theme, rest_bg);
    let st = NodeStateStyle::default()
        .with_rest(st_bg(rest_bg))
        .with_hover(st_bg(hbg))
        .with_pressed(st_bg(pbg))
        .with_focus_ring(ctx.theme.focus_ring());
    ctx.set_state(node, st);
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
    let hb = if invalid { p.danger } else { rest_border };
    let fb = if invalid { p.danger } else { p.accent };
    let glow = ShadowStyle {
        offset: LogicalPoint::ZERO,
        blur: px(6.0),
        spread: px(1.0),
        color: fb.with_opacity(0.18),
    };
    let st = NodeStateStyle::default()
        .with_rest(st_b(rest_bg, rest_border))
        .with_hover(st_b(p.input_hover, hb))
        .with_focused(st_b(rest_bg, fb).with_shadow(glow))
        .with_focus_within(true);
    ctx.set_state(node, st);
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
    fn offset(self, d: f32) -> (f32, f32) {
        match self {
            Self::Center | Self::FromBottom => (0.0, d),
            Self::FromTop => (0.0, -d),
            Self::FromLeft => (-d, 0.0),
            Self::FromRight => (d, 0.0),
        }
    }
}

pub struct OverlayTransition;

fn animate_panel(
    w: &mut Window,
    n: NodeId,
    sf: (f32, f32),
    st: f32,
    tx: (f32, f32),
    ty: (f32, f32),
    c: TransitionCurve,
) {
    for (p, a, b, always) in [
        (PropertyKind::ScaleX, sf.0, st, true),
        (PropertyKind::ScaleY, sf.1, st, true),
        (PropertyKind::TranslateX, tx.0, tx.1, false),
        (PropertyKind::TranslateY, ty.0, ty.1, false),
    ] {
        if always || (a - b).abs() > 0.01 {
            w.animate_scalar(Some(n), p, a, b, c, 0.0);
        }
    }
}

impl OverlayTransition {
    pub fn animate_enter(
        ctx: &mut UiContext<'_>,
        node: NodeId,
        direction: OverlayDirection,
    ) -> AnimationHandle {
        let m = ctx.theme.motion;
        let (dx, dy) = direction.offset(m.overlay_enter_offset_px);
        let h = Self::animate_scrim_enter(ctx, node);
        animate_panel(
            ctx.window,
            node,
            (m.overlay_scale_from, m.overlay_scale_from),
            1.0,
            (dx, 0.0),
            (dy, 0.0),
            m.overlay_curve,
        );
        h
    }
    pub fn animate_scrim_enter(ctx: &mut UiContext<'_>, scrim: NodeId) -> AnimationHandle {
        let h = ctx.window.animate_scalar(
            Some(scrim),
            PropertyKind::Opacity,
            0.0,
            1.0,
            ctx.theme.motion.overlay_curve,
            0.0,
        );
        ctx.window.mark_scene_dirty();
        h
    }
    pub fn animate_exit_and_remove(
        window: &mut Window,
        node: NodeId,
        theme: &Theme,
        direction: OverlayDirection,
    ) {
        Self::animate_scrim_exit_and_remove(window, node, Some(node), theme, direction);
    }
    pub fn animate_scrim_exit_and_remove(
        window: &mut Window,
        root: NodeId,
        panel: Option<NodeId>,
        theme: &Theme,
        direction: OverlayDirection,
    ) {
        if !window.is_alive(root) {
            return;
        }
        if theme.config.reduce_motion || window.reduce_motion() {
            window.remove_node(root);
            return;
        }
        let m = theme.motion;
        let op = window.node_motion(root).opacity.unwrap_or(1.0);
        let h = window.animate_scalar(
            Some(root),
            PropertyKind::Opacity,
            op,
            0.0,
            m.overlay_exit_curve,
            0.0,
        );
        if let Some(p) = panel
            && window.is_alive(p)
        {
            let snap = window.node_motion(p);
            let (dx, dy) = direction.offset(m.overlay_exit_offset_px);
            animate_panel(
                window,
                p,
                (snap.scale.x, snap.scale.y),
                m.overlay_scale_from,
                (snap.translate.x, dx),
                (snap.translate.y, dy),
                m.overlay_exit_curve,
            );
        }
        window.schedule_exit_removal(root, h);
    }
}
