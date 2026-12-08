use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    HitFocusSkip, LayoutBox, Node, NodeAux, NodeCold, NodeKind, NodeKindTag, NodeSlot, NodeSpec,
    NodeTree, StyleRef,
    children::{ChildRange, ChildrenArena},
    layout::LayoutStats,
};
use crate::{
    error::EngineError,
    event::{Action, ActionHandler},
    focus::{
        behavior::{FocusBehavior, FocusDelegate},
        scope::{FocusScopeSpec, ScopeSlot, ScopeState},
    },
    interaction::NodeInteraction,
    layout::{LayoutOverride, MeasureFn},
    math::{LogicalPoint, LogicalRect},
    node::{
        dependency::ReadCtx,
        dirty::DirtyFlags,
        id::{Arena, NodeId},
        signal::SignalId,
    },
    paint::style::{PaintSpec, Style, StylePatch},
    text_edit::EditableText,
};

pub(crate) fn new() -> NodeTree {
    let mut root_style = Style::default();
    root_style.size_percent(1.0, 1.0);
    let mut arena: Arena<Node> = Arena::new();
    let root = arena.insert_with(|_| Node {
        parent: NodeSlot::NONE,
        children: ChildRange::default(),
        kind: NodeKindTag::Box,
        dirty: DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        paint_cache: false,
        effect_intent: false,
        cleanup_queued: true,
        laid_out_epoch: 0,
        layout: LayoutBox::default(),
        local: LogicalRect::default(),
        cold: Some(Box::new(NodeCold {
            style: StyleRef::new(root_style),
            ..NodeCold::default()
        })),
    });
    let mut dirty = super::dirty::DirtyState::new();
    dirty.layout.insert(root);
    dirty.paint.insert(root);
    dirty.a11y.insert(root);
    dirty.damage_cleanup.push(root);
    NodeTree {
        arena,
        root,
        render_slots: vec![crate::paint::scene::RenderSlot::default()],
        chunks: crate::paint::scene::ChunkStore::new(),
        chains: crate::render::chain::ChainStore::new(),
        child_arena: ChildrenArena::new(),
        window: None,
        hit_test_skips: std::cell::Cell::new(0),
        layout_cache: vec![taffy::Cache::default()],
        layout_styles: vec![None],
        layout_scale: crate::math::DevicePixelRatio::ONE,
        text_slots: vec![None],
        editable_slots: vec![None],
        debug_ids: vec![None],
        painted_extents: vec![None],
        paint_traits: vec![super::PaintTraits::default()],
        layer_upgrades: SmallVec::new(),
        #[cfg(feature = "test-support")]
        popup_scale_baking: false,
        paint_scales: vec![(1.0, LogicalPoint::ZERO)],
        chunk_origins: vec![None],
        popup_pointer_transparent: vec![false],
        subtree_bounds: vec![LogicalRect::default()],
        a11y_slots: vec![None],
        images_need_refresh: false,
        image_nodes: Vec::new(),
        canvas_nodes: Vec::new(),
        text_nodes: Vec::new(),
        dirty,
        interaction_subscribers: ahash::HashMap::default(),
        interaction_subscription: vec![crate::interaction::InteractionSubscription::EMPTY],
        scroll_containers: Vec::new(),
        virtual_containers: Vec::new(),
        virtual_keys: ahash::HashMap::default(),
        #[cfg(any(test, feature = "test-support"))]
        virtual_rewindow_calls: 0,
        text_dirty: crate::node::tree::content::TextDirtyQueue::new(),
        text_layout_dirty: crate::node::tree::content::TextDirtyQueue::new(),
        text_edit_ranges: ahash::HashMap::default(),
        removed_chunks: Vec::new(),
        hoisted: ahash::HashMap::default(),
        layout_epoch: 0,
        layout_stats: LayoutStats::default(),
        invalid_measure: None,
        geometry_damage_escalation: false,
        geometry_transforms: ahash::HashMap::default(),
        geometry_chunks: ahash::HashMap::default(),
        geometry_bindings: ahash::HashMap::default(),
        paint: super::paint::PaintState::new(),
        scroll_slot_of: vec![0],
        color_patch_slots: vec![super::ColorPatchSlot::NONE],
        structure_epoch: 0,
        scroll_reg_epoch: 0,
        layers: crate::render::layer::LayerTable::default(),
        retired_scopes: SmallVec::new(),
        a11y_focus: None,
        popup_root: None,
        style: super::style::StyleState::new(),
        #[cfg(feature = "test-support")]
        scanned: std::cell::RefCell::new(ahash::HashSet::default()),
    }
}

pub(crate) fn root(tree: &NodeTree) -> NodeId {
    tree.root
}

pub(crate) fn bind_window(tree: &mut NodeTree, window: crate::window::WindowId) {
    debug_assert!(
        tree.window.is_none(),
        "窗口只能绑定一次（NodeTree::bind_window）"
    );
    debug_assert_eq!(
        tree.arena.len(),
        1,
        "窗口必须在挂载任何子节点之前绑定（只有根节点存在）"
    );
    tree.arena.set_scope(window.to_bits());
    let root = tree.root.with_window_tag(window.to_bits());
    tree.root = root;
    tree.window = Some(window);
    for set in [
        &mut tree.dirty.layout,
        &mut tree.dirty.paint,
        &mut tree.dirty.a11y,
    ] {
        set.clear();
        set.insert(root);
    }
    tree.dirty.damage_cleanup.clear();
    tree.dirty.damage_cleanup.push(root);
}

pub(crate) fn get(tree: &NodeTree, node: NodeId) -> Result<&Node, EngineError> {
    tree.arena.get(node).ok_or(EngineError::StaleNode { node })
}

pub(crate) fn len(tree: &NodeTree) -> usize {
    tree.arena.len()
}

pub(crate) fn insert_child(
    tree: &mut NodeTree,
    parent: NodeId,
    spec: NodeSpec,
) -> Result<NodeId, EngineError> {
    tree.get(parent)?;
    let id = insert_prepared(tree, parent, spec);
    if let Some(editable) = tree.editable(id)
        && let Err(detail) = editable.spec().validate()
    {
        let _ = remove(tree, id);
        return Err(EngineError::TextEditSpecInvalid { node: id, detail });
    }
    Ok(id)
}

pub(crate) fn install_popup_root(tree: &mut NodeTree) -> NodeId {
    let parent = tree.root;
    let spec = NodeSpec::new(NodeKind::Box, Some(super::popup_root_style()), None)
        .with_hit_focus_skip(HitFocusSkip::Container)
        .with_debug_id("popup-root");
    let id = insert_prepared(tree, parent, spec);
    pin_tail_child(tree, id);
    tree.popup_root = Some(id);
    id
}

fn insert_prepared(tree: &mut NodeTree, parent: NodeId, spec: NodeSpec) -> NodeId {
    let NodeSpec {
        kind,
        style,
        bind_style,
        measure,
        hit_shape,
        layout_override,
        bind_text,
        bind_canvas,
        editable,
        paint,
        debug_id,
        action,
        secondary,
        drag,
        handlers,
        a11y,
        bind_a11y,
        focus,
        focus_scope,
        hit_focus_skip,
    } = spec;
    let bound =
        bind_style.is_some() || bind_text.is_some() || bind_a11y.is_some() || bind_canvas.is_some();
    let interaction = (action.is_some()
        || secondary.is_some()
        || drag.is_some()
        || !handlers.is_empty()
        || focus_scope.is_some()
        || hit_focus_skip != HitFocusSkip::None)
        .then(|| {
            let mut slot = NodeInteraction::new();
            slot.action = action;
            slot.secondary = secondary;
            slot.drag = drag;
            slot.handlers = handlers;
            slot.scope = focus_scope.map(|spec| ScopeState {
                spec,
                slot: ScopeSlot::default(),
            });
            slot.hit_focus_skip = hit_focus_skip;
            Box::new(slot)
        });
    let style = style.map_or(StyleRef::Default, StyleRef::new);
    let layout_style = {
        let source = style.get().inner();
        let aligned = crate::layout::quantize::layout_style(source, tree.layout_scale);
        (aligned != *source).then(|| Box::new(aligned))
    };
    let aux = (bind_style.is_some()
        || measure.is_some()
        || hit_shape.is_some()
        || layout_override.is_some()
        || focus != FocusBehavior::Never
        || paint.is_some()
        || bind_text.is_some()
        || bind_canvas.is_some()
        || interaction.is_some())
    .then(|| {
        Box::new(NodeAux {
            bind_style,
            measure,
            hit_shape: hit_shape.map(Box::new),
            layout_override,
            focus,
            paint,
            text_bind: bind_text,
            canvas_bind: bind_canvas,
            interaction,
            ..NodeAux::default()
        })
    });
    let kind_tag = NodeKindTag::of(&kind);
    let cold = if kind_tag == NodeKindTag::Box && style.is_default() && aux.is_none() {
        None
    } else {
        Some(Box::new(NodeCold {
            kind,
            style,
            aux,
            ..NodeCold::default()
        }))
    };
    let id = tree.arena.insert_with(move |_| Node {
        parent: NodeSlot::NONE,
        children: ChildRange::default(),
        kind: kind_tag,
        dirty: DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        paint_cache: false,
        effect_intent: false,
        cleanup_queued: true,
        laid_out_epoch: 0,
        layout: LayoutBox::default(),
        local: LogicalRect::default(),
        cold,
    });
    if kind_tag.is_image() {
        tree.images_need_refresh = true;
        tree.image_nodes.push(id);
    }
    if kind_tag.is_canvas() {
        tree.canvas_nodes.push(id);
    }
    if kind_tag.is_text() {
        tree.text_nodes.push(id);
    }
    let index = id.index() as usize;
    grow_slot_tables(tree, index);
    reset_slot_tables(tree, index);
    tree.layout_styles[index] = layout_style;
    tree.editable_slots[index] = editable.map(|spec| Box::new(EditableText::new(spec)));
    if kind_tag.is_text() {
        tree.mark_text_dirty(id);
    }
    if bound {
        tree.style.bound_nodes += 1;
        let _ = tree.touch(id, DirtyFlags::BIND);
    }
    tree.debug_ids[index] = debug_id;
    tree.a11y_slots[index] = (a11y.is_some() || bind_a11y.is_some())
        .then(|| Box::new(crate::a11y::tree::NodeA11y::new(a11y, bind_a11y)));
    if tree.editable(id).is_some() {
        crate::text_edit::sync_a11y_patch(tree, id);
    }
    tree.dirty.layout.insert(id);
    tree.dirty.paint.insert(id);
    tree.dirty.a11y.insert(id);
    tree.dirty.damage_cleanup.push(id);
    tree.hoisted.remove(&id);
    if let Some(node) = tree.arena.get_mut(id) {
        node.parent = NodeSlot::from_index(parent.index());
    }
    let position = child_insert_position(tree, parent);
    tree.insert_child_at(parent, position, id);
    tree.order_initialize_new_node(id, parent, position);
    match tree.arena.get(id).map(Node::kind) {
        Some(NodeKind::Geometry(geometry)) => tree.bind_geometry_node(*geometry, id),
        Some(NodeKind::Canvas(canvas)) => {
            for geometry in super::content::canvas_geometry_ids(canvas) {
                tree.bind_geometry_node(geometry, id);
            }
        }
        _ => {}
    }
    tree.mark_structure(parent);
    id
}

fn grow_slot_tables(tree: &mut NodeTree, index: usize) {
    let len = index + 1;
    if tree.text_slots.len() < len {
        tree.text_slots.resize_with(len, || None);
    }
    if tree.editable_slots.len() < len {
        tree.editable_slots.resize_with(len, || None);
    }
    if tree.debug_ids.len() < len {
        tree.debug_ids.resize_with(len, || None);
    }
    if tree.painted_extents.len() < len {
        tree.painted_extents.resize_with(len, || None);
    }
    if tree.chunk_origins.len() < len {
        tree.chunk_origins.resize_with(len, || None);
    }
    if tree.layout_styles.len() < len {
        tree.layout_styles.resize_with(len, || None);
    }
    if tree.paint_traits.len() < len {
        tree.paint_traits
            .resize_with(len, super::PaintTraits::default);
    }
    if tree.subtree_bounds.len() < len {
        tree.subtree_bounds.resize_with(len, LogicalRect::default);
    }
    if tree.a11y_slots.len() < len {
        tree.a11y_slots.resize_with(len, || None);
    }
    if tree.interaction_subscription.len() < len {
        tree.interaction_subscription
            .resize(len, crate::interaction::InteractionSubscription::EMPTY);
    }
    if tree.scroll_slot_of.len() < len {
        tree.scroll_slot_of.resize(len, 0);
    }
    if tree.color_patch_slots.len() < len {
        tree.color_patch_slots
            .resize(len, super::ColorPatchSlot::NONE);
    }
    if tree.render_slots.len() < len {
        tree.render_slots
            .resize_with(len, crate::paint::scene::RenderSlot::default);
    }
    if tree.style.computed.len() < len {
        tree.style.computed.resize_with(len, || None);
    }
    if tree.style.resolved_epoch.len() < len {
        tree.style.resolved_epoch.resize(len, 0);
    }
    if tree.style.value_masks.len() < len {
        tree.style.value_masks.resize(len, 0);
    }
    if tree.style.subtree_override_counts.len() < len {
        tree.style
            .subtree_override_counts
            .resize(len, super::style::SubtreeOverrideCounts::default());
    }
}

fn reset_slot_tables(tree: &mut NodeTree, index: usize) {
    super::subscribers::clear_at(tree, index);
    let released_scale = super::paint_traits::take_layer_scale(tree, index);
    if let Some(scale) = released_scale {
        tree.chains.release_translate_at(scale.transform.index());
    }
    super::paint_traits::reset_at(tree, index);
    if let Some(slot) = tree.text_slots.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.editable_slots.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.debug_ids.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.painted_extents.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.paint_scales.get_mut(index) {
        *slot = (1.0, LogicalPoint::ZERO);
    }
    if let Some(slot) = tree.chunk_origins.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.layout_styles.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.popup_pointer_transparent.get_mut(index) {
        *slot = false;
    }
    if let Some(slot) = tree.subtree_bounds.get_mut(index) {
        *slot = LogicalRect::default();
    }
    if let Some(slot) = tree.a11y_slots.get_mut(index) {
        *slot = None;
    }
    if let Some(slot) = tree.scroll_slot_of.get_mut(index) {
        *slot = 0;
    }
    if let Some(slot) = tree.color_patch_slots.get_mut(index) {
        *slot = super::ColorPatchSlot::NONE;
    }
    if let Some(slot) = tree.render_slots.get_mut(index) {
        let chain = slot.chain;
        slot.reset();
        tree.chains.release_chain(chain);
    }
    if let Some(slot) = tree.style.computed.get_mut(index) {
        *slot = None;
    }
    if let Some(epoch) = tree.style.resolved_epoch.get_mut(index) {
        *epoch = 0;
    }
    if let Some(mask) = tree.style.value_masks.get_mut(index) {
        *mask = 0;
    }
    if let Some(counts) = tree.style.subtree_override_counts.get_mut(index) {
        *counts = super::style::SubtreeOverrideCounts::default();
    }
    if let Some(mark) = tree.style.write_marks.get_mut(index) {
        *mark = 0;
    }
    if let Some(cache) = tree.layout_cache.get_mut(index)
        && !cache.is_empty()
    {
        *cache = taffy::Cache::default();
    }
}

pub(crate) fn append_child(
    tree: &mut NodeTree,
    parent: NodeId,
    child: NodeId,
) -> Result<(), EngineError> {
    tree.get(parent)?;
    tree.get(child)?;
    if parent == child || tree.is_ancestor(child, parent) {
        debug_assert!(
            false,
            "structural cycle: cannot append an ancestor as a child"
        );
        return Ok(());
    }

    let mut moved: Option<SmallVec<[crate::paint::scene::ChunkId; 8]>> = None;
    if let Some(old_parent) = tree.parent(child) {
        let overrides = super::style::subtree_override_total(tree, child);
        super::style::detach_subtree_overrides(tree, old_parent, overrides);
        moved = detach_with_order(tree, old_parent, child);
        tree.mark_structure(old_parent);
        tree.mark_subtree_paint(child);
        tree.style_structure_changed();
    }

    if let Some(node) = tree.arena.get_mut(child) {
        node.parent = NodeSlot::from_index(parent.index());
    }
    let position = child_insert_position(tree, parent);
    tree.insert_child_at(parent, position, child);
    attach_with_order(tree, parent, child, position, moved.as_deref());
    let overrides = super::style::subtree_override_total(tree, child);
    super::style::attach_subtree_overrides(tree, parent, overrides);
    if !tree.scroll_containers.is_empty()
        && tree
            .scroll_containers
            .iter()
            .any(|container| *container == child || tree.is_ancestor(child, *container))
    {
        tree.scroll_reg_epoch = tree.scroll_reg_epoch.wrapping_add(1);
    }
    tree.mark_structure(parent);
    tree.mark_text_dirty_subtree(child);
    Ok(())
}

fn detach_with_order(
    tree: &mut NodeTree,
    parent: NodeId,
    child: NodeId,
) -> Option<SmallVec<[crate::paint::scene::ChunkId; 8]>> {
    let count = tree
        .render_slots
        .get(child.index() as usize)
        .map_or(0, |slot| slot.subtree_chunks);
    if count > 0
        && let Some(index) = child_index(tree, parent, child)
    {
        let chunks = tree.order_subtree_chunks(child);
        tree.order_remove_subtree(child, parent, index);
        tree.adjust_subtree_chunks(parent, -i64::from(count));
        let _ = tree.detach_child(parent, child);
        return Some(chunks);
    }
    let _ = tree.detach_child(parent, child);
    None
}

fn attach_with_order(
    tree: &mut NodeTree,
    parent: NodeId,
    child: NodeId,
    position: usize,
    chunks: Option<&[crate::paint::scene::ChunkId]>,
) {
    match chunks {
        Some(chunks) => {
            let count = u32::try_from(chunks.len()).unwrap_or(u32::MAX);
            tree.order_insert_subtree(child, parent, position, chunks);
            tree.adjust_subtree_chunks(parent, i64::from(count));
        }
        None => tree.order_initialize_new_node(child, parent, position),
    }
}

fn child_index(tree: &NodeTree, parent: NodeId, child: NodeId) -> Option<usize> {
    let slot = NodeSlot::from(child);
    tree.children(parent)
        .iter()
        .position(|candidate| *candidate == slot)
}

fn child_insert_position(tree: &NodeTree, parent: NodeId) -> usize {
    let count = tree.child_count(parent);
    if parent != tree.root() || tree.paint.tail.is_empty() {
        return count;
    }
    let mut position = count;
    while position > 0
        && tree
            .child_at(parent, position - 1)
            .is_some_and(|child| tree.paint.tail.contains(&child))
    {
        position -= 1;
    }
    position
}

pub(crate) fn pin_tail_child(tree: &mut NodeTree, node: NodeId) {
    debug_assert!(
        tree.parent(node) == Some(tree.root),
        "only root children can be pinned to the paint tail"
    );
    if !tree.paint.tail.contains(&node) {
        tree.paint.tail.push(node);
    }
    let moved = detach_with_order(tree, tree.root, node);
    tree.push_child(tree.root, node);
    let position = tree.child_count(tree.root).saturating_sub(1);
    attach_with_order(tree, tree.root, node, position, moved.as_deref());
    tree.mark_structure(tree.root);
    tree.mark_order_dirty();
    tree.mark_a11y(tree.root);
    let _ = tree.mark_paint_without_damage(tree.root);
}

pub(crate) fn reorder_children(
    tree: &mut NodeTree,
    parent: NodeId,
    order: &[NodeId],
) -> Result<(), EngineError> {
    tree.get(parent)?;
    let invalid = || EngineError::NodeSpecInvalid {
        parent,
        detail: SmolStr::new_static(
            "reorder_children requires a full permutation of the parent's children",
        ),
    };
    if order.len() != tree.child_count(parent) || !valid_permutation(tree, parent, order) {
        return Err(invalid());
    }
    let current: Vec<NodeId> = tree.children_ids(parent).collect();
    if current == order {
        return Ok(());
    }
    let mut damage = LogicalRect::default();
    let mut nodes: Vec<NodeId> = Vec::with_capacity(current.len());
    for child in &current {
        damage = damage.union(tree.subtree_bounds(*child));
        nodes.clear();
        tree.for_each_subtree(*child, |node| nodes.push(node));
        for node in &nodes {
            if let Some(extent) = tree.painted_extent(*node) {
                damage = damage.union(extent.layout_bounds());
            }
        }
    }
    if let Some(node) = tree.arena.get_mut(parent) {
        node.set_damage(node.damage().union(damage));
    }
    tree.replace_children(parent, order);
    tree.order_rebuild_subtree(parent);
    if order.iter().any(|child| !tree.is_out_of_flow_node(*child)) {
        tree.invalidate_layout(parent);
    }
    tree.mark_order_dirty();
    mark_order_a11y(tree, parent);
    let _ = tree.mark_paint_without_damage(parent);
    Ok(())
}

fn valid_permutation(tree: &mut NodeTree, parent: NodeId, order: &[NodeId]) -> bool {
    let NodeTree {
        arena,
        child_arena,
        paint,
        ..
    } = tree;
    let super::paint::PaintState {
        permutation_marks,
        permutation_epoch,
        ..
    } = paint;
    *permutation_epoch = permutation_epoch.wrapping_add(1);
    if *permutation_epoch == 0 {
        permutation_marks.fill(0);
        *permutation_epoch = 1;
    }
    let epoch = *permutation_epoch;
    let Some(target) = arena.get_at(parent.index()) else {
        return false;
    };
    for slot in child_arena.slice(target.children) {
        let index = slot.index() as usize;
        if permutation_marks.len() <= index {
            permutation_marks.resize(index + 1, 0);
        }
        permutation_marks[index] = epoch;
    }
    for child in order {
        let index = child.index() as usize;
        if permutation_marks.get(index).copied() != Some(epoch) {
            return false;
        }
        if arena.key_at(child.index()) != Some(*child) {
            return false;
        }
        permutation_marks[index] = 0;
    }
    true
}

fn mark_order_a11y(tree: &mut NodeTree, parent: NodeId) {
    tree.mark_a11y(parent);
    if tree.hit_focus_skip(parent) != HitFocusSkip::Container {
        return;
    }
    let mut cursor = tree.parent(parent);
    while let Some(current) = cursor {
        tree.mark_a11y(current);
        if tree.hit_focus_skip(current) != HitFocusSkip::Container {
            return;
        }
        cursor = tree.parent(current);
    }
}

pub(crate) fn remove(
    tree: &mut NodeTree,
    node: NodeId,
) -> Result<
    Vec<(
        NodeId,
        crate::node::dependency::BindChannel,
        SmallVec<[SignalId; 8]>,
    )>,
    EngineError,
> {
    if node == tree.root {
        return Err(EngineError::StaleNode { node });
    }
    let Some(parent) = tree.parent(node) else {
        return Err(EngineError::StaleNode { node });
    };
    if let Some(index) = child_index(tree, parent, node) {
        let count = tree
            .render_slots
            .get(node.index() as usize)
            .map_or(0, |slot| slot.subtree_chunks);
        tree.order_remove_subtree(node, parent, index);
        if count > 0 {
            tree.adjust_subtree_chunks(parent, -i64::from(count));
        }
    }
    tree.detach_child(parent, node);
    let override_total = super::style::subtree_override_total(tree, node);
    super::style::detach_subtree_overrides(tree, parent, override_total);
    let parent_own = tree
        .scroll_slot(parent)
        .map_or(LogicalPoint::ZERO, |slot| slot.offset);
    let mut block: Vec<NodeId> = Vec::with_capacity(16);
    let mut scroll_extras: Vec<LogicalPoint> = Vec::with_capacity(16);
    let mut stack: SmallVec<[(NodeId, LogicalPoint); 16]> = SmallVec::new();
    stack.push((node, parent_own));
    while let Some((current, extra)) = stack.pop() {
        block.push(current);
        scroll_extras.push(extra);
        #[cfg(feature = "test-support")]
        tree.note_scanned(current);
        if tree.arena.get(current).is_some() {
            let child_extra = extra
                + tree
                    .scroll_slot(current)
                    .map_or(LogicalPoint::ZERO, |slot| slot.offset);
            for child in tree.children_ids(current).rev() {
                stack.push((child, child_extra));
            }
        }
    }
    let removed: ahash::HashSet<NodeId> = block.iter().copied().collect();
    if block.iter().any(|id| {
        tree.arena
            .get(*id)
            .is_some_and(|target| target.kind_tag().is_geometry())
    }) {
        tree.geometry_damage_escalation = true;
    }
    if removed.iter().any(|id| {
        tree.scroll_containers
            .iter()
            .any(|container| container == id)
    }) {
        tree.scroll_reg_epoch = tree.scroll_reg_epoch.wrapping_add(1);
    }
    let mut subtree_damage = LogicalRect::default();
    for (id, extra) in block.iter().zip(&scroll_extras) {
        if let Some(target) = tree.arena.get(*id) {
            let painted = tree
                .painted_extent(*id)
                .map_or_else(LogicalRect::default, |extent| extent.layout_bounds());
            let paint = target.damage().union(target.layout.bounds).union(painted);
            subtree_damage =
                subtree_damage.union(paint.translate(LogicalPoint::new(-extra.x, -extra.y)));
            let chunk_count = tree
                .render_slots
                .get(id.index() as usize)
                .map_or(0, |slot| usize::from(slot.own_chunks));
            if chunk_count > 0 {
                let _ = tree.release_node_chunks(*id);
            }
        }
    }
    if let Some(p) = tree.arena.get_mut(parent) {
        p.set_damage(p.damage().union(subtree_damage));
    }
    let mut detached: Vec<(
        NodeId,
        crate::node::dependency::BindChannel,
        SmallVec<[SignalId; 8]>,
    )> = Vec::with_capacity(block.len());
    for id in block.iter().rev() {
        let index = id.index() as usize;
        reset_slot_tables(tree, index);
        tree.dirty.bind.remove(*id);
        tree.dirty.layout.remove(*id);
        tree.dirty.paint.remove(*id);
        tree.dirty.a11y.remove(*id);
        let (had_effect, had_cleanup) = tree.arena.get(*id).map_or((false, false), |target| {
            (target.effect_intent(), target.damage_cleanup_queued())
        });
        if had_effect {
            tree.dirty.paint_effects.retain(|candidate| candidate != id);
        }
        if had_cleanup {
            tree.dirty
                .damage_cleanup
                .retain(|candidate| candidate != id);
        }
        tree.hoisted.remove(id);
        tree.geometry_transforms.remove(id);
        tree.geometry_chunks.remove(id);
        let geometry_ids: SmallVec<[crate::paint::geometry::GeometryId; 2]> =
            match tree.arena.get(*id).map(Node::kind) {
                Some(NodeKind::Geometry(geometry)) => SmallVec::from_slice(&[*geometry]),
                Some(NodeKind::Canvas(canvas)) => super::content::canvas_geometry_ids(canvas),
                _ => SmallVec::new(),
            };
        for geometry in geometry_ids {
            super::content::unbind_geometry_node(tree, geometry, *id);
        }
        let had_bind = tree.arena.get(*id).is_some_and(|target| {
            target.bind_style().is_some()
                || target.text_bind().is_some()
                || target.canvas_bind().is_some()
        }) || tree
            .a11y_slots
            .get(id.index() as usize)
            .and_then(|slot| slot.as_deref())
            .is_some_and(|slot| slot.bind.is_some());
        if had_bind {
            tree.style.bound_nodes = tree.style.bound_nodes.saturating_sub(1);
        }
        let retired_scope = tree
            .arena
            .get(*id)
            .and_then(Node::focus_scope)
            .filter(|state| {
                state.slot.previous_focus.is_some() || state.slot.last_focused_child.is_some()
            });
        if let Some(scope) = retired_scope {
            tree.retired_scopes.push((*id, scope));
        }
        tree.release_children(*id);
        if let Some(target) = tree.arena.remove(*id)
            && let Some(deps) = target.take_raw_deps()
        {
            for channel in crate::node::dependency::BindChannel::ALL {
                let channel_deps = deps.channel(channel);
                if !channel_deps.is_empty() {
                    detached.push((*id, channel, SmallVec::from_slice(channel_deps)));
                }
            }
        }
    }
    if !tree.hoisted.is_empty() {
        tree.hoisted.retain(|_, list| {
            list.retain(|child| !removed.contains(child));
            !list.is_empty()
        });
    }
    if !tree.scroll_containers.is_empty() {
        tree.scroll_containers.retain(|id| !removed.contains(id));
    }
    if !tree.virtual_containers.is_empty() {
        tree.virtual_containers.retain(|id| !removed.contains(id));
    }
    if !tree.virtual_keys.is_empty() {
        tree.virtual_keys.retain(|id, _| !removed.contains(id));
    }
    if !tree.image_nodes.is_empty() {
        tree.image_nodes.retain(|id| !removed.contains(id));
    }
    if !tree.canvas_nodes.is_empty() {
        tree.canvas_nodes.retain(|id| !removed.contains(id));
    }
    if !tree.text_nodes.is_empty() {
        tree.text_nodes.retain(|id| !removed.contains(id));
    }
    if !tree.paint.tail.is_empty() {
        tree.paint.tail.retain(|id| !removed.contains(id));
    }
    tree.dirty.bind.shrink_stale();
    tree.dirty.layout.shrink_stale();
    tree.dirty.paint.shrink_stale();
    tree.dirty.a11y.shrink_stale();
    tree.compact_children_if_needed();
    tree.mark_structure(parent);
    super::layout::recompute_bounds_upwards(tree, parent);
    Ok(detached)
}

pub(crate) fn set_focus_delegate(
    tree: &mut NodeTree,
    host: NodeId,
    delegate: FocusDelegate,
) -> Result<(), EngineError> {
    tree.get(host)?;
    if let FocusDelegate::Node(target) = delegate {
        tree.get(target)?;
    }
    let node = tree
        .ensure_interaction(host)
        .ok_or(EngineError::StaleNode { node: host })?;
    node.focus_delegate = Some(delegate);
    Ok(())
}

pub(crate) fn set_scope_slot(tree: &mut NodeTree, node: NodeId, slot: ScopeSlot) -> bool {
    let Some(state) = tree.get(node).ok().and_then(Node::focus_scope) else {
        return false;
    };
    if state.slot == slot {
        return false;
    }
    let Some(target) = tree.ensure_interaction(node) else {
        return false;
    };
    target.scope = Some(ScopeState {
        spec: state.spec,
        slot,
    });
    true
}

pub(crate) fn debug_id(tree: &NodeTree, node: NodeId) -> Option<&str> {
    tree.debug_ids
        .get(node.index() as usize)
        .and_then(|slot| slot.as_ref())
        .map(SmolStr::as_str)
}

impl NodeSpec {
    pub(crate) fn new(
        kind: NodeKind,
        style: Option<Style>,
        bind_style: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>>,
    ) -> Self {
        Self {
            kind,
            style,
            bind_style,
            measure: None,
            hit_shape: None,
            layout_override: None,
            bind_text: None,
            bind_canvas: None,
            editable: None,
            paint: None,
            debug_id: None,
            action: None,
            secondary: None,
            drag: None,
            handlers: SmallVec::new(),
            a11y: None,
            bind_a11y: None,
            focus: FocusBehavior::Never,
            focus_scope: None,
            hit_focus_skip: HitFocusSkip::None,
        }
    }

    pub(crate) fn with_focus_scope(mut self, spec: FocusScopeSpec) -> Self {
        self.focus_scope = Some(spec);
        self
    }

    pub(crate) fn with_a11y(mut self, over: crate::a11y::A11yOverride) -> Self {
        self.a11y = Some(over);
        self
    }

    pub(crate) fn with_bind_a11y(
        mut self,
        bind: Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>,
    ) -> Self {
        self.bind_a11y = Some(bind);
        self
    }

    pub(crate) fn with_focus(mut self, focus: FocusBehavior) -> Self {
        self.focus = focus;
        self
    }

    pub(crate) fn with_hit_focus_skip(mut self, hit_focus_skip: HitFocusSkip) -> Self {
        self.hit_focus_skip = hit_focus_skip;
        self
    }

    pub(crate) fn with_action(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    pub(crate) fn with_secondary(mut self, action: Action) -> Self {
        self.secondary = Some(action);
        self
    }

    pub(crate) fn with_handlers(
        mut self,
        handlers: SmallVec<[(Action, ActionHandler); 2]>,
    ) -> Self {
        self.handlers = handlers;
        self
    }

    pub(crate) fn with_drag(mut self, action: Action) -> Self {
        self.drag = Some(action);
        self
    }

    pub(crate) fn with_paint(mut self, paint: PaintSpec) -> Self {
        self.paint = Some(paint);
        self
    }

    pub(crate) fn with_debug_id(mut self, id: impl Into<SmolStr>) -> Self {
        self.debug_id = Some(id.into());
        self
    }

    pub(crate) fn with_measure(mut self, measure: MeasureFn) -> Self {
        self.measure = Some(measure);
        self
    }

    pub(crate) fn with_hit_shape(mut self, hit_shape: crate::layout::hit_test::HitShape) -> Self {
        self.hit_shape = Some(hit_shape);
        self
    }

    pub(crate) fn with_layout_override(mut self, layout_override: LayoutOverride) -> Self {
        self.layout_override = Some(layout_override);
        self
    }

    pub(crate) fn with_bind_text(
        mut self,
        bind_text: Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>,
    ) -> Self {
        self.bind_text = Some(bind_text);
        self
    }

    pub(crate) fn with_bind_canvas(
        mut self,
        bind_canvas: Box<dyn Fn(&mut ReadCtx<'_>) -> crate::paint::canvas::Canvas>,
    ) -> Self {
        self.bind_canvas = Some(bind_canvas);
        self
    }

    pub(crate) fn with_editable(mut self, editable: crate::text_edit::EditableSpec) -> Self {
        self.editable = Some(editable);
        self
    }
}

impl Default for NodeSpec {
    fn default() -> Self {
        Self::new(NodeKind::Box, None, None)
    }
}
