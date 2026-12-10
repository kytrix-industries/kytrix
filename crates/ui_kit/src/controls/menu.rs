use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    color::Color,
    interaction::{PopupDismissHandler, PopupId, PopupKind, PopupPlacement, PopupSide},
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{
        GlassOverlay, Icon, IconName, OverlayDirection, OverlayTransition, Separator, UiContext,
        attach_row_motion, wire_click_handler,
    },
    theme::TextRole,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuTone {
    #[default]
    Default,
    Buy,
    Sell,
    Danger,
}

#[derive(Clone, Debug)]
pub enum MenuItem {
    Action {
        id: SmolStr,
        label: SmolStr,
        shortcut: Option<SmolStr>,
        icon: Option<IconName>,
        tone: MenuTone,
        disabled: bool,
    },
    Header(SmolStr),
    Separator,
}

impl MenuItem {
    pub fn action(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self::Action {
            id: id.into(),
            label: label.into(),
            shortcut: None,
            icon: None,
            tone: MenuTone::Default,
            disabled: false,
        }
    }

    pub fn with_shortcut(mut self, shortcut: impl Into<SmolStr>) -> Self {
        if let Self::Action { shortcut: s, .. } = &mut self {
            *s = Some(shortcut.into());
        }
        self
    }

    pub fn with_icon(mut self, icon: IconName) -> Self {
        if let Self::Action { icon: ic, .. } = &mut self {
            *ic = Some(icon);
        }
        self
    }

    pub fn with_tone(mut self, tone: MenuTone) -> Self {
        if let Self::Action { tone: t, .. } = &mut self {
            *t = tone;
        }
        self
    }

    pub fn with_disabled(mut self, disabled: bool) -> Self {
        if let Self::Action { disabled: d, .. } = &mut self {
            *d = disabled;
        }
        self
    }
}

pub struct ContextMenu {
    pub items: Vec<MenuItem>,
    pub width: LogicalPx,
    pub position: LogicalPoint,
    pub parent_popup: Option<PopupId>,
    pub highlighted: Option<usize>,
    pub animate_enter: bool,
}

impl ContextMenu {
    pub fn new(items: Vec<MenuItem>, position: LogicalPoint) -> Self {
        Self {
            items,
            width: px(210.0),
            position,
            parent_popup: None,
            highlighted: None,
            animate_enter: true,
        }
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub const fn submenu_of(mut self, parent: PopupId) -> Self {
        self.parent_popup = Some(parent);
        self
    }

    pub const fn highlighted(mut self, index: Option<usize>) -> Self {
        self.highlighted = index;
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
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, PopupId, Vec<NodeId>) {
        self.mount_boxed(ctx, parent, None, on_dismiss)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_action: impl FnMut(SmolStr) + 'static,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, PopupId, Vec<NodeId>) {
        self.mount_boxed(ctx, parent, Some(Box::new(on_action)), on_dismiss)
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_action: Option<Box<dyn FnMut(SmolStr)>>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, PopupId, Vec<NodeId>) {
        let menu = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(self.position.x, self.position.y)
                    .width(self.width)
                    .padding(LogicalEdges::all(px(4.0)))
                    .gap(px(0.0), px(2.0)),
            )
            .z_index(160)
            .mount(ctx, parent);
        if self.animate_enter {
            let dir = if self.parent_popup.is_some() {
                OverlayDirection::FromLeft
            } else {
                OverlayDirection::FromTop
            };
            OverlayTransition::animate_enter(ctx, menu, dir);
        }
        ctx.set_a11y(
            menu,
            accesskit::Role::Menu,
            SmolStr::new_static("menu"),
            None,
        );
        let rare = ctx.window.tree.rare_mut(menu).expect("live menu node");
        rare.is_popup_root = true;
        rare.is_roving_scope = true;

        let shared_action = on_action.map(|cb| Rc::new(RefCell::new(cb)));
        let mut action_nodes = Vec::new();
        for (idx, item) in self.items.iter().enumerate() {
            match item {
                MenuItem::Separator => {
                    Separator::horizontal().margin(px(2.0)).mount(ctx, menu);
                }
                MenuItem::Header(title) => {
                    let hdr = ctx.mount_box(
                        menu,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .padding(LogicalEdges::xy(px(8.0), px(3.0))),
                        VisualStyle::default(),
                    );
                    ctx.mount_text(
                        hdr,
                        title.clone(),
                        TextRole::Micro,
                        ctx.theme.palette.text_muted,
                        LayoutStyle::default(),
                    );
                }
                MenuItem::Action {
                    id,
                    label,
                    shortcut,
                    icon,
                    tone,
                    disabled,
                } => {
                    let fg = match tone {
                        MenuTone::Default => ctx.theme.palette.text_primary,
                        MenuTone::Buy => ctx.theme.palette.market_up,
                        MenuTone::Sell => ctx.theme.palette.market_down,
                        MenuTone::Danger => ctx.theme.palette.danger,
                    };
                    let row_bg = if self.highlighted == Some(idx) && !disabled {
                        ctx.theme.palette.hover_veil
                    } else {
                        Color::TRANSPARENT
                    };
                    let mut vis = VisualStyle::default()
                        .with_background(row_bg)
                        .with_radius(ctx.theme.radius.control);
                    if *disabled {
                        vis = vis.with_opacity(0.4);
                    }
                    let row = ctx.mount_box(
                        menu,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(ctx.theme.density.row_height)
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center()
                            .justify_between()
                            .gap(px(8.0), px(0.0)),
                        vis,
                    );
                    ctx.set_a11y(row, accesskit::Role::MenuItem, label.clone(), None);
                    ctx.set_focusable(
                        row,
                        if *disabled {
                            FocusPolicy::None
                        } else {
                            FocusPolicy::TabStop
                        },
                    );
                    ctx.set_cursor(
                        row,
                        if *disabled {
                            Cursor::NotAllowed
                        } else {
                            Cursor::Pointer
                        },
                    );
                    ctx.set_enabled(row, !disabled);
                    attach_row_motion(ctx, row, row_bg, *disabled);
                    if !*disabled && let Some(shared) = &shared_action {
                        let cb = Rc::clone(shared);
                        let action_id = id.clone();
                        wire_click_handler(ctx, row, false, move || {
                            (cb.borrow_mut())(action_id.clone());
                        });
                    }

                    let left = ctx.mount_box(
                        row,
                        LayoutStyle::default()
                            .row()
                            .align_center()
                            .gap(px(6.0), px(0.0)),
                        VisualStyle::default(),
                    );
                    if let Some(ic) = icon {
                        Icon::new(*ic).size(px(12.0)).color(fg).mount(ctx, left);
                    }
                    ctx.mount_text(
                        left,
                        label.clone(),
                        TextRole::Body,
                        fg,
                        LayoutStyle::default(),
                    );
                    if let Some(sc) = shortcut {
                        ctx.mount_text(
                            row,
                            sc.clone(),
                            TextRole::Micro,
                            ctx.theme.palette.text_muted,
                            LayoutStyle::default(),
                        );
                    }
                    action_nodes.push(row);
                }
            }
        }

        let kind = match self.parent_popup {
            Some(pid) => PopupKind::Submenu { parent: pid },
            None => PopupKind::Menu,
        };
        let placement = Some(PopupPlacement {
            anchor: LogicalRect::new(self.position.x, self.position.y, px(1.0), px(1.0)),
            side: if self.parent_popup.is_some() {
                PopupSide::Right
            } else {
                PopupSide::Bottom
            },
            offset: 2.0,
            margin: 6.0,
        });
        let popup_id = ctx
            .window
            .interaction
            .popups
            .open(menu, kind, placement, on_dismiss);
        (menu, popup_id, action_nodes)
    }
}
