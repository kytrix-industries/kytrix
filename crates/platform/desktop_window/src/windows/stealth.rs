use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
};

use parking_lot::{Mutex, MutexGuard};
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::SHOW_WINDOW_CMD};

use super::{
    chrome::{noop_first_reveal_flush, replace_first_reveal_flush},
    window::{
        Win32CreateConfigFn, Win32PostCreateFn, noop_reveal_window, replace_create_config,
        replace_post_create, replace_reveal_window, replace_show_window, stealth_create_config,
        stealth_post_create, stealth_show_window,
    },
};

static STEALTH_LOCK: Mutex<()> = Mutex::new(());

struct PrevHooks {
    show_window: fn(HWND, SHOW_WINDOW_CMD),
    create_config: Win32CreateConfigFn,
    post_create: Win32PostCreateFn,
    reveal_window: fn(HWND),
    first_reveal_flush: fn(),
}

struct ActiveStealth {
    prev: PrevHooks,
    lock_guard: MutexGuard<'static, ()>,
}

thread_local! {
    static STEALTH_DEPTH: Cell<usize> = const { Cell::new(0) };
    static ACTIVE_STEALTH: RefCell<Option<ActiveStealth>> = const { RefCell::new(None) };
}

pub struct Win32StealthGuard {
    marker: PhantomData<*const ()>,
}

impl Win32StealthGuard {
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
            show_window: replace_show_window(stealth_show_window),
            create_config: replace_create_config(stealth_create_config),
            post_create: replace_post_create(stealth_post_create),
            reveal_window: replace_reveal_window(noop_reveal_window),
            first_reveal_flush: replace_first_reveal_flush(noop_first_reveal_flush),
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
    pub(crate) fn prev_show_window_was_real() -> bool {
        ACTIVE_STEALTH.with(|cell| {
            cell.borrow().as_ref().is_some_and(|a| {
                std::ptr::fn_addr_eq(
                    a.prev.show_window,
                    super::window_ffi::real_show_window as fn(HWND, SHOW_WINDOW_CMD),
                )
            })
        })
    }
}

impl Drop for Win32StealthGuard {
    fn drop(&mut self) {
        let depth = STEALTH_DEPTH.with(Cell::get);
        if depth > 1 {
            STEALTH_DEPTH.with(|d| d.set(depth - 1));
            return;
        }
        STEALTH_DEPTH.with(|d| d.set(0));
        if let Some(active) = ACTIVE_STEALTH.with(|cell| cell.borrow_mut().take()) {
            let _ = replace_first_reveal_flush(active.prev.first_reveal_flush);
            let _ = replace_reveal_window(active.prev.reveal_window);
            let _ = replace_post_create(active.prev.post_create);
            let _ = replace_create_config(active.prev.create_config);
            let _ = replace_show_window(active.prev.show_window);
            drop(active.lock_guard);
        }
    }
}
