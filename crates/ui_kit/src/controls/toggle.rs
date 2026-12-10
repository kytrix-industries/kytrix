use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::{Color, ColorSpace},
    event::{KeyCode, PointerButton},
    interaction::{DispatchedEvent, EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{Icon, IconName, UiContext, wire_click_handler},
    theme::{TextRole, blend_over},
};

const CONTROL_UNCHECKED_BORDER: Color = Color::srgb(1.0, 1.0, 1.0, 0.095);
const CONTROL_UNCHECKED_HOVER_BORDER: Color = Color::srgb(1.0, 1.0, 1.0, 0.20);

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
        self.mount_with_boxed(ctx, parent, Box::new(on_toggle))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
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

        let p = ctx.theme.palette;
        let is_on = !matches!(self.state, CheckState::Unchecked);
        let rest_bg = if is_on { p.accent } else { p.content };
        let rest_border = if is_on {
            p.accent
        } else {
            CONTROL_UNCHECKED_BORDER
        };
        let hover_bg = if is_on {
            p.accent_hover
        } else {
            blend_over(p.hover_veil, p.content)
        };
        let hover_border = if is_on {
            p.accent_hover
        } else {
            CONTROL_UNCHECKED_HOVER_BORDER
        };
        let press_bg = if is_on {
            p.accent_press
        } else {
            blend_over(p.active_veil, p.content)
        };
        let press_border = if is_on {
            p.accent_press
        } else {
            CONTROL_UNCHECKED_BORDER
        };
        let box_vis = VisualStyle::default()
            .with_background(rest_bg)
            .with_radius(ctx.theme.radius.control)
            .with_border(px(1.0), rest_border);
        let box_padding = match self.state {
            CheckState::Checked => LogicalEdges::all(px(2.0)),
            CheckState::Indeterminate => LogicalEdges::xy(px(3.0), px(6.0)),
            CheckState::Unchecked => LogicalEdges::ZERO,
        };
        let box_node = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .size(px(14.0), px(14.0))
                .padding(box_padding)
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            box_vis,
        );
        if !self.disabled {
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                box_node,
                NodeStateStyle::default()
                    .with_state_source(row)
                    .with_rest(
                        StateStyleTarget::default()
                            .with_fill(rest_bg)
                            .with_border_color(rest_border)
                            .with_scale(1.0),
                    )
                    .with_hover(
                        StateStyleTarget::default()
                            .with_fill(hover_bg)
                            .with_border_color(hover_border)
                            .with_scale(1.0),
                    )
                    .with_pressed(
                        StateStyleTarget::default()
                            .with_fill(press_bg)
                            .with_border_color(press_border)
                            .with_scale(m.press_scale),
                    )
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
        if self.animate_bounce && !self.disabled {
            ctx.animate_spring_scalar(box_node, PropertyKind::ScaleX, 0.84, 1.0);
            ctx.animate_spring_scalar(box_node, PropertyKind::ScaleY, 0.84, 1.0);
        }
        match self.state {
            CheckState::Checked => {
                let dpr = ctx.window.scale.value().max(1.0);
                let box_px = ui_core::layout::scale_logical_length(14.0, dpr);
                let pad_px = ui_core::layout::scale_logical_length(2.0, dpr);
                let inner_px = (box_px - pad_px * 2.0).round().max(1.0) as u32;
                Icon::new(IconName::Check)
                    .color(p.on_accent)
                    .mount_physical_fill(ctx, box_node, inner_px);
            }
            CheckState::Indeterminate => {
                ctx.mount_box(
                    box_node,
                    LayoutStyle::default().fill(),
                    VisualStyle::default()
                        .with_background(p.on_accent)
                        .with_radius(px(1.0)),
                );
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
        self.mount_with_boxed(ctx, parent, Box::new(on_toggle))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Box<dyn FnMut()>,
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

        let on_bg = ctx.theme.palette.accent_soft;
        let off_bg = ctx.theme.palette.content;
        let on_border = ctx.theme.palette.accent_border;
        let off_border = CONTROL_UNCHECKED_BORDER;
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
                .with_radius(px(999.0))
                .with_border(px(1.0), track_border),
        );
        if !self.disabled {
            let p = ctx.theme.palette;
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                track,
                NodeStateStyle::default()
                    .with_state_source(row)
                    .with_rest(
                        StateStyleTarget::default()
                            .with_fill(track_bg)
                            .with_border_color(track_border)
                            .with_scale(1.0),
                    )
                    .with_hover(
                        StateStyleTarget::default()
                            .with_fill(blend_over(p.hover_veil, track_bg))
                            .with_border_color(if self.checked {
                                p.accent.with_opacity(0.55)
                            } else {
                                CONTROL_UNCHECKED_HOVER_BORDER
                            })
                            .with_scale(1.0),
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
            ctx.theme.palette.accent
        } else {
            ctx.theme.palette.text_secondary
        };
        let dpr = ctx.window.scale.value().max(1.0);
        let track_w_px = ui_core::layout::scale_logical_length(30.0, dpr);
        let track_h_px = ui_core::layout::scale_logical_length(16.0, dpr);
        let pad_px = ui_core::layout::scale_logical_length(2.0, dpr);
        let thumb_d_px = (track_h_px - pad_px * 2.0).max(1.0);
        let travel_x = (track_w_px - pad_px * 2.0 - thumb_d_px).max(0.0) / dpr;
        let target_x: f32 = if self.checked { travel_x } else { 0.0 };
        let thumb = ctx.mount_box(
            track,
            LayoutStyle::default()
                .height_percent(1.0)
                .aspect_ratio(1.0)
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(thumb_col)
                .with_radius(px(999.0)),
        );
        let from_x = match self.animate_from {
            Some(prev) => {
                if prev {
                    travel_x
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
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        self.mount_boxed(ctx, parent, Some(Box::new(on_select)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Box<dyn FnMut(usize)>>,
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
        let shared = on_select.map(|cb| Rc::new(RefCell::new(cb)));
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
            if let Some(shared_cb) = &shared {
                let cb = Rc::clone(shared_cb);
                wire_click_handler(ctx, row, self.disabled, move || {
                    (cb.borrow_mut())(i);
                });
            }

            let p = ctx.theme.palette;
            let rest_border = if is_sel {
                p.accent_border
            } else {
                CONTROL_UNCHECKED_BORDER
            };
            let rest_bg = p.content;
            let outer = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .size(px(14.0), px(14.0))
                    .padding(LogicalEdges::all(px(4.0)))
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(rest_bg)
                    .with_radius(px(999.0))
                    .with_border(px(1.0), rest_border),
            );
            if !self.disabled {
                let m = ctx.theme.motion;
                ctx.window.set_state_style(
                    outer,
                    NodeStateStyle::default()
                        .with_state_source(row)
                        .with_rest(
                            StateStyleTarget::default()
                                .with_fill(rest_bg)
                                .with_border_color(rest_border)
                                .with_scale(1.0),
                        )
                        .with_hover(
                            StateStyleTarget::default()
                                .with_fill(blend_over(p.hover_veil, rest_bg))
                                .with_border_color(if is_sel {
                                    p.accent.with_opacity(0.55)
                                } else {
                                    CONTROL_UNCHECKED_HOVER_BORDER
                                })
                                .with_scale(1.0),
                        )
                        .with_pressed(
                            StateStyleTarget::default()
                                .with_fill(blend_over(p.active_veil, rest_bg))
                                .with_border_color(rest_border)
                                .with_scale(m.press_scale),
                        )
                        .with_durations(m.hover_duration_s, m.press_duration_s),
                );
            }
            if is_sel {
                let dot = ctx.mount_box(
                    outer,
                    LayoutStyle::default().fill(),
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.accent)
                        .with_radius(px(999.0)),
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
        if count > 1
            && !self.disabled
            && let Some(shared_cb) = shared
        {
            let cb = Rc::clone(&shared_cb);
            ctx.window
                .interaction
                .on_event(group, EventPhase::Bubble, move |ev, _| {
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
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(f32) + 'static,
    ) -> NodeId {
        self.mount_boxed(ctx, parent, Some(Box::new(on_change)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: Option<Box<dyn FnMut(f32)>>,
    ) -> NodeId {
        let ratio = self.value.clamp(0.0, 1.0);
        let track_w = self.width.value().max(24.0);
        let thumb_d = 12.0;
        let (fill_w, thumb_x) = slider_metrics(track_w, thumb_d, ratio);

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
        }

        let track = ctx.mount_box(
            host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(7.0))
                .size(px(track_w), px(4.0)),
            VisualStyle::default()
                .with_background(ctx.theme.palette.divider)
                .with_radius(px(2.0)),
        );
        ctx.window
            .tree
            .rare_mut(track)
            .expect("live slider track")
            .pointer_transparent = true;

        let fill = ctx.mount_box(
            host,
            slider_fill_layout(fill_w),
            VisualStyle::default()
                .with_background(ctx.theme.palette.accent)
                .with_radius(px(2.0)),
        );
        ctx.window
            .tree
            .rare_mut(fill)
            .expect("live slider fill")
            .pointer_transparent = true;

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
        ctx.window
            .tree
            .rare_mut(thumb)
            .expect("live slider thumb")
            .pointer_transparent = true;

        if !self.disabled {
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                thumb,
                NodeStateStyle::default()
                    .with_state_source(host)
                    .with_rest(StateStyleTarget::default().with_scale(1.0))
                    .with_hover(StateStyleTarget::default().with_scale(1.18))
                    .with_pressed(StateStyleTarget::default().with_scale(1.22))
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );

            let mut dragging = false;
            let mut val = ratio;
            let mut on_change = on_change;
            let step = self.step.clamp(0.001, 1.0);
            ctx.window
                .interaction
                .on_event(host, EventPhase::Target, move |ev, window| {
                    let pos_to_ratio = |ev: &DispatchedEvent, x: f32| -> f32 {
                        let w = ev.current_rect.size.width.value().max(track_w);
                        let usable = (w - thumb_d).max(1.0);
                        ((x - ev.current_rect.origin.x.value() - thumb_d * 0.5) / usable)
                            .clamp(0.0, 1.0)
                    };
                    let mut next_val: Option<f32> = None;
                    let prop = match ev.event {
                        RoutedEvent::PointerDown {
                            position,
                            button: PointerButton::Primary,
                            ..
                        } => {
                            window.capture_pointer(host);
                            dragging = true;
                            next_val = Some(pos_to_ratio(ev, position.x.value()));
                            Propagation::Stop
                        }
                        RoutedEvent::PointerMove { position, .. } if dragging => {
                            let next = pos_to_ratio(ev, position.x.value());
                            if (next - val).abs() > 1e-4 {
                                next_val = Some(next);
                            }
                            Propagation::Stop
                        }
                        RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel => {
                            dragging = false;
                            Propagation::Continue
                        }
                        RoutedEvent::KeyDown { key, .. } => {
                            let next = match key {
                                KeyCode::ArrowRight | KeyCode::ArrowUp => {
                                    Some((val + step).clamp(0.0, 1.0))
                                }
                                KeyCode::ArrowLeft | KeyCode::ArrowDown => {
                                    Some((val - step).clamp(0.0, 1.0))
                                }
                                KeyCode::Home => Some(0.0),
                                KeyCode::End => Some(1.0),
                                _ => None,
                            };
                            if let Some(v) = next {
                                next_val = Some(v);
                                Propagation::Stop
                            } else {
                                Propagation::Continue
                            }
                        }
                        _ => Propagation::Continue,
                    };
                    if let Some(next) = next_val {
                        val = next;
                        apply_slider_value(window, host, fill, thumb, track_w, thumb_d, next);
                        if let Some(cb) = &mut on_change {
                            cb(next);
                        }
                    }
                    prop
                });
        }
        host
    }
}

fn slider_metrics(track_w: f32, thumb_d: f32, ratio: f32) -> (f32, f32) {
    let usable = (track_w - thumb_d).max(1.0);
    let thumb_x = ratio * usable;
    let fill_w = if ratio <= 1e-4 {
        0.0
    } else {
        thumb_x + thumb_d * 0.5
    };
    (fill_w, thumb_x)
}

fn slider_fill_layout(fill_w: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(7.0))
        .size(px(fill_w), px(4.0));
    if fill_w <= 0.5 {
        base.display_none()
    } else {
        base
    }
}

fn apply_slider_value(
    window: &mut Window,
    host: NodeId,
    fill: NodeId,
    thumb: NodeId,
    track_w: f32,
    thumb_d: f32,
    ratio: f32,
) {
    let (fill_w, thumb_x) = slider_metrics(track_w, thumb_d, ratio);
    let _ = window
        .tree
        .set_layout_style(fill, Arc::new(slider_fill_layout(fill_w)));
    let _ = window.tree.set_layout_style(
        thumb,
        Arc::new(
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(thumb_x), px(3.0))
                .size(px(thumb_d), px(thumb_d)),
        ),
    );
    window
        .tree
        .rare_mut(host)
        .expect("live slider host")
        .a11y_value = Some(format_smolstr!("{:.0}%", ratio * 100.0));
    window.mark_scene_dirty();
}
