use std::ops::Range;

use smol_str::SmolStr;
use ui_core::{
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::TextAlign,
    tree::{NodeId, VirtualListState},
};

use crate::{
    kit::{Icon, IconName, Separator, UiContext},
    theme::{SurfaceRole, TextRole},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortDirection {
    #[default]
    None,
    Ascending,
    Descending,
}

#[derive(Clone, Debug)]
pub struct GridColumn {
    pub id: SmolStr,
    pub label: SmolStr,
    pub width_flex: f32,
    pub fixed_width: Option<LogicalPx>,
    pub align: ColumnAlign,
    pub sort: SortDirection,
    pub numeric: bool,
}

impl GridColumn {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>, width_flex: f32) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            width_flex,
            fixed_width: None,
            align: ColumnAlign::Left,
            sort: SortDirection::None,
            numeric: false,
        }
    }

    pub const fn right(mut self) -> Self {
        self.align = ColumnAlign::Right;
        self
    }

    pub const fn center(mut self) -> Self {
        self.align = ColumnAlign::Center;
        self
    }

    pub const fn numeric(mut self) -> Self {
        self.numeric = true;
        self.align = ColumnAlign::Right;
        self
    }

    pub const fn fixed(mut self, width: LogicalPx) -> Self {
        self.fixed_width = Some(width);
        self
    }

    pub const fn sort(mut self, dir: SortDirection) -> Self {
        self.sort = dir;
        self
    }
}

pub struct DataGridModel {
    pub list: VirtualListState,
    pub scroll_y: LogicalPx,
    pub viewport_height: LogicalPx,
    pub selected_row: Option<usize>,
}

impl DataGridModel {
    pub fn uniform(row_count: usize, row_height: LogicalPx, viewport_height: LogicalPx) -> Self {
        Self {
            list: VirtualListState::uniform(row_count, row_height, 2),
            scroll_y: LogicalPx::ZERO,
            viewport_height,
            selected_row: None,
        }
    }

    pub fn scroll_to(&mut self, y: LogicalPx) {
        let max_y = (self.list.total_height().value() - self.viewport_height.value()).max(0.0);
        self.scroll_y = px(y.value().clamp(0.0, max_y));
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.list
            .compute_visible_range(self.scroll_y, self.viewport_height)
    }

    pub fn total_height(&self) -> LogicalPx {
        self.list.total_height()
    }
}

pub struct DataGrid {
    pub columns: Vec<GridColumn>,
    pub sticky_header: bool,
}

impl DataGrid {
    pub fn new(columns: Vec<GridColumn>) -> Self {
        Self {
            columns,
            sticky_header: true,
        }
    }

    pub fn mount_virtual<F>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        model: &DataGridModel,
        mut render_cell: F,
    ) -> (NodeId, Range<usize>, Vec<NodeId>)
    where
        F: FnMut(&mut UiContext<'_>, NodeId, usize, usize, &GridColumn),
    {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Grid,
            SmolStr::new_static("data grid"),
            None,
        );

        if self.sticky_header {
            let hdr = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(24.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            for col in &self.columns {
                let mut cell_layout = LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(3.0), px(0.0));
                cell_layout = match col.fixed_width {
                    Some(w) => cell_layout.width(w).flex_shrink(0.0),
                    None => cell_layout.flex_grow(col.width_flex),
                };
                cell_layout = match col.align {
                    ColumnAlign::Left => cell_layout,
                    ColumnAlign::Center => cell_layout.justify_center(),
                    ColumnAlign::Right => cell_layout.justify_end(),
                };
                let cell = ctx.mount_box(hdr, cell_layout, VisualStyle::default());
                ctx.set_cursor(cell, Cursor::Pointer);
                let mut ts = ctx
                    .theme
                    .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
                ts.align = match col.align {
                    ColumnAlign::Left => TextAlign::Start,
                    ColumnAlign::Center => TextAlign::Center,
                    ColumnAlign::Right => TextAlign::End,
                };
                ctx.mount_text_styled(cell, col.label.clone(), ts, LayoutStyle::default());
                match col.sort {
                    SortDirection::Ascending => {
                        Icon::new(IconName::SortAsc)
                            .size(px(9.0))
                            .color(ctx.theme.palette.accent)
                            .mount(ctx, cell);
                    }
                    SortDirection::Descending => {
                        Icon::new(IconName::SortDesc)
                            .size(px(9.0))
                            .color(ctx.theme.palette.accent)
                            .mount(ctx, cell);
                    }
                    SortDirection::None => {}
                }
            }
            Separator::horizontal().mount(ctx, root);
        }

        let range = model.visible_range();
        let body = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let mut mounted_rows = Vec::with_capacity(range.len());
        let row_h = ctx.theme.density.row_height;
        for row_idx in range.clone() {
            let is_selected = model.selected_row == Some(row_idx);
            let mut row_vis = ctx.theme.surface_visual(SurfaceRole::FlatRow);
            if is_selected {
                row_vis = row_vis.with_background(ctx.theme.palette.accent_soft);
            }
            let row = ctx.mount_box(
                body,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(row_h)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                row_vis,
            );
            ctx.set_a11y(
                row,
                accesskit::Role::Row,
                SmolStr::new(format!("row {row_idx}")),
                None,
            );
            for (col_idx, col) in self.columns.iter().enumerate() {
                let mut cell_layout = LayoutStyle::default().row().align_center();
                cell_layout = match col.fixed_width {
                    Some(w) => cell_layout.width(w).flex_shrink(0.0),
                    None => cell_layout.flex_grow(col.width_flex),
                };
                cell_layout = match col.align {
                    ColumnAlign::Left => cell_layout,
                    ColumnAlign::Center => cell_layout.justify_center(),
                    ColumnAlign::Right => cell_layout.justify_end(),
                };
                let cell = ctx.mount_box(row, cell_layout, VisualStyle::default());
                render_cell(ctx, cell, row_idx, col_idx, col);
            }
            mounted_rows.push(row);
        }

        (root, range, mounted_rows)
    }
}
