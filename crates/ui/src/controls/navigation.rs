use crate::{
    app::Window,
    controls::scrollbar::{
        CORNER_CLEARANCE_PX, OverlayScrollbar, OverlayScrollbarHandle, ScrollbarAxis,
    },
    kit::context::UiContext,
    math::px,
    style::LayoutStyle,
    theme::Theme,
    tree::{NodeId, ScrollAxes},
};

#[derive(Clone)]
pub struct ScrollAreaHandle {
    outer: NodeId,
    viewport: NodeId,
    vertical_scrollbar: Option<OverlayScrollbarHandle>,
    horizontal_scrollbar: Option<OverlayScrollbarHandle>,
}

impl ScrollAreaHandle {
    pub fn outer(&self) -> NodeId {
        self.outer
    }

    pub fn viewport(&self) -> NodeId {
        self.viewport
    }

    pub fn vertical_scrollbar(&self) -> Option<&OverlayScrollbarHandle> {
        self.vertical_scrollbar.as_ref()
    }

    pub fn horizontal_scrollbar(&self) -> Option<&OverlayScrollbarHandle> {
        self.horizontal_scrollbar.as_ref()
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if let Some(sb) = &self.vertical_scrollbar {
            sb.sync_theme(window, theme);
        }
        if let Some(sb) = &self.horizontal_scrollbar {
            sb.sync_theme(window, theme);
        }
    }
}

widget_struct! {
    pub struct ScrollArea {
        layout: LayoutStyle = LayoutStyle::default().column().fill(),
        axes: ScrollAxes = ScrollAxes::Vertical,
    }
    new()
    setters {
        val layout: LayoutStyle;
        const axes: ScrollAxes;
    }
}

impl Default for ScrollArea {
    fn default() -> Self {
        Self::new()
    }
}

fn lp_px(lp: taffy::style::LengthPercentage) -> f32 {
    match lp.expand() {
        taffy::ExpandedLengthPercentage::Length(v) => v,
        taffy::ExpandedLengthPercentage::Percent(_) => 0.0,
    }
}

fn adj_max(
    dim: taffy::style::LengthPercentageAuto,
    pad: f32,
) -> taffy::style::LengthPercentageAuto {
    match dim.expand() {
        taffy::ExpandedLengthPercentageAuto::Length(v) => {
            taffy::style::LengthPercentageAuto::length((v - pad).max(0.0))
        }
        _ => dim,
    }
}

impl ScrollArea {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> ScrollAreaHandle {
        let outer = ctx.mount_box_plain(parent, self.layout.clone().relative().overflow_hidden());
        let vp_lay = if self.layout.taffy.size.height == taffy::Dimension::auto() {
            let mut l = LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_scroll();
            let pad_x =
                lp_px(self.layout.taffy.padding.left) + lp_px(self.layout.taffy.padding.right);
            let pad_y =
                lp_px(self.layout.taffy.padding.top) + lp_px(self.layout.taffy.padding.bottom);
            l.taffy.max_size.width = adj_max(self.layout.taffy.max_size.width, pad_x);
            l.taffy.max_size.height = adj_max(self.layout.taffy.max_size.height, pad_y);
            l
        } else {
            LayoutStyle::default().column().fill().overflow_scroll()
        };
        let viewport = ctx.mount_box_plain(outer, vp_lay);
        ctx.enable_scroll(viewport, self.axes);
        ctx.set_a11y(viewport, accesskit::Role::ScrollView, "scroll area", None);
        let corner_clearance = if self.axes == ScrollAxes::Both {
            CORNER_CLEARANCE_PX
        } else {
            0.0
        };
        let vertical_scrollbar = self.axes.allows_y().then(|| {
            OverlayScrollbar::mount_scroll_viewport(
                ctx,
                outer,
                viewport,
                ScrollbarAxis::Vertical,
                corner_clearance,
            )
        });
        let horizontal_scrollbar = self.axes.allows_x().then(|| {
            OverlayScrollbar::mount_scroll_viewport(
                ctx,
                outer,
                viewport,
                ScrollbarAxis::Horizontal,
                corner_clearance,
            )
        });
        ScrollAreaHandle {
            outer,
            viewport,
            vertical_scrollbar,
            horizontal_scrollbar,
        }
    }
}
