use smol_str::SmolStr;
use ui_core::{
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    kit::{Icon, IconName, UiContext},
    theme::TextRole,
};

pub struct ScrollArea {
    pub layout: LayoutStyle,
    pub axes: ScrollAxes,
    pub show_scrollbar: bool,
    pub thumb_ratio: f32,
    pub scroll_fraction: f32,
}

impl Default for ScrollArea {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollArea {
    pub fn new() -> Self {
        Self {
            layout: LayoutStyle::default().column().fill(),
            axes: ScrollAxes::Vertical,
            show_scrollbar: true,
            thumb_ratio: 0.35,
            scroll_fraction: 0.0,
        }
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub const fn axes(mut self, axes: ScrollAxes) -> Self {
        self.axes = axes;
        self
    }

    pub const fn scrollbar(mut self, thumb_ratio: f32, scroll_fraction: f32) -> Self {
        self.show_scrollbar = true;
        self.thumb_ratio = thumb_ratio;
        self.scroll_fraction = scroll_fraction;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let outer = ctx.mount_box(
            parent,
            self.layout.clone().relative().overflow_hidden(),
            VisualStyle::default(),
        );
        let viewport = ctx.mount_box(
            outer,
            LayoutStyle::default().column().fill().overflow_scroll(),
            VisualStyle::default(),
        );
        ctx.window.scroll.set_scroll(viewport, self.axes);
        ctx.set_a11y(
            viewport,
            accesskit::Role::ScrollView,
            SmolStr::new_static("scroll area"),
            None,
        );

        if self.show_scrollbar && self.axes.allows_y() {
            let track = ctx.mount_box(
                outer,
                LayoutStyle::default()
                    .absolute()
                    .inset_right_top(px(2.0), px(4.0))
                    .width(px(4.0))
                    .height_percent(0.92),
                VisualStyle::default().with_radius(px(2.0)),
            );
            let frac = self.scroll_fraction.clamp(0.0, 1.0);
            let ratio = self.thumb_ratio.clamp(0.12, 1.0);
            let top_pct = frac * (1.0 - ratio);
            let _ = top_pct;
            ctx.mount_box(
                track,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height_percent(ratio),
                VisualStyle::default()
                    .with_background(ctx.theme.palette.text_muted.with_opacity(0.38))
                    .with_radius(px(2.0)),
            );
        }
        (outer, viewport)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitOrientation {
    Horizontal,
    Vertical,
}

pub struct SplitPane {
    pub orientation: SplitOrientation,
    pub ratio: f32,
    pub gap: LogicalPx,
}

impl SplitPane {
    pub const fn horizontal(ratio: f32) -> Self {
        Self {
            orientation: SplitOrientation::Horizontal,
            ratio,
            gap: px(1.0),
        }
    }

    pub const fn vertical(ratio: f32) -> Self {
        Self {
            orientation: SplitOrientation::Vertical,
            ratio,
            gap: px(1.0),
        }
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
    ) -> (NodeId, NodeId, NodeId, NodeId) {
        let r = self.ratio.clamp(0.1, 0.9);
        let root_layout = match self.orientation {
            SplitOrientation::Horizontal => LayoutStyle::default().row().fill(),
            SplitOrientation::Vertical => LayoutStyle::default().column().fill(),
        };
        let container = ctx.mount_box(parent, root_layout, VisualStyle::default());

        let (a_layout, sash_layout, b_layout, cursor) = match self.orientation {
            SplitOrientation::Horizontal => (
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(r),
                LayoutStyle::default()
                    .width(px(self.gap.value().max(4.0)))
                    .height_percent(1.0)
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(1.0 - r),
                Cursor::ResizeEw,
            ),
            SplitOrientation::Vertical => (
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(r),
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(self.gap.value().max(4.0)))
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0 - r),
                Cursor::ResizeNs,
            ),
        };

        let first = ctx.mount_box(container, a_layout, VisualStyle::default());
        let sash = ctx.mount_box(container, sash_layout, VisualStyle::default());
        ctx.set_cursor(sash, cursor);
        ctx.set_a11y(
            sash,
            accesskit::Role::Splitter,
            SmolStr::new_static("splitter"),
            None,
        );
        let hairline_layout = match self.orientation {
            SplitOrientation::Horizontal => {
                LayoutStyle::default().width(px(1.0)).height_percent(1.0)
            }
            SplitOrientation::Vertical => LayoutStyle::default().width_percent(1.0).height(px(1.0)),
        };
        ctx.mount_box(
            sash,
            hairline_layout,
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );
        let second = ctx.mount_box(container, b_layout, VisualStyle::default());
        (container, first, sash, second)
    }
}

#[derive(Clone, Debug)]
pub struct TreeItem {
    pub id: SmolStr,
    pub label: SmolStr,
    pub meta: Option<SmolStr>,
    pub expanded: bool,
    pub selected: bool,
    pub children: Vec<TreeItem>,
}

impl TreeItem {
    pub fn leaf(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            meta: None,
            expanded: false,
            selected: false,
            children: Vec::new(),
        }
    }

    pub fn branch(
        id: impl Into<SmolStr>,
        label: impl Into<SmolStr>,
        expanded: bool,
        children: Vec<TreeItem>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            meta: None,
            expanded,
            selected: false,
            children,
        }
    }

    pub fn with_meta(mut self, meta: impl Into<SmolStr>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    pub fn with_selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

pub struct TreeView {
    pub items: Vec<TreeItem>,
}

impl TreeView {
    pub fn new(items: Vec<TreeItem>) -> Self {
        Self { items }
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(1.0)),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Tree,
            SmolStr::new_static("tree"),
            None,
        );
        let mut nodes = Vec::new();
        for item in &self.items {
            self.mount_item(ctx, root, item, 0, &mut nodes);
        }
        (root, nodes)
    }

    fn mount_item(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        item: &TreeItem,
        depth: usize,
        out: &mut Vec<NodeId>,
    ) {
        let indent = px(8.0 + depth as f32 * 14.0);
        let vis = if item.selected {
            VisualStyle::default()
                .with_background(ctx.theme.palette.accent_soft)
                .with_radius(ctx.theme.radius.control)
        } else {
            VisualStyle::default().with_radius(ctx.theme.radius.control)
        };
        let row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ctx.theme.density.row_height)
                .padding(LogicalEdges::new(indent, px(0.0), px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0)),
            vis,
        );
        ctx.set_a11y(row, accesskit::Role::TreeItem, item.label.clone(), None);
        ctx.set_focusable(row, FocusPolicy::TabStop);
        ctx.set_cursor(row, Cursor::Pointer);

        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(5.0), px(0.0)),
            VisualStyle::default(),
        );
        if !item.children.is_empty() {
            Icon::new(if item.expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size(px(10.0))
            .color(ctx.theme.palette.text_muted)
            .mount(ctx, left);
        } else {
            ctx.mount_box(
                left,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            );
        }
        ctx.mount_text(
            left,
            item.label.clone(),
            TextRole::Body,
            if item.selected {
                ctx.theme.palette.accent
            } else {
                ctx.theme.palette.text_primary
            },
            LayoutStyle::default(),
        );
        if let Some(meta) = &item.meta {
            ctx.mount_text(
                row,
                meta.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }
        out.push(row);

        if item.expanded {
            for child in &item.children {
                self.mount_item(ctx, parent, child, depth + 1, out);
            }
        }
    }
}
