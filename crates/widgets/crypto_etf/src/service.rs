use std::sync::Arc;

use data_core::stream::{StreamCloseReason, StreamEvent, StreamState};
use kytrix_model::{ports::KytrixDataSource, session::SessionEntitlements};
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{EtfError, EtfSnapshot};

const STREAM_EVENT_CAPACITY: usize = 32;

#[derive(Clone, Debug)]
pub enum EtfStreamEvent {
    Connecting,
    Active,
    Loaded(Arc<EtfSnapshot>),
    Failed(EtfError),
}

pub struct EtfStreamService {
    data_source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<()>,
    channel: WidgetChannel<EtfStreamEvent, (), ()>,
}

impl EtfStreamService {
    pub fn new(
        data_source: Arc<dyn KytrixDataSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            data_source,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn start(&mut self) {
        self.stop();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let data_source = Arc::clone(&self.data_source);
        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                run_stream_loop(data_source, sender, token).await;
            });
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<EtfStreamEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

fn entitlement_allowed(rx: &watch::Receiver<Option<SessionEntitlements>>) -> bool {
    rx.borrow()
        .as_ref()
        .is_none_or(|ent| ent.features.crypto_etf)
}

async fn run_stream_loop(
    data_source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<EtfStreamEvent, (), ()>,
    token: CancellationToken,
) {
    let mut ent_rx = data_source.subscribe_entitlements();

    loop {
        if !entitlement_allowed(&ent_rx) {
            if sender
                .send_event(EtfStreamEvent::Failed(EtfError::EntitlementRequired))
                .await
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = ent_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if entitlement_allowed(&ent_rx) {
                            break;
                        }
                    }
                }
            }
        }

        if sender.send_event(EtfStreamEvent::Connecting).await.is_err() {
            return;
        }

        let setup = tokio::select! {
            biased;
            () = token.cancelled() => return,
            result = data_source.subscribe_crypto_etf() => result,
        };

        let mut stream = match setup {
            Ok(stream) => stream,
            Err(error) => {
                let _ = sender
                    .send_event(EtfStreamEvent::Failed(EtfError::from(error)))
                    .await;
                return;
            }
        };

        if !entitlement_allowed(&ent_rx) {
            continue;
        }

        let mut published_active = false;
        if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
            return;
        }

        loop {
            tokio::select! {
                biased;
                () = token.cancelled() => return,
                changed = ent_rx.changed() => {
                    if changed.is_ok() && !entitlement_allowed(&ent_rx) {
                        break;
                    }
                }
                event = stream.recv() => {
                    match event {
                        None => {
                            let reason = match stream.state() {
                                StreamState::Closed(reason) => reason,
                                _ => StreamCloseReason::Disconnected,
                            };
                            let _ = sender
                                .send_event(EtfStreamEvent::Failed(EtfError::from(reason)))
                                .await;
                            return;
                        }
                        Some(StreamEvent::Status(state)) => {
                            if !handle_stream_state(state, &sender, &mut published_active).await {
                                return;
                            }
                        }
                        Some(StreamEvent::GapDetected) => {
                            break;
                        }
                        Some(StreamEvent::Item(raw)) => {
                            match EtfSnapshot::from_model(raw) {
                                Ok(parsed) => {
                                    if sender
                                        .send_event(EtfStreamEvent::Loaded(Arc::new(parsed)))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Err(err) => {
                                    if sender
                                        .send_event(EtfStreamEvent::Failed(EtfError::Parse(err)))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<EtfStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender.send_event(EtfStreamEvent::Connecting).await.is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(EtfStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(EtfStreamEvent::Failed(EtfError::from(reason)))
                .await;
            false
        }
    }
}
