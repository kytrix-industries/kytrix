use std::{cell::RefCell, rc::Rc};

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::{UiContext, ls},
    math::{LogicalPoint, LogicalPx, LogicalRect, px},
    style::{Cursor, VisualStyle},
    theme::Theme,
    tree::NodeId,
};

pub const THUMB_REST_THICKNESS_PX: f32 = 3.0;
pub const THUMB_EXPANDED_THICKNESS_PX: f32 = 6.0;
pub const EDGE_INSET_PX: f32 = 2.0;
pub const HOVER_ZONE_PX: f32 = 12.0;
pub const HIT_TARGET_THICKNESS_PX: f32 = 10.0;
pub const REST_MIN_LEN_PX: f32 = 20.0;
pub const EXPANDED_MIN_LEN_PX: f32 = 32.0;
pub const EXPAND_LEN_EACH_END_PX: f32 = 6.0;
pub const CORNER_CLEARANCE_PX: f32 = 6.0;
pub const REST_OPACITY: f32 = 0.45;
pub const WHEEL_PULSE_OPACITY: f32 = 0.78;
pub const HOVER_OPACITY: f32 = 0.90;
pub const DRAG_OPACITY: f32 = 1.0;
pub const EXPAND_DURATION_S: f64 = 0.14;
pub const WHEEL_HOLD_DELAY_S: f64 = 0.50;
pub const WHEEL_DECAY_DURATION_S: f64 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

#[derive(Clone)]
enum ScrollTarget {
    Callback(Rc<RefCell<dyn FnMut(f32)>>),
    Viewport(ScrollbarAxis, NodeId),
}

impl ScrollTarget {
    fn apply(&self, win: &mut Window, next_off: f32) {
        match self {
            Self::Callback(cb) => (cb.borrow_mut())(next_off),
            Self::Viewport(axis, vp) => {
                let cur = win.scroll_offset(*vp);
                let next = match axis {
                    ScrollbarAxis::Vertical => LogicalPoint::new(cur.x, px(next_off)),
                    ScrollbarAxis::Horizontal => LogicalPoint::new(px(next_off), cur.y),
                };
                win.set_scroll_offset(*vp, next);
            }
        }
    }
}

fn rect_arr(r: LogicalRect) -> [f32; 4] {
    [r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0]
}

fn slice_delta_gt(a: [f32; 4], b: [f32; 4], eps: f32) -> bool {
    (a[0] - b[0]).abs() > eps
        || (a[1] - b[1]).abs() > eps
        || (a[2] - b[2]).abs() > eps
        || (a[3] - b[3]).abs() > eps
}

struct ScrollbarRuntime {
    host: NodeId,
    thumb: NodeId,
    hit_target: NodeId,
    axis: ScrollbarAxis,
    reversed: bool,
    corner_clearance: f32,
    scroll_target: ScrollTarget,
    rest_color: Color,
    hover_color: Color,
    pill_radius: LogicalPx,
    host_rect: LogicalRect,
    viewport_len: f32,
    content_len: f32,
    offset: f32,
    last_offset: f32,
    visible: bool,
    hovered: bool,
    dragging: bool,
    expanded: bool,
    drag_start_pos: f32,
    drag_start_off: f32,
    last_thumb_rect: [f32; 4],
    last_hit_rect: [f32; 4],
}

impl ScrollbarRuntime {
    fn axis_pos(&self, p: LogicalPoint) -> f32 {
        match self.axis {
            ScrollbarAxis::Vertical => p.y.0,
            ScrollbarAxis::Horizontal => p.x.0,
        }
    }

    fn in_hover_zone(&self, host_rect: LogicalRect, pos: LogicalPoint) -> bool {
        if !host_rect.contains(pos) {
            return false;
        }
        match self.axis {
            ScrollbarAxis::Vertical => {
                pos.x.0 >= host_rect.origin.x.0 + host_rect.size.width.0 - HOVER_ZONE_PX
            }
            ScrollbarAxis::Horizontal => {
                pos.y.0 >= host_rect.origin.y.0 + host_rect.size.height.0 - HOVER_ZONE_PX
            }
        }
    }

    fn track_and_exp_len(&self) -> (f32, f32, f32, f32, f32) {
        let (main_start, main_span, far_edge) = match self.axis {
            ScrollbarAxis::Vertical => (
                self.host_rect.origin.y.0,
                self.host_rect.size.height.0,
                self.host_rect.origin.x.0 + self.host_rect.size.width.0,
            ),
            ScrollbarAxis::Horizontal => (
                self.host_rect.origin.x.0,
                self.host_rect.size.width.0,
                self.host_rect.origin.y.0 + self.host_rect.size.height.0,
            ),
        };
        let track = (main_span - EDGE_INSET_PX * 2.0 - self.corner_clearance).max(1.0);
        let rest_len = ((self.viewport_len / self.content_len.max(self.viewport_len)) * track)
            .clamp(REST_MIN_LEN_PX.min(track), track);
        let exp_len = (rest_len + EXPAND_LEN_EACH_END_PX * 2.0)
            .max(EXPANDED_MIN_LEN_PX.min(track))
            .min(track);
        (main_start, far_edge, track, rest_len, exp_len)
    }

    fn compute_rects(&self) -> ([f32; 4], [f32; 4], [f32; 4]) {
        let (main_start, far_edge, track, rest_len, exp_len) = self.track_and_exp_len();
        let max_off = (self.content_len - self.viewport_len).max(1.0);
        let raw_frac = (self.offset / max_off).clamp(0.0, 1.0);
        let frac = if self.reversed {
            1.0 - raw_frac
        } else {
            raw_frac
        };
        let rest_pos = main_start + EDGE_INSET_PX + frac * (track - rest_len);
        let center = rest_pos + rest_len * 0.5;
        let exp_pos = (center - exp_len * 0.5).clamp(
            main_start + EDGE_INSET_PX,
            main_start + EDGE_INSET_PX + track - exp_len,
        );
        let pack = |pos: f32, len: f32, thickness: f32, inset: f32| match self.axis {
            ScrollbarAxis::Vertical => [far_edge - inset - thickness, pos, thickness, len],
            ScrollbarAxis::Horizontal => [pos, far_edge - inset - thickness, len, thickness],
        };
        (
            pack(rest_pos, rest_len, THUMB_REST_THICKNESS_PX, EDGE_INSET_PX),
            pack(exp_pos, exp_len, THUMB_EXPANDED_THICKNESS_PX, EDGE_INSET_PX),
            pack(exp_pos, exp_len, HIT_TARGET_THICKNESS_PX, 0.0),
        )
    }

    fn drag_next_offset(&self, pos: LogicalPoint) -> f32 {
        let (_, _, track, _, exp_len) = self.track_and_exp_len();
        let usable = (track - exp_len).max(1.0);
        let max_off = (self.content_len - self.viewport_len).max(0.0);
        let delta = self.axis_pos(pos) - self.drag_start_pos;
        let signed_delta = if self.reversed { -delta } else { delta };
        (self.drag_start_off + signed_delta * (max_off / usable)).clamp(0.0, max_off)
    }

    fn sync_values(&mut self, win: &mut Window, viewport_len: f32, content_len: f32, offset: f32) {
        let host_rect = win.node_screen_rect(self.host);
        let next_visible = content_len > viewport_len + 0.5
            && viewport_len > EDGE_INSET_PX * 2.0 + self.corner_clearance
            && host_rect.size.width.0 > 0.5
            && host_rect.size.height.0 > 0.5;
        if !self.visible && !next_visible {
            self.host_rect = host_rect;
            self.viewport_len = viewport_len;
            self.content_len = content_len;
            self.offset = offset;
            return;
        }
        if self.visible
            && next_visible
            && (viewport_len - self.viewport_len).abs() <= 0.05
            && (content_len - self.content_len).abs() <= 0.05
            && (offset - self.offset).abs() <= 0.05
            && !slice_delta_gt(rect_arr(host_rect), rect_arr(self.host_rect), 0.05)
        {
            return;
        }
        self.host_rect = host_rect;
        self.viewport_len = viewport_len;
        self.content_len = content_len;
        self.offset = offset;
        self.apply(win, next_visible, false);
    }

    fn resync_host_rect(&mut self, win: &mut Window) {
        let (vp, ct, off) = (self.viewport_len, self.content_len, self.offset);
        self.sync_values(win, vp, ct, off);
    }

    fn set_hovered(&mut self, win: &mut Window, next_hovered: bool) {
        if self.hovered == next_hovered {
            return;
        }
        self.hovered = next_hovered;
        self.apply_interaction(win, false);
    }

    fn apply_interaction(&mut self, win: &mut Window, opacity_dirty: bool) {
        if !self.visible {
            return;
        }
        self.apply(win, true, opacity_dirty);
    }

    fn apply(&mut self, win: &mut Window, next_visible: bool, opacity_dirty: bool) {
        if !next_visible {
            if self.dragging {
                self.dragging = false;
                win.release_pointer(self.hit_target);
            }
            win.cancel_node_animations(self.thumb);
            win.set_motion_rect(self.thumb, [0.0; 4]);
            win.set_motion_rect(self.hit_target, [0.0; 4]);
            win.set_motion_scalar(self.thumb, PropertyKind::Opacity, 0.0);
            self.last_thumb_rect = [0.0; 4];
            self.last_hit_rect = [0.0; 4];
            self.visible = false;
            self.expanded = false;
            self.last_offset = self.offset;
            return;
        }
        let (rest_rect, exp_rect, hit_rect) = self.compute_rects();
        let was_visible = self.visible;
        let was_expanded = self.expanded;
        let next_expanded = self.hovered || self.dragging;
        let target_rect = if next_expanded { exp_rect } else { rest_rect };
        let target_opacity = if self.dragging {
            DRAG_OPACITY
        } else if next_expanded {
            HOVER_OPACITY
        } else {
            REST_OPACITY
        };
        let target_color = if next_expanded {
            self.hover_color
        } else {
            self.rest_color
        };
        if !was_visible {
            self.visible = true;
            self.expanded = next_expanded;
            self.last_offset = self.offset;
            win.set_motion_rect(self.thumb, target_rect);
            self.last_thumb_rect = target_rect;
            win.set_motion_scalar(self.thumb, PropertyKind::Opacity, target_opacity);
            if next_expanded {
                win.animate_color(
                    Some(self.thumb),
                    PropertyKind::Fill,
                    target_color,
                    target_color,
                    0.0,
                    Easing::Linear,
                    RepeatMode::Once,
                    0.0,
                );
            }
        } else if next_expanded != was_expanded {
            self.expanded = next_expanded;
            self.last_offset = self.offset;
            if win.reduce_motion() {
                win.set_motion_rect(self.thumb, target_rect);
                win.set_motion_scalar(self.thumb, PropertyKind::Opacity, target_opacity);
                win.animate_color(
                    Some(self.thumb),
                    PropertyKind::Fill,
                    target_color,
                    target_color,
                    0.0,
                    Easing::Linear,
                    RepeatMode::Once,
                    0.0,
                );
            } else {
                let curve = TransitionCurve::Timed {
                    duration_s: EXPAND_DURATION_S,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                };
                for (i, prop) in [
                    PropertyKind::RectX,
                    PropertyKind::RectY,
                    PropertyKind::RectW,
                    PropertyKind::RectH,
                ]
                .into_iter()
                .enumerate()
                {
                    win.animate_scalar(
                        Some(self.thumb),
                        prop,
                        self.last_thumb_rect[i],
                        target_rect[i],
                        curve,
                        0.0,
                    );
                }
                let from_op = win.node_motion(self.thumb).opacity.unwrap_or(REST_OPACITY);
                win.animate_scalar(
                    Some(self.thumb),
                    PropertyKind::Opacity,
                    from_op,
                    target_opacity,
                    curve,
                    0.0,
                );
                let from_col = win.node_motion(self.thumb).fill.unwrap_or(self.rest_color);
                win.animate_color(
                    Some(self.thumb),
                    PropertyKind::Fill,
                    from_col,
                    target_color,
                    EXPAND_DURATION_S,
                    Easing::EaseOut,
                    RepeatMode::Once,
                    0.0,
                );
            }
            self.last_thumb_rect = target_rect;
        } else {
            let props = match self.axis {
                ScrollbarAxis::Vertical => [
                    (PropertyKind::RectY, 1usize),
                    (PropertyKind::RectH, 3usize),
                    (PropertyKind::RectX, 0usize),
                ],
                ScrollbarAxis::Horizontal => [
                    (PropertyKind::RectX, 0usize),
                    (PropertyKind::RectW, 2usize),
                    (PropertyKind::RectY, 1usize),
                ],
            };
            for (prop, idx) in props {
                if (target_rect[idx] - self.last_thumb_rect[idx]).abs() > 0.1 {
                    win.set_motion_scalar(self.thumb, prop, target_rect[idx]);
                    self.last_thumb_rect[idx] = target_rect[idx];
                }
            }
            let scrolled = (self.offset - self.last_offset).abs() > 0.25;
            self.last_offset = self.offset;
            if opacity_dirty {
                win.set_motion_scalar(self.thumb, PropertyKind::Opacity, target_opacity);
            } else if scrolled && !next_expanded && !self.dragging {
                win.set_motion_scalar(self.thumb, PropertyKind::Opacity, WHEEL_PULSE_OPACITY);
                win.animate_scalar(
                    Some(self.thumb),
                    PropertyKind::Opacity,
                    WHEEL_PULSE_OPACITY,
                    REST_OPACITY,
                    TransitionCurve::Timed {
                        duration_s: WHEEL_DECAY_DURATION_S,
                        easing: Easing::EaseIn,
                        repeat: RepeatMode::Once,
                    },
                    WHEEL_HOLD_DELAY_S,
                );
            }
        }
        if slice_delta_gt(hit_rect, self.last_hit_rect, 0.1) {
            win.set_motion_rect(self.hit_target, hit_rect);
            self.last_hit_rect = hit_rect;
        }
    }
}

pub struct OverlayScrollbar {
    axis: ScrollbarAxis,
    reversed: bool,
    corner_clearance: f32,
}

impl OverlayScrollbar {
    pub fn vertical() -> Self {
        Self {
            axis: ScrollbarAxis::Vertical,
            reversed: false,
            corner_clearance: 0.0,
        }
    }

    pub fn horizontal() -> Self {
        Self {
            axis: ScrollbarAxis::Horizontal,
            reversed: false,
            corner_clearance: 0.0,
        }
    }

    pub const fn reversed(mut self, reversed: bool) -> Self {
        self.reversed = reversed;
        self
    }

    pub const fn corner_clearance(mut self, clearance: f32) -> Self {
        self.corner_clearance = clearance;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        host: NodeId,
        on_scroll_to: impl FnMut(f32) + 'static,
    ) -> OverlayScrollbarHandle {
        Self::mount_with_target(
            ctx,
            host,
            self.axis,
            self.reversed,
            self.corner_clearance,
            ScrollTarget::Callback(Rc::new(RefCell::new(on_scroll_to))),
        )
    }

    pub(crate) fn mount_scroll_viewport(
        ctx: &mut UiContext<'_>,
        host: NodeId,
        viewport: NodeId,
        axis: ScrollbarAxis,
        corner_clearance: f32,
    ) -> OverlayScrollbarHandle {
        let handle = Self::mount_with_target(
            ctx,
            host,
            axis,
            false,
            corner_clearance,
            ScrollTarget::Viewport(axis, viewport),
        );
        let h_obs = handle.clone();
        ctx.window.on_scroll_change(viewport, move |state, win| {
            let (vp, ct, off) = match axis {
                ScrollbarAxis::Vertical => (
                    state.viewport.height.0,
                    state.content.height.0,
                    state.offset.y.0,
                ),
                ScrollbarAxis::Horizontal => (
                    state.viewport.width.0,
                    state.content.width.0,
                    state.offset.x.0,
                ),
            };
            h_obs.sync(win, vp, ct, off);
        });
        handle
    }

    fn mount_with_target(
        ctx: &mut UiContext<'_>,
        host: NodeId,
        axis: ScrollbarAxis,
        reversed: bool,
        corner_clearance: f32,
        scroll_target: ScrollTarget,
    ) -> OverlayScrollbarHandle {
        let p = ctx.theme.palette;
        let pill_radius = ctx.theme.radius.pill;
        let overlay_lay = ls()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0));
        let thumb = ctx.mount_box(
            host,
            overlay_lay.clone(),
            VisualStyle::default()
                .with_background(p.text_muted)
                .with_radius(pill_radius),
        );
        ctx.set_local_layer(thumb, LocalLayer::Overlay);
        ctx.set_pointer_transparent(thumb);
        ctx.set_a11y_hidden(thumb, true);
        ctx.window.set_motion_rect(thumb, [0.0; 4]);
        ctx.window
            .set_motion_scalar(thumb, PropertyKind::Opacity, 0.0);

        let hit_target = ctx.mount_box_plain(host, overlay_lay);
        ctx.set_local_layer(hit_target, LocalLayer::Overlay);
        ctx.set_cursor(hit_target, Cursor::Pointer);
        ctx.set_a11y_hidden(hit_target, true);
        ctx.window.set_motion_rect(hit_target, [0.0; 4]);

        let rt = Rc::new(RefCell::new(ScrollbarRuntime {
            host,
            thumb,
            hit_target,
            axis,
            reversed,
            corner_clearance,
            scroll_target,
            rest_color: p.text_muted,
            hover_color: p.text_secondary,
            pill_radius,
            host_rect: LogicalRect::ZERO,
            viewport_len: 0.0,
            content_len: 0.0,
            offset: 0.0,
            last_offset: 0.0,
            visible: false,
            hovered: false,
            dragging: false,
            expanded: false,
            drag_start_pos: 0.0,
            drag_start_off: 0.0,
            last_thumb_rect: [0.0; 4],
            last_hit_rect: [0.0; 4],
        }));

        let rt_cap = Rc::clone(&rt);
        ctx.window
            .on_event(host, EventPhase::Capture, move |ev, win| {
                if let RoutedEvent::PointerMove { position, .. } = ev.event {
                    let mut rt = rt_cap.borrow_mut();
                    rt.host_rect = ev.current_rect;
                    let next = rt.in_hover_zone(ev.current_rect, position);
                    rt.set_hovered(win, next);
                }
                Propagation::Continue
            });

        let rt_tgt = Rc::clone(&rt);
        ctx.window
            .on_event(host, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerEnter { position }
                    | RoutedEvent::PointerMove { position, .. } => {
                        let mut rt = rt_tgt.borrow_mut();
                        rt.host_rect = ev.current_rect;
                        let next = rt.in_hover_zone(ev.current_rect, position);
                        rt.set_hovered(win, next);
                    }
                    RoutedEvent::PointerLeave => {
                        rt_tgt.borrow_mut().set_hovered(win, false);
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let rt_drag = Rc::clone(&rt);
        ctx.window
            .on_event(hit_target, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        position,
                        ..
                    } => {
                        let mut rt = rt_drag.borrow_mut();
                        win.capture_pointer_with_cursor(rt.hit_target, Cursor::Pointer);
                        rt.dragging = true;
                        rt.drag_start_pos = rt.axis_pos(position);
                        rt.drag_start_off = rt.offset;
                        rt.apply_interaction(win, true);
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } if rt_drag.borrow().dragging => {
                        let (next_off, target) = {
                            let rt = rt_drag.borrow();
                            (rt.drag_next_offset(position), rt.scroll_target.clone())
                        };
                        target.apply(win, next_off);
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel
                        if rt_drag.borrow().dragging =>
                    {
                        let mut rt = rt_drag.borrow_mut();
                        win.release_pointer(rt.hit_target);
                        rt.dragging = false;
                        if let RoutedEvent::PointerUp { position, .. } = ev.event {
                            rt.hovered = rt.in_hover_zone(rt.host_rect, position);
                        }
                        rt.apply_interaction(win, true);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        let rt_lay = Rc::clone(&rt);
        ctx.window.on_layout_change(host, move |_geom, win| {
            rt_lay.borrow_mut().resync_host_rect(win);
        });

        let mut cur = ctx.window.tree().parent(host);
        while let Some(anc) = cur {
            if ctx.window.scroll().get(anc).is_some() {
                let rt_anc = Rc::clone(&rt);
                ctx.window.on_scroll_change(anc, move |_state, win| {
                    rt_anc.borrow_mut().resync_host_rect(win);
                });
            }
            cur = ctx.window.tree().parent(anc);
        }

        OverlayScrollbarHandle { rt }
    }
}

#[derive(Clone)]
pub struct OverlayScrollbarHandle {
    rt: Rc<RefCell<ScrollbarRuntime>>,
}

impl OverlayScrollbarHandle {
    pub fn sync(&self, window: &mut Window, viewport_len: f32, content_len: f32, offset: f32) {
        self.rt
            .borrow_mut()
            .sync_values(window, viewport_len, content_len, offset);
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        let mut rt = self.rt.borrow_mut();
        rt.rest_color = theme.palette.text_muted;
        rt.hover_color = theme.palette.text_secondary;
        rt.pill_radius = theme.radius.pill;
        let _ = window.set_visual_style(
            rt.thumb,
            VisualStyle::default()
                .with_background(rt.rest_color)
                .with_radius(rt.pill_radius),
        );
        let color = if rt.expanded || rt.dragging {
            rt.hover_color
        } else {
            rt.rest_color
        };
        window.animate_color(
            Some(rt.thumb),
            PropertyKind::Fill,
            color,
            color,
            0.0,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
    }

    pub fn thumb(&self) -> NodeId {
        self.rt.borrow().thumb
    }

    pub fn hit_target(&self) -> NodeId {
        self.rt.borrow().hit_target
    }

    pub fn is_visible(&self) -> bool {
        self.rt.borrow().visible
    }

    pub fn is_expanded(&self) -> bool {
        self.rt.borrow().expanded
    }

    pub fn is_dragging(&self) -> bool {
        self.rt.borrow().dragging
    }
}
