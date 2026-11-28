use crate::{
    event::Action,
    focus::behavior::FocusBehavior,
    node::{id::NodeId, tree::NodeTree},
};

#[must_use]
pub(crate) fn structurally_focusable(tree: &NodeTree, node: NodeId) -> bool {
    base_focusable(tree, node) && !tree.popup_input_blocked(node)
}

#[must_use]
pub(crate) fn retains_focus(tree: &NodeTree, node: NodeId) -> bool {
    base_focusable(tree, node)
}

fn base_focusable(tree: &NodeTree, node: NodeId) -> bool {
    tree.get(node)
        .is_ok_and(|target| target.focus() != FocusBehavior::Never)
        && focusable_without_behavior(tree, node)
}

#[must_use]
pub(crate) fn focusable_without_behavior(tree: &NodeTree, node: NodeId) -> bool {
    tree.is_effectively_visible(node)
        && tree.is_effectively_interactive(node)
        && tree
            .editable(node)
            .is_none_or(|editable| !editable.spec().disabled)
}

#[must_use]
pub(crate) fn resolve_cursor(
    tree: &NodeTree,
    hover: Option<NodeId>,
) -> crate::paint::style::Cursor {
    let mut cursor = hover;
    while let Some(node) = cursor {
        if let Ok(target) = tree.get(node)
            && let Some(shape) = target.style_patch().cursor
        {
            return shape;
        }
        cursor = tree.get(node).ok().and_then(|target| target.parent());
    }
    crate::paint::style::Cursor::Default
}
#[must_use]
pub(crate) fn action_target(tree: &NodeTree, from: NodeId) -> Option<(NodeId, Action)> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if !tree.is_hittable(node) {
            return None;
        }
        if let Some(slot) = tree.interaction(node)
            && let Some(action) = slot.action.clone()
        {
            return Some((node, action));
        }
        cursor = tree.get(node).ok().and_then(|target| target.parent());
    }
    None
}

#[must_use]
pub(crate) fn drag_target(tree: &NodeTree, from: NodeId) -> Option<(NodeId, Action)> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if !tree.is_hittable(node) {
            return None;
        }
        if let Some(slot) = tree.interaction(node)
            && let Some(action) = slot.drag.clone()
        {
            return Some((node, action));
        }
        cursor = tree.get(node).ok().and_then(|target| target.parent());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{action_target, drag_target, structurally_focusable};
    use crate::{
        event::Action,
        focus::behavior::FocusBehavior,
        math::LogicalPoint,
        node::{
            builder::NodeBuilder,
            id::NodeId,
            tree::{NodeTree, PopupTransform},
        },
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

    fn editable(tree: &mut NodeTree, parent: NodeId, disabled: bool) -> NodeId {
        use crate::{a11y::A11yRole, math::px, paint::color::Color, text::TextStyle};
        NodeBuilder::editable_text(crate::text_edit::EditableSpec {
            role: A11yRole::TextInput,
            label: smol_str::SmolStr::new_static(""),
            placeholder: smol_str::SmolStr::new_static(""),
            multiline: false,
            masked: false,
            readonly: false,
            disabled,
            max_length: None,
            submit: None,
            text_style: TextStyle::new(px(16.0)),
            caret_color: Color::BLACK,
            selection_color: Color::BLACK,
            placeholder_color: Color::BLACK,
            composition_color: Color::BLACK,
        })
        .build(tree, parent)
        .expect("mount editable")
    }

    #[test]
    fn invisible_node_itself_is_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = button(&mut tree, root, "self");
        tree.set_style_patch_for_test(
            node,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(!structurally_focusable(&tree, node));
    }

    #[test]
    fn interactive_false_nodes_and_ancestors_are_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let disabled_parent = NodeBuilder::boxed().build(&mut tree, root).expect("mount");
        let child = button(&mut tree, disabled_parent, "child");
        let self_disabled = button(&mut tree, root, "self");
        tree.set_style_patch_for_test(
            disabled_parent,
            StylePatch {
                interactive: Some(false),
                ..StylePatch::default()
            },
        );
        tree.set_style_patch_for_test(
            self_disabled,
            StylePatch {
                interactive: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(
            !structurally_focusable(&tree, child),
            "禁用祖先必须传染后代"
        );
        assert!(
            !structurally_focusable(&tree, self_disabled),
            "自身禁用不可聚焦"
        );
    }

    #[test]
    fn disabled_editable_is_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let disabled = editable(&mut tree, root, true);
        let enabled = editable(&mut tree, root, false);

        assert!(
            !structurally_focusable(&tree, disabled),
            "disabled editable 不可聚焦"
        );
        assert!(
            structurally_focusable(&tree, enabled),
            "enabled editable 可聚焦"
        );
    }

    #[test]
    fn dismiss_pending_popup_subtree_is_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let blocked_parent = NodeBuilder::boxed().build(&mut tree, root).expect("mount");
        let blocked = button(&mut tree, blocked_parent, "blocked");
        let open = button(&mut tree, root, "open");

        assert!(
            structurally_focusable(&tree, blocked),
            "未阻断时子节点可聚焦"
        );
        tree.set_popup_transform(
            blocked_parent,
            Some(PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 1.0,
                scale: 1.0,
                pivot: LogicalPoint::ZERO,
                blocked: true,
            }),
        );

        assert!(
            !structurally_focusable(&tree, blocked),
            "popup 关闭中的输入阻断必须让整个子树不可聚焦"
        );
        assert!(structurally_focusable(&tree, open), "阻断范围只限该子树");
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
                interactive: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(structurally_focusable(&tree, outer));
        assert!(!structurally_focusable(&tree, inner));
        assert_eq!(
            action_target(&tree, inner),
            None,
            "interactive:false 处停止"
        );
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
