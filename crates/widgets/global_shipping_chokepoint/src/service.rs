use std::sync::Arc;

use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    global_shipping_chokepoint::{GlobalShippingChokepointArea, GlobalShippingChokepointUpdate},
};
use smol_str::SmolStr;
use tokio::{runtime::Handle, time::Instant as TokioInstant};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::prelude::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{ChokepointError, STALE_AFTER};

const STREAM_EVENT_CAPACITY: usize = 128;

#[derive(Clone, Debug)]
pub enum ChokepointStreamEvent {
    Subscribed,
    Update(GlobalShippingChokepointUpdate),
    StaleSilence,
    Failed(ChokepointError),
}

pub struct ChokepointStreamService {
    connector: Arc<KytrixServiceConnector>,
    scope: StreamScope<()>,
    channel: WidgetChannel<ChokepointStreamEvent, (), ()>,
}

impl ChokepointStreamService {
    pub fn new(
        connector: Arc<KytrixServiceConnector>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            connector,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn start(&mut self, account_id: SmolStr, has_initial_state: bool) {
        self.stop();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                run_stream(connector, account_id, has_initial_state, sender, token).await;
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
    connector: Arc<KytrixServiceConnector>,
    account_id: SmolStr,
    has_initial_state: bool,
    sender: ChannelSender<ChokepointStreamEvent, (), ()>,
    token: CancellationToken,
) {
    let session = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = connector.acquire_account_session(account_id.as_str()) => result,
    };
    let session = match session {
        Ok(session) => session,
        Err(error) => {
            let _ = sender
                .send_event(ChokepointStreamEvent::Failed(ChokepointError::from(error)))
                .await;
            return;
        }
    };

    let subscription = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = session.subscribe_global_shipping_chokepoint(GlobalShippingChokepointArea::Hormuz) => result,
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
            Ok(update) => {
                if !update.keyframe || update.timestamp != 0 {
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
            Err(error) => {
                let _ = sender
                    .send_event(ChokepointStreamEvent::Failed(ChokepointError::from(error)))
                    .await;
                return;
            }
        }
    }
}
