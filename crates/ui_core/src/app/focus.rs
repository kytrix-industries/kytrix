use super::App;
use crate::{
    error::EngineError,
    focus::{
        FocusState, apply,
        record::{FocusOptions, FocusOrigin},
        scope,
        traversal::{self, Direction},
        visible,
    },
    math::LogicalRect,
    node::id::NodeId,
    window::{Window, WindowId},
};

#[must_use]
pub(crate) fn focus_state(app: &App, window: WindowId) -> FocusState {
    let Some(target) = app.windows.get(&window) else {
        return FocusState::default();
    };
    let record = target.focus_record();
    FocusState {
        node: target.effective_focus(),
        origin: record.origin(),
        visible: record.visible(),
    }
}

pub(crate) fn invalidate_derived_focus_readers(app: &mut App) {
    app.store.mark_focus_readers_dirty();
}

#[must_use]
pub(crate) fn focus_scope(app: &App, window: WindowId) -> Option<NodeId> {
    app.windows.get(&window).and_then(scope::topmost_trap)
}

#[must_use]
pub(crate) fn in_input_scope(app: &App, window: WindowId, node: NodeId) -> bool {
    let Some(target) = app.windows.get(&window) else {
        return false;
    };
    match scope::topmost_trap(target) {
        Some(trap) => scope::contains(target, trap, node),
        None => true,
    }
}

#[must_use]
pub(crate) fn scope_active(app: &App, window: WindowId) -> bool {
    app.windows
        .get(&window)
        .is_some_and(|target| scope::topmost_trap(target).is_some())
}

#[must_use]
pub(crate) fn hovered(app: &App, window: WindowId) -> Option<NodeId> {
    let target = app.windows.get(&window)?;
    let node = target.pointer().hovered?;
    in_input_scope(app, window, node).then_some(node)
}

fn focusable_target(app: &App, window: WindowId, node: NodeId) -> bool {
    app.windows
        .get(&window)
        .is_some_and(|target| traversal::focusable(target, node))
}

pub(crate) fn set_focus_with_options(
    app: &mut App,
    window: WindowId,
    node: Option<NodeId>,
    origin: FocusOrigin,
    opts: FocusOptions,
) -> bool {
    if !app.windows.contains_key(&window) {
        return false;
    }
    if node.is_some_and(|node| !focusable_target(app, window, node)) {
        return false;
    }
    apply::apply(app, window, node, origin, opts)
}

pub(crate) fn set_focus(app: &mut App, window: WindowId, node: Option<NodeId>) -> bool {
    set_focus_with_options(
        app,
        window,
        node,
        FocusOrigin::Programmatic,
        FocusOptions::default(),
    )
}

pub(crate) fn focus_with(
    app: &mut App,
    window: WindowId,
    node: Option<NodeId>,
    opts: FocusOptions,
) -> bool {
    set_focus_with_options(app, window, node, FocusOrigin::Programmatic, opts)
}

pub(crate) fn set_active_descendant(app: &mut App, window: WindowId, node: Option<NodeId>) -> bool {
    let Some(target) = app.windows.get(&window) else {
        return false;
    };
    if let Some(node) = node
        && !active_descendant_allowed(target, node)
    {
        return false;
    }
    write_active_descendant(app, window, node)
}

pub(crate) fn set_scope_active_descendant(app: &mut App, window: WindowId, scope: NodeId) -> bool {
    let alive = app
        .windows
        .get(&window)
        .is_some_and(|target| target.tree().get(scope).is_ok());
    write_active_descendant(app, window, alive.then_some(scope))
}

fn active_descendant_allowed(window: &Window, node: NodeId) -> bool {
    let tree = window.tree();
    if tree.get(node).is_err() {
        return false;
    }
    let Some(focus) = window.effective_focus() else {
        return false;
    };
    if node != focus && !tree.is_ancestor(focus, node) {
        return false;
    }
    scope::topmost_trap(window).is_none_or(|trap| scope::contains(window, trap, node))
}

fn write_active_descendant(app: &mut App, window: WindowId, next: Option<NodeId>) -> bool {
    let Some(target) = app.windows.get(&window) else {
        return false;
    };
    let record = *target.focus_record();
    if record.active_descendant() == next {
        return false;
    }
    let previous_painted = target.paint_target();
    let focus_node = target.effective_focus();
    let Some(window_state) = app.windows.get_mut(&window) else {
        return false;
    };
    window_state.focus_record_mut().set_active_descendant(next);
    let painted = window_state.paint_target();
    let visible = visible::derive(
        window_state.tree(),
        painted,
        record.forced(),
        window_state.modality(),
    );
    let visible_changed = visible != record.visible();
    window_state.focus_record_mut().set_visible(visible);
    {
        let tree = window_state.tree_mut();
        if let Some(node) = focus_node {
            tree.mark_a11y(node);
        }
        if let Some(node) = next {
            tree.mark_a11y(node);
        }
        apply::mark_reads_focus_chain(tree, previous_painted);
        apply::mark_reads_focus_chain(tree, painted);
        if visible_changed {
            tree.mark_reads_focus();
        }
        let mut damage = LogicalRect::default();
        for target in [previous_painted, painted] {
            damage = damage.union(apply::damage_ring(tree, target));
        }
        if !damage.is_empty() {
            window_state.request_damage(damage);
        }
    }
    invalidate_derived_focus_readers(app);
    app.request_frame();
    true
}

pub(crate) fn validate_focus(app: &mut App, window: WindowId) {
    let stale = app.windows.get(&window).is_some_and(|target| {
        target
            .focus_record()
            .node()
            .is_some_and(|node| target.tree().get(node).is_err())
    });
    if stale {
        if scope::repair_removed(app, window) {
            return;
        }
        apply::apply(
            app,
            window,
            None,
            FocusOrigin::Programmatic,
            FocusOptions::default(),
        );
        return;
    }
    let stale_active = app.windows.get(&window).is_some_and(|target| {
        target
            .focus_record()
            .active_descendant()
            .is_some_and(|node| target.tree().get(node).is_err())
    });
    if stale_active {
        set_active_descendant(app, window, None);
        return;
    }
    scope::discard_retired(app, window);
}

pub(crate) fn focus_next(app: &mut App, window: WindowId) -> Option<NodeId> {
    app.validate_focus(window);
    let next = {
        let target = app.windows.get_mut(&window)?;
        let containment = scope::topmost_trap(target);
        let from = target.effective_focus();
        traversal::step(target, from, Direction::Forward, containment)
    }?;
    if set_focus_with_options(
        app,
        window,
        Some(next),
        FocusOrigin::Sequential,
        FocusOptions::default(),
    ) {
        Some(next)
    } else {
        None
    }
}

pub(crate) fn focus_prev(app: &mut App, window: WindowId) -> Option<NodeId> {
    app.validate_focus(window);
    let next = {
        let target = app.windows.get_mut(&window)?;
        let containment = scope::topmost_trap(target);
        let from = target.effective_focus();
        traversal::step(target, from, Direction::Backward, containment)
    }?;
    if set_focus_with_options(
        app,
        window,
        Some(next),
        FocusOrigin::Sequential,
        FocusOptions::default(),
    ) {
        Some(next)
    } else {
        None
    }
}

pub(crate) fn set_ime_cursor_area(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    byte_index: usize,
) -> Result<(), EngineError> {
    let changed = {
        let Some(target) = app.windows.get_mut(&window) else {
            return Err(EngineError::UnknownWindow { window });
        };
        let Some(slot) = target.tree().get(node).ok() else {
            return Err(EngineError::StaleNode { node });
        };
        if slot.kind().text().is_none() {
            return Err(EngineError::TextShape {
                node,
                detail: smol_str::SmolStr::new_static("node is not a text node"),
            });
        }
        target.set_ime_cursor_request(node, byte_index)
    };
    if changed {
        app.dispatcher.wake();
    }
    Ok(())
}

pub(crate) fn clear_ime_cursor_area(app: &mut App, window: WindowId) {
    let changed = app
        .windows
        .get_mut(&window)
        .is_some_and(Window::clear_ime_cursor_request);
    if changed {
        app.dispatcher.wake();
    }
}

pub(crate) fn set_ime_enabled(app: &mut App, window: WindowId, enabled: bool) -> bool {
    if !app.windows.contains_key(&window) {
        return false;
    }
    let changed = if enabled {
        app.ime_disabled.remove(&window)
    } else {
        app.ime_disabled.insert(window)
    };
    if changed {
        app.dispatcher.wake();
    }
    changed
}

pub(crate) fn ime_cursor_area(
    app: &App,
    window: WindowId,
) -> Result<Option<LogicalRect>, EngineError> {
    app.windows
        .get(&window)
        .ok_or(EngineError::UnknownWindow { window })?
        .ime_cursor_area()
}

pub(crate) fn ime_enabled(app: &App, window: WindowId) -> bool {
    !app.ime_disabled.contains(&window)
}
