use objc2::MainThreadOnly;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWindow};
use objc2_foundation::NSPoint;

pub(crate) fn default_window_origin() -> NSPoint {
    NSPoint::new(0.0, 0.0)
}

pub(crate) fn noop_post_create(_window: &NSWindow) {}

pub(crate) fn real_reveal_window(window: &NSWindow) {
    NSApplication::sharedApplication(window.mtm()).activate();
    window.makeKeyAndOrderFront(None);
}

pub(crate) fn default_activation_policy() -> NSApplicationActivationPolicy {
    NSApplicationActivationPolicy::Regular
}
