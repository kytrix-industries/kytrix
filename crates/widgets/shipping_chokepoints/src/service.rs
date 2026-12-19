use std::sync::Arc;

use data_core::{
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{ShippingArea, ShippingUpdate},
    ports::KytrixDataSource,
};
use tokio::{runtime::Handle, time::Instant as TokioInstant};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{ChokepointError, STALE_AFTER};

const STREAM_EVENT_CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    Entitlements,
    Stream,
}

#[derive(Clone, Debug)]
pub enum ChokepointStreamEvent {
    Subscribed,
    Update(ShippingUpdate),
    StaleSilence,
    Failed(ChokepointError),
}

pub struct ChokepointStreamService {
    source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<StreamSlot>,
    channel: WidgetChannel<ChokepointStreamEvent, (), ()>,
    entitlements_channel: WidgetChannel<bool, (), ()>,
}

impl ChokepointStreamService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher.clone()),
            entitlements_channel: WidgetChannel::new(8, dispatcher),
        }
    }

    pub fn current_entitled(&self) -> Option<bool> {
        self.source
            .subscribe_entitlements()
            .borrow()
            .as_ref()
            .map(|entitlements| entitlements.features.shipping_chokepoints)
    }

    pub fn start_entitlements_watch(&mut self) {
        self.scope.stop(&StreamSlot::Entitlements);
        let epoch = self.entitlements_channel.advance_epoch();
        let sender = self.entitlements_channel.sender_for_epoch(epoch);
        let mut rx = self.source.subscribe_entitlements();
        self.scope
            .start_or_replace(StreamSlot::Entitlements, move |_epoch, token| async move {
                let mut last = rx
                    .borrow()
                    .as_ref()
                    .map(|entitlements| entitlements.features.shipping_chokepoints);
                loop {
                    tokio::select! {
                        biased;
                        () = token.cancelled() => return,
                        changed = rx.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            let next = rx
                                .borrow_and_update()
                                .as_ref()
                                .map(|entitlements| entitlements.features.shipping_chokepoints);
                            if let Some(entitled) = next && next != last {
                                last = next;
                                if sender.send_event(entitled).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            });
    }

    pub fn start(&mut self, has_initial_state: bool) {
        self.stop_stream();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.scope
            .start_or_replace(StreamSlot::Stream, move |_epoch, token| async move {
                run_stream(source, has_initial_state, sender, token).await;
            });
    }

    pub fn stop_stream(&mut self) {
        self.scope.stop(&StreamSlot::Stream);
        let _ = self.channel.advance_epoch();
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
        let _ = self.entitlements_channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<ChokepointStreamEvent> {
        self.channel.drain_events()
    }

    pub fn drain_entitlements(&mut self) -> Vec<bool> {
        self.entitlements_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

async fn run_stream(
    source: Arc<dyn KytrixDataSource>,
    has_initial_state: bool,
    sender: ChannelSender<ChokepointStreamEvent, (), ()>,
    token: CancellationToken,
) {
    let subscription = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.subscribe_shipping_chokepoint(ShippingArea::Hormuz) => result,
    };
    let mut subscription = match subscription {
        Ok(subscription) => subscription,
        Err(error) => {
            let _ = sender
                .send_event(ChokepointStreamEvent::Failed(ChokepointError::from(error)))
                .await;
            return;
        }
    };

    if sender
        .send_event(ChokepointStreamEvent::Subscribed)
        .await
        .is_err()
    {
        return;
    }

    let mut stale_deadline = has_initial_state.then(|| TokioInstant::now() + STALE_AFTER);

    loop {
        let received = match stale_deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    () = tokio::time::sleep_until(deadline) => {
                        stale_deadline = None;
                        if sender.send_event(ChokepointStreamEvent::StaleSilence).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    received = subscription.recv() => received,
                }
            }
            None => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    received = subscription.recv() => received,
                }
            }
        };

        match received {
            Some(StreamEvent::Item(update)) => {
                if !update.keyframe || update.timestamp_ms != UnixMillis::ZERO {
                    stale_deadline = Some(TokioInstant::now() + STALE_AFTER);
                } else {
                    stale_deadline = None;
                }
                if sender
                    .send_event(ChokepointStreamEvent::Update(update))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Some(StreamEvent::GapDetected) => {
                drop(subscription);
                let resubscribed = tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    result = source.subscribe_shipping_chokepoint(ShippingArea::Hormuz) => result,
                };
                match resubscribed {
                    Ok(next) => {
                        subscription = next;
                    }
                    Err(error) => {
                        let _ = sender
                            .send_event(ChokepointStreamEvent::Failed(ChokepointError::from(error)))
                            .await;
                        return;
                    }
                }
            }
            Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                let _ = sender
                    .send_event(ChokepointStreamEvent::Failed(ChokepointError::from(reason)))
                    .await;
                return;
            }
            Some(StreamEvent::Status(
                StreamState::Connecting
                | StreamState::Live
                | StreamState::Reconnecting { .. }
                | StreamState::Resyncing,
            )) => {}
            None => {
                let reason = match subscription.state() {
                    StreamState::Closed(reason) => reason,
                    _ => StreamCloseReason::Disconnected,
                };
                let _ = sender
                    .send_event(ChokepointStreamEvent::Failed(ChokepointError::from(reason)))
                    .await;
                return;
            }
        }
    }
}
