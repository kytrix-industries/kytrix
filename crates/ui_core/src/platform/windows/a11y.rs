use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use accesskit_windows::SubclassingAdapter;
use windows::Win32::Foundation::HWND;

use crate::a11y::A11yProjector;

struct Win32Activation {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ActivationHandler for Win32Activation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        None
    }
}

struct Win32ActionSink {
    queue: std::sync::Arc<parking_lot::Mutex<Vec<ActionRequest>>>,
}

impl ActionHandler for Win32ActionSink {
    fn do_action(&mut self, request: ActionRequest) {
        self.queue.lock().push(request);
    }
}

pub struct Win32A11yBridge {
    adapter: SubclassingAdapter,
    activated: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_actions: std::sync::Arc<parking_lot::Mutex<Vec<ActionRequest>>>,
}

impl Win32A11yBridge {
    pub fn new(hwnd: HWND) -> Self {
        let activated = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pending_actions = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let adapter = SubclassingAdapter::new(
            accesskit_windows::HWND(hwnd.0),
            Win32Activation {
                flag: std::sync::Arc::clone(&activated),
            },
            Win32ActionSink {
                queue: std::sync::Arc::clone(&pending_actions),
            },
        );
        Self {
            adapter,
            activated,
            pending_actions,
        }
    }

    pub fn sync_activation(&self, projector: &mut A11yProjector) {
        if self.activated.load(std::sync::atomic::Ordering::SeqCst) && !projector.is_active() {
            projector.activate();
        }
    }

    pub fn push_update(&mut self, update: TreeUpdate) {
        if let Some(events) = self.adapter.update_if_active(|| update) {
            events.raise();
        }
    }

    pub fn drain_actions(&self) -> Vec<ActionRequest> {
        std::mem::take(&mut *self.pending_actions.lock())
    }
}
