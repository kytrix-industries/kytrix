use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    color::Color,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    kit::{Icon, IconName, UiContext, attach_row_motion, wire_click_handler},
    theme::TextRole,
};

pub type ScrollFractionCallback = Rc<RefCell<dyn FnMut(f32)>>;
type TreeIdCallback = Rc<RefCell<dyn FnMut(SmolStr)>>;

struct TreeCallbacks {
    on_toggle: TreeIdCallback,
    on_select: TreeIdCallback,
}

#[derive(Clone, Copy, Debug)]
pub struct ScrollAreaHandle {
    pub outer: NodeId,
    pub viewport: NodeId,
    pub track: Option<NodeId>,
    pub spacer: Option<NodeId>,
    pub thumb: Option<NodeId>,
}

impl ScrollAreaHandle {
    pub fn sync_scrollbar(&self, window: &mut Window) -> bool {
        let (Some(spacer), Some(thumb)) = (self.spacer, self.thumb) else {
            return false;
        };
        if !window.tree.is_alive(self.viewport)
            || !window.tree.is_alive(spacer)
            || !window.tree.is_alive(thumb)
        {
            return false;
        }
        let Some(state) = window.scroll.get(self.viewport) else {
            return false;
        };
        let vh = state.viewport.height.value();
        let ch = state.content.height.value();
        let max_y = (ch - vh).max(0.0);
        if max_y <= 0.5 || ch <= 0.5 {
            let _ = window.tree.set_layout_style(
                spacer,
                Arc::new(
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height_percent(0.0),
                ),
            );
            let _ = window.tree.set_layout_style(
                thumb,
                Arc::new(
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height_percent(0.0),
                ),
            );
            return false;
        }
        let ratio = (vh / ch).clamp(0.10, 1.0);
        let frac = (state.offset.y.value() / max_y).clamp(0.0, 1.0);
        let top_pct = frac * (1.0 - ratio);
        let _ = window.tree.set_layout_style(
            spacer,
            Arc::new(
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height_percent(top_pct),
            ),
        );
        let _ = window.tree.set_layout_style(
            thumb,
            Arc::new(
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height_percent(ratio),
            ),
        );
        true
    }

    pub fn set_scroll_fraction(&self, window: &mut Window, fraction: f32) -> bool {
        let Some(state) = window.scroll.get_mut(self.viewport) else {
            return false;
        };
        let max_y = (state.content.height.value() - state.viewport.height.value()).max(0.0);
        state.offset.y = px((fraction.clamp(0.0, 1.0) * max_y).clamp(0.0, max_y));
        self.sync_scrollbar(window);
        window.mark_scene_dirty();
        true
    }
}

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
        let handle = self.mount_with_handle(ctx, parent, None);
        (handle.outer, handle.viewport)
    }

    pub fn mount_with_handle(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_scroll_fraction: Option<ScrollFractionCallback>,
    ) -> ScrollAreaHandle {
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

        let mut track_id = None;
        let mut spacer_id = None;
        let mut thumb_id = None;
        if self.show_scrollbar && self.axes.allows_y() {
            let track = ctx.mount_box(
                outer,
                LayoutStyle::default()
                    .absolute()
                    .column()
                    .inset_right_top(px(2.0), px(4.0))
                    .width(px(6.0))
                    .height_percent(0.94),
                VisualStyle::default().with_radius(px(3.0)),
            );
            ctx.set_cursor(track, Cursor::Pointer);
            let frac = self.scroll_fraction.clamp(0.0, 1.0);
            let ratio = self.thumb_ratio.clamp(0.10, 1.0);
            let top_pct = frac * (1.0 - ratio);

            let spacer = ctx.mount_box(
                track,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height_percent(top_pct),
                VisualStyle::default(),
            );
            ctx.window
                .tree
                .rare_mut(spacer)
                .expect("live spacer node")
                .pointer_transparent = true;
            let rest_col = ctx.theme.palette.text_muted.with_opacity(0.34);
            let hover_col = ctx.theme.palette.text_secondary.with_opacity(0.62);
            let press_col = ctx.theme.palette.accent.with_opacity(0.82);
            let thumb = ctx.mount_box(
                track,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height_percent(ratio),
                VisualStyle::default()
                    .with_background(rest_col)
                    .with_radius(px(3.0)),
            );
            let m = ctx.theme.motion;
            ctx.window.set_state_style(
                thumb,
                NodeStateStyle::default()
                    .with_state_source(track)
                    .with_rest(StateStyleTarget::default().with_fill(rest_col))
                    .with_hover(StateStyleTarget::default().with_fill(hover_col))
                    .with_pressed(StateStyleTarget::default().with_fill(press_col))
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
            ctx.window
                .tree
                .rare_mut(thumb)
                .expect("live thumb node")
                .pointer_transparent = true;
            track_id = Some(track);
            spacer_id = Some(spacer);
            thumb_id = Some(thumb);
            let handle = ScrollAreaHandle {
                outer,
                viewport,
                track: track_id,
                spacer: spacer_id,
                thumb: thumb_id,
            };
            let mut dragging = false;
            let mut on_scroll_fraction = on_scroll_fraction;
            ctx.window
                .interaction
                .on_event(track, EventPhase::Target, move |ev, window| {
                    let mut apply_frac = |win: &mut Window, y: f32| {
                        let h = ev.current_rect.size.height.value().max(1.0);
                        let next = ((y - ev.current_rect.origin.y.value()) / h).clamp(0.0, 1.0);
                        handle.set_scroll_fraction(win, next);
                        if let Some(cb) = &mut on_scroll_fraction {
                            (cb.borrow_mut())(next);
                        }
                    };
                    match ev.event {
                        RoutedEvent::PointerDown {
                            position,
                            button: PointerButton::Primary,
                            ..
                        } => {
                            window.capture_pointer(track);
                            dragging = true;
                            apply_frac(window, position.y.value());
                            Propagation::Stop
                        }
                        RoutedEvent::PointerMove { position, .. } if dragging => {
                            apply_frac(window, position.y.value());
                            Propagation::Stop
                        }
                        RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel => {
                            dragging = false;
                            Propagation::Continue
                        }
                        _ => Propagation::Continue,
                    }
                });
        }
        ScrollAreaHandle {
            outer,
            viewport,
            track: track_id,
            spacer: spacer_id,
            thumb: thumb_id,
        }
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
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_ratio_change: impl FnMut(f32) + 'static,
    ) -> (NodeId, NodeId, NodeId, NodeId) {
        self.mount_boxed(ctx, parent, Some(Box::new(on_ratio_change)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_ratio_change: Option<Box<dyn FnMut(f32)>>,
    ) -> (NodeId, NodeId, NodeId, NodeId) {
        let r = self.ratio.clamp(0.15, 0.85);
        let sash_thickness = self.gap.value().max(6.0);
        let root_layout = match self.orientation {
            SplitOrientation::Horizontal => LayoutStyle::default()
                .row()
                .fill()
                .min_size(px(0.0), px(0.0)),
            SplitOrientation::Vertical => LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0)),
        };
        let container = ctx.mount_box(parent, root_layout, VisualStyle::default());
        let (a_layout, sash_layout, b_layout, cursor) =
            split_pane_layouts(self.orientation, r, sash_thickness);

        let first = ctx.mount_box(container, a_layout, VisualStyle::default());
        let sash = ctx.mount_box(container, sash_layout, VisualStyle::default());
        ctx.set_cursor(sash, cursor);
        ctx.set_focusable(sash, FocusPolicy::TabStop);
        ctx.set_a11y(
            sash,
            accesskit::Role::Splitter,
            SmolStr::new_static("splitter"),
            Some(format_smolstr!("{:.0}%", r * 100.0)),
        );
        let m = ctx.theme.motion;
        ctx.window.set_state_style(
            sash,
            NodeStateStyle::default()
                .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
                .with_hover(
                    StateStyleTarget::default()
                        .with_fill(ctx.theme.palette.accent.with_opacity(0.22)),
                )
                .with_pressed(
                    StateStyleTarget::default()
                        .with_fill(ctx.theme.palette.accent.with_opacity(0.42)),
                )
                .with_focus_ring(ctx.theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s),
        );

        let hairline_layout = match self.orientation {
            SplitOrientation::Horizontal => {
                LayoutStyle::default().width(px(1.0)).height_percent(1.0)
            }
            SplitOrientation::Vertical => LayoutStyle::default().width_percent(1.0).height(px(1.0)),
        };
        let hairline = ctx.mount_box(
            sash,
            hairline_layout,
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );
        ctx.window
            .tree
            .rare_mut(hairline)
            .expect("live splitter hairline")
            .pointer_transparent = true;

        let second = ctx.mount_box(container, b_layout, VisualStyle::default());

        let mut dragging = false;
        let mut grab_offset = 0.0f32;
        let mut cur_ratio = r;
        let mut on_ratio_change = on_ratio_change;
        let orientation = self.orientation;
        ctx.window
            .interaction
            .on_event(sash, EventPhase::Target, move |ev, window| {
                let mut next_ratio: Option<f32> = None;
                let prop = match ev.event {
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        window.capture_pointer(sash);
                        dragging = true;
                        let (coord, sash_center) = match orientation {
                            SplitOrientation::Horizontal => (
                                position.x.value(),
                                ev.current_rect.origin.x.value()
                                    + ev.current_rect.size.width.value() * 0.5,
                            ),
                            SplitOrientation::Vertical => (
                                position.y.value(),
                                ev.current_rect.origin.y.value()
                                    + ev.current_rect.size.height.value() * 0.5,
                            ),
                        };
                        grab_offset = coord - sash_center;
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } if dragging => {
                        let rect = window.node_screen_rect(container);
                        let (coord, orig, ext) = match orientation {
                            SplitOrientation::Horizontal => (
                                position.x.value(),
                                rect.origin.x.value(),
                                rect.size.width.value(),
                            ),
                            SplitOrientation::Vertical => (
                                position.y.value(),
                                rect.origin.y.value(),
                                rect.size.height.value(),
                            ),
                        };
                        let usable = (ext - sash_thickness).max(1.0);
                        let next = ((coord - grab_offset - orig - sash_thickness * 0.5) / usable)
                            .clamp(0.15, 0.85);
                        if (next - cur_ratio).abs() > 1e-3 {
                            next_ratio = Some(next);
                        }
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel => {
                        dragging = false;
                        Propagation::Continue
                    }
                    RoutedEvent::KeyDown { key, .. } => {
                        let delta = match (orientation, key) {
                            (SplitOrientation::Horizontal, KeyCode::ArrowRight)
                            | (SplitOrientation::Vertical, KeyCode::ArrowDown) => Some(0.05),
                            (SplitOrientation::Horizontal, KeyCode::ArrowLeft)
                            | (SplitOrientation::Vertical, KeyCode::ArrowUp) => Some(-0.05),
                            _ => None,
                        };
                        if let Some(d) = delta {
                            next_ratio = Some((cur_ratio + d).clamp(0.15, 0.85));
                            Propagation::Stop
                        } else {
                            Propagation::Continue
                        }
                    }
                    _ => Propagation::Continue,
                };
                if let Some(next) = next_ratio {
                    cur_ratio = next;
                    apply_split_ratio(
                        window,
                        orientation,
                        first,
                        second,
                        sash,
                        sash_thickness,
                        next,
                    );
                    if let Some(cb) = &mut on_ratio_change {
                        cb(next);
                    }
                }
                prop
            });

        (container, first, sash, second)
    }
}

fn split_pane_layouts(
    orientation: SplitOrientation,
    ratio: f32,
    sash_thickness: f32,
) -> (LayoutStyle, LayoutStyle, LayoutStyle, Cursor) {
    match orientation {
        SplitOrientation::Horizontal => (
            LayoutStyle::default()
                .column()
                .height_percent(1.0)
                .flex_grow(ratio)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            LayoutStyle::default()
                .width(px(sash_thickness))
                .height_percent(1.0)
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            LayoutStyle::default()
                .column()
                .height_percent(1.0)
                .flex_grow(1.0 - ratio)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            Cursor::ResizeEw,
        ),
        SplitOrientation::Vertical => (
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(ratio)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(sash_thickness))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0 - ratio)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            Cursor::ResizeNs,
        ),
    }
}

fn apply_split_ratio(
    window: &mut Window,
    orientation: SplitOrientation,
    first: NodeId,
    second: NodeId,
    sash: NodeId,
    sash_thickness: f32,
    ratio: f32,
) {
    let (a_layout, _, b_layout, _) = split_pane_layouts(orientation, ratio, sash_thickness);
    let _ = window.tree.set_layout_style(first, Arc::new(a_layout));
    let _ = window.tree.set_layout_style(second, Arc::new(b_layout));
    window
        .tree
        .rare_mut(sash)
        .expect("live splitter sash")
        .a11y_value = Some(format_smolstr!("{:.0}%", ratio * 100.0));
    window.mark_scene_dirty();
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
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: impl FnMut(SmolStr) + 'static,
        on_select: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        self.mount_boxed(
            ctx,
            parent,
            Some(TreeCallbacks {
                on_toggle: Rc::new(RefCell::new(on_toggle)),
                on_select: Rc::new(RefCell::new(on_select)),
            }),
        )
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        cbs: Option<TreeCallbacks>,
    ) -> (NodeId, Vec<NodeId>) {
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
            self.mount_item(ctx, root, item, 0, cbs.as_ref(), &mut nodes);
        }
        (root, nodes)
    }

    fn mount_item(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        item: &TreeItem,
        depth: usize,
        cbs: Option<&TreeCallbacks>,
        out: &mut Vec<NodeId>,
    ) {
        let indent = px(8.0 + depth as f32 * 14.0);
        let rest_bg = if item.selected {
            ctx.theme.palette.accent_soft
        } else {
            Color::TRANSPARENT
        };
        let vis = VisualStyle::default()
            .with_background(rest_bg)
            .with_radius(ctx.theme.radius.control);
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
        attach_row_motion(ctx, row, rest_bg, false);

        let is_branch = !item.children.is_empty();
        if let Some(cbs) = cbs {
            let item_id = item.id.clone();
            let tog = Rc::clone(&cbs.on_toggle);
            let sel = Rc::clone(&cbs.on_select);
            wire_click_handler(ctx, row, false, move || {
                if is_branch {
                    (tog.borrow_mut())(item_id.clone());
                }
                (sel.borrow_mut())(item_id.clone());
            });
        }

        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(5.0), px(0.0)),
            VisualStyle::default(),
        );
        if is_branch {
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
                self.mount_item(ctx, parent, child, depth + 1, cbs, out);
            }
        }
    }
}
