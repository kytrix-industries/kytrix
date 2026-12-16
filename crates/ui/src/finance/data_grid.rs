use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};

use crate::{
    app::Window,
    color::Color,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    kit::{
        context::{UiContext, fill_col, row_bar, row_c},
        interactive::{attach_row_motion, wire_click_handler, wire_scroll_bubble},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::TextAlign,
    theme::{SurfaceRole, TextRole, Theme, clamp_f32},
    tree::{FocusPolicy, NodeId, VirtualListState},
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

#[derive(Clone, Debug)]
pub struct GridColumn {
    pub id: SmolStr,
    pub label: SmolStr,
    pub width_flex: f32,
    pub fixed_width: Option<LogicalPx>,
    pub align: ColumnAlign,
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
            numeric: false,
        }
    }
    pub const fn fixed(mut self, width: LogicalPx) -> Self {
        self.fixed_width = Some(width);
        self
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
        (self.numeric, self.align) = (true, ColumnAlign::Right);
        self
    }
    fn apply_sizing(&self, base: LayoutStyle) -> LayoutStyle {
        let s = match self.fixed_width {
            Some(w) => base.width(w).flex_shrink(0.0),
            None => base.flex_grow(self.width_flex),
        };
        match self.align {
            ColumnAlign::Left => s,
            ColumnAlign::Center => s.justify_center(),
            ColumnAlign::Right => s.justify_end(),
        }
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
        let v = if y.0.is_finite() { y.0 } else { 0.0 };
        let max_y = (self.list.total_height().0 - self.viewport_height.0).max(0.0);
        self.scroll_y = px(clamp_f32(v, 0.0, max_y));
    }
    pub fn visible_range(&self) -> Range<usize> {
        self.list
            .compute_visible_range(self.scroll_y, self.viewport_height)
    }
}

widget_struct! {
    pub struct DataGrid {
        sticky_header: bool = true,
        on_row_click: Option<RowClickCallback> = None,
        on_scroll: Option<GridScrollCallback> = None,
        on_scroll_to: Option<GridScrollCallback> = None,
    }
    new(columns: Vec<GridColumn> => columns: Vec<GridColumn> = columns)
    setters {
        val on_row_click: Option<RowClickCallback>;
        val on_scroll: Option<GridScrollCallback>;
        val on_scroll_to: Option<GridScrollCallback>;
    }
}

#[derive(Clone)]
pub struct DataGridHandle {
    root: NodeId,
    body_host: NodeId,
    rows_slot: NodeId,
    scrollbar: OverlayScrollbarHandle,
    columns: Vec<GridColumn>,
    col_lays: Vec<Rc<LayoutStyle>>,
    on_row_click: Option<RowClickCallback>,
}

impl DataGridHandle {
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn body_host(&self) -> NodeId {
        self.body_host
    }

    pub fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn sync_rows<
        K: FnMut(usize) -> DataGridRowKind,
        F: FnMut(&mut UiContext<'_>, NodeId, usize, usize, &GridColumn),
    >(
        &self,
        ctx: &mut UiContext<'_>,
        model: &DataGridModel,
        mut row_kind: K,
        mut render_cell: F,
    ) -> (Range<usize>, Vec<NodeId>) {
        self.sync_rows_dyn(ctx, model, &mut row_kind, &mut render_cell)
    }

    fn sync_rows_dyn(
        &self,
        ctx: &mut UiContext<'_>,
        model: &DataGridModel,
        row_kind: &mut dyn FnMut(usize) -> DataGridRowKind,
        render_cell: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, usize, &GridColumn),
    ) -> (Range<usize>, Vec<NodeId>) {
        ctx.window.clear_children(self.rows_slot);
        let range = model.visible_range();
        let p = ctx.theme.palette;
        let row_h = ctx.theme.chrome.row_height;
        let row_lay = Rc::new(row_bar(row_h, px(8.0), 6.0).flex_shrink(0.0));
        let flat_vis = ctx.theme.surface_visual_arc(SurfaceRole::FlatRow);
        let sel_vis = Arc::new(
            ctx.theme
                .surface_visual(SurfaceRole::FlatRow)
                .with_background(p.accent_soft)
                .with_border(px(1.0), p.accent_border)
                .with_radius(ctx.theme.radius.base),
        );
        let def_vis = VisualStyle::default_arc();
        let mut mounted = Vec::with_capacity(range.len());
        for row_idx in range.clone() {
            let mut span_row = |hdr: bool, title: SmolStr| {
                let mut lay = row_bar(row_h, px(8.0), 0.0).flex_shrink(0.0);
                let (vis, role, tr, col) = if hdr {
                    (
                        Arc::new(VisualStyle::default().with_background(p.section_card)),
                        accesskit::Role::RowHeader,
                        TextRole::ControlLabel,
                        p.text_secondary,
                    )
                } else {
                    lay = lay.justify_center();
                    (
                        Arc::clone(&flat_vis),
                        accesskit::Role::Row,
                        TextRole::Meta,
                        p.text_muted,
                    )
                };
                let r = ctx.mount_box_rc(self.rows_slot, Rc::new(lay), vis);
                ctx.set_a11y(r, role, title.clone(), None);
                ctx.text(r, title, tr, col);
                r
            };
            let row = match row_kind(row_idx) {
                DataGridRowKind::SpanHeader(t) => span_row(true, t),
                DataGridRowKind::SpanNotice(t) => span_row(false, t),
                DataGridRowKind::Cells => {
                    let is_sel = model.selected_row == Some(row_idx);
                    let r = ctx.mount_box_rc(
                        self.rows_slot,
                        Rc::clone(&row_lay),
                        Arc::clone(if is_sel { &sel_vis } else { &flat_vis }),
                    );
                    ctx.set_a11y(
                        r,
                        accesskit::Role::Row,
                        format_smolstr!("row {row_idx}"),
                        None,
                    );
                    attach_row_motion(
                        ctx,
                        r,
                        if is_sel {
                            p.accent_soft
                        } else {
                            Color::TRANSPARENT
                        },
                        false,
                    );
                    if let Some(click_cb) = &self.on_row_click {
                        ctx.set_cursor(r, Cursor::Pointer);
                        ctx.set_focusable(r, FocusPolicy::TabStop);
                        let cb = Rc::clone(click_cb);
                        wire_click_handler(ctx, r, false, move || (cb.borrow_mut())(row_idx));
                    }
                    for (ci, (col, lay)) in self.columns.iter().zip(&self.col_lays).enumerate() {
                        let cell = ctx.mount_box_rc(r, Rc::clone(lay), Arc::clone(&def_vis));
                        render_cell(ctx, cell, row_idx, ci, col);
                    }
                    r
                }
            };
            mounted.push(row);
        }
        self.scrollbar.sync(
            ctx.window,
            model.viewport_height.0,
            model.list.total_height().0,
            model.scroll_y.0,
        );
        (range, mounted)
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.scrollbar.sync_theme(window, theme);
    }
}

impl DataGrid {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> DataGridHandle {
        let root = ctx.mount_box_plain(parent, fill_col());
        ctx.set_a11y(root, accesskit::Role::Grid, "data grid", None);
        if let Some(cb) = self.on_scroll.as_ref().map(Rc::clone) {
            wire_scroll_bubble(ctx, root, cb);
        }
        let p = ctx.theme.palette;
        if self.sticky_header {
            let hdr = ctx.mount_box_plain(root, row_bar(px(24.0), px(8.0), 6.0).flex_shrink(0.0));
            let cvis = Arc::new(VisualStyle::default().with_radius(ctx.theme.radius.base));
            for col in &self.columns {
                let lay = col.apply_sizing(
                    row_c(3.0)
                        .height(px(20.0))
                        .padding(LogicalEdges::xy(px(3.0), px(0.0)))
                        .min_width(px(0.0)),
                );
                let cell = ctx.mount_box_rc(hdr, Rc::new(lay), Arc::clone(&cvis));
                let mut ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
                ts.align = match col.align {
                    ColumnAlign::Left => TextAlign::Start,
                    ColumnAlign::Center => TextAlign::Center,
                    ColumnAlign::Right => TextAlign::End,
                };
                ctx.text_plain(cell, col.label.clone(), ts);
            }
            Separator::horizontal().mount(ctx, root);
        }
        let body_host =
            ctx.mount_box_plain(root, fill_col().flex_grow(1.0).relative().overflow_hidden());
        let rows_slot = ctx.mount_box_plain(body_host, fill_col());
        ctx.set_pointer_transparent(rows_slot);
        let on_scroll_to = self.on_scroll_to.as_ref().map(Rc::clone);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, body_host, move |next_off| {
            if let Some(cb) = &on_scroll_to {
                (cb.borrow_mut())(next_off);
            }
        });
        let col_lays = self
            .columns
            .iter()
            .map(|c| Rc::new(c.apply_sizing(row_c(0.0).min_width(px(0.0)).overflow_hidden())))
            .collect();
        DataGridHandle {
            root,
            body_host,
            rows_slot,
            scrollbar,
            columns: self.columns.clone(),
            col_lays,
            on_row_click: self.on_row_click.as_ref().map(Rc::clone),
        }
    }
}
