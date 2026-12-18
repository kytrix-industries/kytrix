use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
};

use objc2_app_kit::{NSApplicationActivationPolicy, NSWindow};
use objc2_foundation::NSPoint;
use parking_lot::{Mutex, MutexGuard};

use super::{
    event_loop::{replace_activation_policy, stealth_activation_policy},
    window::{
        noop_reveal_window, replace_post_create, replace_reveal_window, replace_window_origin,
        stealth_post_create, stealth_window_origin,
    },
};

static STEALTH_LOCK: Mutex<()> = Mutex::new(());

struct PrevHooks {
    activation_policy: fn() -> NSApplicationActivationPolicy,
    window_origin: fn() -> NSPoint,
    post_create: fn(&NSWindow),
    reveal_window: fn(&NSWindow),
}

struct ActiveStealth {
    prev: PrevHooks,
    lock_guard: MutexGuard<'static, ()>,
}

thread_local! {
    static STEALTH_DEPTH: Cell<usize> = const { Cell::new(0) };
    static ACTIVE_STEALTH: RefCell<Option<ActiveStealth>> = const { RefCell::new(None) };
}

pub struct MacOsStealthGuard {
    marker: PhantomData<*const ()>,
}

impl MacOsStealthGuard {
    pub fn enter() -> Self {
        let depth = STEALTH_DEPTH.with(Cell::get);
        if depth > 0 {
            STEALTH_DEPTH.with(|d| d.set(depth + 1));
            return Self {
                marker: PhantomData,
            };
        }
        let lock_guard = STEALTH_LOCK.lock();
        let prev = PrevHooks {
            activation_policy: replace_activation_policy(stealth_activation_policy),
            window_origin: replace_window_origin(stealth_window_origin),
            post_create: replace_post_create(stealth_post_create),
            reveal_window: replace_reveal_window(noop_reveal_window),
        };
        ACTIVE_STEALTH.with(|cell| {
            *cell.borrow_mut() = Some(ActiveStealth { prev, lock_guard });
        });
        STEALTH_DEPTH.with(|d| d.set(1));
        Self {
            marker: PhantomData,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_locked() -> bool {
        STEALTH_LOCK.is_locked()
    }

    #[cfg(test)]
    pub(crate) fn depth() -> usize {
        STEALTH_DEPTH.with(Cell::get)
    }

    #[cfg(test)]
    pub(crate) fn has_active_hooks() -> bool {
        ACTIVE_STEALTH.with(|cell| cell.borrow().is_some())
    }

    #[cfg(test)]
    pub(crate) fn prev_activation_policy_was_default() -> bool {
        ACTIVE_STEALTH.with(|cell| {
            cell.borrow().as_ref().is_some_and(|a| {
                std::ptr::fn_addr_eq(
                    a.prev.activation_policy,
                    super::window_ffi::default_activation_policy
                        as fn() -> NSApplicationActivationPolicy,
                )
            })
        })
    }
}

impl Drop for MacOsStealthGuard {
    fn drop(&mut self) {
        let depth = STEALTH_DEPTH.with(Cell::get);
        if depth > 1 {
            STEALTH_DEPTH.with(|d| d.set(depth - 1));
            return;
        }
        STEALTH_DEPTH.with(|d| d.set(0));
        if let Some(active) = ACTIVE_STEALTH.with(|cell| cell.borrow_mut().take()) {
            let _ = replace_reveal_window(active.prev.reveal_window);
            let _ = replace_post_create(active.prev.post_create);
            let _ = replace_window_origin(active.prev.window_origin);
            let _ = replace_activation_policy(active.prev.activation_policy);
            drop(active.lock_guard);
        }
    }
}
