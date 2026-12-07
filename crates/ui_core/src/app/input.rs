use std::{cell::RefCell, time::Instant};

use smallvec::SmallVec;

use super::{App, ClickRecord};
use crate::{
    event::{
        Action, ActionSource, Event, InputEvent, InputOutcome, Key, KeyBinding, KeyCode, KeyState,
        Modifiers, PointerButton, ScrollPhase, ScrollUnit,
    },
    focus::{
        record::{FocusOptions, FocusOrigin},
        traversal,
    },
    interaction::{
        ActionCtx, DragInfo, DragPhase, DragSession, DragState, InputThresholds, PendingDrag,
        PressRecord, ScrollHandle, drag as drag_util, scroll, target,
    },
    layout::hit_test::HitResult,
    math::{LogicalPoint, LogicalPx},
    node::id::NodeId,
    paint::style::Cursor,
    window::{Window, WindowId},
};

pub(crate) struct InputState {
    pub events: super::event_queue::EventQueue,
    pub held_keys: ahash::HashMap<WindowId, ahash::HashSet<KeyCode>>,
    pub consumed_keys: ahash::HashMap<WindowId, ahash::HashSet<KeyCode>>,
    pub last_click: Option<super::ClickRecord>,
    pub thresholds: InputThresholds,
    pub cursor_pending: Option<(WindowId, Cursor)>,
    pub capture_requests: ahash::HashMap<WindowId, bool>,
    pub ime_disabled: ahash::HashSet<WindowId>,
    pub bindings: Vec<KeyBinding>,
    pub scoped_bindings: Vec<super::ScopedKeyBinding>,
}

impl InputState {
    pub(crate) fn new() -> Self {
        Self {
            events: super::event_queue::EventQueue::new(),
            held_keys: ahash::HashMap::default(),
            consumed_keys: ahash::HashMap::default(),
            last_click: None,
            thresholds: InputThresholds::platform_default(),
            cursor_pending: None,
            capture_requests: ahash::HashMap::default(),
            ime_disabled: ahash::HashSet::default(),
            bindings: super::default_bindings(),
            scoped_bindings: Vec::new(),
        }
    }
}

impl Default for InputState {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn set_input_thresholds(app: &mut App, thresholds: InputThresholds) {
    app.input_state.thresholds = thresholds;
}

pub(crate) fn dispatch_action(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    action: Action,
    source: ActionSource,
) -> bool {
    if !matches!(
        action,
        Action::FocusNext | Action::FocusPrev | Action::Dismiss
    ) && !crate::app::focus::in_input_scope(app, window, node)
    {
        return false;
    }
    app.dispatch_action_with_hit(window, node, action, source, None, Modifiers::empty())
}

pub(crate) fn dispatch_action_focused(
    app: &mut App,
    window: WindowId,
    action: Action,
    source: ActionSource,
) -> bool {
    let Some(node) = app.focus(window).node else {
        return false;
    };
    app.dispatch_action(window, node, action, source)
}

pub(crate) fn dispatch_action_with_hit(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    action: Action,
    source: ActionSource,
    hit: Option<HitResult>,
    modifiers: Modifiers,
) -> bool {
    dispatch_action_from(app, window, node, node, action, source, hit, modifiers)
}

pub(crate) fn dispatch_action_from(
    app: &mut App,
    window: WindowId,
    start: NodeId,
    target_node: NodeId,
    action: Action,
    source: ActionSource,
    hit: Option<HitResult>,
    modifiers: Modifiers,
) -> bool {
    let Some(target) = app.window_set.windows.get(&window) else {
        return false;
    };
    if target.tree().get(start).is_err() {
        return false;
    }
    let _cascade = ActionCascadeGuard::enter();
    if dispatch_node_action(
        app,
        window,
        start,
        target_node,
        &action,
        source,
        hit,
        modifiers,
    ) {
        return true;
    }
    match action {
        Action::FocusNext => {
            app.focus_next(window);
            true
        }
        Action::FocusPrev => {
            app.focus_prev(window);
            true
        }
        Action::Dismiss => crate::popup::dismiss::escape(app, window),
        Action::Custom(_) => false,
    }
}

struct ActionCall {
    window: WindowId,
    node: NodeId,
    action: Action,
}

struct ActionCascade {
    calls: SmallVec<[ActionCall; 8]>,
}

thread_local! {
    static ACTION_CASCADE: RefCell<Option<ActionCascade>> = const { RefCell::new(None) };
}

struct ActionCascadeGuard {
    outermost: bool,
}

impl ActionCascadeGuard {
    fn enter() -> Self {
        let outermost = ACTION_CASCADE.with(|cell| {
            let mut cell = cell.borrow_mut();
            if cell.is_some() {
                false
            } else {
                *cell = Some(ActionCascade {
                    calls: SmallVec::new(),
                });
                true
            }
        });
        Self { outermost }
    }
}

impl Drop for ActionCascadeGuard {
    fn drop(&mut self) {
        if self.outermost {
            ACTION_CASCADE.with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }
}

fn note_dispatch_call(window: WindowId, node: NodeId, action: &Action) -> bool {
    ACTION_CASCADE.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(cascade) = cell.as_mut() else {
            return true;
        };
        if cascade
            .calls
            .iter()
            .any(|call| call.window == window && call.node == node && call.action == *action)
        {
            return false;
        }
        cascade.calls.push(ActionCall {
            window,
            node,
            action: action.clone(),
        });
        true
    })
}

fn action_chain(app: &App, window: WindowId, node: NodeId) -> SmallVec<[NodeId; 16]> {
    let Some(target) = app.window_set.windows.get(&window) else {
        return SmallVec::new();
    };
    let tree = target.tree();
    let mut chain: SmallVec<[NodeId; 16]> = SmallVec::new();
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        chain.push(current);
        cursor = tree.parent(current);
    }
    chain
}

fn dispatch_node_action(
    app: &mut App,
    window: WindowId,
    start: NodeId,
    target_node: NodeId,
    action: &Action,
    source: ActionSource,
    hit: Option<HitResult>,
    modifiers: Modifiers,
) -> bool {
    let chain = action_chain(app, window, start);

    let mut handled = false;
    for current in chain {
        if !note_dispatch_call(window, current, action) {
            continue;
        }
        let handler = app
            .window_set
            .windows
            .get_mut(&window)
            .and_then(|target| target.tree_mut().take_action_handler(current, action));
        let Some(handler) = handler else {
            continue;
        };
        handled = true;
        let mut guard = NodeHandlerGuard {
            app,
            window,
            node: current,
            action: action.clone(),
            handler: Some(handler),
        };
        let stopped;
        #[cfg(feature = "perf-probe")]
        let handler_started = Instant::now();
        {
            let mut ctx = ActionCtx::new(
                guard.app,
                window,
                target_node,
                current,
                hit,
                modifiers,
                source,
            );

            if let Some(handler) = guard.handler.as_mut() {
                handler(&mut ctx);
            }
            stopped = ctx.propagation_stopped();
        }
        #[cfg(feature = "perf-probe")]
        crate::perf::note_input_action(handler_started.elapsed());
        drop(guard);
        if stopped {
            return true;
        }
    }
    handled
}

#[cfg(any(test, feature = "test-support", feature = "automation"))]
pub(crate) fn dispatch_input(app: &mut App, window: WindowId, event: InputEvent) -> InputOutcome {
    dispatch_input_tracked(app, window, event).0
}

pub(crate) fn dispatch_input_tracked(
    app: &mut App,
    window: WindowId,
    event: InputEvent,
) -> (InputOutcome, bool) {
    #[cfg(feature = "perf-probe")]
    let input_started = Instant::now();
    let mut outcome = InputOutcome::default();
    let mut consumed = false;
    if !app.window_set.windows.contains_key(&window) {
        return (outcome, consumed);
    }
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.note_input_frame_pending();
    }
    let position = match &event {
        InputEvent::PointerEnter { position, .. }
        | InputEvent::PointerMove { position, .. }
        | InputEvent::PointerDown { position, .. }
        | InputEvent::PointerUp { position, .. }
        | InputEvent::PointerLeave { position, .. }
        | InputEvent::Scroll { position, .. } => Some(*position),
        _ => None,
    };
    if let Some(position) = position
        && let Some(target) = app.window_set.windows.get_mut(&window)
    {
        target.note_pointer_position(position);
    }
    #[cfg(feature = "perf-probe")]
    crate::perf::begin_input_action_scope();
    #[cfg(feature = "perf-probe")]
    let repair_started = Instant::now();
    super::animation::sync_motion_visual(app, window);
    crate::focus::repair::repair(app, window);
    #[cfg(feature = "perf-probe")]
    crate::perf::note_input_action(repair_started.elapsed());
    match event {
        InputEvent::PointerEnter {
            position,
            modifiers,
            ..
        }
        | InputEvent::PointerMove {
            position,
            modifiers,
            ..
        } => {
            consumed = app.on_pointer_move(window, position, modifiers, &mut outcome);
        }
        InputEvent::PointerDown {
            position,
            button,
            modifiers,
            timestamp,
        } => {
            consumed =
                app.on_pointer_down(window, position, button, modifiers, timestamp, &mut outcome);
        }
        InputEvent::PointerUp {
            position,
            button,
            modifiers,
            timestamp,
        } => {
            consumed =
                app.on_pointer_up(window, position, button, modifiers, timestamp, &mut outcome);
        }
        InputEvent::PointerLeave { modifiers, .. } => app.on_pointer_leave(window, modifiers),
        InputEvent::PointerCancel { .. } => app.cancel_pointer_session(window),
        InputEvent::Scroll {
            position,
            delta,
            unit,
            phase,
            modifiers,
            timestamp,
        } => app.on_scroll(
            window,
            position,
            delta,
            unit,
            phase,
            modifiers,
            timestamp,
            &mut outcome,
        ),
        InputEvent::Key {
            code,
            state,
            repeat,
            modifiers,
            ..
        } => {
            consumed = app.on_key(window, code, state, repeat, modifiers, &mut outcome);
        }
        InputEvent::Text { text, .. } => {
            consumed = crate::text_edit::handle_text(app, window, &text);
        }
        InputEvent::Magnify { .. }
        | InputEvent::Rotate { .. }
        | InputEvent::SmartMagnify { .. } => {}
    }
    #[cfg(feature = "perf-probe")]
    {
        let total = input_started.elapsed();
        let action = crate::perf::end_input_action_scope();
        crate::perf::note_input_dispatch(window, total.saturating_sub(action), action);
    }
    (outcome, consumed)
}

pub(crate) fn hit_at(app: &App, window: WindowId, position: LogicalPoint) -> Option<HitResult> {
    app.window_set
        .windows
        .get(&window)
        .and_then(|target| target.tree().hit_test(position))
}

pub(crate) fn on_pointer_down(
    app: &mut App,
    window: WindowId,
    position: LogicalPoint,
    button: PointerButton,
    modifiers: Modifiers,
    timestamp: Instant,
    outcome: &mut InputOutcome,
) -> bool {
    if app
        .window_set
        .windows
        .get(&window)
        .is_some_and(|target| target.pointer().drag.is_some())
    {
        return false;
    }
    if crate::popup::dismiss::on_pointer_down(app, window, position)
        == crate::popup::dismiss::PressRouting::Consume
    {
        if let Some(target) = app.window_set.windows.get_mut(&window) {
            target.pointer_mut().pending_drag = None;
            target.pointer_mut().suppress_release = true;
        }
        clear_press(app, window);
        return true;
    }
    crate::text_edit::cancel_pointer_press(app, window);
    let hit = app.hit_at(window, position);

    outcome.hit = hit;
    if crate::app::focus::scope_active(app, window)
        && !hit.is_some_and(|result| crate::app::focus::in_input_scope(app, window, result.node))
    {
        return false;
    }
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        pointer.modifiers = modifiers;
        pointer.last_hit = hit;
    }
    let press_node = hit.map(|result| result.node);
    let path = press_node
        .and_then(|node| {
            app.window_set
                .windows
                .get(&window)
                .map(|target| crate::interaction::press_path(target.tree(), node))
        })
        .unwrap_or_default();
    set_press(
        app,
        window,
        Some(PressRecord {
            node: press_node,
            path,
            position,
            button,
            at: timestamp,
        }),
    );
    update_hover(app, window, hit.map(|result| result.node));
    if button.is_primary()
        && let Some(result) = hit
        && app
            .window_set
            .windows
            .get(&window)
            .is_some_and(|target| target.tree().editable(result.node).is_some())
    {
        if app
            .window_set
            .windows
            .get(&window)
            .is_some_and(|target| traversal::focusable(target, result.node))
        {
            let count = if modifiers.is_empty() {
                app.click_count(window, result.node, position, button, timestamp)
            } else {
                1
            };
            outcome.click_count = count;
            let _ = crate::app::focus::set_focus_with_options(
                app,
                window,
                Some(result.node),
                FocusOrigin::Pointer,
                FocusOptions::default(),
            );
            if crate::text_edit::pointer_press(
                app,
                window,
                result.node,
                position,
                result.local_point,
                count,
                modifiers,
            ) {
                let _ = app.capture_pointer(window, result.node);
            }
        }
        return true;
    }
    if button.is_primary() {
        let press_target = app.window_set.windows.get(&window).and_then(|target| {
            let result = hit?;
            let tree = target.tree();
            let focus_target = traversal::nearest_focusable(target, result.node)?;
            let text_target = (tree.editable(focus_target).is_some()
                && tree.is_ancestor(result.node, focus_target))
            .then_some(focus_target);
            Some((focus_target, text_target))
        });

        if let Some((focus_target, _)) = press_target {
            let _ = crate::app::focus::set_focus_with_options(
                app,
                window,
                Some(focus_target),
                FocusOrigin::Pointer,
                FocusOptions::default(),
            );
        }
        if let Some(text_target) = press_target.and_then(|(_, text_target)| text_target) {
            let count = if modifiers.is_empty() {
                app.click_count(window, text_target, position, button, timestamp)
            } else {
                1
            };
            outcome.click_count = count;
            let local_point = app.window_set.windows.get(&window).and_then(|target| {
                crate::text_edit::text_node_local_point(target.tree(), text_target, position)
            });
            if let Some(local_point) = local_point
                && crate::text_edit::pointer_press(
                    app,
                    window,
                    text_target,
                    position,
                    local_point,
                    count,
                    modifiers,
                )
            {
                let _ = app.capture_pointer(window, text_target);
            }
        }
    }
    if button.is_primary() {
        let drag = app.window_set.windows.get(&window).and_then(|target| {
            hit.and_then(|result| target::drag_target(target.tree(), result.node))
        });
        if let Some((node, action)) = drag
            && let Some(target) = app.window_set.windows.get_mut(&window)
        {
            target.pointer_mut().pending_drag = Some(PendingDrag {
                node,
                action,
                origin: position,
            });
        }
    }
    false
}

pub(crate) fn on_pointer_move(
    app: &mut App,
    window: WindowId,
    position: LogicalPoint,
    modifiers: Modifiers,
    outcome: &mut InputOutcome,
) -> bool {
    let hit = app.hit_at(window, position);
    outcome.hit = hit;
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        pointer.modifiers = modifiers;
        pointer.last_hit = hit;
    }
    if crate::text_edit::text_pointer_press(app, window).is_some() {
        update_hover(app, window, hit.map(|result| result.node));
        update_cursor(app, window, hit);
        let drag_distance = app.input_state.thresholds.drag_distance;
        return crate::text_edit::pointer_move(app, window, position, drag_distance);
    }
    let thresholds = app.input_state.thresholds;
    let mut promote: Option<(NodeId, Action, LogicalPoint)> = None;
    let mut moved: Option<(NodeId, Action, LogicalPoint)> = None;
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        if let Some(session) = pointer.drag.as_mut() {
            session.current = position;
            session.phase = DragPhase::Move;
            moved = Some((session.node, session.action.clone(), session.delta()));
        } else if let Some(pending) = pointer.pending_drag.as_ref() {
            let dx = position.x - pending.origin.x;
            let dy = position.y - pending.origin.y;
            if drag_util::crosses_threshold(LogicalPoint::new(dx, dy), thresholds.drag_distance) {
                let pending = pointer.pending_drag.take().expect("刚检查过");
                pointer.drag = Some(DragSession {
                    node: pending.node,
                    action: pending.action.clone(),
                    origin: pending.origin,
                    current: position,
                    phase: DragPhase::Start,
                });
                pointer.capture = Some(pending.node);
                promote = Some((pending.node, pending.action, LogicalPoint::new(dx, dy)));
            }
        }
    }
    update_hover(app, window, hit.map(|result| result.node));
    update_cursor(app, window, hit);
    if let Some((node, action, delta)) = promote {
        app.input_state.capture_requests.insert(window, true);
        if app.dispatch_action_with_hit(
            window,
            node,
            action.clone(),
            ActionSource::Drag {
                phase: DragPhase::Start,
                delta,
            },
            hit,
            modifiers,
        ) {
            outcome.action = Some(action);
            outcome.target = Some(node);
        }
        return false;
    }
    if let Some((node, action, delta)) = moved
        && app.dispatch_action_with_hit(
            window,
            node,
            action.clone(),
            ActionSource::Drag {
                phase: DragPhase::Move,
                delta,
            },
            hit,
            modifiers,
        )
    {
        outcome.action = Some(action);
        outcome.target = Some(node);
    }
    false
}

pub(crate) fn on_pointer_up(
    app: &mut App,
    window: WindowId,
    position: LogicalPoint,
    button: PointerButton,
    modifiers: Modifiers,
    timestamp: Instant,
    outcome: &mut InputOutcome,
) -> bool {
    let suppressed = app
        .window_set
        .windows
        .get_mut(&window)
        .is_some_and(|target| std::mem::take(&mut target.pointer_mut().suppress_release));
    let hit = app.hit_at(window, position);
    outcome.hit = hit;
    if suppressed {
        if let Some(target) = app.window_set.windows.get_mut(&window) {
            target.pointer_mut().pending_drag = None;
        }
        clear_press(app, window);
        return true;
    }
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        pointer.modifiers = modifiers;
        pointer.last_hit = hit;
    }
    let text_press = crate::text_edit::text_pointer_press(app, window).is_some();
    if button.is_primary() {
        if crate::text_edit::pointer_release(app, window, position) {
            clear_press(app, window);
            return true;
        }
        if text_press {
            clear_press(app, window);
            return false;
        }
    }
    let session = app.window_set.windows.get_mut(&window).and_then(|target| {
        let pointer = target.pointer_mut();
        if !button.is_primary() {
            return None;
        }
        pointer.pending_drag = None;
        pointer.end_drag()
    });
    if let Some(session) = session {
        app.input_state.capture_requests.insert(window, false);
        clear_press(app, window);
        let delta = session.delta();
        let action = session.action;
        if app.dispatch_action_with_hit(
            window,
            session.node,
            action.clone(),
            ActionSource::Drag {
                phase: DragPhase::End,
                delta,
            },
            hit,
            modifiers,
        ) {
            outcome.action = Some(action);
            outcome.target = Some(session.node);
        }
        return false;
    }
    let press = take_press(app, window, button);
    let Some(press) = press else {
        return false;
    };
    if !button.is_primary() {
        if button == PointerButton::Secondary {
            let resolved = hit.and_then(|result| {
                app.window_set
                    .windows
                    .get(&window)
                    .and_then(|target| target::secondary_action_target(target.tree(), result.node))
            });
            if let Some((node, action)) = resolved {
                let handled = app.dispatch_action_with_hit(
                    window,
                    node,
                    action.clone(),
                    ActionSource::Click {
                        click_count: 1,
                        button,
                    },
                    hit,
                    modifiers,
                );
                if handled {
                    outcome.action = Some(action);
                    outcome.target = Some(node);
                }
            }
        }
        return false;
    }
    let Some(press_node) = press.node else {
        return false;
    };
    if let Some(target) = app.window_set.windows.get(&window) {
        let tree = target.tree();
        if tree.editable(press_node).is_some() {
            return !tree.effective_enabled(press_node);
        }
    }
    let moved = LogicalPoint::new(position.x - press.position.x, position.y - press.position.y);
    if drag_util::crosses_threshold(moved, app.input_state.thresholds.drag_distance) {
        return false;
    }
    let Some(release_node) = hit.map(|result| result.node) else {
        return false;
    };
    let (common, target_action) = {
        let Some(target) = app.window_set.windows.get(&window) else {
            return false;
        };
        let tree = target.tree();
        let Some(common) = crate::interaction::common_ancestor(tree, &press.path, release_node)
        else {
            return false;
        };
        (common, target::action_target(tree, common))
    };
    let count = app.click_count(window, press_node, position, button, timestamp);
    outcome.click_count = count;
    if let Some((target_node, action)) = target_action {
        let handled = app.dispatch_action_from(
            window,
            common,
            target_node,
            action.clone(),
            ActionSource::Click {
                click_count: count,
                button,
            },
            hit,
            modifiers,
        );
        if handled {
            outcome.action = Some(action);
            outcome.target = Some(target_node);
        }
    }
    false
}

pub(crate) fn on_pointer_leave(app: &mut App, window: WindowId, modifiers: Modifiers) {
    let mut changed = false;
    let mut capture = false;
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        pointer.modifiers = modifiers;
        capture = pointer.capture.is_some();
        if !capture {
            pointer.pending_drag = None;
        }
        if pointer.cursor != Cursor::Default {
            pointer.cursor = Cursor::Default;
            changed = true;
        }
    }
    if !capture {
        crate::text_edit::cancel_pointer_press(app, window);
        clear_press(app, window);
    }
    update_hover(app, window, None);
    if changed {
        app.input_state.cursor_pending = Some((window, Cursor::Default));
    }
}

pub(crate) fn on_scroll(
    app: &mut App,
    window: WindowId,
    position: LogicalPoint,
    delta: LogicalPoint,
    unit: ScrollUnit,
    phase: ScrollPhase,
    modifiers: Modifiers,
    timestamp: Instant,
    outcome: &mut InputOutcome,
) {
    let hit = app.hit_at(window, position);

    outcome.hit = hit;
    if crate::app::focus::scope_active(app, window)
        && !hit.is_some_and(|result| crate::app::focus::in_input_scope(app, window, result.node))
    {
        if matches!(phase, ScrollPhase::End | ScrollPhase::Cancel) {
            scroll::clear_scroll_session(app, window);
        }
        return;
    }
    let (delta_x, delta_y) = if modifiers.contains(Modifiers::SHIFT) {
        (delta.y, delta.x)
    } else {
        (delta.x, delta.y)
    };
    scroll::route_wheel(
        app,
        window,
        hit.map(|result| result.node),
        LogicalPoint::new(delta_x, delta_y),
        unit,
        phase,
        timestamp,
    );
}

pub(crate) fn on_key(
    app: &mut App,
    window: WindowId,
    code: KeyCode,
    state: KeyState,
    repeat: bool,
    modifiers: Modifiers,
    outcome: &mut InputOutcome,
) -> bool {
    match state {
        KeyState::Down => {
            app.input_state
                .held_keys
                .entry(window)
                .or_default()
                .insert(code);
            let plain_key = Key::from_code(code).is_none_or(|key| !key.is_modifier())
                && !modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META);
            if plain_key {
                let changed = app
                    .window_set
                    .windows
                    .get_mut(&window)
                    .is_some_and(|target| target.modality_mut().note_keyboard_event());
                let has_focus = app
                    .window_set
                    .windows
                    .get(&window)
                    .is_some_and(|target| target.effective_focus().is_some());
                if changed && has_focus {
                    crate::focus::apply::refresh_visible(app, window);
                }
            }
        }
        KeyState::Up => {
            if let Some(held) = app.input_state.held_keys.get_mut(&window) {
                held.remove(&code);
            }
            return app
                .input_state
                .consumed_keys
                .get_mut(&window)
                .is_some_and(|consumed| consumed.remove(&code));
        }
    }
    let consumed = crate::text_edit::handle_key(app, window, code, repeat, modifiers);
    {
        let consumed_keys = app.input_state.consumed_keys.entry(window).or_default();
        if consumed {
            consumed_keys.insert(code);
        } else {
            consumed_keys.remove(&code);
        }
    }
    if consumed {
        return true;
    }
    if !repeat {
        if matches!(code, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space) {
            let focused = app.focus(window).node;
            let activation = app.window_set.windows.get(&window).and_then(|target| {
                focused
                    .filter(|node| crate::app::focus::in_input_scope(app, window, *node))
                    .and_then(|node| target::action_target(target.tree(), node))
            });
            if let Some((node, action)) = activation {
                let handled = app.dispatch_action_with_hit(
                    window,
                    node,
                    action.clone(),
                    ActionSource::Activate,
                    None,
                    modifiers,
                );
                if handled {
                    outcome.action = Some(action);
                    outcome.target = Some(node);
                }
                return false;
            }
        }
        let focused = app.focus(window).node;
        let mut scoped_actions: SmallVec<[Action; 4]> = SmallVec::new();
        if let Some(focused) = focused
            && let Some(tree) = app.window_set.windows.get(&window).map(Window::tree)
        {
            let mut cursor = Some(focused);
            while let Some(scope) = cursor {
                if let Some(action) = app
                    .input_state
                    .scoped_bindings
                    .iter()
                    .find(|scoped| {
                        scoped.window == window
                            && scoped.scope == scope
                            && scoped.binding.key == code
                            && scoped.binding.modifiers == modifiers
                    })
                    .map(|scoped| scoped.binding.action.clone())
                {
                    scoped_actions.push(action);
                }
                cursor = tree.parent(scope);
            }
        }
        if let Some(node) = focused {
            for action in scoped_actions {
                if app.dispatch_action_with_hit(
                    window,
                    node,
                    action.clone(),
                    ActionSource::Key,
                    None,
                    modifiers,
                ) {
                    outcome.action = Some(action);
                    outcome.target = Some(node);
                    return false;
                }
            }
        }
        let binding = app
            .input_state
            .bindings
            .iter()
            .find(|binding| binding.key == code && binding.modifiers == modifiers)
            .map(|binding| binding.action.clone());
        if let Some(action) = binding {
            let node = focused.or_else(|| {
                app.window_set
                    .windows
                    .get(&window)
                    .map(|target| target.tree().root())
            });
            let Some(node) = node else {
                return false;
            };
            let handled = app.dispatch_action_with_hit(
                window,
                node,
                action.clone(),
                ActionSource::Key,
                None,
                modifiers,
            );
            if handled {
                outcome.action = Some(action.clone());
                outcome.target = Some(node);
            }
            if handled && action == Action::Dismiss {
                return true;
            }
            return false;
        }
    }
    if modifiers.is_empty() {
        default_key_scroll(app, window, code);
    }
    false
}

fn default_key_scroll(app: &mut App, window: WindowId, code: KeyCode) -> bool {
    use crate::{event::Key, interaction::ScrollAxes};
    let Some(key) = Key::from_code(code) else {
        return false;
    };
    let Some(focused) = app.focus(window).node else {
        return false;
    };
    let Some(target) = app.window_set.windows.get(&window) else {
        return false;
    };
    let tree = target.tree();
    let requested: &[ScrollAxes] = match key {
        Key::ArrowLeft | Key::ArrowRight => &[ScrollAxes::Horizontal],
        Key::ArrowUp | Key::ArrowDown => &[ScrollAxes::Vertical],
        Key::PageUp | Key::PageDown | Key::Home | Key::End => {
            &[ScrollAxes::Vertical, ScrollAxes::Horizontal]
        }
        _ => return false,
    };
    let candidates = scroll::scroll_candidates(tree, focused);
    let mut selected = None;
    for axis in requested {
        let found = candidates.iter().copied().find_map(|candidate| {
            let slot = tree.scroll_slot(candidate)?;
            if !tree.is_effectively_visible(candidate)
                || !tree.is_effectively_interactive(candidate)
            {
                return None;
            }
            slot.axes.supports(*axis).then_some((candidate, slot))
        });
        if let Some((node, slot)) = found {
            selected = Some((node, slot, *axis));
            break;
        }
    }
    let Some((node, slot, axis)) = selected else {
        return false;
    };
    let viewport = scroll::viewport(tree, node).size;
    let max = scroll::max_offset(&slot, viewport);
    let line = slot.line_height;
    let (limit, page) = match axis {
        ScrollAxes::Horizontal => (max.x, viewport.width),
        _ => (max.y, viewport.height),
    };
    let goal = match (axis, key) {
        (ScrollAxes::Vertical, Key::ArrowUp) => Some(-line),
        (ScrollAxes::Vertical, Key::ArrowDown) => Some(line),
        (ScrollAxes::Horizontal, Key::ArrowLeft) => Some(-line),
        (ScrollAxes::Horizontal, Key::ArrowRight) => Some(line),
        (_, Key::PageUp) => Some(-page),
        (_, Key::PageDown) => Some(page),
        (_, Key::Home) => Some(-limit),
        (_, Key::End) => Some(limit),
        _ => None,
    };
    let Some(delta) = goal else {
        return false;
    };
    let handle = ScrollHandle::new(window, node);
    let movement = if axis == ScrollAxes::Horizontal {
        LogicalPoint::new(delta, LogicalPx::ZERO)
    } else {
        LogicalPoint::new(LogicalPx::ZERO, delta)
    };
    app.scroll_by(&handle, movement).is_ok()
}

pub(crate) fn click_count(
    app: &mut App,
    window: WindowId,
    node: NodeId,
    position: LogicalPoint,
    button: PointerButton,
    timestamp: Instant,
) -> u8 {
    let count = match app.input_state.last_click {
        Some(last)
            if last.window == window
                && last.node == Some(node)
                && last.button == button
                && timestamp.saturating_duration_since(last.at)
                    <= app.input_state.thresholds.double_click_time
                && drag_util::within(
                    last.position,
                    position,
                    app.input_state.thresholds.double_click_distance,
                ) =>
        {
            last.count.saturating_add(1)
        }
        _ => 1,
    };
    app.input_state.last_click = Some(ClickRecord {
        window,
        node: Some(node),
        button,
        position,
        at: timestamp,
        count,
    });
    count
}

pub(crate) fn on_window_focus_lost(app: &mut App, window: WindowId) {
    app.input_state.held_keys.remove(&window);
    app.input_state.consumed_keys.remove(&window);
    crate::text_edit::commit_composition_on_focus_loss(app, window);
    crate::popup::dismiss::window_deactivated(app, window);
    scroll::clear_scroll_session(app, window);
    if app
        .window_set
        .windows
        .get_mut(&window)
        .is_some_and(Window::clear_ime_cursor_request)
    {
        app.dispatcher.wake();
    }
    app.cancel_pointer_session(window);
}

pub(crate) fn cancel_pointer_session(app: &mut App, window: WindowId) {
    let had_text_press = crate::text_edit::cancel_pointer_press(app, window);
    let had_capture = app
        .window_set
        .windows
        .get(&window)
        .is_some_and(|target| target.pointer().capture.is_some());
    let cancelled = app
        .window_set
        .windows
        .get_mut(&window)
        .and_then(|target| target.pointer_mut().end_drag());
    if cancelled.is_some() || had_capture || had_text_press {
        app.input_state.capture_requests.insert(window, false);
    }
    if let Some(session) = cancelled {
        let delta = session.delta();
        let _ = app.dispatch_action_with_hit(
            window,
            session.node,
            session.action,
            ActionSource::Drag {
                phase: DragPhase::Cancel,
                delta,
            },
            None,
            Modifiers::empty(),
        );
    }
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        pointer.pending_drag = None;
        pointer.suppress_release = false;
        pointer.cursor = Cursor::Default;
    }
    clear_press(app, window);
    update_hover(app, window, None);
}

fn set_press(app: &mut App, window: WindowId, press: Option<PressRecord>) {
    let previous = {
        let Some(target) = app.window_set.windows.get_mut(&window) else {
            return;
        };
        let previous = target.press_style_target();
        target.pointer_mut().press = press;
        previous
    };
    note_press_change(app, window, previous);
}

pub(crate) fn clear_press(app: &mut App, window: WindowId) {
    set_press(app, window, None);
}

fn take_press(app: &mut App, window: WindowId, button: PointerButton) -> Option<PressRecord> {
    let (taken, previous) = {
        let target = app.window_set.windows.get_mut(&window)?;
        let previous = target.press_style_target();
        let taken = if target
            .pointer()
            .press
            .as_ref()
            .is_some_and(|press| press.button == button)
        {
            target.pointer_mut().press.take()
        } else {
            None
        };
        (taken, previous)
    };
    note_press_change(app, window, previous);
    taken
}

fn note_press_change(app: &mut App, window: WindowId, previous: Option<NodeId>) {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return;
    };
    let next = target.press_style_target();
    if previous == next {
        return;
    }
    let tree = target.tree_mut();
    let previous_chain = crate::interaction::style::chain(tree, previous);
    let next_chain = crate::interaction::style::chain(tree, next);
    let marked = crate::interaction::style::invalidate_press(tree, &previous_chain, &next_chain);
    if marked > 0 {
        app.wake();
    }
}

fn update_hover(app: &mut App, window: WindowId, mut next: Option<NodeId>) {
    let (old_chain, new_chain) = {
        let Some(target) = app.window_set.windows.get(&window) else {
            return;
        };
        let tree = target.tree();
        next = next.filter(|node| {
            tree.get(*node).is_ok() && crate::app::focus::in_input_scope(app, window, *node)
        });
        let previous = target
            .pointer()
            .hovered
            .filter(|node| tree.get(*node).is_ok());
        if previous == next {
            return;
        }
        (
            crate::interaction::style::chain(tree, previous),
            crate::interaction::style::chain(tree, next),
        )
    };
    let left: Vec<NodeId> = old_chain
        .iter()
        .filter(|node| !new_chain.contains(node))
        .copied()
        .collect();
    let entered: Vec<NodeId> = new_chain
        .iter()
        .rev()
        .filter(|node| !old_chain.contains(node))
        .copied()
        .collect();
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.pointer_mut().hovered = next;
        crate::interaction::style::invalidate_hover(target.tree_mut(), &old_chain, &new_chain);
    }
    app.input_state.events.push(
        window,
        Event::HoverChanged {
            hovered: next,
            left,
            entered,
        },
    );
    app.wake();
}

pub(crate) fn refresh_hover_under_pointer(app: &mut App, window: WindowId) {
    let Some(target) = app.window_set.windows.get(&window) else {
        return;
    };
    if target.pointer().capture.is_some() {
        return;
    }
    let Some(position) = target.pointer_position() else {
        return;
    };
    let hit = app.hit_at(window, position);
    update_hover(app, window, hit.map(|result| result.node));
}
pub(crate) fn cleanup_removed_pointer_state(
    app: &mut App,
    window: WindowId,
    removed: &ahash::HashSet<NodeId>,
    removed_hover_chain: Option<crate::interaction::style::Chain>,
    removed_press_chain: Option<crate::interaction::style::Chain>,
) {
    if crate::text_edit::text_pointer_press(app, window)
        .is_some_and(|press| removed.contains(&press.node))
    {
        crate::text_edit::cancel_pointer_press(app, window);
    }
    {
        let Some(target) = app.window_set.windows.get_mut(&window) else {
            return;
        };
        let pointer = target.pointer_mut();
        if pointer
            .press
            .as_ref()
            .is_some_and(|press| press.node.is_some_and(|node| removed.contains(&node)))
        {
            pointer.press = None;
        }
        if pointer
            .pending_drag
            .as_ref()
            .is_some_and(|pending| removed.contains(&pending.node))
        {
            pointer.pending_drag = None;
        }
        if pointer
            .last_hit
            .is_some_and(|hit| removed.contains(&hit.node))
        {
            pointer.last_hit = None;
        }
        if pointer
            .scroll_session
            .is_some_and(|session| removed.contains(&session.target))
        {
            pointer.scroll_session = None;
        }
    }
    if let Some(chain) = removed_press_chain
        && let Some(target) = app.window_set.windows.get_mut(&window)
    {
        crate::interaction::style::invalidate_press(target.tree_mut(), &chain, &[]);
    }
    let Some(chain) = removed_hover_chain else {
        return;
    };
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.pointer_mut().hovered = None;
        crate::interaction::style::invalidate_hover(target.tree_mut(), &chain, &[]);
    }
    let left: Vec<NodeId> = chain.to_vec();
    app.input_state.events.push(
        window,
        Event::HoverChanged {
            hovered: None,
            left,
            entered: Vec::new(),
        },
    );
    update_cursor(app, window, None);
    app.wake();
}

fn update_cursor(app: &mut App, window: WindowId, hit: Option<HitResult>) {
    let cursor = app
        .window_set
        .windows
        .get(&window)
        .map_or(Cursor::Default, |target| {
            let tree = target.tree();
            let hit =
                hit.filter(|result| crate::app::focus::in_input_scope(app, window, result.node));
            let editable = hit.is_some_and(|result| {
                tree.editable(result.node).is_some() && tree.effective_enabled(result.node)
            });
            if editable {
                Cursor::Text
            } else {
                target::resolve_cursor(tree, hit.map(|result| result.node))
            }
        });
    let mut changed = false;
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        let pointer = target.pointer_mut();
        if pointer.cursor != cursor {
            pointer.cursor = cursor;
            changed = true;
        }
    }
    if changed {
        app.input_state.cursor_pending = Some((window, cursor));
    }
}

pub(crate) fn capture_pointer(app: &mut App, window: WindowId, node: NodeId) -> bool {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return false;
    };
    if target.tree().get(node).is_err() {
        return false;
    }
    if target.pointer().capture == Some(node) {
        return false;
    }
    target.pointer_mut().capture = Some(node);
    app.input_state.capture_requests.insert(window, true);
    true
}

pub(crate) fn release_pointer(app: &mut App, window: WindowId) -> bool {
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        return false;
    };
    if target.pointer_mut().capture.take().is_none() {
        return false;
    }
    app.input_state.capture_requests.insert(window, false);
    true
}

#[must_use]
pub(crate) fn pointer_captured(app: &App, window: WindowId) -> Option<NodeId> {
    let target = app.window_set.windows.get(&window)?;
    let node = target.pointer().capture?;
    target.tree().get(node).is_ok().then_some(node)
}

#[must_use]
pub(crate) fn drag_state(app: &App, window: WindowId) -> Option<DragState> {
    let target = app.window_set.windows.get(&window)?;
    let session = target.pointer().drag.as_ref()?;
    Some(DragState::new(window, session.node))
}

#[must_use]
pub(crate) fn drag(app: &App, state: &DragState) -> Option<DragInfo> {
    let target = app.window_set.windows.get(&state.window())?;
    let session = target.pointer().drag.as_ref()?;
    if session.node != state.node() {
        return None;
    }
    Some(DragInfo {
        origin: session.origin,
        current: session.current,
        delta: session.delta(),
        phase: session.phase,
    })
}

pub(crate) fn cancel_drag(app: &mut App, state: &DragState) -> bool {
    let window = state.window();
    let session = app
        .window_set
        .windows
        .get_mut(&window)
        .and_then(|target| target.pointer_mut().end_drag());
    let Some(session) = session else {
        return false;
    };
    app.input_state.capture_requests.insert(window, false);
    let delta = session.delta();
    let action = session.action;
    let _ = app.dispatch_action_with_hit(
        window,
        session.node,
        action,
        ActionSource::Drag {
            phase: DragPhase::Cancel,
            delta,
        },
        None,
        Modifiers::empty(),
    );
    true
}

pub(crate) fn take_cursor_change(app: &mut App) -> Option<(WindowId, Cursor)> {
    app.input_state.cursor_pending.take()
}

pub(crate) fn take_capture_requests(app: &mut App) -> Vec<(WindowId, bool)> {
    std::mem::take(&mut app.input_state.capture_requests)
        .into_iter()
        .collect()
}
struct NodeHandlerGuard<'a> {
    app: &'a mut App,
    window: WindowId,
    node: NodeId,
    action: Action,
    handler: Option<crate::event::ActionHandler>,
}

impl Drop for NodeHandlerGuard<'_> {
    fn drop(&mut self) {
        let Some(handler) = self.handler.take() else {
            return;
        };
        let Some(target) = self.app.window_set.windows.get_mut(&self.window) else {
            return;
        };
        target
            .tree_mut()
            .restore_action_handler(self.node, self.action.clone(), handler);
    }
}
