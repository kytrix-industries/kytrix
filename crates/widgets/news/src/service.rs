use std::{sync::Arc, time::Duration};

use kytrix_service_provider::service::connector::KytrixServiceConnector;
use network::transport::{error::TransportError, subscription::SubscriptionStatus};
use tokio::{runtime::Handle, time::Instant as TokioInstant};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::prelude::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{MAX_NEWS_ITEMS, NewsError, NewsFeed, NewsItem, NewsSnapshot};

const STREAM_EVENT_CAPACITY: usize = 32;
const INITIAL_BURST_COALESCE: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NewsStreamEvent {
    Connecting,
    Active,
    Failed(NewsError),
}

pub struct NewsStreamService {
    connector: Arc<KytrixServiceConnector>,
    scope: StreamScope<()>,
    channel: WidgetChannel<NewsStreamEvent, (), NewsSnapshot>,
}

impl NewsStreamService {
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

    pub fn start(&mut self, seed_items: Vec<NewsItem>) {
        self.stop();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                run_stream(connector, seed_items, sender, token).await;
            });
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<NewsStreamEvent> {
        self.channel.drain_events()
    }

    pub fn take_latest_snapshot(&self) -> Option<NewsSnapshot> {
        self.channel
            .take_latest()
            .into_iter()
            .map(|(_, snapshot)| snapshot)
            .next_back()
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

async fn run_stream(
    connector: Arc<KytrixServiceConnector>,
    seed_items: Vec<NewsItem>,
    sender: ChannelSender<NewsStreamEvent, (), NewsSnapshot>,
    token: CancellationToken,
) {
    if sender
        .send_event(NewsStreamEvent::Connecting)
        .await
        .is_err()
    {
        return;
    }

    let setup = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = connector.subscribe_news() => result,
    };

    let mut subscription = match setup {
        Ok(subscription) => subscription,
        Err(error) => {
            let _ = sender
                .send_event(NewsStreamEvent::Failed(NewsError::from(error)))
                .await;
            return;
        }
    };

    let mut status_rx = subscription.observe_status();
    let mut feed = NewsFeed::from_items(seed_items);
    let mut initial_batch_flushed = !feed.is_empty();
    let mut burst_deadline: Option<TokioInstant> = None;
    let mut published_active = false;

    let initial_status = status_rx.borrow_and_update().clone();
    if !handle_subscription_status(initial_status, &sender, &mut published_active).await {
        return;
    }

    loop {
        match burst_deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = status_rx.changed() => {
                        let next_status = if changed.is_err() {
                            SubscriptionStatus::Closed
                        } else {
                            status_rx.borrow_and_update().clone()
                        };
                        if !handle_subscription_status(next_status, &sender, &mut published_active).await {
                            return;
                        }
                    }
                    received = subscription.recv() => {
                        match received {
                            Ok(event) => {
                                if feed.push(event) {
                                    if feed.len() >= MAX_NEWS_ITEMS {
                                        sender.publish_latest((), feed.snapshot());
                                        burst_deadline = None;
                                        initial_batch_flushed = true;
                                    } else {
                                        burst_deadline = Some(TokioInstant::now() + INITIAL_BURST_COALESCE);
                                    }
                                }
                            }
                            Err(error) => {
                                let _ = sender
                                    .send_event(NewsStreamEvent::Failed(NewsError::from(error)))
                                    .await;
                                return;
                            }
                        }
                    }
                    () = tokio::time::sleep_until(deadline) => {
                        sender.publish_latest((), feed.snapshot());
                        burst_deadline = None;
                        initial_batch_flushed = true;
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = status_rx.changed() => {
                        let next_status = if changed.is_err() {
                            SubscriptionStatus::Closed
                        } else {
                            status_rx.borrow_and_update().clone()
                        };
                        if !handle_subscription_status(next_status, &sender, &mut published_active).await {
                            return;
                        }
                    }
                    received = subscription.recv() => {
                        match received {
                            Ok(event) => {
                                if !feed.push(event) {
                                    continue;
                                }
                                if !initial_batch_flushed {
                                    if feed.len() >= MAX_NEWS_ITEMS {
                                        sender.publish_latest((), feed.snapshot());
                                        initial_batch_flushed = true;
                                    } else {
                                        burst_deadline = Some(TokioInstant::now() + INITIAL_BURST_COALESCE);
                                    }
                                } else {
                                    sender.publish_latest((), feed.snapshot());
                                }
                            }
                            Err(error) => {
                                let _ = sender
                                    .send_event(NewsStreamEvent::Failed(NewsError::from(error)))
                                    .await;
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn handle_subscription_status(
    status: SubscriptionStatus,
    sender: &ChannelSender<NewsStreamEvent, (), NewsSnapshot>,
    published_active: &mut bool,
) -> bool {
    match status {
        SubscriptionStatus::Connecting | SubscriptionStatus::Reconnecting => {
            if *published_active {
                *published_active = false;
                return sender.send_event(NewsStreamEvent::Connecting).await.is_ok();
            }
            true
        }
        SubscriptionStatus::Active => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(NewsStreamEvent::Active).await.is_ok();
            }
            true
        }
        SubscriptionStatus::Closing => true,
        SubscriptionStatus::Closed => {
            let _ = sender
                .send_event(NewsStreamEvent::Failed(NewsError::Transport(
                    TransportError::Closed,
                )))
                .await;
            false
        }
        SubscriptionStatus::Failed(error) => {
            let _ = sender
                .send_event(NewsStreamEvent::Failed(NewsError::Transport(error)))
                .await;
            false
        }
    }
}
