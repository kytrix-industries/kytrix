use smol_str::SmolStr;
use ui_core::{
    interaction::{PopupId, PopupKind, PopupPlacement, PopupSide},
    math::{LogicalEdges, LogicalPx, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};

use crate::{
    controls::{AlertTone, Button, ButtonTone, IconButton},
    kit::{GlassOverlay, Icon, IconName, UiContext},
    theme::TextRole,
};

pub struct Tooltip {
    pub text: SmolStr,
    pub anchor: LogicalRect,
    pub side: PopupSide,
}

impl Tooltip {
    pub fn new(text: impl Into<SmolStr>, anchor: LogicalRect) -> Self {
        Self {
            text: text.into(),
            anchor,
            side: PopupSide::Top,
        }
    }

    pub const fn side(mut self, side: PopupSide) -> Self {
        self.side = side;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, PopupId) {
        let tip = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .absolute()
                    .padding(LogicalEdges::xy(px(8.0), px(4.0))),
            )
            .z_index(200)
            .mount(ctx, parent);
        ctx.set_a11y(tip, accesskit::Role::Tooltip, self.text.clone(), None);
        ctx.mount_text(
            tip,
            self.text.clone(),
            TextRole::Meta,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        let pid = ctx.window.interaction.popups.open(
            tip,
            PopupKind::Tooltip,
            Some(PopupPlacement {
                anchor: self.anchor,
                side: self.side,
                offset: 6.0,
                margin: 6.0,
            }),
            None,
        );
        (tip, pid)
    }
}

pub struct Popover {
    pub anchor: LogicalRect,
    pub side: PopupSide,
    pub width: LogicalPx,
}

impl Popover {
    pub const fn new(anchor: LogicalRect, width: LogicalPx) -> Self {
        Self {
            anchor,
            side: PopupSide::Bottom,
            width,
        }
    }

    pub const fn side(mut self, side: PopupSide) -> Self {
        self.side = side;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_dismiss: Option<Box<dyn FnMut(PopupId)>>,
    ) -> (NodeId, PopupId) {
        let node = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .absolute()
                    .width(self.width)
                    .padding(LogicalEdges::all(ctx.theme.spacing.md))
                    .gap(px(0.0), ctx.theme.spacing.sm),
            )
            .z_index(140)
            .mount(ctx, parent);
        if let Ok(rare) = ctx.window.tree.rare_mut(node) {
            rare.is_popup_root = true;
        }
        let pid = ctx.window.interaction.popups.open(
            node,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor: self.anchor,
                side: self.side,
                offset: 6.0,
                margin: 8.0,
            }),
            on_dismiss,
        );
        (node, pid)
    }
}

pub struct Dialog {
    pub title: SmolStr,
    pub description: Option<SmolStr>,
    pub confirm_label: SmolStr,
    pub cancel_label: SmolStr,
    pub confirm_tone: ButtonTone,
    pub show_confirm: bool,
    pub width: LogicalPx,
    pub dismissible: bool,
}

impl Dialog {
    pub fn new(title: impl Into<SmolStr>) -> Self {
        Self {
            title: title.into(),
            description: None,
            confirm_label: SmolStr::new_static("Confirm"),
            cancel_label: SmolStr::new_static("Cancel"),
            confirm_tone: ButtonTone::Primary,
            show_confirm: true,
            width: px(380.0),
            dismissible: true,
        }
    }

    pub const fn show_confirm(mut self, show: bool) -> Self {
        self.show_confirm = show;
        self
    }

    pub fn description(mut self, desc: impl Into<SmolStr>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn confirm_label(mut self, label: impl Into<SmolStr>, tone: ButtonTone) -> Self {
        self.confirm_label = label.into();
        self.confirm_tone = tone;
        self
    }

    pub fn cancel_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.cancel_label = label.into();
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub const fn dismissible(mut self, dismissible: bool) -> Self {
        self.dismissible = dismissible;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_dismiss: Option<Box<dyn FnMut(PopupId)>>,
    ) -> (NodeId, NodeId, PopupId) {
        let scrim = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(ctx.theme.palette.scrim),
        );
        ctx.set_z_index(scrim, 220);

        let modal = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(self.width)
                    .padding(LogicalEdges::all(ctx.theme.spacing.xl))
                    .gap(px(0.0), ctx.theme.spacing.lg),
            )
            .z_index(221)
            .mount(ctx, scrim);
        ctx.set_a11y(modal, accesskit::Role::Dialog, self.title.clone(), None);
        if let Ok(rare) = ctx.window.tree.rare_mut(modal) {
            rare.is_popup_root = true;
            rare.is_focus_scope = true;
            rare.is_focus_trap = true;
        }

        let hdr = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            hdr,
            self.title.clone(),
            TextRole::Heading,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        if self.dismissible {
            IconButton::new(IconName::Close, "Close dialog").mount_with(ctx, hdr, || {});
        }

        let body_slot = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), ctx.theme.spacing.sm),
            VisualStyle::default(),
        );
        if let Some(desc) = &self.description {
            ctx.mount_text(
                body_slot,
                desc.clone(),
                TextRole::Body,
                ctx.theme.palette.text_secondary,
                LayoutStyle::default(),
            );
        }

        let footer = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end()
                .gap(ctx.theme.spacing.md, px(0.0)),
            VisualStyle::default(),
        );
        Button::new(self.cancel_label.clone())
            .tone(ButtonTone::Glass)
            .mount(ctx, footer);
        Button::new(self.confirm_label.clone())
            .tone(self.confirm_tone)
            .mount(ctx, footer);

        let pid = ctx.window.interaction.popups.open(
            modal,
            PopupKind::Modal {
                dismissible: self.dismissible,
            },
            None,
            on_dismiss,
        );
        (modal, body_slot, pid)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_confirm: impl FnMut() + 'static,
        on_cancel: impl FnMut() + 'static,
        on_dismiss: Option<Box<dyn FnMut(PopupId)>>,
    ) -> (NodeId, NodeId, PopupId) {
        let scrim = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(ctx.theme.palette.scrim),
        );
        ctx.set_z_index(scrim, 220);

        let modal = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(self.width)
                    .padding(LogicalEdges::all(ctx.theme.spacing.xl))
                    .gap(px(0.0), ctx.theme.spacing.lg),
            )
            .z_index(221)
            .mount(ctx, scrim);
        ctx.set_a11y(modal, accesskit::Role::Dialog, self.title.clone(), None);
        if let Ok(rare) = ctx.window.tree.rare_mut(modal) {
            rare.is_popup_root = true;
            rare.is_focus_scope = true;
            rare.is_focus_trap = true;
        }

        let cancel_shared = std::rc::Rc::new(std::cell::RefCell::new(on_cancel));
        let hdr = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            hdr,
            self.title.clone(),
            TextRole::Heading,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        if self.dismissible {
            let cb = std::rc::Rc::clone(&cancel_shared);
            IconButton::new(IconName::Close, "Close dialog").mount_with(ctx, hdr, move || {
                (cb.borrow_mut())();
            });
        }

        let body_slot = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), ctx.theme.spacing.sm),
            VisualStyle::default(),
        );
        if let Some(desc) = &self.description {
            ctx.mount_text(
                body_slot,
                desc.clone(),
                TextRole::Body,
                ctx.theme.palette.text_secondary,
                LayoutStyle::default(),
            );
        }

        let footer = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end()
                .gap(ctx.theme.spacing.md, px(0.0)),
            VisualStyle::default(),
        );
        let cb_cancel = std::rc::Rc::clone(&cancel_shared);
        Button::new(self.cancel_label.clone())
            .tone(ButtonTone::Glass)
            .mount_with(ctx, footer, move || {
                (cb_cancel.borrow_mut())();
            });
        if self.show_confirm {
            Button::new(self.confirm_label.clone())
                .tone(self.confirm_tone)
                .mount_with(ctx, footer, on_confirm);
        }

        let pid = ctx.window.interaction.popups.open(
            modal,
            PopupKind::Modal {
                dismissible: self.dismissible,
            },
            None,
            on_dismiss,
        );
        (scrim, body_slot, pid)
    }
}

#[derive(Clone, Debug)]
pub struct ToastItem {
    pub title: SmolStr,
    pub detail: Option<SmolStr>,
    pub tone: AlertTone,
}

impl ToastItem {
    pub fn new(title: impl Into<SmolStr>, tone: AlertTone) -> Self {
        Self {
            title: title.into(),
            detail: None,
            tone,
        }
    }

    pub fn detail(mut self, detail: impl Into<SmolStr>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

pub struct ToastStack {
    pub items: Vec<ToastItem>,
    pub width: LogicalPx,
}

impl ToastStack {
    pub fn new(items: Vec<ToastItem>) -> Self {
        Self {
            items,
            width: px(300.0),
        }
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let host = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .absolute()
                .inset_right_top(px(14.0), px(14.0))
                .column()
                .width(self.width)
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        ctx.set_z_index(host, 240);
        for item in &self.items {
            let (accent, icon) = match item.tone {
                AlertTone::Info => (ctx.theme.palette.info, IconName::Info),
                AlertTone::Success => (ctx.theme.palette.market_up, IconName::CheckCircle),
                AlertTone::Warning => (ctx.theme.palette.warning, IconName::AlertTriangle),
                AlertTone::Danger => (ctx.theme.palette.danger, IconName::XCircle),
            };
            let card = GlassOverlay::new()
                .layout(
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(px(10.0), px(8.0)))
                        .align_center()
                        .gap(px(8.0), px(0.0)),
                )
                .z_index(241)
                .mount(ctx, host);
            ctx.set_a11y(card, accesskit::Role::Alert, item.title.clone(), None);
            Icon::new(icon)
                .size(px(14.0))
                .color(accent)
                .mount(ctx, card);
            let col = ctx.mount_box(
                card,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .gap(px(0.0), px(2.0)),
                VisualStyle::default(),
            );
            ctx.mount_text(
                col,
                item.title.clone(),
                TextRole::Label,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            if let Some(d) = &item.detail {
                ctx.mount_text(
                    col,
                    d.clone(),
                    TextRole::Meta,
                    ctx.theme.palette.text_secondary,
                    LayoutStyle::default(),
                );
            }
        }
        host
    }
}
