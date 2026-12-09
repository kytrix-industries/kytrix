use smol_str::SmolStr;
use ui_core::{
    animation::PropertyKind,
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{Icon, IconName, UiContext, wire_click_handler},
    theme::TextRole,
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
}

impl Checkbox {
    pub fn new(label: impl Into<SmolStr>, state: CheckState) -> Self {
        Self {
            label: label.into(),
            state,
            disabled: false,
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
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
        wire_click_handler(ctx, row, self.disabled, on_toggle);

        let is_on = !matches!(self.state, CheckState::Unchecked);
        let box_vis = if is_on {
            VisualStyle::default()
                .with_background(ctx.theme.palette.accent)
                .with_radius(ctx.theme.radius.control)
                .with_border(px(1.0), ctx.theme.palette.accent_border)
        } else {
            VisualStyle::default()
                .with_background(ctx.theme.palette.sunken)
                .with_radius(ctx.theme.radius.control)
                .with_border(px(1.0), ctx.theme.palette.divider)
        };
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
        wire_click_handler(ctx, row, self.disabled, on_toggle);

        let track_bg = if self.checked {
            ctx.theme.palette.market_up.with_opacity(0.32)
        } else {
            ctx.theme.palette.sunken
        };
        let track_border = if self.checked {
            ctx.theme.palette.market_up_border
        } else {
            ctx.theme.palette.divider
        };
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
        if (from_x - target_x).abs() > 0.01 {
            ctx.animate_spring_scalar(thumb, PropertyKind::TranslateX, from_x, target_x);
        } else if target_x > 0.0 {
            ctx.window.timeline.start_scalar(
                Some(thumb),
                PropertyKind::TranslateX,
                target_x,
                target_x,
                ui_core::animation::TransitionCurve::Timed {
                    duration_s: 0.0,
                    easing: ui_core::animation::Easing::Linear,
                    repeat: ui_core::animation::RepeatMode::Once,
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
}

impl RadioGroup {
    pub fn new(options: Vec<RadioOption>, selected: usize) -> Self {
        Self {
            options,
            selected,
            horizontal: true,
        }
    }

    pub const fn vertical(mut self) -> Self {
        self.horizontal = false;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
        let layout = if self.horizontal {
            LayoutStyle::default().row().gap(px(12.0), px(0.0))
        } else {
            LayoutStyle::default().column().gap(px(0.0), px(6.0))
        };
        let group = ctx.mount_box(parent, layout, VisualStyle::default());
        ctx.set_a11y(
            group,
            accesskit::Role::RadioGroup,
            SmolStr::new_static("radio group"),
            None,
        );
        let mut nodes = Vec::with_capacity(self.options.len());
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
            ctx.set_focusable(row, FocusPolicy::TabStop);
            ctx.set_cursor(row, Cursor::Pointer);

            let outer = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .size(px(14.0), px(14.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default()
                    .with_background(ctx.theme.palette.sunken)
                    .with_radius(px(7.0))
                    .with_border(
                        px(1.0),
                        if is_sel {
                            ctx.theme.palette.accent_border
                        } else {
                            ctx.theme.palette.divider
                        },
                    ),
            );
            if is_sel {
                ctx.mount_box(
                    outer,
                    LayoutStyle::default().size(px(6.0), px(6.0)),
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.accent)
                        .with_radius(px(3.0)),
                );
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
        (group, nodes)
    }
}

pub struct Slider {
    pub value: f32,
    pub width: LogicalPx,
    pub label: Option<SmolStr>,
}

impl Slider {
    pub const fn new(value: f32) -> Self {
        Self {
            value,
            width: px(160.0),
            label: None,
        }
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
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
            VisualStyle::default(),
        );
        ctx.set_a11y(
            host,
            accesskit::Role::Slider,
            self.label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("slider")),
            Some(SmolStr::new(format!("{:.0}%", ratio * 100.0))),
        );
        ctx.set_focusable(host, FocusPolicy::TabStop);
        ctx.set_cursor(host, Cursor::Pointer);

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
        ctx.mount_box(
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
        host
    }
}
