pub mod arena;
pub mod dirty;
pub mod hitbox;
pub mod scroll;

use std::sync::Arc;

use ahash::HashSet;
pub use arena::{NodeId, WindowId};
pub use dirty::{DirtyFlags, DirtyQueues};
pub use hitbox::{HitClip, HitTestResult, Hitbox, HitboxList};
pub use scroll::{
    FenwickExtents, MountedRow, ScrollAxes, ScrollInertia, ScrollState, ScrollStore,
    VirtualItemExtents, VirtualListState,
};
use smol_str::SmolStr;

use crate::{
    error::NodeError,
    math::{DeviceRect, LogicalEdges, LogicalPoint, LogicalRect, PhysicalRect},
    style::{InheritedPatch, InheritedStyle, LayoutStyle, VisualStyle},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextNodeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageNodeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChartNodeId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NodeKind {
    #[default]
    Box,
    Text(TextNodeId),
    Image(ImageNodeId),
    Chart(ChartNodeId),
}

impl NodeKind {
    pub const fn is_leaf(self) -> bool {
        !matches!(self, Self::Box)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutGeometry {
    pub local_rect: LogicalRect,
    pub world_rect: LogicalRect,
    pub content_size: crate::math::LogicalSize,
    pub border: LogicalEdges,
    pub physical_rect: PhysicalRect,
    pub device_rect: DeviceRect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusPolicy {
    #[default]
    None,
    PointerOnly,
    TabStop,
}

#[derive(Clone, Debug, Default)]
pub struct RareData {
    pub debug_id: Option<SmolStr>,
    pub focus_policy: FocusPolicy,
    pub is_focus_scope: bool,
    pub is_focus_trap: bool,
    pub is_roving_scope: bool,
    pub is_popup_root: bool,
    pub z_index: i32,
    pub pointer_transparent: bool,
    pub opaque_hit: bool,
    pub hidden_text_stale: bool,
    pub a11y_role: Option<accesskit::Role>,
    pub a11y_label: Option<SmolStr>,
    pub a11y_value: Option<SmolStr>,
    pub a11y_hidden: bool,
}

pub(crate) struct NodeCore {
    pub generation: u32,
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub child_count: u32,
    pub dirty: DirtyFlags,
    pub layout_style: Arc<LayoutStyle>,
    pub visual_style: Arc<VisualStyle>,
    pub inherited_patch: InheritedPatch,
    pub inherited_style: Arc<InheritedStyle>,
    pub geometry: LayoutGeometry,
    pub rare: Option<Box<RareData>>,
}

pub struct RemovedSubtree {
    pub nodes: Vec<NodeId>,
    pub texts: Vec<TextNodeId>,
    pub images: Vec<ImageNodeId>,
    pub charts: Vec<ChartNodeId>,
}

pub struct DomTree {
    window_tag: u16,
    slots: Vec<Option<NodeCore>>,
    generations: Vec<u32>,
    free: Vec<u32>,
    root: NodeId,
    live_count: usize,
    structure_version: u64,
    order_version: u64,
    pub dirty: DirtyQueues,
    hover_subscribers: HashSet<NodeId>,
}

impl DomTree {
    pub fn new(window_id: WindowId) -> Self {
        let window_tag = window_id.tag();
        let root_id = NodeId::new(0, 1, window_tag);
        let root_node = NodeCore {
            generation: 1,
            kind: NodeKind::Box,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            child_count: 0,
            dirty: DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT,
            layout_style: LayoutStyle::default_arc(),
            visual_style: VisualStyle::default_arc(),
            inherited_patch: InheritedPatch::default(),
            inherited_style: InheritedStyle::root_default(),
            geometry: LayoutGeometry::default(),
            rare: None,
        };
        let mut dirty = DirtyQueues::new();
        dirty.style_cascade.push(root_id);
        dirty.layout_roots.push(root_id);
        Self {
            window_tag,
            slots: vec![Some(root_node)],
            generations: vec![1],
            free: Vec::new(),
            root: root_id,
            live_count: 1,
            structure_version: 1,
            order_version: 1,
            dirty,
            hover_subscribers: HashSet::default(),
        }
    }

    pub const fn window_tag(&self) -> u16 {
        self.window_tag
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn live_count(&self) -> usize {
        self.live_count
    }

    pub const fn structure_version(&self) -> u64 {
        self.structure_version
    }

    pub const fn order_version(&self) -> u64 {
        self.order_version
    }

    pub fn bump_order_version(&mut self) {
        self.order_version = self.order_version.wrapping_add(1).max(1);
    }

    pub fn is_alive(&self, id: NodeId) -> bool {
        if id.window_tag() != self.window_tag {
            return false;
        }
        let idx = id.index() as usize;
        idx < self.slots.len()
            && self.generations[idx] == id.generation()
            && self.slots[idx].is_some()
    }

    pub fn validate(&self, id: NodeId) -> Result<(), NodeError> {
        if id.window_tag() != self.window_tag {
            return Err(NodeError::WindowMismatch);
        }
        let idx = id.index() as usize;
        if idx < self.slots.len()
            && self.generations[idx] == id.generation()
            && self.slots[idx].is_some()
        {
            Ok(())
        } else {
            Err(NodeError::StaleNode)
        }
    }

    pub(crate) fn slot(&self, id: NodeId) -> Option<&NodeCore> {
        if id.window_tag() != self.window_tag {
            return None;
        }
        let idx = id.index() as usize;
        let core = self.slots.get(idx)?.as_ref()?;
        (core.generation == id.generation()).then_some(core)
    }

    pub(crate) fn slot_mut(&mut self, id: NodeId) -> Option<&mut NodeCore> {
        if id.window_tag() != self.window_tag {
            return None;
        }
        let idx = id.index() as usize;
        let core = self.slots.get_mut(idx)?.as_mut()?;
        (core.generation == id.generation()).then_some(core)
    }

    pub(crate) fn node_id_from_index(&self, index: u32) -> Option<NodeId> {
        let idx = index as usize;
        let core = self.slots.get(idx)?.as_ref()?;
        Some(NodeId::new(index, core.generation, self.window_tag))
    }

    pub fn slots_len(&self) -> usize {
        self.slots.len()
    }

    pub fn create_node(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        layout_style: Arc<LayoutStyle>,
        visual_style: Arc<VisualStyle>,
    ) -> Result<NodeId, NodeError> {
        self.validate(parent)?;
        if self.slot(parent).is_some_and(|p| p.kind.is_leaf()) {
            return Err(NodeError::LeafParent);
        }
        let parent_inherited = self
            .slot(parent)
            .map(|p| Arc::clone(&p.inherited_style))
            .unwrap_or_else(InheritedStyle::root_default);
        let index = if let Some(free) = self.free.pop() {
            free
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(None);
            self.generations.push(1);
            idx
        };
        let generation = self.generations[index as usize];
        let id = NodeId::new(index, generation, self.window_tag);
        let core = NodeCore {
            generation,
            kind,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            child_count: 0,
            dirty: DirtyFlags::empty(),
            layout_style,
            visual_style,
            inherited_patch: InheritedPatch::default(),
            inherited_style: parent_inherited,
            geometry: LayoutGeometry::default(),
            rare: None,
        };
        self.slots[index as usize] = Some(core);
        self.live_count += 1;
        self.attach_child_tail(parent, id);
        let flags =
            DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y;
        self.mark_dirty(id, flags);
        if matches!(kind, NodeKind::Text(_)) {
            self.mark_dirty(id, DirtyFlags::TEXT_SHAPE | DirtyFlags::TEXT_LAYOUT);
        }
        self.structure_version = self.structure_version.wrapping_add(1).max(1);
        self.order_version = self.order_version.wrapping_add(1).max(1);
        Ok(id)
    }

    pub fn create_detached(
        &mut self,
        kind: NodeKind,
        layout_style: Arc<LayoutStyle>,
        visual_style: Arc<VisualStyle>,
    ) -> NodeId {
        let index = if let Some(free) = self.free.pop() {
            free
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(None);
            self.generations.push(1);
            idx
        };
        let generation = self.generations[index as usize];
        let id = NodeId::new(index, generation, self.window_tag);
        self.slots[index as usize] = Some(NodeCore {
            generation,
            kind,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            child_count: 0,
            dirty: DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT,
            layout_style,
            visual_style,
            inherited_patch: InheritedPatch::default(),
            inherited_style: InheritedStyle::root_default(),
            geometry: LayoutGeometry::default(),
            rare: None,
        });
        self.live_count += 1;
        id
    }

    pub fn reparent(&mut self, child: NodeId, new_parent: NodeId) -> Result<(), NodeError> {
        self.validate(child)?;
        self.validate(new_parent)?;
        if child == self.root {
            return Err(NodeError::Cycle);
        }
        if self.slot(new_parent).is_some_and(|p| p.kind.is_leaf()) {
            return Err(NodeError::LeafParent);
        }
        if child == new_parent || self.is_ancestor(child, new_parent) {
            return Err(NodeError::Cycle);
        }
        let old_parent = self.parent(child);
        if old_parent == Some(new_parent) {
            return Ok(());
        }
        self.detach_from_parent(child);
        if let Some(old_p) = old_parent {
            self.mark_dirty(
                old_p,
                DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
            );
        }
        self.attach_child_tail(new_parent, child);
        self.mark_dirty(
            child,
            DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.structure_version = self.structure_version.wrapping_add(1).max(1);
        self.order_version = self.order_version.wrapping_add(1).max(1);
        Ok(())
    }

    pub fn reparent_at(
        &mut self,
        child: NodeId,
        new_parent: NodeId,
        index: usize,
    ) -> Result<(), NodeError> {
        self.validate(child)?;
        self.validate(new_parent)?;
        if child == self.root {
            return Err(NodeError::Cycle);
        }
        if self.slot(new_parent).is_some_and(|p| p.kind.is_leaf()) {
            return Err(NodeError::LeafParent);
        }
        if child == new_parent || self.is_ancestor(child, new_parent) {
            return Err(NodeError::Cycle);
        }
        let old_parent = self.parent(child);
        self.detach_from_parent(child);
        if let Some(old_p) = old_parent {
            self.mark_dirty(
                old_p,
                DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
            );
        }
        self.attach_child_at(new_parent, child, index);
        self.mark_dirty(
            new_parent,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.mark_dirty(
            child,
            DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.structure_version = self.structure_version.wrapping_add(1).max(1);
        self.order_version = self.order_version.wrapping_add(1).max(1);
        Ok(())
    }

    fn attach_child_at(&mut self, parent: NodeId, child: NodeId, index: usize) {
        let count = self.child_count(parent);
        if index >= count {
            self.attach_child_tail(parent, child);
            return;
        }
        let Some(next_node) = self.child_at(parent, index) else {
            self.attach_child_tail(parent, child);
            return;
        };
        let prev_node = self.prev_sibling(next_node);
        if let Some(prev) = prev_node
            && let Some(prev_core) = self.slot_mut(prev)
        {
            prev_core.next_sibling = Some(child);
        }
        if let Some(next_core) = self.slot_mut(next_node) {
            next_core.prev_sibling = Some(child);
        }
        if let Some(child_core) = self.slot_mut(child) {
            child_core.parent = Some(parent);
            child_core.prev_sibling = prev_node;
            child_core.next_sibling = Some(next_node);
        }
        if let Some(parent_core) = self.slot_mut(parent) {
            if prev_node.is_none() {
                parent_core.first_child = Some(child);
            }
            parent_core.child_count += 1;
        }
    }

    pub fn detach_node(&mut self, node: NodeId) -> Result<(), NodeError> {
        self.validate(node)?;
        if node == self.root {
            return Err(NodeError::Cycle);
        }
        let old_parent = self.parent(node);
        self.detach_from_parent(node);
        if let Some(p) = old_parent {
            self.mark_dirty(p, DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y);
        }
        self.structure_version = self.structure_version.wrapping_add(1).max(1);
        self.order_version = self.order_version.wrapping_add(1).max(1);
        Ok(())
    }

    pub fn remove_subtree(&mut self, node: NodeId) -> Result<RemovedSubtree, NodeError> {
        self.validate(node)?;
        if node == self.root {
            return Err(NodeError::Cycle);
        }
        let old_parent = self.parent(node);
        self.detach_from_parent(node);
        let mut stack = vec![node];
        let mut removed = RemovedSubtree {
            nodes: Vec::new(),
            texts: Vec::new(),
            images: Vec::new(),
            charts: Vec::new(),
        };
        while let Some(current) = stack.pop() {
            let mut child = self.first_child(current);
            while let Some(c) = child {
                let next = self.next_sibling(c);
                stack.push(c);
                child = next;
            }
            let idx = current.index() as usize;
            if let Some(core) = self.slots[idx].take() {
                match core.kind {
                    NodeKind::Box => {}
                    NodeKind::Text(t) => removed.texts.push(t),
                    NodeKind::Image(i) => removed.images.push(i),
                    NodeKind::Chart(c) => removed.charts.push(c),
                }
                self.generations[idx] = self.generations[idx].wrapping_add(1).max(1);
                self.free.push(current.index());
                self.live_count -= 1;
                self.hover_subscribers.remove(&current);
                removed.nodes.push(current);
            }
        }
        if let Some(parent) = old_parent {
            self.mark_dirty(
                parent,
                DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
            );
        }
        self.structure_version = self.structure_version.wrapping_add(1).max(1);
        self.order_version = self.order_version.wrapping_add(1).max(1);
        Ok(removed)
    }

    fn detach_from_parent(&mut self, child: NodeId) {
        let Some(core) = self.slot_mut(child) else {
            return;
        };
        let parent = core.parent.take();
        let prev = core.prev_sibling.take();
        let next = core.next_sibling.take();
        if let Some(p) = prev
            && let Some(p_core) = self.slot_mut(p)
        {
            p_core.next_sibling = next;
        }
        if let Some(n) = next
            && let Some(n_core) = self.slot_mut(n)
        {
            n_core.prev_sibling = prev;
        }
        if let Some(parent_id) = parent
            && let Some(parent_core) = self.slot_mut(parent_id)
        {
            if parent_core.first_child == Some(child) {
                parent_core.first_child = next;
            }
            if parent_core.last_child == Some(child) {
                parent_core.last_child = prev;
            }
            parent_core.child_count = parent_core.child_count.saturating_sub(1);
        }
    }

    fn attach_child_tail(&mut self, parent: NodeId, child: NodeId) {
        let prev_last = self.slot(parent).and_then(|p| p.last_child);
        if let Some(prev) = prev_last
            && let Some(prev_core) = self.slot_mut(prev)
        {
            prev_core.next_sibling = Some(child);
        }
        if let Some(child_core) = self.slot_mut(child) {
            child_core.parent = Some(parent);
            child_core.prev_sibling = prev_last;
            child_core.next_sibling = None;
        }
        if let Some(parent_core) = self.slot_mut(parent) {
            if parent_core.first_child.is_none() {
                parent_core.first_child = Some(child);
            }
            parent_core.last_child = Some(child);
            parent_core.child_count += 1;
        }
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.slot(id)?.parent
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.slot(id)?.first_child
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.slot(id)?.last_child
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.slot(id)?.next_sibling
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.slot(id)?.prev_sibling
    }

    pub fn child_count(&self, id: NodeId) -> usize {
        self.slot(id).map_or(0, |c| c.child_count as usize)
    }

    pub fn child_at(&self, parent: NodeId, index: usize) -> Option<NodeId> {
        let mut cursor = self.first_child(parent);
        let mut i = 0;
        while let Some(id) = cursor {
            if i == index {
                return Some(id);
            }
            i += 1;
            cursor = self.next_sibling(id);
        }
        None
    }

    pub fn children(&self, parent: NodeId) -> ChildIter<'_> {
        ChildIter {
            tree: self,
            current: self.first_child(parent),
        }
    }

    pub fn is_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cursor = self.parent(node);
        while let Some(cur) = cursor {
            if cur == ancestor {
                return true;
            }
            cursor = self.parent(cur);
        }
        false
    }

    pub fn is_same_or_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        ancestor == node || self.is_ancestor(ancestor, node)
    }

    pub fn kind(&self, id: NodeId) -> Option<NodeKind> {
        self.slot(id).map(|c| c.kind)
    }

    pub fn is_text(&self, id: NodeId) -> bool {
        matches!(self.kind(id), Some(NodeKind::Text(_)))
    }

    pub fn layout_style(&self, id: NodeId) -> Option<&Arc<LayoutStyle>> {
        self.slot(id).map(|c| &c.layout_style)
    }

    pub fn visual_style(&self, id: NodeId) -> Option<&Arc<VisualStyle>> {
        self.slot(id).map(|c| &c.visual_style)
    }

    pub fn inherited_style(&self, id: NodeId) -> Option<&Arc<InheritedStyle>> {
        self.slot(id).map(|c| &c.inherited_style)
    }

    pub fn geometry(&self, id: NodeId) -> Option<LayoutGeometry> {
        self.slot(id).map(|c| c.geometry)
    }

    pub fn set_geometry(&mut self, id: NodeId, geom: LayoutGeometry) {
        if let Some(core) = self.slot_mut(id) {
            core.geometry = geom;
        }
    }

    pub fn set_layout_style(
        &mut self,
        id: NodeId,
        style: Arc<LayoutStyle>,
    ) -> Result<bool, NodeError> {
        self.validate(id)?;
        let (changed, needs_parent_bubble) = {
            let Some(core) = self.slot(id) else {
                return Err(NodeError::StaleNode);
            };
            if Arc::ptr_eq(&core.layout_style, &style) || *core.layout_style == *style {
                return Ok(false);
            }
            let old_boundary = core.layout_style.is_relayout_boundary();
            let new_boundary = style.is_relayout_boundary();
            let old_t = &core.layout_style.taffy;
            let new_t = &style.taffy;
            let parent_affected = !old_boundary
                || !new_boundary
                || old_t.display != new_t.display
                || old_t.position != new_t.position
                || old_t.size != new_t.size
                || old_t.min_size != new_t.min_size
                || old_t.max_size != new_t.max_size
                || old_t.inset != new_t.inset
                || old_t.margin != new_t.margin
                || old_t.flex_grow != new_t.flex_grow
                || old_t.flex_shrink != new_t.flex_shrink
                || old_t.flex_basis != new_t.flex_basis
                || old_t.align_self != new_t.align_self;
            (true, parent_affected)
        };
        if changed {
            if needs_parent_bubble && let Some(parent) = self.parent(id) {
                self.mark_dirty(parent, DirtyFlags::LAYOUT);
            }
            if let Some(core) = self.slot_mut(id) {
                core.layout_style = style;
            }
            self.mark_dirty(id, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
        Ok(changed)
    }

    pub(crate) fn set_layout_inset_silent(
        &mut self,
        id: NodeId,
        origin: crate::math::LogicalPoint,
    ) {
        if let Some(core) = self.slot_mut(id) {
            let target_left = taffy::style::LengthPercentageAuto::length(origin.x.value());
            let target_top = taffy::style::LengthPercentageAuto::length(origin.y.value());
            let auto = taffy::style::LengthPercentageAuto::auto();
            let cur = &core.layout_style.taffy.inset;
            if cur.left == target_left
                && cur.top == target_top
                && cur.right == auto
                && cur.bottom == auto
            {
                return;
            }
            let mut next = (*core.layout_style).clone();
            next.taffy.inset.left = target_left;
            next.taffy.inset.top = target_top;
            next.taffy.inset.right = auto;
            next.taffy.inset.bottom = auto;
            core.layout_style = Arc::new(next);
        }
    }

    pub fn set_visual_style(
        &mut self,
        id: NodeId,
        style: Arc<VisualStyle>,
    ) -> Result<bool, NodeError> {
        self.validate(id)?;
        let Some(core) = self.slot_mut(id) else {
            return Err(NodeError::StaleNode);
        };
        if Arc::ptr_eq(&core.visual_style, &style) || *core.visual_style == *style {
            return Ok(false);
        }
        core.visual_style = style;
        self.mark_dirty(id, DirtyFlags::PAINT);
        Ok(true)
    }

    pub fn set_inherited_patch(
        &mut self,
        id: NodeId,
        patch: InheritedPatch,
    ) -> Result<bool, NodeError> {
        self.validate(id)?;
        let Some(core) = self.slot_mut(id) else {
            return Err(NodeError::StaleNode);
        };
        if core.inherited_patch == patch {
            return Ok(false);
        }
        core.inherited_patch = patch;
        self.mark_dirty(
            id,
            DirtyFlags::STYLE_CASCADE | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(true)
    }

    pub fn rare(&self, id: NodeId) -> Option<&RareData> {
        self.slot(id)?.rare.as_deref()
    }

    pub fn rare_mut(&mut self, id: NodeId) -> Result<&mut RareData, NodeError> {
        self.validate(id)?;
        let core = self.slot_mut(id).ok_or(NodeError::StaleNode)?;
        Ok(core
            .rare
            .get_or_insert_with(|| Box::new(RareData::default())))
    }

    pub fn set_debug_id(&mut self, id: NodeId, name: impl Into<SmolStr>) -> Result<(), NodeError> {
        self.rare_mut(id)?.debug_id = Some(name.into());
        Ok(())
    }

    pub fn debug_id(&self, id: NodeId) -> Option<&str> {
        self.rare(id)?.debug_id.as_deref()
    }

    pub fn register_hover_subscriber(&mut self, id: NodeId) -> Result<(), NodeError> {
        self.validate(id)?;
        self.hover_subscribers.insert(id);
        Ok(())
    }

    pub fn is_hover_subscriber(&self, id: NodeId) -> bool {
        self.hover_subscribers.contains(&id)
    }

    pub fn mark_dirty(&mut self, id: NodeId, flags: DirtyFlags) {
        let Some(core) = self.slot_mut(id) else {
            return;
        };
        let added = flags - core.dirty;
        core.dirty |= flags;
        if added.contains(DirtyFlags::STYLE_CASCADE) {
            self.dirty.style_cascade.push(id);
        }
        if added.contains(DirtyFlags::TEXT_SHAPE) {
            self.dirty.text_shape.push(id);
        }
        if added.contains(DirtyFlags::TEXT_LAYOUT) {
            self.dirty.text_layout.push(id);
        }
        if added.contains(DirtyFlags::A11Y) {
            self.dirty.a11y.push(id);
        }
        if flags.contains(DirtyFlags::PAINT) || flags.contains(DirtyFlags::TRANSFORM) {
            self.dirty.paint_dirty = true;
        }
        if flags.contains(DirtyFlags::LAYOUT) {
            self.dirty.layout_dirty = true;
            if !self.dirty.layout_roots.contains(&id) {
                self.dirty.layout_roots.push(id);
            }
        }
    }

    pub fn find_relayout_boundary(&self, node: NodeId) -> NodeId {
        let mut cursor = node;
        loop {
            if cursor == self.root {
                return self.root;
            }
            if let Some(core) = self.slot(cursor)
                && core.layout_style.is_relayout_boundary()
            {
                return cursor;
            }
            match self.parent(cursor) {
                Some(p) => cursor = p,
                None => return cursor,
            }
        }
    }

    pub fn clear_dirty_flag(&mut self, id: NodeId, flags: DirtyFlags) {
        if let Some(core) = self.slot_mut(id) {
            core.dirty.remove(flags);
        }
    }

    pub fn dirty_flags(&self, id: NodeId) -> DirtyFlags {
        self.slot(id).map_or(DirtyFlags::empty(), |c| c.dirty)
    }

    pub fn take_style_cascade_dirty(&mut self) -> Vec<NodeId> {
        let items = std::mem::take(&mut self.dirty.style_cascade);
        for &id in &items {
            self.clear_dirty_flag(id, DirtyFlags::STYLE_CASCADE);
        }
        items
    }

    pub fn take_text_shape_dirty(&mut self) -> Vec<NodeId> {
        let items = std::mem::take(&mut self.dirty.text_shape);
        for &id in &items {
            self.clear_dirty_flag(id, DirtyFlags::TEXT_SHAPE);
        }
        items
    }

    pub fn take_text_layout_dirty(&mut self) -> Vec<NodeId> {
        let items = std::mem::take(&mut self.dirty.text_layout);
        for &id in &items {
            self.clear_dirty_flag(id, DirtyFlags::TEXT_LAYOUT);
        }
        items
    }

    pub fn take_a11y_dirty(&mut self) -> Vec<NodeId> {
        let items = std::mem::take(&mut self.dirty.a11y);
        for &id in &items {
            self.clear_dirty_flag(id, DirtyFlags::A11Y);
        }
        items
    }

    pub(crate) fn cascade_inputs(
        &self,
        id: NodeId,
    ) -> Option<(Arc<InheritedStyle>, InheritedPatch, bool)> {
        let core = self.slot(id)?;
        let stale = core.rare.as_deref().is_some_and(|r| r.hidden_text_stale);
        Some((
            Arc::clone(&core.inherited_style),
            core.inherited_patch.clone(),
            stale,
        ))
    }

    pub(crate) fn commit_inherited_style(&mut self, id: NodeId, next: Arc<InheritedStyle>) {
        if let Some(core) = self.slot_mut(id) {
            core.inherited_style = next;
        }
    }

    pub(crate) fn set_hidden_text_stale(&mut self, id: NodeId, stale: bool) {
        if stale {
            let _ = self.rare_mut(id).map(|r| r.hidden_text_stale = true);
        } else if let Some(core) = self.slot_mut(id)
            && let Some(rare) = core.rare.as_deref_mut()
        {
            rare.hidden_text_stale = false;
        }
    }

    pub fn node_world_origin_with_scroll(&self, id: NodeId, scroll: &ScrollStore) -> LogicalPoint {
        let Some(geom) = self.geometry(id) else {
            return LogicalPoint::ZERO;
        };
        let mut offset = LogicalPoint::ZERO;
        let mut cursor = self.parent(id);
        while let Some(p) = cursor {
            offset += scroll.offset(p);
            cursor = self.parent(p);
        }
        geom.world_rect.origin - offset
    }
}

pub struct ChildIter<'a> {
    tree: &'a DomTree,
    current: Option<NodeId>,
}

impl Iterator for ChildIter<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<Self::Item> {
        let id = self.current?;
        self.current = self.tree.next_sibling(id);
        Some(id)
    }
}
