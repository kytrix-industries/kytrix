use std::{cell::RefCell, ops::Range, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    color::Color,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
    tree::{NodeId, VirtualListState},
};

use crate::kit::{EmptyState, Separator, UiContext, attach_row_motion};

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

    pub fn set_count(&mut self, row_count: usize, row_height: LogicalPx) {
        self.list = VirtualListState::uniform(row_count, row_height, 2);
        if self.keep_on_newest {
            self.scroll_y = LogicalPx::ZERO;
        } else {
            self.scroll_by(0.0);
        }
    }

    pub fn scroll_by(&mut self, delta_y: f32) -> bool {
        let max_y = (self.list.total_height().value() - self.viewport_height.value()).max(0.0);
        let next = (self.scroll_y.value() + delta_y).clamp(0.0, max_y);
        let changed = (next - self.scroll_y.value()).abs() > 0.25;
        self.scroll_y = px(next);
        changed
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.list
            .compute_visible_range(self.scroll_y, self.viewport_height)
    }
}

pub struct VirtualList {
    pub a11y_label: SmolStr,
    pub separators: bool,
    pub interactive_rows: bool,
    pub empty_title: Option<SmolStr>,
}

impl Default for VirtualList {
    fn default() -> Self {
        Self::new("list")
    }
}

impl VirtualList {
    pub fn new(a11y_label: impl Into<SmolStr>) -> Self {
        Self {
            a11y_label: a11y_label.into(),
            separators: true,
            interactive_rows: false,
            empty_title: None,
        }
    }

    pub const fn separators(mut self, enabled: bool) -> Self {
        self.separators = enabled;
        self
    }

    pub const fn interactive_rows(mut self, enabled: bool) -> Self {
        self.interactive_rows = enabled;
        self
    }

    pub fn empty_title(mut self, title: impl Into<SmolStr>) -> Self {
        self.empty_title = Some(title.into());
        self
    }

    pub fn mount<F>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        model: &VirtualListModel,
        on_scroll: Option<ScrollCallback>,
        mut render_row: F,
    ) -> (NodeId, Range<usize>, Vec<NodeId>)
    where
        F: FnMut(&mut UiContext<'_>, NodeId, usize),
    {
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
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(root, accesskit::Role::List, self.a11y_label.clone(), None);

        if let Some(scroll_cb) = on_scroll {
            ctx.window
                .interaction
                .on_event(root, EventPhase::Bubble, move |ev, _| {
                    if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                        (scroll_cb.borrow_mut())(delta_y);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }

        let range = model.visible_range();
        if range.is_empty() {
            if let Some(title) = &self.empty_title {
                EmptyState::new(title.clone()).mount(ctx, root);
            }
            return (root, range, Vec::new());
        }

        let mut mounted = Vec::with_capacity(range.len());
        for (vis_idx, row_idx) in range.clone().enumerate() {
            if self.separators && vis_idx > 0 {
                Separator::horizontal().mount(ctx, root);
            }
            let slot = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            ctx.set_a11y(
                slot,
                accesskit::Role::ListItem,
                format_smolstr!("item {row_idx}"),
                None,
            );
            if self.interactive_rows {
                attach_row_motion(ctx, slot, Color::TRANSPARENT, false);
            }
            render_row(ctx, slot, row_idx);
            mounted.push(slot);
        }
        (root, range, mounted)
    }
}
