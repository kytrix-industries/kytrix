use super::App;
use crate::{
    error::EngineError,
    math::{LogicalPx, LogicalRect},
    node::id::NodeId,
    window::WindowId,
};

pub(crate) fn request_frame(app: &mut App, window: WindowId) -> Result<(), EngineError> {
    let Some(target) = app.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    target.note_frame_request();
    app.wake();
    Ok(())
}

pub(crate) fn request_repaint(
    app: &mut App,
    window: WindowId,
    damage: LogicalRect,
) -> Result<(), EngineError> {
    let Some(target) = app.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    if !damage.is_convertible() {
        return Ok(());
    }
    let size = target.size();
    let frame = LogicalRect::new(LogicalPx::ZERO, LogicalPx::ZERO, size.width, size.height);
    let damage = damage.intersect(frame);
    if damage.is_empty() {
        return Ok(());
    }
    target.request_damage(damage);
    app.wake();
    Ok(())
}

pub(crate) fn request_full_repaint(app: &mut App, window: WindowId) -> Result<(), EngineError> {
    let Some(target) = app.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    target.request_full_repaint();
    app.wake();
    Ok(())
}

pub(crate) fn request_repaint_window(app: &mut App, window: WindowId) -> Result<(), EngineError> {
    request_full_repaint(app, window)
}

pub(crate) fn request_node_repaint(
    app: &mut App,
    window: WindowId,
    node: NodeId,
) -> Result<bool, EngineError> {
    let Some(target) = app.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    let tree = target.tree_mut();
    if tree.get(node).is_err() {
        return Err(EngineError::StaleNode { node });
    }
    if !tree.is_effectively_visible(node) {
        return Ok(false);
    }
    tree.mark_subtree_paint(node);
    app.wake();
    Ok(true)
}
