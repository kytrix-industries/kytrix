use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ui_core::{
    animation::{AnimationHandle, PropertyKind, TransitionCurve},
    app::Window,
    color::Color,
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    style::{NodeStateStyle, StateStyleTarget},
    tree::NodeId,
};

use crate::{
    kit::context::UiContext,
    theme::{Theme, blend_over},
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
    if disabled {
        return;
    }
    let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_activate));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        ctx.window.interaction.on_event(node, phase, move |ev, _| {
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
    ctx.window
        .interaction
        .on_event(node, EventPhase::Bubble, move |ev, _| {
            if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                (cb.borrow_mut())(delta_y);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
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
    ctx.window
        .interaction
        .on_event(node, EventPhase::Bubble, move |ev, _| {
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

fn blend_veil(veil: Color, base: Color) -> Color {
    if base.is_transparent() {
        veil
    } else {
        blend_over(veil, base)
    }
}

pub(crate) fn state_target(
    fill: Color,
    border: Option<Color>,
    scale: Option<f32>,
    rim: Option<f32>,
) -> StateStyleTarget {
    StateStyleTarget {
        fill: Some(fill),
        border_color: border,
        scale,
        rim_boost: rim,
        ..Default::default()
    }
}
pub(crate) fn st_bg(fill: Color) -> StateStyleTarget {
    state_target(fill, None, None, None)
}
pub(crate) fn st_b(fill: Color, border: Color) -> StateStyleTarget {
    state_target(fill, Some(border), None, None)
}

pub(crate) fn build_button_state_style(
    theme: &Theme,
    rest_bg: Color,
    rest_b: Option<Color>,
    has_rim: bool,
) -> NodeStateStyle {
    let (p, m) = (theme.palette, theme.motion);
    let (hbg, pbg) = if rest_bg == p.accent {
        (p.accent_hover, p.accent_press)
    } else if rest_bg == p.control {
        (Color::hex(0x4B4A57), Color::hex(0x34333D))
    } else {
        (
            blend_veil(p.hover_veil, rest_bg),
            blend_veil(p.active_veil, rest_bg),
        )
    };
    let hb = rest_b.map(|b| blend_over(Color::srgb(1.0, 1.0, 1.0, 0.03), b));
    let pb = rest_b.map(|b| blend_over(Color::srgb(0.0, 0.0, 0.0, 0.12), b));
    NodeStateStyle::default()
        .with_rest(state_target(
            rest_bg,
            rest_b,
            Some(1.0),
            has_rim.then_some(1.0),
        ))
        .with_hover(state_target(
            hbg,
            hb,
            Some(1.0),
            has_rim.then_some(m.rim_boost_hover),
        ))
        .with_pressed(state_target(
            pbg,
            pb,
            Some(m.press_scale),
            has_rim.then_some(m.rim_boost_press),
        ))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

pub fn attach_button_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    rest_b: Option<Color>,
    has_rim: bool,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let st = build_button_state_style(&ctx.theme, rest_bg, rest_b, has_rim);
    ctx.window.set_state_style(node, st);
}

pub fn attach_row_motion(ctx: &mut UiContext<'_>, node: NodeId, rest_bg: Color, disabled: bool) {
    if disabled {
        return;
    }
    let p = ctx.theme.palette;
    let st = NodeStateStyle::default()
        .with_rest(st_bg(rest_bg))
        .with_hover(st_bg(blend_veil(p.hover_veil, rest_bg)))
        .with_pressed(st_bg(blend_veil(p.active_veil, rest_bg)))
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
    let hb = if invalid {
        p.danger
    } else {
        p.text_muted.with_opacity(0.48)
    };
    let fb = if invalid { p.danger } else { p.accent };
    let st = NodeStateStyle::default()
        .with_rest(st_b(rest_bg, rest_border))
        .with_hover(st_b(
            blend_over(Color::srgb(1.0, 1.0, 1.0, 0.012), rest_bg),
            hb,
        ))
        .with_focused(st_b(rest_bg, fb))
        .with_focus_ring(ctx.theme.focus_ring())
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
            w.timeline.start_scalar(Some(n), p, a, b, c, 0.0);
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
        let h = ctx.window.timeline.start_scalar(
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
        if !window.tree.is_alive(root) {
            return;
        }
        if theme.config.reduce_motion || window.timeline.reduce_motion() {
            window.remove_node(root);
            return;
        }
        let m = theme.motion;
        let op = window.timeline.node_motion(root).opacity.unwrap_or(1.0);
        let h = window.timeline.start_scalar(
            Some(root),
            PropertyKind::Opacity,
            op,
            0.0,
            m.overlay_exit_curve,
            0.0,
        );
        if let Some(p) = panel
            && window.tree.is_alive(p)
        {
            let snap = window.timeline.node_motion(p);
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
