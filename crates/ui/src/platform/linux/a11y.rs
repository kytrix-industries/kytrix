use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use accesskit_unix::Adapter;
use parking_lot::Mutex;

use crate::{app::Window, runtime::types::Dispatcher};

pub(crate) struct DeferredActivation {
    pub activated: Arc<AtomicBool>,
    pub dispatcher: Dispatcher,
}

impl ActivationHandler for DeferredActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.activated.store(true, Ordering::SeqCst);
        self.dispatcher.wake();
        None
    }
}

pub(crate) struct DeferredDeactivation {
    pub activated: Arc<AtomicBool>,
}

impl DeactivationHandler for DeferredDeactivation {
    fn deactivate_accessibility(&mut self) {
        self.activated.store(false, Ordering::SeqCst);
    }
}

pub(crate) struct QueuedActionHandler {
    pub queue: Arc<Mutex<Vec<ActionRequest>>>,
    pub dispatcher: Dispatcher,
}

impl ActionHandler for QueuedActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        self.queue.lock().push(request);
        self.dispatcher.wake();
    }
}

pub struct LinuxA11yAdapter {
    adapter: Adapter,
    activated: Arc<AtomicBool>,
    actions: Arc<Mutex<Vec<ActionRequest>>>,
}

impl LinuxA11yAdapter {
    pub fn new(dispatcher: Dispatcher) -> Self {
        let activated = Arc::new(AtomicBool::new(false));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let adapter = Adapter::new(
            DeferredActivation {
                activated: Arc::clone(&activated),
                dispatcher: dispatcher.clone(),
            },
            QueuedActionHandler {
                queue: Arc::clone(&actions),
                dispatcher,
            },
            DeferredDeactivation {
                activated: Arc::clone(&activated),
            },
        );
        Self {
            adapter,
            activated,
            actions,
        }
    }

    pub fn update_window_focus(&mut self, focused: bool) {
        self.adapter.update_window_focus_state(focused);
    }

    pub fn sync_window(&mut self, window: &mut Window) {
        let active = self.activated.load(Ordering::SeqCst);
        if !active {
            if window.is_a11y_active() {
                window.deactivate_a11y();
            }
            return;
        }
        if !window.is_a11y_active() {
            window.activate_a11y();
        }
        if let Some(update) = window.build_a11y_update() {
            self.adapter.update_if_active(|| update);
        }
    }

    pub fn drain_actions(&mut self) -> Vec<ActionRequest> {
        std::mem::take(&mut *self.actions.lock())
    }

    #[cfg(test)]
    pub(crate) fn set_activated_for_test(&self, active: bool) {
        self.activated.store(active, Ordering::SeqCst);
    }
}
