use ahash::AHashMap;

use crate::{
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta},
    interaction::{
        focus::{FocusManager, is_same_or_ancestor},
        popup::PopupStack,
    },
    math::{LogicalPoint, px},
    style::Cursor,
    tree::{DomTree, NodeId, hitbox::HitboxList, scroll::ScrollStore},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventPhase {
    Capture,
    Target,
    Bubble,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Propagation {
    #[default]
    Continue,
    Stop,
    StopImmediate,
}

#[derive(Clone, Debug)]
pub enum RoutedEvent {
    PointerEnter {
        position: LogicalPoint,
    },
    PointerLeave,
    PointerMove {
        position: LogicalPoint,
        modifiers: Modifiers,
    },
    PointerDown {
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
    },
    PointerUp {
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
    },
    PointerCancel,
    Click {
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
    },
    KeyDown {
        key: KeyCode,
        modifiers: Modifiers,
        repeat: bool,
    },
    KeyUp {
        key: KeyCode,
        modifiers: Modifiers,
    },
    FocusIn,
    FocusOut,
    Scroll {
        delta_x: f32,
        delta_y: f32,
    },
}

#[derive(Clone, Debug)]
pub struct DispatchedEvent {
    pub target: NodeId,
    pub current: NodeId,
    pub phase: EventPhase,
    pub event: RoutedEvent,
}

pub type EventHandler = Box<dyn FnMut(&DispatchedEvent) -> Propagation>;

#[derive(Clone, Debug, Default)]
pub struct DispatchOutcome {
    pub target: Option<NodeId>,
    pub cursor: Cursor,
    pub handled: bool,
    pub focus_changed: bool,
    pub scroll_changed: bool,
    pub hovered_changed: bool,
}

#[derive(Default)]
pub struct InteractionEngine {
    pub focus: FocusManager,
    pub popups: PopupStack,
    hovered_chain: Vec<NodeId>,
    pointer_capture: Option<NodeId>,
    pressed_node: Option<NodeId>,
    last_pointer_pos: LogicalPoint,
    handlers: AHashMap<NodeId, Vec<(EventPhase, EventHandler)>>,
}

impl InteractionEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_event(
        &mut self,
        node: NodeId,
        phase: EventPhase,
        handler: impl FnMut(&DispatchedEvent) -> Propagation + 'static,
    ) {
        self.handlers
            .entry(node)
            .or_default()
            .push((phase, Box::new(handler)));
    }

    pub fn remove_handlers(&mut self, node: NodeId) {
        self.handlers.remove(&node);
    }

    pub fn capture_pointer(&mut self, node: NodeId) {
        self.pointer_capture = Some(node);
    }

    pub fn release_pointer(&mut self, node: NodeId) {
        if self.pointer_capture == Some(node) {
            self.pointer_capture = None;
        }
    }

    pub fn pointer_capture(&self) -> Option<NodeId> {
        self.pointer_capture
    }

    pub fn hovered_nodes(&self) -> &[NodeId] {
        &self.hovered_chain
    }

    pub fn is_hovered(&self, node: NodeId) -> bool {
        self.hovered_chain.contains(&node)
    }

    pub fn on_node_removed(&mut self, tree: &DomTree, removed: NodeId) {
        self.focus.on_node_removed(tree, removed);
        if let Some(cap) = self.pointer_capture
            && is_same_or_ancestor(tree, removed, cap)
        {
            self.pointer_capture = None;
        }
        if let Some(pressed) = self.pressed_node
            && is_same_or_ancestor(tree, removed, pressed)
        {
            self.pressed_node = None;
        }
        self.hovered_chain
            .retain(|&n| !is_same_or_ancestor(tree, removed, n));
        self.handlers
            .retain(|&n, _| !is_same_or_ancestor(tree, removed, n));
    }

    pub fn dispatch_input(
        &mut self,
        tree: &DomTree,
        hitboxes: &HitboxList,
        scroll: &mut ScrollStore,
        input: &InputKind,
    ) -> DispatchOutcome {
        match input {
            InputKind::PointerMove {
                position,
                modifiers,
            }
            | InputKind::PointerEnter {
                position,
                modifiers,
            } => {
                self.last_pointer_pos = *position;
                let (target, cursor) = self.resolve_pointer_target(tree, hitboxes, *position);
                let hovered_changed = self.update_hover_chain(tree, target, *position);
                let handled = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        t,
                        RoutedEvent::PointerMove {
                            position: *position,
                            modifiers: *modifiers,
                        },
                    )
                });
                DispatchOutcome {
                    target,
                    cursor,
                    handled,
                    focus_changed: false,
                    scroll_changed: false,
                    hovered_changed,
                }
            }
            InputKind::PointerLeave => {
                let hovered_changed = self.update_hover_chain(tree, None, self.last_pointer_pos);
                DispatchOutcome {
                    hovered_changed,
                    ..Default::default()
                }
            }
            InputKind::PointerDown {
                position,
                button,
                modifiers,
            } => {
                self.last_pointer_pos = *position;
                let hit = hitboxes.hit_test(*position);
                let hit_node = hit.map(|h| h.node);
                let cursor = hit.map_or(Cursor::Default, |h| h.cursor);
                let (blocked_by_modal, _) = self.popups.handle_outside_click(tree, hit_node);
                if blocked_by_modal {
                    return DispatchOutcome {
                        target: None,
                        cursor,
                        handled: true,
                        ..Default::default()
                    };
                }
                let target = self
                    .pointer_capture
                    .filter(|&n| tree.is_alive(n))
                    .or(hit_node);
                self.pressed_node = target;
                let mut focus_changed = false;
                if let Some(t) = target {
                    let prev_focus = self.focus.focused();
                    let mut focus_candidate = Some(t);
                    while let Some(cand) = focus_candidate {
                        if self.focus.focus(tree, cand, false) {
                            focus_changed = true;
                            break;
                        }
                        focus_candidate = tree.parent(cand);
                    }
                    if focus_changed {
                        self.emit_focus_diff(tree, prev_focus, self.focus.focused());
                    }
                }
                let handled = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        t,
                        RoutedEvent::PointerDown {
                            position: *position,
                            button: *button,
                            modifiers: *modifiers,
                        },
                    )
                });
                DispatchOutcome {
                    target,
                    cursor,
                    handled,
                    focus_changed,
                    scroll_changed: false,
                    hovered_changed: false,
                }
            }
            InputKind::PointerUp {
                position,
                button,
                modifiers,
            } => {
                self.last_pointer_pos = *position;
                let (target, cursor) = self.resolve_pointer_target(tree, hitboxes, *position);
                let handled_up = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        t,
                        RoutedEvent::PointerUp {
                            position: *position,
                            button: *button,
                            modifiers: *modifiers,
                        },
                    )
                });
                let pressed = self.pressed_node.take();
                let mut handled_click = false;
                if let (Some(p), Some(t)) = (pressed, target)
                    && (p == t || tree.is_ancestor(p, t) || tree.is_ancestor(t, p))
                {
                    let click_target = if tree.is_ancestor(t, p) { t } else { p };
                    handled_click = self.dispatch_path(
                        tree,
                        click_target,
                        RoutedEvent::Click {
                            position: *position,
                            button: *button,
                            modifiers: *modifiers,
                        },
                    );
                }
                self.pointer_capture = None;
                DispatchOutcome {
                    target,
                    cursor,
                    handled: handled_up || handled_click,
                    ..Default::default()
                }
            }
            InputKind::PointerCancel => {
                let target = self.pointer_capture.take().or(self.pressed_node.take());
                let handled =
                    target.is_some_and(|t| self.dispatch_path(tree, t, RoutedEvent::PointerCancel));
                DispatchOutcome {
                    target,
                    handled,
                    ..Default::default()
                }
            }
            InputKind::Scroll {
                position, delta, ..
            } => {
                let (dx, dy) = match *delta {
                    ScrollDelta::Pixels(p) => (p.x.value(), p.y.value()),
                    ScrollDelta::Lines { x, y } => (x * 40.0, y * 40.0),
                };
                let target = hitboxes.hit_test(*position).map(|h| h.node);
                let scroll_changed = self.route_scroll(tree, scroll, target, dx, dy);
                let handled = scroll_changed
                    || target.is_some_and(|t| {
                        self.dispatch_path(
                            tree,
                            t,
                            RoutedEvent::Scroll {
                                delta_x: dx,
                                delta_y: dy,
                            },
                        )
                    });
                DispatchOutcome {
                    target,
                    handled,
                    scroll_changed,
                    ..Default::default()
                }
            }
            InputKind::Key {
                code,
                state: KeyState::Down,
                modifiers,
                repeat,
                ..
            } => {
                if *code == KeyCode::Escape && !self.popups.is_empty() {
                    let dismissed = self.popups.dismiss_top();
                    if !dismissed.is_empty() {
                        return DispatchOutcome {
                            handled: true,
                            ..Default::default()
                        };
                    }
                }
                if *code == KeyCode::Tab {
                    let prev = self.focus.focused();
                    let next = if modifiers.contains(Modifiers::SHIFT) {
                        self.focus.tab_prev(tree)
                    } else {
                        self.focus.tab_next(tree)
                    };
                    if next != prev {
                        self.emit_focus_diff(tree, prev, next);
                        let scroll_changed = self.focus.reveal_focused(tree, scroll);
                        return DispatchOutcome {
                            target: next,
                            handled: true,
                            focus_changed: true,
                            scroll_changed,
                            ..Default::default()
                        };
                    }
                }
                let target = self.focus.focused().or_else(|| Some(tree.root()));
                let handled = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        t,
                        RoutedEvent::KeyDown {
                            key: *code,
                            modifiers: *modifiers,
                            repeat: *repeat,
                        },
                    )
                });
                DispatchOutcome {
                    target,
                    handled,
                    ..Default::default()
                }
            }
            InputKind::Key {
                code,
                state: KeyState::Up,
                modifiers,
                ..
            } => {
                let target = self.focus.focused().or_else(|| Some(tree.root()));
                let handled = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        t,
                        RoutedEvent::KeyUp {
                            key: *code,
                            modifiers: *modifiers,
                        },
                    )
                });
                DispatchOutcome {
                    target,
                    handled,
                    ..Default::default()
                }
            }
            _ => DispatchOutcome::default(),
        }
    }

    fn resolve_pointer_target(
        &self,
        tree: &DomTree,
        hitboxes: &HitboxList,
        pos: LogicalPoint,
    ) -> (Option<NodeId>, Cursor) {
        if let Some(cap) = self.pointer_capture
            && tree.is_alive(cap)
        {
            let cursor = tree
                .inherited_style(cap)
                .map_or(Cursor::Default, |s| s.cursor);
            return (Some(cap), cursor);
        }
        let hit = hitboxes.hit_test(pos);
        if let Some(modal) = self.popups.top_modal()
            && let Some(h) = hit
            && !is_same_or_ancestor(tree, modal.root, h.node)
        {
            return (None, Cursor::Default);
        }
        (
            hit.map(|h| h.node),
            hit.map_or(Cursor::Default, |h| h.cursor),
        )
    }

    fn update_hover_chain(
        &mut self,
        tree: &DomTree,
        target: Option<NodeId>,
        pos: LogicalPoint,
    ) -> bool {
        let mut next_chain = Vec::new();
        let mut cursor = target;
        while let Some(node) = cursor {
            next_chain.push(node);
            cursor = tree.parent(node);
        }
        next_chain.reverse();
        if next_chain == self.hovered_chain {
            return false;
        }
        let mut common = 0usize;
        while common < self.hovered_chain.len()
            && common < next_chain.len()
            && self.hovered_chain[common] == next_chain[common]
        {
            common += 1;
        }
        let leaving: Vec<NodeId> = self.hovered_chain[common..].iter().copied().rev().collect();
        let entering: Vec<NodeId> = next_chain[common..].to_vec();
        self.hovered_chain = next_chain;

        for node in leaving {
            self.invoke_node_handlers(node, node, EventPhase::Target, &RoutedEvent::PointerLeave);
        }
        for node in entering {
            self.invoke_node_handlers(
                node,
                node,
                EventPhase::Target,
                &RoutedEvent::PointerEnter { position: pos },
            );
        }
        true
    }

    fn emit_focus_diff(&mut self, tree: &DomTree, prev: Option<NodeId>, next: Option<NodeId>) {
        if let Some(old) = prev
            && tree.is_alive(old)
        {
            self.dispatch_path(tree, old, RoutedEvent::FocusOut);
        }
        if let Some(new_node) = next
            && tree.is_alive(new_node)
        {
            self.dispatch_path(tree, new_node, RoutedEvent::FocusIn);
        }
    }

    fn route_scroll(
        &self,
        tree: &DomTree,
        scroll: &mut ScrollStore,
        target: Option<NodeId>,
        dx: f32,
        dy: f32,
    ) -> bool {
        let mut cursor = target;
        let mut remaining_x = dx;
        let mut remaining_y = dy;
        let mut any_scrolled = false;
        while let Some(node) = cursor {
            if let Some(state) = scroll.get_mut(node) {
                let consumed =
                    state.apply_delta(LogicalPoint::new(px(remaining_x), px(remaining_y)));
                let consumed_x = consumed.x.value();
                let consumed_y = consumed.y.value();
                if consumed_x.abs() > 1e-4 || consumed_y.abs() > 1e-4 {
                    any_scrolled = true;
                    remaining_x -= consumed_x;
                    remaining_y -= consumed_y;
                    if remaining_x.abs() <= 1e-3 && remaining_y.abs() <= 1e-3 {
                        break;
                    }
                }
            }
            cursor = tree.parent(node);
        }
        any_scrolled
    }

    fn dispatch_path(&mut self, tree: &DomTree, target: NodeId, event: RoutedEvent) -> bool {
        let mut path = Vec::new();
        let mut cursor = Some(target);
        while let Some(node) = cursor {
            path.push(node);
            cursor = tree.parent(node);
        }
        path.reverse();

        let mut handled = false;
        for &node in &path[..path.len().saturating_sub(1)] {
            let prop = self.invoke_node_handlers(target, node, EventPhase::Capture, &event);
            if prop != Propagation::Continue {
                return true;
            }
        }
        let target_prop = self.invoke_node_handlers(target, target, EventPhase::Target, &event);
        if target_prop != Propagation::Continue {
            return true;
        }
        for &node in path[..path.len().saturating_sub(1)].iter().rev() {
            let prop = self.invoke_node_handlers(target, node, EventPhase::Bubble, &event);
            if prop != Propagation::Continue {
                handled = true;
                break;
            }
        }
        handled
    }

    fn invoke_node_handlers(
        &mut self,
        target: NodeId,
        current: NodeId,
        phase: EventPhase,
        event: &RoutedEvent,
    ) -> Propagation {
        let Some(list) = self.handlers.get_mut(&current) else {
            return Propagation::Continue;
        };
        let dispatched = DispatchedEvent {
            target,
            current,
            phase,
            event: event.clone(),
        };
        let mut result = Propagation::Continue;
        for (h_phase, handler) in list.iter_mut() {
            if *h_phase != phase {
                continue;
            }
            let p = handler(&dispatched);
            match p {
                Propagation::Continue => {}
                Propagation::Stop => {
                    result = Propagation::Stop;
                }
                Propagation::StopImmediate => {
                    return Propagation::StopImmediate;
                }
            }
        }
        result
    }
}
