use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    math::{LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
    tree::{NodeId, VirtualListState},
};

use crate::{
    kit::{
        context::{UiContext, fill_col},
        interactive::wire_scroll_bubble,
        surface::{EmptyState, Separator},
    },
    theme::clamp_f32,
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

impl VirtualList {
    pub fn mount<F: FnMut(&mut UiContext<'_>, NodeId, usize)>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        model: &VirtualListModel,
        on_scroll: Option<ScrollCallback>,
        mut render_row: F,
    ) -> (NodeId, Range<usize>, Vec<NodeId>) {
        self.mount_dyn(ctx, parent, model, on_scroll, &mut render_row)
    }

    fn mount_dyn(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        model: &VirtualListModel,
        on_scroll: Option<ScrollCallback>,
        render_row: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize),
    ) -> (NodeId, Range<usize>, Vec<NodeId>) {
        let root = ctx.mount_box_plain(parent, fill_col());
        ctx.set_a11y(root, accesskit::Role::List, self.a11y_label.clone(), None);
        if let Some(cb) = on_scroll {
            wire_scroll_bubble(ctx, root, cb);
        }
        let range = model.visible_range();
        if range.is_empty() {
            if let Some(title) = &self.empty_title {
                EmptyState::new(title.clone()).mount(ctx, root);
            }
            return (root, range, Vec::new());
        }
        let mut mounted = Vec::with_capacity(range.len());
        let slot_lay = Rc::new(
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
        );
        let def_vis = VisualStyle::default_arc();
        for (vis_idx, row_idx) in range.clone().enumerate() {
            if self.separators && vis_idx > 0 {
                Separator::horizontal().mount(ctx, root);
            }
            let slot = ctx.mount_box_rc(root, Rc::clone(&slot_lay), Arc::clone(&def_vis));
            ctx.set_a11y(
                slot,
                accesskit::Role::ListItem,
                format_smolstr!("item {row_idx}"),
                None,
            );
            render_row(ctx, slot, row_idx);
            mounted.push(slot);
        }
        (root, range, mounted)
    }
}
