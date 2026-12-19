use ahash::AHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    app::Window,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    style::Cursor,
    tree::{DomTree, FocusPolicy, NodeId, ScrollAxes, ScrollStore},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusTrapEntry {
    pub trap_root: NodeId,
    pub restore_focus: Option<NodeId>,
    pub restore_visible: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FocusManager {
    focused: Option<NodeId>,
    trap_stack: Vec<FocusTrapEntry>,
    focus_visible: bool,
}

impl FocusManager {
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }
    pub fn focus_visible(&self) -> bool {
        self.focus_visible
    }
    pub fn trap_depth(&self) -> usize {
        self.trap_stack.len()
    }
    pub fn push_trap(&mut self, trap_root: NodeId) {
        if self.active_trap() == Some(trap_root) {
            return;
        }
        self.trap_stack.push(FocusTrapEntry {
            trap_root,
            restore_focus: self.focused,
            restore_visible: self.focus_visible,
        });
    }
    pub fn pop_trap(
        &mut self,
        trap_root: NodeId,
        tree: &DomTree,
    ) -> (Option<NodeId>, Option<NodeId>) {
        let Some(pos) = self
            .trap_stack
            .iter()
            .rposition(|e| e.trap_root == trap_root)
        else {
            return (self.focused, self.focused);
        };
        let entry = self.trap_stack.remove(pos);
        let prev = self.focused;
        if pos == self.trap_stack.len() {
            if let Some(rf) = entry.restore_focus
                && self.can_focus(tree, rf)
            {
                (self.focused, self.focus_visible) = (Some(rf), entry.restore_visible);
            } else if self.focused.is_some_and(|f| !self.can_focus(tree, f)) {
                (self.focused, self.focus_visible) = (None, false);
            }
        }
        (prev, self.focused)
    }
    pub fn active_trap(&self) -> Option<NodeId> {
        self.trap_stack.last().map(|e| e.trap_root)
    }
    fn can_focus(&self, tree: &DomTree, node: NodeId) -> bool {
        let trapped = self
            .active_trap()
            .is_some_and(|t| tree.is_alive(t) && !tree.is_same_or_ancestor(t, node));
        tree.is_alive(node)
            && tree.is_effectively_visible(node)
            && tree.inherited_style(node).is_none_or(|s| s.enabled)
            && tree
                .rare(node)
                .is_some_and(|r| r.focus_policy != FocusPolicy::None)
            && !trapped
    }
    pub fn focus(&mut self, tree: &DomTree, node: NodeId, kbd: bool) -> bool {
        if !self.can_focus(tree, node) {
            return false;
        }
        let changed = self.focused != Some(node) || self.focus_visible != kbd;
        (self.focused, self.focus_visible) = (Some(node), kbd);
        changed
    }
    pub fn blur(&mut self) -> bool {
        self.focus_visible = false;
        self.focused.take().is_some()
    }
    pub(crate) fn on_removed(&mut self, pred: &dyn Fn(NodeId) -> bool) {
        if self.focused.is_some_and(pred) {
            (self.focused, self.focus_visible) = (None, false);
        }
        for e in &mut self.trap_stack {
            if e.restore_focus.is_some_and(pred) {
                e.restore_focus = None;
            }
        }
        let top_removed = self
            .trap_stack
            .last()
            .filter(|e| pred(e.trap_root))
            .copied();
        self.trap_stack.retain(|e| !pred(e.trap_root));
        if let Some(top) = top_removed
            && self.focused.is_none()
            && let Some(rf) = top.restore_focus
            && !pred(rf)
        {
            (self.focused, self.focus_visible) = (Some(rf), top.restore_visible);
        }
    }
    pub fn reveal_focused(&self, tree: &DomTree, scroll: &mut ScrollStore) -> bool {
        self.focused.is_some_and(|f| reveal_node(tree, scroll, f))
    }
    fn tab_step(&mut self, tree: &DomTree, fwd: bool) -> Option<NodeId> {
        let root = self
            .active_trap()
            .filter(|&t| tree.is_alive(t))
            .unwrap_or_else(|| tree.root());
        let mut stops = Vec::new();
        collect_tab_stops(tree, root, &mut stops);
        if stops.is_empty() {
            (self.focused, self.focus_visible) = (None, false);
            return None;
        }
        let idx = match self
            .focused
            .and_then(|f| stops.iter().position(|&n| n == f))
        {
            Some(i) => (i + if fwd { 1 } else { stops.len() - 1 }) % stops.len(),
            None => {
                if fwd {
                    0
                } else {
                    stops.len() - 1
                }
            }
        };
        (self.focused, self.focus_visible) = (Some(stops[idx]), true);
        Some(stops[idx])
    }
}

fn collect_tab_stops(tree: &DomTree, node: NodeId, out: &mut Vec<NodeId>) {
    if tree
        .layout_style(node)
        .is_some_and(|s| s.taffy.display == taffy::style::Display::None)
        || tree
            .inherited_style(node)
            .is_some_and(|s| !s.enabled || !s.visible)
    {
        return;
    }
    if tree
        .rare(node)
        .is_some_and(|r| r.focus_policy == FocusPolicy::TabStop)
    {
        out.push(node);
    }
    tree.children_slice(node)
        .iter()
        .for_each(|&c| collect_tab_stops(tree, c, out));
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OverlayLayer {
    #[default]
    Floating = 0,
    HoverCard = 1,
    Modal = 2,
    Toast = 3,
    Tooltip = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PopupId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupKind {
    Popover,
    Modal { dismissible: bool },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupSide {
    #[default]
    Bottom,
    Top,
    Right,
    Left,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PopupPlacement {
    pub anchor: LogicalRect,
    pub side: PopupSide,
    pub align: PopupAlign,
    pub offset: f32,
    pub margin: f32,
}

impl PopupPlacement {
    pub fn compute_origin(self, popup: LogicalSize, vp: LogicalSize) -> LogicalPoint {
        use crate::math::{fin_f32, nn_f32};
        let (pw, ph, vw, vh) = (
            nn_f32(popup.width.0),
            nn_f32(popup.height.0),
            nn_f32(vp.width.0),
            nn_f32(vp.height.0),
        );
        let (m, off) = (nn_f32(self.margin), fin_f32(self.offset, 0.0));
        let (ax, ay, aw, ah) = (
            fin_f32(self.anchor.origin.x.0, 0.0),
            fin_f32(self.anchor.origin.y.0, 0.0),
            nn_f32(self.anchor.size.width.0),
            nn_f32(self.anchor.size.height.0),
        );
        let axis = |a: f32, aspan: f32, pspan: f32, vspan: f32, after_pref: bool| {
            let (after, before) = (a + aspan + off, a - pspan - off);
            let pick = if after_pref {
                after + pspan + m <= vspan || before < m
            } else {
                before < m && after + pspan + m <= vspan
            };
            if pick { after } else { before }
        };
        let align = |a: f32, aspan: f32, pspan: f32| match self.align {
            PopupAlign::Start => a,
            PopupAlign::Center => a + (aspan - pspan) * 0.5,
            PopupAlign::End => a + aspan - pspan,
        };
        let (x, y) = match self.side {
            PopupSide::Bottom => (align(ax, aw, pw), axis(ay, ah, ph, vh, true)),
            PopupSide::Top => (align(ax, aw, pw), axis(ay, ah, ph, vh, false)),
            PopupSide::Right => (axis(ax, aw, pw, vw, true), align(ay, ah, ph)),
            PopupSide::Left => (axis(ax, aw, pw, vw, false), align(ay, ah, ph)),
        };
        LogicalPoint::new(
            px(x.clamp(m, (vw - pw - m).max(m))),
            px(y.clamp(m, (vh - ph - m).max(m))),
        )
    }
}

pub type PopupDismissHandler = Box<dyn FnMut(PopupId, &mut Window)>;

pub(crate) struct ClosedPopup {
    pub id: PopupId,
    pub root: NodeId,
    pub container: Option<NodeId>,
    pub on_dismiss: Option<PopupDismissHandler>,
}

pub struct PopupEntry {
    pub id: PopupId,
    pub root: NodeId,
    pub container: Option<NodeId>,
    pub owner: Option<NodeId>,
    pub anchor_node: Option<NodeId>,
    pub layer: OverlayLayer,
    pub kind: PopupKind,
    pub placement: Option<PopupPlacement>,
    pub trap_focus: bool,
    on_dismiss: Option<PopupDismissHandler>,
}

#[derive(Default)]
pub struct PopupStack {
    entries: Vec<PopupEntry>,
    next_id: u32,
}

impl PopupStack {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn top_modal(&self) -> Option<&PopupEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| matches!(e.kind, PopupKind::Modal { .. }))
    }
    pub(crate) fn modal_gate_root(&self) -> Option<NodeId> {
        let last = self.entries.last()?;
        self.top_modal().map(|_| last.root)
    }
    pub fn entries(&self) -> &[PopupEntry] {
        &self.entries
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_entry(
        &mut self,
        root: NodeId,
        container: Option<NodeId>,
        owner: Option<NodeId>,
        anchor_node: Option<NodeId>,
        layer: OverlayLayer,
        kind: PopupKind,
        placement: Option<PopupPlacement>,
        trap_focus: bool,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> PopupId {
        let id = PopupId(self.next_id.max(1));
        self.next_id = id.0.wrapping_add(1).max(1);
        self.entries.push(PopupEntry {
            id,
            root,
            container,
            owner,
            anchor_node,
            layer,
            kind,
            placement,
            trap_focus,
            on_dismiss,
        });
        id
    }
    pub fn set_placement(
        &mut self,
        id: PopupId,
        anchor_node: Option<NodeId>,
        placement: Option<PopupPlacement>,
    ) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.anchor_node = anchor_node;
            e.placement = placement;
        }
    }
    pub(crate) fn take_closed(&mut self, id: PopupId) -> Vec<ClosedPopup> {
        self.entries
            .iter()
            .position(|e| e.id == id)
            .map_or_else(Vec::new, |pos| {
                let mut e = self.entries.remove(pos);
                vec![ClosedPopup {
                    id: e.id,
                    root: e.root,
                    container: e.container,
                    on_dismiss: e.on_dismiss.take(),
                }]
            })
    }
    fn pop_down_to(&mut self, target: usize) -> Vec<ClosedPopup> {
        self.entries
            .drain(target..)
            .rev()
            .map(|mut e| ClosedPopup {
                id: e.id,
                root: e.root,
                container: e.container,
                on_dismiss: e.on_dismiss.take(),
            })
            .collect()
    }
    pub(crate) fn take_dismiss_top(&mut self) -> Vec<ClosedPopup> {
        if self
            .entries
            .last()
            .is_some_and(|t| !matches!(t.kind, PopupKind::Modal { dismissible: false }))
        {
            self.pop_down_to(self.entries.len() - 1)
        } else {
            Vec::new()
        }
    }
    pub(crate) fn take_outside_click(
        &mut self,
        tree: &DomTree,
        hit: Option<NodeId>,
    ) -> (bool, Vec<ClosedPopup>) {
        let Some(top) = self.entries.last() else {
            return (false, Vec::new());
        };
        let modal_pos = self
            .entries
            .iter()
            .rposition(|e| matches!(e.kind, PopupKind::Modal { .. }));
        let floor = modal_pos.unwrap_or(0);
        if let Some(h) = hit {
            if let Some(i) = (floor..self.entries.len())
                .rev()
                .find(|&i| tree.is_same_or_ancestor(self.entries[i].root, h))
            {
                let popped = self.pop_down_to(i + 1);
                return (!popped.is_empty(), popped);
            }
            if let Some(i) = (floor..self.entries.len()).rev().find(|&i| {
                self.entries[i]
                    .owner
                    .is_some_and(|o| tree.is_same_or_ancestor(o, h))
            }) {
                return match self.entries[i].kind {
                    PopupKind::Modal { dismissible: false } => (true, Vec::new()),
                    _ => (true, self.pop_down_to(i)),
                };
            }
        }
        match top.kind {
            PopupKind::Modal { dismissible: false } => (true, Vec::new()),
            PopupKind::Modal { dismissible: true } => {
                (true, self.pop_down_to(self.entries.len() - 1))
            }
            PopupKind::Popover => {
                let dis = self.pop_down_to(modal_pos.map_or(0, |i| i + 1));
                (true, dis)
            }
        }
    }
    pub(crate) fn take_owned_in_subtree(
        &mut self,
        tree: &DomTree,
        removed: NodeId,
    ) -> Vec<(PopupId, NodeId)> {
        let mut out = Vec::new();
        self.entries.retain(|e| {
            let drop = e
                .owner
                .is_some_and(|o| tree.is_same_or_ancestor(removed, o));
            if drop {
                out.push((e.id, e.container.unwrap_or(e.root)));
            }
            !drop
        });
        out
    }
    pub(crate) fn remove_matching(&mut self, pred: impl Fn(NodeId) -> bool) {
        self.entries.retain(|e| !pred(e.root));
    }
}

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
    hovered_chain: SmallVec<[NodeId; 32]>,
    pub pointer_capture: Option<NodeId>,
    pointer_capture_cursor: Option<Cursor>,
    pub pressed_node: Option<NodeId>,
    pointer_inside: bool,
    last_pointer_pos: LogicalPoint,
    clock_s: f64,
    last_down_time_s: f64,
    last_down_pos: LogicalPoint,
    last_down_button: Option<PointerButton>,
    pub click_count: u8,
    handlers: AHashMap<NodeId, Vec<(EventPhase, EventHandler)>>,
    editor_change_handlers: AHashMap<NodeId, Vec<EditorChangeHandler>>,
}

fn restore_handlers<T>(map: &mut AHashMap<NodeId, Vec<T>>, node: NodeId, mut list: Vec<T>) {
    if let Some(ex) = map.get_mut(&node) {
        list.append(ex);
        *ex = list;
    } else {
        map.insert(node, list);
    }
}

impl InteractionEngine {
    pub fn set_clock(&mut self, now_s: f64) {
        if now_s.is_finite() {
            self.clock_s = now_s;
        }
    }
    pub fn on_event(
        &mut self,
        node: NodeId,
        phase: EventPhase,
        h: impl FnMut(&DispatchedEvent, &mut Window) -> Propagation + 'static,
    ) {
        self.handlers
            .entry(node)
            .or_default()
            .push((phase, Box::new(h)));
    }
    pub fn on_editor_change(&mut self, node: NodeId, h: impl FnMut(&str) + 'static) {
        self.editor_change_handlers
            .entry(node)
            .or_default()
            .push(Box::new(h));
    }
    pub fn emit_editor_change(&mut self, node: NodeId, text: &str) {
        let Some(mut list) = self.editor_change_handlers.remove(&node) else {
            return;
        };
        list.iter_mut().for_each(|cb| cb(text));
        restore_handlers(&mut self.editor_change_handlers, node, list);
    }
    pub fn capture_pointer(&mut self, n: NodeId) {
        self.pointer_capture = Some(n);
        self.pointer_capture_cursor = None;
    }
    pub fn capture_pointer_with_cursor(&mut self, n: NodeId, cursor: Cursor) {
        self.pointer_capture = Some(n);
        self.pointer_capture_cursor = Some(cursor);
    }
    pub fn release_pointer(&mut self, n: NodeId) {
        if self.pointer_capture == Some(n) {
            self.pointer_capture = None;
            self.pointer_capture_cursor = None;
        }
    }
    pub fn pointer_capture(&self) -> Option<NodeId> {
        self.pointer_capture
    }
    pub fn is_hovered(&self, n: NodeId) -> bool {
        self.hovered_chain.contains(&n)
    }
    pub(crate) fn hovered_chain(&self) -> &[NodeId] {
        &self.hovered_chain
    }
    pub fn pointer_inside(&self) -> bool {
        self.pointer_inside
    }
    pub fn on_node_removed(&mut self, tree: &DomTree, removed: NodeId) {
        let (mut list, mut stack) = (Vec::new(), vec![removed]);
        while let Some(n) = stack.pop() {
            list.push(n);
            stack.extend_from_slice(tree.children_slice(n));
        }
        self.clear_matching(|n| tree.is_same_or_ancestor(removed, n), &list);
    }
    pub(crate) fn clear_matching(&mut self, pred: impl Fn(NodeId) -> bool, nodes: &[NodeId]) {
        self.clear_matching_dyn(&pred, nodes);
    }
    fn clear_matching_dyn(&mut self, pred: &dyn Fn(NodeId) -> bool, nodes: &[NodeId]) {
        self.focus.on_removed(pred);
        if self.pointer_capture.is_some_and(pred) {
            self.pointer_capture = None;
            self.pointer_capture_cursor = None;
        }
        if self.pressed_node.is_some_and(pred) {
            self.pressed_node = None;
        }
        self.hovered_chain.retain(|n| !pred(*n));
        if !self.handlers.is_empty() || !self.editor_change_handlers.is_empty() {
            for &n in nodes {
                self.handlers.remove(&n);
                self.editor_change_handlers.remove(&n);
            }
        }
    }
}

fn fire_dismissed(win: &mut Window, dis: Vec<ClosedPopup>) {
    for c in dis {
        win.pop_focus_trap_for(c.root);
        if let Some(mut f) = c.on_dismiss {
            f(c.id, win);
        } else {
            let rm = c.container.unwrap_or(c.root);
            win.remove_node(rm);
        }
    }
}

fn cancel_pointer(win: &mut Window) -> (Option<NodeId>, bool) {
    let tgt = {
        let ie = win.interaction_mut();
        ie.pointer_capture_cursor = None;
        ie.pointer_capture.take().or(ie.pressed_node.take())
    };
    let handled = tgt.is_some_and(|t| dispatch_path(win, t, RoutedEvent::PointerCancel));
    (tgt, handled)
}

pub(crate) fn dispatch_window_input(win: &mut Window, input: &InputKind) -> DispatchOutcome {
    let f_before = win.interaction().focus.focused();
    let mut out = DispatchOutcome::default();
    match *input {
        InputKind::PointerMove {
            position,
            modifiers,
        }
        | InputKind::PointerEnter {
            position,
            modifiers,
        } => {
            {
                let ie = win.interaction_mut();
                ie.pointer_inside = true;
                ie.last_pointer_pos = position;
            }
            let (tgt, mut cur) = resolve_pointer(win, position);
            out.hovered_changed = update_hover(win, tgt, position);
            out.handled = tgt.is_some_and(|t| {
                dispatch_path(
                    win,
                    t,
                    RoutedEvent::PointerMove {
                        position,
                        modifiers,
                    },
                )
            });
            if out.handled || out.hovered_changed {
                cur = resolve_pointer(win, position).1;
            }
            (out.target, out.cursor) = (tgt, cur);
        }
        InputKind::PointerLeave => {
            let last_pos = {
                let ie = win.interaction_mut();
                ie.pointer_inside = false;
                ie.last_pointer_pos
            };
            out.hovered_changed = update_hover(win, None, last_pos);
        }
        InputKind::WindowFocusChanged { focused: false } => {
            cancel_pointer(win);
            let last_pos = {
                let ie = win.interaction_mut();
                ie.pointer_inside = false;
                ie.last_pointer_pos
            };
            out.hovered_changed = update_hover(win, None, last_pos);
            if let Some(prev) = win.interaction().focus.focused() {
                let _ = win.interaction_mut().focus.blur();
                emit_focus_diff(win, Some(prev), None);
            }
        }
        InputKind::PointerDown {
            position,
            button,
            modifiers,
        } => {
            win.interaction_mut().last_pointer_pos = position;
            let hit = win.hitboxes().hit_test(position);
            let cur0 = hit.map_or(Cursor::Default, |h| h.cursor);
            let (blocked, dis) = {
                let (ie, tree, _) = win.interaction_tree_scroll_mut();
                ie.popups.take_outside_click(tree, hit.map(|h| h.node))
            };
            fire_dismissed(win, dis);
            if blocked {
                return DispatchOutcome {
                    cursor: cur0,
                    handled: true,
                    focus_changed: win.interaction().focus.focused() != f_before,
                    ..Default::default()
                };
            }
            let tgt = win
                .interaction()
                .pointer_capture
                .filter(|&n| win.tree().is_alive(n))
                .or(hit.filter(|h| h.enabled).map(|h| h.node));
            win.interaction_mut().pressed_node = tgt;
            let focused_now = tgt.is_some_and(|t| {
                let pf = win.interaction().focus.focused();
                let (hit_focusable, changed) = {
                    let (ie, tree, _) = win.interaction_tree_scroll_mut();
                    let (mut hit, mut chg) = (false, false);
                    for c in std::iter::successors(Some(t), |&n| tree.parent(n)) {
                        if ie.focus.focus(tree, c, false) {
                            (hit, chg) = (true, true);
                            break;
                        }
                        if pf == Some(c) {
                            hit = true;
                            break;
                        }
                    }
                    (hit, chg)
                };
                if changed {
                    let next = win.interaction().focus.focused();
                    emit_focus_diff(win, pf, next);
                }
                hit_focusable
            });
            let click_count = {
                let ie = win.interaction_mut();
                let (dx, dy) = (
                    position.x.0 - ie.last_down_pos.x.0,
                    position.y.0 - ie.last_down_pos.y.0,
                );
                let multi = ie.last_down_button == Some(button)
                    && (ie.clock_s - ie.last_down_time_s).max(0.0) <= 0.45
                    && dx * dx + dy * dy <= 25.0;
                ie.click_count = if multi {
                    ie.click_count.saturating_add(1).min(3)
                } else {
                    1
                };
                (ie.last_down_time_s, ie.last_down_pos, ie.last_down_button) =
                    (ie.clock_s, position, Some(button));
                ie.click_count
            };
            let handled = tgt.is_some_and(|t| {
                dispatch_path(
                    win,
                    t,
                    RoutedEvent::PointerDown {
                        position,
                        button,
                        modifiers,
                        click_count,
                    },
                )
            });
            let keeps_focus = f_before.is_some_and(|f| {
                tgt.is_some_and(|t| {
                    win.tree().is_same_or_ancestor(f, t)
                        || std::iter::successors(win.tree().parent(f), |&n| win.tree().parent(n))
                            .any(|anc| {
                                win.state_style(anc).is_some_and(|s| s.match_focus_within)
                                    && win.tree().is_same_or_ancestor(anc, t)
                            })
                })
            });
            if !focused_now
                && !keeps_focus
                && win.interaction().focus.focused() == f_before
                && f_before.is_some()
                && win.interaction_mut().focus.blur()
            {
                emit_focus_diff(win, f_before, None);
            }
            (out.target, out.handled, out.cursor) =
                (tgt, handled, capture_cursor(win).unwrap_or(cur0));
        }
        InputKind::PointerUp {
            position,
            button,
            modifiers,
        } => {
            win.interaction_mut().last_pointer_pos = position;
            let active = resolve_pointer(win, position)
                .0
                .filter(|&t| win.tree().inherited_style(t).is_none_or(|s| s.enabled));
            let up = active.is_some_and(|t| {
                dispatch_path(
                    win,
                    t,
                    RoutedEvent::PointerUp {
                        position,
                        button,
                        modifiers,
                    },
                )
            });
            let pressed = win.interaction_mut().pressed_node.take();
            let click = match (pressed, active) {
                (Some(p), Some(t)) => lca(win.tree(), p, t).is_some_and(|n| {
                    let click_count = win.interaction().click_count.max(1);
                    dispatch_path(
                        win,
                        n,
                        RoutedEvent::Click {
                            position,
                            button,
                            modifiers,
                            click_count,
                        },
                    )
                }),
                _ => false,
            };
            {
                let ie = win.interaction_mut();
                ie.pointer_capture = None;
                ie.pointer_capture_cursor = None;
            }
            let (pt, pc) = resolve_pointer(win, position);
            (out.target, out.cursor, out.handled, out.hovered_changed) =
                (active, pc, up || click, update_hover(win, pt, position));
        }
        InputKind::PointerCancel => {
            let (tgt, handled) = cancel_pointer(win);
            let pos = win.interaction().last_pointer_pos;
            let (pt, pc) = resolve_pointer(win, pos);
            (out.target, out.cursor, out.handled, out.hovered_changed) =
                (tgt, pc, handled, update_hover(win, pt, pos));
        }
        InputKind::Scroll {
            position,
            delta,
            modifiers,
            ..
        } => {
            let hit = win.hitboxes().hit_test(position).map(|h| h.node);
            if win
                .interaction()
                .popups
                .modal_gate_root()
                .is_some_and(|gate| hit.is_none_or(|n| !win.tree().is_same_or_ancestor(gate, n)))
            {
                out.handled = true;
            } else {
                let (dx, dy) = resolve_scroll_delta(win, hit, delta, modifiers);
                if dx != 0.0 || dy != 0.0 {
                    let ev = hit.is_some_and(|t| {
                        dispatch_path(
                            win,
                            t,
                            RoutedEvent::Scroll {
                                position,
                                delta_x: dx,
                                delta_y: dy,
                                modifiers,
                            },
                        )
                    });
                    out.scroll_changed = !ev && {
                        let (_, tree, scroll) = win.interaction_tree_scroll_mut();
                        route_scroll(tree, scroll, hit, dx, dy)
                    };
                    if out.scroll_changed {
                        win.flush_scroll_observers();
                    }
                    (out.target, out.handled) = (hit, ev || out.scroll_changed);
                } else {
                    out.target = hit;
                }
            }
        }
        InputKind::Key {
            code,
            state,
            modifiers,
            repeat,
            ref text,
        } => {
            if state == KeyState::Down {
                if code == KeyCode::Escape && !win.interaction().popups.is_empty() {
                    let dis = win.interaction_mut().popups.take_dismiss_top();
                    if !dis.is_empty() {
                        fire_dismissed(win, dis);
                        (out.handled, out.focus_changed) =
                            (true, win.interaction().focus.focused() != f_before);
                        return out;
                    }
                }
                if code == KeyCode::Tab {
                    let (prev, next) = {
                        let (ie, tree, _) = win.interaction_tree_scroll_mut();
                        let prev = ie.focus.focused();
                        let next = ie
                            .focus
                            .tab_step(tree, !modifiers.contains(Modifiers::SHIFT));
                        (prev, next)
                    };
                    if next != prev {
                        emit_focus_diff(win, prev, next);
                        (out.target, out.handled, out.focus_changed) = (next, true, true);
                        out.scroll_changed = {
                            let (ie, tree, scroll) = win.interaction_tree_scroll_mut();
                            ie.focus.reveal_focused(tree, scroll)
                        };
                        if out.scroll_changed {
                            win.flush_scroll_observers();
                        }
                        return out;
                    }
                }
            }
            let capture = win
                .interaction()
                .pointer_capture
                .filter(|&c| win.tree().is_alive(c));
            let focused = win.interaction().focus.focused();
            let tgt = match win.interaction().popups.modal_gate_root() {
                Some(gate) => Some(
                    capture
                        .filter(|&n| win.tree().is_same_or_ancestor(gate, n))
                        .or_else(|| focused.filter(|&n| win.tree().is_same_or_ancestor(gate, n)))
                        .unwrap_or(gate),
                ),
                None => capture.or(focused).or_else(|| Some(win.tree().root())),
            };
            let ev = if state == KeyState::Down {
                RoutedEvent::KeyDown {
                    key: code,
                    modifiers,
                    repeat,
                    text: text.clone(),
                }
            } else {
                RoutedEvent::KeyUp {
                    key: code,
                    modifiers,
                }
            };
            (out.target, out.handled) = (tgt, tgt.is_some_and(|t| dispatch_path(win, t, ev)));
        }
        _ => {}
    }
    out.focus_changed = win.interaction().focus.focused() != f_before;
    out
}

pub(crate) fn emit_focus_diff(win: &mut Window, prev: Option<NodeId>, next: Option<NodeId>) {
    if let Some(old) = prev {
        if let Some(ed) = win.editors_mut().get_mut(&old) {
            ed.break_history_coalescing();
        }
        if win.tree().is_alive(old) {
            dispatch_path(win, old, RoutedEvent::FocusOut);
        }
    }
    if let Some(n) = next
        && win.tree().is_alive(n)
    {
        dispatch_path(win, n, RoutedEvent::FocusIn);
    }
}

fn capture_cursor(win: &Window) -> Option<Cursor> {
    let ie = win.interaction();
    ie.pointer_capture
        .filter(|&n| win.tree().is_alive(n))
        .map(|c| {
            ie.pointer_capture_cursor.unwrap_or_else(|| {
                win.tree()
                    .inherited_style(c)
                    .map_or(Cursor::Default, |s| s.cursor)
            })
        })
}

fn resolve_pointer(win: &Window, pos: LogicalPoint) -> (Option<NodeId>, Cursor) {
    if let Some(cur) = capture_cursor(win) {
        return (win.interaction().pointer_capture, cur);
    }
    let hit = win.hitboxes().hit_test(pos).filter(|h| {
        win.interaction()
            .popups
            .modal_gate_root()
            .is_none_or(|gate| win.tree().is_same_or_ancestor(gate, h.node))
    });
    (
        hit.map(|h| h.node),
        hit.map_or(Cursor::Default, |h| h.cursor),
    )
}

fn ancestor_path(tree: &DomTree, start: Option<NodeId>) -> SmallVec<[NodeId; 32]> {
    let mut path: SmallVec<[NodeId; 32]> =
        std::iter::successors(start, |&n| tree.parent(n)).collect();
    path.reverse();
    path
}

fn apply_shift_horizontal(delta: ScrollDelta, modifiers: Modifiers) -> ScrollDelta {
    if !modifiers.contains(Modifiers::SHIFT) {
        return delta;
    }
    match delta {
        ScrollDelta::Pixels(p) if p.x.0 == 0.0 && p.y.0 != 0.0 => {
            ScrollDelta::Pixels(LogicalPoint::new(p.y, LogicalPx::ZERO))
        }
        ScrollDelta::Lines { x, y } if x == 0.0 && y != 0.0 => ScrollDelta::Lines { x: y, y: 0.0 },
        ScrollDelta::Pages { x, y } if x == 0.0 && y != 0.0 => ScrollDelta::Pages { x: y, y: 0.0 },
        other => other,
    }
}

fn page_step_for_hit(win: &Window, hit: Option<NodeId>) -> (f32, f32) {
    let mut page_w: Option<f32> = None;
    let mut page_h: Option<f32> = None;
    let mut cur = hit;
    while let Some(n) = cur {
        if let Some(st) = win.scroll().get(n) {
            if page_w.is_none() && st.axes.allows_x() && st.viewport.width.0 > 0.0 {
                page_w = Some(st.viewport.width.0.max(40.0) * 0.8);
            }
            if page_h.is_none() && st.axes.allows_y() && st.viewport.height.0 > 0.0 {
                page_h = Some(st.viewport.height.0.max(40.0) * 0.8);
            }
            if page_w.is_some() && page_h.is_some() {
                break;
            }
        }
        cur = win.tree().parent(n);
    }
    let vp = win.viewport();
    (
        page_w.unwrap_or_else(|| vp.width.0.max(40.0) * 0.8),
        page_h.unwrap_or_else(|| vp.height.0.max(40.0) * 0.8),
    )
}

fn resolve_scroll_delta(
    win: &Window,
    hit: Option<NodeId>,
    delta: ScrollDelta,
    modifiers: Modifiers,
) -> (f32, f32) {
    let shifted = apply_shift_horizontal(delta, modifiers);
    let (dx, dy) = match shifted {
        ScrollDelta::Pixels(p) => (p.x.0, p.y.0),
        ScrollDelta::Lines { x, y } => (x * 40.0, y * 40.0),
        ScrollDelta::Pages { x, y } => {
            let (pw, ph) = page_step_for_hit(win, hit);
            (x * pw, y * ph)
        }
    };
    (
        if dx.is_finite() { dx } else { 0.0 },
        if dy.is_finite() { dy } else { 0.0 },
    )
}

pub(crate) fn sync_hover_from_hitboxes(win: &mut Window) -> bool {
    if !win.interaction().pointer_inside || win.interaction().pressed_node.is_some() {
        return false;
    }
    let pos = win.interaction().last_pointer_pos;
    let (tgt, _) = resolve_pointer(win, pos);
    update_hover(win, tgt, pos)
}

fn update_hover(win: &mut Window, tgt: Option<NodeId>, pos: LogicalPoint) -> bool {
    let next = ancestor_path(win.tree(), tgt);
    if next == win.interaction().hovered_chain {
        return false;
    }
    let common = win
        .interaction()
        .hovered_chain
        .iter()
        .zip(&next)
        .take_while(|(a, b)| a == b)
        .count();
    let leave: SmallVec<[NodeId; 16]> = win.interaction().hovered_chain[common..]
        .iter()
        .copied()
        .rev()
        .collect();
    let enter: SmallVec<[NodeId; 16]> = next[common..].iter().copied().collect();
    win.interaction_mut().hovered_chain = next;
    for n in leave {
        invoke(win, n, n, EventPhase::Target, &RoutedEvent::PointerLeave);
    }
    let ev = RoutedEvent::PointerEnter { position: pos };
    for n in enter {
        invoke(win, n, n, EventPhase::Target, &ev);
    }
    true
}

pub(crate) fn reveal_node(tree: &DomTree, scroll: &mut ScrollStore, node: NodeId) -> bool {
    let Some(tg) = tree.geometry(node) else {
        return false;
    };
    let (mut chg, mut iy) = (false, 0.0f32);
    for anc in std::iter::successors(tree.parent(node), |&n| tree.parent(n)).take(4096) {
        let Some(st) = scroll.get_mut(anc) else {
            continue;
        };
        let ag = tree.geometry(anc).expect("live ancestor");
        let top = tg.world_rect.origin.y.0 - iy - ag.world_rect.origin.y.0;
        let (bot, vh, cy) = (
            top + tg.world_rect.size.height.0,
            ag.world_rect.size.height.0,
            st.offset.y.0,
        );
        let ny = if top < cy {
            top
        } else if bot > cy + vh {
            bot - vh
        } else {
            cy
        };
        let mut did_mutate = false;
        if (ny - cy).abs() > 0.5 {
            st.offset.y = px(ny);
            st.clamp();
            did_mutate = true;
            chg = true;
        }
        iy += st.offset.y.0;
        if did_mutate {
            scroll.mark_mutated(anc);
        }
    }
    chg
}

pub(crate) fn route_scroll(
    tree: &DomTree,
    scroll: &mut ScrollStore,
    tgt: Option<NodeId>,
    dx: f32,
    dy: f32,
) -> bool {
    let (mut rx, mut ry) = (
        if dx.is_finite() { dx } else { 0.0 },
        if dy.is_finite() { dy } else { 0.0 },
    );
    if rx == 0.0 && ry == 0.0 {
        return false;
    }
    let (mut cur, mut any) = (tgt, false);
    let mut has_vertical = false;
    let mut first_horizontal_only = None;
    while let Some(n) = cur {
        let mut did_mutate = false;
        let mut done = false;
        if let Some(st) = scroll.get_mut(n) {
            if st.axes.allows_y() {
                has_vertical = true;
            } else if first_horizontal_only.is_none() && st.axes.allows_x() {
                first_horizontal_only = Some(n);
            }
            let c = st.apply_delta(LogicalPoint::new(px(rx), px(ry)));
            if c.x.0 != 0.0 || c.y.0 != 0.0 {
                (rx, ry) = (rx - c.x.0, ry - c.y.0);
                if c.x.0.abs() > 1e-4 || c.y.0.abs() > 1e-4 {
                    did_mutate = true;
                    any = true;
                }
                if rx.abs() <= 1e-3 && ry.abs() <= 1e-3 {
                    done = true;
                }
            }
        }
        if did_mutate {
            scroll.mark_mutated(n);
        }
        if done {
            return any;
        }
        cur = tree.parent(n);
    }
    if !any && dx == 0.0 && ry != 0.0 && !has_vertical {
        let mut hcur = first_horizontal_only;
        while let Some(n) = hcur {
            let mut did_mutate = false;
            let mut done = false;
            if let Some(st) = scroll.get_mut(n)
                && st.axes == ScrollAxes::Horizontal
            {
                let c = st.apply_delta(LogicalPoint::new(px(ry), LogicalPx::ZERO));
                if c.x.0 != 0.0 {
                    ry -= c.x.0;
                    if c.x.0.abs() > 1e-4 {
                        did_mutate = true;
                        any = true;
                    }
                    if ry.abs() <= 1e-3 {
                        done = true;
                    }
                }
            }
            if did_mutate {
                scroll.mark_mutated(n);
            }
            if done {
                break;
            }
            hcur = tree.parent(n);
        }
    }
    any
}

pub(crate) fn dispatch_path(win: &mut Window, tgt: NodeId, ev: RoutedEvent) -> bool {
    if !win.tree().is_alive(tgt) || win.interaction().handlers.is_empty() {
        return false;
    }
    let path = ancestor_path(win.tree(), Some(tgt));
    let ancs = &path[..path.len().saturating_sub(1)];
    ancs.iter()
        .any(|&n| invoke(win, tgt, n, EventPhase::Capture, &ev) != Propagation::Continue)
        || invoke(win, tgt, tgt, EventPhase::Target, &ev) != Propagation::Continue
        || ancs
            .iter()
            .rev()
            .any(|&n| invoke(win, tgt, n, EventPhase::Bubble, &ev) != Propagation::Continue)
}

fn invoke(
    win: &mut Window,
    tgt: NodeId,
    cur: NodeId,
    phase: EventPhase,
    ev: &RoutedEvent,
) -> Propagation {
    if !win.tree().is_alive(cur) {
        return Propagation::Continue;
    }
    let Some(mut list) = win.interaction_mut().handlers.remove(&cur) else {
        return Propagation::Continue;
    };
    let de = DispatchedEvent {
        target: tgt,
        current: cur,
        phase,
        event: ev.clone(),
        current_rect: win.node_screen_rect(cur),
    };
    let mut out = Propagation::Continue;
    for (hp, h) in &mut list {
        if *hp == phase {
            match h(&de, win) {
                Propagation::Continue => {}
                Propagation::Stop => out = Propagation::Stop,
                Propagation::StopImmediate => {
                    out = Propagation::StopImmediate;
                    break;
                }
            }
        }
    }
    if win.tree().is_alive(cur) {
        restore_handlers(&mut win.interaction_mut().handlers, cur, list);
    }
    out
}

pub(crate) fn lca(tree: &DomTree, a: NodeId, b: NodeId) -> Option<NodeId> {
    if !tree.is_alive(a) || !tree.is_alive(b) {
        return None;
    }
    if tree.is_same_or_ancestor(a, b) {
        return Some(a);
    }
    if tree.is_ancestor(b, a) {
        return Some(b);
    }
    std::iter::successors(tree.parent(a), |&n| tree.parent(n))
        .take(4096)
        .find(|&c| tree.is_ancestor(c, b))
}
