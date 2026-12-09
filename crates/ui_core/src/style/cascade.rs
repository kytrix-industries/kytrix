use std::sync::Arc;

use crate::{
    style::computed::InheritedStyle,
    tree::{DomTree, NodeId, dirty::DirtyFlags},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CascadeReport {
    pub visited: usize,
    pub updated: usize,
    pub text_dirtied: usize,
    pub paint_dirtied: usize,
}

pub fn resolve_dirty_subtrees(tree: &mut DomTree) -> CascadeReport {
    let mut report = CascadeReport::default();
    let dirty_roots = tree.take_style_cascade_dirty();
    if dirty_roots.is_empty() {
        return report;
    }
    let mut stack: Vec<(NodeId, bool)> = Vec::with_capacity(dirty_roots.len() * 2);
    for node in dirty_roots {
        if tree.is_alive(node) {
            stack.push((node, false));
        }
    }
    while let Some((node, parent_changed)) = stack.pop() {
        let Some(parent_style) = tree
            .parent(node)
            .and_then(|p| tree.inherited_style(p).cloned())
            .or_else(|| Some(InheritedStyle::root_default()))
        else {
            continue;
        };
        let Some((prev, patch, had_hidden_text_stale)) = tree.cascade_inputs(node) else {
            continue;
        };
        report.visited += 1;
        let next = InheritedStyle::derive(&parent_style, &patch);
        let style_changed = !Arc::ptr_eq(&prev, &next) && *prev != *next;
        if !style_changed && !parent_changed && !had_hidden_text_stale {
            continue;
        }
        let became_visible = !prev.visible && next.visible;
        let text_changed = prev.text_metrics_changed(&next);
        let paint_changed = prev.foreground != next.foreground || prev.visible != next.visible;
        tree.commit_inherited_style(node, Arc::clone(&next));
        if style_changed {
            report.updated += 1;
        }
        if !next.visible {
            if text_changed {
                tree.set_hidden_text_stale(node, true);
            }
            if paint_changed {
                tree.mark_dirty(node, DirtyFlags::PAINT);
                report.paint_dirtied += 1;
            }
        } else {
            if text_changed || (became_visible && had_hidden_text_stale) {
                tree.set_hidden_text_stale(node, false);
                if tree.is_text(node) {
                    tree.mark_dirty(
                        node,
                        DirtyFlags::TEXT_SHAPE | DirtyFlags::LAYOUT | DirtyFlags::PAINT,
                    );
                    report.text_dirtied += 1;
                }
            }
            if paint_changed {
                tree.mark_dirty(node, DirtyFlags::PAINT);
                report.paint_dirtied += 1;
            }
        }
        if style_changed || became_visible {
            let mut child = tree.last_child(node);
            while let Some(c) = child {
                stack.push((c, true));
                child = tree.prev_sibling(c);
            }
        }
    }
    report
}
