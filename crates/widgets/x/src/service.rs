use std::{collections::VecDeque, sync::Arc};

use ahash::{AHashMap, AHashSet};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{KytrixAccountSession, KytrixSessionState, XSubscriptionEvent, XTweetBatch},
    x::{XApiError, XMutationOutcome, XProfile, XSelection},
};
use network::transport::{error::TransportError, subscription::SubscriptionStatus};
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::{Id as TaskId, JoinSet},
};
use tokio_util::sync::CancellationToken;
use ui_core::{
    platform::Dispatcher,
    resources::{DecodedImage, ResourceId},
};
use widget::prelude::{ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel};

use crate::{
    media::{DecodedMediaAsset, XMediaDownloader, XMediaError, plausible_media_url},
    model::{SelectionData, XWidgetError, extract_session_limit},
};

const TIMELINE_EVENT_CAPACITY: usize = 256;
const SESSION_EVENT_CAPACITY: usize = 16;
const MEDIA_EVENT_CAPACITY: usize = 256;
const MEDIA_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    SessionState,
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
    Selections(Result<SelectionData, XApiError>),
    SearchUsers {
        query: SmolStr,
        result: Result<Arc<[XProfile]>, XApiError>,
    },
    Added {
        username: SmolStr,
        outcome: XMutationOutcome<XSelection>,
    },
    Deleted {
        x_user_id: SmolStr,
        outcome: XMutationOutcome<()>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionLimitSnapshot {
    pub revision: u64,
    pub limit: Option<u32>,
}

pub enum XStreamEvent {
    Connecting,
    SessionReady(KytrixAccountSession),
    History(XTweetBatch),
    Active,
    Event(XSubscriptionEvent),
    Failed(XWidgetError),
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
    connector: Arc<KytrixServiceConnector>,
    downloader: XMediaDownloader,
    runtime: Handle,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<XRpcSlot, XRpcOutput>,
    timeline_channel: WidgetChannel<XStreamEvent, (), ()>,
    session_channel: WidgetChannel<Option<SessionLimitSnapshot>, (), ()>,
    media_channel: WidgetChannel<MediaUpdate, (), ()>,
    media_tx: Option<mpsc::UnboundedSender<MediaCommand>>,
}

impl XService {
    pub fn new(
        connector: Arc<KytrixServiceConnector>,
        downloader: XMediaDownloader,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            connector,
            downloader,
            runtime: runtime.clone(),
            streams: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            timeline_channel: WidgetChannel::new(TIMELINE_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher.clone()),
            media_channel: WidgetChannel::new(MEDIA_EVENT_CAPACITY, dispatcher),
            media_tx: None,
        }
    }

    pub fn current_session_limit(&self) -> Option<SessionLimitSnapshot> {
        let rx = self.connector.subscribe_session_state();
        read_session_limit(&rx)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::SessionState) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.streams
            .start_or_replace(StreamSlot::SessionState, move |_epoch, token| async move {
                run_session_watch(connector, sender, token).await;
            });
    }

    pub fn ensure_media_worker(&mut self) {
        if self.streams.is_active(&StreamSlot::Media) && self.media_tx.is_some() {
            return;
        }
        let epoch = self.media_channel.advance_epoch();
        let sender = self.media_channel.sender_for_epoch(epoch);
        let (tx, rx) = mpsc::unbounded_channel();
        self.media_tx = Some(tx);
        let downloader = self.downloader.clone();
        let runtime = self.runtime.clone();
        self.streams
            .start_or_replace(StreamSlot::Media, move |_epoch, token| async move {
                run_media_worker(downloader, runtime, rx, sender, token).await;
            });
    }

    pub fn request_media(&mut self, url: SmolStr) {
        if !plausible_media_url(url.as_str()) {
            return;
        }
        self.ensure_media_worker();
        if let Some(tx) = self.media_tx.as_ref() {
            let _ = tx.send(MediaCommand::Ensure(url));
        }
    }

    pub fn retry_media(&mut self, url: SmolStr) {
        if !plausible_media_url(url.as_str()) {
            return;
        }
        self.ensure_media_worker();
        if let Some(tx) = self.media_tx.as_ref() {
            let _ = tx.send(MediaCommand::Retry(url));
        }
    }

    pub fn start_timeline(&mut self, account_id: SmolStr) {
        self.stop_timeline();
        self.ensure_media_worker();
        let epoch = self.timeline_channel.advance_epoch();
        let sender = self.timeline_channel.sender_for_epoch(epoch);
        let connector = Arc::clone(&self.connector);
        self.streams
            .start_or_replace(StreamSlot::Timeline, move |_epoch, token| async move {
                run_timeline_stream(connector, account_id, sender, token).await;
            });
    }

    pub fn stop_timeline(&mut self) {
        self.streams.stop(&StreamSlot::Timeline);
        let _ = self.timeline_channel.advance_epoch();
    }

    pub fn fetch_selections(&mut self, session: KytrixAccountSession) {
        self.rpc
            .call(XRpcSlot::FetchSelections, move |token| async move {
                let response = tokio::select! {
                    biased;
                    () = token.cancelled() => return XRpcOutput::Selections(Err(XApiError::Closed)),
                    result = session.fetch_x_selections() => result,
                };
                XRpcOutput::Selections(response.map(SelectionData::from_response))
            });
    }

    pub fn search_users(&mut self, session: KytrixAccountSession, query: SmolStr) {
        self.rpc
            .call(XRpcSlot::SearchUsers, move |token| async move {
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(XApiError::Closed),
                    result = session.search_x_users(&query) => result.map(Arc::from),
                };
                XRpcOutput::SearchUsers { query, result }
            });
    }

    pub fn add_selection(&mut self, session: KytrixAccountSession, username: SmolStr) {
        self.rpc
            .call(XRpcSlot::MutateSelection, move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => XMutationOutcome::Rejected(XApiError::Closed),
                    outcome = session.add_x_selection(&username) => outcome,
                };
                XRpcOutput::Added { username, outcome }
            });
    }

    pub fn delete_selection(&mut self, session: KytrixAccountSession, x_user_id: SmolStr) {
        self.rpc
            .call(XRpcSlot::MutateSelection, move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => XMutationOutcome::Rejected(XApiError::Closed),
                    outcome = session.delete_x_selection(&x_user_id) => outcome,
                };
                XRpcOutput::Deleted { x_user_id, outcome }
            });
    }

    pub fn stop_all(&mut self) {
        self.rpc.cancel_all();
        self.streams.stop_all();
        self.media_tx = None;
        let _ = self.timeline_channel.advance_epoch();
        let _ = self.session_channel.advance_epoch();
        let _ = self.media_channel.advance_epoch();
    }

    pub fn drain_stream_events(&mut self) -> Vec<XStreamEvent> {
        self.timeline_channel.drain_events()
    }

    pub fn drain_rpc_results(&mut self) -> Vec<RpcCompletion<XRpcSlot, XRpcOutput>> {
        self.rpc.drain()
    }

    pub fn drain_session_limits(&mut self) -> Vec<Option<SessionLimitSnapshot>> {
        self.session_channel.drain_events()
    }

    pub fn drain_media_updates(&mut self) -> Vec<MediaUpdate> {
        self.media_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

fn read_session_limit(
    rx: &watch::Receiver<Option<KytrixSessionState>>,
) -> Option<SessionLimitSnapshot> {
    rx.borrow().as_ref().map(|state| SessionLimitSnapshot {
        revision: state.entitlement_revision,
        limit: extract_session_limit(state),
    })
}

async fn run_session_watch(
    connector: Arc<KytrixServiceConnector>,
    sender: ChannelSender<Option<SessionLimitSnapshot>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = connector.subscribe_session_state();
    let mut last = rx
        .borrow_and_update()
        .as_ref()
        .map(|state| SessionLimitSnapshot {
            revision: state.entitlement_revision,
            limit: extract_session_limit(state),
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
                let next = rx.borrow_and_update().as_ref().map(|state| SessionLimitSnapshot {
                    revision: state.entitlement_revision,
                    limit: extract_session_limit(state),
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
    connector: Arc<KytrixServiceConnector>,
    account_id: SmolStr,
    sender: ChannelSender<XStreamEvent, (), ()>,
    token: CancellationToken,
) {
    if sender.send_event(XStreamEvent::Connecting).await.is_err() {
        return;
    }

    let session_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = connector.acquire_account_session(&account_id) => result,
    };
    let session = match session_result {
        Ok(session) => session,
        Err(error) => {
            let _ = sender
                .send_event(XStreamEvent::Failed(XWidgetError::from_service(error)))
                .await;
            return;
        }
    };

    if session.profile().account_id() != account_id.as_str() {
        let _ = sender
            .send_event(XStreamEvent::Failed(XWidgetError::Api(
                XApiError::AccountChanged,
            )))
            .await;
        return;
    }

    if sender
        .send_event(XStreamEvent::SessionReady(session.clone()))
        .await
        .is_err()
    {
        return;
    }

    let subscription_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = session.subscribe_x() => result,
    };
    let mut subscription = match subscription_result {
        Ok(subscription) => subscription,
        Err(error) => {
            let _ = sender
                .send_event(XStreamEvent::Failed(XWidgetError::from_service(error)))
                .await;
            return;
        }
    };

    let mut status_rx = subscription.observe_status();

    let history_result = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = session.fetch_x_tweets() => result,
    };
    match history_result {
        Ok(batch) => {
            if sender
                .send_event(XStreamEvent::History(batch))
                .await
                .is_err()
            {
                return;
            }
        }
        Err(error) => {
            let _ = sender
                .send_event(XStreamEvent::Failed(XWidgetError::from_api(error)))
                .await;
            return;
        }
    }

    let mut published_active = false;
    let initial_status = status_rx.borrow_and_update().clone();
    if !handle_subscription_status(initial_status, &sender, &mut published_active).await {
        return;
    }

    loop {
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
            event = subscription.recv() => {
                let event = match event {
                    Ok(event) => event,
                    Err(error) => {
                        let _ = sender
                            .send_event(XStreamEvent::Failed(XWidgetError::Transport(error)))
                            .await;
                        return;
                    }
                };
                if sender.send_event(XStreamEvent::Event(event)).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn handle_subscription_status(
    status: SubscriptionStatus,
    sender: &ChannelSender<XStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match status {
        SubscriptionStatus::Connecting | SubscriptionStatus::Reconnecting => {
            if *published_active {
                *published_active = false;
                return sender.send_event(XStreamEvent::Connecting).await.is_ok();
            }
            true
        }
        SubscriptionStatus::Active => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(XStreamEvent::Active).await.is_ok();
            }
            true
        }
        SubscriptionStatus::Closing => true,
        SubscriptionStatus::Closed => {
            let _ = sender
                .send_event(XStreamEvent::Failed(XWidgetError::Transport(
                    TransportError::Closed,
                )))
                .await;
            false
        }
        SubscriptionStatus::Failed(error) => {
            let _ = sender
                .send_event(XStreamEvent::Failed(XWidgetError::Transport(error)))
                .await;
            false
        }
    }
}

async fn run_media_worker(
    downloader: XMediaDownloader,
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
            let dl = downloader.clone();
            let rt = runtime.clone();
            let child = token.child_token();
            let handle = join_set.spawn(async move {
                let result = dl
                    .fetch_and_decode(task_url.as_str(), bypass_cache, &rt, &child)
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
