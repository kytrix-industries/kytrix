use std::{cell::Cell, rc::Rc};

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::{UiContext, ls},
        interactive::state_target,
    },
    math::{LogicalPoint, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    theme::Theme,
    tree::{NodeId, ScrollAxes, ScrollState},
};

const THUMB_THICKNESS_PX: f32 = 4.0;
const EDGE_INSET_PX: f32 = 2.0;
const MIN_THUMB_LEN_PX: f32 = 20.0;

#[derive(Clone, Copy)]
struct ThumbBinding {
    thumb: NodeId,
    viewport: NodeId,
    vertical: bool,
    always_visible: bool,
    hovered: bool,
    dragging: bool,
    drag_start_pos: f32,
    drag_start_off: f32,
    last_off: f32,
}

impl ThumbBinding {
    fn sync_visibility(&self, win: &mut Window) {
        if self.always_visible || self.hovered || self.dragging {
            win.cancel_node_animations(self.thumb);
            win.set_motion_scalar(self.thumb, PropertyKind::Opacity, 1.0);
        } else {
            win.animate_scalar(
                Some(self.thumb),
                PropertyKind::Opacity,
                1.0,
                0.0,
                TransitionCurve::Timed {
                    duration_s: 0.30,
                    easing: Easing::EaseIn,
                    repeat: RepeatMode::Once,
                },
                0.55,
            );
        }
    }

    fn update_from_state(&mut self, win: &mut Window, state: &ScrollState) {
        let (vp, ct, off) = if self.vertical {
            (
                state.viewport.height.0,
                state.content.height.0,
                state.offset.y.0,
            )
        } else {
            (
                state.viewport.width.0,
                state.content.width.0,
                state.offset.x.0,
            )
        };
        if ct <= vp + 0.5 || vp <= EDGE_INSET_PX * 2.0 {
            let _ = win.set_layout_style(self.thumb, ls().display_none());
            return;
        }
        let track = (vp - EDGE_INSET_PX * 2.0).max(1.0);
        let len = ((vp / ct) * track).clamp(MIN_THUMB_LEN_PX.min(track), track);
        let max_off = (ct - vp).max(1.0);
        let frac = (off / max_off).clamp(0.0, 1.0);
        let pos = EDGE_INSET_PX + frac * (track - len);
        let mut lay = ls().absolute();
        if self.vertical {
            lay = lay
                .inset_right_top(px(EDGE_INSET_PX), px(pos))
                .size(px(THUMB_THICKNESS_PX), px(len));
        } else {
            lay.taffy.inset.left = taffy::style::LengthPercentageAuto::length(pos);
            lay.taffy.inset.bottom = taffy::style::LengthPercentageAuto::length(EDGE_INSET_PX);
            lay = lay.size(px(len), px(THUMB_THICKNESS_PX));
        }
        let _ = win.set_layout_style(self.thumb, lay);
        let scrolled = (off - self.last_off).abs() > 0.25;
        self.last_off = off;
        if scrolled || self.always_visible || self.hovered || self.dragging {
            self.sync_visibility(win);
        }
    }
}

fn mount_thumb(
    ctx: &mut UiContext<'_>,
    outer: NodeId,
    viewport: NodeId,
    vertical: bool,
    always_visible: bool,
    theme: &Theme,
) -> Rc<Cell<ThumbBinding>> {
    let p = theme.palette;
    let vis = VisualStyle::default()
        .with_background(p.text_muted)
        .with_radius(theme.radius.pill)
        .with_opacity(if always_visible { 1.0 } else { 0.0 });
    let thumb = ctx.mount_box(outer, ls().absolute().display_none(), vis);
    ctx.set_cursor(thumb, Cursor::Pointer);
    let m = theme.motion;
    ctx.window.set_state_style(
        thumb,
        NodeStateStyle::default()
            .with_rest(state_target(p.text_muted, None, None))
            .with_hover(state_target(p.text_secondary, None, None))
            .with_pressed(state_target(p.text_secondary, None, None))
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
    let binding = Rc::new(Cell::new(ThumbBinding {
        thumb,
        viewport,
        vertical,
        always_visible,
        hovered: false,
        dragging: false,
        drag_start_pos: 0.0,
        drag_start_off: 0.0,
        last_off: 0.0,
    }));
    let b_obs = Rc::clone(&binding);
    ctx.window.on_scroll_change(viewport, move |state, win| {
        let mut b = b_obs.get();
        b.update_from_state(win, state);
        b_obs.set(b);
    });
    let b_hov = Rc::clone(&binding);
    ctx.window
        .on_event(outer, EventPhase::Target, move |ev, win| {
            match ev.event {
                RoutedEvent::PointerEnter { .. } => {
                    let mut b = b_hov.get();
                    b.hovered = true;
                    b.sync_visibility(win);
                    b_hov.set(b);
                }
                RoutedEvent::PointerLeave => {
                    let mut b = b_hov.get();
                    b.hovered = false;
                    b.sync_visibility(win);
                    b_hov.set(b);
                }
                _ => {}
            }
            Propagation::Continue
        });
    let b_drag = Rc::clone(&binding);
    ctx.window
        .on_event(thumb, EventPhase::Target, move |ev, win| {
            let mut b = b_drag.get();
            match ev.event {
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    win.capture_pointer(b.thumb);
                    b.dragging = true;
                    b.drag_start_pos = if b.vertical {
                        position.y.0
                    } else {
                        position.x.0
                    };
                    let cur = win.scroll_offset(b.viewport);
                    b.drag_start_off = if b.vertical { cur.y.0 } else { cur.x.0 };
                    b.sync_visibility(win);
                    b_drag.set(b);
                    return Propagation::Stop;
                }
                RoutedEvent::PointerMove { position, .. } if b.dragging => {
                    let vp_sz = win.scroll_viewport(b.viewport);
                    let ct_sz = win.scroll_content_size(b.viewport);
                    let (vp, ct) = if b.vertical {
                        (vp_sz.height.0, ct_sz.height.0)
                    } else {
                        (vp_sz.width.0, ct_sz.width.0)
                    };
                    let track = (vp - EDGE_INSET_PX * 2.0).max(1.0);
                    let len = ((vp / ct.max(vp)) * track).clamp(MIN_THUMB_LEN_PX.min(track), track);
                    let usable = (track - len).max(1.0);
                    let max_off = (ct - vp).max(0.0);
                    let delta = (if b.vertical {
                        position.y.0
                    } else {
                        position.x.0
                    }) - b.drag_start_pos;
                    let next_off =
                        (b.drag_start_off + delta * (max_off / usable)).clamp(0.0, max_off);
                    let cur = win.scroll_offset(b.viewport);
                    let next_pt = if b.vertical {
                        LogicalPoint::new(cur.x, px(next_off))
                    } else {
                        LogicalPoint::new(px(next_off), cur.y)
                    };
                    win.set_scroll_offset(b.viewport, next_pt);
                    return Propagation::Stop;
                }
                RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel if b.dragging => {
                    b.dragging = false;
                    win.release_pointer(b.thumb);
                    b.sync_visibility(win);
                    b_drag.set(b);
                    return Propagation::Stop;
                }
                _ => {}
            }
            Propagation::Continue
        });
    binding
}

widget_struct! {
    pub struct ScrollArea {
        layout: LayoutStyle = LayoutStyle::default().column().fill(),
        axes: ScrollAxes = ScrollAxes::Vertical,
        always_visible: bool = false,
    }
    new()
    setters {
        val layout: LayoutStyle;
        const axes: ScrollAxes;
        const always_visible: bool;
    }
}

impl Default for ScrollArea {
    fn default() -> Self {
        Self::new()
    }
}

fn lp_px(lp: taffy::style::LengthPercentage) -> f32 {
    match lp.expand() {
        taffy::ExpandedLengthPercentage::Length(v) => v,
        taffy::ExpandedLengthPercentage::Percent(_) => 0.0,
    }
}

fn adj_max(
    dim: taffy::style::LengthPercentageAuto,
    pad: f32,
) -> taffy::style::LengthPercentageAuto {
    match dim.expand() {
        taffy::ExpandedLengthPercentageAuto::Length(v) => {
            taffy::style::LengthPercentageAuto::length((v - pad).max(0.0))
        }
        _ => dim,
    }
}

impl ScrollArea {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let outer = ctx.mount_box_plain(parent, self.layout.clone().relative().overflow_hidden());
        let vp_lay = if self.layout.taffy.size.height == taffy::Dimension::auto() {
            let mut l = LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_scroll();
            let pad_x =
                lp_px(self.layout.taffy.padding.left) + lp_px(self.layout.taffy.padding.right);
            let pad_y =
                lp_px(self.layout.taffy.padding.top) + lp_px(self.layout.taffy.padding.bottom);
            l.taffy.max_size.width = adj_max(self.layout.taffy.max_size.width, pad_x);
            l.taffy.max_size.height = adj_max(self.layout.taffy.max_size.height, pad_y);
            l
        } else {
            LayoutStyle::default().column().fill().overflow_scroll()
        };
        let viewport = ctx.mount_box_plain(outer, vp_lay);
        ctx.enable_scroll(viewport, self.axes);
        ctx.set_a11y(viewport, accesskit::Role::ScrollView, "scroll area", None);
        let theme = (*ctx.theme).clone();
        if self.axes.allows_y() {
            mount_thumb(ctx, outer, viewport, true, self.always_visible, &theme);
        }
        if self.axes.allows_x() {
            mount_thumb(ctx, outer, viewport, false, self.always_visible, &theme);
        }
        (outer, viewport)
    }
}
