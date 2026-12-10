use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    app::Window,
    event::PointerButton,
    interaction::{
        EventPhase, PopupDismissHandler, PopupId, PopupKind, PopupPlacement, PopupSide,
        Propagation, RoutedEvent,
    },
    math::{LogicalEdges, LogicalPx, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};

use crate::{
    controls::{AlertTone, Button, ButtonTone, IconButton},
    kit::{GlassOverlay, Icon, IconName, OverlayDirection, OverlayTransition, UiContext},
    theme::{ControlSize, TextRole, Theme},
};

fn direction_for_side(side: PopupSide) -> OverlayDirection {
    match side {
        PopupSide::Top => OverlayDirection::FromBottom,
        PopupSide::Bottom => OverlayDirection::FromTop,
        PopupSide::Left => OverlayDirection::FromRight,
        PopupSide::Right => OverlayDirection::FromLeft,
    }
}

pub struct Tooltip {
    pub text: SmolStr,
    pub anchor: LogicalRect,
    pub side: PopupSide,
    pub animate_enter: bool,
}

impl Tooltip {
    pub fn new(text: impl Into<SmolStr>, anchor: LogicalRect) -> Self {
        Self {
            text: text.into(),
            anchor,
            side: PopupSide::Top,
            animate_enter: true,
        }
    }

    pub const fn side(mut self, side: PopupSide) -> Self {
        self.side = side;
        self
    }

    pub const fn animate_enter(mut self, animate: bool) -> Self {
        self.animate_enter = animate;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, PopupId) {
        let tip = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(self.anchor.origin.x, self.anchor.origin.y)
                    .padding(LogicalEdges::xy(px(8.0), px(4.0))),
            )
            .z_index(200)
            .mount(ctx, parent);
        ctx.window
            .tree
            .rare_mut(tip)
            .expect("live tooltip node")
            .pointer_transparent = true;
        if self.animate_enter {
            OverlayTransition::animate_enter(ctx, tip, direction_for_side(self.side));
        }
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

    pub fn dismiss(
        window: &mut Window,
        node: NodeId,
        pid: PopupId,
        side: PopupSide,
        theme: &Theme,
    ) {
        window.interaction.popups.discard(pid);
        OverlayTransition::animate_exit_and_remove(window, node, theme, direction_for_side(side));
    }
}

pub struct Popover {
    pub anchor: LogicalRect,
    pub side: PopupSide,
    pub width: LogicalPx,
    pub animate_enter: bool,
}

impl Popover {
    pub const fn new(anchor: LogicalRect, width: LogicalPx) -> Self {
        Self {
            anchor,
            side: PopupSide::Bottom,
            width,
            animate_enter: true,
        }
    }

    pub const fn side(mut self, side: PopupSide) -> Self {
        self.side = side;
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
    ) -> (NodeId, PopupId) {
        let node = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(self.anchor.origin.x, self.anchor.origin.y)
                    .width(self.width)
                    .padding(LogicalEdges::all(ctx.theme.spacing.md))
                    .gap(px(0.0), ctx.theme.spacing.sm),
            )
            .z_index(140)
            .mount(ctx, parent);
        if self.animate_enter {
            OverlayTransition::animate_enter(ctx, node, direction_for_side(self.side));
        }
        ctx.window
            .tree
            .rare_mut(node)
            .expect("live popover node")
            .is_popup_root = true;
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

    pub fn dismiss(
        window: &mut Window,
        node: NodeId,
        pid: PopupId,
        side: PopupSide,
        theme: &Theme,
    ) {
        window.interaction.popups.discard(pid);
        OverlayTransition::animate_exit_and_remove(window, node, theme, direction_for_side(side));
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
    pub animate_enter: bool,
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
            animate_enter: true,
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

    pub const fn animate_enter(mut self, animate: bool) -> Self {
        self.animate_enter = animate;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, NodeId, PopupId) {
        let (_, modal, body_slot, pid) = self.mount_full_boxed(ctx, parent, None, None, on_dismiss);
        (modal, body_slot, pid)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_confirm: impl FnMut() + 'static,
        on_cancel: impl FnMut() + 'static,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, NodeId, PopupId) {
        let (scrim, _, body_slot, pid) = self.mount_full_boxed(
            ctx,
            parent,
            Some(Box::new(on_confirm)),
            Some(Box::new(on_cancel)),
            on_dismiss,
        );
        (scrim, body_slot, pid)
    }

    pub fn mount_full(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_confirm: impl FnMut() + 'static,
        on_cancel: impl FnMut() + 'static,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, NodeId, NodeId, PopupId) {
        self.mount_full_boxed(
            ctx,
            parent,
            Some(Box::new(on_confirm)),
            Some(Box::new(on_cancel)),
            on_dismiss,
        )
    }

    fn mount_full_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_confirm: Option<Box<dyn FnMut()>>,
        on_cancel: Option<Box<dyn FnMut()>>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, NodeId, NodeId, PopupId) {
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
        if self.animate_enter {
            OverlayTransition::animate_scrim_enter(ctx, scrim);
            OverlayTransition::animate_enter(ctx, modal, OverlayDirection::Center);
        }
        ctx.set_a11y(modal, accesskit::Role::Dialog, self.title.clone(), None);
        let rare = ctx.window.tree.rare_mut(modal).expect("live modal node");
        rare.is_popup_root = true;
        rare.is_focus_scope = true;
        rare.is_focus_trap = true;

        let cancel_shared = on_cancel.map(|cb| Rc::new(RefCell::new(cb)));
        if self.dismissible
            && let Some(shared) = &cancel_shared
        {
            let cb_scrim = Rc::clone(shared);
            ctx.window
                .interaction
                .on_event(scrim, EventPhase::Target, move |ev, _| {
                    if let RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    } = ev.event
                    {
                        (cb_scrim.borrow_mut())();
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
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
        if self.dismissible
            && let Some(shared) = &cancel_shared
        {
            let cb = Rc::clone(shared);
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
        let cancel_btn = Button::new(self.cancel_label.clone()).tone(ButtonTone::Default);
        if let Some(shared) = &cancel_shared {
            let cb_cancel = Rc::clone(shared);
            cancel_btn.mount_with(ctx, footer, move || {
                (cb_cancel.borrow_mut())();
            });
        } else {
            cancel_btn.mount(ctx, footer);
        }
        if self.show_confirm {
            let confirm_btn = Button::new(self.confirm_label.clone()).tone(self.confirm_tone);
            if let Some(cb_confirm) = on_confirm {
                confirm_btn.mount_with(ctx, footer, cb_confirm);
            } else {
                confirm_btn.mount(ctx, footer);
            }
        }

        let pid = ctx.window.interaction.popups.open(
            modal,
            PopupKind::Modal {
                dismissible: self.dismissible,
            },
            None,
            on_dismiss,
        );
        (scrim, modal, body_slot, pid)
    }

    pub fn dismiss(
        window: &mut Window,
        scrim: NodeId,
        modal: Option<NodeId>,
        pid: PopupId,
        theme: &Theme,
    ) {
        window.interaction.popups.discard(pid);
        OverlayTransition::animate_scrim_exit_and_remove(
            window,
            scrim,
            modal,
            theme,
            OverlayDirection::Center,
        );
    }
}

#[derive(Clone, Debug)]
pub struct ToastItem {
    pub id: SmolStr,
    pub title: SmolStr,
    pub detail: Option<SmolStr>,
    pub tone: AlertTone,
}

impl ToastItem {
    pub fn new(title: impl Into<SmolStr>, tone: AlertTone) -> Self {
        let title_str: SmolStr = title.into();
        Self {
            id: title_str.clone(),
            title: title_str,
            detail: None,
            tone,
        }
    }

    pub fn id(mut self, id: impl Into<SmolStr>) -> Self {
        self.id = id.into();
        self
    }

    pub fn detail(mut self, detail: impl Into<SmolStr>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

type ToastDismissCallback = Rc<RefCell<dyn FnMut(usize)>>;

pub struct ToastStack {
    pub items: Vec<ToastItem>,
    pub width: LogicalPx,
    pub animate_enter: bool,
}

impl ToastStack {
    pub fn new(items: Vec<ToastItem>) -> Self {
        Self {
            items,
            width: px(300.0),
            animate_enter: true,
        }
    }

    pub const fn animate_enter(mut self, animate: bool) -> Self {
        self.animate_enter = animate;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_inner(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_dismiss: impl FnMut(usize) + 'static,
    ) -> NodeId {
        self.mount_inner(ctx, parent, Some(Rc::new(RefCell::new(on_dismiss))))
    }

    fn mount_inner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_dismiss: Option<ToastDismissCallback>,
    ) -> NodeId {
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
        for (idx, item) in self.items.iter().enumerate() {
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
            if self.animate_enter {
                OverlayTransition::animate_enter(ctx, card, OverlayDirection::FromRight);
            }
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
            if let Some(cb) = &on_dismiss {
                let dismiss_cb = Rc::clone(cb);
                IconButton::new(IconName::Close, "Dismiss notification")
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .mount_with(ctx, card, move || {
                        (dismiss_cb.borrow_mut())(idx);
                    });
            }
        }
        host
    }
}
