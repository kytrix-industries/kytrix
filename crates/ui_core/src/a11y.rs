use accesskit::{
    Action, Node as A11yNode, NodeId as A11yNodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate,
};
use ahash::AHashSet;

use crate::{
    interaction::FocusManager,
    text::shaper::TextStore,
    tree::{DomTree, FocusPolicy, NodeId, NodeKind, ScrollStore},
};

pub fn to_a11y_id(node: NodeId) -> A11yNodeId {
    A11yNodeId(node.to_bits().wrapping_add(1))
}

pub struct A11yProjector {
    active: bool,
    initialized: bool,
    window_title: String,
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
        }
    }
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn activate(&mut self) {
        self.active = true;
    }

    pub fn build_update(
        &mut self,
        tree: &DomTree,
        texts: &TextStore,
        scroll: &ScrollStore,
        focus: &FocusManager,
    ) -> Option<TreeUpdate> {
        if !self.active {
            return None;
        }
        let (root, mut nodes, mut seen) = (tree.root(), Vec::new(), AHashSet::new());
        project_node(
            &self.window_title,
            tree,
            texts,
            scroll,
            &mut seen,
            &mut nodes,
            root,
            true,
            (0.0, 0.0),
        );
        let root_id = to_a11y_id(root);
        let focus = std::iter::successors(focus.focused(), |&n| tree.parent(n))
            .find(|n| seen.contains(n))
            .map_or(root_id, to_a11y_id);
        let tree = (!self.initialized).then(|| {
            self.initialized = true;
            TreeInfo::new(root_id)
        });
        Some(TreeUpdate {
            nodes,
            tree,
            tree_id: TreeId::ROOT,
            focus,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn project_node(
    title: &str,
    tree: &DomTree,
    texts: &TextStore,
    scroll: &ScrollStore,
    seen: &mut AHashSet<NodeId>,
    nodes: &mut Vec<(A11yNodeId, A11yNode)>,
    node: NodeId,
    is_root: bool,
    off: (f32, f32),
) {
    if !is_root && is_hidden(tree, node) {
        return;
    }
    seen.insert(node);
    let (rare, kind) = (tree.rare(node), tree.kind(node).unwrap_or(NodeKind::Box));
    let role = if is_root {
        Role::Window
    } else {
        rare.and_then(|r| r.a11y_role).unwrap_or(match kind {
            NodeKind::Box => Role::GenericContainer,
            NodeKind::Text(_) => Role::Label,
            NodeKind::Image(_) => Role::Image,
            NodeKind::Chart(_) => Role::Canvas,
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
    if let Some(r) = tree.geometry(node).map(|g| g.world_rect) {
        let (x0, y0) = ((r.origin.x.0 - off.0) as f64, (r.origin.y.0 - off.1) as f64);
        a11y.set_bounds(Rect {
            x0,
            y0,
            x1: x0 + r.size.width.0.max(0.0) as f64,
            y1: y0 + r.size.height.0.max(0.0) as f64,
        });
    }
    if rare.is_some_and(|r| r.focus_policy != FocusPolicy::None) {
        a11y.add_action(Action::Focus);
        a11y.add_action(Action::Click);
    }
    if tree.inherited_style(node).is_some_and(|s| !s.enabled) {
        a11y.set_disabled();
    }
    let child_off = scroll.get(node).map_or(off, |st| {
        let max = st.max_offset();
        a11y.set_scroll_x(st.offset.x.0 as f64);
        a11y.set_scroll_y(st.offset.y.0 as f64);
        a11y.set_scroll_x_min(0.0);
        a11y.set_scroll_y_min(0.0);
        a11y.set_scroll_x_max(max.x.0 as f64);
        a11y.set_scroll_y_max(max.y.0 as f64);
        (off.0 + st.offset.x.0, off.1 + st.offset.y.0)
    });
    let child_ids: Vec<_> = tree
        .children_slice(node)
        .iter()
        .copied()
        .filter(|&c| !is_hidden(tree, c))
        .inspect(|&c| project_node(title, tree, texts, scroll, seen, nodes, c, false, child_off))
        .map(to_a11y_id)
        .collect();
    if !child_ids.is_empty() {
        a11y.set_children(child_ids);
    }
    nodes.push((to_a11y_id(node), a11y));
}

fn is_hidden(tree: &DomTree, node: NodeId) -> bool {
    tree.layout_style(node)
        .is_some_and(|s| s.taffy.display == taffy::style::Display::None)
        || tree.inherited_style(node).is_some_and(|s| !s.visible)
        || tree.rare(node).is_some_and(|r| r.a11y_hidden)
}
