use super::Window;
use crate::node::id::NodeId;

fn a11y_focus(window: &Window) -> Option<NodeId> {
    let tree = &window.tree;
    if let Some(node) = tree
        .a11y_focus_declaration()
        .filter(|node| tree.get(*node).is_ok())
    {
        return Some(node);
    }
    let focus = window.effective_focus()?;
    let suppressed = tree
        .a11y_of(focus)
        .is_some_and(|slot| slot.patch.focused == Some(false));
    (!suppressed).then_some(focus)
}

fn a11y_caret(window: &Window) -> Option<(NodeId, usize)> {
    window
        .ime_cursor
        .map(|request| (request.node, request.byte_index))
}

fn a11y_active_descendant(window: &Window) -> Option<NodeId> {
    window
        .focus_record()
        .active_descendant()
        .filter(|node| window.tree.get(*node).is_ok())
}

pub(crate) fn a11y_urgent_pending(window: &Window) -> bool {
    window.a11y.urgent_pending(
        &window.tree,
        a11y_focus(window),
        a11y_active_descendant(window),
        a11y_caret(window),
    )
}

pub(crate) fn a11y_note_urgent(window: &mut Window) {
    window.a11y.note_urgent();
}

pub(crate) fn a11y_pending(window: &Window) -> bool {
    window.a11y.pending(&window.tree, a11y_focus(window)) || popup_a11y_pending(window)
}

fn popup_a11y_pending(window: &Window) -> bool {
    let mut diagnostics = Vec::new();
    let popup = crate::a11y::popup::project(&window.tree, window.popups(), &mut diagnostics);
    window.a11y.popup_changed(&popup)
}

pub(crate) fn a11y_focus_pending(window: &Window) -> bool {
    window.a11y.focus_pending(&window.tree, a11y_focus(window))
}

pub(crate) fn a11y_consumer_epoch(window: &Window) -> crate::a11y::adapter::A11yConsumerEpoch {
    window.a11y.consumer_epoch()
}

pub(crate) fn a11y_consumer_epoch_pending(window: &Window) -> bool {
    window.a11y.consumer_epoch_pending()
}

pub(crate) fn a11y_backlog_pending(window: &Window) -> bool {
    window.a11y.backlog()
}

pub(crate) fn a11y_rebuild_pending(window: &Window) -> bool {
    window.a11y.rebuild_pending()
}

pub(crate) fn a11y_engine_of(
    window: &Window,
    id: crate::a11y::A11yNodeId,
) -> Option<crate::node::id::NodeId> {
    window.a11y.engine_of(id)
}

#[cfg(test)]
pub(crate) fn a11y_stable_id(
    window: &Window,
    node: crate::node::id::NodeId,
) -> Option<crate::a11y::A11yNodeId> {
    window.a11y.stable_of(node)
}

pub(crate) fn a11y_force_full(window: &mut Window) {
    window.a11y.force_full();
}

pub(crate) fn a11y_take(
    window: &mut Window,
    diagnostics: &mut Vec<crate::a11y::A11yDiagnostic>,
) -> Option<crate::a11y::A11yTreeSnapshot> {
    let focus = a11y_focus(window);
    let active_descendant = a11y_active_descendant(window);
    let caret = a11y_caret(window);
    let popup = crate::a11y::popup::project(&window.tree, window.popups(), diagnostics);
    let Window {
        tree,
        a11y,
        scale,
        options,
        ..
    } = window;
    a11y.take(
        tree,
        focus,
        active_descendant,
        *scale,
        options.title.as_str(),
        caret,
        diagnostics,
        &popup,
    )
}

pub(crate) fn a11y_note_scroll(window: &mut Window, container: crate::node::id::NodeId) {
    window.a11y.invalidate_subtree(container);
    if let Some(root) = crate::a11y::tree::lifted_scroll_root(&window.tree, container) {
        window.tree.mark_a11y(root);
    }
}

pub(crate) fn a11y_only_frame(window: &Window) -> bool {
    a11y_pending(window)
        && !window.tree.has_layout_work()
        && !window.tree.has_paint_work()
        && !window.tree.has_effect_work()
        && !window.tree.has_bind_work()
        && !window.full_damage_pending
        && window.pending_damage.is_none()
        && !window.atlas_rects_pending()
        && !window.popups().dirty().any()
        && !window.popups().animating()
}

#[cfg(feature = "test-support")]
pub(crate) fn a11y_only_frames(window: &Window) -> usize {
    window.a11y.a11y_only_frames()
}

#[cfg(feature = "test-support")]
pub(crate) fn record_a11y_only_frame(window: &mut Window) {
    window.record = Some(crate::window::record::a11y_only_record(window));
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn set_a11y_capture(window: &mut Window, on: bool) {
    window.a11y.set_capture(on);
}
