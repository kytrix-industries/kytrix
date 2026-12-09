use crate::platform::Dispatcher;

pub struct WaylandEventLoop {
    dispatcher: Dispatcher,
}

impl WaylandEventLoop {
    pub fn new(dispatcher: Dispatcher) -> Self {
        Self { dispatcher }
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub fn pump_tasks(&self) -> usize {
        self.dispatcher.run_pending()
    }
}
