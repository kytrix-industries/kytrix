use crate::{
    app::App,
    focus::{
        apply,
        record::{FocusOptions, FocusOrigin},
        traversal,
    },
    layout::Axis,
    node::{
        id::NodeId,
        tree::{Node, NodeTree},
    },
    popup::{FocusPolicy, InitialFocus, PopupId, RestoreFocus},
    window::{Window, WindowId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusScopeSpec {
    pub roving: Option<Axis>,
    pub trap: bool,
    pub initial: InitialFocus,
    pub restore: RestoreFocus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScopeSlot {
    pub last_focused_child: Option<NodeId>,
    pub previous_focus: Option<NodeId>,
    pub pending_initial: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScopeState {
    pub spec: FocusScopeSpec,
    pub slot: ScopeSlot,
}

impl FocusScopeSpec {
    pub(crate) fn from_policy(policy: FocusPolicy) -> Option<Self> {
        match policy {
            FocusPolicy::None => None,
            FocusPolicy::Take { restore } => Some(Self {
                roving: None,
                trap: false,
                initial: InitialFocus::FirstFocusable,
                restore,
            }),
            FocusPolicy::Trap { restore, initial } => Some(Self {
                roving: None,
                trap: true,
                initial,
                restore,
            }),
        }
    }
}

pub(crate) fn state(tree: &NodeTree, node: NodeId) -> Option<ScopeState> {
    tree.get(node).ok().and_then(Node::focus_scope)
}

pub(crate) fn spec(tree: &NodeTree, node: NodeId) -> Option<FocusScopeSpec> {
    state(tree, node).map(|target| target.spec)
}

pub(crate) fn slot(window: &Window, node: NodeId) -> Option<ScopeSlot> {
    state(window.tree(), node).map(|target| target.slot)
}

pub(crate) fn popup_of(window: &Window, node: NodeId) -> Option<PopupId> {
    window.popups().order().iter().copied().find(|id| {
        window
            .popups()
            .entry(*id)
            .is_ok_and(|entry| entry.node == node)
    })
}

pub(crate) fn topmost_trap(window: &Window) -> Option<NodeId> {
    if let Some(modal) = window.popups().topmost_modal()
        && let Ok(entry) = window.popups().entry(modal)
        && window.tree().get(entry.node).is_ok()
    {
        return Some(entry.node);
    }
    let tree = window.tree();
    let mut cursor = window.effective_focus();
    while let Some(node) = cursor {
        let target = tree.get(node).ok()?;
        if target.focus_scope().is_some_and(|state| state.spec.trap) {
            return Some(node);
        }
        cursor = target.parent();
    }
    None
}

pub(crate) fn contains(window: &Window, scope: NodeId, node: NodeId) -> bool {
    let tree = window.tree();
    if tree.get(scope).is_err() {
        return false;
    }
    if node == scope || tree.is_ancestor(scope, node) {
        return true;
    }
    let Some(scope_popup) = popup_of(window, scope) else {
        return false;
    };
    let trap = spec(tree, scope).is_some_and(|target| target.trap);
    let Some(enclosing) = window.popups().enclosing(tree, node) else {
        return false;
    };
    let mut cursor = Some(enclosing);
    while let Some(id) = cursor {
        let Ok(entry) = window.popups().entry(id) else {
            return false;
        };
        if id == scope_popup {
            return true;
        }
        if trap && entry.owner_modal == Some(scope_popup) {
            return true;
        }
        cursor = entry.parent;
    }
    false
}

pub(crate) fn innermost_non_trap(window: &Window, node: NodeId) -> Option<NodeId> {
    window
        .popups()
        .order()
        .iter()
        .rev()
        .copied()
        .find_map(|id| {
            let entry = window.popups().entry(id).ok()?;
            if entry.is_modal() || !entry.state.is_visible() {
                return None;
            }
            let spec = spec(window.tree(), entry.node)?;
            if spec.trap {
                return None;
            }
            contains(window, entry.node, node).then_some(entry.node)
        })
}

pub(crate) fn nearest_roving(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        let target = tree.get(current).ok()?;
        if let Some(state) = target.focus_scope()
            && state.spec.roving.is_some()
        {
            return Some(current);
        }
        cursor = target.parent();
    }
    None
}

fn roving_ancestor(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    let mut cursor = tree.get(node).ok().and_then(Node::parent);
    while let Some(current) = cursor {
        let target = tree.get(current).ok()?;
        if let Some(state) = target.focus_scope()
            && state.spec.roving.is_some()
        {
            return Some(current);
        }
        cursor = target.parent();
    }
    None
}

pub(crate) fn note_focused_child(tree: &mut NodeTree, node: Option<NodeId>) {
    let Some(node) = node else {
        return;
    };
    let Some(scope) = roving_ancestor(tree, node) else {
        return;
    };
    let Some(state) = tree.get(scope).ok().and_then(Node::focus_scope) else {
        return;
    };
    if state.slot.last_focused_child == Some(node) {
        return;
    }
    let mut slot = state.slot;
    slot.last_focused_child = Some(node);
    tree.set_scope_slot(scope, slot);
}

fn initial_target(window: &Window, scope: NodeId, initial: InitialFocus) -> Option<NodeId> {
    match initial {
        InitialFocus::Container => Some(scope),
        InitialFocus::FirstFocusable => traversal::first_focusable(window, scope),
        InitialFocus::DefaultButton => traversal::default_button(window, scope)
            .or_else(|| traversal::first_focusable(window, scope))
            .or(Some(scope)),
    }
}

pub(crate) fn enter(app: &mut App, window: WindowId, scope: NodeId, origin: FocusOrigin) -> bool {
    let Some(target) = app.window(window) else {
        return false;
    };
    let Some(spec) = spec(target.tree(), scope) else {
        return false;
    };
    let previous = target.effective_focus();
    let initial = initial_target(target, scope, spec.initial);
    let pending_initial = initial.is_none();
    let Some(window_state) = app.window_mut(window) else {
        return false;
    };
    window_state.tree_mut().set_scope_slot(
        scope,
        ScopeSlot {
            last_focused_child: None,
            previous_focus: previous,
            pending_initial,
        },
    );
    if pending_initial {
        window_state.set_pending_initial(true);
    }
    match initial {
        Some(node) => apply::apply(app, window, Some(node), origin, FocusOptions::default()),
        None => {
            previous.is_some() && crate::app::focus::set_scope_active_descendant(app, window, scope)
        }
    }
}

fn pending_scopes(window: &Window) -> smallvec::SmallVec<[NodeId; 4]> {
    window
        .popups()
        .order()
        .iter()
        .rev()
        .filter_map(|id| window.popups().entry(*id).ok())
        .map(|entry| entry.node)
        .filter(|node| slot(window, *node).is_some_and(|value| value.pending_initial))
        .collect()
}

fn clear_pending(app: &mut App, window: WindowId, scope: NodeId) {
    let Some(window_state) = app.window_mut(window) else {
        return;
    };
    let Some(mut value) = slot(window_state, scope) else {
        return;
    };
    value.pending_initial = false;
    window_state.tree_mut().set_scope_slot(scope, value);
}

pub(crate) fn resolve_pending(app: &mut App, window: WindowId) {
    if !app.window(window).is_some_and(Window::pending_initial) {
        return;
    }
    let scopes = app
        .window(window)
        .map_or_else(smallvec::SmallVec::new, pending_scopes);
    let mut remaining = false;
    for scope in scopes {
        let Some((initial, fallback, current)) = app.window(window).and_then(|state| {
            let scope_spec = spec(state.tree(), scope)?;
            Some((
                initial_target(state, scope, scope_spec.initial),
                slot(state, scope)?.previous_focus,
                state.effective_focus(),
            ))
        }) else {
            continue;
        };
        match initial {
            Some(node) if current == fallback => {
                clear_pending(app, window, scope);
                apply::apply(
                    app,
                    window,
                    Some(node),
                    FocusOrigin::Popup,
                    FocusOptions::default(),
                );
            }
            Some(_) => clear_pending(app, window, scope),
            None => remaining = true,
        }
    }
    if let Some(window_state) = app.window_mut(window) {
        window_state.set_pending_initial(remaining);
    }
}

fn restore_target(window: &Window, scope: NodeId, scope_state: ScopeState) -> Option<NodeId> {
    let alive = |node: NodeId| window.tree().get(node).is_ok();
    let previous = scope_state.slot.previous_focus.filter(|node| alive(*node));
    match scope_state.spec.restore {
        RestoreFocus::Previous => previous,
        RestoreFocus::Opener => popup_of(window, scope)
            .and_then(|id| window.popups().entry(id).ok())
            .and_then(|entry| entry.opener)
            .and_then(|opener| {
                alive(opener).then(|| traversal::nearest_focusable_unscoped(window, opener))
            })
            .flatten()
            .or(previous),
    }
}

fn clear_slot(app: &mut App, window: WindowId, scope: NodeId) {
    if let Some(window_state) = app.window_mut(window) {
        window_state
            .tree_mut()
            .set_scope_slot(scope, ScopeSlot::default());
    }
}

fn active_inside(window: &Window, scope: NodeId) -> bool {
    window
        .focus_record()
        .active_descendant()
        .is_some_and(|node| contains(window, scope, node))
}

pub(crate) fn exit(app: &mut App, window: WindowId, scope: NodeId, origin: FocusOrigin) -> bool {
    let (inside, active_inside, trigger) = {
        let Some(target) = app.window(window) else {
            return false;
        };
        let Some(scope_state) = state(target.tree(), scope) else {
            return false;
        };
        let inside = target
            .effective_focus()
            .is_some_and(|node| contains(target, scope, node));
        let trigger = if inside {
            restore_target(target, scope, scope_state)
        } else {
            None
        };
        (inside, active_inside(target, scope), trigger)
    };
    clear_slot(app, window, scope);
    if !inside {
        if active_inside {
            return crate::app::focus::set_active_descendant(app, window, None);
        }
        return false;
    }
    apply::apply(app, window, trigger, origin, FocusOptions::default())
}

pub(crate) fn exit_removed(app: &mut App, window: WindowId, scope: NodeId) -> bool {
    let (scope_state, inside, active_inside) = {
        let Some(target) = app.window(window) else {
            return false;
        };
        let Some(scope_state) = state(target.tree(), scope) else {
            return false;
        };
        let inside = target
            .effective_focus()
            .is_some_and(|node| contains(target, scope, node));
        (scope_state, inside, active_inside(target, scope))
    };
    clear_slot(app, window, scope);
    if !inside {
        if active_inside {
            return crate::app::focus::set_active_descendant(app, window, None);
        }
        return false;
    }
    let trigger = app
        .window(window)
        .and_then(|target| restore_target(target, scope, scope_state));
    apply::apply(
        app,
        window,
        trigger,
        FocusOrigin::Popup,
        FocusOptions::default(),
    )
}

pub(crate) fn exit_removed_subtree(
    app: &mut App,
    window: WindowId,
    removed: &ahash::HashSet<NodeId>,
) {
    let scopes: smallvec::SmallVec<[NodeId; 4]> = {
        let Some(target) = app.window(window) else {
            return;
        };
        target
            .popups()
            .order()
            .iter()
            .filter_map(|id| target.popups().entry(*id).ok().map(|entry| entry.node))
            .filter(|node| removed.contains(node))
            .collect()
    };
    for node in scopes.into_iter().rev() {
        exit_removed(app, window, node);
    }
}

pub(crate) fn discard_retired(app: &mut App, window: WindowId) {
    let _ = app
        .window_mut(window)
        .map(|state| state.tree_mut().take_retired_scopes());
}

pub(crate) fn repair_removed(app: &mut App, window: WindowId) -> bool {
    let Some((retired, focus_dead, active_dead)) = app.window_mut(window).map(|state| {
        let retired = state.tree_mut().take_retired_scopes();
        let tree = state.tree();
        let record = state.focus_record();
        let focus_dead = record.node().is_some_and(|node| tree.get(node).is_err());
        let active_dead = record
            .active_descendant()
            .is_some_and(|node| tree.get(node).is_err());
        (retired, focus_dead, active_dead)
    }) else {
        return false;
    };
    if !focus_dead {
        if active_dead {
            return crate::app::focus::set_active_descendant(app, window, None);
        }
        return false;
    }
    if retired.is_empty() {
        return false;
    }
    let candidate = app.window(window).and_then(|target| {
        retired
            .iter()
            .rev()
            .find(|(_, state)| {
                state
                    .slot
                    .previous_focus
                    .is_some_and(|node| target.tree().get(node).is_ok())
            })
            .copied()
            .or_else(|| retired.last().copied())
    });
    let Some((scope, scope_state)) = candidate else {
        return false;
    };
    let trigger = app
        .window(window)
        .and_then(|target| restore_target(target, scope, scope_state));
    apply::apply(
        app,
        window,
        trigger,
        FocusOrigin::Popup,
        FocusOptions::default(),
    )
}
