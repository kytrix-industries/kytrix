use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    event::KeyCode,
    interaction::{
        EventPhase, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation, RoutedEvent,
    },
    math::{LogicalEdges, LogicalPx, LogicalRect, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    controls::TextInput,
    kit::{
        GlassOverlay, Icon, IconName, OverlayDirection, OverlayTransition, UiContext,
        attach_button_motion, attach_row_motion, wire_click_handler,
    },
    theme::{ControlSize, SurfaceRole, TextRole},
};

#[derive(Clone, Debug)]
pub struct SelectOption {
    pub id: SmolStr,
    pub label: SmolStr,
    pub meta: Option<SmolStr>,
}

impl SelectOption {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            meta: None,
        }
    }

    pub fn meta(mut self, meta: impl Into<SmolStr>) -> Self {
        self.meta = Some(meta.into());
        self
    }
}

pub struct Select {
    pub options: Vec<SelectOption>,
    pub selected: Option<usize>,
    pub placeholder: SmolStr,
    pub size: ControlSize,
    pub width: LogicalPx,
    pub open: bool,
    pub disabled: bool,
    pub animate_enter: bool,
    pub anchor: LogicalRect,
}

impl Select {
    pub fn new(options: Vec<SelectOption>, selected: Option<usize>) -> Self {
        Self {
            options,
            selected,
            placeholder: SmolStr::new_static("Select..."),
            size: ControlSize::Sm,
            width: px(140.0),
            open: false,
            disabled: false,
            animate_enter: true,
            anchor: LogicalRect::ZERO,
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn placeholder(mut self, text: impl Into<SmolStr>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub const fn open(mut self, open: bool, anchor: LogicalRect) -> Self {
        self.open = open;
        self.anchor = anchor;
        self
    }

    pub const fn animate_enter(mut self, animate: bool) -> Self {
        self.animate_enter = animate;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
    ) -> (NodeId, Option<(NodeId, PopupId)>) {
        self.mount_boxed(ctx, parent, None, None, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: impl FnMut() + 'static,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Option<(NodeId, PopupId)>) {
        self.mount_boxed(
            ctx,
            parent,
            Some(Box::new(on_toggle)),
            Some(Box::new(on_select)),
            None,
        )
    }

    pub fn mount_interactive(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: impl FnMut() + 'static,
        on_select: impl FnMut(usize) + 'static,
        on_dismiss: Option<Box<dyn FnMut(PopupId)>>,
    ) -> (NodeId, Option<(NodeId, PopupId)>) {
        self.mount_boxed(
            ctx,
            parent,
            Some(Box::new(on_toggle)),
            Some(Box::new(on_select)),
            on_dismiss,
        )
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: Option<Box<dyn FnMut()>>,
        on_select: Option<Box<dyn FnMut(usize)>>,
        on_dismiss: Option<Box<dyn FnMut(PopupId)>>,
    ) -> (NodeId, Option<(NodeId, PopupId)>) {
        let h = ctx.theme.density.control_height(self.size);
        let mut vis = ctx.theme.surface_visual(SurfaceRole::Content);
        let rest_border = if self.open {
            ctx.theme.palette.accent_border
        } else {
            ctx.theme.palette.content_border
        };
        vis = vis.with_border(px(1.0), rest_border);
        let rest_bg = vis.background;
        if self.disabled {
            vis = vis.with_opacity(0.45);
        }
        let trigger = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .size(self.width, h)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0)),
            vis,
        );
        let current_label = self
            .selected
            .and_then(|i| self.options.get(i))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| self.placeholder.clone());
        let fg = if self.selected.is_some() {
            ctx.theme.palette.text_primary
        } else {
            ctx.theme.palette.text_muted
        };
        ctx.set_a11y(
            trigger,
            accesskit::Role::ComboBox,
            current_label.clone(),
            None,
        );
        ctx.set_focusable(
            trigger,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            trigger,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(trigger, !self.disabled);
        attach_button_motion(
            ctx,
            trigger,
            rest_bg,
            Some(rest_border),
            false,
            self.disabled,
        );
        if let Some(cb) = on_toggle {
            wire_click_handler(ctx, trigger, self.disabled, cb);
        }

        ctx.mount_text(
            trigger,
            current_label,
            TextRole::Body,
            fg,
            LayoutStyle::default().flex_grow(1.0),
        );
        Icon::new(if self.open {
            IconName::ChevronUp
        } else {
            IconName::ChevronDown
        })
        .size(px(11.0))
        .color(ctx.theme.palette.text_muted)
        .mount(ctx, trigger);

        let popup = if self.open && !self.disabled {
            let root = ctx.root();
            let list = GlassOverlay::new()
                .layout(
                    LayoutStyle::default()
                        .absolute()
                        .width(self.width)
                        .padding(LogicalEdges::all(px(4.0)))
                        .gap(px(0.0), px(2.0)),
                )
                .z_index(160)
                .mount(ctx, root);
            if self.animate_enter {
                OverlayTransition::animate_enter(ctx, list, OverlayDirection::FromTop);
            }
            ctx.set_a11y(
                list,
                accesskit::Role::ListBox,
                SmolStr::new_static("options"),
                None,
            );
            let shared_select = on_select.map(|cb| Rc::new(RefCell::new(cb)));
            let count = self.options.len();
            let selected_idx = self.selected.unwrap_or(0);
            for (idx, opt) in self.options.iter().enumerate() {
                let is_sel = self.selected == Some(idx);
                let row_bg = if is_sel {
                    ctx.theme.palette.accent_soft
                } else {
                    ui_core::color::Color::TRANSPARENT
                };
                let row = ctx.mount_box(
                    list,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(ctx.theme.density.row_height)
                        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                        .align_center()
                        .justify_between(),
                    VisualStyle::default()
                        .with_background(row_bg)
                        .with_radius(ctx.theme.radius.control),
                );
                ctx.set_a11y(row, accesskit::Role::ListBoxOption, opt.label.clone(), None);
                ctx.set_focusable(row, FocusPolicy::TabStop);
                ctx.set_cursor(row, Cursor::Pointer);
                attach_row_motion(ctx, row, row_bg, false);
                if let Some(shared) = &shared_select {
                    let cb = Rc::clone(shared);
                    wire_click_handler(ctx, row, false, move || {
                        (cb.borrow_mut())(idx);
                    });
                }
                ctx.mount_text(
                    row,
                    opt.label.clone(),
                    TextRole::Body,
                    if is_sel {
                        ctx.theme.palette.accent
                    } else {
                        ctx.theme.palette.text_primary
                    },
                    LayoutStyle::default(),
                );
                if let Some(meta) = &opt.meta {
                    ctx.mount_text(
                        row,
                        meta.clone(),
                        TextRole::Micro,
                        ctx.theme.palette.text_muted,
                        LayoutStyle::default(),
                    );
                }
            }
            if count > 0
                && let Some(shared) = shared_select
            {
                let cb_key = Rc::clone(&shared);
                ctx.window
                    .interaction
                    .on_event(list, EventPhase::Bubble, move |ev, _| {
                        if let RoutedEvent::KeyDown {
                            key, repeat: false, ..
                        } = ev.event
                        {
                            match key {
                                KeyCode::ArrowDown => {
                                    (cb_key.borrow_mut())((selected_idx + 1) % count);
                                    return Propagation::Stop;
                                }
                                KeyCode::ArrowUp => {
                                    (cb_key.borrow_mut())((selected_idx + count - 1) % count);
                                    return Propagation::Stop;
                                }
                                _ => {}
                            }
                        }
                        Propagation::Continue
                    });
            }
            let pid = ctx.window.interaction.popups.open(
                list,
                PopupKind::Popover,
                Some(PopupPlacement {
                    anchor: self.anchor,
                    side: PopupSide::Bottom,
                    offset: 4.0,
                    margin: 6.0,
                }),
                on_dismiss,
            );
            Some((list, pid))
        } else {
            None
        };
        (trigger, popup)
    }
}

pub struct Combobox {
    pub query: SmolStr,
    pub placeholder: SmolStr,
    pub options: Vec<SelectOption>,
    pub highlighted: usize,
    pub width: LogicalPx,
    pub animate_enter: bool,
}

impl Combobox {
    pub fn new(query: impl Into<SmolStr>, options: Vec<SelectOption>) -> Self {
        Self {
            query: query.into(),
            placeholder: SmolStr::new_static("Search symbol..."),
            options,
            highlighted: 0,
            width: px(240.0),
            animate_enter: false,
        }
    }

    pub fn placeholder(mut self, text: impl Into<SmolStr>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub const fn highlighted(mut self, idx: usize) -> Self {
        self.highlighted = idx;
        self
    }

    pub const fn animate_enter(mut self, animate: bool) -> Self {
        self.animate_enter = animate;
        self
    }

    pub fn filtered(&self) -> Vec<&SelectOption> {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.options.iter().collect();
        }
        self.options
            .iter()
            .filter(|o| {
                o.label.to_ascii_lowercase().contains(&q)
                    || o.id.to_ascii_lowercase().contains(&q)
                    || o.meta
                        .as_ref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId, Vec<NodeId>) {
        self.mount_boxed(ctx, parent, None, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_query: impl FnMut(SmolStr) + 'static,
        on_select: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId, Vec<NodeId>) {
        self.mount_boxed(
            ctx,
            parent,
            Some(Box::new(on_query)),
            Some(Box::new(on_select)),
        )
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_query: Option<Box<dyn FnMut(SmolStr)>>,
        on_select: Option<Box<dyn FnMut(SmolStr)>>,
    ) -> (NodeId, NodeId, Vec<NodeId>) {
        let panel = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(self.width)
                    .padding(LogicalEdges::all(px(6.0)))
                    .gap(px(0.0), px(4.0)),
            )
            .z_index(130)
            .mount(ctx, parent);
        if self.animate_enter {
            OverlayTransition::animate_enter(ctx, panel, OverlayDirection::FromTop);
        }

        let matches: Vec<SelectOption> = self.filtered().into_iter().cloned().collect();
        let shared_select = on_select.map(|cb| Rc::new(RefCell::new(cb)));
        let highlighted = self.highlighted.min(matches.len().saturating_sub(1));
        let submit_id = matches.get(highlighted).map(|o| o.id.clone());

        let input_builder = TextInput::new(self.query.clone())
            .placeholder(self.placeholder.clone())
            .leading_icon(IconName::Search)
            .clearable(true)
            .focused(true);
        let (_, input_node) = if let (Some(on_query), Some(shared)) = (on_query, &shared_select) {
            let submit_sel = Rc::clone(shared);
            input_builder.mount_with(ctx, panel, on_query, move |_| {
                if let Some(id) = &submit_id {
                    (submit_sel.borrow_mut())(id.clone());
                }
            })
        } else {
            input_builder.mount(ctx, panel)
        };

        let mut item_nodes = Vec::with_capacity(matches.len());
        for (idx, opt) in matches.into_iter().enumerate() {
            let active = idx == highlighted;
            let row_bg = if active {
                ctx.theme.palette.accent_soft
            } else {
                ui_core::color::Color::TRANSPARENT
            };
            let row = ctx.mount_box(
                panel,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(ctx.theme.density.row_height)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between(),
                VisualStyle::default()
                    .with_background(row_bg)
                    .with_radius(ctx.theme.radius.control),
            );
            ctx.set_a11y(row, accesskit::Role::ListBoxOption, opt.label.clone(), None);
            ctx.set_focusable(row, FocusPolicy::TabStop);
            ctx.set_cursor(row, Cursor::Pointer);
            attach_row_motion(ctx, row, row_bg, false);
            if let Some(shared) = &shared_select {
                let cb = Rc::clone(shared);
                let opt_id = opt.id.clone();
                wire_click_handler(ctx, row, false, move || {
                    (cb.borrow_mut())(opt_id.clone());
                });
            }
            ctx.mount_text(
                row,
                opt.label.clone(),
                TextRole::Body,
                if active {
                    ctx.theme.palette.accent
                } else {
                    ctx.theme.palette.text_primary
                },
                LayoutStyle::default(),
            );
            if let Some(meta) = &opt.meta {
                ctx.mount_text(
                    row,
                    meta.clone(),
                    TextRole::Micro,
                    ctx.theme.palette.text_muted,
                    LayoutStyle::default(),
                );
            }
            item_nodes.push(row);
        }
        (panel, input_node, item_nodes)
    }
}
