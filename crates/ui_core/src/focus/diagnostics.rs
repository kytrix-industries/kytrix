use crate::{node::id::NodeId, window::Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusDiagnostic {
    pub node: NodeId,
    pub kind: FocusDiagnosticKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDiagnosticKind {
    MissingRing,
    ZeroAreaFocused,
}

pub(crate) fn collect(window: &Window) -> Vec<FocusDiagnostic> {
    let Some(node) = window.effective_focus() else {
        return Vec::new();
    };
    let tree = window.tree();
    let Ok(target) = tree.get(node) else {
        return Vec::new();
    };
    let mut diagnostics = Vec::with_capacity(2);
    if crate::focus::visible::ring_host(tree, node).is_none() {
        diagnostics.push(FocusDiagnostic {
            node,
            kind: FocusDiagnosticKind::MissingRing,
        });
    }
    if target.layout().bounds.is_empty() {
        diagnostics.push(FocusDiagnostic {
            node,
            kind: FocusDiagnosticKind::ZeroAreaFocused,
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::{FocusDiagnostic, FocusDiagnosticKind, collect};
    use crate::{
        event::Action,
        math::{LogicalEdges, LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId, tree::LayoutBox},
        paint::{
            color::Color,
            style::{FocusRing, StylePatch},
        },
        window::{Window, WindowId, WindowOptions},
    };

    fn window() -> Window {
        Window::new(WindowId::for_test(1), WindowOptions::default())
    }

    fn mount(window: &mut Window, ring: Option<FocusRing>, bounds: LogicalRect) -> NodeId {
        let tree = window.tree_mut();
        let root = tree.root();
        let node = NodeBuilder::boxed()
            .on_click(Action::custom("focus.diagnostics"))
            .build(tree, root)
            .expect("挂载");
        if let Some(ring) = ring {
            let _ = window.tree_mut().set_style_patch_for_test(
                node,
                StylePatch {
                    focus_ring: Some(ring),
                    ..StylePatch::default()
                },
            );
        }
        window.tree_mut().set_layout_for_test(
            node,
            LayoutBox {
                bounds,
                border: LogicalEdges::ZERO,
            },
        );
        node
    }

    fn focus(window: &mut Window, node: NodeId) {
        window.focus_record_mut().set_node(Some(node));
    }

    fn ring() -> FocusRing {
        FocusRing::new(px(2.0), px(1.0), Color::BLACK)
    }

    #[test]
    fn missing_ring_is_reported_for_the_focused_node_without_a_ring() {
        let mut window = window();
        let node = mount(
            &mut window,
            None,
            LogicalRect::new(px(10.0), px(10.0), px(40.0), px(40.0)),
        );
        focus(&mut window, node);

        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::MissingRing
            }]
        );
    }

    #[test]
    fn missing_ring_is_not_reported_when_the_focused_node_declares_a_ring() {
        let mut window = window();
        let node = mount(
            &mut window,
            Some(ring()),
            LogicalRect::new(px(10.0), px(10.0), px(40.0), px(40.0)),
        );
        focus(&mut window, node);

        assert!(collect(&window).is_empty());
    }

    #[test]
    fn missing_ring_is_not_reported_when_an_ancestor_carries_the_ring() {
        let mut window = window();
        let parent = mount(
            &mut window,
            Some(ring()),
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
        );
        let child = NodeBuilder::boxed()
            .on_click(Action::custom("focus.diagnostics.child"))
            .build(window.tree_mut(), parent)
            .expect("挂载子节点");
        window.tree_mut().set_layout_for_test(
            child,
            LayoutBox {
                bounds: LogicalRect::new(px(10.0), px(10.0), px(40.0), px(40.0)),
                border: LogicalEdges::ZERO,
            },
        );
        focus(&mut window, child);

        assert!(
            collect(&window).is_empty(),
            "环宿主是祖先时必须视为「有环」：{:?}",
            collect(&window)
        );
    }

    #[test]
    fn zero_area_focused_is_reported_for_a_focused_node_with_empty_bounds() {
        let mut window = window();
        let node = mount(
            &mut window,
            Some(ring()),
            LogicalRect::new(px(10.0), px(10.0), px(0.0), px(0.0)),
        );
        focus(&mut window, node);

        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::ZeroAreaFocused
            }]
        );
    }

    #[test]
    fn window_without_focus_has_no_diagnostics() {
        let window = window();

        assert!(collect(&window).is_empty());
    }
}
