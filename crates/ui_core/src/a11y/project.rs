use accesskit::{
    Action, Node as A11yNode, NodeId as A11yNodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate,
};

use crate::{
    interaction::FocusManager,
    text::TextStore,
    tree::{DomTree, FocusPolicy, NodeId, NodeKind, scroll::ScrollStore},
};

pub fn to_a11y_id(node: NodeId) -> A11yNodeId {
    A11yNodeId(node.to_bits().wrapping_add(1))
}

pub fn from_a11y_id(id: A11yNodeId, tree: &DomTree) -> Option<NodeId> {
    let raw = id.0.checked_sub(1)?;
    let idx = (raw & 0xFFFF_FFFF) as u32;
    let candidate = tree.node_id_from_index(idx)?;
    (candidate.to_bits() == raw).then_some(candidate)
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

    pub fn deactivate(&mut self) {
        self.active = false;
        self.initialized = false;
    }

    pub fn set_window_title(&mut self, title: impl Into<String>) {
        self.window_title = title.into();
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
        let root = tree.root();
        let mut nodes = Vec::new();
        self.project_subtree(tree, texts, scroll, root, true, &mut nodes);
        let root_a11y = to_a11y_id(root);
        let focus_id = focus
            .focused()
            .filter(|&n| tree.is_alive(n) && !is_a11y_hidden(tree, n))
            .map(to_a11y_id)
            .unwrap_or(root_a11y);
        let tree_desc = if !self.initialized {
            self.initialized = true;
            Some(TreeInfo::new(root_a11y))
        } else {
            None
        };
        Some(TreeUpdate {
            nodes,
            tree: tree_desc,
            tree_id: TreeId::ROOT,
            focus: focus_id,
        })
    }

    fn project_subtree(
        &self,
        tree: &DomTree,
        texts: &TextStore,
        scroll: &ScrollStore,
        node: NodeId,
        is_root: bool,
        out: &mut Vec<(A11yNodeId, A11yNode)>,
    ) {
        if !is_root && is_a11y_hidden(tree, node) {
            return;
        }
        let rare = tree.rare(node);
        let kind = tree.kind(node).unwrap_or(NodeKind::Box);
        let role = if is_root {
            Role::Window
        } else if let Some(r) = rare.and_then(|r| r.a11y_role) {
            r
        } else {
            match kind {
                NodeKind::Box => Role::GenericContainer,
                NodeKind::Text(_) => Role::Label,
                NodeKind::Image(_) => Role::Image,
                NodeKind::Chart(_) => Role::Canvas,
            }
        };

        let mut a11y_node = A11yNode::new(role);
        if is_root {
            a11y_node.set_label(self.window_title.clone());
        } else if let Some(label) = rare.and_then(|r| r.a11y_label.as_ref()) {
            a11y_node.set_label(label.as_str());
        } else if matches!(kind, NodeKind::Text(_))
            && let Some(content) = texts.get(node)
        {
            a11y_node.set_value(content.text.as_str());
        }

        if let Some(val) = rare.and_then(|r| r.a11y_value.as_ref()) {
            a11y_node.set_value(val.as_str());
        }
        if let Some(geom) = tree.geometry(node) {
            let r = geom.world_rect;
            a11y_node.set_bounds(Rect {
                x0: r.origin.x.value() as f64,
                y0: r.origin.y.value() as f64,
                x1: (r.origin.x.value() + r.size.width.value()) as f64,
                y1: (r.origin.y.value() + r.size.height.value()) as f64,
            });
        }
        if rare.is_some_and(|r| r.focus_policy != FocusPolicy::None) {
            a11y_node.add_action(Action::Focus);
            a11y_node.add_action(Action::Click);
        }
        if tree.inherited_style(node).is_some_and(|s| !s.enabled) {
            a11y_node.set_disabled();
        }
        if let Some(st) = scroll.get(node) {
            a11y_node.set_scroll_x(st.offset.x.value() as f64);
            a11y_node.set_scroll_y(st.offset.y.value() as f64);
            a11y_node.set_scroll_x_min(0.0);
            a11y_node.set_scroll_y_min(0.0);
            a11y_node.set_scroll_x_max(st.max_offset().x.value() as f64);
            a11y_node.set_scroll_y_max(st.max_offset().y.value() as f64);
        }

        let mut child_ids = Vec::new();
        let mut child = tree.first_child(node);
        while let Some(c) = child {
            if !is_a11y_hidden(tree, c) {
                child_ids.push(to_a11y_id(c));
                self.project_subtree(tree, texts, scroll, c, false, out);
            }
            child = tree.next_sibling(c);
        }
        if !child_ids.is_empty() {
            a11y_node.set_children(child_ids);
        }
        out.push((to_a11y_id(node), a11y_node));
    }
}

fn is_a11y_hidden(tree: &DomTree, node: NodeId) -> bool {
    if tree
        .layout_style(node)
        .is_some_and(|s| s.taffy.display == taffy::style::Display::None)
    {
        return true;
    }
    tree.rare(node).is_some_and(|r| r.a11y_hidden)
}
