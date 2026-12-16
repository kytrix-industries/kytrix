use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};

use crate::{
    app::Window,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    kit::{
        context::{UiContext, fill_col},
        interactive::wire_scroll_bubble,
        surface::{EmptyState, Separator},
    },
    math::{LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
    theme::{Theme, clamp_f32},
    tree::{NodeId, VirtualListState},
};

pub type ScrollCallback = Rc<RefCell<dyn FnMut(f32)>>;

pub struct VirtualListModel {
    pub list: VirtualListState,
    pub scroll_y: LogicalPx,
    pub viewport_height: LogicalPx,
    pub keep_on_newest: bool,
}

impl VirtualListModel {
    pub fn uniform(row_count: usize, row_height: LogicalPx, viewport_height: LogicalPx) -> Self {
        Self {
            list: VirtualListState::uniform(row_count, row_height, 2),
            scroll_y: LogicalPx::ZERO,
            viewport_height,
            keep_on_newest: false,
        }
    }
    pub fn scroll_by(&mut self, delta_y: f32) -> bool {
        let dy = if delta_y.is_finite() { delta_y } else { 0.0 };
        let max_y = (self.list.total_height().0 - self.viewport_height.0).max(0.0);
        let next = clamp_f32(self.scroll_y.0 + dy, 0.0, max_y);
        let changed = (next - self.scroll_y.0).abs() > 0.25;
        self.scroll_y = px(next);
        changed
    }
    pub fn visible_range(&self) -> Range<usize> {
        self.list
            .compute_visible_range(self.scroll_y, self.viewport_height)
    }
}

widget_struct! {
    pub struct VirtualList {
        separators: bool = true,
        empty_title: Option<SmolStr> = None,
    }
    new(a11y_label: impl Into<SmolStr> => a11y_label: SmolStr = a11y_label.into())
    setters {
        const separators: bool;
        into_some empty_title: SmolStr;
    }
}

impl Default for VirtualList {
    fn default() -> Self {
        Self::new("list")
    }
}

#[derive(Clone)]
pub struct VirtualListHandle {
    root: NodeId,
    rows_slot: NodeId,
    scrollbar: OverlayScrollbarHandle,
    separators: bool,
    empty_title: Option<SmolStr>,
}

impl VirtualListHandle {
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn sync_rows<F: FnMut(&mut UiContext<'_>, NodeId, usize)>(
        &self,
        ctx: &mut UiContext<'_>,
        model: &VirtualListModel,
        mut render_row: F,
    ) -> (Range<usize>, Vec<NodeId>) {
        self.sync_rows_dyn(ctx, model, &mut render_row)
    }

    fn sync_rows_dyn(
        &self,
        ctx: &mut UiContext<'_>,
        model: &VirtualListModel,
        render_row: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize),
    ) -> (Range<usize>, Vec<NodeId>) {
        ctx.window.clear_children(self.rows_slot);
        let range = model.visible_range();
        let mut mounted = Vec::new();
        if range.is_empty() {
            if let Some(title) = &self.empty_title {
                EmptyState::new(title.clone()).mount(ctx, self.rows_slot);
            }
        } else {
            mounted.reserve(range.len());
            let slot_lay = Rc::new(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_shrink(0.0),
            );
            let def_vis = VisualStyle::default_arc();
            for (vis_idx, row_idx) in range.clone().enumerate() {
                if self.separators && vis_idx > 0 {
                    Separator::horizontal().mount(ctx, self.rows_slot);
                }
                let slot =
                    ctx.mount_box_rc(self.rows_slot, Rc::clone(&slot_lay), Arc::clone(&def_vis));
                ctx.set_a11y(
                    slot,
                    accesskit::Role::ListItem,
                    format_smolstr!("item {row_idx}"),
                    None,
                );
                render_row(ctx, slot, row_idx);
                mounted.push(slot);
            }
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

impl VirtualList {
    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_scroll: Option<ScrollCallback>,
        on_scroll_to: Option<ScrollCallback>,
    ) -> VirtualListHandle {
        let root = ctx.mount_box_plain(parent, fill_col().relative().overflow_hidden());
        ctx.set_a11y(root, accesskit::Role::List, self.a11y_label.clone(), None);
        if let Some(cb) = on_scroll {
            wire_scroll_bubble(ctx, root, cb);
        }
        let rows_slot = ctx.mount_box_plain(root, fill_col());
        ctx.set_pointer_transparent(rows_slot);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, root, move |next_off| {
            if let Some(cb) = &on_scroll_to {
                (cb.borrow_mut())(next_off);
            }
        });
        VirtualListHandle {
            root,
            rows_slot,
            scrollbar,
            separators: self.separators,
            empty_title: self.empty_title.clone(),
        }
    }
}
