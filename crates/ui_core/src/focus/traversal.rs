use smallvec::SmallVec;

use crate::{
    a11y::A11yRole,
    focus::{behavior::FocusBehavior, scope},
    node::{
        id::NodeId,
        tree::{Node, NodeTree},
    },
    window::Window,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Free,
    Contained(NodeId),
    MainTree,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OrderCache {
    epoch: Option<u32>,
    ids: Vec<NodeId>,
}

impl OrderCache {
    pub(crate) fn ensure(&mut self, tree: &NodeTree) {
        let epoch = tree.order_epoch();
        if self.epoch == Some(epoch) {
            return;
        }
        self.epoch = Some(epoch);
        self.ids.clear();
        collect(tree, tree.root(), &mut self.ids);
    }

    pub(crate) fn ids(&self) -> &[NodeId] {
        &self.ids
    }
}

fn collect(tree: &NodeTree, node: NodeId, out: &mut Vec<NodeId>) {
    let Ok(target) = tree.get(node) else {
        return;
    };
    if let Some(state) = target.focus_scope()
        && state.spec.roving.is_some()
    {
        out.push(node);
        return;
    }
    if target.focus() == FocusBehavior::Tab {
        out.push(node);
    }
    for child in target.children() {
        collect(tree, *child, out);
    }
}

pub(crate) fn focusable(window: &Window, node: NodeId) -> bool {
    crate::interaction::focus::structurally_focusable(window.tree(), node)
        && scope::topmost_trap(window).is_none_or(|trap| scope::contains(window, trap, node))
}

fn unrestricted_focusable(window: &Window, node: NodeId) -> bool {
    crate::interaction::focus::structurally_focusable(window.tree(), node)
}

pub(crate) fn tab_reachable(window: &Window, node: NodeId) -> bool {
    window
        .tree()
        .get(node)
        .is_ok_and(|target| target.focus() == FocusBehavior::Tab)
        && focusable(window, node)
}

pub(crate) fn resolve_delegate(window: &Window, host: NodeId) -> Option<NodeId> {
    use crate::focus::behavior::FocusDelegate;
    match window
        .tree()
        .get(host)
        .ok()
        .and_then(Node::focus_delegate)?
    {
        FocusDelegate::Node(target) => focusable(window, target).then_some(target),
        FocusDelegate::Auto => {
            let mut found = None;
            window.tree().for_each_subtree(host, |candidate| {
                if found.is_none() && candidate != host && focusable(window, candidate) {
                    found = Some(candidate);
                }
            });
            found
        }
    }
}

pub(crate) fn nearest_focusable(window: &Window, from: NodeId) -> Option<NodeId> {
    walk_to_focusable(window, from, focusable)
}

pub(crate) fn nearest_focusable_unscoped(window: &Window, from: NodeId) -> Option<NodeId> {
    walk_to_focusable(window, from, unrestricted_focusable)
}

fn walk_to_focusable(
    window: &Window,
    from: NodeId,
    accept: impl Fn(&Window, NodeId) -> bool,
) -> Option<NodeId> {
    let mut cursor = Some(from);
    while let Some(node) = cursor {
        if accept(window, node) {
            return Some(node);
        }
        if let Some(target) = resolve_delegate(window, node) {
            return Some(target);
        }
        cursor = window.tree().get(node).ok().and_then(Node::parent);
    }
    None
}

pub(crate) fn first_focusable(window: &Window, root: NodeId) -> Option<NodeId> {
    let mut found = None;
    window.tree().for_each_subtree(root, |node| {
        if found.is_none() && node != root && focusable(window, node) {
            found = Some(node);
        }
    });
    found
}

pub(crate) fn default_button(window: &Window, root: NodeId) -> Option<NodeId> {
    let mut found = None;
    window.tree().for_each_subtree(root, |node| {
        if found.is_some() || node == root || !focusable(window, node) {
            return;
        }
        let role = window
            .tree()
            .a11y_of(node)
            .and_then(|a11y| a11y.over.as_ref())
            .and_then(|over| over.role);
        if role == Some(A11yRole::Button) {
            found = Some(node);
        }
    });
    found
}

pub(crate) fn step(
    window: &mut Window,
    from: Option<NodeId>,
    direction: Direction,
    containment: Option<NodeId>,
) -> Option<NodeId> {
    window.ensure_focus_order();
    let order = window.focus_order();
    if let Some(trap) = containment {
        return cycle(window, order, from, direction, Boundary::Contained(trap));
    }
    if let Some(current) = from
        && let Some(scope_node) = scope::innermost_non_trap(window, current)
    {
        if let Some(target) = step_within(window, order, scope_node, current, direction) {
            return Some(target);
        }
        return step_out(window, order, scope_node, direction);
    }
    cycle(window, order, from, direction, Boundary::Free)
}

fn cycle(
    window: &Window,
    order: &[NodeId],
    from: Option<NodeId>,
    direction: Direction,
    boundary: Boundary,
) -> Option<NodeId> {
    let len = order.len();
    if len == 0 {
        return None;
    }
    let start = match from {
        None => match direction {
            Direction::Forward => len - 1,
            Direction::Backward => 0,
        },
        Some(node) => anchor_index(window, order, node, direction),
    };
    for offset in 1..=len {
        let index = match direction {
            Direction::Forward => (start + offset) % len,
            Direction::Backward => (start + len - offset) % len,
        };
        if let Some(target) = resolve_stop(window, order[index], direction, boundary) {
            return Some(target);
        }
    }
    None
}

fn anchor_index(window: &Window, order: &[NodeId], node: NodeId, direction: Direction) -> usize {
    let len = order.len();
    if let Some(index) = order.iter().position(|candidate| *candidate == node) {
        return index;
    }
    if let Some(roving) = scope::nearest_roving(window.tree(), node)
        && let Some(index) = order.iter().position(|candidate| *candidate == roving)
    {
        return index;
    }
    let insertion = insertion_index(window, order, node);
    match direction {
        Direction::Forward => (insertion + len - 1) % len,
        Direction::Backward => insertion % len,
    }
}

fn insertion_index(window: &Window, order: &[NodeId], node: NodeId) -> usize {
    let tree = window.tree();
    order
        .iter()
        .filter(|candidate| preceeds(tree, **candidate, node))
        .count()
}

fn preceeds(tree: &NodeTree, first: NodeId, second: NodeId) -> bool {
    match (path(tree, first), path(tree, second)) {
        (Some(first), Some(second)) => first < second,
        _ => false,
    }
}

fn path(tree: &NodeTree, node: NodeId) -> Option<SmallVec<[usize; 16]>> {
    let mut indices: SmallVec<[usize; 16]> = SmallVec::new();
    let mut cursor = node;
    loop {
        let target = tree.get(cursor).ok()?;
        let Some(parent) = target.parent() else {
            break;
        };
        let parent_node = tree.get(parent).ok()?;
        let index = parent_node
            .children()
            .iter()
            .position(|child| *child == cursor)?;
        indices.push(index);
        cursor = parent;
    }
    indices.reverse();
    Some(indices)
}

fn step_within(
    window: &Window,
    order: &[NodeId],
    scope_node: NodeId,
    from: NodeId,
    direction: Direction,
) -> Option<NodeId> {
    let len = order.len();
    if len == 0 {
        return None;
    }
    let base = order
        .iter()
        .position(|candidate| *candidate == from)
        .or_else(|| {
            scope::nearest_roving(window.tree(), from)
                .and_then(|roving| order.iter().position(|candidate| *candidate == roving))
        });
    let boundary = Boundary::Contained(scope_node);
    match direction {
        Direction::Forward => {
            let begin = match base {
                Some(index) => index + 1,
                None => insertion_index(window, order, from),
            };
            for candidate in order.iter().take(len).skip(begin) {
                if let Some(target) = resolve_stop(window, *candidate, direction, boundary) {
                    return Some(target);
                }
            }
            None
        }
        Direction::Backward => {
            let end = base.unwrap_or_else(|| insertion_index(window, order, from));
            for index in (0..end).rev() {
                if let Some(target) = resolve_stop(window, order[index], direction, boundary) {
                    return Some(target);
                }
            }
            None
        }
    }
}

fn step_out(
    window: &Window,
    order: &[NodeId],
    scope_node: NodeId,
    direction: Direction,
) -> Option<NodeId> {
    let anchor = scope::slot(window, scope_node).and_then(|slot| slot.previous_focus);
    if let Some(anchor_node) = anchor
        && let Some(parent) = scope::innermost_non_trap(window, anchor_node)
    {
        if let Some(target) = step_within(window, order, parent, anchor_node, direction) {
            return Some(target);
        }
        return step_out(window, order, parent, direction);
    }
    cycle(window, order, anchor, direction, Boundary::MainTree)
}

fn resolve_stop(
    window: &Window,
    candidate: NodeId,
    direction: Direction,
    boundary: Boundary,
) -> Option<NodeId> {
    if !allowed(window, candidate, boundary) {
        return None;
    }
    let roving = window
        .tree()
        .get(candidate)
        .ok()
        .and_then(Node::focus_scope)
        .is_some_and(|state| state.spec.roving.is_some());
    if roving && let Some(entry) = roving_entry(window, candidate, direction) {
        return allowed(window, entry, boundary).then_some(entry);
    }
    tab_reachable(window, candidate).then_some(candidate)
}

fn allowed(window: &Window, node: NodeId, boundary: Boundary) -> bool {
    match boundary {
        Boundary::Free => true,
        Boundary::Contained(scope_node) => scope::contains(window, scope_node, node),
        Boundary::MainTree => window.popups().enclosing(window.tree(), node).is_none(),
    }
}

fn roving_entry(window: &Window, scope_node: NodeId, direction: Direction) -> Option<NodeId> {
    let slot = scope::slot(window, scope_node).unwrap_or_default();
    if let Some(last) = slot.last_focused_child
        && window.tree().get(last).is_ok()
        && scope::nearest_roving(window.tree(), last) == Some(scope_node)
        && focusable(window, last)
    {
        return Some(last);
    }
    let mut first = None;
    let mut last = None;
    collect_entries(window, scope_node, direction, &mut first, &mut last);
    match direction {
        Direction::Forward => first,
        Direction::Backward => last,
    }
}

fn collect_entries(
    window: &Window,
    node: NodeId,
    direction: Direction,
    first: &mut Option<NodeId>,
    last: &mut Option<NodeId>,
) {
    let Ok(target) = window.tree().get(node) else {
        return;
    };
    for child in target.children() {
        let Ok(child_node) = window.tree().get(*child) else {
            continue;
        };
        if child_node
            .focus_scope()
            .is_some_and(|state| state.spec.roving.is_some())
        {
            let entry = roving_entry(window, *child, direction)
                .or_else(|| focusable(window, *child).then_some(*child));
            if let Some(entry) = entry {
                first.get_or_insert(entry);
                *last = Some(entry);
            }
            continue;
        }
        if focusable(window, *child) {
            first.get_or_insert(*child);
            *last = Some(*child);
            continue;
        }
        collect_entries(window, *child, direction, first, last);
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction, focusable, nearest_focusable, resolve_delegate, step, tab_reachable};
    use crate::{
        focus::{
            behavior::{FocusBehavior, FocusDelegate},
            scope::{self, FocusScopeSpec},
        },
        layout::Axis,
        node::{builder::NodeBuilder, id::NodeId},
        paint::style::StylePatch,
        popup::{InitialFocus, RestoreFocus},
        window::{Window, WindowId, WindowOptions},
    };

    fn window() -> Window {
        Window::new(WindowId::for_test(1), WindowOptions::default())
    }

    fn mount(window: &mut Window, parent: NodeId, focus: FocusBehavior) -> NodeId {
        NodeBuilder::boxed()
            .focus(focus)
            .build(window.tree_mut(), parent)
            .expect("mount")
    }

    fn mount_tab(window: &mut Window, parent: NodeId) -> NodeId {
        mount(window, parent, FocusBehavior::Tab)
    }

    fn mount_roving(window: &mut Window, parent: NodeId, rows: usize) -> (NodeId, Vec<NodeId>) {
        mount_roving_with(
            window,
            parent,
            rows,
            FocusBehavior::Never,
            FocusBehavior::Tab,
        )
    }

    fn mount_roving_with(
        window: &mut Window,
        parent: NodeId,
        rows: usize,
        scope_focus: FocusBehavior,
        rows_focus: FocusBehavior,
    ) -> (NodeId, Vec<NodeId>) {
        let scope = NodeBuilder::boxed()
            .focus(scope_focus)
            .focus_scope(FocusScopeSpec {
                roving: Some(Axis::Y),
                trap: false,
                initial: InitialFocus::FirstFocusable,
                restore: RestoreFocus::Previous,
            })
            .build(window.tree_mut(), parent)
            .expect("roving scope");
        let mut children = Vec::with_capacity(rows);
        for _ in 0..rows {
            children.push(mount(window, scope, rows_focus));
        }
        (scope, children)
    }

    fn next(window: &mut Window, from: Option<NodeId>) -> Option<NodeId> {
        step(window, from, Direction::Forward, None)
    }

    fn previous(window: &mut Window, from: Option<NodeId>) -> Option<NodeId> {
        step(window, from, Direction::Backward, None)
    }

    fn order(window: &mut Window) -> Vec<NodeId> {
        window.ensure_focus_order();
        window.focus_order().to_vec()
    }

    #[test]
    fn tab_order_is_dfs_preorder_and_skips_plain_nodes() {
        let mut window = window();
        let root = window.tree().root();
        let first = mount_tab(&mut window, root);
        let middle = NodeBuilder::boxed()
            .build(window.tree_mut(), root)
            .expect("plain");
        let nested_parent = NodeBuilder::boxed()
            .build(window.tree_mut(), root)
            .expect("plain");
        let nested = mount_tab(&mut window, nested_parent);

        assert!(focusable(&window, first));
        assert!(!focusable(&window, middle), "普通节点不可聚焦");
        assert_eq!(next(&mut window, Some(first)), Some(nested));
        assert_eq!(next(&mut window, Some(nested)), Some(first), "正向回绕");
        assert_eq!(next(&mut window, None), Some(first));
    }

    #[test]
    fn tab_order_skips_programmatic_nodes() {
        let mut window = window();
        let root = window.tree().root();
        let first = mount_tab(&mut window, root);
        let programmatic = mount(&mut window, root, FocusBehavior::Programmatic);
        let last = mount_tab(&mut window, root);

        assert!(focusable(&window, programmatic));
        assert_eq!(next(&mut window, Some(first)), Some(last));
        assert_eq!(next(&mut window, Some(last)), Some(first));
        assert_eq!(next(&mut window, None), Some(first));
    }

    #[test]
    fn tab_from_a_programmatic_focus_continues_after_it() {
        let mut window = window();
        let root = window.tree().root();
        let first = mount_tab(&mut window, root);
        let programmatic = mount(&mut window, root, FocusBehavior::Programmatic);
        let last = mount_tab(&mut window, root);

        assert!(!tab_reachable(&window, programmatic));
        assert_eq!(
            next(&mut window, Some(programmatic)),
            Some(last),
            "Programmatic 起点必须从当前位置之后续走"
        );
        assert_eq!(
            previous(&mut window, Some(programmatic)),
            Some(first),
            "Shift+Tab 必须从当前位置之前续走"
        );
    }

    #[test]
    fn tab_from_a_node_that_left_the_tab_order_continues_after_it() {
        let mut window = window();
        let root = window.tree().root();
        let first = mount_tab(&mut window, root);
        let middle = mount_tab(&mut window, root);
        let last = mount_tab(&mut window, root);
        let _ = window.tree_mut().set_style_patch_for_test(
            middle,
            StylePatch {
                interactive: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(!tab_reachable(&window, middle));
        assert_eq!(next(&mut window, Some(middle)), Some(last));
        assert_eq!(previous(&mut window, Some(middle)), Some(first));
    }

    #[test]
    fn no_candidates_yields_none() {
        let mut window = window();
        let root = window.tree().root();
        let _ = NodeBuilder::boxed()
            .build(window.tree_mut(), root)
            .expect("plain");

        assert_eq!(next(&mut window, None), None);
        assert_eq!(previous(&mut window, None), None);
    }

    #[test]
    fn tab_enters_a_roving_scope_as_one_stop_and_remembers_the_row() {
        let mut window = window();
        let root = window.tree().root();
        let before = mount_tab(&mut window, root);
        let (roving, rows) = mount_roving(&mut window, root, 2);
        let after = mount_tab(&mut window, root);

        assert_eq!(
            order(&mut window),
            vec![before, roving, after],
            "roving 子树只算一个 Tab 停靠点，行本身不是停靠点"
        );
        assert_eq!(
            next(&mut window, Some(before)),
            Some(rows[0]),
            "进入 roving 作用域必须落到首个子项"
        );
        scope::note_focused_child(window.tree_mut(), Some(rows[1]));
        assert_eq!(
            next(&mut window, Some(rows[1])),
            Some(after),
            "从行内 Tab 必须整体离开 roving 作用域"
        );
        assert_eq!(
            previous(&mut window, Some(after)),
            Some(rows[1]),
            "Shift+Tab 回到 roving 必须落回记忆的子项"
        );
    }

    #[test]
    fn shift_tab_enters_the_roving_scope_at_the_last_row() {
        let mut window = window();
        let root = window.tree().root();
        let (_, rows) = mount_roving(&mut window, root, 3);
        let after = mount_tab(&mut window, root);

        assert_eq!(
            previous(&mut window, Some(after)),
            Some(rows[2]),
            "反向进入 roving 必须落到末个子项"
        );
    }

    #[test]
    fn a_roving_scope_that_is_itself_a_tab_stop_enters_at_its_focusable_child() {
        let mut window = window();
        let root = window.tree().root();
        let before = mount_tab(&mut window, root);
        let (scope, rows) = mount_roving_with(
            &mut window,
            root,
            3,
            FocusBehavior::Tab,
            FocusBehavior::Programmatic,
        );
        let after = mount_tab(&mut window, root);

        assert!(tab_reachable(&window, scope), "作用域节点自身是 Tab 停靠点");
        assert_eq!(
            order(&mut window),
            vec![before, scope, after],
            "roving 子树只算一个停靠点，Programmatic 行不单独成站"
        );
        assert_eq!(
            next(&mut window, Some(before)),
            Some(rows[0]),
            "Tab 停靠点自身是 roving 作用域时必须解析到子项而不是作用域节点"
        );
        assert_eq!(
            previous(&mut window, Some(after)),
            Some(rows[2]),
            "无记忆时反向进入必须落末个可聚焦子项"
        );
        scope::note_focused_child(window.tree_mut(), Some(rows[1]));
        assert_eq!(
            previous(&mut window, Some(after)),
            Some(rows[1]),
            "Shift+Tab 回到 roving 必须落回记忆的子项"
        );
        assert_eq!(
            next(&mut window, Some(rows[1])),
            Some(after),
            "从行内 Tab 必须整体离开 roving 作用域"
        );
    }

    #[test]
    fn nested_roving_scopes_resolve_the_inner_entry() {
        let mut window = window();
        let root = window.tree().root();
        let before = mount_tab(&mut window, root);
        let (outer, _) = mount_roving_with(
            &mut window,
            root,
            0,
            FocusBehavior::Tab,
            FocusBehavior::Programmatic,
        );
        let (_, inner_rows) = mount_roving_with(
            &mut window,
            outer,
            2,
            FocusBehavior::Never,
            FocusBehavior::Programmatic,
        );
        let tail = mount(&mut window, outer, FocusBehavior::Programmatic);
        let after = mount_tab(&mut window, root);

        assert_eq!(
            order(&mut window),
            vec![before, outer, after],
            "内层 roving 子树折叠进外层，不单独成为停靠点"
        );
        assert_eq!(
            next(&mut window, Some(before)),
            Some(inner_rows[0]),
            "进入外层 roving 必须递归解析内层的首个可聚焦子项"
        );
        scope::note_focused_child(window.tree_mut(), Some(inner_rows[1]));
        assert_eq!(
            next(&mut window, Some(before)),
            Some(inner_rows[1]),
            "内层的 last_focused_child 必须被递归解析采用"
        );
        assert_eq!(
            previous(&mut window, Some(after)),
            Some(tail),
            "反向进入外层必须落外层最后一个可聚焦项"
        );
    }

    #[test]
    fn tab_wraps_both_directions() {
        let mut window = window();
        let root = window.tree().root();
        let a = mount_tab(&mut window, root);
        let b = mount_tab(&mut window, root);

        assert_eq!(previous(&mut window, Some(a)), Some(b));
        assert_eq!(next(&mut window, Some(b)), Some(a));
        assert_eq!(previous(&mut window, None), Some(b));
    }

    #[test]
    fn editable_text_joins_the_tab_order() {
        let mut window = window();
        let root = window.tree().root();
        let node = NodeBuilder::editable_text(crate::text_edit::EditableSpec {
            role: crate::a11y::A11yRole::TextInput,
            label: smol_str::SmolStr::new_static(""),
            placeholder: smol_str::SmolStr::new_static(""),
            multiline: false,
            masked: false,
            readonly: false,
            disabled: false,
            max_length: None,
            submit: None,
            text_style: crate::text::TextStyle::new(crate::math::px(16.0)),
            caret_color: crate::paint::color::Color::BLACK,
            selection_color: crate::paint::color::Color::BLACK,
            placeholder_color: crate::paint::color::Color::BLACK,
            composition_color: crate::paint::color::Color::BLACK,
        })
        .build(window.tree_mut(), root)
        .expect("editable");

        assert!(tab_reachable(&window, node));
        assert_eq!(next(&mut window, None), Some(node));
    }

    #[test]
    fn traversal_cache_follows_structural_changes() {
        let mut window = window();
        let root = window.tree().root();
        let first = mount_tab(&mut window, root);
        let second = mount_tab(&mut window, root);
        assert_eq!(order(&mut window), vec![first, second]);

        let inserted = mount_tab(&mut window, root);
        assert_eq!(
            order(&mut window),
            vec![first, second, inserted],
            "结构变化后缓存必须重建"
        );

        window.tree_mut().remove(second).expect("remove");
        assert_eq!(
            order(&mut window),
            vec![first, inserted],
            "删除节点后缓存必须重建"
        );
    }

    #[test]
    fn focusable_and_delegate_follow_the_window_predicate() {
        let mut window = window();
        let root = window.tree().root();
        let shell = NodeBuilder::boxed()
            .build(window.tree_mut(), root)
            .expect("shell");
        let explicit = mount(&mut window, shell, FocusBehavior::Programmatic);
        let auto_shell = NodeBuilder::boxed()
            .build(window.tree_mut(), root)
            .expect("auto shell");
        let auto_child = mount(&mut window, auto_shell, FocusBehavior::Tab);
        window
            .tree_mut()
            .set_focus_delegate(shell, FocusDelegate::Node(explicit))
            .expect("delegate");
        window
            .tree_mut()
            .set_focus_delegate(auto_shell, FocusDelegate::Auto)
            .expect("delegate");

        assert!(!focusable(&window, shell), "焦点代理宿主自身不可聚焦");
        assert_eq!(resolve_delegate(&window, shell), Some(explicit));
        assert_eq!(resolve_delegate(&window, auto_shell), Some(auto_child));
        assert_eq!(nearest_focusable(&window, shell), Some(explicit));
        assert_eq!(nearest_focusable(&window, root), None);
    }

    #[test]
    fn a_stale_roving_scope_node_does_not_strand_the_tab_order() {
        let mut window = window();
        let root = window.tree().root();
        let first = mount_tab(&mut window, root);
        let (roving, rows) = mount_roving(&mut window, root, 2);
        let after = mount_tab(&mut window, root);
        scope::note_focused_child(window.tree_mut(), Some(rows[1]));
        window.tree_mut().remove(roving).expect("remove scope");

        assert_eq!(order(&mut window), vec![first, after]);
        assert_eq!(next(&mut window, Some(first)), Some(after));
    }
}

#[cfg(test)]
mod predicate_tests {
    use super::{focusable, nearest_focusable, tab_reachable};
    use crate::{
        focus::behavior::{FocusBehavior, FocusDelegate},
        node::{builder::NodeBuilder, id::NodeId},
        paint::style::StylePatch,
        window::{Window, WindowId, WindowOptions},
    };

    fn window() -> Window {
        Window::new(WindowId::for_test(1), WindowOptions::default())
    }

    fn mount(window: &mut Window, parent: NodeId, focus: FocusBehavior) -> NodeId {
        NodeBuilder::boxed()
            .focus(focus)
            .build(window.tree_mut(), parent)
            .expect("mount")
    }

    #[test]
    fn focus_behavior_gates_focusability_and_tab_reach() {
        let mut window = window();
        let root = window.tree().root();
        let never = mount(&mut window, root, FocusBehavior::Never);
        let programmatic = mount(&mut window, root, FocusBehavior::Programmatic);
        let tab = mount(&mut window, root, FocusBehavior::Tab);

        assert!(!focusable(&window, never), "默认 Never 不可聚焦");
        assert!(focusable(&window, programmatic), "Programmatic 可程序聚焦");
        assert!(focusable(&window, tab), "Tab 可聚焦");
        assert!(!tab_reachable(&window, never));
        assert!(
            !tab_reachable(&window, programmatic),
            "Programmatic 不进 Tab 序"
        );
        assert!(tab_reachable(&window, tab), "Tab 是唯一 Tab 可达行为");
    }

    #[test]
    fn invisible_subtrees_are_not_focusable() {
        let mut window = window();
        let root = window.tree().root();
        let visible = mount(&mut window, root, FocusBehavior::Tab);
        let hidden_parent = NodeBuilder::boxed()
            .build(window.tree_mut(), root)
            .expect("hidden parent");
        let hidden_child = mount(&mut window, hidden_parent, FocusBehavior::Tab);
        let _ = window.tree_mut().set_style_patch_for_test(
            hidden_parent,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(focusable(&window, visible), "可见按钮必须可聚焦");
        assert!(!focusable(&window, hidden_child), "不可见祖先传染后代");
    }

    #[test]
    fn a_delegate_without_a_focusable_target_falls_through_to_its_ancestors() {
        let mut window = window();
        let root = window.tree().root();
        let outer = mount(&mut window, root, FocusBehavior::Tab);
        let shell = NodeBuilder::boxed()
            .build(window.tree_mut(), outer)
            .expect("shell");
        let inner = mount(&mut window, shell, FocusBehavior::Programmatic);
        let _ = window.tree_mut().set_style_patch_for_test(
            inner,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        window
            .tree_mut()
            .set_focus_delegate(shell, FocusDelegate::Node(inner))
            .expect("delegate");

        assert_eq!(
            nearest_focusable(&window, shell),
            Some(outer),
            "不可见的显式代理目标必须回落到祖先焦点目标"
        );
    }
}
