use std::{sync::Arc, time::Duration};

use calloop::{EventLoop, ping};
use calloop_wayland_source::WaylandSource;
use wayland_client::{Connection, EventQueue};

use crate::{error::PlatformError, runtime::types::Dispatcher};

pub(crate) fn init_err(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::Init(e.to_string().into())
}

pub struct WaylandEventLoop<S: 'static> {
    event_loop: EventLoop<'static, S>,
    dispatcher: Dispatcher,
}

impl<S: 'static> WaylandEventLoop<S> {
    pub fn new(
        connection: Connection,
        queue: EventQueue<S>,
        dispatcher: Dispatcher,
    ) -> Result<Self, PlatformError> {
        EventLoop::<S>::try_new()
            .map_err(init_err)
            .and_then(|event_loop| {
                let handle = event_loop.handle();
                ping::make_ping()
                    .map_err(init_err)
                    .and_then(|(ping_tx, ping_rx)| {
                        handle
                            .insert_source(ping_rx, |_, _, _| {})
                            .map_err(init_err)
                            .and_then(|_| {
                                WaylandSource::new(connection, queue)
                                    .insert(handle)
                                    .map_err(init_err)
                                    .map(|_| {
                                        dispatcher.attach_waker(Arc::new(move || {
                                            ping_tx.ping();
                                        }));
                                        Self {
                                            event_loop,
                                            dispatcher,
                                        }
                                    })
                            })
                    })
            })
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub fn pump(&mut self, state: &mut S) -> bool {
        let ok = self
            .event_loop
            .dispatch(Some(Duration::ZERO), state)
            .is_ok();
        self.dispatcher.run_pending();
        ok
    }

    pub fn wait(&mut self, state: &mut S, timeout_ms: f64) {
        let dur = Duration::from_secs_f64((timeout_ms.clamp(1.0, 250.0)) / 1000.0);
        let _ = self.event_loop.dispatch(Some(dur), state);
        self.dispatcher.run_pending();
    }
}

impl<S: 'static> Drop for WaylandEventLoop<S> {
    fn drop(&mut self) {
        self.dispatcher.detach_waker();
    }
}
