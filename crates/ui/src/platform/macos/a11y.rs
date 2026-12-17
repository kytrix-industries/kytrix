use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use accesskit_macos::{Adapter, QueuedEvents};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSArray, NSPoint};
use parking_lot::Mutex;

use crate::{app::Window, runtime::types::Dispatcher};

pub(crate) fn raise_events(events: Option<QueuedEvents>) {
    if let Some(events) = events {
        events.raise();
    }
}

pub(crate) fn to_accesskit_point(point: NSPoint) -> accesskit_macos::NSPoint {
    accesskit_macos::NSPoint {
        x: point.x,
        y: point.y,
    }
}

pub(crate) unsafe fn retain_autoreleased_array(
    ptr: *mut accesskit_macos::NSArray<accesskit_macos::NSObject>,
) -> Option<Retained<NSArray>> {
    NonNull::new(ptr.cast::<NSArray>()).and_then(|nn| unsafe { Retained::retain(nn.as_ptr()) })
}

pub(crate) unsafe fn retain_autoreleased_object(
    ptr: *mut accesskit_macos::NSObject,
) -> Option<Retained<AnyObject>> {
    NonNull::new(ptr.cast::<AnyObject>()).and_then(|nn| unsafe { Retained::retain(nn.as_ptr()) })
}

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

pub struct MacOsA11yAdapter {
    adapter: Adapter,
    activation: DeferredActivation,
    activated: Arc<AtomicBool>,
    actions: Arc<Mutex<Vec<ActionRequest>>>,
}

impl MacOsA11yAdapter {
    pub unsafe fn new(view: *mut c_void, is_focused: bool, dispatcher: Dispatcher) -> Self {
        let activated = Arc::new(AtomicBool::new(false));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let adapter = unsafe {
            Adapter::new(
                view,
                is_focused,
                QueuedActionHandler {
                    queue: Arc::clone(&actions),
                    dispatcher: dispatcher.clone(),
                },
            )
        };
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

    pub fn update_view_focus(&mut self, focused: bool) -> Option<QueuedEvents> {
        self.adapter.update_view_focus_state(focused)
    }

    pub fn view_children(&mut self) -> Option<Retained<NSArray>> {
        let raw = self.adapter.view_children(&mut self.activation);
        unsafe { retain_autoreleased_array(raw) }
    }

    pub fn focused_ui_element(&mut self) -> Option<Retained<AnyObject>> {
        let raw = self.adapter.focus(&mut self.activation);
        unsafe { retain_autoreleased_object(raw) }
    }

    pub fn hit_test(&mut self, point: NSPoint) -> Option<Retained<AnyObject>> {
        let raw = self
            .adapter
            .hit_test(to_accesskit_point(point), &mut self.activation);
        unsafe { retain_autoreleased_object(raw) }
    }

    pub fn sync_window(&mut self, window: &mut Window) -> Option<QueuedEvents> {
        if window.is_a11y_active() && !self.activated.load(Ordering::SeqCst) {
            let _ = self.adapter.view_children(&mut self.activation);
        }
        if !self.activated.load(Ordering::SeqCst) {
            return None;
        }
        if !window.is_a11y_active() {
            window.activate_a11y();
        }
        window
            .build_a11y_update()
            .and_then(|update| self.adapter.update_if_active(|| update))
    }

    pub fn drain_actions(&mut self) -> Vec<ActionRequest> {
        std::mem::take(&mut *self.actions.lock())
    }
}
