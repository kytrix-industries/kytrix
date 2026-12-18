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

#[derive(Clone, Debug)]
pub enum ChokepointStreamEvent {
    Subscribed,
    Update(ShippingUpdate),
    StaleSilence,
    Failed(ChokepointError),
}

pub struct ChokepointStreamService {
    source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<()>,
    channel: WidgetChannel<ChokepointStreamEvent, (), ()>,
}

impl ChokepointStreamService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn start(&mut self, has_initial_state: bool) {
        self.stop();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                run_stream(source, has_initial_state, sender, token).await;
            });
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<ChokepointStreamEvent> {
        self.channel.drain_events()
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
                if !update.keyframe || update.timestamp != UnixMillis::ZERO {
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
