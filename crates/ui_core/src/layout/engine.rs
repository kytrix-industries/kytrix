use std::sync::Arc;

use smol_str::SmolStr;
use taffy::{
    AvailableSpace, Cache, CacheTree, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    NodeId as TaffyNodeId, RequestedAxis, RunMode, Size, SizingMode, TraversePartialTree,
    TraverseTree, compute_block_layout, compute_cached_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_leaf_layout, compute_oof_layout,
    compute_root_layout,
    prelude::TaffyMaxContent,
    style::{Display, Position},
};

use crate::{
    layout::{
        measure::{LeafMeasurer, dispatch_leaf_measure},
        snap::{is_pure_circle_node, scale_taffy_style, snap_physical_box},
    },
    math::{LogicalEdges, LogicalRect, LogicalSize, PhysicalPoint, ScaleFactor, phys, px},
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
    scaled_style: taffy::Style<SmolStr>,
    scaled_style_ptr: usize,
    scaled_dpr: f32,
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
            scaled_style: taffy::Style::default(),
            scaled_style_ptr: 0,
            scaled_dpr: 0.0,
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
        let start_pos = tree
            .layout_style(start)
            .map_or(Position::Static, |s| s.taffy.position);
        let mut cursor = start;
        loop {
            let idx = cursor.index() as usize;
            if let Some(slot) = self.slots.get_mut(idx) {
                slot.cache.clear();
            }
            if cursor == tree.root() {
                return cursor;
            }
            if (!start_pos.is_out_of_flow() || cursor != start)
                && let Some(style) = tree.layout_style(cursor)
                && style.is_relayout_boundary()
                && self.slots[idx].has_constraints
            {
                let claims_start = match start_pos {
                    Position::Fixed => false,
                    Position::Absolute => style.taffy.position.is_positioned(),
                    _ => true,
                };
                if claims_start {
                    return cursor;
                }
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

    pub(crate) fn set_node_location_px(&mut self, node: NodeId, x_px: f32, y_px: f32) {
        if let Some(slot) = self.slots.get_mut(node.index() as usize) {
            slot.taffy_layout.location.x = x_px;
            slot.taffy_layout.location.y = y_px;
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

    fn sync_scaled_styles(&mut self, tree: &DomTree, root: NodeId, dpr: f32) {
        if (dpr - 1.0).abs() <= 1e-4 {
            return;
        }
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let idx = node.index() as usize;
            if let Some(style_arc) = tree.layout_style(node)
                && let Some(slot) = self.slots.get_mut(idx)
            {
                let ptr = Arc::as_ptr(style_arc) as usize;
                if slot.scaled_style_ptr != ptr || (slot.scaled_dpr - dpr).abs() > 1e-4 {
                    slot.scaled_style = scale_taffy_style(&style_arc.taffy, dpr);
                    slot.scaled_style_ptr = ptr;
                    slot.scaled_dpr = dpr;
                }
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
        let dpr = scale.value().max(1.0);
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
            self.sync_scaled_styles(tree, root_id, dpr);
            let phys_vp_w = (viewport.width.value() * dpr).round().max(0.0);
            let phys_vp_h = (viewport.height.value() * dpr).round().max(0.0);
            let root_avail = Size {
                width: AvailableSpace::Definite(phys_vp_w),
                height: AvailableSpace::Definite(phys_vp_h),
            };
            let root_known = Size {
                width: Some(phys_vp_w),
                height: Some(phys_vp_h),
            };
            let mut adapter = TaffyAdapter {
                tree,
                slots: &mut self.slots,
                measurer,
                default_style: &default_style,
                dpr,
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
            report.nodes_snapped += self.write_back_and_snap_subtree(
                tree,
                scroll,
                root_id,
                PhysicalPoint::ZERO,
                PhysicalPoint::ZERO,
                dpr,
            );
        } else {
            let pruned = prune_nested_boundaries(tree, boundaries);
            let mut needs_full_fallback = false;
            for boundary in pruned {
                self.sync_scaled_styles(tree, boundary, dpr);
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
                    dpr,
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
                if !output.oof_candidates.is_empty() {
                    needs_full_fallback = true;
                    break;
                }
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
                let parent_phys = layout_origin_anchor(tree, boundary)
                    .and_then(|p| tree.geometry(p))
                    .map_or(PhysicalPoint::ZERO, |g| g.physical_rect.origin);
                report.nodes_snapped += self.write_back_and_snap_subtree(
                    tree,
                    scroll,
                    boundary,
                    parent_phys,
                    parent_phys,
                    dpr,
                );
            }
            if needs_full_fallback {
                self.clear_subtree_caches(tree, root_id);
                self.sync_scaled_styles(tree, root_id, dpr);
                let phys_vp_w = (viewport.width.value() * dpr).round().max(0.0);
                let phys_vp_h = (viewport.height.value() * dpr).round().max(0.0);
                let root_avail = Size {
                    width: AvailableSpace::Definite(phys_vp_w),
                    height: AvailableSpace::Definite(phys_vp_h),
                };
                let root_known = Size {
                    width: Some(phys_vp_w),
                    height: Some(phys_vp_h),
                };
                let mut adapter = TaffyAdapter {
                    tree,
                    slots: &mut self.slots,
                    measurer,
                    default_style: &default_style,
                    dpr,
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
                report.local_boundary_runs = 0;
                report.nodes_snapped += self.write_back_and_snap_subtree(
                    tree,
                    scroll,
                    root_id,
                    PhysicalPoint::ZERO,
                    PhysicalPoint::ZERO,
                    dpr,
                );
            }
        }
        report
    }

    fn write_back_and_snap_subtree(
        &self,
        tree: &mut DomTree,
        scroll: &mut ScrollStore,
        root: NodeId,
        parent_unrounded_origin: PhysicalPoint,
        parent_snapped_origin: PhysicalPoint,
        dpr: f32,
    ) -> usize {
        let mut updated = 0usize;
        let mut stack = vec![(root, parent_unrounded_origin, parent_snapped_origin, false)];
        while let Some((node, parent_unrounded, parent_snapped, ancestor_hidden)) = stack.pop() {
            let idx = node.index() as usize;
            let layout = self.slots[idx].taffy_layout;
            let node_hidden = ancestor_hidden
                || tree
                    .layout_style(node)
                    .is_some_and(|s| s.taffy.display == Display::None);
            let ux = parent_unrounded.x.value() + layout.location.x;
            let uy = parent_unrounded.y.value() + layout.location.y;
            let unrounded = PhysicalPoint::new(phys(ux), phys(uy));
            let origin_for_snap =
                if is_pure_circle_node(tree, node, layout.size.width, layout.size.height, dpr) {
                    PhysicalPoint::new(
                        phys(parent_snapped.x.value() + layout.location.x),
                        phys(parent_snapped.y.value() + layout.location.y),
                    )
                } else {
                    unrounded
                };
            let (phys_rect, dev_rect) = snap_physical_box(
                tree,
                node,
                origin_for_snap,
                layout.size.width,
                layout.size.height,
                dpr,
            );
            let prev_geom = tree.geometry(node).unwrap_or_default();
            let mut geom = prev_geom;
            geom.local_rect = LogicalRect::new(
                px(layout.location.x / dpr),
                px(layout.location.y / dpr),
                px(layout.size.width / dpr),
                px(layout.size.height / dpr),
            );
            geom.world_rect = LogicalRect::new(
                px(phys_rect.origin.x.value() / dpr),
                px(phys_rect.origin.y.value() / dpr),
                px(phys_rect.size.width.value() / dpr),
                px(phys_rect.size.height.value() / dpr),
            );
            geom.physical_rect = phys_rect;
            geom.device_rect = dev_rect;
            geom.content_size = LogicalSize::new(
                px(layout
                    .scrollable_overflow_rect
                    .right()
                    .max(layout.size.width)
                    .max(0.0)
                    / dpr),
                px(layout
                    .scrollable_overflow_rect
                    .bottom()
                    .max(layout.size.height)
                    .max(0.0)
                    / dpr),
            );
            geom.border = LogicalEdges::new(
                px(layout.border.left / dpr),
                px(layout.border.top / dpr),
                px(layout.border.right / dpr),
                px(layout.border.bottom / dpr),
            );
            if geom != prev_geom {
                updated += 1;
            }
            tree.set_geometry(node, geom);
            tree.clear_dirty_flag(node, DirtyFlags::LAYOUT);
            if let Some(scroll_state) = scroll.get_mut(node) {
                scroll_state.viewport = geom.local_rect.size;
                scroll_state.content = LogicalSize::new(
                    geom.content_size.width.max(geom.local_rect.size.width),
                    geom.content_size.height.max(geom.local_rect.size.height),
                );
            }
            if node_hidden {
                let mut child = tree.last_child(node);
                while let Some(c) = child {
                    stack.push((c, unrounded, phys_rect.origin, true));
                    child = tree.prev_sibling(c);
                }
            } else {
                for &hoisted_id in self.slots[idx].hoisted.iter().rev() {
                    if let Some(c) = tree.node_id_from_index(u64::from(hoisted_id) as u32)
                        && tree.is_alive(c)
                    {
                        stack.push((c, unrounded, phys_rect.origin, false));
                    }
                }
                let mut child = tree.last_child(node);
                while let Some(c) = child {
                    let is_oof = tree.layout_style(c).is_some_and(|s| {
                        s.taffy.position.is_out_of_flow() && s.taffy.display != Display::None
                    });
                    if !is_oof {
                        stack.push((c, unrounded, phys_rect.origin, false));
                    }
                    child = tree.prev_sibling(c);
                }
            }
        }
        updated
    }
}

fn layout_origin_anchor(tree: &DomTree, node: NodeId) -> Option<NodeId> {
    let pos = tree
        .layout_style(node)
        .map_or(Position::Static, |s| s.taffy.position);
    match pos {
        Position::Fixed => Some(tree.root()),
        Position::Absolute => {
            let mut cur = tree.parent(node);
            while let Some(p) = cur {
                if p == tree.root()
                    || tree
                        .layout_style(p)
                        .is_some_and(|s| s.taffy.position.is_positioned())
                {
                    return Some(p);
                }
                cur = tree.parent(p);
            }
            Some(tree.root())
        }
        _ => tree.parent(node),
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
    dpr: f32,
    cache_hits: usize,
    cache_misses: usize,
}

impl<'a, M: LeafMeasurer> TaffyAdapter<'a, M> {
    fn node_id(&self, id: TaffyNodeId) -> Option<NodeId> {
        self.tree.node_id_from_index(u64::from(id) as u32)
    }

    fn style_of(&self, id: TaffyNodeId) -> &taffy::Style<SmolStr> {
        if (self.dpr - 1.0).abs() <= 1e-4 {
            return self
                .node_id(id)
                .and_then(|n| self.tree.layout_style(n))
                .map_or(&self.default_style.taffy, |s| &s.taffy);
        }
        let idx = u64::from(id) as usize;
        self.slots
            .get(idx)
            .filter(|s| s.scaled_style_ptr != 0)
            .map_or(&self.default_style.taffy, |s| &s.scaled_style)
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
                tree.clear_hoisted_children(node_id);
                return compute_hidden_layout(tree, node_id);
            }
            let Some(dom_id) = tree.node_id(node_id) else {
                tree.clear_hoisted_children(node_id);
                return compute_hidden_layout(tree, node_id);
            };
            let display = tree.style_of(node_id).display;
            let has_children = tree.tree.child_count(dom_id) > 0;
            let kind = tree.tree.kind(dom_id).unwrap_or(crate::tree::NodeKind::Box);
            let mut output = match display {
                Display::None => {
                    tree.clear_hoisted_children(node_id);
                    compute_hidden_layout(tree, node_id)
                }
                Display::Block | Display::FlowRoot if has_children => {
                    compute_block_layout(tree, node_id, inputs, None)
                }
                Display::Flex if has_children => compute_flexbox_layout(tree, node_id, inputs),
                Display::Grid if has_children => compute_grid_layout(tree, node_id, inputs),
                _ => {
                    tree.clear_hoisted_children(node_id);
                    let style = tree.style_of(node_id).clone();
                    let dpr = tree.dpr;
                    compute_leaf_layout(
                        inputs,
                        &style,
                        |_, _| 0.0,
                        |known, avail| {
                            let is_text = matches!(kind, crate::tree::NodeKind::Text(_));
                            if (dpr - 1.0).abs() <= 1e-4 {
                                let measured = dispatch_leaf_measure(
                                    tree.measurer,
                                    dom_id,
                                    kind,
                                    known,
                                    avail,
                                );
                                if is_text {
                                    return Size {
                                        width: known.width.unwrap_or_else(|| measured.width.ceil()),
                                        height: known
                                            .height
                                            .unwrap_or_else(|| measured.height.ceil()),
                                    };
                                }
                                return measured;
                            }
                            let logical_known = Size {
                                width: known.width.map(|w| w / dpr),
                                height: known.height.map(|h| h / dpr),
                            };
                            let logical_avail = Size {
                                width: match avail.width {
                                    AvailableSpace::Definite(w) => {
                                        AvailableSpace::Definite(w / dpr)
                                    }
                                    other => other,
                                },
                                height: match avail.height {
                                    AvailableSpace::Definite(h) => {
                                        AvailableSpace::Definite(h / dpr)
                                    }
                                    other => other,
                                },
                            };
                            let measured = dispatch_leaf_measure(
                                tree.measurer,
                                dom_id,
                                kind,
                                logical_known,
                                logical_avail,
                            );
                            Size {
                                width: known.width.unwrap_or_else(|| (measured.width * dpr).ceil()),
                                height: known
                                    .height
                                    .unwrap_or_else(|| (measured.height * dpr).ceil()),
                            }
                        },
                    )
                }
            };
            if inputs.run_mode == RunMode::PerformLayout {
                compute_oof_layout(tree, node_id, &mut output);
            }
            output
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
