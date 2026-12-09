use ahash::AHashSet;

use crate::tree::{DomTree, FocusPolicy, NodeId, scroll::ScrollStore};

#[derive(Clone, Debug, Default)]
pub struct FocusManager {
    focused: Option<NodeId>,
    active_trap: Option<NodeId>,
    focus_visible: bool,
}

impl FocusManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    pub fn focus_visible(&self) -> bool {
        self.focus_visible
    }

    pub fn set_trap(&mut self, trap_root: Option<NodeId>) {
        self.active_trap = trap_root;
    }

    pub fn active_trap(&self) -> Option<NodeId> {
        self.active_trap
    }

    pub fn focus(&mut self, tree: &DomTree, node: NodeId, keyboard_initiated: bool) -> bool {
        if !tree.is_alive(node) || !is_focusable(tree, node) {
            return false;
        }
        if let Some(trap) = self.active_trap
            && tree.is_alive(trap)
            && !is_same_or_ancestor(tree, trap, node)
        {
            return false;
        }
        let changed = self.focused != Some(node) || self.focus_visible != keyboard_initiated;
        self.focused = Some(node);
        self.focus_visible = keyboard_initiated;
        changed
    }

    pub fn blur(&mut self) -> bool {
        let had = self.focused.take().is_some();
        self.focus_visible = false;
        had
    }

    pub fn on_node_removed(&mut self, tree: &DomTree, removed: NodeId) {
        if let Some(focused) = self.focused
            && is_same_or_ancestor(tree, removed, focused)
        {
            self.focused = None;
            self.focus_visible = false;
        }
        if let Some(trap) = self.active_trap
            && is_same_or_ancestor(tree, removed, trap)
        {
            self.active_trap = None;
        }
    }

    pub fn tab_next(&mut self, tree: &DomTree) -> Option<NodeId> {
        self.tab_step(tree, true)
    }

    pub fn tab_prev(&mut self, tree: &DomTree) -> Option<NodeId> {
        self.tab_step(tree, false)
    }

    pub fn step_out(&mut self, tree: &DomTree) -> Option<NodeId> {
        let mut current = self.focused?;
        let mut visited = AHashSet::with_capacity(16);
        visited.insert(current);
        let mut guard = 0usize;
        while let Some(parent) = tree.parent(current) {
            guard += 1;
            if guard > 4096 || !visited.insert(parent) {
                break;
            }
            if let Some(trap) = self.active_trap
                && parent == trap
                && is_focusable(tree, trap)
            {
                self.focused = Some(trap);
                self.focus_visible = true;
                return Some(trap);
            }
            if is_focusable(tree, parent) {
                self.focused = Some(parent);
                self.focus_visible = true;
                return Some(parent);
            }
            current = parent;
        }
        None
    }

    pub fn reveal_focused(&self, tree: &DomTree, scroll: &mut ScrollStore) -> bool {
        let Some(focused) = self.focused else {
            return false;
        };
        let Some(target_geom) = tree.geometry(focused) else {
            return false;
        };
        let mut changed = false;
        let mut cursor = tree.parent(focused);
        let mut guard = 0usize;
        while let Some(ancestor) = cursor {
            guard += 1;
            if guard > 4096 {
                break;
            }
            if let Some(anc_geom) = tree.geometry(ancestor)
                && let Some(state) = scroll.get_mut(ancestor)
            {
                let rel_top =
                    target_geom.world_rect.origin.y.value() - anc_geom.world_rect.origin.y.value();
                let rel_bottom = rel_top + target_geom.world_rect.size.height.value();
                let view_h = anc_geom.world_rect.size.height.value();
                let cur_y = state.offset.y.value();
                let mut next_y = cur_y;
                if rel_top < cur_y {
                    next_y = rel_top;
                } else if rel_bottom > cur_y + view_h {
                    next_y = rel_bottom - view_h;
                }
                if (next_y - cur_y).abs() > 0.5 {
                    state.offset.y = crate::math::px(next_y);
                    state.clamp();
                    changed = true;
                }
            }
            cursor = tree.parent(ancestor);
        }
        changed
    }

    fn tab_step(&mut self, tree: &DomTree, forward: bool) -> Option<NodeId> {
        let root = self
            .active_trap
            .filter(|&t| tree.is_alive(t))
            .unwrap_or_else(|| tree.root());
        let mut stops = Vec::new();
        collect_tab_stops(tree, root, &mut stops);
        if stops.is_empty() {
            return None;
        }
        let next = match self
            .focused
            .and_then(|f| stops.iter().position(|&n| n == f))
        {
            Some(idx) => {
                if forward {
                    stops[(idx + 1) % stops.len()]
                } else {
                    stops[(idx + stops.len() - 1) % stops.len()]
                }
            }
            None => {
                if forward {
                    stops[0]
                } else {
                    *stops.last().unwrap()
                }
            }
        };
        self.focused = Some(next);
        self.focus_visible = true;
        Some(next)
    }
}

pub fn is_same_or_ancestor(tree: &DomTree, ancestor: NodeId, node: NodeId) -> bool {
    if ancestor == node {
        return true;
    }
    tree.is_ancestor(ancestor, node)
}

fn is_focusable(tree: &DomTree, node: NodeId) -> bool {
    if tree
        .layout_style(node)
        .is_some_and(|s| s.taffy.display == taffy::style::Display::None)
    {
        return false;
    }
    if tree.inherited_style(node).is_some_and(|s| !s.enabled) {
        return false;
    }
    tree.rare(node)
        .is_some_and(|r| r.focus_policy != FocusPolicy::None)
}

fn collect_tab_stops(tree: &DomTree, node: NodeId, out: &mut Vec<NodeId>) {
    if tree
        .layout_style(node)
        .is_some_and(|s| s.taffy.display == taffy::style::Display::None)
    {
        return;
    }
    if tree.inherited_style(node).is_some_and(|s| !s.enabled) {
        return;
    }
    if tree
        .rare(node)
        .is_some_and(|r| r.focus_policy == FocusPolicy::TabStop)
    {
        out.push(node);
    }
    let mut c = tree.first_child(node);
    while let Some(child) = c {
        collect_tab_stops(tree, child, out);
        c = tree.next_sibling(child);
    }
}
