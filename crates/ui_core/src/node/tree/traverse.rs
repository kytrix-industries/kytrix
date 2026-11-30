use smallvec::SmallVec;

use super::NodeTree;
use crate::node::id::{NodeId, NodeSlot};

pub(crate) fn for_each_dfs(tree: &NodeTree, mut visit: impl FnMut(NodeId)) {
    let root = tree.root;
    visit(root);
    #[cfg(feature = "test-support")]
    tree.note_scanned(root);
    let mut stack: SmallVec<[(NodeSlot, usize); 32]> = SmallVec::new();
    stack.push((tree.root_slot(), 0));
    while let Some((slot, cursor)) = stack.last_mut() {
        let child = tree.children_slot(*slot).get(*cursor).copied();
        match child {
            Some(child) => {
                *cursor += 1;
                let child = tree.id_of_slot(child);
                visit(child);
                #[cfg(feature = "test-support")]
                tree.note_scanned(child);
                stack.push((child.into(), 0));
            }
            None => {
                stack.pop();
            }
        }
    }
}

pub(crate) fn dfs_ids(tree: &NodeTree) -> Vec<NodeId> {
    let mut ids = Vec::with_capacity(tree.arena.len());
    for_each_dfs(tree, |id| ids.push(id));
    ids
}

pub(crate) fn for_each_subtree(tree: &NodeTree, root: NodeId, mut visit: impl FnMut(NodeId)) {
    visit(root);
    #[cfg(feature = "test-support")]
    tree.note_scanned(root);
    let mut stack: SmallVec<[(NodeSlot, usize); 16]> = SmallVec::new();
    stack.push((root.into(), 0));
    while let Some((slot, cursor)) = stack.last_mut() {
        let child = tree.children_slot(*slot).get(*cursor).copied();
        match child {
            Some(child) => {
                *cursor += 1;
                let child = tree.id_of_slot(child);
                visit(child);
                #[cfg(feature = "test-support")]
                tree.note_scanned(child);
                stack.push((child.into(), 0));
            }
            None => {
                stack.pop();
            }
        }
    }
}

pub(crate) fn is_visible_locally(tree: &NodeTree, node: NodeId) -> bool {
    tree.arena.get(node).is_some_and(|target| {
        !matches!(target.style().inner().display, taffy::style::Display::None)
            && target.style_patch().visible != Some(false)
    })
}

pub(crate) fn is_effectively_visible(tree: &NodeTree, node: NodeId) -> bool {
    let mut current = Some(node);
    while let Some(candidate) = current {
        if !is_visible_locally(tree, candidate) {
            return false;
        }
        current = tree.parent(candidate);
    }
    true
}

pub(crate) fn is_ancestor(tree: &NodeTree, ancestor: NodeId, node: NodeId) -> bool {
    let mut cursor = tree.parent(node);
    while let Some(current) = cursor {
        if current == ancestor {
            return true;
        }
        cursor = tree.parent(current);
    }
    false
}

pub(crate) fn hoisted_clear(tree: &mut NodeTree, node: NodeId) {
    if let Some(list) = tree.hoisted.get_mut(&node) {
        list.clear();
    }
}

pub(crate) fn hoisted_push(tree: &mut NodeTree, node: NodeId, hoisted: &[NodeId]) {
    tree.hoisted
        .entry(node)
        .or_default()
        .extend_from_slice(hoisted);
}

pub(crate) fn note_scroll_container(tree: &mut NodeTree, node: NodeId) {
    if !tree.scroll_containers.contains(&node) {
        tree.scroll_containers.push(node);
    }
    tree.scroll_reg_epoch = tree.scroll_reg_epoch.wrapping_add(1);
}

pub(crate) fn note_virtual_container(tree: &mut NodeTree, node: NodeId) {
    if !tree.virtual_containers.contains(&node) {
        tree.virtual_containers.push(node);
    }
}
