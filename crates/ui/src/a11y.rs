use accesskit::{
    Action, Node as A11yNode, NodeId as A11yNodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate,
};
use ahash::{AHashMap, AHashSet};

use crate::{
    interaction::FocusManager,
    text::shaper::TextStore,
    tree::{DomTree, FocusPolicy, NodeId, NodeKind, ScrollStore},
};

pub fn to_a11y_id(node: NodeId) -> A11yNodeId {
    A11yNodeId(node.to_bits().wrapping_add(1))
}

pub fn from_a11y_id(tree: &DomTree, id: A11yNodeId) -> Option<NodeId> {
    if id.0 == 0 {
        return None;
    }
    tree.node_id_from_bits(id.0.wrapping_sub(1))
}

pub struct A11yProjector {
    active: bool,
    initialized: bool,
    window_title: String,
    projected: AHashMap<NodeId, Vec<NodeId>>,
    last_focus: Option<A11yNodeId>,
    last_update_nodes: usize,
}

impl Default for A11yProjector {
    fn default() -> Self {
        Self::new("kytrix")
    }
}

impl A11yProjector {
    pub fn new(window_title: impl Into<String>) -> Self {
        Self {
            active: false,
            initialized: false,
            window_title: window_title.into(),
            projected: AHashMap::new(),
            last_focus: None,
            last_update_nodes: 0,
        }
    }
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn activate(&mut self) {
        self.active = true;
    }
    pub fn deactivate(&mut self) {
        self.active = false;
        self.initialized = false;
        self.projected.clear();
        self.last_focus = None;
        self.last_update_nodes = 0;
    }
    pub fn set_window_title(&mut self, title: impl Into<String>) {
        self.window_title = title.into();
    }
    pub fn last_update_node_count(&self) -> usize {
        self.last_update_nodes
    }

    pub fn build_update(
        &mut self,
        tree: &mut DomTree,
        texts: &TextStore,
        scroll: &ScrollStore,
        focus: &FocusManager,
    ) -> Option<TreeUpdate> {
        if !self.active {
            return None;
        }
        let root = tree.root();
        let root_id = to_a11y_id(root);
        let (full_flag, dirty_nodes) = tree.drain_a11y_dirty();
        let need_full = !self.initialized || full_flag;

        let mut nodes = Vec::new();
        if need_full {
            self.projected.clear();
            project_new_subtree(
                &self.window_title,
                tree,
                texts,
                scroll,
                &mut self.projected,
                &mut nodes,
                root,
                (0.0, 0.0),
            );
        } else {
            let mut anchor_set = AHashSet::new();
            let mut anchors = Vec::new();
            for n in dirty_nodes {
                if !tree.is_alive(n)
                    || (n != root
                        && is_effectively_hidden(tree, n)
                        && !self.projected.contains_key(&n))
                {
                    continue;
                }
                let anchor = nearest_visible_projected(tree, &self.projected, n);
                if anchor_set.insert(anchor) {
                    anchors.push(anchor);
                }
            }
            for anchor in anchors {
                let off = ancestor_scroll_offset(tree, scroll, anchor);
                let new_children = visible_children(tree, anchor);
                let old_children = self
                    .projected
                    .insert(anchor, new_children.clone())
                    .unwrap_or_default();
                for old_c in old_children {
                    if !new_children.contains(&old_c) {
                        prune_projected_subtree(tree, &mut self.projected, old_c);
                    }
                }
                let child_off = scroll
                    .get(anchor)
                    .map_or(off, |st| (off.0 + st.offset.x.0, off.1 + st.offset.y.0));
                for &c in &new_children {
                    if !self.projected.contains_key(&c) {
                        project_new_subtree(
                            &self.window_title,
                            tree,
                            texts,
                            scroll,
                            &mut self.projected,
                            &mut nodes,
                            c,
                            child_off,
                        );
                    }
                }
                nodes.push((
                    to_a11y_id(anchor),
                    build_single_node(
                        &self.window_title,
                        tree,
                        texts,
                        scroll,
                        anchor,
                        anchor == root,
                        off,
                        &new_children,
                    ),
                ));
            }
        }

        let focus_id = std::iter::successors(focus.focused(), |&n| tree.parent(n))
            .find(|n| self.projected.contains_key(n))
            .map_or(root_id, to_a11y_id);
        let focus_changed = self.last_focus != Some(focus_id);

        if !need_full && nodes.is_empty() && !focus_changed {
            self.last_update_nodes = 0;
            return None;
        }

        self.last_focus = Some(focus_id);
        self.last_update_nodes = nodes.len();
        let tree_info = (!self.initialized).then(|| {
            self.initialized = true;
            TreeInfo::new(root_id)
        });
        Some(TreeUpdate {
            nodes,
            tree: tree_info,
            tree_id: TreeId::ROOT,
            focus: focus_id,
        })
    }
}

fn visible_children(tree: &DomTree, node: NodeId) -> Vec<NodeId> {
    tree.children_slice(node)
        .iter()
        .copied()
        .filter(|&c| !is_hidden(tree, c))
        .collect()
}

fn nearest_visible_projected(
    tree: &DomTree,
    projected: &AHashMap<NodeId, Vec<NodeId>>,
    node: NodeId,
) -> NodeId {
    let root = tree.root();
    let mut cur = node;
    while cur != root && (!projected.contains_key(&cur) || is_effectively_hidden(tree, cur)) {
        cur = tree.parent(cur).unwrap_or(root);
    }
    cur
}

fn prune_projected_subtree(
    tree: &DomTree,
    projected: &mut AHashMap<NodeId, Vec<NodeId>>,
    node: NodeId,
) {
    let mut stack = vec![node];
    while let Some(cur) = stack.pop() {
        if tree.is_alive(cur) && !is_effectively_hidden(tree, cur) {
            continue;
        }
        stack.extend(projected.remove(&cur).unwrap_or_default());
    }
}

fn ancestor_scroll_offset(tree: &DomTree, scroll: &ScrollStore, node: NodeId) -> (f32, f32) {
    std::iter::successors(tree.parent(node), |&n| tree.parent(n))
        .filter_map(|anc| scroll.get(anc))
        .fold((0.0f32, 0.0f32), |(x, y), s| {
            (x + s.offset.x.0, y + s.offset.y.0)
        })
}

fn is_effectively_hidden(tree: &DomTree, node: NodeId) -> bool {
    let root = tree.root();
    std::iter::successors(Some(node), |&n| {
        (n != root).then(|| tree.parent(n)).flatten()
    })
    .any(|n| n != root && is_hidden(tree, n))
}

#[allow(clippy::too_many_arguments)]
fn project_new_subtree(
    title: &str,
    tree: &DomTree,
    texts: &TextStore,
    scroll: &ScrollStore,
    projected: &mut AHashMap<NodeId, Vec<NodeId>>,
    nodes: &mut Vec<(A11yNodeId, A11yNode)>,
    node: NodeId,
    off: (f32, f32),
) {
    let children = visible_children(tree, node);
    projected.insert(node, children.clone());
    let child_off = scroll
        .get(node)
        .map_or(off, |st| (off.0 + st.offset.x.0, off.1 + st.offset.y.0));
    for &c in &children {
        if !projected.contains_key(&c) {
            project_new_subtree(title, tree, texts, scroll, projected, nodes, c, child_off);
        }
    }
    nodes.push((
        to_a11y_id(node),
        build_single_node(
            title,
            tree,
            texts,
            scroll,
            node,
            node == tree.root(),
            off,
            &children,
        ),
    ));
}

#[allow(clippy::too_many_arguments)]
fn build_single_node(
    title: &str,
    tree: &DomTree,
    texts: &TextStore,
    scroll: &ScrollStore,
    node: NodeId,
    is_root: bool,
    off: (f32, f32),
    visible_kids: &[NodeId],
) -> A11yNode {
    let (rare, kind) = (tree.rare(node), tree.kind(node).unwrap_or(NodeKind::Box));
    let role = if is_root {
        Role::Window
    } else {
        rare.and_then(|r| r.a11y_role).unwrap_or(match kind {
            NodeKind::Box => Role::GenericContainer,
            NodeKind::Text(_) => Role::Label,
            NodeKind::Image(_) => Role::Image,
            NodeKind::Chart(_) => Role::Canvas,
            NodeKind::BrandLoader => Role::ProgressIndicator,
        })
    };
    let mut a11y = A11yNode::new(role);
    if is_root {
        a11y.set_label(title);
    } else if let Some(lbl) = rare.and_then(|r| r.a11y_label.as_ref()) {
        a11y.set_label(lbl.as_str());
    }
    let val = rare
        .and_then(|r| r.a11y_value.as_deref())
        .or_else(|| {
            (!is_root
                && rare.and_then(|r| r.a11y_label.as_ref()).is_none()
                && matches!(kind, NodeKind::Text(_)))
            .then(|| texts.get(node).map(|c| c.text.as_str()))
            .flatten()
        })
        .or_else(|| {
            matches!(
                role,
                Role::TextInput | Role::MultilineTextInput | Role::TextRun
            )
            .then_some("")
        });
    if let Some(v) = val {
        a11y.set_value(v);
    }
    let r = tree.geometry(node).unwrap_or_default().world_rect;
    let (x0, y0) = ((r.origin.x.0 - off.0) as f64, (r.origin.y.0 - off.1) as f64);
    a11y.set_bounds(Rect {
        x0,
        y0,
        x1: x0 + r.size.width.0.max(0.0) as f64,
        y1: y0 + r.size.height.0.max(0.0) as f64,
    });
    if rare.is_some_and(|r| r.focus_policy != FocusPolicy::None) {
        a11y.add_action(Action::Focus);
        a11y.add_action(Action::Click);
    }
    if matches!(role, Role::TextInput | Role::MultilineTextInput) {
        a11y.add_action(Action::SetValue);
        a11y.add_action(Action::ReplaceSelectedText);
    }
    if let Some(r) = rare {
        if let Some(t) = r.a11y_toggled {
            a11y.set_toggled(t);
        }
        if let Some(exp) = r.a11y_expanded {
            a11y.set_expanded(exp);
        }
        if let Some(sel) = r.a11y_selected {
            a11y.set_selected(sel);
        }
        if r.a11y_multiselectable {
            a11y.set_multiselectable();
        }
        if r.a11y_modal {
            a11y.set_modal();
        }
        if let Some((v, min_v, max_v)) = r.a11y_numeric {
            a11y.set_numeric_value(v);
            a11y.set_min_numeric_value(min_v);
            a11y.set_max_numeric_value(max_v);
        }
    }
    if tree.inherited_style(node).is_some_and(|s| !s.enabled) {
        a11y.set_disabled();
    }
    if let Some(st) = scroll.get(node) {
        let max = st.max_offset();
        a11y.set_scroll_x(st.offset.x.0 as f64);
        a11y.set_scroll_y(st.offset.y.0 as f64);
        a11y.set_scroll_x_min(0.0);
        a11y.set_scroll_y_min(0.0);
        a11y.set_scroll_x_max(max.x.0 as f64);
        a11y.set_scroll_y_max(max.y.0 as f64);
        a11y.add_action(Action::ScrollUp);
        a11y.add_action(Action::ScrollDown);
        a11y.add_action(Action::ScrollLeft);
        a11y.add_action(Action::ScrollRight);
    }
    if !visible_kids.is_empty() {
        a11y.set_children(
            visible_kids
                .iter()
                .copied()
                .map(to_a11y_id)
                .collect::<Vec<_>>(),
        );
    }
    a11y
}

fn is_hidden(tree: &DomTree, node: NodeId) -> bool {
    tree.layout_style(node).is_some_and(|s| s.is_display_none())
        || tree.geometry(node).is_some_and(|g| g.overflow_hidden)
        || tree.inherited_style(node).is_some_and(|s| !s.visible)
        || tree.rare(node).is_some_and(|r| r.a11y_hidden)
}
