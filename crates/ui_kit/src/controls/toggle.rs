use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    color::ColorSpace,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{Icon, IconName, UiContext, attach_button_motion, wire_click_handler},
    theme::{TextRole, blend_over},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    #[default]
    Unchecked,
    Checked,
    Indeterminate,
}

pub struct Checkbox {
    pub label: SmolStr,
    pub state: CheckState,
    pub disabled: bool,
    pub animate_bounce: bool,
}

impl Checkbox {
    pub fn new(label: impl Into<SmolStr>, state: CheckState) -> Self {
        Self {
            label: label.into(),
            state,
            disabled: false,
            animate_bounce: false,
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn animate_bounce(mut self, bounce: bool) -> Self {
        self.animate_bounce = bounce;
        self
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: impl FnMut() + 'static,
    ) -> NodeId {
        let row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            if self.disabled {
                VisualStyle::default().with_opacity(0.45)
            } else {
                VisualStyle::default()
            },
        );
        ctx.set_a11y(
            row,
            accesskit::Role::CheckBox,
            self.label.clone(),
            Some(match self.state {
                CheckState::Unchecked => SmolStr::new_static("unchecked"),
                CheckState::Checked => SmolStr::new_static("checked"),
                CheckState::Indeterminate => SmolStr::new_static("mixed"),
            }),
        );
        ctx.set_focusable(
            row,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            row,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(row, !self.disabled);
        if !self.disabled {
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                row,
                NodeStateStyle::default()
                    .with_focus_ring(ctx.theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
        wire_click_handler(ctx, row, self.disabled, on_toggle);

        let is_on = !matches!(self.state, CheckState::Unchecked);
        let rest_bg = if is_on {
            ctx.theme.palette.accent
        } else {
            ctx.theme.palette.sunken
        };
        let rest_border = if is_on {
            ctx.theme.palette.accent_border
        } else {
            ctx.theme.palette.divider
        };
        let box_vis = VisualStyle::default()
            .with_background(rest_bg)
            .with_radius(ctx.theme.radius.control)
            .with_border(px(1.0), rest_border);
        let box_node = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .size(px(14.0), px(14.0))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            box_vis,
        );
        attach_button_motion(
            ctx,
            box_node,
            rest_bg,
            Some(rest_border),
            false,
            self.disabled,
        );
        if self.animate_bounce && !self.disabled {
            ctx.animate_spring_scalar(box_node, PropertyKind::ScaleX, 0.84, 1.0);
            ctx.animate_spring_scalar(box_node, PropertyKind::ScaleY, 0.84, 1.0);
        }
        match self.state {
            CheckState::Checked => {
                Icon::new(IconName::Check)
                    .size(px(10.0))
                    .color(ctx.theme.palette.on_accent)
                    .mount(ctx, box_node);
            }
            CheckState::Indeterminate => {
                Icon::new(IconName::Minus)
                    .size(px(10.0))
                    .color(ctx.theme.palette.on_accent)
                    .mount(ctx, box_node);
            }
            CheckState::Unchecked => {}
        }
        ctx.mount_text(
            row,
            self.label.clone(),
            TextRole::Label,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        row
    }
}

pub struct Switch {
    pub label: Option<SmolStr>,
    pub checked: bool,
    pub disabled: bool,
    pub animate_from: Option<bool>,
}

impl Switch {
    pub const fn new(checked: bool) -> Self {
        Self {
            label: None,
            checked,
            disabled: false,
            animate_from: None,
        }
    }

    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn animate_from(mut self, prev: bool) -> Self {
        self.animate_from = Some(prev);
        self
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: impl FnMut() + 'static,
    ) -> (NodeId, NodeId) {
        let row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            if self.disabled {
                VisualStyle::default().with_opacity(0.45)
            } else {
                VisualStyle::default()
            },
        );
        ctx.set_a11y(
            row,
            accesskit::Role::Switch,
            self.label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("switch")),
            Some(if self.checked {
                SmolStr::new_static("on")
            } else {
                SmolStr::new_static("off")
            }),
        );
        ctx.set_focusable(
            row,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            row,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(row, !self.disabled);
        if !self.disabled {
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                row,
                NodeStateStyle::default()
                    .with_focus_ring(ctx.theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
        wire_click_handler(ctx, row, self.disabled, on_toggle);

        let on_bg = ctx.theme.palette.market_up.with_opacity(0.32);
        let off_bg = ctx.theme.palette.sunken;
        let on_border = ctx.theme.palette.market_up_border;
        let off_border = ctx.theme.palette.divider;
        let track_bg = if self.checked { on_bg } else { off_bg };
        let track_border = if self.checked { on_border } else { off_border };

        let track = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .size(px(30.0), px(16.0))
                .padding(LogicalEdges::all(px(2.0)))
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(track_bg)
                .with_radius(px(8.0))
                .with_border(px(1.0), track_border),
        );
        if !self.disabled {
            let p = ctx.theme.palette;
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                track,
                NodeStateStyle::default()
                    .with_rest(
                        StateStyleTarget::default()
                            .with_fill(track_bg)
                            .with_border_color(track_border),
                    )
                    .with_hover(
                        StateStyleTarget::default()
                            .with_fill(blend_over(p.hover_veil, track_bg))
                            .with_border_color(p.text_muted.with_opacity(0.48)),
                    )
                    .with_pressed(
                        StateStyleTarget::default()
                            .with_fill(blend_over(p.active_veil, track_bg))
                            .with_scale(m.press_scale),
                    )
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }

        let thumb_col = if self.checked {
            ctx.theme.palette.market_up
        } else {
            ctx.theme.palette.text_secondary
        };
        let target_x: f32 = if self.checked { 14.0 } else { 0.0 };
        let thumb = ctx.mount_box(
            track,
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default()
                .with_background(thumb_col)
                .with_radius(px(6.0)),
        );
        let from_x = match self.animate_from {
            Some(prev) => {
                if prev {
                    14.0
                } else {
                    0.0
                }
            }
            None => target_x,
        };
        if let Some(prev) = self.animate_from
            && prev != self.checked
        {
            let prev_bg = if prev { on_bg } else { off_bg };
            let prev_border = if prev { on_border } else { off_border };
            let dur = ctx.theme.motion.hover_duration_s;
            ctx.window.timeline.start_color(
                Some(track),
                PropertyKind::Fill,
                prev_bg,
                track_bg,
                ColorSpace::Oklab,
                dur,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
            ctx.window.timeline.start_color(
                Some(track),
                PropertyKind::BorderColor,
                prev_border,
                track_border,
                ColorSpace::Oklab,
                dur,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
        }
        if (from_x - target_x).abs() > 0.01 {
            ctx.animate_spring_scalar(thumb, PropertyKind::TranslateX, from_x, target_x);
        } else if target_x > 0.0 {
            ctx.window.timeline.start_scalar(
                Some(thumb),
                PropertyKind::TranslateX,
                target_x,
                target_x,
                TransitionCurve::Timed {
                    duration_s: 0.0,
                    easing: Easing::Linear,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }

        if let Some(lbl) = &self.label {
            ctx.mount_text(
                row,
                lbl.clone(),
                TextRole::Label,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        }
        (row, thumb)
    }
}

#[derive(Clone, Debug)]
pub struct RadioOption {
    pub id: SmolStr,
    pub label: SmolStr,
}

impl RadioOption {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

pub struct RadioGroup {
    pub options: Vec<RadioOption>,
    pub selected: usize,
    pub horizontal: bool,
    pub disabled: bool,
}

impl RadioGroup {
    pub fn new(options: Vec<RadioOption>, selected: usize) -> Self {
        Self {
            options,
            selected,
            horizontal: true,
            disabled: false,
        }
    }

    pub const fn vertical(mut self) -> Self {
        self.horizontal = false;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
        self.mount_with(ctx, parent, |_| {})
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        let layout = if self.horizontal {
            LayoutStyle::default().row().gap(px(12.0), px(0.0))
        } else {
            LayoutStyle::default().column().gap(px(0.0), px(6.0))
        };
        let group = ctx.mount_box(
            parent,
            layout,
            if self.disabled {
                VisualStyle::default().with_opacity(0.45)
            } else {
                VisualStyle::default()
            },
        );
        ctx.set_a11y(
            group,
            accesskit::Role::RadioGroup,
            SmolStr::new_static("radio group"),
            None,
        );
        let shared = Rc::new(RefCell::new(on_select));
        let count = self.options.len();
        let current = self.selected;
        let mut nodes = Vec::with_capacity(count);
        for (i, opt) in self.options.iter().enumerate() {
            let is_sel = i == self.selected;
            let row = ctx.mount_box(
                group,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.set_a11y(row, accesskit::Role::RadioButton, opt.label.clone(), None);
            ctx.set_focusable(
                row,
                if self.disabled {
                    FocusPolicy::None
                } else {
                    FocusPolicy::TabStop
                },
            );
            ctx.set_cursor(
                row,
                if self.disabled {
                    Cursor::NotAllowed
                } else {
                    Cursor::Pointer
                },
            );
            ctx.set_enabled(row, !self.disabled);
            if !self.disabled {
                let m = ctx.theme.motion;
                ctx.window.set_state_style(
                    row,
                    NodeStateStyle::default()
                        .with_focus_ring(ctx.theme.focus_ring())
                        .with_durations(m.hover_duration_s, m.press_duration_s),
                );
            }
            let cb = Rc::clone(&shared);
            wire_click_handler(ctx, row, self.disabled, move || {
                (cb.borrow_mut())(i);
            });

            let rest_border = if is_sel {
                ctx.theme.palette.accent_border
            } else {
                ctx.theme.palette.divider
            };
            let rest_bg = ctx.theme.palette.sunken;
            let outer = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .size(px(14.0), px(14.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default()
                    .with_background(rest_bg)
                    .with_radius(px(7.0))
                    .with_border(px(1.0), rest_border),
            );
            attach_button_motion(ctx, outer, rest_bg, Some(rest_border), false, self.disabled);
            if is_sel {
                let dot = ctx.mount_box(
                    outer,
                    LayoutStyle::default().size(px(6.0), px(6.0)),
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.accent)
                        .with_radius(px(3.0)),
                );
                ctx.animate_spring_scalar(dot, PropertyKind::ScaleX, 0.5, 1.0);
                ctx.animate_spring_scalar(dot, PropertyKind::ScaleY, 0.5, 1.0);
            }
            ctx.mount_text(
                row,
                opt.label.clone(),
                TextRole::Label,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            nodes.push(row);
        }
        if count > 1 && !self.disabled {
            let cb = Rc::clone(&shared);
            ctx.window
                .interaction
                .on_event(group, EventPhase::Bubble, move |ev| {
                    if let RoutedEvent::KeyDown {
                        key, repeat: false, ..
                    } = ev.event
                    {
                        let next = match key {
                            KeyCode::ArrowRight | KeyCode::ArrowDown => Some((current + 1) % count),
                            KeyCode::ArrowLeft | KeyCode::ArrowUp => {
                                Some((current + count - 1) % count)
                            }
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
        (group, nodes)
    }
}

pub struct Slider {
    pub value: f32,
    pub width: LogicalPx,
    pub step: f32,
    pub disabled: bool,
    pub label: Option<SmolStr>,
}

impl Slider {
    pub const fn new(value: f32) -> Self {
        Self {
            value,
            width: px(160.0),
            step: 0.05,
            disabled: false,
            label: None,
        }
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub const fn step(mut self, step: f32) -> Self {
        self.step = step;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_with(ctx, parent, |_| {})
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(f32) + 'static,
    ) -> NodeId {
        let ratio = self.value.clamp(0.0, 1.0);
        let track_w = self.width.value().max(24.0);
        let thumb_d = 12.0;
        let fill_w = (track_w * ratio).clamp(0.0, track_w);
        let thumb_x = (fill_w - thumb_d * 0.5).clamp(0.0, (track_w - thumb_d).max(0.0));

        let host = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .relative()
                .size(px(track_w), px(18.0))
                .align_center(),
            if self.disabled {
                VisualStyle::default().with_opacity(0.45)
            } else {
                VisualStyle::default()
            },
        );
        ctx.set_a11y(
            host,
            accesskit::Role::Slider,
            self.label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("slider")),
            Some(format_smolstr!("{:.0}%", ratio * 100.0)),
        );
        ctx.set_focusable(
            host,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            host,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(host, !self.disabled);

        if !self.disabled {
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                host,
                NodeStateStyle::default()
                    .with_focus_ring(ctx.theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
            ctx.window.interaction.enable_pointer_capture_on_down(host);
        }

        ctx.mount_box(
            host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(7.0))
                .size(px(track_w), px(4.0)),
            VisualStyle::default()
                .with_background(ctx.theme.palette.divider)
                .with_radius(px(2.0)),
        );
        if fill_w > 0.5 {
            ctx.mount_box(
                host,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(7.0))
                    .size(px(fill_w), px(4.0)),
                VisualStyle::default()
                    .with_background(ctx.theme.palette.accent)
                    .with_radius(px(2.0)),
            );
        }
        let thumb = ctx.mount_box(
            host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(thumb_x), px(3.0))
                .size(px(thumb_d), px(thumb_d)),
            VisualStyle::default()
                .with_background(ctx.theme.palette.text_primary)
                .with_radius(px(6.0))
                .with_border(px(1.0), ctx.theme.palette.accent_border),
        );
        if !self.disabled {
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                thumb,
                NodeStateStyle::default()
                    .with_rest(StateStyleTarget::default().with_scale(1.0))
                    .with_hover(StateStyleTarget::default().with_scale(1.18))
                    .with_pressed(StateStyleTarget::default().with_scale(1.22))
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }

        if !self.disabled {
            let dragging = Rc::new(Cell::new(false));
            let val_cell = Rc::new(Cell::new(ratio));
            let cb = Rc::new(RefCell::new(on_change));
            let step = self.step.clamp(0.001, 1.0);
            ctx.window
                .interaction
                .on_event(host, EventPhase::Target, move |ev| match ev.event {
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        dragging.set(true);
                        let w = ev.current_rect.size.width.value().max(track_w);
                        let next = ((position.x.value() - ev.current_rect.origin.x.value()) / w)
                            .clamp(0.0, 1.0);
                        val_cell.set(next);
                        (cb.borrow_mut())(next);
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } if dragging.get() => {
                        let w = ev.current_rect.size.width.value().max(track_w);
                        let next = ((position.x.value() - ev.current_rect.origin.x.value()) / w)
                            .clamp(0.0, 1.0);
                        if (next - val_cell.get()).abs() > 1e-4 {
                            val_cell.set(next);
                            (cb.borrow_mut())(next);
                        }
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel => {
                        dragging.set(false);
                        Propagation::Continue
                    }
                    RoutedEvent::KeyDown { key, .. } => {
                        let cur = val_cell.get();
                        let next = match key {
                            KeyCode::ArrowRight | KeyCode::ArrowUp => {
                                Some((cur + step).clamp(0.0, 1.0))
                            }
                            KeyCode::ArrowLeft | KeyCode::ArrowDown => {
                                Some((cur - step).clamp(0.0, 1.0))
                            }
                            KeyCode::Home => Some(0.0),
                            KeyCode::End => Some(1.0),
                            _ => None,
                        };
                        if let Some(v) = next {
                            val_cell.set(v);
                            (cb.borrow_mut())(v);
                            return Propagation::Stop;
                        }
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                });
        }
        host
    }
}
