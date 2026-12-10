use ahash::{AHashMap, AHashSet};
use smol_str::SmolStr;

use crate::{
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta},
    interaction::{
        focus::{FocusManager, is_same_or_ancestor},
        popup::PopupStack,
    },
    math::{LogicalPoint, LogicalRect, px},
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
        click_count: u8,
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
        click_count: u8,
    },
    KeyDown {
        key: KeyCode,
        modifiers: Modifiers,
        repeat: bool,
        text: Option<SmolStr>,
    },
    KeyUp {
        key: KeyCode,
        modifiers: Modifiers,
    },
    FocusIn,
    FocusOut,
    Scroll {
        position: LogicalPoint,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    },
}

#[derive(Clone, Debug)]
pub struct DispatchedEvent {
    pub target: NodeId,
    pub current: NodeId,
    pub phase: EventPhase,
    pub event: RoutedEvent,
    pub current_rect: LogicalRect,
}

pub type EventHandler = Box<dyn FnMut(&DispatchedEvent) -> Propagation>;
pub type EditorChangeHandler = Box<dyn FnMut(&str)>;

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
    clock_s: f64,
    last_down_time_s: f64,
    last_down_pos: LogicalPoint,
    last_down_button: Option<PointerButton>,
    click_count: u8,
    handlers: AHashMap<NodeId, Vec<(EventPhase, EventHandler)>>,
    editor_change_handlers: AHashMap<NodeId, Vec<EditorChangeHandler>>,
    auto_capture_nodes: AHashSet<NodeId>,
}

impl InteractionEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_clock(&mut self, now_s: f64) {
        self.clock_s = now_s;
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
        self.editor_change_handlers.remove(&node);
    }

    pub fn on_editor_change(&mut self, node: NodeId, handler: impl FnMut(&str) + 'static) {
        self.editor_change_handlers
            .entry(node)
            .or_default()
            .push(Box::new(handler));
    }

    pub fn emit_editor_change(&mut self, node: NodeId, text: &str) {
        let Some(mut list) = self.editor_change_handlers.remove(&node) else {
            return;
        };
        for cb in &mut list {
            cb(text);
        }
        if let Some(existing) = self.editor_change_handlers.get_mut(&node) {
            let mut merged = list;
            merged.append(existing);
            *existing = merged;
        } else {
            self.editor_change_handlers.insert(node, list);
        }
    }

    pub fn pressed_node(&self) -> Option<NodeId> {
        self.pressed_node
    }

    pub fn last_click_count(&self) -> u8 {
        self.click_count
    }

    pub fn capture_pointer(&mut self, node: NodeId) {
        self.pointer_capture = Some(node);
    }

    pub fn enable_pointer_capture_on_down(&mut self, node: NodeId) {
        self.auto_capture_nodes.insert(node);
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
        self.editor_change_handlers
            .retain(|&n, _| !is_same_or_ancestor(tree, removed, n));
        self.auto_capture_nodes
            .retain(|&n| !is_same_or_ancestor(tree, removed, n));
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
                let hovered_changed = self.update_hover_chain(tree, scroll, target, *position);
                let handled = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        scroll,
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
                let hovered_changed =
                    self.update_hover_chain(tree, scroll, None, self.last_pointer_pos);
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
                let mut target = self
                    .pointer_capture
                    .filter(|&n| tree.is_alive(n))
                    .or(hit_node);
                if self.pointer_capture.is_none()
                    && let Some(t) = target
                {
                    let mut cur = Some(t);
                    while let Some(n) = cur {
                        if self.auto_capture_nodes.contains(&n) {
                            self.pointer_capture = Some(n);
                            target = Some(n);
                            break;
                        }
                        cur = tree.parent(n);
                    }
                }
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
                        self.emit_focus_diff(tree, scroll, prev_focus, self.focus.focused());
                    }
                }
                let dt = (self.clock_s - self.last_down_time_s).max(0.0);
                let dx = position.x.value() - self.last_down_pos.x.value();
                let dy = position.y.value() - self.last_down_pos.y.value();
                if self.last_down_button == Some(*button)
                    && dt <= 0.45
                    && (dx * dx + dy * dy) <= 25.0
                {
                    self.click_count = self.click_count.saturating_add(1).min(3);
                } else {
                    self.click_count = 1;
                }
                self.last_down_time_s = self.clock_s;
                self.last_down_pos = *position;
                self.last_down_button = Some(*button);
                let click_count = self.click_count;

                let handled = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        scroll,
                        t,
                        RoutedEvent::PointerDown {
                            position: *position,
                            button: *button,
                            modifiers: *modifiers,
                            click_count,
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
                        scroll,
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
                    && let Some(click_target) = lowest_common_ancestor(tree, p, t)
                {
                    handled_click = self.dispatch_path(
                        tree,
                        scroll,
                        click_target,
                        RoutedEvent::Click {
                            position: *position,
                            button: *button,
                            modifiers: *modifiers,
                            click_count: self.click_count.max(1),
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
                let handled = target.is_some_and(|t| {
                    self.dispatch_path(tree, scroll, t, RoutedEvent::PointerCancel)
                });
                DispatchOutcome {
                    target,
                    handled,
                    ..Default::default()
                }
            }
            InputKind::Scroll {
                position,
                delta,
                modifiers,
                ..
            } => {
                let (dx, dy) = match *delta {
                    ScrollDelta::Pixels(p) => (p.x.value(), p.y.value()),
                    ScrollDelta::Lines { x, y } => (x * 40.0, y * 40.0),
                };
                let target = hitboxes.hit_test(*position).map(|h| h.node);
                let handled_event = target.is_some_and(|t| {
                    self.dispatch_path(
                        tree,
                        scroll,
                        t,
                        RoutedEvent::Scroll {
                            position: *position,
                            delta_x: dx,
                            delta_y: dy,
                            modifiers: *modifiers,
                        },
                    )
                });
                let scroll_changed = if handled_event {
                    false
                } else {
                    self.route_scroll(tree, scroll, target, dx, dy)
                };
                DispatchOutcome {
                    target,
                    handled: handled_event || scroll_changed,
                    scroll_changed,
                    ..Default::default()
                }
            }
            InputKind::Key {
                code,
                state: KeyState::Down,
                modifiers,
                repeat,
                text,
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
                        self.emit_focus_diff(tree, scroll, prev, next);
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
                        scroll,
                        t,
                        RoutedEvent::KeyDown {
                            key: *code,
                            modifiers: *modifiers,
                            repeat: *repeat,
                            text: text.clone(),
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
                        scroll,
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
        scroll: &ScrollStore,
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
            self.invoke_node_handlers(
                tree,
                scroll,
                node,
                node,
                EventPhase::Target,
                &RoutedEvent::PointerLeave,
            );
        }
        for node in entering {
            self.invoke_node_handlers(
                tree,
                scroll,
                node,
                node,
                EventPhase::Target,
                &RoutedEvent::PointerEnter { position: pos },
            );
        }
        true
    }

    fn emit_focus_diff(
        &mut self,
        tree: &DomTree,
        scroll: &ScrollStore,
        prev: Option<NodeId>,
        next: Option<NodeId>,
    ) {
        if let Some(old) = prev
            && tree.is_alive(old)
        {
            self.dispatch_path(tree, scroll, old, RoutedEvent::FocusOut);
        }
        if let Some(new_node) = next
            && tree.is_alive(new_node)
        {
            self.dispatch_path(tree, scroll, new_node, RoutedEvent::FocusIn);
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

    fn dispatch_path(
        &mut self,
        tree: &DomTree,
        scroll: &ScrollStore,
        target: NodeId,
        event: RoutedEvent,
    ) -> bool {
        let mut path = Vec::new();
        let mut cursor = Some(target);
        while let Some(node) = cursor {
            path.push(node);
            cursor = tree.parent(node);
        }
        path.reverse();

        let mut handled = false;
        for &node in &path[..path.len().saturating_sub(1)] {
            let prop =
                self.invoke_node_handlers(tree, scroll, target, node, EventPhase::Capture, &event);
            if prop != Propagation::Continue {
                return true;
            }
        }
        let target_prop =
            self.invoke_node_handlers(tree, scroll, target, target, EventPhase::Target, &event);
        if target_prop != Propagation::Continue {
            return true;
        }
        for &node in path[..path.len().saturating_sub(1)].iter().rev() {
            let prop =
                self.invoke_node_handlers(tree, scroll, target, node, EventPhase::Bubble, &event);
            if prop != Propagation::Continue {
                handled = true;
                break;
            }
        }
        handled
    }

    fn invoke_node_handlers(
        &mut self,
        tree: &DomTree,
        scroll: &ScrollStore,
        target: NodeId,
        current: NodeId,
        phase: EventPhase,
        event: &RoutedEvent,
    ) -> Propagation {
        let Some(list) = self.handlers.get_mut(&current) else {
            return Propagation::Continue;
        };
        let mut current_rect = tree
            .geometry(current)
            .map_or(LogicalRect::ZERO, |g| g.world_rect);
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        let mut anc = tree.parent(current);
        let mut guard = 0usize;
        while let Some(a) = anc {
            guard += 1;
            if guard > 4096 {
                break;
            }
            if let Some(s) = scroll.get(a) {
                sx += s.offset.x.value();
                sy += s.offset.y.value();
            }
            anc = tree.parent(a);
        }
        current_rect.origin.x = px(current_rect.origin.x.value() - sx);
        current_rect.origin.y = px(current_rect.origin.y.value() - sy);
        let dispatched = DispatchedEvent {
            target,
            current,
            phase,
            event: event.clone(),
            current_rect,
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

fn lowest_common_ancestor(tree: &DomTree, a: NodeId, b: NodeId) -> Option<NodeId> {
    if a == b {
        return tree.is_alive(a).then_some(a);
    }
    if tree.is_ancestor(a, b) {
        return Some(a);
    }
    if tree.is_ancestor(b, a) {
        return Some(b);
    }
    let mut cur = tree.parent(a);
    let mut guard = 0usize;
    while let Some(cand) = cur {
        guard += 1;
        if guard > 4096 {
            break;
        }
        if tree.is_ancestor(cand, b) {
            return Some(cand);
        }
        cur = tree.parent(cand);
    }
    None
}
