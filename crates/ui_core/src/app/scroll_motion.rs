use std::{sync::Arc, time::Instant};

use smallvec::SmallVec;

use super::App;
use crate::{
    interaction::ScrollHandle,
    math::{LogicalPoint, px},
    node::id::NodeId,
    render::motion::{SCROLL_SPRING_EPSILON, ScrollHandoff, ScrollSlide},
    window::{Window, WindowId},
};

fn report(window: WindowId) -> Option<crate::render::motion_state::MotionReport> {
    crate::render::motion_state::motion_report(window)
}

fn slot_of(window: &Window, node: NodeId) -> Option<u32> {
    let slot = window.tree().scroll_slot_cached(node);
    if slot == 0 {
        return None;
    }
    (window.scroll_slot_nodes().get(slot as usize - 1) == Some(&node)).then_some(slot)
}

pub(crate) fn eligible(window: &Window, node: NodeId) -> bool {
    if !window.frames_via_sink() {
        return false;
    }
    let tree = window.tree();
    if tree.scroll_slot(node).is_none() || slot_of(window, node).is_none() {
        return false;
    }
    if !tree.subtree_has_screen_baked(node) {
        return true;
    }
    tree.scroll_layer_eligible(node, window.scale())
}

pub(crate) fn hold_virtual(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    from: LogicalPoint,
    to: LogicalPoint,
) -> bool {
    let Some(target) = app.windows.get(&window) else {
        return false;
    };
    let tree = target.tree();
    let Some(slot) = tree.virtual_slot(node) else {
        return true;
    };
    if tree.scroll_slot(node).is_none() {
        return false;
    }
    let viewport = crate::interaction::scroll::viewport(tree, node).size;
    let Some((first, last)) =
        crate::interaction::virtual_list::hold_window(slot, from.y, to.y, viewport.height)
    else {
        return false;
    };
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    if let Some(slot) = target.tree_mut().virtual_slot_mut(node)
        && slot.hold != Some((first, last))
    {
        slot.hold = Some((first, last));
    }
    app.rewindow_virtual(window, node);
    true
}

pub(crate) fn release_virtual(app: &mut App, window: WindowId, node: NodeId) {
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    let Some(slot) = target.tree_mut().virtual_slot_mut(node) else {
        return;
    };
    if slot.hold.take().is_none() {
        return;
    }
    app.rewindow_virtual(window, node);
}

fn visual_at(window: WindowId, handoff: &ScrollHandoff, now: Instant) -> [f32; 2] {
    report(window)
        .filter(|report| report.scroll_revision >= handoff.slide.revision)
        .and_then(|report| report.scroll_for(handoff.slide.slot))
        .unwrap_or_else(|| handoff.slide.sample_at(now))
}

fn settled(delta: [f32; 2]) -> bool {
    delta[0].abs() <= SCROLL_SPRING_EPSILON && delta[1].abs() <= SCROLL_SPRING_EPSILON
}

pub(crate) fn current_visual(app: &App, window: WindowId, node: NodeId) -> Option<LogicalPoint> {
    let target = app.windows.get(&window)?;
    if let Some(handoff) = target
        .scroll_handoffs()
        .iter()
        .find(|handoff| handoff.node == node)
    {
        let value = visual_at(window, handoff, Instant::now());
        return Some(LogicalPoint::new(px(value[0]), px(value[1])));
    }
    target.tree().scroll_slot(node).map(|slot| slot.offset)
}

pub(crate) fn sync_visual(app: &mut App, window: WindowId) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    if target.scroll_handoffs().is_empty() {
        return;
    }
    let now = Instant::now();
    let mut updates: SmallVec<[(NodeId, LogicalPoint); 4]> = SmallVec::new();
    for handoff in target.scroll_handoffs() {
        let value = visual_at(window, handoff, now);
        updates.push((handoff.node, LogicalPoint::new(px(value[0]), px(value[1]))));
    }
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    for (node, offset) in updates {
        if let Some(slot) = target.tree_mut().scroll_slot_mut(node)
            && slot.offset != offset
        {
            slot.offset = offset;
            target.a11y_note_scroll(node);
        }
    }
}

pub(crate) fn begin(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    from: LogicalPoint,
    to: LogicalPoint,
    velocity: LogicalPoint,
    now: Instant,
) -> bool {
    let Some(slot) = app
        .windows
        .get(&window)
        .and_then(|target| slot_of(target, node))
    else {
        return false;
    };
    let revision = app.next_scroll_revision;
    app.next_scroll_revision = app.next_scroll_revision.wrapping_add(1).max(1);
    let slide = ScrollSlide::new(
        revision,
        slot,
        [from.x.value(), from.y.value()],
        [to.x.value(), to.y.value()],
        [velocity.x.value(), velocity.y.value()],
        now,
    );
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    target.replace_scroll_handoff(ScrollHandoff { node, slide });
    target.note_scroll_slides();
    true
}

pub(crate) fn cancel(app: &mut App, window: WindowId, node: NodeId) -> bool {
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    if !target.remove_scroll_handoff(node) {
        return false;
    }
    target.note_scroll_slides();
    release_virtual(app, window, node);
    true
}

fn apply_target(app: &mut App, window: WindowId, node: NodeId, offset: LogicalPoint) {
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    target.remove_scroll_handoff(node);
    target.note_scroll_slides();
    release_virtual(app, window, node);
    let handle = ScrollHandle::new(window, node);
    let _ = app.scroll_to(&handle, offset);
    app.request_frame_hook();
}

pub(crate) fn catch_up_all(app: &mut App, window: WindowId, finish: bool) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    let handoffs: SmallVec<[ScrollHandoff; 2]> = target.scroll_handoffs().iter().copied().collect();
    if handoffs.is_empty() {
        return;
    }
    let now = Instant::now();
    for handoff in handoffs {
        let goal = LogicalPoint::new(px(handoff.slide.to[0]), px(handoff.slide.to[1]));
        if finish {
            apply_target(app, window, handoff.node, goal);
            continue;
        }
        let shown = visual_at(window, &handoff, now);
        let speed = handoff.slide.velocity_at(now);
        let visual = LogicalPoint::new(px(shown[0]), px(shown[1]));
        let delta = [
            handoff.slide.to[0] - shown[0],
            handoff.slide.to[1] - shown[1],
        ];
        if let Some(target) = app.windows.get_mut(&window) {
            target.remove_scroll_handoff(handoff.node);
            target.note_scroll_slides();
        }
        let handle = ScrollHandle::new(window, handoff.node);
        let _ = app.scroll_to(&handle, visual);
        if settled(delta) {
            apply_target(app, window, handoff.node, goal);
            continue;
        }
        app.request_frame();
        let _ = begin(
            app,
            window,
            handoff.node,
            visual,
            goal,
            LogicalPoint::new(px(speed[0]), px(speed[1])),
            now,
        );
    }
}

pub(crate) fn sync_completion(app: &mut App, window: WindowId, completed: bool) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    if target.scroll_handoffs().is_empty() {
        return;
    }
    let current = report(window);
    let by_report = completed
        && current.as_ref().is_some_and(|report| {
            if !report.done {
                return false;
            }
            let latest = target
                .scroll_handoffs()
                .iter()
                .map(|handoff| handoff.slide.revision)
                .max()
                .unwrap_or(0);
            report.scroll_revision >= latest
        });
    let by_time = target.gpu_motion_frames()
        && !target.motion_tracks_active()
        && target
            .scroll_handoffs()
            .iter()
            .all(|handoff| handoff.slide.finished_at(Instant::now()));
    if by_report || by_time {
        catch_up_all(app, window, true);
    }
}

pub(crate) fn take_slides(window: &mut Window, full: bool) -> Option<Arc<[ScrollSlide]>> {
    if full && !window.scroll_handoffs().is_empty() {
        window.note_scroll_handoffs_stale();
        window.clear_scroll_slides_dirty();
        return Some(Arc::from([]));
    }
    if !window.scroll_slides_dirty() {
        return None;
    }
    window.clear_scroll_slides_dirty();
    let slides: Vec<ScrollSlide> = window
        .scroll_handoffs()
        .iter()
        .map(|handoff| handoff.slide)
        .collect();
    Some(Arc::from(slides))
}
