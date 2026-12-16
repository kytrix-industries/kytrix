use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::Window,
    controls::button::{Button, ButtonTone, IconButton, IconButtonStyle},
    interaction::{
        EventPhase, OverlayLayer, PopupAlign, PopupDismissHandler, PopupId, PopupKind,
        PopupPlacement, PopupSide, Propagation, RoutedEvent,
    },
    kit::{
        context::{UiContext, col_w, ls, row_c, row_w},
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    style::LayoutStyle,
    theme::{ControlSize, OverlaySurfaceRole, TextRole, Theme},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug)]
pub struct PopoverHandle {
    id: PopupId,
    panel: NodeId,
}

impl PopoverHandle {
    pub const fn id(&self) -> PopupId {
        self.id
    }

    pub const fn panel(&self) -> NodeId {
        self.panel
    }

    pub fn dismiss(&self, window: &mut Window) -> bool {
        window.dismiss_overlay(self.id)
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct Popover {
        side: PopupSide = PopupSide::Bottom,
        align: PopupAlign = PopupAlign::Start,
        offset: f32 = 4.0,
        margin: f32 = 8.0,
        width: Option<LogicalPx> = None,
        max_height: Option<LogicalPx> = None,
        padding: Option<LogicalEdges> = None,
        trap_focus: bool = true,
        animate_enter: bool = true,
        a11y_label: SmolStr = SmolStr::new_static("popover"),
    }
    new()
    setters {
        const side: PopupSide;
        const align: PopupAlign;
        const offset: f32;
        const margin: f32;
        const_some width: LogicalPx;
        const_some max_height: LogicalPx;
        const_some padding: LogicalEdges;
        const trap_focus: bool;
        const animate_enter: bool;
        into a11y_label: SmolStr;
    }
}

impl Default for Popover {
    fn default() -> Self {
        Self::new()
    }
}

impl Popover {
    pub fn mount_persistent(
        &self,
        ctx: &mut UiContext<'_>,
        build_content: impl FnOnce(&mut UiContext<'_>, NodeId),
    ) -> PersistentHoverCardHandle {
        let sp = ctx.theme.spacing;
        let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.sm));
        let mut lay = ls()
            .column()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .padding(pad)
            .gap(px(0.0), sp.xs);
        if let Some(w) = self.width {
            lay = lay.width(w);
        }
        let vis = ctx
            .theme
            .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let root = ctx.mount_in_portal(OverlayLayer::HoverCard, lay, vis);
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
        build_content(ctx, root);
        PersistentHoverCardHandle {
            root,
            side: self.side,
            align: self.align,
            offset: self.offset,
            margin: self.margin,
            animate_enter: self.animate_enter,
            visible: false,
        }
    }

    pub fn open_anchored(
        &self,
        ctx: &mut UiContext<'_>,
        anchor: NodeId,
        build_content: impl FnOnce(&mut UiContext<'_>, NodeId),
        on_dismiss: Option<PopupDismissHandler>,
    ) -> PopoverHandle {
        let mut once = Some(build_content);
        self.open_anchored_dyn(
            ctx,
            anchor,
            &mut |c, p| (once.take().expect("popover builder"))(c, p),
            on_dismiss,
        )
    }

    fn open_anchored_dyn(
        &self,
        ctx: &mut UiContext<'_>,
        anchor: NodeId,
        build_content: &mut dyn FnMut(&mut UiContext<'_>, NodeId),
        on_dismiss: Option<PopupDismissHandler>,
    ) -> PopoverHandle {
        let sp = ctx.theme.spacing;
        let anchor_rect = ctx.window.node_screen_rect(anchor);
        let placement = PopupPlacement {
            anchor: anchor_rect,
            side: self.side,
            align: self.align,
            offset: self.offset,
            margin: self.margin,
        };
        let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.sm));
        let mut lay = ls()
            .column()
            .absolute()
            .inset_xy(
                anchor_rect.origin.x,
                px(anchor_rect.origin.y.0 + anchor_rect.size.height.0 + self.offset),
            )
            .padding(pad)
            .gap(px(0.0), sp.sm);
        if let Some(w) = self.width {
            lay = lay.width(w);
        }
        if let Some(mh) = self.max_height {
            let max_w = self.width.unwrap_or(px(480.0));
            lay = lay.max_size(max_w, mh);
        }
        let vis = ctx
            .theme
            .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let dir = match self.side {
            PopupSide::Top => OverlayDirection::FromBottom,
            PopupSide::Left => OverlayDirection::FromRight,
            PopupSide::Right => OverlayDirection::FromLeft,
            PopupSide::Bottom => OverlayDirection::FromTop,
        };
        let theme = Arc::clone(&ctx.theme);
        let panel_slot: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
        let panel_ref = Rc::clone(&panel_slot);
        let mut user_dismiss = on_dismiss;
        let (id, panel) = ctx.open_floating_overlay(
            Some(anchor),
            Some(anchor),
            PopupKind::Popover,
            Some(placement),
            self.trap_focus,
            lay,
            vis,
            Some(Box::new(move |pid, win| {
                let p = panel_ref.get().expect("popover panel");
                OverlayTransition::animate_exit_and_remove(win, p, &theme, dir);
                if let Some(f) = user_dismiss.as_mut() {
                    f(pid, win);
                }
            })),
        );
        panel_slot.set(Some(panel));
        ctx.set_a11y(
            panel,
            accesskit::Role::Dialog,
            self.a11y_label.clone(),
            None,
        );
        if self.animate_enter {
            OverlayTransition::animate_enter(ctx, panel, dir);
        }
        build_content(ctx, panel);
        PopoverHandle { id, panel }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HoverCardHandle {
    root: NodeId,
}

impl HoverCardHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn dismiss(&self, window: &mut Window, theme: &Theme) {
        if window.is_alive(self.root) {
            OverlayTransition::animate_exit_and_remove(
                window,
                self.root,
                theme,
                OverlayDirection::Center,
            );
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PersistentHoverCardHandle {
    root: NodeId,
    side: PopupSide,
    align: PopupAlign,
    offset: f32,
    margin: f32,
    animate_enter: bool,
    visible: bool,
}

impl PersistentHoverCardHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    fn default_card_size(&self, window: &Window) -> LogicalSize {
        window
            .node_geometry(self.root)
            .map(|g| g.local_rect.size)
            .filter(|s| s.width.0 > 0.0 && s.height.0 > 0.0)
            .unwrap_or_else(|| LogicalSize::new(px(240.0), px(120.0)))
    }

    fn present_with_anchor(
        &mut self,
        window: &mut Window,
        anchor: LogicalRect,
        card_size: LogicalSize,
        theme: &Theme,
    ) {
        let origin = PopupPlacement {
            anchor,
            side: self.side,
            align: self.align,
            offset: self.offset,
            margin: self.margin,
        }
        .compute_origin(card_size, window.viewport());
        window.shift_positioned_subtree(self.root, origin);
        if !self.visible {
            if self.animate_enter && !theme.config.reduce_motion && !window.reduce_motion() {
                let from = window.node_motion(self.root).opacity.unwrap_or(0.0);
                window.animate_scalar(
                    Some(self.root),
                    PropertyKind::Opacity,
                    from,
                    1.0,
                    theme.motion.overlay_curve,
                    0.0,
                );
            } else {
                window.set_motion_scalar(self.root, PropertyKind::Opacity, 1.0);
            }
            self.visible = true;
        }
        window.mark_scene_dirty();
    }

    pub fn show_anchored(&mut self, window: &mut Window, anchor: NodeId, theme: &Theme) {
        if !window.is_alive(self.root) || !window.is_alive(anchor) {
            return;
        }
        let anchor_rect = window.node_screen_rect(anchor);
        let card_size = self.default_card_size(window);
        self.present_with_anchor(window, anchor_rect, card_size, theme);
    }

    pub fn show_at_point(
        &mut self,
        window: &mut Window,
        point: LogicalPoint,
        explicit_size: Option<LogicalSize>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        let card_size = explicit_size
            .filter(|s| s.is_finite() && s.width.0 > 0.0 && s.height.0 > 0.0)
            .unwrap_or_else(|| self.default_card_size(window));
        self.present_with_anchor(
            window,
            LogicalRect::new(point.x, point.y, px(0.0), px(0.0)),
            card_size,
            theme,
        );
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        if !self.visible || !window.is_alive(self.root) {
            return;
        }
        self.visible = false;
        if self.animate_enter && !theme.config.reduce_motion && !window.reduce_motion() {
            let from = window.node_motion(self.root).opacity.unwrap_or(1.0);
            window.animate_scalar(
                Some(self.root),
                PropertyKind::Opacity,
                from,
                0.0,
                theme.motion.overlay_exit_curve,
                0.0,
            );
        } else {
            window.set_motion_scalar(self.root, PropertyKind::Opacity, 0.0);
        }
        window.mark_scene_dirty();
    }

    pub fn apply_theme(&self, window: &mut Window, theme: &Theme) {
        if window.is_alive(self.root) {
            let _ = window.set_visual_style(
                self.root,
                theme.overlay_surface_visual(OverlaySurfaceRole::GlassFloating),
            );
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.visible = false;
        if window.is_alive(self.root) {
            window.remove_node(self.root);
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct HoverCard {
        side: PopupSide = PopupSide::Bottom,
        align: PopupAlign = PopupAlign::Start,
        offset: f32 = 6.0,
        margin: f32 = 8.0,
        width: Option<LogicalPx> = None,
        padding: Option<LogicalEdges> = None,
        animate_enter: bool = true,
    }
    new()
    setters {
        const side: PopupSide;
        const align: PopupAlign;
        const offset: f32;
        const margin: f32;
        const_some width: LogicalPx;
        const_some padding: LogicalEdges;
        const animate_enter: bool;
    }
}

impl Default for HoverCard {
    fn default() -> Self {
        Self::new()
    }
}

impl HoverCard {
    pub fn mount_persistent(
        &self,
        ctx: &mut UiContext<'_>,
        build_content: impl FnOnce(&mut UiContext<'_>, NodeId),
    ) -> PersistentHoverCardHandle {
        let sp = ctx.theme.spacing;
        let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.sm));
        let mut lay = ls()
            .column()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .padding(pad)
            .gap(px(0.0), sp.xs);
        if let Some(w) = self.width {
            lay = lay.width(w);
        }
        let vis = ctx
            .theme
            .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let root = ctx.mount_in_portal(OverlayLayer::HoverCard, lay, vis);
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
        build_content(ctx, root);
        PersistentHoverCardHandle {
            root,
            side: self.side,
            align: self.align,
            offset: self.offset,
            margin: self.margin,
            animate_enter: self.animate_enter,
            visible: false,
        }
    }

    pub fn open_anchored(
        &self,
        ctx: &mut UiContext<'_>,
        anchor: NodeId,
        build_content: impl FnOnce(&mut UiContext<'_>, NodeId),
    ) -> HoverCardHandle {
        let sp = ctx.theme.spacing;
        let anchor_rect = ctx.window.node_screen_rect(anchor);
        let vp = ctx.window.viewport();
        let est_w = self.width.map_or(240.0, |w| w.0);
        let placement = PopupPlacement {
            anchor: anchor_rect,
            side: self.side,
            align: self.align,
            offset: self.offset,
            margin: self.margin,
        };
        let origin =
            placement.compute_origin(crate::math::LogicalSize::new(px(est_w), px(120.0)), vp);
        let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.sm));
        let mut lay = ls()
            .column()
            .absolute()
            .inset_xy(origin.x, origin.y)
            .padding(pad)
            .gap(px(0.0), sp.xs);
        if let Some(w) = self.width {
            lay = lay.width(w);
        }
        let vis = ctx
            .theme
            .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let root = ctx.mount_in_portal(OverlayLayer::HoverCard, lay, vis);
        if self.animate_enter {
            OverlayTransition::animate_enter(ctx, root, OverlayDirection::Center);
        }
        build_content(ctx, root);
        HoverCardHandle { root }
    }

    pub fn attach(
        &self,
        ctx: &mut UiContext<'_>,
        trigger: NodeId,
        build_content: impl Fn(&mut UiContext<'_>, NodeId) + 'static,
    ) {
        let spec = self.clone();
        let theme = Arc::clone(&ctx.theme);
        let builder: Rc<dyn Fn(&mut UiContext<'_>, NodeId)> = Rc::new(build_content);
        let active: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));

        let active_t = Rc::clone(&active);
        let th_t = Arc::clone(&theme);
        ctx.window
            .on_event(trigger, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerEnter { .. } => {
                        if active_t.get().is_none_or(|n| !win.is_alive(n)) {
                            let mut inner = UiContext::new(win, Arc::clone(&th_t));
                            let handle = spec.open_anchored(&mut inner, trigger, |c, root| {
                                builder(c, root);
                            });
                            let card = handle.root();
                            active_t.set(Some(card));
                            let ac_c = Rc::clone(&active_t);
                            let th_c = Arc::clone(&th_t);
                            inner
                                .window
                                .on_event(card, EventPhase::Target, move |cev, cwin| {
                                    if matches!(cev.event, RoutedEvent::PointerLeave)
                                        && !cwin.is_hovered(trigger)
                                        && let Some(n) = ac_c.take()
                                    {
                                        OverlayTransition::animate_exit_and_remove(
                                            cwin,
                                            n,
                                            &th_c,
                                            OverlayDirection::Center,
                                        );
                                    }
                                    Propagation::Continue
                                });
                        }
                    }
                    RoutedEvent::PointerLeave => {
                        if let Some(n) = active_t.get()
                            && !win.is_hovered(n)
                        {
                            active_t.set(None);
                            OverlayTransition::animate_exit_and_remove(
                                win,
                                n,
                                &th_t,
                                OverlayDirection::Center,
                            );
                        }
                    }
                    _ => {}
                }
                Propagation::Continue
            });
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalPreset {
    Confirm,
    #[default]
    Form,
    SplitPicker,
}

impl ModalPreset {
    pub const fn default_width(self) -> LogicalPx {
        match self {
            Self::Confirm => px(400.0),
            Self::Form => px(560.0),
            Self::SplitPicker => px(840.0),
        }
    }

    pub fn clamp_width(self, width: LogicalPx) -> LogicalPx {
        let w = if width.0.is_finite() {
            width.0
        } else {
            self.default_width().0
        };
        match self {
            Self::Confirm => px(400.0),
            Self::Form => px(w.clamp(520.0, 640.0)),
            Self::SplitPicker => px(w.clamp(760.0, 960.0)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ModalHandle {
    id: PopupId,
    scrim: NodeId,
    panel: NodeId,
    body: NodeId,
    footer: Option<NodeId>,
}

impl ModalHandle {
    pub const fn id(&self) -> PopupId {
        self.id
    }

    pub const fn scrim(&self) -> NodeId {
        self.scrim
    }

    pub const fn panel(&self) -> NodeId {
        self.panel
    }

    pub const fn body(&self) -> NodeId {
        self.body
    }

    pub const fn footer(&self) -> Option<NodeId> {
        self.footer
    }

    pub fn dismiss(&self, window: &mut Window) -> bool {
        window.dismiss_overlay(self.id)
    }
}

widget_struct! {
    pub struct ModalShell {
        subtitle: Option<SmolStr> = None,
        preset: ModalPreset = ModalPreset::Form,
        width: Option<LogicalPx> = None,
        max_height: Option<LogicalPx> = None,
        dismissible: bool = true,
        show_close_button: bool = true,
        show_footer: bool = false,
        animate_enter: bool = true,
    }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        into_some subtitle: SmolStr;
        const preset: ModalPreset;
        const_some width: LogicalPx;
        const_some max_height: LogicalPx;
        const dismissible: bool;
        const show_close_button: bool;
        const show_footer: bool;
        const animate_enter: bool;
    }
}

impl ModalShell {
    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> ModalHandle {
        let (p, sp, ch) = (ctx.theme.palette, ctx.theme.spacing, ctx.theme.chrome);
        let width = self.width.map_or_else(
            || self.preset.default_width(),
            |w| self.preset.clamp_width(w),
        );
        let mut panel_layout = LayoutStyle::default()
            .column()
            .width(width)
            .overflow_hidden();
        if let Some(mh) = self.max_height {
            panel_layout = panel_layout.max_size(width, mh);
        }
        let panel_visual = ctx
            .theme
            .overlay_surface_visual(OverlaySurfaceRole::GlassModal);
        let theme = Arc::clone(&ctx.theme);
        let nodes_slot: Rc<Cell<Option<(NodeId, NodeId)>>> = Rc::new(Cell::new(None));
        let nodes_ref = Rc::clone(&nodes_slot);
        let mut user_dismiss = on_dismiss;
        let (id, scrim, panel) = ctx.open_modal_overlay(
            self.dismissible,
            p.scrim,
            panel_layout,
            panel_visual,
            Some(Box::new(move |pid, win| {
                let (sc, pn) = nodes_ref.get().expect("modal nodes");
                OverlayTransition::animate_scrim_exit_and_remove(
                    win,
                    sc,
                    Some(pn),
                    &theme,
                    OverlayDirection::Center,
                );
                if let Some(f) = user_dismiss.as_mut() {
                    f(pid, win);
                }
            })),
        );
        nodes_slot.set(Some((scrim, panel)));
        ctx.set_a11y(panel, accesskit::Role::Dialog, self.title.clone(), None);
        ctx.set_a11y_modal(panel, true);
        if self.animate_enter {
            OverlayTransition::animate_scrim_enter(ctx, scrim);
            OverlayTransition::animate_enter(ctx, panel, OverlayDirection::Center);
        }
        let hdr = ctx.mount_box_plain(
            panel,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .height(ch.modal_header)
                .padding(LogicalEdges::xy(sp.md, px(0.0)))
                .justify_between()
                .flex_shrink(0.0),
        );
        let title_col = ctx.mount_box_plain(hdr, row_c(sp.sm.0).flex_grow(1.0).min_width(px(0.0)));
        ctx.text(
            title_col,
            self.title.clone(),
            TextRole::ModalTitle,
            p.text_primary,
        );
        if let Some(sub) = &self.subtitle {
            ctx.text(title_col, sub.clone(), TextRole::Meta, p.text_muted);
        }
        if self.dismissible && self.show_close_button {
            let close_flag = Rc::new(Cell::new(false));
            let cf = Rc::clone(&close_flag);
            let close_btn = IconButton::new(IconName::Close, "Close modal")
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .mount_with(ctx, hdr, move || cf.set(true));
            ctx.window
                .on_event(close_btn.root(), EventPhase::Target, move |_, win| {
                    if close_flag.replace(false) {
                        win.dismiss_overlay(id);
                    }
                    Propagation::Continue
                });
        }
        Separator::horizontal().mount(ctx, panel);
        let body = ctx.mount_box_plain(
            panel,
            col_w(sp.md.0)
                .padding(LogicalEdges::all(sp.md))
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );
        let footer = self.show_footer.then(|| {
            Separator::horizontal().mount(ctx, panel);
            ctx.mount_box_plain(
                panel,
                row_w(sp.sm.0)
                    .height(ch.modal_footer)
                    .padding(LogicalEdges::xy(sp.md, px(0.0)))
                    .align_center()
                    .justify_end()
                    .flex_shrink(0.0),
            )
        });
        ModalHandle {
            id,
            scrim,
            panel,
            body,
            footer,
        }
    }
}

widget_struct! {
    pub struct ConfirmDialog {
        description: Option<SmolStr> = None,
        confirm_label: SmolStr = SmolStr::new_static("Confirm"),
        cancel_label: SmolStr = SmolStr::new_static("Cancel"),
        confirm_tone: ButtonTone = ButtonTone::Primary,
        show_confirm: bool = true,
        dismissible: bool = true,
        animate_enter: bool = true,
    }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        const show_confirm: bool;
        into_some description: SmolStr;
        into cancel_label: SmolStr;
        const dismissible: bool;
        const animate_enter: bool;
    }
}

impl ConfirmDialog {
    pub fn confirm_label(mut self, label: impl Into<SmolStr>, tone: ButtonTone) -> Self {
        (self.confirm_label, self.confirm_tone) = (label.into(), tone);
        self
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        on_confirm: impl FnMut() + 'static,
        on_cancel: impl FnMut() + 'static,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> ModalHandle {
        self.mount_with_boxed(
            ctx,
            Box::new(on_confirm),
            Rc::new(RefCell::new(on_cancel)),
            on_dismiss,
        )
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        on_confirm: Box<dyn FnMut()>,
        on_cancel: Rc<RefCell<dyn FnMut()>>,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> ModalHandle {
        let p = ctx.theme.palette;
        let handle = ModalShell::new(self.title.clone())
            .preset(ModalPreset::Confirm)
            .dismissible(self.dismissible)
            .show_footer(true)
            .animate_enter(self.animate_enter)
            .mount(ctx, on_dismiss);
        if let Some(desc) = &self.description {
            ctx.text(
                handle.body(),
                desc.clone(),
                TextRole::Body,
                p.text_secondary,
            );
        }
        let footer = handle.footer().expect("confirm dialog footer");
        let cancel_flag = Rc::new(Cell::new(false));
        let cf = Rc::clone(&cancel_flag);
        let cancel_btn = Button::new(self.cancel_label.clone())
            .tone(ButtonTone::Default)
            .mount_with(ctx, footer, move || cf.set(true));
        let pid = handle.id();
        let cb_cancel = Rc::clone(&on_cancel);
        ctx.window
            .on_event(cancel_btn.root(), EventPhase::Target, move |_, win| {
                if cancel_flag.replace(false) {
                    win.dismiss_overlay(pid);
                    (cb_cancel.borrow_mut())();
                }
                Propagation::Continue
            });
        if self.show_confirm {
            let confirm_flag = Rc::new(Cell::new(false));
            let kf = Rc::clone(&confirm_flag);
            let confirm_btn = Button::new(self.confirm_label.clone())
                .tone(self.confirm_tone)
                .mount_with(ctx, footer, move || kf.set(true));
            let cb_confirm = Rc::new(RefCell::new(on_confirm));
            ctx.window
                .on_event(confirm_btn.root(), EventPhase::Target, move |_, win| {
                    if confirm_flag.replace(false) {
                        win.dismiss_overlay(pid);
                        (cb_confirm.borrow_mut())();
                    }
                    Propagation::Continue
                });
        }
        handle
    }
}
