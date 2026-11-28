use crate::{
    event::Action,
    focus::behavior::{FocusBehavior, FocusDelegate},
    node::{id::NodeId, tree::NodeTree},
};

#[must_use]
pub(crate) fn focusable(tree: &NodeTree, node: NodeId) -> bool {
    tree.get(node)
        .is_ok_and(|target| target.focus() != FocusBehavior::Never)
        && tree.is_effectively_visible(node)
        && tree.is_effectively_interactive(node)
        && tree
            .editable(node)
            .is_none_or(|editable| !editable.spec().disabled)
        && !tree.popup_input_blocked(node)
}

#[must_use]
pub(crate) fn tab_reachable(tree: &NodeTree, node: NodeId) -> bool {
    tree.get(node)
        .is_ok_and(|target| target.focus() == FocusBehavior::Tab)
        && focusable(tree, node)
}

#[must_use]
pub(crate) fn next_focusable(
    tree: &NodeTree,
    from: Option<NodeId>,
    backwards: bool,
) -> Option<NodeId> {
    let order = tree.dfs_ids();
    let candidate = |node: &NodeId| tab_reachable(tree, *node);
    let Some(start) = from.and_then(|from| order.iter().position(|node| *node == from)) else {
        return if backwards {
            order.iter().rev().copied().find(candidate)
        } else {
            order.iter().copied().find(candidate)
        };
    };
    let len = order.len();
    for step in 1..=len {
        let index = if backwards {
            (start + len - step) % len
        } else {
            (start + step) % len
        };
        let node = order[index];
        if candidate(&node) {
            return Some(node);
        }
    }
    None
}

#[must_use]
pub(crate) fn resolve_delegate(tree: &NodeTree, host: NodeId) -> Option<NodeId> {
    match tree
        .get(host)
        .ok()
        .and_then(|target| target.focus_delegate())?
    {
        FocusDelegate::Node(target) => focusable(tree, target).then_some(target),
        FocusDelegate::Auto => {
            let mut found = None;
            tree.for_each_subtree(host, |candidate| {
                if found.is_none() && candidate != host && focusable(tree, candidate) {
                    found = Some(candidate);
                }
            });
            found
        }
    }
}

#[must_use]
pub(crate) fn nearest_focusable(tree: &NodeTree, from: NodeId) -> Option<NodeId> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if focusable(tree, node) {
            return Some(node);
        }
        if let Some(target) = resolve_delegate(tree, node) {
            return Some(target);
        }
        cursor = tree.get(node).ok().and_then(|target| target.parent());
    }
    None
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
    use super::{
        action_target, drag_target, focusable, nearest_focusable, next_focusable, resolve_delegate,
        tab_reachable,
    };
    use crate::{
        event::Action,
        focus::behavior::{FocusBehavior, FocusDelegate},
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

    fn tab_node(tree: &mut NodeTree, parent: NodeId) -> NodeId {
        NodeBuilder::boxed()
            .focus(FocusBehavior::Tab)
            .build(tree, parent)
            .expect("mount")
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
    fn focus_behavior_gates_focusability_and_tab_reach() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let never = plain(&mut tree, root);
        let programmatic = NodeBuilder::boxed()
            .focus(FocusBehavior::Programmatic)
            .build(&mut tree, root)
            .expect("mount");
        let tab = tab_node(&mut tree, root);

        assert!(!focusable(&tree, never), "默认 Never 不可聚焦");
        assert!(
            focusable(&tree, programmatic),
            "Programmatic 可被程序/指针/AT 聚焦"
        );
        assert!(focusable(&tree, tab), "Tab 可聚焦");
        assert!(!tab_reachable(&tree, never));
        assert!(
            !tab_reachable(&tree, programmatic),
            "Programmatic 不进 Tab 序（tabindex=-1）"
        );
        assert!(tab_reachable(&tree, tab), "Tab 是唯一 Tab 可达行为");
    }

    #[test]
    fn invisible_subtrees_are_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let visible = button(&mut tree, root, "visible");
        let hidden_parent = NodeBuilder::boxed().build(&mut tree, root).expect("mount");
        let hidden_child = button(&mut tree, hidden_parent, "hidden");
        tree.set_style_patch(
            hidden_parent,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(focusable(&tree, visible), "可见按钮必须可聚焦");
        assert!(
            !focusable(&tree, hidden_child),
            "不可见容器的子节点不得可聚焦"
        );
        assert_eq!(
            next_focusable(&tree, Some(visible), false),
            Some(visible),
            "Tab 序只含可见节点（单节点时回绕到自己）"
        );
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

        assert!(!focusable(&tree, node));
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

        assert!(!focusable(&tree, child), "禁用祖先必须传染后代");
        assert!(!focusable(&tree, self_disabled), "自身禁用不可聚焦");
    }

    #[test]
    fn disabled_editable_is_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let disabled = editable(&mut tree, root, true);
        let enabled = editable(&mut tree, root, false);

        assert!(!focusable(&tree, disabled), "disabled editable 不可聚焦");
        assert!(focusable(&tree, enabled), "enabled editable 可聚焦");
    }

    #[test]
    fn dismiss_pending_popup_subtree_is_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let blocked_parent = NodeBuilder::boxed().build(&mut tree, root).expect("mount");
        let blocked = button(&mut tree, blocked_parent, "blocked");
        let open = button(&mut tree, root, "open");

        assert!(focusable(&tree, blocked), "未阻断时子节点可聚焦");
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
            !focusable(&tree, blocked),
            "popup 关闭中的输入阻断必须让整个子树不可聚焦"
        );
        assert!(focusable(&tree, open), "阻断范围只限该子树");
    }

    #[test]
    fn tab_order_is_dfs_preorder_and_skips_plain_nodes() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = button(&mut tree, root, "a");
        let middle = plain(&mut tree, root);
        let nested_parent = plain(&mut tree, root);
        let nested = button(&mut tree, nested_parent, "b");

        assert!(focusable(&tree, first));
        assert!(!focusable(&tree, middle), "普通节点不可聚焦");

        let sequence: Vec<NodeId> = std::iter::successors(Some(first), |node| {
            next_focusable(&tree, Some(*node), false)
        })
        .take(3)
        .collect();
        assert_eq!(sequence, vec![first, nested, first], "先序 + 回绕");
    }

    #[test]
    fn tab_order_skips_programmatic_nodes() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = button(&mut tree, root, "first");
        let programmatic = NodeBuilder::boxed()
            .focus(FocusBehavior::Programmatic)
            .build(&mut tree, root)
            .expect("mount");
        let last = button(&mut tree, root, "last");

        assert!(focusable(&tree, programmatic));
        assert_eq!(next_focusable(&tree, Some(first), false), Some(last));
        assert_eq!(next_focusable(&tree, Some(last), false), Some(first));
        assert_eq!(next_focusable(&tree, None, false), Some(first));
    }

    #[test]
    fn tab_from_a_programmatic_focus_continues_after_it() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = button(&mut tree, root, "first");
        let programmatic = NodeBuilder::boxed()
            .focus(FocusBehavior::Programmatic)
            .build(&mut tree, root)
            .expect("mount");
        let last = button(&mut tree, root, "last");

        assert!(focusable(&tree, programmatic));
        assert!(!tab_reachable(&tree, programmatic));
        assert_eq!(
            next_focusable(&tree, Some(programmatic), false),
            Some(last),
            "Programmatic 起点必须从当前位置之后续走"
        );
        assert_eq!(
            next_focusable(&tree, Some(programmatic), true),
            Some(first),
            "Shift+Tab 必须从当前位置之前续走"
        );
    }

    #[test]
    fn tab_from_a_node_that_left_the_tab_order_continues_after_it() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = button(&mut tree, root, "first");
        let middle = button(&mut tree, root, "middle");
        let last = button(&mut tree, root, "last");
        tree.set_style_patch_for_test(
            middle,
            StylePatch {
                interactive: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(!tab_reachable(&tree, middle));
        assert_eq!(
            next_focusable(&tree, Some(middle), false),
            Some(last),
            "仍留在树中但已不可 Tab 到达的焦点必须从原位置续走"
        );
        assert_eq!(
            next_focusable(&tree, Some(middle), true),
            Some(first),
            "反向同样从原位置续走"
        );
    }

    #[test]
    fn tab_wraps_both_directions() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let a = button(&mut tree, root, "a");
        let b = button(&mut tree, root, "b");

        assert_eq!(next_focusable(&tree, Some(a), true), Some(b), "反向回绕");
        assert_eq!(next_focusable(&tree, Some(b), false), Some(a), "正向回绕");
        assert_eq!(next_focusable(&tree, None, false), Some(a));
        assert_eq!(next_focusable(&tree, None, true), Some(b));
    }

    #[test]
    fn no_candidates_yields_none() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let _ = plain(&mut tree, root);

        assert_eq!(next_focusable(&tree, None, false), None);
        assert_eq!(next_focusable(&tree, None, true), None);
    }

    #[test]
    fn editable_text_declares_tab_focus() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = editable(&mut tree, root, false);

        assert_eq!(
            tree.get(node).expect("editable").focus(),
            FocusBehavior::Tab,
            "editable builder 必须自带 Tab 焦点行为"
        );
        assert!(tab_reachable(&tree, node), "文本框必须进入 Tab 序");
        assert_eq!(next_focusable(&tree, None, false), Some(node));
    }

    #[test]
    fn never_focus_keeps_the_action_but_is_not_focusable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = button(&mut tree, root, "first");
        let chrome = NodeBuilder::boxed()
            .on_click(Action::custom("chrome"))
            .build(&mut tree, root)
            .expect("mount");

        assert!(!focusable(&tree, chrome), "默认 Never 不进入焦点轨道");
        assert_eq!(
            tree.interaction(chrome)
                .and_then(|slot| slot.action.clone()),
            Some(Action::custom("chrome")),
            "点击 / AT 的动作仍然保留"
        );
        assert_eq!(next_focusable(&tree, Some(first), false), Some(first));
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

        assert!(focusable(&tree, outer));
        assert!(!focusable(&tree, inner));
        assert_eq!(
            action_target(&tree, inner),
            None,
            "interactive:false 处停止"
        );
        assert_eq!(drag_target(&tree, inner), None);
    }

    #[test]
    fn nearest_focusable_walks_up() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let button = button(&mut tree, root, "ok");
        let label = plain(&mut tree, button);

        assert_eq!(nearest_focusable(&tree, label), Some(button));
        assert_eq!(nearest_focusable(&tree, root), None);
    }

    #[test]
    fn a_focus_delegate_host_resolves_its_explicit_target_without_joining_the_tab_order() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let shell = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("mount shell");
        let editable = editable(&mut tree, shell, false);
        tree.set_focus_delegate(shell, FocusDelegate::Node(editable))
            .expect("focus delegate");
        let outside = button(&mut tree, root, "outside");

        assert_eq!(
            nearest_focusable(&tree, shell),
            Some(editable),
            "按在控件外壳上必须把焦点交给它显式指定的 editable"
        );
        assert!(
            !focusable(&tree, shell),
            "焦点代理不是焦点节点：不进入 Tab 序"
        );
        assert_eq!(
            nearest_focusable(&tree, root),
            None,
            "外壳之外的点按仍按默认语义清空焦点"
        );
        assert_eq!(next_focusable(&tree, Some(editable), false), Some(outside));
        assert_eq!(
            next_focusable(&tree, Some(outside), false),
            Some(editable),
            "Tab 序只有 editable 一个输入停靠点"
        );
    }

    #[test]
    fn an_explicit_delegate_wins_over_the_first_focusable_descendant() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let shell = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("mount shell");
        let first = editable(&mut tree, shell, false);
        let second = editable(&mut tree, shell, false);
        tree.set_focus_delegate(shell, FocusDelegate::Node(second))
            .expect("focus delegate");

        assert!(!focusable(&tree, shell), "外壳仍不是焦点节点");
        assert_eq!(
            resolve_delegate(&tree, shell),
            Some(second),
            "显式目标优先于 DFS 第一个（{first:?}）"
        );
        assert_eq!(nearest_focusable(&tree, shell), Some(second));
    }

    #[test]
    fn auto_delegate_resolves_the_first_focusable_descendant() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let shell = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("mount shell");
        tree.set_focus_delegate(shell, FocusDelegate::Auto)
            .expect("focus delegate");
        let label = plain(&mut tree, shell);
        let group = NodeBuilder::boxed()
            .build(&mut tree, shell)
            .expect("mount group");
        let _inner_label = plain(&mut tree, group);
        let first = button(&mut tree, group, "first");
        let _second = button(&mut tree, shell, "second");

        assert!(!focusable(&tree, shell), "Auto delegate 宿主自身仍不可聚焦");
        assert_eq!(
            resolve_delegate(&tree, shell),
            Some(first),
            "Auto 必须按先序取第一个可聚焦后代"
        );
        assert_eq!(
            nearest_focusable(&tree, label),
            Some(first),
            "命中 Auto 宿主的任意后代都必须解析到该目标"
        );
    }

    #[test]
    fn a_delegate_without_a_focusable_target_falls_through_to_its_ancestors() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = button(&mut tree, root, "outer");
        let shell = NodeBuilder::boxed()
            .build(&mut tree, outer)
            .expect("mount shell");
        let disabled = editable(&mut tree, shell, true);
        tree.set_focus_delegate(shell, FocusDelegate::Node(disabled))
            .expect("focus delegate");

        assert_eq!(
            nearest_focusable(&tree, shell),
            Some(outer),
            "禁用的显式目标不能被代理聚焦，回落到祖先焦点目标"
        );
    }

    #[test]
    fn a_hidden_delegate_target_falls_through_to_its_ancestors() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = button(&mut tree, root, "outer");
        let shell = NodeBuilder::boxed()
            .build(&mut tree, outer)
            .expect("mount shell");
        let hidden_parent = NodeBuilder::boxed().build(&mut tree, shell).expect("mount");
        let hidden = editable(&mut tree, hidden_parent, false);
        tree.set_style_patch_for_test(
            hidden_parent,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        tree.set_focus_delegate(shell, FocusDelegate::Node(hidden))
            .expect("focus delegate");

        assert_eq!(
            nearest_focusable(&tree, shell),
            Some(outer),
            "不可见的显式目标不能被代理聚焦，回落到祖先焦点目标"
        );
    }

    #[test]
    fn unknown_delegate_targets_are_rejected() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let shell = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("mount shell");
        let target = plain(&mut tree, shell);
        tree.remove(target).expect("remove");

        assert!(
            tree.set_focus_delegate(shell, FocusDelegate::Node(target))
                .is_err(),
            "目标节点失效必须拒绝登记"
        );
        assert_eq!(
            nearest_focusable(&tree, shell),
            None,
            "失败登记后外壳仍不是焦点节点"
        );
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
