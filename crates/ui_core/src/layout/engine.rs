use smol_str::SmolStr;
use taffy::{
    AvailableSpace, Cache, CacheTree, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    NodeId as TaffyNodeId, RequestedAxis, RunMode, Size, SizingMode, TraversePartialTree,
    TraverseTree, compute_block_layout, compute_cached_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_leaf_layout, compute_root_layout,
    prelude::TaffyMaxContent, style::Display,
};

use crate::{
    layout::{
        measure::{LeafMeasurer, dispatch_leaf_measure},
        snap::snap_subtree_edges,
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    tree::{DomTree, NodeId, dirty::DirtyFlags, scroll::ScrollStore},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutReport {
    pub roots_computed: usize,
    pub nodes_snapped: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub local_boundary_runs: usize,
}

#[derive(Clone)]
struct LayoutSlot {
    cache: Cache,
    last_known: Size<Option<f32>>,
    last_available: Size<AvailableSpace>,
    has_constraints: bool,
    taffy_layout: Layout,
    hoisted: Vec<TaffyNodeId>,
}

impl Default for LayoutSlot {
    fn default() -> Self {
        Self {
            cache: Cache::new(),
            last_known: Size::NONE,
            last_available: Size::MAX_CONTENT,
            has_constraints: false,
            taffy_layout: Layout::new(),
            hoisted: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct LayoutStore {
    slots: Vec<LayoutSlot>,
    last_viewport: LogicalSize,
    last_scale: ScaleFactor,
}

impl LayoutStore {
    pub fn new() -> Self {
        Self {
            slots: Vec::with_capacity(256),
            last_viewport: LogicalSize::ZERO,
            last_scale: ScaleFactor::ONE,
        }
    }

    fn ensure_capacity(&mut self, len: usize) {
        if self.slots.len() < len {
            self.slots.resize_with(len, LayoutSlot::default);
        }
    }

    pub fn invalidate_up_to_boundary(&mut self, tree: &DomTree, start: NodeId) -> NodeId {
        self.ensure_capacity(tree.slots_len());
        let mut cursor = start;
        loop {
            let idx = cursor.index() as usize;
            if let Some(slot) = self.slots.get_mut(idx) {
                slot.cache.clear();
            }
            if cursor == tree.root() {
                return cursor;
            }
            if let Some(style) = tree.layout_style(cursor)
                && style.is_relayout_boundary()
                && self.slots[idx].has_constraints
            {
                return cursor;
            }
            match tree.parent(cursor) {
                Some(parent) => cursor = parent,
                None => return cursor,
            }
        }
    }

    pub fn clear_cache(&mut self, node: NodeId) {
        if let Some(slot) = self.slots.get_mut(node.index() as usize) {
            slot.cache.clear();
            slot.has_constraints = false;
        }
    }

    pub fn remove_node(&mut self, node: NodeId) {
        if let Some(slot) = self.slots.get_mut(node.index() as usize) {
            *slot = LayoutSlot::default();
        }
    }

    fn clear_subtree_caches(&mut self, tree: &DomTree, root: NodeId) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Some(slot) = self.slots.get_mut(node.index() as usize) {
                slot.cache.clear();
            }
            let mut c = tree.first_child(node);
            while let Some(child) = c {
                stack.push(child);
                c = tree.next_sibling(child);
            }
        }
    }

    pub fn compute<M: LeafMeasurer>(
        &mut self,
        tree: &mut DomTree,
        scroll: &mut ScrollStore,
        viewport: LogicalSize,
        scale: ScaleFactor,
        measurer: &mut M,
    ) -> LayoutReport {
        self.ensure_capacity(tree.slots_len());
        let viewport_changed = self.last_viewport != viewport || self.last_scale != scale;
        if viewport_changed {
            self.last_viewport = viewport;
            self.last_scale = scale;
            tree.mark_dirty(tree.root(), DirtyFlags::LAYOUT);
        }
        if !tree.dirty.layout_dirty {
            return LayoutReport::default();
        }
        let raw_roots = std::mem::take(&mut tree.dirty.layout_roots);
        tree.dirty.layout_dirty = false;
        let mut report = LayoutReport::default();
        let root_id = tree.root();
        let mut run_full_root = viewport_changed || raw_roots.contains(&root_id);
        let mut boundaries: Vec<NodeId> = Vec::new();
        if viewport_changed {
            for slot in &mut self.slots {
                slot.cache.clear();
            }
        }
        for &node in &raw_roots {
            if !tree.is_alive(node) {
                continue;
            }
            let idx = node.index() as usize;
            let prev_size = self.slots[idx].taffy_layout.size;
            if prev_size.width <= 0.0 || prev_size.height <= 0.0 {
                self.clear_subtree_caches(tree, node);
            }
            let boundary = self.invalidate_up_to_boundary(tree, node);
            if boundary == root_id {
                run_full_root = true;
            } else if !boundaries.contains(&boundary) {
                boundaries.push(boundary);
            }
        }
        if run_full_root {
            self.slots[root_id.index() as usize].cache.clear();
            for &node in &raw_roots {
                if tree.is_alive(node) {
                    let mut c = node;
                    loop {
                        self.slots[c.index() as usize].cache.clear();
                        if c == root_id {
                            break;
                        }
                        match tree.parent(c) {
                            Some(p) => c = p,
                            None => break,
                        }
                    }
                }
            }
        }

        let default_style = LayoutStyle::default_arc();
        if run_full_root {
            let root_avail = Size {
                width: AvailableSpace::Definite(viewport.width.value().max(0.0)),
                height: AvailableSpace::Definite(viewport.height.value().max(0.0)),
            };
            let root_known = Size {
                width: Some(viewport.width.value().max(0.0)),
                height: Some(viewport.height.value().max(0.0)),
            };
            let mut adapter = TaffyAdapter {
                tree,
                slots: &mut self.slots,
                measurer,
                default_style: &default_style,
                cache_hits: 0,
                cache_misses: 0,
            };
            compute_root_layout(&mut adapter, root_id.to_taffy(), root_avail);
            let root_idx = root_id.index() as usize;
            adapter.slots[root_idx].last_known = root_known;
            adapter.slots[root_idx].last_available = root_avail;
            adapter.slots[root_idx].has_constraints = true;
            report.cache_hits += adapter.cache_hits;
            report.cache_misses += adapter.cache_misses;
            report.roots_computed = 1;
            self.write_back_subtree(tree, scroll, root_id);
            report.nodes_snapped += snap_subtree_edges(tree, root_id, LogicalPoint::ZERO, scale);
        } else {
            let pruned = prune_nested_boundaries(tree, boundaries);
            for boundary in pruned {
                let idx = boundary.index() as usize;
                let known = self.slots[idx].last_known;
                let avail = self.slots[idx].last_available;
                let prev_location = self.slots[idx].taffy_layout.location;
                let prev_border = self.slots[idx].taffy_layout.border;
                let prev_padding = self.slots[idx].taffy_layout.padding;
                let prev_margin = self.slots[idx].taffy_layout.margin;
                let mut adapter = TaffyAdapter {
                    tree,
                    slots: &mut self.slots,
                    measurer,
                    default_style: &default_style,
                    cache_hits: 0,
                    cache_misses: 0,
                };
                let inputs = LayoutInput {
                    run_mode: RunMode::PerformLayout,
                    sizing_mode: SizingMode::InherentSize,
                    axis: RequestedAxis::Both,
                    known_dimensions: known,
                    known_dimensions_are_definite: Size {
                        width: known.width.is_some(),
                        height: known.height.is_some(),
                    },
                    parent_size: known,
                    available_space: avail,
                    vertical_margins_are_collapsible: taffy::Line::FALSE,
                };
                let output = adapter.compute_child_layout(boundary.to_taffy(), inputs);
                adapter.slots[idx].taffy_layout = Layout {
                    order: 0,
                    location: prev_location,
                    size: output.size,
                    scrollable_overflow_rect: output.scrollable_overflow_rect,
                    scrollbar_size: Size::ZERO,
                    border: prev_border,
                    padding: prev_padding,
                    margin: prev_margin,
                };
                report.cache_hits += adapter.cache_hits;
                report.cache_misses += adapter.cache_misses;
                report.roots_computed += 1;
                report.local_boundary_runs += 1;
                let parent_origin = tree
                    .parent(boundary)
                    .and_then(|p| tree.geometry(p))
                    .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
                self.write_back_subtree(tree, scroll, boundary);
                report.nodes_snapped += snap_subtree_edges(tree, boundary, parent_origin, scale);
            }
        }
        report
    }

    fn write_back_subtree(&self, tree: &mut DomTree, scroll: &mut ScrollStore, root: NodeId) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let idx = node.index() as usize;
            let layout = self.slots[idx].taffy_layout;
            let mut geom = tree.geometry(node).unwrap_or_default();
            geom.local_rect = LogicalRect::new(
                px(layout.location.x),
                px(layout.location.y),
                px(layout.size.width),
                px(layout.size.height),
            );
            geom.content_size = LogicalSize::new(
                px(layout
                    .scrollable_overflow_rect
                    .right()
                    .max(layout.size.width)
                    .max(0.0)),
                px(layout
                    .scrollable_overflow_rect
                    .bottom()
                    .max(layout.size.height)
                    .max(0.0)),
            );
            geom.border = LogicalEdges::new(
                px(layout.border.left),
                px(layout.border.top),
                px(layout.border.right),
                px(layout.border.bottom),
            );
            tree.set_geometry(node, geom);
            tree.clear_dirty_flag(node, DirtyFlags::LAYOUT);
            if let Some(scroll_state) = scroll.get_mut(node) {
                scroll_state.viewport = geom.local_rect.size;
                scroll_state.content = LogicalSize::new(
                    geom.content_size.width.max(geom.local_rect.size.width),
                    geom.content_size.height.max(geom.local_rect.size.height),
                );
            }
            let mut child = tree.last_child(node);
            while let Some(c) = child {
                stack.push(c);
                child = tree.prev_sibling(c);
            }
        }
    }
}

fn prune_nested_boundaries(tree: &DomTree, boundaries: Vec<NodeId>) -> Vec<NodeId> {
    if boundaries.len() <= 1 {
        return boundaries;
    }
    boundaries
        .iter()
        .copied()
        .filter(|&candidate| {
            !boundaries
                .iter()
                .any(|&other| other != candidate && tree.is_ancestor(other, candidate))
        })
        .collect()
}

struct TaffyAdapter<'a, M: LeafMeasurer> {
    tree: &'a DomTree,
    slots: &'a mut [LayoutSlot],
    measurer: &'a mut M,
    default_style: &'a std::sync::Arc<LayoutStyle>,
    cache_hits: usize,
    cache_misses: usize,
}

impl<'a, M: LeafMeasurer> TaffyAdapter<'a, M> {
    fn node_id(&self, id: TaffyNodeId) -> Option<NodeId> {
        self.tree.node_id_from_index(u64::from(id) as u32)
    }

    fn style_of(&self, id: TaffyNodeId) -> &taffy::Style<SmolStr> {
        self.node_id(id)
            .and_then(|n| self.tree.layout_style(n))
            .map_or(&self.default_style.taffy, |s| &s.taffy)
    }
}

struct TaffyChildIter<'a> {
    tree: &'a DomTree,
    current: Option<NodeId>,
}

impl Iterator for TaffyChildIter<'_> {
    type Item = TaffyNodeId;

    fn next(&mut self) -> Option<Self::Item> {
        let id = self.current?;
        self.current = self.tree.next_sibling(id);
        Some(id.to_taffy())
    }
}

impl<M: LeafMeasurer> TraversePartialTree for TaffyAdapter<'_, M> {
    type ChildIter<'a>
        = TaffyChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, parent_node_id: TaffyNodeId) -> Self::ChildIter<'_> {
        let first = self
            .node_id(parent_node_id)
            .and_then(|n| self.tree.first_child(n));
        TaffyChildIter {
            tree: self.tree,
            current: first,
        }
    }

    fn child_count(&self, parent_node_id: TaffyNodeId) -> usize {
        self.node_id(parent_node_id)
            .map_or(0, |n| self.tree.child_count(n))
    }

    fn get_child_id(&self, parent_node_id: TaffyNodeId, child_index: usize) -> TaffyNodeId {
        self.node_id(parent_node_id)
            .and_then(|n| self.tree.child_at(n, child_index))
            .map_or(TaffyNodeId::new(0), NodeId::to_taffy)
    }
}

impl<M: LeafMeasurer> TraverseTree for TaffyAdapter<'_, M> {}

impl<M: LeafMeasurer> CacheTree for TaffyAdapter<'_, M> {
    fn cache_get(&self, node_id: TaffyNodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        let idx = u64::from(node_id) as usize;
        self.slots.get(idx)?.cache.get(input)
    }

    fn cache_store(
        &mut self,
        node_id: TaffyNodeId,
        input: &LayoutInput,
        layout_output: LayoutOutput,
    ) {
        let idx = u64::from(node_id) as usize;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.cache.store(input, layout_output);
        }
    }

    fn cache_clear(&mut self, node_id: TaffyNodeId) {
        let idx = u64::from(node_id) as usize;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.cache.clear();
        }
    }
}

impl<M: LeafMeasurer> LayoutPartialTree for TaffyAdapter<'_, M> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    type CustomIdent = SmolStr;

    fn get_core_container_style(&self, node_id: TaffyNodeId) -> Self::CoreContainerStyle<'_> {
        self.style_of(node_id)
    }

    fn set_unrounded_layout(&mut self, node_id: TaffyNodeId, layout: &Layout) {
        let idx = u64::from(node_id) as usize;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.taffy_layout = *layout;
        }
    }

    fn resolve_calc_value(&self, _val: taffy::CalcHandle, _basis: f32) -> f32 {
        0.0
    }

    fn compute_child_layout(&mut self, node_id: TaffyNodeId, inputs: LayoutInput) -> LayoutOutput {
        let idx = u64::from(node_id) as usize;
        if inputs.run_mode == RunMode::PerformLayout
            && let Some(slot) = self.slots.get_mut(idx)
        {
            slot.last_known = inputs.known_dimensions;
            slot.last_available = inputs.available_space;
            slot.has_constraints = true;
        }
        let cached = self.cache_get(node_id, &inputs);
        if let Some(hit) = cached {
            self.cache_hits += 1;
            return hit;
        }
        self.cache_misses += 1;
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            if inputs.run_mode == RunMode::PerformHiddenLayout {
                return compute_hidden_layout(tree, node_id);
            }
            let Some(dom_id) = tree.node_id(node_id) else {
                return compute_hidden_layout(tree, node_id);
            };
            let display = tree.style_of(node_id).display;
            let has_children = tree.tree.child_count(dom_id) > 0;
            let kind = tree.tree.kind(dom_id).unwrap_or(crate::tree::NodeKind::Box);
            match display {
                Display::None => compute_hidden_layout(tree, node_id),
                Display::Block if has_children => compute_block_layout(tree, node_id, inputs, None),
                Display::Flex if has_children => compute_flexbox_layout(tree, node_id, inputs),
                Display::Grid if has_children => compute_grid_layout(tree, node_id, inputs),
                _ => {
                    let style = tree.style_of(node_id).clone();
                    compute_leaf_layout(
                        inputs,
                        &style,
                        |_, _| 0.0,
                        |known, avail| {
                            dispatch_leaf_measure(tree.measurer, dom_id, kind, known, avail)
                        },
                    )
                }
            }
        })
    }
}

impl<M: LeafMeasurer> LayoutContainingBlock for TaffyAdapter<'_, M> {
    type OofItemStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    fn get_oof_item_style(&self, node_id: TaffyNodeId) -> Self::OofItemStyle<'_> {
        self.style_of(node_id)
    }

    fn clear_hoisted_children(&mut self, node_id: TaffyNodeId) {
        let idx = u64::from(node_id) as usize;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.hoisted.clear();
        }
    }

    fn add_hoisted_children(&mut self, node_id: TaffyNodeId, hoisted: &[TaffyNodeId]) {
        let idx = u64::from(node_id) as usize;
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.hoisted.extend_from_slice(hoisted);
        }
    }
}

impl<M: LeafMeasurer> LayoutFlexboxContainer for TaffyAdapter<'_, M> {
    type FlexboxContainerStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    type FlexboxItemStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: TaffyNodeId) -> Self::FlexboxContainerStyle<'_> {
        self.style_of(node_id)
    }

    fn get_flexbox_child_style(&self, child_node_id: TaffyNodeId) -> Self::FlexboxItemStyle<'_> {
        self.style_of(child_node_id)
    }
}

impl<M: LeafMeasurer> LayoutGridContainer for TaffyAdapter<'_, M> {
    type GridContainerStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: TaffyNodeId) -> Self::GridContainerStyle<'_> {
        self.style_of(node_id)
    }

    fn get_grid_child_style(&self, child_node_id: TaffyNodeId) -> Self::GridItemStyle<'_> {
        self.style_of(child_node_id)
    }
}

impl<M: LeafMeasurer> LayoutBlockContainer for TaffyAdapter<'_, M> {
    type BlockContainerStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    type BlockItemStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: TaffyNodeId) -> Self::BlockContainerStyle<'_> {
        self.style_of(node_id)
    }

    fn get_block_child_style(&self, child_node_id: TaffyNodeId) -> Self::BlockItemStyle<'_> {
        self.style_of(child_node_id)
    }
}
