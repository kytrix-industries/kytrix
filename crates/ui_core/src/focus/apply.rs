use crate::{
    app::App,
    event::Event,
    focus::{
        record::{FocusOptions, FocusOrigin},
        scope,
        visible::{self, ring_host},
    },
    math::LogicalRect,
    node::{id::NodeId, tree::NodeTree},
    window::WindowId,
};

pub(crate) fn apply(
    app: &mut App,
    window: WindowId,
    next: Option<NodeId>,
    origin: FocusOrigin,
    opts: FocusOptions,
) -> bool {
    let Some(change) = resolve_change(app, window, next, origin, opts) else {
        return false;
    };
    write_state(app, window, &change);
    if let Some(node) = change.next {
        crate::focus::reveal::apply(app, window, node);
    }
    if change.node_changed || change.visible_changed {
        crate::app::focus::invalidate_derived_focus_readers(app);
    }
    if change.node_changed {
        emit_focus_changed(app, window, &change, origin);
    }
    app.request_frame();
    true
}

pub(crate) fn refresh_visible(app: &mut App, window: WindowId) {
    let Some(change) = resolve_refresh(app, window) else {
        return;
    };
    write_state(app, window, &change);
    crate::app::focus::invalidate_derived_focus_readers(app);
    app.request_frame();
}

pub(crate) fn note_window_active(app: &mut App, window: WindowId) {
    let Some(state) = app.window_mut(window) else {
        return;
    };
    let target = state.paint_target();
    let damage = damage_ring(state.tree_mut(), target);
    if damage.is_empty() {
        return;
    }
    state.request_damage(damage);
    app.request_frame();
}

struct StateChange {
    previous: Option<NodeId>,
    next: Option<NodeId>,
    previous_painted: Option<NodeId>,
    node_changed: bool,
    visible_changed: bool,
    visible: bool,
    forced: Option<bool>,
}

fn resolve_change(
    app: &mut App,
    window: WindowId,
    next: Option<NodeId>,
    origin: FocusOrigin,
    opts: FocusOptions,
) -> Option<StateChange> {
    let state = app.window_mut(window)?;
    let previous = state.focus_record().node();
    let previous_painted = state.paint_target();
    let next = next.filter(|node| state.tree().get(*node).is_ok());
    let record = *state.focus_record();
    let mut modality = *state.modality();
    let modality_changed = modality.note_origin(origin);
    let node_changed = previous != next;
    let visible = visible::derive(state.tree(), next, opts.visible, &modality);
    let visible_changed = visible != record.visible();
    if !node_changed && !visible_changed && opts.visible == record.forced() {
        if modality_changed {
            *state.modality_mut() = modality;
        }
        return None;
    }
    *state.modality_mut() = modality;
    Some(StateChange {
        previous,
        next,
        previous_painted,
        node_changed,
        visible_changed,
        visible,
        forced: opts.visible,
    })
}

fn resolve_refresh(app: &mut App, window: WindowId) -> Option<StateChange> {
    let state = app.window_mut(window)?;
    let target = state.paint_target();
    let record = *state.focus_record();
    let visible = visible::derive(state.tree(), target, record.forced(), state.modality());
    if visible == record.visible() {
        return None;
    }
    Some(StateChange {
        previous: target,
        next: target,
        previous_painted: target,
        node_changed: false,
        visible_changed: true,
        visible,
        forced: record.forced(),
    })
}

fn write_state(app: &mut App, window: WindowId, change: &StateChange) {
    let Some(state) = app.window_mut(window) else {
        return;
    };
    {
        let record = state.focus_record_mut();
        if change.node_changed {
            record.set_node(change.next);
            record.set_active_descendant(None);
            record.bump_epoch();
        }
        record.set_visible(change.visible);
        record.set_forced(change.forced);
    }
    let next_painted = state.paint_target();
    let tree = state.tree_mut();
    if change.node_changed {
        for changed in [change.previous, change.next].into_iter().flatten() {
            crate::text_edit::apply_focus(tree, changed, Some(changed) == change.next);
            tree.mark_a11y(changed);
        }
        mark_reads_focus_chain(tree, change.previous_painted);
        mark_reads_focus_chain(tree, next_painted);
        scope::note_focused_child(tree, change.next);
    }
    if change.visible_changed {
        tree.mark_interaction_subscribers(crate::interaction::InteractionState::Focus);
    }
    let mut damage = LogicalRect::default();
    for target in [change.previous_painted, next_painted] {
        damage = damage.union(damage_ring(tree, target));
    }
    if !damage.is_empty() {
        state.request_damage(damage);
    }
}

fn emit_focus_changed(app: &mut App, window: WindowId, change: &StateChange, origin: FocusOrigin) {
    if let Some(state) = app.window_mut(window) {
        state.focus_record_mut().set_origin(origin);
    }
    if let Some(previous) = change.previous {
        let _ = crate::text_edit::cancel_composition(app, window, previous);
    }
    crate::text_edit::cancel_pointer_press(app, window);
    crate::text_edit::note_focus_change(app, window);
    crate::text_edit::sync_ime_cursor_area(app, window);
    let (active_descendant, visible) = app.window(window).map_or((None, change.visible), |state| {
        (
            state.focus_record().active_descendant(),
            state.focus_record().visible(),
        )
    });
    app.push_event(
        window,
        Event::NodeFocusChanged {
            window,
            previous: change.previous,
            current: change.next,
            active_descendant,
            origin,
            visible,
        },
    );
}

pub(crate) fn mark_reads_focus_chain(tree: &mut NodeTree, node: Option<NodeId>) {
    let mut cursor = node;
    while let Some(current) = cursor {
        if tree.get(current).is_err() {
            return;
        }
        let parent = tree.parent(current);
        if tree.subscribed_to(current, crate::interaction::InteractionState::Focus) {
            tree.mark_bind(current);
            tree.mark_paint(current);
        }
        cursor = parent;
    }
}

pub(crate) fn damage_ring(tree: &mut NodeTree, target: Option<NodeId>) -> LogicalRect {
    let Some(host) = target.and_then(|node| ring_host(tree, node)) else {
        return LogicalRect::default();
    };
    tree.mark_paint(host);
    let (Some(screen), Some(ring)) = (tree.node_screen_rect(host), tree.focus_ring(host)) else {
        return LogicalRect::default();
    };
    screen.outset(ring.offset + ring.width)
}
