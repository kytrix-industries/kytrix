use smallvec::SmallVec;

use super::{Node, NodeTree};
use crate::{
    interaction::InteractionState,
    math::LogicalPoint,
    node::{
        dirty::{DirtyFlags, DirtySet},
        id::NodeId,
    },
};

pub(crate) struct DirtyState {
    pub bind: DirtySet,
    pub layout: DirtySet,
    pub paint: DirtySet,
    pub a11y: DirtySet,
    pub paint_effects: Vec<NodeId>,
    pub damage_cleanup: Vec<NodeId>,
    pub layout_moved: Vec<NodeId>,
    pub scratch: Vec<NodeId>,
}

impl DirtyState {
    pub(crate) fn new() -> Self {
        Self {
            bind: DirtySet::new(),
            layout: DirtySet::new(),
            paint: DirtySet::new(),
            a11y: DirtySet::new(),
            paint_effects: Vec::new(),
            damage_cleanup: Vec::new(),
            layout_moved: Vec::new(),
            scratch: Vec::new(),
        }
    }
}

impl Default for DirtyState {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn mark_bind(tree: &mut NodeTree, node: NodeId) -> bool {
    tree.touch(node, DirtyFlags::BIND)
}

pub(crate) fn mark_bind_channel(
    tree: &mut NodeTree,
    node: NodeId,
    channel: crate::node::dependency::BindChannel,
) -> bool {
    tree.touch(node, channel.bind_flag())
}

pub(crate) fn mark_interaction_channels(
    tree: &mut NodeTree,
    node: NodeId,
    state: InteractionState,
) -> usize {
    let interactions = tree.channel_interactions(node);
    let mut marked = 0;
    for (index, subscription) in interactions.into_iter().enumerate() {
        if !subscription.contains(state) {
            continue;
        }
        let channel = crate::node::dependency::BindChannel::ALL[index];
        let mut flags = channel.bind_flag();
        if channel != crate::node::dependency::BindChannel::A11y {
            flags |= DirtyFlags::PAINT;
        }
        if tree.touch(node, flags) {
            marked += 1;
        }
    }
    marked
}

pub(crate) fn mark_interaction_subscribers(tree: &mut NodeTree, state: InteractionState) -> usize {
    let slots: SmallVec<[crate::node::id::NodeSlot; 8]> = tree
        .interaction_subscribers(state)
        .iter()
        .copied()
        .collect();
    let mut marked = 0;
    for slot in slots {
        let Some(node) = tree.id_at(slot) else {
            continue;
        };
        if mark_interaction_channels(tree, node, state) > 0 {
            marked += 1;
        }
    }
    marked
}

pub(crate) fn mark_paint(tree: &mut NodeTree, node: NodeId) -> bool {
    tree.touch(node, DirtyFlags::PAINT)
}

pub(crate) fn mark_effect_fx(tree: &mut NodeTree, node: NodeId) -> bool {
    let NodeTree { arena, dirty, .. } = tree;
    let Some(target) = arena.get_mut(node) else {
        return false;
    };
    if target.effect_intent() {
        return false;
    }
    target.set_effect_intent(true);
    dirty.paint_effects.push(node);
    true
}

pub(crate) fn clear_effect_fx(tree: &mut NodeTree, node: NodeId) -> bool {
    let present = match tree.arena.get_mut(node) {
        Some(target) => {
            let present = target.effect_intent();
            target.set_effect_intent(false);
            present
        }
        None => false,
    };
    if present {
        tree.dirty
            .paint_effects
            .retain(|candidate| *candidate != node);
    }
    present
}

pub(crate) fn has_effect_work(tree: &NodeTree) -> bool {
    !tree.dirty.paint_effects.is_empty()
}

pub(crate) fn take_effect_work(tree: &mut NodeTree) -> Vec<NodeId> {
    let NodeTree { dirty, .. } = tree;
    let mut out = std::mem::take(&mut dirty.scratch);
    out.extend(dirty.paint_effects.iter().copied());
    dirty.paint_effects.clear();
    out
}

pub(crate) fn mark_paint_without_damage(tree: &mut NodeTree, node: NodeId) -> bool {
    touch_without_damage(tree, node, DirtyFlags::PAINT)
}

pub(crate) fn mark_paint_keep_cache(tree: &mut NodeTree, node: NodeId) -> bool {
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    target.dirty.insert(DirtyFlags::PAINT);
    tree.dirty.paint.insert(node);
    schedule_damage_cleanup(tree, node);
    true
}

pub(crate) fn mark_layout(tree: &mut NodeTree, node: NodeId) -> bool {
    if !tree.touch(
        node,
        DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
    ) {
        return false;
    }
    tree.bubble_layout(node);
    tree.invalidate_caches_upwards(node);
    true
}

pub(crate) fn mark_a11y(tree: &mut NodeTree, node: NodeId) -> bool {
    tree.touch(node, DirtyFlags::A11Y)
}

pub(crate) fn mark_structure(tree: &mut NodeTree, node: NodeId) -> bool {
    tree.note_order_epoch();
    if !touch_without_damage(
        tree,
        node,
        DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
    ) {
        return false;
    }
    tree.structure_epoch = tree.structure_epoch.wrapping_add(1);
    tree.bubble_layout(node);
    tree.invalidate_caches_upwards(node);
    true
}

pub(crate) fn schedule_damage_cleanup(tree: &mut NodeTree, node: NodeId) {
    let Some(target) = tree.arena.get_mut(node) else {
        return;
    };
    if target.damage_cleanup_queued() {
        return;
    }
    target.set_damage_cleanup_queued(true);
    tree.dirty.damage_cleanup.push(node);
}

fn touch_without_damage(tree: &mut NodeTree, node: NodeId, flags: DirtyFlags) -> bool {
    {
        let NodeTree { arena, dirty, .. } = tree;
        let Some(target) = arena.get_mut(node) else {
            return false;
        };
        target.dirty.insert(flags);
        if flags.intersects(DirtyFlags::BIND) {
            dirty.bind.insert(node);
        }
        if flags.contains(DirtyFlags::LAYOUT) {
            dirty.layout.insert(node);
        }
        if flags.contains(DirtyFlags::PAINT) {
            dirty.paint.insert(node);
        }
        if flags.contains(DirtyFlags::A11Y) {
            dirty.a11y.insert(node);
        }
        if flags.intersects(DirtyFlags::LAYOUT | DirtyFlags::PAINT) {
            target.set_paint_cache(false);
        }
    }
    if flags.intersects(DirtyFlags::LAYOUT | DirtyFlags::PAINT) {
        schedule_damage_cleanup(tree, node);
    }
    true
}

pub(crate) fn mark_subtree_paint(tree: &mut NodeTree, node: NodeId) -> usize {
    touch_subtree(tree, node, DirtyFlags::PAINT | DirtyFlags::A11Y, |_| true)
}

pub(crate) fn invalidate_context(tree: &mut NodeTree, node: NodeId, delta: LogicalPoint) -> usize {
    let bounds = tree.subtree_bounds(node);
    let damage = bounds.union(bounds.translate(delta));
    let painted = touch_subtree(tree, node, DirtyFlags::PAINT, |_| true);
    if let Some(target) = tree.arena.get_mut(node) {
        target.set_damage(target.damage().union(damage));
    }
    painted
}

pub(crate) fn mark_screen_baked_subtree(tree: &mut NodeTree, node: NodeId) -> usize {
    let mut baked: SmallVec<[NodeId; 8]> = SmallVec::new();
    for candidate in tree.canvas_nodes.iter().copied() {
        if !baked.contains(&candidate) {
            baked.push(candidate);
        }
    }
    for nodes in tree.geometry_bindings.values() {
        for candidate in nodes.iter().copied() {
            if !baked.contains(&candidate) {
                baked.push(candidate);
            }
        }
    }
    let mut touched = 0;
    for candidate in baked {
        if (candidate == node || tree.is_ancestor(node, candidate))
            && tree.touch(candidate, DirtyFlags::PAINT)
        {
            touched += 1;
        }
    }
    touched
}

fn touch_subtree(
    tree: &mut NodeTree,
    node: NodeId,
    flags: DirtyFlags,
    mut accept: impl FnMut(&Node) -> bool,
) -> usize {
    let mut stack: SmallVec<[(NodeId, usize); 16]> = SmallVec::new();
    stack.push((node, 0));
    let mut touched = 0;
    while let Some((current, cursor)) = stack.last().copied() {
        if cursor == 0 {
            let accepted = tree.arena.get(current).is_some_and(&mut accept);
            if accepted && tree.touch(current, flags) {
                touched += 1;
            }
        }
        let child = tree
            .children(current)
            .get(cursor)
            .copied()
            .map(|slot| tree.id_of_slot(slot));
        match child {
            Some(child) => {
                if let Some(entry) = stack.last_mut() {
                    entry.1 += 1;
                }
                stack.push((child, 0));
            }
            None => {
                stack.pop();
            }
        }
    }
    touched
}

pub(crate) fn mark_subtree_a11y(tree: &mut NodeTree, node: NodeId) -> usize {
    let mut ids: Vec<NodeId> = Vec::new();
    tree.for_each_subtree(node, |id| ids.push(id));
    let mut touched = 0;
    for id in ids {
        if tree.touch(id, DirtyFlags::A11Y) {
            touched += 1;
        }
    }
    touched
}

pub(crate) fn clear_bind(tree: &mut NodeTree, node: NodeId) -> bool {
    let present = match tree.arena.get_mut(node) {
        Some(target) => {
            target.dirty.remove(DirtyFlags::BIND);
            true
        }
        None => false,
    };
    tree.dirty.bind.remove(node);
    present
}

pub(crate) fn clear_paint(tree: &mut NodeTree, node: NodeId) -> bool {
    let present = match tree.arena.get_mut(node) {
        Some(target) => {
            target.dirty.remove(DirtyFlags::PAINT);
            true
        }
        None => false,
    };
    tree.dirty.paint.remove(node);
    present
}

pub(crate) fn clear_a11y(tree: &mut NodeTree, node: NodeId) -> bool {
    let present = match tree.arena.get_mut(node) {
        Some(target) => {
            target.dirty.remove(DirtyFlags::A11Y);
            true
        }
        None => false,
    };
    tree.dirty.a11y.remove(node);
    present
}

pub(crate) fn a11y_dirty(tree: &NodeTree) -> usize {
    tree.dirty.a11y.len()
}

pub(crate) fn touch(tree: &mut NodeTree, node: NodeId, flags: DirtyFlags) -> bool {
    {
        let NodeTree { arena, dirty, .. } = tree;
        let Some(target) = arena.get_mut(node) else {
            return false;
        };
        target.dirty.insert(flags);
        if flags.intersects(DirtyFlags::BIND) {
            dirty.bind.insert(node);
        }
        if flags.contains(DirtyFlags::LAYOUT) {
            dirty.layout.insert(node);
        }
        if flags.contains(DirtyFlags::PAINT) {
            dirty.paint.insert(node);
        }
        if flags.contains(DirtyFlags::A11Y) {
            dirty.a11y.insert(node);
        }
        if flags.intersects(DirtyFlags::LAYOUT | DirtyFlags::PAINT) {
            target.set_paint_cache(false);
            target.accumulate_damage();
        }
    }
    if flags.intersects(DirtyFlags::LAYOUT | DirtyFlags::PAINT) {
        schedule_damage_cleanup(tree, node);
    }
    true
}

pub(crate) fn clear_layout_subtree(tree: &mut NodeTree, root: NodeId) -> usize {
    if tree.dirty.layout.is_empty()
        && tree
            .arena
            .get(root)
            .is_some_and(|target| !target.dirty().contains(DirtyFlags::LAYOUT))
    {
        return 0;
    }
    let mut ids: Vec<NodeId> = Vec::new();
    tree.for_each_subtree(root, |id| ids.push(id));
    let cleared = ids.len();
    for id in ids {
        if let Some(target) = tree.arena.get_mut(id) {
            target.dirty.remove(DirtyFlags::LAYOUT);
        }
        tree.dirty.layout.remove(id);
    }
    cleared
}

pub(crate) fn touch_layout_only(tree: &mut NodeTree, node: NodeId) -> bool {
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    target.dirty.insert(DirtyFlags::LAYOUT);
    tree.dirty.layout.insert(node);
    true
}

pub(crate) fn mark_translate_change(tree: &mut NodeTree, node: NodeId) -> bool {
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    target.dirty.insert(DirtyFlags::PAINT);
    tree.dirty.paint.insert(node);
    schedule_damage_cleanup(tree, node);
    true
}

pub(crate) fn note_damage(
    tree: &mut NodeTree,
    node: NodeId,
    damage: crate::math::LogicalRect,
) -> bool {
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    let merged = target.damage().union(damage);
    target.set_damage(merged);
    true
}

pub(crate) fn take_dirty_bind(tree: &mut NodeTree) -> Vec<NodeId> {
    let NodeTree { dirty, .. } = tree;
    let mut out = std::mem::take(&mut dirty.scratch);
    dirty.bind.snapshot_into(&mut out);
    #[cfg(feature = "test-support")]
    for node in &out {
        tree.note_scanned(*node);
    }
    out
}

pub(crate) fn take_a11y(tree: &mut NodeTree) -> Vec<NodeId> {
    let NodeTree { dirty, .. } = tree;
    let mut out = std::mem::take(&mut dirty.scratch);
    dirty.a11y.take_into(&mut out);
    #[cfg(feature = "test-support")]
    for node in &out {
        tree.note_scanned(*node);
    }
    out
}

pub(crate) fn take_damage_cleanup(tree: &mut NodeTree) -> Vec<NodeId> {
    let out = std::mem::take(&mut tree.dirty.damage_cleanup);
    #[cfg(feature = "test-support")]
    for node in &out {
        tree.note_scanned(*node);
    }
    out
}

#[cfg(test)]
pub(crate) fn clear_all_dirty_for_test(tree: &mut NodeTree) {
    let mut ids: Vec<NodeId> = Vec::new();
    tree.for_each_dfs(|id| ids.push(id));
    for id in ids {
        if let Some(target) = tree.arena.get_mut(id) {
            target.dirty = DirtyFlags::empty();
            target.set_paint_cache(false);
            target.set_effect_intent(false);
            target.set_damage_cleanup_queued(false);
        }
    }
    clear_sets(tree);
}

#[cfg(test)]
pub(crate) fn set_dirty_for_test(tree: &mut NodeTree, node: NodeId, flags: DirtyFlags) -> bool {
    if let Some(target) = tree.arena.get_mut(node) {
        target.dirty = flags;
    } else {
        return false;
    }
    clear_sets(tree);
    sync_set(tree, node, flags);
    true
}

#[cfg(test)]
fn clear_sets(tree: &mut NodeTree) {
    tree.dirty.bind.clear();
    tree.dirty.layout.clear();
    tree.dirty.paint.clear();
    tree.dirty.a11y.clear();
    tree.dirty.damage_cleanup.clear();
    tree.dirty.paint_effects.clear();
}

#[cfg(test)]
fn sync_set(tree: &mut NodeTree, node: NodeId, flags: DirtyFlags) {
    if flags.intersects(DirtyFlags::BIND) {
        tree.dirty.bind.insert(node);
    }
    if flags.contains(DirtyFlags::LAYOUT) {
        tree.dirty.layout.insert(node);
    }
    if flags.contains(DirtyFlags::PAINT) {
        tree.dirty.paint.insert(node);
    }
    if flags.contains(DirtyFlags::A11Y) {
        tree.dirty.a11y.insert(node);
    }
}
