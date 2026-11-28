use smallvec::SmallVec;

use crate::{
    app::App,
    focus::{
        apply,
        record::{FocusOptions, FocusOrigin},
        scope, traversal,
    },
    interaction::focus::{focusable_without_behavior, retains_focus},
    node::id::NodeId,
    window::{Window, WindowId},
};

pub(crate) fn repair(app: &mut App, window: WindowId) {
    pass_focus(app, window);
    scope::resolve_pending(app, window);
}

pub(crate) fn pass_focus(app: &mut App, window: WindowId) -> bool {
    let Some(probe) = probe(app, window) else {
        return false;
    };
    if probe.active_dead {
        crate::app::focus::set_active_descendant(app, window, None);
    }
    let replacement_needed = probe.replacement_needed();
    if replacement_needed && probe.yields_to_pending() {
        return false;
    }
    let retired = app.window_mut(window).map_or_else(SmallVec::new, |state| {
        state.tree_mut().take_retired_scopes()
    });
    if !replacement_needed {
        return false;
    }
    let replacement = app.window(window).and_then(|state| {
        let scope = scope_replacement(state, probe.trap, probe.focus_dead);
        if probe.focus_dead {
            retired_replacement(state, &retired).or(scope)
        } else {
            scope.or_else(|| retired_replacement(state, &retired))
        }
    });
    let origin = if probe.trap.is_some() {
        FocusOrigin::Popup
    } else {
        FocusOrigin::Programmatic
    };
    let changed = apply::apply(app, window, replacement, origin, FocusOptions::default());
    if changed
        && probe.pending_fallback
        && let Some(node) = probe.focus
    {
        scope::note_repaired_fallback(app, window, node);
    }
    changed
}

struct Probe {
    active_dead: bool,
    focus: Option<NodeId>,
    focus_dead: bool,
    focus_valid: bool,
    inside_trap: bool,
    trap: Option<NodeId>,
    pending_fallback: bool,
}

impl Probe {
    fn replacement_needed(&self) -> bool {
        self.focus.is_some() && (self.focus_dead || !self.focus_valid || !self.inside_trap)
    }

    fn yields_to_pending(&self) -> bool {
        self.pending_fallback && self.focus_valid
    }
}

fn probe(app: &App, window: WindowId) -> Option<Probe> {
    let target = app.window(window)?;
    let tree = target.tree();
    let record = target.focus_record();
    let focus = record.node();
    let focus_dead = focus.is_some_and(|node| tree.get(node).is_err());
    let active_dead = record
        .active_descendant()
        .is_some_and(|node| tree.get(node).is_err());
    let focus_valid = focus.is_some_and(|node| {
        retains_focus(tree, node)
            || (tree
                .get(node)
                .is_ok_and(|target| target.focus_scope().is_some())
                && focusable_without_behavior(tree, node))
    });
    let trap = scope::topmost_trap(target);
    let inside_trap = focus
        .is_none_or(|node| trap.is_none_or(|scope_node| scope::contains(target, scope_node, node)));
    let pending_fallback = focus.is_some_and(|node| scope::pending_fallback(target, node));
    Some(Probe {
        active_dead,
        focus,
        focus_dead,
        focus_valid,
        inside_trap,
        trap,
        pending_fallback,
    })
}

fn scope_replacement(
    window: &Window,
    trap: Option<NodeId>,
    prefer_restore: bool,
) -> Option<NodeId> {
    let scope_node = trap?;
    let state = scope::state(window.tree(), scope_node)?;
    let restore = || scope::restore_target(window, scope_node, state);
    let first = || traversal::first_focusable(window, scope_node);
    if prefer_restore {
        restore().or_else(first).or(Some(scope_node))
    } else {
        first().or_else(restore).or(Some(scope_node))
    }
}

fn retired_replacement(window: &Window, retired: &[(NodeId, scope::ScopeState)]) -> Option<NodeId> {
    let (scope_node, state) = retired
        .iter()
        .rev()
        .find(|(_, state)| {
            state
                .slot
                .previous_focus
                .is_some_and(|node| window.tree().get(node).is_ok())
        })
        .copied()
        .or_else(|| retired.last().copied())?;
    scope::restore_target(window, scope_node, state)
}
