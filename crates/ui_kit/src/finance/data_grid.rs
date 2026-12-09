use std::{cell::RefCell, ops::Range, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::TextAlign,
    tree::{NodeId, VirtualListState},
};

use crate::{
    kit::{Icon, IconName, Separator, UiContext, wire_click_handler},
    theme::{SurfaceRole, TextRole},
};

pub type RowClickCallback = Rc<RefCell<dyn FnMut(usize)>>;
pub type GridScrollCallback = Rc<RefCell<dyn FnMut(f32)>>;

#[derive(Clone, Debug)]
pub enum DataGridRowKind {
    Cells,
    SpanHeader(SmolStr),
    SpanNotice(SmolStr),
}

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

    #[allow(clippy::too_many_arguments)]
    pub fn mount_virtual_with<K, F>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        model: &DataGridModel,
        on_row_click: Option<RowClickCallback>,
        on_scroll: Option<GridScrollCallback>,
        mut row_kind: K,
        mut render_cell: F,
    ) -> (NodeId, Range<usize>, Vec<NodeId>)
    where
        K: FnMut(usize) -> DataGridRowKind,
        F: FnMut(&mut UiContext<'_>, NodeId, usize, usize, &GridColumn),
    {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Grid,
            SmolStr::new_static("data grid"),
            None,
        );

        if let Some(scroll_cb) = on_scroll {
            ctx.window
                .interaction
                .on_event(root, EventPhase::Bubble, move |ev| {
                    if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                        (scroll_cb.borrow_mut())(delta_y);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }

        if self.sticky_header {
            let hdr = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(24.0))
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            for col in &self.columns {
                let mut cell_layout = LayoutStyle::default()
                    .row()
                    .align_center()
                    .min_width(px(0.0))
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
                let mut ts = ctx
                    .theme
                    .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
                ts.align = match col.align {
                    ColumnAlign::Left => TextAlign::Start,
                    ColumnAlign::Center => TextAlign::Center,
                    ColumnAlign::Right => TextAlign::End,
                };
                ctx.mount_text_styled(cell, col.label.clone(), ts, LayoutStyle::default());
            }
            Separator::horizontal().mount(ctx, root);
        }

        let range = model.visible_range();
        let body = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let mut mounted_rows = Vec::with_capacity(range.len());
        let row_h = ctx.theme.density.row_height;
        for row_idx in range.clone() {
            match row_kind(row_idx) {
                DataGridRowKind::SpanHeader(title) => {
                    let row = ctx.mount_box(
                        body,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(row_h)
                            .flex_shrink(0.0)
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center(),
                        VisualStyle::default().with_background(ctx.theme.palette.sunken),
                    );
                    ctx.set_a11y(row, accesskit::Role::RowHeader, title.clone(), None);
                    ctx.mount_text(
                        row,
                        title,
                        TextRole::Label,
                        ctx.theme.palette.text_secondary,
                        LayoutStyle::default(),
                    );
                    mounted_rows.push(row);
                }
                DataGridRowKind::SpanNotice(notice) => {
                    let row = ctx.mount_box(
                        body,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(row_h)
                            .flex_shrink(0.0)
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center()
                            .justify_center(),
                        ctx.theme.surface_visual(SurfaceRole::FlatRow),
                    );
                    ctx.set_a11y(row, accesskit::Role::Row, notice.clone(), None);
                    ctx.mount_text(
                        row,
                        notice,
                        TextRole::Meta,
                        ctx.theme.palette.text_muted,
                        LayoutStyle::default(),
                    );
                    mounted_rows.push(row);
                }
                DataGridRowKind::Cells => {
                    let is_selected = model.selected_row == Some(row_idx);
                    let mut row_vis = ctx.theme.surface_visual(SurfaceRole::FlatRow);
                    if is_selected {
                        row_vis = row_vis
                            .with_background(ctx.theme.palette.accent_soft)
                            .with_border(px(1.0), ctx.theme.palette.accent_border)
                            .with_radius(ctx.theme.radius.control);
                    }
                    let row = ctx.mount_box(
                        body,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(row_h)
                            .flex_shrink(0.0)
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
                    if let Some(click_cb) = &on_row_click {
                        ctx.set_cursor(row, Cursor::Pointer);
                        let cb = Rc::clone(click_cb);
                        wire_click_handler(ctx, row, false, move || {
                            (cb.borrow_mut())(row_idx);
                        });
                    }
                    for (col_idx, col) in self.columns.iter().enumerate() {
                        let mut cell_layout = LayoutStyle::default()
                            .row()
                            .align_center()
                            .min_width(px(0.0))
                            .overflow_hidden();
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
            }
        }
        (root, range, mounted_rows)
    }
}
