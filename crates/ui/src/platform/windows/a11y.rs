use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use accesskit_windows::{Adapter, QueuedEvents};
use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

use crate::runtime::types::Dispatcher;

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
}

impl Win32A11yAdapter {
    pub fn with_shared(
        hwnd: HWND,
        is_focused: bool,
        dispatcher: Dispatcher,
        activated: Arc<AtomicBool>,
        actions: Arc<Mutex<Vec<ActionRequest>>>,
    ) -> Self {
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
        }
    }

    pub fn handle_wm_getobject(&mut self, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        self.adapter
            .handle_wm_getobject(wp, lp, &mut self.activation)
            .map(Into::into)
    }

    pub fn update_window_focus_events(&mut self, focused: bool) -> Option<QueuedEvents> {
        self.adapter.update_window_focus_state(focused)
    }

    pub fn prepare_update(&mut self, update: TreeUpdate) -> Option<QueuedEvents> {
        self.adapter.update_if_active(|| update)
    }
}
