use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask, NSEventModifierFlags,
    NSEventType,
};
use objc2_foundation::{MainThreadMarker, NSDate, NSDefaultRunLoopMode, NSPoint};
use parking_lot::Mutex;

use crate::{error::PlatformError, runtime::types::Dispatcher};

static ACTIVATION_POLICY_FN: Mutex<fn() -> NSApplicationActivationPolicy> =
    Mutex::new(default_activation_policy);

pub(crate) fn default_activation_policy() -> NSApplicationActivationPolicy {
    NSApplicationActivationPolicy::Regular
}

pub(crate) fn stealth_activation_policy() -> NSApplicationActivationPolicy {
    NSApplicationActivationPolicy::Accessory
}

pub(crate) fn replace_activation_policy(
    f: fn() -> NSApplicationActivationPolicy,
) -> fn() -> NSApplicationActivationPolicy {
    std::mem::replace(&mut *ACTIVATION_POLICY_FN.lock(), f)
}

pub struct MacOsEventLoop {
    app: Retained<NSApplication>,
    dispatcher: Dispatcher,
    woken: Arc<AtomicBool>,
}

impl MacOsEventLoop {
    pub fn new(dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        MainThreadMarker::new()
            .ok_or_else(|| PlatformError::Init("macOS event loop requires main thread".into()))
            .map(|mtm| {
                let app = NSApplication::sharedApplication(mtm);
                app.setActivationPolicy((*ACTIVATION_POLICY_FN.lock())());
                app.finishLaunching();
                let woken = Arc::new(AtomicBool::new(false));
                let woken_flag = Arc::clone(&woken);
                dispatcher.attach_waker(Arc::new(move || {
                    woken_flag.store(true, Ordering::SeqCst);
                    dispatch2::DispatchQueue::main().exec_async(|| {
                        let mtm = unsafe { MainThreadMarker::new_unchecked() };
                        let app = NSApplication::sharedApplication(mtm);
                        let _ = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                            NSEventType::ApplicationDefined,
                            NSPoint::new(0.0, 0.0),
                            NSEventModifierFlags::empty(),
                            0.0,
                            0,
                            None,
                            0,
                            0,
                            0,
                        )
                        .inspect(|ev| app.postEvent_atStart(ev, true));
                    });
                }));
                Self {
                    app,
                    dispatcher,
                    woken,
                }
            })
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub fn pump_events(&self, on_event: &mut dyn FnMut(&NSEvent)) -> bool {
        self.woken.store(false, Ordering::SeqCst);
        let past = NSDate::distantPast();
        while let Some(ev) = unsafe {
            self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&past),
                NSDefaultRunLoopMode,
                true,
            )
        } {
            on_event(&ev);
            self.app.sendEvent(&ev);
        }
        self.dispatcher.run_pending();
        true
    }

    pub fn wait_for_next_frame(&self, active: bool, timeout_ms: f64) {
        if self.woken.swap(false, Ordering::SeqCst) {
            return;
        }
        let secs = if active {
            timeout_ms.clamp(1.0, 16.6) / 1000.0
        } else {
            timeout_ms.clamp(1.0, 250.0) / 1000.0
        };
        let until = NSDate::dateWithTimeIntervalSinceNow(secs);
        if let Some(ev) = unsafe {
            self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                NSDefaultRunLoopMode,
                true,
            )
        } {
            self.app.postEvent_atStart(&ev, true);
        }
    }
}

impl Drop for MacOsEventLoop {
    fn drop(&mut self) {
        self.dispatcher.detach_waker();
    }
}
