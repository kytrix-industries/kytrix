use crate::{
    event::Action,
    node::{id::NodeId, tree::NodeTree},
    paint::style::Cursor,
};

#[must_use]
pub(crate) fn resolve_cursor(tree: &NodeTree, hover: Option<NodeId>) -> Cursor {
    hover.map_or(Cursor::Default, |node| tree.effective_cursor(node))
}

#[must_use]
pub(crate) fn action_target(tree: &NodeTree, from: NodeId) -> Option<(NodeId, Action)> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if !tree.is_effectively_interactive(node) {
            return None;
        }
        if let Some(slot) = tree.interaction(node)
            && let Some(action) = slot.action.clone()
        {
            return Some((node, action));
        }
        cursor = tree.parent(node);
    }
    None
}

#[must_use]
pub(crate) fn secondary_action_target(tree: &NodeTree, from: NodeId) -> Option<(NodeId, Action)> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if !tree.is_effectively_interactive(node) {
            return None;
        }
        if let Some(slot) = tree.interaction(node)
            && let Some(action) = slot.secondary.clone()
        {
            return Some((node, action));
        }
        cursor = tree.parent(node);
    }
    None
}

#[must_use]
pub(crate) fn drag_target(tree: &NodeTree, from: NodeId) -> Option<(NodeId, Action)> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if !tree.is_effectively_interactive(node) {
            return None;
        }
        if let Some(slot) = tree.interaction(node)
            && let Some(action) = slot.drag.clone()
        {
            return Some((node, action));
        }
        cursor = tree.parent(node);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{action_target, drag_target};
    use crate::{
        event::Action,
        focus::behavior::FocusBehavior,
        interaction::focus::structurally_focusable,
        node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
        paint::style::StylePatch,
    };

    fn plain(tree: &mut NodeTree, parent: NodeId) -> NodeId {
        NodeBuilder::boxed().build(tree, parent).expect("mount")
    }

    fn button(tree: &mut NodeTree, parent: NodeId, name: &'static str) -> NodeId {
        NodeBuilder::boxed()
            .on_click(Action::custom(name))
            .focus(FocusBehavior::Tab)
            .build(tree, parent)
            .expect("mount")
    }

    #[test]
    fn disabled_node_stops_bubbling() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = button(&mut tree, root, "outer");
        let inner = button(&mut tree, outer, "inner");
        tree.set_style_patch_for_test(
            inner,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(structurally_focusable(&tree, outer));
        assert!(!structurally_focusable(&tree, inner));
        assert_eq!(action_target(&tree, inner), None, "enabled=false 处停止");
        assert_eq!(drag_target(&tree, inner), None);
    }

    #[test]
    fn action_bubbles_to_the_first_declaration() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let parent = button(&mut tree, root, "parent");
        let child = plain(&mut tree, parent);

        assert_eq!(
            action_target(&tree, child).map(|(node, _)| node),
            Some(parent)
        );
        assert_eq!(
            action_target(&tree, parent).map(|(_, action)| action),
            Some(Action::custom("parent"))
        );
    }

    #[test]
    fn drag_bubbles_independently_from_click() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let grip = NodeBuilder::boxed()
            .on_click(Action::custom("click"))
            .on_drag(Action::custom("drag"))
            .focus(FocusBehavior::Tab)
            .build(&mut tree, root)
            .expect("mount");
        let thumb = plain(&mut tree, grip);

        assert_eq!(drag_target(&tree, thumb).map(|(node, _)| node), Some(grip));
        assert_eq!(
            action_target(&tree, thumb).map(|(node, _)| node),
            Some(grip)
        );
        assert_ne!(
            drag_target(&tree, thumb).map(|(_, action)| action),
            action_target(&tree, thumb).map(|(_, action)| action),
        );
    }
}
