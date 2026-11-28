use smallvec::SmallVec;

use crate::{
    app::App,
    interaction::{ScrollHandle, scroll},
    math::{LogicalPoint, LogicalPx},
    node::id::NodeId,
    window::WindowId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RevealOutcome {
    Settled,
    Pending,
}

pub(crate) fn apply(app: &mut App, window: WindowId, node: NodeId) {
    if reveal(app, window, node) == Some(RevealOutcome::Pending)
        && let Some(target) = app.window_mut(window)
    {
        target.set_pending_reveal(Some(node));
    }
}

pub(crate) fn flush_pending(app: &mut App, window: WindowId) {
    let Some(node) = app
        .window_mut(window)
        .and_then(|target| target.take_pending_reveal())
    else {
        return;
    };
    let _ = reveal(app, window, node);
}

fn reveal(app: &mut App, window: WindowId, node: NodeId) -> Option<RevealOutcome> {
    let target = app.window(window)?;
    let tree = target.tree();
    tree.get(node).ok()?;
    if tree.editable(node).is_some() || !tree.is_effectively_visible(node) {
        return None;
    }
    let containers: SmallVec<[NodeId; 8]> = scroll::scroll_ancestors(tree, node)
        .map(|(container, _)| container)
        .filter(|container| *container != node)
        .collect();
    if containers.is_empty() {
        return Some(RevealOutcome::Settled);
    }
    let absolute = tree.get(node).ok()?.layout().bounds;
    if absolute.size.width <= LogicalPx::ZERO
        || absolute.size.height <= LogicalPx::ZERO
        || !absolute.origin.x.is_finite()
        || !absolute.origin.y.is_finite()
    {
        return Some(RevealOutcome::Pending);
    }
    let mut below = LogicalPoint::ZERO;
    for container in containers {
        let target = app.window(window)?;
        let tree = target.tree();
        let Some(slot) = tree.scroll_slot(container) else {
            continue;
        };
        let viewport = scroll::viewport(tree, container);
        if viewport.size.width <= LogicalPx::ZERO || viewport.size.height <= LogicalPx::ZERO {
            return Some(RevealOutcome::Pending);
        }
        let rect = absolute.translate(LogicalPoint::new(-below.x, -below.y));
        let axes = scroll::reveal_axes(&slot, viewport, rect, LogicalPoint::ZERO);
        let wanted = LogicalPoint::new(
            axes.x.unwrap_or(slot.offset.x),
            axes.y.unwrap_or(slot.offset.y),
        );
        let next = scroll::clamp_reveal(&slot, viewport, wanted);
        let applied = if next == slot.offset {
            slot.offset
        } else if app
            .scroll_to(&ScrollHandle::new(window, container), next)
            .is_ok()
        {
            next
        } else {
            slot.offset
        };
        below = LogicalPoint::new(below.x + applied.x, below.y + applied.y);
    }
    Some(RevealOutcome::Settled)
}
