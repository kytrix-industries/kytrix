use smol_str::SmolStr;
use ui_core::{
    math::{LogicalEdges, LogicalPx, px},
    style::{Clip, LayoutStyle, VisualStyle},
    tree::NodeId,
};

use crate::{
    kit::{Icon, IconName, UiContext},
    theme::{SurfaceRole, TextRole},
};

pub struct CanvasRoot;

impl CanvasRoot {
    pub fn mount(ctx: &mut UiContext<'_>, layout: LayoutStyle) -> NodeId {
        let root = ctx.root();
        let _ = ctx
            .window
            .tree
            .set_layout_style(root, std::sync::Arc::new(LayoutStyle::default().fill()));
        let visual = ctx.theme.surface_visual(SurfaceRole::Canvas);
        ctx.mount_box(root, layout.fill(), visual)
    }
}

pub struct PanelHeader {
    pub title: SmolStr,
    pub subtitle: Option<SmolStr>,
}

impl PanelHeader {
    pub fn new(title: impl Into<SmolStr>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SmolStr>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let h = ctx.theme.density.header_height;
        let pad_x = ctx.theme.density.panel_padding;
        let divider = ctx.theme.palette.divider;
        let row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(h)
                .padding(LogicalEdges::xy(pad_x, px(0.0)))
                .align_center()
                .justify_between()
                .gap(ctx.theme.spacing.md, px(0.0)),
            VisualStyle::default(),
        );
        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ctx.theme.spacing.sm, px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            left,
            self.title.clone(),
            TextRole::PanelTitle,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        if let Some(sub) = &self.subtitle {
            ctx.mount_text(
                left,
                sub.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }
        let actions_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ctx.theme.spacing.xs, px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_box(
            parent,
            LayoutStyle::default().width_percent(1.0).height(px(1.0)),
            VisualStyle::default().with_background(divider),
        );
        (row, actions_slot)
    }
}

pub struct GlassPanel {
    pub layout: LayoutStyle,
    pub clip_rounded: bool,
    pub padding: Option<LogicalEdges>,
}

impl Default for GlassPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl GlassPanel {
    pub fn new() -> Self {
        Self {
            layout: LayoutStyle::default().column(),
            clip_rounded: true,
            padding: None,
        }
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn padded(mut self, edges: LogicalEdges) -> Self {
        self.padding = Some(edges);
        self
    }

    pub fn clip_rounded(mut self, enabled: bool) -> Self {
        self.clip_rounded = enabled;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let mut layout = self.layout.clone();
        if let Some(p) = self.padding {
            layout = layout.padding(p);
        }
        if self.clip_rounded {
            layout.clip = Clip::Rounded(ctx.theme.radius.panel_radii());
        }
        let node = ctx.mount_surface(parent, SurfaceRole::GlassPanel, layout);
        ctx.set_a11y(
            node,
            accesskit::Role::Group,
            SmolStr::new_static("panel"),
            None,
        );
        node
    }
}

pub struct GlassOverlay {
    pub layout: LayoutStyle,
    pub z_index: i32,
}

impl Default for GlassOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl GlassOverlay {
    pub fn new() -> Self {
        Self {
            layout: LayoutStyle::default().column(),
            z_index: 50,
        }
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn z_index(mut self, z: i32) -> Self {
        self.z_index = z;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let mut layout = self.layout.clone();
        layout.clip = Clip::Rounded(ctx.theme.radius.overlay_radii());
        let node = ctx.mount_surface(parent, SurfaceRole::GlassOverlay, layout);
        ctx.set_z_index(node, self.z_index);
        node
    }
}

pub struct ContentBox {
    pub layout: LayoutStyle,
}

impl Default for ContentBox {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentBox {
    pub fn new() -> Self {
        Self {
            layout: LayoutStyle::default().row(),
        }
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        ctx.mount_surface(parent, SurfaceRole::Content, self.layout.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeparatorOrientation {
    Horizontal,
    Vertical,
}

pub struct Separator {
    pub orientation: SeparatorOrientation,
    pub margin: LogicalPx,
}

impl Separator {
    pub const fn horizontal() -> Self {
        Self {
            orientation: SeparatorOrientation::Horizontal,
            margin: px(0.0),
        }
    }

    pub const fn vertical() -> Self {
        Self {
            orientation: SeparatorOrientation::Vertical,
            margin: px(0.0),
        }
    }

    pub const fn margin(mut self, margin: LogicalPx) -> Self {
        self.margin = margin;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let layout = match self.orientation {
            SeparatorOrientation::Horizontal => LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .margin(LogicalEdges::xy(px(0.0), self.margin)),
            SeparatorOrientation::Vertical => LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .margin(LogicalEdges::xy(self.margin, px(0.0))),
        };
        let color = ctx.theme.palette.divider;
        ctx.mount_box(
            parent,
            layout,
            VisualStyle::default().with_background(color),
        )
    }
}

pub struct EmptyState {
    pub title: SmolStr,
    pub description: Option<SmolStr>,
    pub icon: Option<IconName>,
}

impl EmptyState {
    pub fn new(title: impl Into<SmolStr>) -> Self {
        Self {
            title: title.into(),
            description: None,
            icon: Some(IconName::Info),
        }
    }

    pub fn description(mut self, desc: impl Into<SmolStr>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn icon(mut self, icon: Option<IconName>) -> Self {
        self.icon = icon;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let box_node = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(ctx.theme.spacing.xl))
                .gap(ctx.theme.spacing.sm, ctx.theme.spacing.sm),
            VisualStyle::default(),
        );
        if let Some(icon) = self.icon {
            Icon::new(icon)
                .size(px(20.0))
                .color(ctx.theme.palette.text_muted)
                .mount(ctx, box_node);
        }
        ctx.mount_text(
            box_node,
            self.title.clone(),
            TextRole::PanelTitle,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        if let Some(desc) = &self.description {
            ctx.mount_text(
                box_node,
                desc.clone(),
                TextRole::Meta,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }
        box_node
    }
}

pub struct Skeleton {
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub animated: bool,
}

impl Skeleton {
    pub const fn new(width: LogicalPx, height: LogicalPx) -> Self {
        Self {
            width,
            height,
            animated: true,
        }
    }

    pub const fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let bg = ctx.theme.palette.hover_veil;
        let radius = ctx.theme.radius.control;
        let node = ctx.mount_box(
            parent,
            LayoutStyle::default().size(self.width, self.height),
            VisualStyle::default()
                .with_background(bg)
                .with_radius(radius),
        );
        if self.animated {
            ctx.animate_pulse_opacity(node, 0.45, 0.95, 1.1);
        }
        node
    }
}
