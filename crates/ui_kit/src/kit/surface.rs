use std::rc::Rc;

use smol_str::SmolStr;
use ui_core::{
    math::{CornerRadii, LogicalEdges, LogicalPx, px},
    style::{Clip, LayoutStyle, VisualStyle},
    tree::NodeId,
};

use crate::{
    kit::{context::UiContext, icon::IconName},
    theme::{SurfaceRole, TextRole},
};

pub struct CanvasRoot;

impl CanvasRoot {
    pub fn mount(ctx: &mut UiContext<'_>, layout: LayoutStyle) -> NodeId {
        let root = ctx.root();
        let _ = ctx
            .window
            .tree
            .set_layout_style(root, Rc::new(LayoutStyle::default().fill()));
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
