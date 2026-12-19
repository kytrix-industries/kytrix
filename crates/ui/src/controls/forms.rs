use smol_str::SmolStr;

use crate::{
    app::Window,
    kit::context::{UiContext, border_vis, col_g, col_w, ls, row_c, row_w},
    math::{LogicalEdges, LogicalPx, px},
    theme::{SurfaceRole, TextRole, Theme},
    tree::NodeId,
};

widget_struct! {
    #[derive(Clone, Debug, Default)]
    pub struct SectionCard {
        title: Option<SmolStr> = None,
        description: Option<SmolStr> = None,
        padding: Option<LogicalEdges> = None,
        gap: Option<LogicalPx> = None,
    }
    new()
    setters {
        into_some title: SmolStr;
        into_some description: SmolStr;
        const_some padding: LogicalEdges;
        const_some gap: LogicalPx;
    }
}

impl SectionCard {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.md));
        let gap = self.gap.unwrap_or(sp.sm);
        let card = ctx.mount_surface(parent, SurfaceRole::SectionCard, col_w(gap.0).padding(pad));
        if self.title.is_some() || self.description.is_some() {
            let hdr = ctx.mount_box_plain(card, col_g(sp.xxs.0).width_percent(1.0));
            if let Some(t) = &self.title {
                ctx.text(hdr, t.clone(), TextRole::SectionTitle, p.text_primary);
            }
            if let Some(d) = &self.description {
                ctx.text(hdr, d.clone(), TextRole::Meta, p.text_muted);
            }
        }
        card
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SettingRow {
        description: Option<SmolStr> = None,
        control_width: Option<LogicalPx> = None,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some description: SmolStr;
        const_some control_width: LogicalPx;
    }
}

impl SettingRow {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let (p, sp, ch) = (ctx.theme.palette, ctx.theme.spacing, ctx.theme.chrome);
        let row = ctx.mount_box_plain(
            parent,
            row_w(sp.md.0)
                .min_height(ch.row_height)
                .align_center()
                .justify_between(),
        );
        let left = ctx.mount_box_plain(row, col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)));
        ctx.text(
            left,
            self.label.clone(),
            TextRole::ControlLabel,
            p.text_primary,
        );
        if let Some(d) = &self.description {
            ctx.text(left, d.clone(), TextRole::Meta, p.text_muted);
        }
        let mut slot_lay = row_c(sp.xs.0).justify_end().flex_shrink(0.0);
        if let Some(w) = self.control_width {
            slot_lay = slot_lay.width(w);
        }
        let slot = ctx.mount_box_plain(row, slot_lay);
        (row, slot)
    }

    pub fn mount_with<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_control: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
    ) -> (NodeId, T) {
        let (row, slot) = self.mount(ctx, parent);
        let out = mount_control(ctx, slot);
        (row, out)
    }
}

#[derive(Clone, Debug)]
pub struct FormFieldHandle {
    root: NodeId,
    slot: NodeId,
    message_node: NodeId,
    helper: Option<SmolStr>,
    error: Option<SmolStr>,
}

impl FormFieldHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn slot(&self) -> NodeId {
        self.slot
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, window: &mut Window, error: Option<SmolStr>, theme: &Theme) {
        self.error = error;
        self.sync_message(window, theme);
    }

    pub fn set_helper(&mut self, window: &mut Window, helper: Option<SmolStr>, theme: &Theme) {
        self.helper = helper;
        self.sync_message(window, theme);
    }

    fn sync_message(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.message_node) {
            return;
        }
        let p = theme.palette;
        match (&self.error, &self.helper) {
            (Some(err), _) => {
                let _ = window.set_layout_style(self.message_node, ls());
                let _ = window.set_text(self.message_node, err.clone());
                window.set_text_color(self.message_node, p.danger);
            }
            (None, Some(help)) => {
                let _ = window.set_layout_style(self.message_node, ls());
                let _ = window.set_text(self.message_node, help.clone());
                window.set_text_color(self.message_node, p.text_muted);
            }
            (None, None) => {
                let _ = window.set_layout_style(self.message_node, ls().display_none());
            }
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct FormField {
        required: bool = false,
        helper: Option<SmolStr> = None,
        error: Option<SmolStr> = None,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const required: bool;
        into_some helper: SmolStr;
        into_some error: SmolStr;
    }
}

impl FormField {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> FormFieldHandle {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let root = ctx.mount_box_plain(parent, col_g(sp.xs.0).width_percent(1.0));
        let lbl_row = ctx.mount_box_plain(root, row_c(sp.xxs.0));
        ctx.text(
            lbl_row,
            self.label.clone(),
            TextRole::ControlLabel,
            p.text_secondary,
        );
        if self.required {
            ctx.text(lbl_row, "*", TextRole::ControlLabel, p.danger);
        }
        let slot = ctx.mount_box_plain(root, col_g(sp.xs.0).width_percent(1.0));
        let (msg_text, msg_color, msg_lay) = match (&self.error, &self.helper) {
            (Some(err), _) => (err.clone(), p.danger, ls()),
            (None, Some(help)) => (help.clone(), p.text_muted, ls()),
            (None, None) => (SmolStr::new_static(""), p.text_muted, ls().display_none()),
        };
        let message_node = ctx.mount_text(root, msg_text, TextRole::Meta, msg_color, msg_lay);
        FormFieldHandle {
            root,
            slot,
            message_node,
            helper: self.helper.clone(),
            error: self.error.clone(),
        }
    }

    pub fn mount_with<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_input: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
    ) -> (FormFieldHandle, T) {
        let handle = self.mount(ctx, parent);
        let out = mount_input(ctx, handle.slot());
        (handle, out)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct KbdHandle {
    root: NodeId,
    label: NodeId,
    active: bool,
}

impl KbdHandle {
    pub const fn node(&self) -> NodeId {
        self.root
    }

    pub const fn label_node(&self) -> NodeId {
        self.label
    }

    pub fn set_active(&mut self, window: &mut Window, active: bool, theme: &Theme) {
        if self.active == active {
            return;
        }
        self.active = active;
        self.refresh_theme(window, theme);
    }

    pub fn refresh_theme(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        let (bg, border, text_color) = if self.active {
            (p.accent_soft, p.accent_border, p.accent)
        } else {
            (p.control_subtle, p.border_default, p.text_secondary)
        };
        let _ = window.set_visual_style(self.root, border_vis(bg, theme.radius.base, border));
        window.set_text_color(self.label, text_color);
    }

    pub fn set_keys(&self, window: &mut Window, keys: impl Into<SmolStr>) {
        let _ = window.set_text(self.label, keys);
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct Kbd {}
    new(keys: impl Into<SmolStr> => keys: SmolStr = keys.into())
    setters {}
}

impl Kbd {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_handle(ctx, parent).node()
    }

    pub fn mount_handle(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> KbdHandle {
        let (p, sp, r) = (ctx.theme.palette, ctx.theme.spacing, ctx.theme.radius.base);
        let root = ctx.box_bordered(
            parent,
            row_c(0.0)
                .height(px(20.0))
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            p.control_subtle,
            r,
            p.border_default,
        );
        let label = ctx.text(
            root,
            self.keys.clone(),
            TextRole::CompactLabel,
            p.text_secondary,
        );
        KbdHandle {
            root,
            label,
            active: false,
        }
    }
}
