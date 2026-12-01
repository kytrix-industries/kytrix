use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use smallvec::SmallVec;

use super::App;
use crate::{
    interaction::{Easing, ScrollHandle},
    math::{LogicalPoint, px},
    node::id::NodeId,
    render::motion::{ScrollHandoff, ScrollSlide},
    window::{Window, WindowId},
};

pub(crate) const SCROLL_SLIDE_DURATION: Duration = Duration::from_millis(100);
pub(crate) const SCROLL_SLIDE_EASING: Easing = Easing::EaseOutCubic;

fn report(window: WindowId) -> Option<crate::render::compositor_thread::MotionReport> {
    crate::render::compositor_thread::compositor().motion_report(window)
}

fn slot_of(window: &Window, node: NodeId) -> Option<u32> {
    let slot = window.tree().scroll_slot_cached(node);
    if slot == 0 {
        return None;
    }
    (window.scroll_slot_nodes().get(slot as usize - 1) == Some(&node)).then_some(slot)
}

pub(crate) fn eligible(window: &Window, node: NodeId) -> bool {
    if !window.compositor_owns_frames() {
        return false;
    }
    let tree = window.tree();
    if tree.scroll_slot(node).is_none() || slot_of(window, node).is_none() {
        return false;
    }
    if tree.has_screen_baked_nodes() {
        return false;
    }
    if tree
        .scroll_containers()
        .iter()
        .any(|other| *other != node && tree.is_ancestor(node, *other))
    {
        return false;
    }
    !tree
        .virtual_containers()
        .iter()
        .any(|other| *other == node || tree.is_ancestor(node, *other))
}

fn visual_at(window: WindowId, handoff: &ScrollHandoff, now: Instant) -> [f32; 2] {
    report(window)
        .filter(|report| report.scroll_revision >= handoff.slide.revision)
        .and_then(|report| report.scroll_for(handoff.slide.slot))
        .unwrap_or_else(|| handoff.slide.sample_at(now))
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
        }
    }
}

pub(crate) fn begin(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    from: LogicalPoint,
    to: LogicalPoint,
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
    let slide = ScrollSlide {
        revision,
        slot,
        from: [from.x.value(), from.y.value()],
        to: [to.x.value(), to.y.value()],
        start: now,
        duration: SCROLL_SLIDE_DURATION,
        easing: SCROLL_SLIDE_EASING,
    };
    let Some(target) = app.windows.get_mut(&window) else {
        return false;
    };
    target.replace_scroll_handoff(ScrollHandoff { node, slide });
    target.note_scroll_slides();
    if !app.compositor_waker_installed {
        app.install_compositor_waker();
        app.compositor_waker_installed = true;
    }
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
    true
}

fn apply_target(app: &mut App, window: WindowId, node: NodeId, offset: LogicalPoint) {
    let Some(target) = app.windows.get_mut(&window) else {
        return;
    };
    target.remove_scroll_handoff(node);
    target.note_scroll_slides();
    let handle = ScrollHandle::new(window, node);
    let _ = app.scroll_to(&handle, offset);
    app.request_frame();
}

pub(crate) fn catch_up_all(app: &mut App, window: WindowId) {
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    let handoffs: SmallVec<[ScrollHandoff; 2]> = target.scroll_handoffs().iter().copied().collect();
    for handoff in handoffs {
        let offset = LogicalPoint::new(px(handoff.slide.to[0]), px(handoff.slide.to[1]));
        apply_target(app, window, handoff.node, offset);
    }
}

pub(crate) fn sync_completion(app: &mut App, window: WindowId, completed: bool) {
    if !completed {
        return;
    }
    let Some(target) = app.windows.get(&window) else {
        return;
    };
    if target.scroll_handoffs().is_empty() {
        return;
    }
    let Some(report) = report(window) else {
        return;
    };
    if !report.done {
        return;
    }
    let latest = target
        .scroll_handoffs()
        .iter()
        .map(|handoff| handoff.slide.revision)
        .max()
        .unwrap_or(0);
    if report.scroll_revision < latest {
        return;
    }
    catch_up_all(app, window);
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
