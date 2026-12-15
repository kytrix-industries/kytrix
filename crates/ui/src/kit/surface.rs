use smol_str::SmolStr;

use crate::{
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    kit::{context::UiContext, icon::IconName},
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Clip, LayoutStyle, VisualStyle},
    theme::{SurfaceRole, TextRole, Theme},
    tree::NodeId,
};

pub struct CanvasRoot;

impl CanvasRoot {
    pub fn mount(ctx: &mut UiContext<'_>, layout: LayoutStyle) -> NodeId {
        ctx.window.set_clear_color(ctx.theme.palette.canvas);
        let root = ctx.root();
        ctx.set_layout_style(root, LayoutStyle::default().fill());
        ctx.mount_surface(root, SurfaceRole::Canvas, layout.fill())
    }
}

macro_rules! surface_box {
    ($name:ident, $def:expr, $($f:ident : $t:ty = $v:expr => $sk:ident),* ; $mount:expr) => {
        pub struct $name { pub layout: LayoutStyle, $(pub $f: $t,)* }
        impl Default for $name { fn default() -> Self { Self::new() } }
        impl $name {
            pub fn new() -> Self { Self { layout: $def, $($f: $v,)* } }
            setters! { val layout: LayoutStyle; $($sk $f: $t;)* }
            pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
                let f: fn(&Self, &mut UiContext<'_>, NodeId) -> NodeId = $mount;
                f(self, ctx, parent)
            }
        }
    };
}

surface_box!(GlassPanel, LayoutStyle::default().column(), ; |s, ctx, parent| {
    let mut l = s.layout.clone();
    l.clip = Clip::Rounded(CornerRadii::all(ctx.theme.radius.panel));
    let n = ctx.mount_surface(parent, SurfaceRole::GlassPanel, l);
    ctx.set_a11y(n, accesskit::Role::Group, "panel", None);
    n
});

surface_box!(GlassOverlay, LayoutStyle::default().column(), z_index: i32 = 50 => const; |s, ctx, parent| {
    let mut l = s.layout.clone();
    l.clip = Clip::Rounded(CornerRadii::all(ctx.theme.radius.overlay));
    let n = ctx.mount_surface(parent, SurfaceRole::GlassOverlay, l);
    ctx.set_z_index(n, s.z_index);
    n
});

surface_box!(ContentBox, LayoutStyle::default().row(), ; |s, ctx, parent| {
    ctx.mount_surface(parent, SurfaceRole::Content, s.layout.clone())
});

pub struct Separator {
    pub horizontal: bool,
    pub margin: LogicalPx,
}

impl Separator {
    pub const fn horizontal() -> Self {
        Self {
            horizontal: true,
            margin: px(0.0),
        }
    }
    pub const fn vertical() -> Self {
        Self {
            horizontal: false,
            margin: px(0.0),
        }
    }
    setters! { const margin: LogicalPx; }
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let layout = if self.horizontal {
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .margin(LogicalEdges::xy(px(0.0), self.margin))
        } else {
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .margin(LogicalEdges::xy(self.margin, px(0.0)))
        };
        ctx.mount_box(
            parent,
            layout,
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        )
    }
}

widget_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct StatusBeacon {
        diameter: LogicalPx = px(8.0),
        radius: f32 = 2.5,
        glow_scale: f32 = 0.0,
    }
    const new(color: Color => color: Color = color)
    setters {
        const diameter: LogicalPx;
        const radius: f32;
        const glow_scale: f32;
    }
}

impl StatusBeacon {
    fn build_chart_content(&self, theme: &Theme) -> ChartContent {
        let half = self.diameter.0 * 0.5;
        let mut disc = DiscInstance::new(
            LogicalPoint::new(px(half), px(half)),
            self.radius,
            self.color,
        );
        if self.glow_scale > 0.0 {
            let g = theme.palette.glow;
            disc = disc.with_glow(g.beacon_width * self.glow_scale, g.beacon_alpha);
        }
        let mut content = ChartContent::default();
        content.layers.push(ChartLayer::Discs(vec![disc]));
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let content = self.build_chart_content(&ctx.theme);
        ctx.mount_chart(
            parent,
            content,
            LayoutStyle::default()
                .size(self.diameter, self.diameter)
                .flex_shrink(0.0),
        )
    }

    pub fn update_node(&self, window: &mut Window, theme: &Theme, node: NodeId) {
        if !window.is_alive(node) {
            return;
        }
        window.set_chart(node, self.build_chart_content(theme));
    }
}

pub struct VectorGlyph {
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub stroke_width: LogicalPx,
    pub color: Color,
    pub paths: Vec<(Vec<LogicalPoint>, bool)>,
}

impl VectorGlyph {
    pub fn new(width: LogicalPx, height: LogicalPx, stroke_width: LogicalPx, color: Color) -> Self {
        Self {
            width,
            height,
            stroke_width,
            color,
            paths: Vec::new(),
        }
    }
    pub fn stroke(mut self, points: Vec<LogicalPoint>, closed: bool) -> Self {
        self.paths.push((points, closed));
        self
    }
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let mut content = ChartContent::default();
        for (pts, closed) in &self.paths {
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(pts.clone(), self.stroke_width, self.color).closed(*closed),
            ));
        }
        ctx.mount_chart(
            parent,
            content,
            LayoutStyle::default()
                .size(self.width, self.height)
                .flex_shrink(0.0),
        )
    }
}

widget_struct! {
    pub struct EmptyState {
        description: Option<SmolStr> = None,
        icon: Option<IconName> = Some(IconName::Info),
    }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        into_some description: SmolStr;
        const icon: Option<IconName>;
    }
}

impl EmptyState {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let (sp, p) = (ctx.theme.spacing, ctx.theme.palette);
        let b = ctx.mount_box_plain(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.xl))
                .gap(sp.sm, sp.sm),
        );
        if let Some(icon) = self.icon {
            ctx.icon(b, icon, 20.0, p.text_muted);
        }
        ctx.text(
            b,
            self.title.clone(),
            TextRole::PanelTitle,
            p.text_secondary,
        );
        if let Some(desc) = &self.description {
            ctx.text(b, desc.clone(), TextRole::Meta, p.text_muted);
        }
        b
    }
}
