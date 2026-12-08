#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
use std::time::Instant;

use super::{App, RemoveOutcome, input};
use crate::{
    error::EngineError,
    math::DevicePixelRatio,
    node::{dependency::Owner, id::NodeId, signal::SignalScope},
    window::{
        MAX_WINDOW_ID, Window, WindowId, WindowOptions,
        resources::{FrameTickReport, WindowGpuBudgetReport},
    },
};

pub(crate) struct WindowSet {
    pub windows: ahash::HashMap<WindowId, Window>,
    pub next_window_id: u32,
    pub focused: Option<WindowId>,
    pub scopes: ahash::HashMap<WindowId, SignalScope>,
    pub control: Option<(WindowId, crate::window::WindowControl)>,
    pub close_handlers: ahash::HashMap<WindowId, crate::event::CloseHandler>,
    pub schedule: crate::window::resources::WindowSchedule,
    pub gpu_budget_bytes: u64,
}

impl WindowSet {
    pub(crate) fn new() -> Self {
        Self {
            windows: ahash::HashMap::default(),
            next_window_id: 1,
            focused: None,
            scopes: ahash::HashMap::default(),
            control: None,
            close_handlers: ahash::HashMap::default(),
            schedule: crate::window::resources::WindowSchedule::new(
                crate::window::resources::DEFAULT_MAX_WINDOWS_PER_TICK,
            ),
            gpu_budget_bytes: crate::window::resources::DEFAULT_WINDOW_GPU_BUDGET_BYTES,
        }
    }
}

impl Default for WindowSet {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn remove_node(
    app: &mut App,
    window: WindowId,
    node: NodeId,
) -> Result<RemoveOutcome, EngineError> {
    remove(app, window, node, None)
}

pub(crate) fn remove_node_with_scope(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    scope: SignalScope,
) -> Result<RemoveOutcome, EngineError> {
    remove(app, window, node, Some(scope))
}

pub(crate) fn remove_subtree(
    app: &mut App,
    window: WindowId,
    node: NodeId,
) -> Result<ahash::HashSet<NodeId>, EngineError> {
    let mut ids: Vec<NodeId> = Vec::new();
    {
        let Some(target) = app.window_set.windows.get(&window) else {
            return Err(EngineError::UnknownWindow { window });
        };
        let tree = target.tree();
        if tree.get(node).is_err() || node == tree.root() {
            return Err(EngineError::StaleNode { node });
        }
        tree.for_each_subtree(node, |id| ids.push(id));
    }
    let removed_set: ahash::HashSet<NodeId> = ids.into_iter().collect();
    detach_subtree(app, window, node)?;
    Ok(removed_set)
}

fn detach_subtree(app: &mut App, window: WindowId, node: NodeId) -> Result<(), EngineError> {
    let App {
        window_set, graph, ..
    } = app;
    let windows = &mut window_set.windows;
    let Some(target) = windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    let detached = target.tree_mut().remove(node)?;
    for (removed_node, channel, deps) in detached {
        for signal in deps {
            graph.detach(
                signal,
                Owner {
                    window,
                    node: removed_node,
                    channel,
                },
            );
        }
    }
    Ok(())
}

fn remove(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    scope: Option<SignalScope>,
) -> Result<RemoveOutcome, EngineError> {
    let (mut outcome, removed_ids) = {
        let Some(target) = app.window_set.windows.get(&window) else {
            return Err(EngineError::UnknownWindow { window });
        };
        let tree = target.tree();
        if tree.get(node).is_err() || node == tree.root() {
            return Err(EngineError::StaleNode { node });
        }
        let mut ids: Vec<NodeId> = Vec::with_capacity(16);
        tree.for_each_subtree(node, |id| ids.push(id));
        let outcome = RemoveOutcome {
            removed_nodes: ids.len(),
            ..RemoveOutcome::default()
        };
        (outcome, ids)
    };
    let removed_set: ahash::HashSet<NodeId> = removed_ids.into_iter().collect();
    #[cfg(debug_assertions)]
    {
        let tree = app
            .window_set
            .windows
            .get(&window)
            .expect("① 已校验窗口")
            .tree();
        let mut cursor = tree.parent(node);
        while let Some(ancestor) = cursor {
            let removed_row_mounted = tree.virtual_slot(ancestor).is_some_and(|slot| {
                slot.mounted
                    .iter()
                    .any(|(_, row)| removed_set.contains(row))
            });
            debug_assert!(
                !removed_row_mounted,
                "remove_node 删除了虚拟列表的已挂载行：行只能由引擎回收（set_virtual_items / 滚动）。\
                 死 mounted 项会让该条目永不再挂载；请改数据源后调用 set_virtual_items"
            );
            cursor = tree.parent(ancestor);
        }
    }
    if let Some(scope) = scope
        && scope != SignalScope::ROOT
        && let Some(reader) = app
            .graph
            .node_reader_outside(app.store.scope_signals(scope), &removed_set)
    {
        return Err(EngineError::ScopeOwnershipMismatch {
            node,
            scope,
            reader,
        });
    }
    let captured = app.window_set.windows.get(&window).is_some_and(|target| {
        let tree = target.tree();
        target
            .pointer()
            .capture
            .is_some_and(|captured| tree.is_ancestor(node, captured))
    });
    if captured {
        app.cancel_pointer_session(window);
        app.input_state.events.push(
            window,
            crate::event::Event::Input(crate::event::InputEvent::PointerCancel {
                timestamp: std::time::Instant::now(),
            }),
        );
    }
    let removed_hover_chain = app.window_set.windows.get(&window).and_then(|target| {
        let hovered = target.pointer().hovered?;
        removed_set
            .contains(&hovered)
            .then(|| crate::interaction::style::chain(target.tree(), Some(hovered)))
    });
    let removed_press_chain = app.window_set.windows.get(&window).and_then(|target| {
        let pressed = target.press_style_target()?;
        removed_set
            .contains(&pressed)
            .then(|| crate::interaction::style::chain(target.tree(), Some(pressed)))
    });
    crate::focus::scope::exit_removed_subtree(app, window, &removed_set);
    detach_subtree(app, window, node)?;
    input::cleanup_removed_pointer_state(
        app,
        window,
        &removed_set,
        removed_hover_chain,
        removed_press_chain,
    );
    let (scoped_key_bindings, timers, animations) =
        cleanup_removed_subtree(app, window, &removed_set);
    outcome.scoped_key_bindings = scoped_key_bindings;
    outcome.timers = timers;
    outcome.animations = animations;
    super::popup::reap_orphan_scrims(app, window);
    if let Some(scope) = scope {
        let animations_before = app.animation_state.animations.len();
        outcome.released_values = app.release_scope(scope);
        outcome.animations += animations_before - app.animation_state.animations.len();
    }
    app.wake();
    Ok(outcome)
}

pub(crate) fn cleanup_removed_subtree(
    app: &mut App,
    window: WindowId,
    removed: &ahash::HashSet<NodeId>,
) -> (usize, usize, usize) {
    let scoped_key_bindings = {
        let Some(target) = app.window_set.windows.get(&window) else {
            return (0, 0, 0);
        };
        let tree = target.tree();
        let before = app.input_state.scoped_bindings.len();
        app.input_state
            .scoped_bindings
            .retain(|scoped| scoped.window != window || tree.get(scoped.scope).is_ok());
        before - app.input_state.scoped_bindings.len()
    };
    let timers = super::timer::retain_live_scopes(app, window);
    if app
        .caret_blink()
        .owner()
        .is_some_and(|owner| removed.contains(&owner))
    {
        app.caret_blink_mut().release_owner();
        crate::text_edit::resume_after_owner_release(app);
    }
    let animations = super::animation::cancel_node_animations(app, window, removed);
    crate::focus::repair::repair(app, window);
    (scoped_key_bindings, timers, animations)
}

pub(crate) fn is_input_blocked_by_modal(app: &App, window: WindowId) -> bool {
    app.window_set
        .windows
        .values()
        .any(|candidate| candidate.options().modal && candidate.options().owner == Some(window))
}

pub(crate) fn try_create_window(
    app: &mut App,
    options: WindowOptions,
) -> Result<WindowId, EngineError> {
    let estimate =
        crate::window::resources::window_gpu_estimate_bytes(options.size, DevicePixelRatio::ONE);
    let windows = u32::try_from(app.window_set.windows.len()).unwrap_or(u32::MAX);
    let current: u64 = app
        .window_set
        .windows
        .values()
        .map(Window::resources_estimate_bytes)
        .sum();
    let projected = current
        .saturating_add(estimate)
        .saturating_add(crate::window::resources::WINDOW_GPU_SHARED_ATLAS_BYTES);
    if projected > app.window_gpu_budget() {
        return Err(EngineError::WindowBudgetExceeded {
            windows,
            requested_bytes: estimate,
            limit_bytes: app.window_gpu_budget(),
        });
    }
    Ok(create_window(app, options))
}

pub(crate) fn window_gpu_budget_report(app: &App) -> WindowGpuBudgetReport {
    let windows = u32::try_from(app.window_set.windows.len()).unwrap_or(u32::MAX);
    let estimate_bytes = app
        .window_set
        .windows
        .values()
        .map(Window::resources_estimate_bytes)
        .sum();
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    let measured_bytes = Some(
        app.window_set
            .windows
            .values()
            .map(crate::window::resources::window_gpu_target_bytes)
            .sum(),
    );
    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    let measured_bytes = None;
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    let mut breakdown = app
        .window_set
        .windows
        .values()
        .filter_map(Window::renderer_gpu_memory_breakdown)
        .fold(
            crate::window::resources::GpuMemoryBreakdown::default(),
            |mut total, breakdown| {
                total.add(breakdown);
                total
            },
        );
    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    let mut breakdown = crate::window::resources::GpuMemoryBreakdown::default();
    let glyph = &app.text_runtime.glyph_atlas;
    let glyph_atlas_bytes = u64::from(glyph.page_extent())
        * u64::from(glyph.page_extent())
        * u64::from(glyph.page_count());
    let color_glyph_atlas_bytes = u64::from(glyph.color_page_extent())
        * u64::from(glyph.color_page_extent())
        * 4
        * u64::from(glyph.color_page_count());
    let image_atlas_bytes = app.resources.atlas_bytes();
    breakdown.atlas_bytes = image_atlas_bytes;
    breakdown.glyph_bytes = glyph_atlas_bytes.saturating_add(color_glyph_atlas_bytes);
    breakdown.refresh_total();
    WindowGpuBudgetReport {
        windows,
        estimate_bytes,
        measured_bytes,
        breakdown,
        shared_atlas_bytes: image_atlas_bytes + glyph_atlas_bytes + color_glyph_atlas_bytes,
        image_atlas_bytes,
        glyph_atlas_bytes,
        color_glyph_atlas_bytes,
        limit_bytes: app.window_gpu_budget(),
    }
}

pub(crate) fn frame_tick(app: &mut App) -> Result<FrameTickReport, EngineError> {
    app.poll_window_resources();
    let ids: Vec<WindowId> = app.window_set.windows.keys().copied().collect();
    let mut candidates: Vec<(bool, u32)> = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(window) = app.window_set.windows.get(&id) else {
            continue;
        };
        if !window.wants_frame() && !app.window_needs_service(id) {
            continue;
        }
        candidates.push((!window.input_frame_pending(), id.to_bits()));
    }
    candidates.sort_unstable();
    let pending = u32::try_from(candidates.len()).unwrap_or(u32::MAX);
    let max = app.max_windows_per_tick();
    let mut built = 0u32;
    let mut deferred = 0u32;
    for (_, bits) in candidates {
        let id = WindowId::from_raw(bits);
        if built >= max {
            deferred += 1;
            continue;
        }
        match super::frame::frame(app, id, None) {
            Some(Ok(crate::window::FrameOutcome::Committed(_))) => built += 1,
            Some(Ok(crate::window::FrameOutcome::Idle)) | None => {}
            Some(Err(error)) => return Err(error),
        }
    }
    app.note_window_schedule_tick(built, deferred, pending.saturating_sub(built));
    if deferred > 0 {
        app.dispatcher.wake();
    }
    Ok(FrameTickReport {
        built,
        deferred,
        pending: pending.saturating_sub(built),
    })
}

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
pub(crate) fn begin_frame_tick(app: &mut App) -> Result<FrameTickReport, EngineError> {
    app.poll_window_resources();
    let mut candidates: Vec<(bool, Instant, u64, u32)> =
        Vec::with_capacity(app.window_set.windows.len());
    for (id, window) in &app.window_set.windows {
        let Some(frame) = window.frame_clock().peek_begin_frame() else {
            continue;
        };
        candidates.push((
            !window.input_frame_pending(),
            frame.present_deadline(),
            frame.sequence(),
            id.to_bits(),
        ));
    }
    candidates.sort_unstable();
    let pending = u32::try_from(candidates.len()).unwrap_or(u32::MAX);
    let max = app.max_windows_per_tick();
    let mut built = 0u32;
    let mut taken = 0u32;
    let mut deferred = 0u32;
    for (_, _, _, bits) in candidates {
        let id = WindowId::from_raw(bits);
        if built >= max {
            deferred += 1;
            continue;
        }
        let Some(frame) = app
            .window_set
            .windows
            .get(&id)
            .and_then(|window| window.frame_clock().take_begin_frame())
        else {
            continue;
        };
        taken += 1;
        let deadline = frame.present_deadline();
        if let Some(window) = app.window_set.windows.get_mut(&id) {
            window.set_frame_present_deadline(deadline);
        }
        let result = super::frame::frame(app, id, Some(deadline));
        if let Some(window) = app.window_set.windows.get_mut(&id) {
            let _ = window.take_frame_present_deadline();
        }
        app.frame_time = app.clock;
        match result {
            Some(Ok(crate::window::FrameOutcome::Committed(_))) => built += 1,
            Some(Ok(crate::window::FrameOutcome::Idle)) | None => {}
            Some(Err(error)) => return Err(error),
        }
    }
    app.note_window_schedule_tick(built, deferred, pending.saturating_sub(taken));
    if deferred > 0 {
        app.dispatcher.wake();
    }
    Ok(FrameTickReport {
        built,
        deferred,
        pending: pending.saturating_sub(taken),
    })
}

pub(crate) fn create_window(app: &mut App, mut options: WindowOptions) -> WindowId {
    if let Some(owner) = options.owner
        && !app.window_set.windows.contains_key(&owner)
    {
        eprintln!(
            "kytrix: window owner {owner:?} does not exist; creating an independent top-level window"
        );
        options.owner = None;
    }
    if options.modal && options.owner.is_none() {
        eprintln!(
            "kytrix: a modal window needs an existing owner; creating a non-modal top-level window"
        );
        options.modal = false;
    }
    assert!(
        app.window_set.next_window_id <= MAX_WINDOW_ID,
        "window handle space exhausted ({MAX_WINDOW_ID} windows created)"
    );
    let id = WindowId::from_raw(app.window_set.next_window_id);
    app.window_set.next_window_id += 1;
    let scope = app.store.new_scope();
    app.window_set.scopes.insert(id, scope);
    let window = Window::new(id, options);
    app.window_set.windows.insert(id, window);
    id
}

#[must_use]
pub(crate) fn window(app: &App, id: WindowId) -> Option<&Window> {
    app.window_set.windows.get(&id)
}

pub(crate) fn window_mut(app: &mut App, id: WindowId) -> Option<&mut Window> {
    app.window_set.windows.get_mut(&id)
}

pub(crate) fn set_drag_regions(app: &mut App, id: WindowId, regions: &[crate::math::LogicalRect]) {
    let Some(target) = app.window_set.windows.get_mut(&id) else {
        return;
    };
    if target.drag_regions() == regions {
        return;
    }
    target.set_drag_regions(regions);
    app.dispatcher.wake();
}

pub(crate) fn set_maximize_hit_region(
    app: &mut App,
    id: WindowId,
    region: Option<crate::math::LogicalRect>,
) {
    let Some(target) = app.window_set.windows.get_mut(&id) else {
        return;
    };
    if target.maximize_hit_region() == region {
        return;
    }
    target.set_maximize_hit_region(region);
    app.dispatcher.wake();
}

pub(crate) fn on_close(
    app: &mut App,
    id: WindowId,
    handler: impl FnMut(&mut App) -> bool + 'static,
) {
    if !app.window_set.windows.contains_key(&id) {
        return;
    }
    app.window_set.close_handlers.insert(id, Box::new(handler));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseVerdict {
    Allowed,
    Vetoed,
    Gone,
}

pub(crate) fn can_close_window(app: &mut App, id: WindowId) -> CloseVerdict {
    let Some(mut handler) = app.window_set.close_handlers.remove(&id) else {
        return if app.window_set.windows.contains_key(&id) {
            CloseVerdict::Allowed
        } else {
            CloseVerdict::Gone
        };
    };
    let allow = handler(app);
    if app.window_set.windows.contains_key(&id) && !app.window_set.close_handlers.contains_key(&id)
    {
        app.window_set.close_handlers.insert(id, handler);
    }
    if !app.window_set.windows.contains_key(&id) {
        return CloseVerdict::Gone;
    }
    if allow {
        CloseVerdict::Allowed
    } else {
        CloseVerdict::Vetoed
    }
}

pub(crate) fn request_close(app: &mut App, id: WindowId) -> bool {
    match can_close_window(app, id) {
        CloseVerdict::Allowed => app.close_window(id),
        CloseVerdict::Vetoed | CloseVerdict::Gone => false,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn request_close_all(app: &mut App, ids: &[WindowId]) -> bool {
    let mut approved: Vec<WindowId> = Vec::with_capacity(ids.len());
    for &id in ids {
        match can_close_window(app, id) {
            CloseVerdict::Allowed => approved.push(id),
            CloseVerdict::Vetoed => return false,
            CloseVerdict::Gone => {}
        }
    }
    for id in approved {
        app.close_window(id);
    }
    true
}

pub(crate) fn close_window(app: &mut App, id: WindowId) -> bool {
    let owned: Vec<WindowId> = app
        .window_set
        .windows
        .iter()
        .filter(|(_, window)| window.options().owner == Some(id))
        .map(|(window, _)| *window)
        .collect();
    for child in owned {
        close_window(app, child);
    }
    app.window_set.close_handlers.remove(&id);
    app.a11y_state.delivered.remove(&id);
    app.text_runtime.dpi_epochs.remove(&id);
    app.text_runtime.image_dpi_epochs.remove(&id);
    app.input_state
        .scoped_bindings
        .retain(|scoped| scoped.window != id);
    if app.window_set.focused == Some(id) {
        app.window_set.focused = None;
    }
    app.input_state.ime_disabled.remove(&id);
    app.animation_state
        .animations
        .retain(|slot| slot.window != id);
    app.animation_state
        .scroll_momenta
        .retain(|momentum| momentum.window() != id);
    app.animation_state.motion_tables.remove(&id);
    super::timer::cancel_window(app, id);
    super::animation::drop_completions_for_window(app, id);
    app.input_state.held_keys.remove(&id);
    app.input_state.consumed_keys.remove(&id);
    if app
        .input_state
        .cursor_pending
        .is_some_and(|(window, _)| window == id)
    {
        app.input_state.cursor_pending = None;
    }
    if app.window_set.windows.contains_key(&id) {
        app.cancel_pointer_session(id);
    }
    #[cfg(feature = "perf-probe")]
    crate::perf::forget_window(id);
    app.input_state.capture_requests.remove(&id);
    #[cfg(feature = "hud")]
    app.debug_hud.remove(&id);
    app.input_state.last_click = app
        .input_state
        .last_click
        .filter(|record| record.window != id);
    let Some(window) = app.window_set.windows.remove(&id) else {
        return false;
    };
    app.resources.release_window(id);
    if super::resources::invalidate_dead_images(app) > 0 {
        app.wake();
    }
    let nodes = window.tree().dfs_ids();
    for node in nodes {
        for channel in crate::node::dependency::BindChannel::ALL {
            if let Some(deps) = window.tree().channel_deps(node, channel) {
                for signal in deps {
                    app.graph.detach(
                        *signal,
                        Owner {
                            window: id,
                            node,
                            channel,
                        },
                    );
                }
            }
        }
    }
    if let Some(scope) = app.window_set.scopes.remove(&id) {
        super::signal_api::release_scope(app, scope);
    }
    if app.caret_blink().owner().and_then(NodeId::window) == Some(id) {
        app.caret_blink_mut().release_owner();
        crate::text_edit::resume_after_owner_release(app);
    }
    true
}

pub(crate) fn request_window_control(
    app: &mut App,
    window: WindowId,
    control: crate::window::WindowControl,
) -> Result<(), EngineError> {
    if !app.window_set.windows.contains_key(&window) {
        return Err(EngineError::UnknownWindow { window });
    }
    if let Some(capability) = crate::platform::native::unsupported_window_control(control) {
        return Err(EngineError::UnsupportedWindowCapability { window, capability });
    }
    #[cfg(target_os = "linux")]
    if matches!(
        control,
        crate::window::WindowControl::BeginMove | crate::window::WindowControl::BeginResize(_)
    ) {
        end_local_drag_session(app, window);
    }
    app.window_set.control = Some((window, control));
    Ok(())
}

#[cfg(target_os = "linux")]
fn end_local_drag_session(app: &mut App, window: WindowId) {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return;
    };
    target.pointer_mut().end_drag();
    app.input_state.capture_requests.insert(window, false);
    input::clear_press(app, window);
}

pub(crate) fn take_window_control(
    app: &mut App,
) -> Option<(WindowId, crate::window::WindowControl)> {
    app.window_set.control.take()
}

pub(crate) fn set_title(
    app: &mut App,
    window: WindowId,
    title: smol_str::SmolStr,
) -> Result<(), EngineError> {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    if target.options().title == title {
        return Ok(());
    }
    target.set_title(title);
    app.dispatcher.wake();
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn set_traffic_light_position(
    app: &mut App,
    window: WindowId,
    inset: crate::math::LogicalPoint,
) -> Result<(), EngineError> {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return Err(EngineError::UnknownWindow { window });
    };
    if target.traffic_light_position().is_some() {
        return Ok(());
    }
    target.set_traffic_light_position(inset);
    app.dispatcher.wake();
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_traffic_light_position(
    app: &mut App,
    window: WindowId,
    _inset: crate::math::LogicalPoint,
) -> Result<(), EngineError> {
    if !app.window_set.windows.contains_key(&window) {
        return Err(EngineError::UnknownWindow { window });
    }
    Err(EngineError::UnsupportedWindowCapability {
        window,
        capability: "traffic light position",
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn traffic_light_inset(
    app: &App,
    window: WindowId,
) -> Option<crate::math::LogicalPoint> {
    app.window_set.windows.get(&window)?.traffic_light_inset()
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn traffic_light_inset(
    _app: &App,
    _window: WindowId,
) -> Option<crate::math::LogicalPoint> {
    None
}

pub(crate) fn windows(app: &App) -> impl Iterator<Item = (WindowId, &Window)> {
    app.window_set
        .windows
        .iter()
        .map(|(id, window)| (*id, window))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{app::App, window::WindowOptions};

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
    }

    #[test]
    fn begin_frame_tick_builds_only_windows_holding_a_begin_frame() {
        let runtime = runtime();
        let mut app = App::new(runtime.handle().clone());
        let first = app.create_window(WindowOptions::default());
        let second = app.create_window(WindowOptions::default());
        for id in [first, second] {
            if let Some(window) = app.window_mut(id) {
                window.request_full_repaint();
            }
        }
        let clock = app.window(first).expect("window").frame_clock();
        clock.request_frame();
        clock.note_vsync(Instant::now(), Duration::from_millis(8));
        let report = app.begin_frame_tick().expect("begin frame tick");
        assert_eq!(report.built, 1);
        assert_eq!(report.deferred, 0);
        assert_eq!(report.pending, 0);
        assert!(
            app.window(first).expect("window").frame_index().get() >= 1,
            "持 token 窗口必须构建帧"
        );
        assert_eq!(
            app.window(second).expect("window").frame_index().get(),
            0,
            "未持 token 的窗口不得构建帧"
        );
    }

    #[test]
    fn begin_frame_tick_defers_overflow_windows_and_keeps_their_tokens() {
        let runtime = runtime();
        let mut app = App::new(runtime.handle().clone());
        let earliest = app.create_window(WindowOptions::default());
        let deferred_window = app.create_window(WindowOptions::default());
        let input_window = app.create_window(WindowOptions::default());
        for id in [earliest, deferred_window, input_window] {
            if let Some(window) = app.window_mut(id) {
                window.request_full_repaint();
            }
        }
        app.set_max_windows_per_tick(2);
        let period = Duration::from_millis(8);
        let t0 = Instant::now();
        for (id, deadline) in [
            (earliest, t0 + period),
            (deferred_window, t0 + period * 2),
            (input_window, t0 + period * 3),
        ] {
            let clock = app.window(id).expect("window").frame_clock();
            clock.request_frame();
            clock.note_vsync(deadline - period, period);
        }
        app.window_mut(input_window)
            .expect("window")
            .note_input_frame_pending();
        let _ = app.take_pump_wake_for_test();
        let report = app.begin_frame_tick().expect("begin frame tick");
        assert_eq!(
            report.built, 2,
            "每 tick 最多构建 max_windows_per_tick 个窗口"
        );
        assert_eq!(report.deferred, 1);
        assert_eq!(report.pending, 1);
        assert!(
            app.take_pump_wake_for_test(),
            "顺延窗口必须唤醒泵，否则 token 会等到下一次无关唤醒才被消费"
        );
        assert!(
            app.window(input_window)
                .expect("window")
                .frame_index()
                .get()
                >= 1,
            "输入帧必须优先于 deadline 排序"
        );
        assert!(
            app.window(earliest).expect("window").frame_index().get() >= 1,
            "token 更早的窗口先构建"
        );
        assert_eq!(
            app.window(deferred_window)
                .expect("window")
                .frame_index()
                .get(),
            0,
            "超出预算的窗口本 tick 不得构建"
        );

        let report = app.begin_frame_tick().expect("second begin frame tick");
        assert_eq!(report.built, 1, "被顺延窗口的 token 必须保留到下一 tick");
        assert_eq!(report.deferred, 0);
        assert_eq!(report.pending, 0);
        assert!(
            app.window(deferred_window)
                .expect("window")
                .frame_index()
                .get()
                >= 1,
            "顺延窗口必须在下一 tick 构建"
        );
    }
}
