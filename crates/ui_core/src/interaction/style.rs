use smallvec::SmallVec;

use crate::node::{id::NodeId, tree::NodeTree};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverStyle {
    pub hovered: bool,
    pub within: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PressStyle {
    pub pressed: bool,
    pub within: bool,
}

pub(crate) type Chain = SmallVec<[NodeId; 8]>;

#[derive(Clone, Copy)]
pub(crate) struct InteractionStyle<'a> {
    pub hover: HoverStyle,
    pub press: PressStyle,
    pub hover_chain: &'a [NodeId],
}

pub(crate) fn chain(tree: &NodeTree, node: Option<NodeId>) -> Chain {
    let mut chain = Chain::with_capacity(8);
    let mut cursor = node;
    while let Some(current) = cursor {
        let Ok(slot) = tree.get(current) else {
            break;
        };
        chain.push(current);
        cursor = slot.parent();
    }
    chain
}

pub(crate) fn hover(chain: &[NodeId], node: NodeId) -> HoverStyle {
    HoverStyle {
        hovered: chain.first() == Some(&node),
        within: chain.contains(&node),
    }
}

pub(crate) fn press(chain: &[NodeId], node: NodeId) -> PressStyle {
    PressStyle {
        pressed: chain.first() == Some(&node),
        within: chain.contains(&node),
    }
}

pub(crate) fn invalidate_hover(tree: &mut NodeTree, previous: &[NodeId], next: &[NodeId]) -> usize {
    let changed = chain_difference(tree, previous, next);
    if changed.is_empty() {
        return 0;
    }
    let mut readers: SmallVec<[NodeId; 16]> = SmallVec::new();
    for anchor in changed {
        tree.for_each_subtree(anchor, |node| {
            if tree.get(node).is_ok_and(|slot| slot.reads_hover()) && !readers.contains(&node) {
                readers.push(node);
            }
        });
    }
    for target in [previous.first(), next.first()].into_iter().flatten() {
        if tree.get(*target).is_ok_and(|slot| slot.reads_hover()) && !readers.contains(target) {
            readers.push(*target);
        }
    }
    mark_readers(tree, &readers)
}

pub(crate) fn invalidate_press(tree: &mut NodeTree, previous: &[NodeId], next: &[NodeId]) -> usize {
    let mut readers: SmallVec<[NodeId; 8]> = SmallVec::new();
    for node in previous.iter().chain(next) {
        if tree.get(*node).is_ok_and(|slot| slot.reads_pressed()) && !readers.contains(node) {
            readers.push(*node);
        }
    }
    mark_readers(tree, &readers)
}

fn chain_difference(
    tree: &NodeTree,
    previous: &[NodeId],
    next: &[NodeId],
) -> SmallVec<[NodeId; 8]> {
    let mut changed: SmallVec<[NodeId; 8]> = SmallVec::new();
    for node in previous {
        if !next.contains(node) {
            changed.push(*node);
        }
    }
    for node in next {
        if !previous.contains(node) {
            changed.push(*node);
        }
    }
    let mut anchors: SmallVec<[NodeId; 8]> = SmallVec::new();
    for node in changed {
        let mut cursor = tree.get(node).ok().and_then(|slot| slot.parent());
        let mut covered = false;
        while let Some(ancestor) = cursor {
            if previous.contains(&ancestor) != next.contains(&ancestor) {
                covered = true;
                break;
            }
            cursor = tree.get(ancestor).ok().and_then(|slot| slot.parent());
        }
        if !covered {
            anchors.push(node);
        }
    }
    anchors
}

fn mark_readers(tree: &mut NodeTree, readers: &[NodeId]) -> usize {
    for node in readers {
        tree.mark_bind(*node);
        tree.mark_paint(*node);
    }
    readers.len()
}

#[cfg(test)]
mod tests {
    use super::{chain, hover, press};
    use crate::{math::px, node::builder::NodeBuilder, paint::style_builder::StyleBuilder};

    fn tree() -> (
        crate::test_support::app::TestApp,
        Vec<crate::node::id::NodeId>,
    ) {
        let mut app = crate::test_support::app::TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let mut nodes = Vec::new();
        let mut parent = root;
        for _ in 0..3 {
            let node = NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(10.0), px(10.0)).build())
                .build(
                    app.app_mut().window_mut(window).expect("window").tree_mut(),
                    parent,
                )
                .expect("node");
            nodes.push(node);
            parent = node;
        }
        (app, nodes)
    }

    #[test]
    fn the_hover_chain_runs_from_the_target_to_the_root() {
        let (app, nodes) = tree();
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        let chain = chain(tree, Some(nodes[2]));
        assert_eq!(
            chain.as_slice(),
            &[nodes[2], nodes[1], nodes[0], tree.root()]
        );
    }

    #[test]
    fn hovered_and_within_are_chain_membership() {
        let (app, nodes) = tree();
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        let chain = chain(tree, Some(nodes[2]));
        assert_eq!(
            hover(&chain, nodes[2]),
            super::HoverStyle {
                hovered: true,
                within: true
            }
        );
        assert_eq!(
            hover(&chain, nodes[0]),
            super::HoverStyle {
                hovered: false,
                within: true
            }
        );
        assert_eq!(
            hover(&chain, nodes[1]),
            super::HoverStyle {
                hovered: false,
                within: true
            }
        );
        assert_eq!(
            hover(&chain, tree.root()),
            super::HoverStyle {
                hovered: false,
                within: true
            }
        );
    }

    #[test]
    fn press_style_is_chain_membership() {
        let (app, nodes) = tree();
        let window = app.window_id();
        let tree = app.app().window(window).expect("window").tree();
        let chain = chain(tree, Some(nodes[1]));
        assert_eq!(
            press(&chain, nodes[1]),
            super::PressStyle {
                pressed: true,
                within: true
            }
        );
        assert_eq!(
            press(&chain, nodes[2]),
            super::PressStyle {
                pressed: false,
                within: false
            }
        );
        let empty = super::chain(tree, None);
        assert_eq!(press(&empty, nodes[1]), super::PressStyle::default());
    }
}
