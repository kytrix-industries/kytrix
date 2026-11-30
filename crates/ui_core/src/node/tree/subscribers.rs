use smallvec::SmallVec;

use super::{NodeSlot, NodeTree};
use crate::{
    interaction::{InteractionState, InteractionSubscription},
    node::id::NodeId,
};

fn grow(tree: &mut NodeTree, index: usize) {
    let len = index + 1;
    if tree.interaction_subscription.len() < len {
        tree.interaction_subscription
            .resize(len, InteractionSubscription::EMPTY);
    }
}

pub(crate) fn subscription(tree: &NodeTree, node: NodeId) -> InteractionSubscription {
    tree.interaction_subscription
        .get(node.index() as usize)
        .copied()
        .unwrap_or(InteractionSubscription::EMPTY)
}

pub(crate) fn subscribed_to(tree: &NodeTree, node: NodeId, state: InteractionState) -> bool {
    subscription(tree, node).contains(state)
}

pub(crate) fn note(tree: &mut NodeTree, node: NodeId, next: InteractionSubscription) {
    let index = node.index() as usize;
    grow(tree, index);
    let previous = tree.interaction_subscription[index];
    if previous == next {
        return;
    }
    tree.interaction_subscription[index] = next;
    for state in InteractionState::ALL {
        if previous.contains(state) && !next.contains(state) {
            detach(tree, state, index);
        } else if next.contains(state) && !previous.contains(state) {
            attach(tree, state, index);
        }
    }
}

fn attach(tree: &mut NodeTree, state: InteractionState, index: usize) {
    let slot = NodeSlot::from_index(index as u32);
    let bucket = tree.interaction_subscribers.entry(state).or_default();
    if !bucket.contains(&slot) {
        bucket.push(slot);
    }
}

fn detach(tree: &mut NodeTree, state: InteractionState, index: usize) {
    let slot = NodeSlot::from_index(index as u32);
    let Some(bucket) = tree.interaction_subscribers.get_mut(&state) else {
        return;
    };
    bucket.retain(|candidate| *candidate != slot);
    if bucket.is_empty() {
        tree.interaction_subscribers.remove(&state);
    }
}

pub(crate) fn clear_at(tree: &mut NodeTree, index: usize) {
    let Some(previous) = tree.interaction_subscription.get(index).copied() else {
        return;
    };
    if previous.is_empty() {
        return;
    }
    tree.interaction_subscription[index] = InteractionSubscription::EMPTY;
    for state in previous.states() {
        detach(tree, state, index);
    }
}

pub(crate) fn subscribers(tree: &NodeTree, state: InteractionState) -> &[NodeSlot] {
    tree.interaction_subscribers
        .get(&state)
        .map_or(&[], SmallVec::as_slice)
}

#[cfg(test)]
pub(crate) fn total_subscribers(tree: &NodeTree) -> usize {
    tree.interaction_subscribers
        .values()
        .map(SmallVec::len)
        .sum()
}

#[cfg(test)]
pub(crate) fn subscriber_count(tree: &NodeTree, state: InteractionState) -> usize {
    subscribers(tree, state).len()
}
