use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    app::Window,
    event::PointerButton,
    interaction::{EventPhase, PopupDismissHandler, PopupId, PopupKind, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::VisualStyle,
    tree::NodeId,
};

use crate::{
    controls::button::{Button, ButtonTone, IconButton},
    kit::{
        context::{UiContext, col_g, col_w, ls, row_c, row_w},
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition},
        surface::GlassOverlay,
    },
    theme::{TextRole, Theme},
};

widget_struct! {
    pub struct Dialog {
        description: Option<SmolStr> = None,
        confirm_label: SmolStr = SmolStr::new_static("Confirm"),
        cancel_label: SmolStr = SmolStr::new_static("Cancel"),
        confirm_tone: ButtonTone = ButtonTone::Primary,
        show_confirm: bool = true,
        width: LogicalPx = px(380.0),
        dismissible: bool = true,
        animate_enter: bool = true,
    }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        const show_confirm: bool;
        into_some description: SmolStr;
        into cancel_label: SmolStr;
        const width: LogicalPx;
        const dismissible: bool;
        const animate_enter: bool;
    }
}

impl Dialog {
    pub fn confirm_label(mut self, label: impl Into<SmolStr>, tone: ButtonTone) -> Self {
        (self.confirm_label, self.confirm_tone) = (label.into(), tone);
        self
    }

    fwd_fn!(mount_with(ctx: &mut UiContext<'_>, parent: NodeId, on_confirm: impl FnMut() + 'static, on_cancel: impl FnMut() + 'static, on_dismiss: Option<PopupDismissHandler>) -> (NodeId, NodeId, PopupId) => mount_with_boxed(ctx, parent, Box::new(on_confirm), Rc::new(RefCell::new(on_cancel)), on_dismiss));

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_confirm: Box<dyn FnMut()>,
        cancel: Rc<RefCell<dyn FnMut()>>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (NodeId, NodeId, PopupId) {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let scrim = ctx.mount_box(
            parent,
            ls().absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(p.scrim),
        );
        ctx.set_z_index(scrim, 220);
        let modal = GlassOverlay::new()
            .layout(
                col_g(sp.lg.0)
                    .width(self.width)
                    .padding(LogicalEdges::all(sp.xl)),
            )
            .z_index(221)
            .mount(ctx, scrim);
        if self.animate_enter {
            OverlayTransition::animate_scrim_enter(ctx, scrim);
            OverlayTransition::animate_enter(ctx, modal, OverlayDirection::Center);
        }
        ctx.set_a11y(modal, accesskit::Role::Dialog, self.title.clone(), None);
        ctx.window
            .tree
            .rare_mut(modal)
            .expect("live modal node")
            .is_popup_root = true;
        ctx.window.interaction.focus.set_trap(Some(modal));
        if self.dismissible {
            let cb = Rc::clone(&cancel);
            ctx.window
                .interaction
                .on_event(scrim, EventPhase::Target, move |ev, _| {
                    if let RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    } = ev.event
                    {
                        (cb.borrow_mut())();
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }
        let hdr = ctx.mount_box_plain(modal, row_c(0.0).width_percent(1.0).justify_between());
        ctx.text(hdr, self.title.clone(), TextRole::Heading, p.text_primary);
        if self.dismissible {
            let cb = Rc::clone(&cancel);
            IconButton::new(IconName::Close, "Close dialog")
                .mount_with(ctx, hdr, move || (cb.borrow_mut())());
        }
        let body = ctx.mount_box_plain(modal, col_w(sp.sm.0));
        if let Some(desc) = &self.description {
            ctx.text(body, desc.clone(), TextRole::Body, p.text_secondary);
        }
        let footer = ctx.mount_box_plain(modal, row_w(sp.md.0).justify_end());
        let cb = Rc::clone(&cancel);
        Button::new(self.cancel_label.clone())
            .tone(ButtonTone::Default)
            .mount_with(ctx, footer, move || (cb.borrow_mut())());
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
        (scrim, body, pid)
    }

    pub fn dismiss(
        window: &mut Window,
        scrim: NodeId,
        modal: Option<NodeId>,
        pid: PopupId,
        theme: &Theme,
    ) {
        if modal.is_some() && window.interaction.focus.active_trap() == modal {
            window.interaction.focus.set_trap(None);
        }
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
