use crate::{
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
    tree.is_effectively_visible(node) && tree.is_effectively_interactive(node)
}

#[cfg(test)]
mod tests {
    use super::structurally_focusable;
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

    fn button(tree: &mut NodeTree, parent: NodeId, name: &'static str) -> NodeId {
        NodeBuilder::boxed()
            .on_click(Action::custom(name))
            .focus(FocusBehavior::Tab)
            .build(tree, parent)
            .expect("mount")
    }

    fn editable(tree: &mut NodeTree, parent: NodeId, disabled: bool) -> NodeId {
        use crate::{a11y::A11yRole, math::px, paint::color::Color, text::TextStylePatch};
        let node = NodeBuilder::editable_text(crate::text_edit::EditableSpec {
            role: A11yRole::TextInput,
            label: smol_str::SmolStr::new_static(""),
            placeholder: smol_str::SmolStr::new_static(""),
            multiline: false,
            masked: false,
            readonly: false,
            max_length: None,
            submit: None,
            text_style: TextStylePatch::new(px(16.0)),
            caret_color: Color::BLACK,
            selection_color: Color::BLACK,
            placeholder_color: Some(Color::BLACK),
            composition_color: Color::BLACK,
        })
        .build(tree, parent)
        .expect("mount editable");
        if disabled {
            tree.set_style_patch_for_test(
                node,
                StylePatch {
                    enabled: Some(false),
                    pointer_events: Some(false),
                    ..StylePatch::default()
                },
            );
        }
        node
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
    fn enabled_false_nodes_and_ancestors_are_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let disabled_parent = NodeBuilder::boxed().build(&mut tree, root).expect("mount");
        let child = button(&mut tree, disabled_parent, "child");
        let self_disabled = button(&mut tree, root, "self");
        tree.set_style_patch_for_test(
            disabled_parent,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
                ..StylePatch::default()
            },
        );
        tree.set_style_patch_for_test(
            self_disabled,
            StylePatch {
                enabled: Some(false),
                pointer_events: Some(false),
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
}
