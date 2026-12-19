use std::{sync::Arc, time::Duration};

use data_core::stream::{StreamCloseReason, StreamEvent, StreamState};
use kytrix_model::{domains::NewsEvent, ports::KytrixDataSource};
use tokio::{runtime::Handle, time::Instant as TokioInstant};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{MAX_NEWS_ITEMS, NewsError, NewsFeed, NewsItem, NewsSnapshot};

const STREAM_EVENT_CAPACITY: usize = 32;
const ENTITLEMENT_EVENT_CAPACITY: usize = 16;
const INITIAL_BURST_COALESCE: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    Entitlements,
    News,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NewsStreamEvent {
    Connecting,
    Active,
    Failed(NewsError),
}

pub struct NewsStreamService {
    source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<StreamSlot>,
    channel: WidgetChannel<NewsStreamEvent, (), NewsSnapshot>,
    entitlements_channel: WidgetChannel<bool, (), ()>,
}

impl NewsStreamService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher.clone()),
            entitlements_channel: WidgetChannel::new(ENTITLEMENT_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn current_entitled(&self) -> Option<bool> {
        self.source
            .subscribe_entitlements()
            .borrow()
            .as_ref()
            .map(|state| state.features.news)
    }

    pub fn start_entitlements_watch(&mut self) {
        if self.scope.is_active(&StreamSlot::Entitlements) {
            return;
        }
        let epoch = self.entitlements_channel.advance_epoch();
        let sender = self.entitlements_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.scope
            .start_or_replace(StreamSlot::Entitlements, move |_epoch, token| async move {
                run_entitlements_watch(source, sender, token).await;
            });
    }

    pub fn start(&mut self, seed_items: Vec<NewsItem>) {
        self.stop_stream();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.scope
            .start_or_replace(StreamSlot::News, move |_epoch, token| async move {
                run_stream(source, seed_items, sender, token).await;
            });
    }

    pub fn stop_stream(&mut self) {
        self.scope.stop(&StreamSlot::News);
        let _ = self.channel.advance_epoch();
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
        let _ = self.entitlements_channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<NewsStreamEvent> {
        self.channel.drain_events()
    }

    pub fn drain_entitlements(&mut self) -> Vec<bool> {
        self.entitlements_channel.drain_events()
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

async fn run_entitlements_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<bool, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx.borrow_and_update().as_ref().map(|s| s.features.news);
    if let Some(entitled) = last
        && sender.send_event(entitled).await.is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            changed = rx.changed() => {
                if changed.is_err() {
                    return;
                }
                let next = rx.borrow_and_update().as_ref().map(|s| s.features.news);
                if next != last {
                    last = next;
                    if let Some(entitled) = next
                        && sender.send_event(entitled).await.is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_stream(
    source: Arc<dyn KytrixDataSource>,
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
        result = source.subscribe_news() => result,
    };

    let mut stream = match setup {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender
                .send_event(NewsStreamEvent::Failed(NewsError::from(error)))
                .await;
            return;
        }
    };

    let mut feed = NewsFeed::from_items(seed_items);
    let mut initial_batch_flushed = !feed.is_empty();
    let mut burst_deadline: Option<TokioInstant> = None;
    let mut published_active = false;

    if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
        return;
    }

    loop {
        match burst_deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    received = stream.recv() => {
                        match received {
                            None => {
                                let _ = sender
                                    .send_event(NewsStreamEvent::Failed(NewsError::from(
                                        StreamCloseReason::Disconnected,
                                    )))
                                    .await;
                                return;
                            }
                            Some(StreamEvent::Status(state)) => {
                                if !handle_stream_state(state, &sender, &mut published_active).await {
                                    return;
                                }
                            }
                            Some(StreamEvent::GapDetected) => {}
                            Some(StreamEvent::Item(NewsEvent::Snapshot(items))) => {
                                feed.replace_snapshot(items);
                                sender.publish_latest((), feed.snapshot(true));
                                burst_deadline = None;
                                initial_batch_flushed = true;
                            }
                            Some(StreamEvent::Item(NewsEvent::Item(item))) => {
                                if feed.push(item) {
                                    if feed.len() >= MAX_NEWS_ITEMS {
                                        sender.publish_latest((), feed.snapshot(false));
                                        burst_deadline = None;
                                        initial_batch_flushed = true;
                                    } else {
                                        burst_deadline = Some(TokioInstant::now() + INITIAL_BURST_COALESCE);
                                    }
                                }
                            }
                        }
                    }
                    () = tokio::time::sleep_until(deadline) => {
                        sender.publish_latest((), feed.snapshot(false));
                        burst_deadline = None;
                        initial_batch_flushed = true;
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    received = stream.recv() => {
                        match received {
                            None => {
                                let _ = sender
                                    .send_event(NewsStreamEvent::Failed(NewsError::from(
                                        StreamCloseReason::Disconnected,
                                    )))
                                    .await;
                                return;
                            }
                            Some(StreamEvent::Status(state)) => {
                                if !handle_stream_state(state, &sender, &mut published_active).await {
                                    return;
                                }
                            }
                            Some(StreamEvent::GapDetected) => {}
                            Some(StreamEvent::Item(NewsEvent::Snapshot(items))) => {
                                feed.replace_snapshot(items);
                                sender.publish_latest((), feed.snapshot(true));
                                burst_deadline = None;
                                initial_batch_flushed = true;
                            }
                            Some(StreamEvent::Item(NewsEvent::Item(item))) => {
                                if !feed.push(item) {
                                    continue;
                                }
                                if !initial_batch_flushed {
                                    if feed.len() >= MAX_NEWS_ITEMS {
                                        sender.publish_latest((), feed.snapshot(false));
                                        initial_batch_flushed = true;
                                    } else {
                                        burst_deadline = Some(TokioInstant::now() + INITIAL_BURST_COALESCE);
                                    }
                                } else {
                                    sender.publish_latest((), feed.snapshot(false));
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
    sender: &ChannelSender<NewsStreamEvent, (), NewsSnapshot>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender.send_event(NewsStreamEvent::Connecting).await.is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(NewsStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(NewsStreamEvent::Failed(NewsError::from(reason)))
                .await;
            false
        }
    }
}
