use crate::{
    focus::behavior::FocusBehavior, interaction::focus::structurally_focusable, math::LogicalRect,
    node::id::NodeId, paint::style::Clip, window::Window,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusDiagnostic {
    pub node: NodeId,
    pub kind: FocusDiagnosticKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDiagnosticKind {
    MissingRing,
    ZeroAreaFocused,
    FocusableDelegateHost,
    PanelNotFocusable,
    RingInsideClippingAncestor,
}

pub(crate) fn collect(window: &Window) -> Vec<FocusDiagnostic> {
    let tree = window.tree();
    let mut diagnostics = Vec::with_capacity(4);
    for node in tree.dfs_ids() {
        if tree.get(node).is_ok_and(|target| {
            target.focus_delegate().is_some() && target.focus() != FocusBehavior::Never
        }) {
            diagnostics.push(FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::FocusableDelegateHost,
            });
        }
    }
    collect_panels(window, &mut diagnostics);
    let Some(node) = window.paint_target() else {
        return diagnostics;
    };
    let Ok(target) = tree.get(node) else {
        return diagnostics;
    };
    let host = crate::focus::visible::ring_host(tree, node);
    if host.is_none() && !style_pending(tree, node) {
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
    if let Some(host) = host
        && !style_pending(tree, node)
        && let Some(ring) = tree.focus_ring(host)
        && let Some(screen) = tree.node_screen_rect(host)
        && ring_is_fully_clipped(tree, host, screen.outset(ring.offset + ring.width))
    {
        diagnostics.push(FocusDiagnostic {
            node,
            kind: FocusDiagnosticKind::RingInsideClippingAncestor,
        });
    }
    diagnostics
}

fn style_pending(tree: &crate::node::tree::NodeTree, node: NodeId) -> bool {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        let Ok(target) = tree.get(current) else {
            return false;
        };
        if target
            .dirty()
            .contains(crate::node::dirty::DirtyFlags::BIND)
        {
            return true;
        }
        cursor = target.parent();
    }
    false
}

fn collect_panels(window: &Window, diagnostics: &mut Vec<FocusDiagnostic>) {
    let tree = window.tree();
    for node in tree.dfs_ids() {
        let Some(state) = tree
            .get(node)
            .ok()
            .and_then(crate::node::tree::Node::focus_scope)
        else {
            continue;
        };
        if !(state.spec.trap || state.spec.roving.is_some()) || state.slot.pending_initial {
            continue;
        }
        if !tree.is_effectively_visible(node) {
            continue;
        }
        if let Some(popup) = crate::focus::scope::popup_of(window, node)
            && window
                .popups()
                .entry(popup)
                .is_ok_and(|entry| !entry.state.is_visible())
        {
            continue;
        }
        if subtree_is_pending(tree, node) {
            continue;
        }
        if !subtree_takes_focus(tree, node) {
            diagnostics.push(FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::PanelNotFocusable,
            });
        }
    }
}

fn subtree_is_pending(tree: &crate::node::tree::NodeTree, root: NodeId) -> bool {
    let mut pending = false;
    tree.for_each_subtree(root, |node| {
        if !pending && style_pending(tree, node) {
            pending = true;
        }
    });
    pending
}

fn subtree_takes_focus(tree: &crate::node::tree::NodeTree, root: NodeId) -> bool {
    let mut found = false;
    tree.for_each_subtree(root, |node| {
        if !found && structurally_focusable(tree, node) {
            found = true;
        }
    });
    found
}

fn ring_is_fully_clipped(
    tree: &crate::node::tree::NodeTree,
    host: NodeId,
    ring: LogicalRect,
) -> bool {
    let mut cursor = tree
        .get(host)
        .ok()
        .and_then(crate::node::tree::Node::parent);
    while let Some(node) = cursor {
        let Ok(target) = tree.get(node) else {
            return false;
        };
        if target.clip() == Clip::Bounds
            && let Some(clip) = tree.node_screen_rect(node)
            && !clip.is_empty()
            && !ring.intersects(clip)
        {
            return true;
        }
        cursor = target.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{FocusDiagnostic, FocusDiagnosticKind, collect};
    use crate::{
        event::Action,
        focus::{
            behavior::{FocusBehavior, FocusDelegate},
            scope::FocusScopeSpec,
        },
        layout::Axis,
        math::{LogicalEdges, LogicalRect, px},
        node::{builder::NodeBuilder, id::NodeId, tree::LayoutBox},
        paint::{
            color::Color,
            style::{Clip, FocusRing, Style, StylePatch},
        },
        popup::{InitialFocus, RestoreFocus},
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
    fn a_focusable_delegate_host_is_reported_and_a_never_host_is_not() {
        let mut window = window();
        let tree = window.tree_mut();
        let root = tree.root();
        let focusable_host = NodeBuilder::boxed()
            .focus(FocusBehavior::Tab)
            .build(tree, root)
            .expect("挂载可聚焦宿主");
        tree.set_focus_delegate(focusable_host, FocusDelegate::Auto)
            .expect("登记焦点代理");
        let never_host = NodeBuilder::boxed().build(tree, root).expect("挂载宿主");
        tree.set_focus_delegate(never_host, FocusDelegate::Auto)
            .expect("登记焦点代理");

        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node: focusable_host,
                kind: FocusDiagnosticKind::FocusableDelegateHost
            }],
            "可聚焦宿主声明 delegate 必须报诊断，Never 宿主不报"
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

    #[test]
    fn a_hidden_panel_is_not_reported_as_not_focusable() {
        let mut window = window();
        let root = window.tree().root();
        let panel = NodeBuilder::boxed()
            .focus_scope(FocusScopeSpec {
                roving: Some(Axis::Y),
                trap: false,
                initial: InitialFocus::FirstFocusable,
                restore: RestoreFocus::Previous,
            })
            .build(window.tree_mut(), root)
            .expect("挂载折叠面板");
        NodeBuilder::boxed()
            .build(window.tree_mut(), panel)
            .expect("挂载不可聚焦子项");
        window.tree_mut().set_style_patch_for_test(
            panel,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );

        assert!(
            collect(&window).is_empty(),
            "隐藏（折叠/非活动页）的面板是合法状态，不得报 PanelNotFocusable：{:?}",
            collect(&window)
        );
    }

    #[test]
    fn a_fully_clipped_ring_is_reported_on_the_focused_node_not_the_ring_host() {
        let mut window = window();
        let mut style = Style::default();
        style.clip = Clip::Bounds;
        let root = window.tree().root();
        let clip = NodeBuilder::boxed()
            .style(style)
            .build(window.tree_mut(), root)
            .expect("挂载裁剪容器");
        window.tree_mut().set_layout_for_test(
            clip,
            LayoutBox {
                bounds: LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
                border: LogicalEdges::ZERO,
            },
        );
        let host = NodeBuilder::boxed()
            .build(window.tree_mut(), clip)
            .expect("挂载环宿主");
        window.tree_mut().set_style_patch_for_test(
            host,
            StylePatch {
                focus_ring: Some(ring()),
                ..StylePatch::default()
            },
        );
        window.tree_mut().set_layout_for_test(
            host,
            LayoutBox {
                bounds: LogicalRect::new(px(80.0), px(80.0), px(20.0), px(20.0)),
                border: LogicalEdges::ZERO,
            },
        );
        let node = NodeBuilder::boxed()
            .on_click(Action::custom("focus.diagnostics.hosted"))
            .build(window.tree_mut(), host)
            .expect("挂载焦点节点");
        window.tree_mut().set_layout_for_test(
            node,
            LayoutBox {
                bounds: LogicalRect::new(px(80.0), px(80.0), px(20.0), px(20.0)),
                border: LogicalEdges::ZERO,
            },
        );
        focus(&mut window, node);

        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::RingInsideClippingAncestor
            }],
            "诊断的 node 必须是焦点节点（与其它 kind 一致），不是环宿主"
        );
    }

    #[test]
    fn a_ring_drawn_before_the_first_bind_is_not_reported_as_missing() {
        let mut window = window();
        let node = mount(
            &mut window,
            None,
            LogicalRect::new(px(10.0), px(10.0), px(40.0), px(40.0)),
        );
        window.tree_mut().mark_bind(node);
        focus(&mut window, node);

        assert!(
            collect(&window).is_empty(),
            "样式求值未完成时必须暂缓 MissingRing：{:?}",
            collect(&window)
        );
        window.tree_mut().clear_bind(node);
        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::MissingRing
            }],
            "bind 求值完成后仍无环必须报告"
        );
    }

    #[test]
    fn a_fully_clipped_ring_is_reported_and_a_partially_clipped_one_is_not() {
        let mut window = window();
        let mut style = Style::default();
        style.clip = Clip::Bounds;
        let root = window.tree().root();
        let clip = NodeBuilder::boxed()
            .style(style)
            .build(window.tree_mut(), root)
            .expect("挂载裁剪容器");
        window.tree_mut().set_layout_for_test(
            clip,
            LayoutBox {
                bounds: LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
                border: LogicalEdges::ZERO,
            },
        );
        let node = NodeBuilder::boxed()
            .on_click(Action::custom("focus.diagnostics.clipped"))
            .build(window.tree_mut(), clip)
            .expect("挂载被裁剪节点");
        window.tree_mut().set_style_patch_for_test(
            node,
            StylePatch {
                focus_ring: Some(ring()),
                ..StylePatch::default()
            },
        );
        window.tree_mut().set_layout_for_test(
            node,
            LayoutBox {
                bounds: LogicalRect::new(px(80.0), px(80.0), px(20.0), px(20.0)),
                border: LogicalEdges::ZERO,
            },
        );
        focus(&mut window, node);

        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node,
                kind: FocusDiagnosticKind::RingInsideClippingAncestor
            }],
            "环完全落在裁剪容器外时必须报告"
        );

        window.tree_mut().set_layout_for_test(
            node,
            LayoutBox {
                bounds: LogicalRect::new(px(-2.0), px(4.0), px(20.0), px(20.0)),
                border: LogicalEdges::ZERO,
            },
        );
        assert!(
            collect(&window).is_empty(),
            "部分裁剪（仍有可见像素）与 Chrome outline 一致，不得误报：{:?}",
            collect(&window)
        );
    }

    #[test]
    fn a_panel_without_any_focus_target_is_reported() {
        let mut window = window();
        let root = window.tree().root();
        let empty = NodeBuilder::boxed()
            .focus_scope(FocusScopeSpec {
                roving: Some(Axis::Y),
                trap: false,
                initial: InitialFocus::FirstFocusable,
                restore: RestoreFocus::Previous,
            })
            .build(window.tree_mut(), root)
            .expect("挂载空面板");
        NodeBuilder::boxed()
            .build(window.tree_mut(), empty)
            .expect("挂载不可聚焦子项");

        assert_eq!(
            collect(&window),
            vec![FocusDiagnostic {
                node: empty,
                kind: FocusDiagnosticKind::PanelNotFocusable
            }],
            "无任何可聚焦目标的面板/容器必须报告"
        );

        let button = NodeBuilder::boxed()
            .on_click(Action::custom("focus.diagnostics.panel"))
            .focus(FocusBehavior::Programmatic)
            .build(window.tree_mut(), empty)
            .expect("挂载可聚焦子项");
        assert!(
            collect(&window).is_empty(),
            "面板有可聚焦子项时不得报告：{button:?}"
        );
    }

    #[test]
    fn a_trap_panel_whose_content_is_still_pending_is_not_reported() {
        let mut window = window();
        let root = window.tree().root();
        let content = NodeBuilder::boxed()
            .focus_scope(FocusScopeSpec {
                roving: None,
                trap: true,
                initial: InitialFocus::FirstFocusable,
                restore: RestoreFocus::Previous,
            })
            .build(window.tree_mut(), root)
            .expect("挂载 trap 面板");
        window.tree_mut().set_scope_slot(
            content,
            crate::focus::scope::ScopeSlot {
                pending_initial: true,
                ..crate::focus::scope::ScopeSlot::default()
            },
        );

        assert!(
            collect(&window).is_empty(),
            "内容尚未就绪的 pending 作用域不得报告 PanelNotFocusable：{:?}",
            collect(&window)
        );
    }
}
