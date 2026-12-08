use smallvec::SmallVec;

use crate::{
    app::{App, popup as app_popup},
    focus::record::FocusOrigin,
    math::LogicalPoint,
    popup::{
        DismissOutcome, DismissReason, PopupClose, PopupDismiss, PopupDismissHandler, PopupError,
        PopupId, PopupState, PopupTier,
    },
    window::WindowId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressRouting {
    Dispatch,
    Consume,
}

fn take_handler(app: &mut App, window: WindowId, id: PopupId) -> Option<PopupDismissHandler> {
    app.window_mut(window)
        .and_then(|target| target.popups_mut().take_handler(id))
}

fn restore_handler(app: &mut App, window: WindowId, id: PopupId, handler: PopupDismissHandler) {
    if let Some(target) = app.window_mut(window)
        && target.popups().entry(id).is_ok()
    {
        target.popups_mut().restore_handler(id, handler);
    }
}

pub(crate) fn dispatch(
    app: &mut App,
    window: WindowId,
    id: PopupId,
    reason: DismissReason,
) -> DismissOutcome {
    let handler = take_handler(app, window, id);
    let pointer = app_popup::popup_pointer(app, window);
    let outcome = match handler.as_ref() {
        Some(handle) => handle(
            app,
            PopupDismiss {
                id,
                reason,
                pointer,
            },
        ),
        None => DismissOutcome::Close,
    };
    if outcome == DismissOutcome::Ignore
        && let Some(handler) = handler
    {
        restore_handler(app, window, id, handler);
    }
    outcome
}

pub(crate) fn apply_outcome(
    app: &mut App,
    window: WindowId,
    id: PopupId,
    outcome: DismissOutcome,
) -> bool {
    match outcome {
        DismissOutcome::Ignore => false,
        DismissOutcome::Close => {
            begin_close(app, window, id);
            true
        }
        DismissOutcome::CloseChain => {
            begin_close_chain(app, window, id);
            true
        }
    }
}

fn block_entry(app: &mut App, window: WindowId, id: PopupId) {
    let Some(target) = app.window_mut(window) else {
        return;
    };
    let Ok(entry) = target.popups().entry(id) else {
        return;
    };
    if !matches!(entry.state, PopupState::Opening | PopupState::Open) {
        return;
    }
    let node = entry.node;
    let paint_offset = entry.paint_offset;
    let pivot = entry.paint_center();
    let (opacity, scale) = target
        .tree()
        .popup_transform(node)
        .map_or((1.0, 1.0), |transform| (transform.opacity, transform.scale));
    target.tree_mut().set_popup_transform(
        node,
        Some(crate::node::tree::PopupTransform {
            offset: paint_offset,
            opacity,
            scale,
            pivot,
            blocked: true,
        }),
    );
}

pub(crate) fn begin_close(app: &mut App, window: WindowId, id: PopupId) {
    begin_close_inner(app, window, id, false);
}

fn mark_closing(app: &mut App, window: WindowId, id: PopupId) {
    if let Some(target) = app.window_mut(window) {
        let _ = target.popups_mut().set_state(id, PopupState::Closing);
    }
}

pub(crate) fn begin_close_chain(app: &mut App, window: WindowId, id: PopupId) {
    begin_close_inner(app, window, id, true);
}

fn begin_close_inner(app: &mut App, window: WindowId, id: PopupId, chain: bool) {
    let reduce_motion = app.reduce_motion();
    let Some(target) = app.window(window) else {
        return;
    };
    let stack = target.popups();
    let mut subtree = match stack.subtree(id) {
        Ok(subtree) => subtree,
        Err(_) => return,
    };
    if chain
        && let Some(root) = stack.chain_root(id)
        && let Ok(chain_subtree) = stack.subtree(root)
    {
        subtree = chain_subtree;
    }
    let modal_descendants: SmallVec<[PopupId; 8]> = subtree
        .iter()
        .copied()
        .filter(|current| stack.entry(*current).is_ok_and(|entry| entry.is_modal()))
        .flat_map(|modal| stack.owner_modal_descendants(modal))
        .collect();
    for descendant in modal_descendants {
        if !subtree.contains(&descendant) {
            subtree.push(descendant);
        }
    }
    let ordered: SmallVec<[PopupId; 8]> = subtree.iter().rev().copied().collect();
    let scrims: SmallVec<[PopupId; 2]> = subtree
        .iter()
        .filter_map(|id| {
            stack
                .entry(*id)
                .ok()
                .filter(|entry| entry.is_modal())
                .and_then(|_| stack.scrim_of(*id))
        })
        .collect();
    let mut candidates: SmallVec<[(PopupId, PopupState, crate::popup::PopupAnimation); 10]> =
        SmallVec::with_capacity(ordered.len() + scrims.len());
    for current in scrims.iter().copied() {
        if let Ok(entry) = stack.entry(current) {
            candidates.push((current, entry.state, entry.animation));
        }
    }
    candidates.extend(ordered.iter().filter_map(|current| {
        stack
            .entry(*current)
            .ok()
            .map(|entry| (*current, entry.state, entry.animation))
    }));
    let cascaded: SmallVec<[PopupId; 8]> = candidates
        .iter()
        .filter(|(current, state, _)| {
            *current != id && state.is_dismissable() && !scrims.contains(current)
        })
        .map(|(current, _, _)| *current)
        .collect();
    for descendant in cascaded {
        notify_dismiss(app, window, descendant, DismissReason::ParentClosed);
    }
    let now = app.frame_time();
    let mut animated = false;
    for (current, state, animation) in candidates {
        if matches!(state, PopupState::Closing) {
            continue;
        }
        block_entry(app, window, current);
        mark_closing(app, window, current);
        if let Some(target) = app.window(window)
            && let Ok(entry) = target.popups().entry(current)
        {
            let node = entry.node;
            crate::focus::scope::exit(app, window, node, FocusOrigin::Popup);
        }
        if animation == crate::popup::PopupAnimation::None || reduce_motion {
            app_popup::close_popup_now(app, current);
            continue;
        }
        animated = true;
        let Some(target) = app.window_mut(window) else {
            return;
        };
        let Ok(entry) = target.popups().entry(current) else {
            continue;
        };
        let node = entry.node;
        let paint_offset = entry.paint_offset;
        let fade_only = entry.is_fade_only();
        let transform = target.tree().popup_transform(node);
        let opacity = transform.map_or(1.0, |transform| transform.opacity);
        let scale_from = transform.map_or(1.0, |transform| transform.scale);
        let scale_to = if animation == crate::popup::PopupAnimation::FadeScale && !fade_only {
            crate::popup::POPUP_SCALE_FROM
        } else {
            scale_from
        };
        target
            .popups_mut()
            .push_animation(crate::popup::PopupAnimationState {
                id: current,
                kind: crate::popup::PopupAnimationKind::Closing,
                started: now,
                paint_offset,
                opacity,
                scale_from,
                scale_to,
            });
    }
    if animated {
        app.wake();
    }
}

pub(crate) fn finalize_close(app: &mut App, window: WindowId, id: PopupId) {
    let node = {
        let Some(target) = app.window_mut(window) else {
            return;
        };
        target.popups_mut().remove_animation(id);
        let node = target.popups().entry(id).ok().map(|entry| entry.node);
        if let Some(node) = node {
            target.tree_mut().set_popup_transform(node, None);
        }
        node
    };
    if node.is_none() {
        return;
    }
    app_popup::close_popup_now(app, id);
}

fn close_is_auto(entry: &crate::popup::PopupEntry) -> bool {
    entry.close == PopupClose::Auto
}

pub(crate) fn escape_allowed(entry: &crate::popup::PopupEntry) -> bool {
    match entry.close {
        PopupClose::Auto | PopupClose::Manual => true,
        PopupClose::Modal { dismissible } => dismissible,
    }
}

pub(crate) fn on_pointer_down(
    app: &mut App,
    window: WindowId,
    position: LogicalPoint,
) -> PressRouting {
    let (hit, closing) = {
        let Some(target) = app.window(window) else {
            return PressRouting::Dispatch;
        };
        let stack = target.popups();
        if stack.is_empty() {
            return PressRouting::Dispatch;
        }
        let tree = target.tree();
        let hit = tree.hit_test(position).map(|result| result.node);
        let closing = hit.and_then(|node| stack.opener_chain_closing(tree, node));
        (hit, closing)
    };
    if let Some(closing) = closing
        && cancel_close(app, window, closing)
    {
        return PressRouting::Consume;
    }
    let Some(target) = app.window(window) else {
        return PressRouting::Dispatch;
    };
    let stack = target.popups();
    let tree = target.tree();
    let modal = stack.order().iter().rev().copied().find(|id| {
        stack.entry(*id).is_ok_and(|entry| {
            matches!(entry.close, PopupClose::Modal { .. }) && entry.state.is_visible()
        })
    });
    let inside_modal = modal.is_some_and(|modal| {
        hit.is_some_and(|node| {
            stack
                .entry(modal)
                .is_ok_and(|entry| crate::focus::scope::contains(target, entry.node, node))
        })
    });
    if modal.is_some() && !inside_modal {
        return PressRouting::Consume;
    }
    let scope = modal;
    let auto_roots: SmallVec<[PopupId; 4]> = stack
        .auto_roots(scope)
        .into_iter()
        .filter(|id| stack.entry(*id).is_ok_and(close_is_auto))
        .collect();
    if !auto_roots.is_empty() {
        let inside_any = auto_roots.iter().any(|root| {
            stack.subtree_hit_contains(*root, position)
                || hit.is_some_and(|node| stack.opener_chain(tree, node) == Some(*root))
        });
        if !inside_any {
            for root in auto_roots.iter().rev().copied() {
                let outcome = dispatch(app, window, root, DismissReason::OutsidePress);
                let _ = apply_outcome(app, window, root, outcome);
            }
            return PressRouting::Dispatch;
        }
    }
    if let Some(node) = hit
        && let Some(chain) = stack.opener_chain(tree, node)
    {
        if !stack.entry(chain).is_ok_and(close_is_auto) {
            return PressRouting::Dispatch;
        }
        let outcome = dispatch(app, window, chain, DismissReason::Toggle);
        let closed = apply_outcome(app, window, chain, outcome);
        return if closed {
            PressRouting::Consume
        } else {
            PressRouting::Dispatch
        };
    }
    if let Some(popup) = stack.popup_at(position) {
        let deepest = stack.subtree(popup).is_ok_and(|subtree| subtree.len() == 1);
        if !deepest {
            let children: SmallVec<[PopupId; 4]> = stack
                .children(popup)
                .into_iter()
                .filter(|child| {
                    stack
                        .entry(*child)
                        .is_ok_and(|entry| entry.state.is_dismissable())
                })
                .collect();
            for child in children.into_iter().rev() {
                begin_close(app, window, child);
            }
        }
        return PressRouting::Dispatch;
    }
    if let Some(top_auto) = auto_roots.last().copied() {
        let outcome = dispatch(app, window, top_auto, DismissReason::OutsidePress);
        let _ = apply_outcome(app, window, top_auto, outcome);
    }
    PressRouting::Dispatch
}

pub(crate) fn request_close(
    app: &mut App,
    window: WindowId,
    id: PopupId,
    reason: DismissReason,
) -> Result<bool, PopupError> {
    let dismissable = {
        let Some(target) = app.window(window) else {
            return Err(PopupError::UnknownWindow { window });
        };
        target.popups().entry(id)?.state.is_dismissable()
    };
    if !dismissable {
        return Ok(false);
    }
    let outcome = dispatch(app, window, id, reason);
    let still_open = app
        .window(window)
        .is_some_and(|target| target.popups().entry(id).is_ok());
    if !still_open {
        return Ok(true);
    }
    Ok(apply_outcome(app, window, id, outcome))
}

pub(crate) fn escape(app: &mut App, window: WindowId) -> bool {
    let Some(target) = app.window(window) else {
        return false;
    };
    let stack = target.popups();
    let Some(top) = stack.topmost_dismissable_non_scrim() else {
        return false;
    };
    if !stack.entry(top).is_ok_and(escape_allowed) {
        return false;
    }
    request_close(app, window, top, DismissReason::Escape).unwrap_or(false)
}

pub(crate) fn notify_dismiss(app: &mut App, window: WindowId, id: PopupId, reason: DismissReason) {
    let handler = {
        let Some(target) = app.window_mut(window) else {
            return;
        };
        if !target
            .popups()
            .entry(id)
            .is_ok_and(|entry| entry.state.is_dismissable())
        {
            return;
        }
        target.popups_mut().take_handler(id)
    };
    let Some(handler) = handler else {
        return;
    };
    let pointer = app_popup::popup_pointer(app, window);
    let _ = handler(
        app,
        PopupDismiss {
            id,
            reason,
            pointer,
        },
    );
    if let Some(target) = app.window_mut(window) {
        let stack = target.popups_mut();
        if stack.entry(id).is_ok() {
            stack.restore_handler(id, handler);
        }
    }
}

pub(crate) fn cancel_close(app: &mut App, window: WindowId, id: PopupId) -> bool {
    let Some(target) = app.window_mut(window) else {
        return false;
    };
    let Ok(entry) = target.popups().entry(id) else {
        return false;
    };
    if !matches!(entry.state, PopupState::Closing) {
        return false;
    }
    let node = entry.node;
    target.popups_mut().remove_animation(id);
    target.popups_mut().mark_dirty();
    crate::popup::animation::start_open(app, window, id);
    crate::focus::scope::enter(app, window, node, FocusOrigin::Popup);
    app.wake();
    true
}

pub(crate) fn anchor_lost(app: &mut App, window: WindowId, id: PopupId) -> bool {
    let Some(target) = app.window(window) else {
        return false;
    };
    let Some(entry) = target.popups().entry(id).ok() else {
        return false;
    };
    if !entry.state.is_dismissable() || !close_is_auto(entry) {
        return false;
    }
    if let Some(target) = app.window_mut(window) {
        target
            .popups_mut()
            .push_diagnostic(crate::popup::PopupDiagnostic::AnchorLost { id });
    }
    let outcome = dispatch(app, window, id, DismissReason::AnchorLost);
    if outcome == DismissOutcome::Ignore {
        return false;
    }
    if let Some(root) = app
        .window(window)
        .and_then(|target| target.popups().chain_root(id))
    {
        begin_close_chain(app, window, root);
    }
    true
}

pub(crate) fn window_deactivated(app: &mut App, window: WindowId) {
    let Some(target) = app.window(window) else {
        return;
    };
    let stack = target.popups();
    let candidates: SmallVec<[PopupId; 8]> = stack
        .dismissable_entries()
        .into_iter()
        .filter(|id| {
            stack.entry(*id).is_ok_and(|entry| {
                entry.parent.is_none() && (close_is_auto(entry) || entry.tier == PopupTier::Hint)
            })
        })
        .collect();
    for id in candidates.into_iter().rev() {
        let outcome = dispatch(app, window, id, DismissReason::FocusLost);
        let _ = apply_outcome(app, window, id, outcome);
    }
}
