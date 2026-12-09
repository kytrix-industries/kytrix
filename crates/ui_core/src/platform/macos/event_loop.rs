use std::cell::Cell;

use crate::platform::Dispatcher;

pub struct MacOsEventLoop {
    dispatcher: Dispatcher,
    in_callback: Cell<bool>,
    terminated: Cell<bool>,
}

impl MacOsEventLoop {
    pub fn new(dispatcher: Dispatcher) -> Self {
        Self {
            dispatcher,
            in_callback: Cell::new(false),
            terminated: Cell::new(false),
        }
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub fn enter_guard(&self) -> bool {
        if self.in_callback.get() {
            return false;
        }
        self.in_callback.set(true);
        true
    }

    pub fn leave_guard(&self) {
        self.in_callback.set(false);
    }

    pub fn pump_tasks(&self) -> usize {
        self.dispatcher.run_pending()
    }

    pub fn mark_terminated(&self) {
        self.terminated.set(true);
        self.dispatcher.detach_waker();
    }

    pub fn is_terminated(&self) -> bool {
        self.terminated.get()
    }
}
