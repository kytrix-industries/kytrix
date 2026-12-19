use std::{collections::VecDeque, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::stream::{StreamCloseReason, StreamEvent, StreamState};
use kytrix_model::{
    domains::{XFeedEvent, XPostsBatch, XSelection, XUserProfile},
    error::{KytrixError, MutationOutcome},
    ports::{KytrixDataSource, MediaStore},
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::{Id as TaskId, JoinSet},
};
use tokio_util::sync::CancellationToken;
use ui::{
    resources::{DecodedImage, ResourceId},
    runtime::types::Dispatcher,
};
use widget::async_bridge::{
    ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel,
};

use crate::{
    media::{DecodedMediaAsset, XMediaError, fetch_and_decode, plausible_media_url},
    model::{MAX_TWEETS, SelectionData, XFeedError, extract_entitlement_quota},
};

const TIMELINE_EVENT_CAPACITY: usize = 256;
const ENTITLEMENTS_EVENT_CAPACITY: usize = 16;
const MEDIA_EVENT_CAPACITY: usize = 256;
const MEDIA_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    Entitlements,
    Timeline,
    Media,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum XRpcSlot {
    FetchSelections,
    SearchUsers,
    MutateSelection,
}

pub enum XRpcOutput {
    Selections(Result<SelectionData, KytrixError>),
    SearchUsers {
        query: SmolStr,
        result: Result<Arc<[XUserProfile]>, KytrixError>,
    },
    Added {
        x_user_id: u64,
        username: SmolStr,
        outcome: MutationOutcome<Vec<XSelection>>,
    },
    Deleted {
        x_user_id: u64,
        outcome: MutationOutcome<Vec<XSelection>>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntitlementSnapshot {
    pub revision: u64,
    pub quota: u32,
}

pub enum TimelineEvent {
    Connecting,
    Subscribed,
    History(XPostsBatch),
    Active,
    Event(XFeedEvent),
    Failed(XFeedError),
}

pub enum MediaUpdate {
    Loading(SmolStr),
    Ready {
        url: SmolStr,
        resource_id: ResourceId,
        image: Arc<DecodedImage>,
    },
    Failed(SmolStr),
}

enum MediaCommand {
    Ensure(SmolStr),
    Retry(SmolStr),
}

pub struct XService {
    source: Arc<dyn KytrixDataSource>,
    media_store: Option<Arc<dyn MediaStore>>,
    runtime: Handle,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<XRpcSlot, XRpcOutput>,
    timeline_channel: WidgetChannel<TimelineEvent, (), ()>,
    entitlements_channel: WidgetChannel<Option<EntitlementSnapshot>, (), ()>,
    media_channel: WidgetChannel<MediaUpdate, (), ()>,
    media_tx: Option<mpsc::UnboundedSender<MediaCommand>>,
}

impl XService {
    pub fn new(
        source: Arc<dyn KytrixDataSource>,
        media_store: Option<Arc<dyn MediaStore>>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            source,
            media_store,
            runtime: runtime.clone(),
            streams: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            timeline_channel: WidgetChannel::new(TIMELINE_EVENT_CAPACITY, dispatcher.clone()),
            entitlements_channel: WidgetChannel::new(
                ENTITLEMENTS_EVENT_CAPACITY,
                dispatcher.clone(),
            ),
            media_channel: WidgetChannel::new(MEDIA_EVENT_CAPACITY, dispatcher),
            media_tx: None,
        }
    }

    pub fn set_media_store(&mut self, media_store: Arc<dyn MediaStore>) {
        self.media_store = Some(media_store);
        self.streams.stop(&StreamSlot::Media);
        self.media_tx = None;
    }

    pub fn current_entitlements(&self) -> Option<EntitlementSnapshot> {
        let rx = self.source.subscribe_entitlements();
        read_entitlement_snapshot(&rx)
    }

    pub fn start_entitlements_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::Entitlements) {
            return;
        }
        let epoch = self.entitlements_channel.advance_epoch();
        let sender = self.entitlements_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Entitlements, move |_epoch, token| async move {
                run_entitlements_watch(source, sender, token).await;
            });
    }

    pub fn ensure_media_worker(&mut self) {
        if self.streams.is_active(&StreamSlot::Media) && self.media_tx.is_some() {
            return;
        }
        let Some(media_store) = self.media_store.clone() else {
            return;
        };
        let epoch = self.media_channel.advance_epoch();
        let sender = self.media_channel.sender_for_epoch(epoch);
        let (tx, rx) = mpsc::unbounded_channel();
        self.media_tx = Some(tx);
        let runtime = self.runtime.clone();
        self.streams
            .start_or_replace(StreamSlot::Media, move |_epoch, token| async move {
                run_media_worker(media_store, runtime, rx, sender, token).await;
            });
    }

    pub fn request_media(&mut self, url: SmolStr) -> bool {
        if !plausible_media_url(url.as_str()) {
            return false;
        }
        self.ensure_media_worker();
        if let Some(tx) = self.media_tx.as_ref() {
            let _ = tx.send(MediaCommand::Ensure(url));
            true
        } else {
            false
        }
    }

    pub fn retry_media(&mut self, url: SmolStr) -> bool {
        if !plausible_media_url(url.as_str()) {
            return false;
        }
        self.ensure_media_worker();
        if let Some(tx) = self.media_tx.as_ref() {
            let _ = tx.send(MediaCommand::Retry(url));
            true
        } else {
            false
        }
    }

    pub fn start_timeline(&mut self) {
        self.stop_timeline();
        self.ensure_media_worker();
        let epoch = self.timeline_channel.advance_epoch();
        let sender = self.timeline_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Timeline, move |_epoch, token| async move {
                run_timeline_stream(source, sender, token).await;
            });
    }

    pub fn stop_timeline(&mut self) {
        self.streams.stop(&StreamSlot::Timeline);
        let _ = self.timeline_channel.advance_epoch();
    }

    pub fn fetch_selections(&mut self) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::FetchSelections, move |token| async move {
                let response = tokio::select! {
                    biased;
                    () = token.cancelled() => return XRpcOutput::Selections(Err(KytrixError::Cancelled)),
                    result = source.x_selections() => result,
                };
                XRpcOutput::Selections(response.map(SelectionData::from_vec))
            });
    }

    pub fn cancel_selections_fetch(&mut self) {
        self.rpc.cancel_slot(&XRpcSlot::FetchSelections);
    }

    pub fn search_users(&mut self, query: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::SearchUsers, move |token| async move {
                let search_query = query.clone();
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(KytrixError::Cancelled),
                    result = source.search_x_users(search_query) => result.map(Arc::from),
                };
                XRpcOutput::SearchUsers { query, result }
            });
    }

    pub fn add_selection(&mut self, x_user_id: u64, username: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::MutateSelection, move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Cancelled),
                    outcome = source.add_x_selection(x_user_id) => outcome,
                };
                XRpcOutput::Added {
                    x_user_id,
                    username,
                    outcome,
                }
            });
    }

    pub fn delete_selection(&mut self, x_user_id: u64) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::MutateSelection, move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Cancelled),
                    outcome = source.remove_x_selection(x_user_id) => outcome,
                };
                XRpcOutput::Deleted { x_user_id, outcome }
            });
    }

    pub fn stop_all(&mut self) {
        self.rpc.cancel_all();
        self.streams.stop_all();
        self.media_tx = None;
        let _ = self.timeline_channel.advance_epoch();
        let _ = self.entitlements_channel.advance_epoch();
        let _ = self.media_channel.advance_epoch();
    }

    pub fn drain_stream_events(&mut self) -> Vec<TimelineEvent> {
        self.timeline_channel.drain_events()
    }

    pub fn drain_rpc_results(&mut self) -> Vec<RpcCompletion<XRpcSlot, XRpcOutput>> {
        self.rpc.drain()
    }

    pub fn drain_entitlements(&mut self) -> Vec<Option<EntitlementSnapshot>> {
        self.entitlements_channel.drain_events()
    }

    pub fn drain_media_updates(&mut self) -> Vec<MediaUpdate> {
        self.media_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

fn read_entitlement_snapshot(
    rx: &watch::Receiver<Option<SessionEntitlements>>,
) -> Option<EntitlementSnapshot> {
    rx.borrow().as_ref().map(|state| EntitlementSnapshot {
        revision: state.revision,
        quota: extract_entitlement_quota(state),
    })
}

async fn run_entitlements_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<Option<EntitlementSnapshot>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx
        .borrow_and_update()
        .as_ref()
        .map(|state| EntitlementSnapshot {
            revision: state.revision,
            quota: extract_entitlement_quota(state),
        });
    if last.is_some() && sender.send_event(last).await.is_err() {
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
                let next = rx.borrow_and_update().as_ref().map(|state| EntitlementSnapshot {
                    revision: state.revision,
                    quota: extract_entitlement_quota(state),
                });
                if next != last {
                    last = next;
                    if sender.send_event(next).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_timeline_stream(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<TimelineEvent, (), ()>,
    token: CancellationToken,
) {
    if sender.send_event(TimelineEvent::Connecting).await.is_err() {
        return;
    }

    let subscription_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.subscribe_x() => result,
    };
    let mut stream = match subscription_result {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender
                .send_event(TimelineEvent::Failed(XFeedError::Service(error)))
                .await;
            return;
        }
    };

    if sender.send_event(TimelineEvent::Subscribed).await.is_err() {
        return;
    }

    let history_limit = Some(MAX_TWEETS as u16);
    let history_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.fetch_x_posts(None, history_limit) => result,
    };
    match history_result {
        Ok(batch) => {
            if sender
                .send_event(TimelineEvent::History(batch))
                .await
                .is_err()
            {
                return;
            }
        }
        Err(error) => {
            let _ = sender
                .send_event(TimelineEvent::Failed(XFeedError::Service(error)))
                .await;
            return;
        }
    }

    let mut published_active = false;
    if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
        return;
    }

    loop {
        let received = tokio::select! {
            biased;
            () = token.cancelled() => return,
            event = stream.recv() => event,
        };
        match received {
            Some(StreamEvent::Item(item)) => {
                if !published_active {
                    published_active = true;
                    if sender.send_event(TimelineEvent::Active).await.is_err() {
                        return;
                    }
                }
                if sender.send_event(TimelineEvent::Event(item)).await.is_err() {
                    return;
                }
            }
            Some(StreamEvent::GapDetected) => {
                let resync_result = tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    result = source.fetch_x_posts(None, history_limit) => result,
                };
                match resync_result {
                    Ok(batch) => {
                        if sender
                            .send_event(TimelineEvent::History(batch))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = sender
                            .send_event(TimelineEvent::Failed(XFeedError::Service(error)))
                            .await;
                        return;
                    }
                }
            }
            Some(StreamEvent::Status(state)) => {
                if !handle_stream_state(state, &sender, &mut published_active).await {
                    return;
                }
            }
            None => {
                let reason = match stream.state() {
                    StreamState::Closed(reason) => reason,
                    _ => StreamCloseReason::Disconnected,
                };
                let _ = sender
                    .send_event(TimelineEvent::Failed(XFeedError::StreamClosed(reason)))
                    .await;
                return;
            }
        }
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<TimelineEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender.send_event(TimelineEvent::Connecting).await.is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(TimelineEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(TimelineEvent::Failed(XFeedError::StreamClosed(reason)))
                .await;
            false
        }
    }
}

async fn run_media_worker(
    media_store: Arc<dyn MediaStore>,
    runtime: Handle,
    mut commands: mpsc::UnboundedReceiver<MediaCommand>,
    sender: ChannelSender<MediaUpdate, (), ()>,
    token: CancellationToken,
) {
    let mut pending: VecDeque<(SmolStr, bool)> = VecDeque::with_capacity(64);
    let mut queued: AHashSet<SmolStr> = AHashSet::with_capacity(64);
    let mut active_tasks: AHashMap<TaskId, SmolStr> = AHashMap::with_capacity(MEDIA_CONCURRENCY);
    let mut active_urls: AHashSet<SmolStr> = AHashSet::with_capacity(MEDIA_CONCURRENCY);
    let mut done: AHashSet<SmolStr> = AHashSet::with_capacity(128);
    let mut failed: AHashSet<SmolStr> = AHashSet::with_capacity(32);
    let mut join_set: JoinSet<(SmolStr, Result<DecodedMediaAsset, XMediaError>)> = JoinSet::new();

    loop {
        while active_tasks.len() < MEDIA_CONCURRENCY {
            let Some((url, bypass_cache)) = pending.pop_front() else {
                break;
            };
            queued.remove(&url);
            if active_urls.contains(&url) {
                continue;
            }
            let task_url = url.clone();
            let store = Arc::clone(&media_store);
            let rt = runtime.clone();
            let child = token.child_token();
            let handle = join_set.spawn(async move {
                let result =
                    fetch_and_decode(store.as_ref(), task_url.as_str(), bypass_cache, &rt, &child)
                        .await;
                (task_url, result)
            });
            active_urls.insert(url.clone());
            active_tasks.insert(handle.id(), url);
        }

        tokio::select! {
            biased;
            () = token.cancelled() => {
                join_set.abort_all();
                return;
            }
            cmd = commands.recv() => {
                let Some(cmd) = cmd else {
                    join_set.abort_all();
                    return;
                };
                match cmd {
                    MediaCommand::Ensure(url) => {
                        if done.contains(&url)
                            || failed.contains(&url)
                            || active_urls.contains(&url)
                            || queued.contains(&url)
                        {
                            continue;
                        }
                        queued.insert(url.clone());
                        pending.push_back((url.clone(), false));
                        if sender.send_event(MediaUpdate::Loading(url)).await.is_err() {
                            join_set.abort_all();
                            return;
                        }
                    }
                    MediaCommand::Retry(url) => {
                        failed.remove(&url);
                        done.remove(&url);
                        if active_urls.contains(&url) {
                            continue;
                        }
                        if queued.remove(&url) {
                            pending.retain(|(existing, _)| existing != &url);
                        }
                        queued.insert(url.clone());
                        pending.push_front((url.clone(), true));
                        if sender.send_event(MediaUpdate::Loading(url)).await.is_err() {
                            join_set.abort_all();
                            return;
                        }
                    }
                }
            }
            finished = join_set.join_next_with_id(), if !join_set.is_empty() => {
                let Some(finished) = finished else {
                    continue;
                };
                match finished {
                    Ok((task_id, (url, result))) => {
                        active_tasks.remove(&task_id);
                        active_urls.remove(&url);
                        match result {
                            Ok(asset) => {
                                done.insert(url.clone());
                                let update = MediaUpdate::Ready {
                                    url,
                                    resource_id: asset.resource_id,
                                    image: asset.image,
                                };
                                if sender.send_event(update).await.is_err() {
                                    join_set.abort_all();
                                    return;
                                }
                            }
                            Err(XMediaError::Cancelled) => {}
                            Err(_) => {
                                failed.insert(url.clone());
                                if sender.send_event(MediaUpdate::Failed(url)).await.is_err() {
                                    join_set.abort_all();
                                    return;
                                }
                            }
                        }
                    }
                    Err(join_error) => {
                        let task_id = join_error.id();
                        if let Some(url) = active_tasks.remove(&task_id) {
                            active_urls.remove(&url);
                            failed.insert(url.clone());
                            let _ = sender.send_event(MediaUpdate::Failed(url)).await;
                        }
                    }
                }
            }
        }
    }
}
