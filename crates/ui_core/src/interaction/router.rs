use ahash::AHashMap;
use smol_str::SmolStr;

use crate::{
    app::Window,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta},
    interaction::{
        focus::{FocusManager, is_same_or_ancestor},
        popup::PopupStack,
    },
    math::{LogicalPoint, LogicalRect, px},
    style::Cursor,
    tree::{DomTree, NodeId, scroll::ScrollStore},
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

pub type EventHandler = Box<dyn FnMut(&DispatchedEvent, &mut Window) -> Propagation>;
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
        handler: impl FnMut(&DispatchedEvent, &mut Window) -> Propagation + 'static,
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

    pub(crate) fn set_pressed_node(&mut self, node: Option<NodeId>) {
        self.pressed_node = node;
    }

    pub fn last_click_count(&self) -> u8 {
        self.click_count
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
        self.editor_change_handlers
            .retain(|&n, _| !is_same_or_ancestor(tree, removed, n));
    }

    fn take_handlers(&mut self, node: NodeId) -> Option<Vec<(EventPhase, EventHandler)>> {
        self.handlers.remove(&node)
    }

    fn restore_handlers(
        &mut self,
        tree: &DomTree,
        node: NodeId,
        list: Vec<(EventPhase, EventHandler)>,
    ) {
        if !tree.is_alive(node) {
            return;
        }
        if let Some(existing) = self.handlers.get_mut(&node) {
            let mut merged = list;
            merged.append(existing);
            *existing = merged;
        } else {
            self.handlers.insert(node, list);
        }
    }
}

pub(crate) fn dispatch_window_input(window: &mut Window, input: &InputKind) -> DispatchOutcome {
    let focus_before = window.interaction.focus.focused();
    match input {
        InputKind::PointerMove {
            position,
            modifiers,
        }
        | InputKind::PointerEnter {
            position,
            modifiers,
        } => {
            window.interaction.last_pointer_pos = *position;
            let (target, _) = resolve_pointer_target(window, *position);
            let hovered_changed = update_hover_chain(window, target, *position);
            let handled = target.is_some_and(|t| {
                dispatch_path(
                    window,
                    t,
                    RoutedEvent::PointerMove {
                        position: *position,
                        modifiers: *modifiers,
                    },
                )
            });
            let (_, cursor) = resolve_pointer_target(window, *position);
            DispatchOutcome {
                target,
                cursor,
                handled,
                focus_changed: window.interaction.focus.focused() != focus_before,
                scroll_changed: false,
                hovered_changed,
            }
        }
        InputKind::PointerLeave => {
            let pos = window.interaction.last_pointer_pos;
            let hovered_changed = update_hover_chain(window, None, pos);
            DispatchOutcome {
                hovered_changed,
                focus_changed: window.interaction.focus.focused() != focus_before,
                ..Default::default()
            }
        }
        InputKind::PointerDown {
            position,
            button,
            modifiers,
        } => {
            window.interaction.last_pointer_pos = *position;
            let hit = window.hitboxes.hit_test(*position);
            let hit_node = hit.map(|h| h.node);
            let initial_cursor = hit.map_or(Cursor::Default, |h| h.cursor);
            let (blocked_by_modal, dismissed) = window
                .interaction
                .popups
                .take_outside_click(&window.tree, hit_node);
            for (pid, _, cb) in dismissed {
                if let Some(mut f) = cb {
                    f(pid, window);
                }
            }
            if blocked_by_modal {
                return DispatchOutcome {
                    target: None,
                    cursor: initial_cursor,
                    handled: true,
                    focus_changed: window.interaction.focus.focused() != focus_before,
                    ..Default::default()
                };
            }
            let target = window
                .interaction
                .pointer_capture
                .filter(|&n| window.tree.is_alive(n))
                .or(hit_node);
            window.interaction.pressed_node = target;
            if let Some(t) = target {
                let prev_focus = window.interaction.focus.focused();
                let mut focus_candidate = Some(t);
                let mut focused_now = false;
                while let Some(cand) = focus_candidate {
                    if window.interaction.focus.focus(&window.tree, cand, false) {
                        focused_now = true;
                        break;
                    }
                    focus_candidate = window.tree.parent(cand);
                }
                if focused_now {
                    let next_focus = window.interaction.focus.focused();
                    emit_focus_diff(window, prev_focus, next_focus);
                }
            }
            let dt = (window.interaction.clock_s - window.interaction.last_down_time_s).max(0.0);
            let dx = position.x.value() - window.interaction.last_down_pos.x.value();
            let dy = position.y.value() - window.interaction.last_down_pos.y.value();
            if window.interaction.last_down_button == Some(*button)
                && dt <= 0.45
                && (dx * dx + dy * dy) <= 25.0
            {
                window.interaction.click_count =
                    window.interaction.click_count.saturating_add(1).min(3);
            } else {
                window.interaction.click_count = 1;
            }
            window.interaction.last_down_time_s = window.interaction.clock_s;
            window.interaction.last_down_pos = *position;
            window.interaction.last_down_button = Some(*button);
            let click_count = window.interaction.click_count;

            let handled = target.is_some_and(|t| {
                dispatch_path(
                    window,
                    t,
                    RoutedEvent::PointerDown {
                        position: *position,
                        button: *button,
                        modifiers: *modifiers,
                        click_count,
                    },
                )
            });
            let cursor = window
                .interaction
                .pointer_capture
                .filter(|&n| window.tree.is_alive(n))
                .and_then(|cap| window.tree.inherited_style(cap).map(|s| s.cursor))
                .unwrap_or(initial_cursor);
            DispatchOutcome {
                target,
                cursor,
                handled,
                focus_changed: window.interaction.focus.focused() != focus_before,
                scroll_changed: false,
                hovered_changed: false,
            }
        }
        InputKind::PointerUp {
            position,
            button,
            modifiers,
        } => {
            window.interaction.last_pointer_pos = *position;
            let (target, _) = resolve_pointer_target(window, *position);
            let handled_up = target.is_some_and(|t| {
                dispatch_path(
                    window,
                    t,
                    RoutedEvent::PointerUp {
                        position: *position,
                        button: *button,
                        modifiers: *modifiers,
                    },
                )
            });
            let pressed = window.interaction.pressed_node.take();
            let mut handled_click = false;
            if let (Some(p), Some(t)) = (pressed, target)
                && let Some(click_target) = lowest_common_ancestor(&window.tree, p, t)
            {
                let click_count = window.interaction.click_count.max(1);
                handled_click = dispatch_path(
                    window,
                    click_target,
                    RoutedEvent::Click {
                        position: *position,
                        button: *button,
                        modifiers: *modifiers,
                        click_count,
                    },
                );
            }
            window.interaction.pointer_capture = None;
            let (post_target, post_cursor) = resolve_pointer_target(window, *position);
            let hovered_changed = update_hover_chain(window, post_target, *position);
            DispatchOutcome {
                target,
                cursor: post_cursor,
                handled: handled_up || handled_click,
                focus_changed: window.interaction.focus.focused() != focus_before,
                scroll_changed: false,
                hovered_changed,
            }
        }
        InputKind::PointerCancel => {
            let cap = window.interaction.pointer_capture.take();
            let pressed = window.interaction.pressed_node.take();
            let target = cap.or(pressed);
            let handled =
                target.is_some_and(|t| dispatch_path(window, t, RoutedEvent::PointerCancel));
            let pos = window.interaction.last_pointer_pos;
            let (post_target, post_cursor) = resolve_pointer_target(window, pos);
            let hovered_changed = update_hover_chain(window, post_target, pos);
            DispatchOutcome {
                target,
                cursor: post_cursor,
                handled,
                focus_changed: window.interaction.focus.focused() != focus_before,
                scroll_changed: false,
                hovered_changed,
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
            let target = window.hitboxes.hit_test(*position).map(|h| h.node);
            let handled_event = target.is_some_and(|t| {
                dispatch_path(
                    window,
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
                route_scroll(&window.tree, &mut window.scroll, target, dx, dy)
            };
            DispatchOutcome {
                target,
                handled: handled_event || scroll_changed,
                focus_changed: window.interaction.focus.focused() != focus_before,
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
            if *code == KeyCode::Escape && !window.interaction.popups.is_empty() {
                let dismissed = window.interaction.popups.take_dismiss_top();
                if !dismissed.is_empty() {
                    for (pid, _, cb) in dismissed {
                        if let Some(mut f) = cb {
                            f(pid, window);
                        }
                    }
                    return DispatchOutcome {
                        handled: true,
                        focus_changed: window.interaction.focus.focused() != focus_before,
                        ..Default::default()
                    };
                }
            }
            if *code == KeyCode::Tab {
                let prev = window.interaction.focus.focused();
                let next = if modifiers.contains(Modifiers::SHIFT) {
                    window.interaction.focus.tab_prev(&window.tree)
                } else {
                    window.interaction.focus.tab_next(&window.tree)
                };
                if next != prev {
                    emit_focus_diff(window, prev, next);
                    let scroll_changed = window
                        .interaction
                        .focus
                        .reveal_focused(&window.tree, &mut window.scroll);
                    return DispatchOutcome {
                        target: next,
                        handled: true,
                        focus_changed: true,
                        scroll_changed,
                        ..Default::default()
                    };
                }
            }
            let target = window
                .interaction
                .focus
                .focused()
                .or_else(|| Some(window.tree.root()));
            let handled = target.is_some_and(|t| {
                dispatch_path(
                    window,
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
                focus_changed: window.interaction.focus.focused() != focus_before,
                ..Default::default()
            }
        }
        InputKind::Key {
            code,
            state: KeyState::Up,
            modifiers,
            ..
        } => {
            let target = window
                .interaction
                .focus
                .focused()
                .or_else(|| Some(window.tree.root()));
            let handled = target.is_some_and(|t| {
                dispatch_path(
                    window,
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
                focus_changed: window.interaction.focus.focused() != focus_before,
                ..Default::default()
            }
        }
        _ => DispatchOutcome::default(),
    }
}

pub(crate) fn emit_focus_diff(window: &mut Window, prev: Option<NodeId>, next: Option<NodeId>) {
    if let Some(old) = prev
        && window.tree.is_alive(old)
    {
        dispatch_path(window, old, RoutedEvent::FocusOut);
    }
    if let Some(new_node) = next
        && window.tree.is_alive(new_node)
    {
        dispatch_path(window, new_node, RoutedEvent::FocusIn);
    }
}

fn resolve_pointer_target(window: &Window, pos: LogicalPoint) -> (Option<NodeId>, Cursor) {
    if let Some(cap) = window.interaction.pointer_capture
        && window.tree.is_alive(cap)
    {
        let cursor = window
            .tree
            .inherited_style(cap)
            .map_or(Cursor::Default, |s| s.cursor);
        return (Some(cap), cursor);
    }
    let hit = window.hitboxes.hit_test(pos);
    if let Some(modal) = window.interaction.popups.top_modal()
        && let Some(h) = hit
        && !is_same_or_ancestor(&window.tree, modal.root, h.node)
    {
        return (None, Cursor::Default);
    }
    (
        hit.map(|h| h.node),
        hit.map_or(Cursor::Default, |h| h.cursor),
    )
}

fn update_hover_chain(window: &mut Window, target: Option<NodeId>, pos: LogicalPoint) -> bool {
    let mut next_chain = Vec::new();
    let mut cursor = target;
    while let Some(node) = cursor {
        next_chain.push(node);
        cursor = window.tree.parent(node);
    }
    next_chain.reverse();
    if next_chain == window.interaction.hovered_chain {
        return false;
    }
    let mut common = 0usize;
    while common < window.interaction.hovered_chain.len()
        && common < next_chain.len()
        && window.interaction.hovered_chain[common] == next_chain[common]
    {
        common += 1;
    }
    let leaving: Vec<NodeId> = window.interaction.hovered_chain[common..]
        .iter()
        .copied()
        .rev()
        .collect();
    let entering: Vec<NodeId> = next_chain[common..].to_vec();
    window.interaction.hovered_chain = next_chain;

    for node in leaving {
        invoke_node_handlers(
            window,
            node,
            node,
            EventPhase::Target,
            &RoutedEvent::PointerLeave,
        );
    }
    for node in entering {
        invoke_node_handlers(
            window,
            node,
            node,
            EventPhase::Target,
            &RoutedEvent::PointerEnter { position: pos },
        );
    }
    true
}

fn route_scroll(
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
            let consumed = state.apply_delta(LogicalPoint::new(px(remaining_x), px(remaining_y)));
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

fn dispatch_path(window: &mut Window, target: NodeId, event: RoutedEvent) -> bool {
    if !window.tree.is_alive(target) {
        return false;
    }
    let mut path = Vec::new();
    let mut cursor = Some(target);
    while let Some(node) = cursor {
        path.push(node);
        cursor = window.tree.parent(node);
    }
    path.reverse();

    let mut handled = false;
    for &node in &path[..path.len().saturating_sub(1)] {
        let prop = invoke_node_handlers(window, target, node, EventPhase::Capture, &event);
        if prop != Propagation::Continue {
            return true;
        }
    }
    let target_prop = invoke_node_handlers(window, target, target, EventPhase::Target, &event);
    if target_prop != Propagation::Continue {
        return true;
    }
    for &node in path[..path.len().saturating_sub(1)].iter().rev() {
        let prop = invoke_node_handlers(window, target, node, EventPhase::Bubble, &event);
        if prop != Propagation::Continue {
            handled = true;
            break;
        }
    }
    handled
}

fn invoke_node_handlers(
    window: &mut Window,
    target: NodeId,
    current: NodeId,
    phase: EventPhase,
    event: &RoutedEvent,
) -> Propagation {
    if !window.tree.is_alive(current) {
        return Propagation::Continue;
    }
    let Some(mut list) = window.interaction.take_handlers(current) else {
        return Propagation::Continue;
    };
    let current_rect = window.node_screen_rect(current);
    let dispatched = DispatchedEvent {
        target,
        current,
        phase,
        event: event.clone(),
        current_rect,
    };
    let mut result = Propagation::Continue;
    for (h_phase, handler) in &mut list {
        if *h_phase != phase {
            continue;
        }
        let p = handler(&dispatched, window);
        match p {
            Propagation::Continue => {}
            Propagation::Stop => {
                result = Propagation::Stop;
            }
            Propagation::StopImmediate => {
                result = Propagation::StopImmediate;
                break;
            }
        }
    }
    window
        .interaction
        .restore_handlers(&window.tree, current, list);
    result
}

fn lowest_common_ancestor(tree: &DomTree, a: NodeId, b: NodeId) -> Option<NodeId> {
    if !tree.is_alive(a) || !tree.is_alive(b) {
        return None;
    }
    if a == b {
        return Some(a);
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
