use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use accesskit_windows::Adapter;
use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

use crate::{app::Window, runtime::types::Dispatcher};

struct DeferredActivation {
    activated: Arc<AtomicBool>,
    dispatcher: Dispatcher,
}

impl ActivationHandler for DeferredActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.activated.store(true, Ordering::SeqCst);
        self.dispatcher.wake();
        None
    }
}

pub(crate) struct QueuedActionHandler {
    queue: Arc<Mutex<Vec<ActionRequest>>>,
    dispatcher: Dispatcher,
}

impl QueuedActionHandler {
    pub(crate) fn new(queue: Arc<Mutex<Vec<ActionRequest>>>, dispatcher: Dispatcher) -> Self {
        Self { queue, dispatcher }
    }
}

impl ActionHandler for QueuedActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        self.queue.lock().push(request);
        self.dispatcher.wake();
    }
}

pub struct Win32A11yAdapter {
    adapter: Adapter,
    activation: DeferredActivation,
    activated: Arc<AtomicBool>,
    actions: Arc<Mutex<Vec<ActionRequest>>>,
}

impl Win32A11yAdapter {
    pub fn new(hwnd: HWND, is_focused: bool, dispatcher: Dispatcher) -> Self {
        let activated = Arc::new(AtomicBool::new(false));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let adapter = Adapter::new(
            hwnd,
            is_focused,
            QueuedActionHandler::new(Arc::clone(&actions), dispatcher.clone()),
        );
        Self {
            adapter,
            activation: DeferredActivation {
                activated: Arc::clone(&activated),
                dispatcher,
            },
            activated,
            actions,
        }
    }

    pub fn handle_wm_getobject(&mut self, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        self.adapter
            .handle_wm_getobject(wp, lp, &mut self.activation)
            .map(Into::into)
    }

    pub fn update_window_focus(&mut self, focused: bool) {
        if let Some(events) = self.adapter.update_window_focus_state(focused) {
            events.raise();
        }
    }

    pub fn sync_window(&mut self, window: &mut Window) {
        if !self.activated.load(Ordering::SeqCst) {
            return;
        }
        if !window.is_a11y_active() {
            window.activate_a11y();
        }
        if let Some(update) = window.build_a11y_update()
            && let Some(events) = self.adapter.update_if_active(|| update)
        {
            events.raise();
        }
    }

    pub fn drain_actions(&mut self) -> Vec<ActionRequest> {
        std::mem::take(&mut *self.actions.lock())
    }
}
