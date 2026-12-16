use smol_str::SmolStr;

use crate::{
    app::LocalLayer,
    kit::{
        context::{UiContext, ls, row_c},
        icon::IconName,
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPx, px},
    theme::{IconSize, OverlaySurfaceRole, TextRole},
    tree::NodeId,
};

widget_struct! {
    #[derive(Clone, Debug, Default)]
    pub struct PaneHeader {
        title: Option<SmolStr> = None,
        icon: Option<IconName> = None,
        bottom_divider: bool = true,
    }
    new()
    setters {
        into_some title: SmolStr;
        const_some icon: IconName;
        const bottom_divider: bool;
    }
}

impl PaneHeader {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId, NodeId) {
        let (p, sp, ch) = (ctx.theme.palette, ctx.theme.spacing, ctx.theme.chrome);
        let root = ctx.mount_box_plain(
            parent,
            ls().column()
                .width_percent(1.0)
                .height(ch.pane_header)
                .flex_shrink(0.0),
        );
        let row = ctx.mount_box_plain(
            root,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .justify_between()
                .overflow_hidden(),
        );
        let left = ctx.mount_box_plain(
            row,
            row_c(sp.xs.0)
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        if let Some(ic) = self.icon {
            let ic_n = ctx.icon(left, ic, IconSize::Sm.px().0, p.text_secondary);
            ctx.set_pointer_transparent(ic_n);
        }
        if let Some(t) = &self.title {
            ctx.mount_ellipsis(left, t.clone(), TextRole::PanelTitle, p.text_primary);
        }
        let right = ctx.mount_box_plain(row, row_c(sp.xs.0).flex_shrink(0.0));
        if self.bottom_divider {
            Separator::horizontal().mount(ctx, root);
        }
        (root, left, right)
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct PaneToolbar {
        bottom_divider: bool = true,
    }
    new()
    setters {
        const bottom_divider: bool;
    }
}

impl Default for PaneToolbar {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneToolbar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let (sp, ch) = (ctx.theme.spacing, ctx.theme.chrome);
        let root = ctx.mount_box_plain(
            parent,
            ls().column()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0),
        );
        let row = ctx.mount_box_plain(
            root,
            row_c(sp.xs.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .overflow_hidden(),
        );
        if self.bottom_divider {
            Separator::horizontal().mount(ctx, root);
        }
        (root, row)
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct PaneFooter {
        top_divider: bool = true,
    }
    new()
    setters {
        const top_divider: bool;
    }
}

impl Default for PaneFooter {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneFooter {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId, NodeId) {
        let (sp, ch) = (ctx.theme.spacing, ctx.theme.chrome);
        let root = ctx.mount_box_plain(
            parent,
            ls().column()
                .width_percent(1.0)
                .height(ch.pane_footer)
                .flex_shrink(0.0),
        );
        if self.top_divider {
            Separator::horizontal().mount(ctx, root);
        }
        let row = ctx.mount_box_plain(
            root,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .justify_between()
                .overflow_hidden(),
        );
        let left = ctx.mount_box_plain(
            row,
            row_c(sp.xs.0)
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        let right = ctx.mount_box_plain(row, row_c(sp.xs.0).flex_shrink(0.0));
        (root, left, right)
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct FloatingCanvasToolbar {
        inset_x: LogicalPx = px(12.0),
        inset_y: LogicalPx = px(12.0),
    }
    new()
    setters {
        const inset_x: LogicalPx;
        const inset_y: LogicalPx;
    }
}

impl Default for FloatingCanvasToolbar {
    fn default() -> Self {
        Self::new()
    }
}

impl FloatingCanvasToolbar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let sp = ctx.theme.spacing;
        let lay = row_c(sp.xs.0)
            .absolute()
            .inset_xy(self.inset_x, self.inset_y)
            .height(ctx.theme.chrome.pane_toolbar)
            .padding(LogicalEdges::xy(sp.xs, sp.xs));
        let bar = ctx.mount_overlay_surface(parent, OverlaySurfaceRole::GlassFloating, lay);
        ctx.set_local_layer(bar, LocalLayer::Hud);
        bar
    }
}
