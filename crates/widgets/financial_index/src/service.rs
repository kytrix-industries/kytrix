use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use data_core::{StreamCloseReason, StreamEvent, StreamState};
use kytrix_model::{KytrixDataSource, SessionEntitlements};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui_core::platform::types::Dispatcher;
use widget::prelude::{ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel};

use crate::model::{
    FinancialIndexCatalog, FinancialIndexError, FinancialIndexQuote, FinancialIndexTopic,
    MAX_SELECTED_INDICES, extract_session_limit, prepare_catalog,
};

const QUOTE_EVENT_CAPACITY: usize = 32;
const SESSION_EVENT_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ManifestSlot {
    Reconcile,
    Selector,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManifestPayload {
    pub catalog: FinancialIndexCatalog,
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuoteStreamEvent {
    Connecting,
    Active,
    Failed(FinancialIndexError),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    Session,
    Quotes,
}

pub struct FinancialIndexService {
    source: Arc<dyn KytrixDataSource>,
    rpc: KeyedRpcRunner<ManifestSlot, Result<ManifestPayload, FinancialIndexError>>,
    streams: StreamScope<StreamSlot>,
    quote_channel: WidgetChannel<QuoteStreamEvent, FinancialIndexTopic, FinancialIndexQuote>,
    session_channel: WidgetChannel<Option<u32>, (), ()>,
}

impl FinancialIndexService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            rpc: KeyedRpcRunner::new(runtime.clone(), dispatcher.clone()),
            streams: StreamScope::new(runtime),
            quote_channel: WidgetChannel::new(QUOTE_EVENT_CAPACITY, dispatcher.clone()),
            session_channel: WidgetChannel::new(SESSION_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn current_session_limit(&self) -> Option<u32> {
        let rx = self.source.subscribe_entitlements();
        read_session_limit(&rx)
    }

    pub fn start_session_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::Session) {
            return;
        }
        let epoch = self.session_channel.advance_epoch();
        let sender = self.session_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Session, move |_epoch, token| async move {
                run_session_watch(source, sender, token).await;
            });
    }

    pub fn fetch_manifest(&mut self, slot: ManifestSlot) {
        let source = Arc::clone(&self.source);
        self.rpc.call(slot, move |token| async move {
            let result = tokio::select! {
                biased;
                () = token.cancelled() => return Err(FinancialIndexError::Unavailable),
                result = source.fetch_financial_indices() => result,
            };
            let session_rx = source.subscribe_entitlements();
            let limit = read_session_limit(&session_rx);
            let wire = result.map_err(|err| FinancialIndexError::from_service(err, limit))?;
            let catalog = prepare_catalog(wire)?;
            let fresh_limit = read_session_limit(&session_rx).or(limit);
            Ok(ManifestPayload {
                catalog,
                limit: fresh_limit,
            })
        });
    }

    pub fn cancel_manifest(&mut self, slot: ManifestSlot) {
        self.rpc.cancel_slot(&slot);
    }

    pub fn start_quotes(&mut self, topics: Arc<[FinancialIndexTopic]>) {
        self.stop_quotes();
        if topics.is_empty() || topics.len() > MAX_SELECTED_INDICES {
            return;
        }
        let epoch = self.quote_channel.advance_epoch();
        let sender = self.quote_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Quotes, move |_epoch, token| async move {
                run_quote_stream(source, topics, sender, token).await;
            });
    }

    pub fn stop_quotes(&mut self) {
        self.streams.stop(&StreamSlot::Quotes);
        let _ = self.quote_channel.advance_epoch();
    }

    pub fn stop_all(&mut self) {
        self.rpc.cancel_all();
        self.streams.stop_all();
        let _ = self.quote_channel.advance_epoch();
        let _ = self.session_channel.advance_epoch();
    }

    pub fn drain_manifest_results(
        &mut self,
    ) -> Vec<RpcCompletion<ManifestSlot, Result<ManifestPayload, FinancialIndexError>>> {
        self.rpc.drain()
    }

    pub fn drain_quote_events(&mut self) -> Vec<QuoteStreamEvent> {
        self.quote_channel.drain_events()
    }

    pub fn take_latest_quotes(&self) -> Vec<(FinancialIndexTopic, FinancialIndexQuote)> {
        self.quote_channel.take_latest()
    }

    pub fn drain_session_limits(&mut self) -> Vec<Option<u32>> {
        self.session_channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

fn read_session_limit(rx: &watch::Receiver<Option<SessionEntitlements>>) -> Option<u32> {
    rx.borrow().as_ref().map(extract_session_limit)
}

async fn run_session_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<Option<u32>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx.borrow_and_update().as_ref().map(extract_session_limit);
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
                let next = rx.borrow_and_update().as_ref().map(extract_session_limit);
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

async fn run_quote_stream(
    source: Arc<dyn KytrixDataSource>,
    topics: Arc<[FinancialIndexTopic]>,
    sender: ChannelSender<QuoteStreamEvent, FinancialIndexTopic, FinancialIndexQuote>,
    token: CancellationToken,
) {
    if sender
        .send_event(QuoteStreamEvent::Connecting)
        .await
        .is_err()
    {
        return;
    }

    let session_rx = source.subscribe_entitlements();
    let codes: Vec<SmolStr> = topics
        .iter()
        .map(|topic| topic.as_smol_str().clone())
        .collect();
    let setup = tokio::select! {
        biased;
        () = token.cancelled() => return,
        result = source.subscribe_financial_indices(codes) => result,
    };

    let mut stream = match setup {
        Ok(stream) => stream,
        Err(error) => {
            let limit = read_session_limit(&session_rx);
            let mapped = FinancialIndexError::from_service(error, limit);
            let _ = sender.send_event(QuoteStreamEvent::Failed(mapped)).await;
            return;
        }
    };

    let mut membership = AHashSet::with_capacity(topics.len());
    for topic in topics.iter() {
        membership.insert(topic.clone());
    }
    let mut last_quotes: AHashMap<FinancialIndexTopic, FinancialIndexQuote> =
        AHashMap::with_capacity(topics.len());
    let mut published_active = false;

    if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            event = stream.recv() => {
                match event {
                    None => {
                        let _ = sender
                            .send_event(QuoteStreamEvent::Failed(
                                FinancialIndexError::from_stream_closed(
                                    StreamCloseReason::Disconnected,
                                ),
                            ))
                            .await;
                        return;
                    }
                    Some(StreamEvent::Status(state)) => {
                        if !handle_stream_state(state, &sender, &mut published_active).await {
                            return;
                        }
                    }
                    Some(StreamEvent::GapDetected) => {
                        last_quotes.clear();
                    }
                    Some(StreamEvent::Item(tick)) => {
                        let Some(topic) = FinancialIndexTopic::from_code(tick.code.as_str()) else {
                            continue;
                        };
                        if !membership.contains(&topic) {
                            continue;
                        }
                        let quote = FinancialIndexQuote::from_tick(&tick);
                        match last_quotes.get(&topic) {
                            Some(previous) if previous.timestamp > quote.timestamp => continue,
                            Some(previous) if *previous == quote => continue,
                            _ => {}
                        }
                        last_quotes.insert(topic.clone(), quote);
                        sender.publish_latest(topic, quote);
                    }
                }
            }
        }
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<QuoteStreamEvent, FinancialIndexTopic, FinancialIndexQuote>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(QuoteStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(QuoteStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(QuoteStreamEvent::Failed(
                    FinancialIndexError::from_stream_closed(reason),
                ))
                .await;
            false
        }
    }
}
