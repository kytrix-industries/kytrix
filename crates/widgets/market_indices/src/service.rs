use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use data_core::stream::{StreamCloseReason, StreamEvent, StreamState};
use kytrix_model::{ports::KytrixDataSource, session::SessionEntitlements};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::model::{
    MAX_SELECTED_INDICES, MarketIndexQuote, MarketIndexTopic, MarketIndicesCatalog,
    MarketIndicesError, extract_session_limit, prepare_catalog,
};

const CATALOG_EVENT_CAPACITY: usize = 16;
const QUOTE_EVENT_CAPACITY: usize = 32;
const SESSION_EVENT_CAPACITY: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogStreamEvent {
    Connecting,
    Active,
    Catalog {
        catalog: MarketIndicesCatalog,
        limit: Option<u32>,
    },
    Failed(MarketIndicesError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuoteStreamEvent {
    Connecting,
    Active,
    Failed(MarketIndicesError),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum StreamSlot {
    Session,
    Catalog,
    Quotes,
}

pub struct MarketIndicesService {
    source: Arc<dyn KytrixDataSource>,
    streams: StreamScope<StreamSlot>,
    catalog_channel: WidgetChannel<CatalogStreamEvent, (), ()>,
    quote_channel: WidgetChannel<QuoteStreamEvent, MarketIndexTopic, MarketIndexQuote>,
    session_channel: WidgetChannel<Option<u32>, (), ()>,
}

impl MarketIndicesService {
    pub fn new(source: Arc<dyn KytrixDataSource>, runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            source,
            streams: StreamScope::new(runtime),
            catalog_channel: WidgetChannel::new(CATALOG_EVENT_CAPACITY, dispatcher.clone()),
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

    pub fn start_catalog(&mut self) {
        self.stop_catalog();
        let epoch = self.catalog_channel.advance_epoch();
        let sender = self.catalog_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Catalog, move |_epoch, token| async move {
                run_catalog_stream(source, sender, token).await;
            });
    }

    pub fn stop_catalog(&mut self) {
        self.streams.stop(&StreamSlot::Catalog);
        let _ = self.catalog_channel.advance_epoch();
    }

    pub fn is_catalog_active(&mut self) -> bool {
        self.streams.is_active(&StreamSlot::Catalog)
    }

    pub fn start_quotes(&mut self, topics: Arc<[MarketIndexTopic]>) {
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

    pub fn is_quotes_active(&mut self) -> bool {
        self.streams.is_active(&StreamSlot::Quotes)
    }

    pub fn stop_all(&mut self) {
        self.streams.stop_all();
        let _ = self.catalog_channel.advance_epoch();
        let _ = self.quote_channel.advance_epoch();
        let _ = self.session_channel.advance_epoch();
    }

    pub fn drain_catalog_events(&mut self) -> Vec<CatalogStreamEvent> {
        self.catalog_channel.drain_events()
    }

    pub fn drain_quote_events(&mut self) -> Vec<QuoteStreamEvent> {
        self.quote_channel.drain_events()
    }

    pub fn take_latest_quotes(&self) -> Vec<(MarketIndexTopic, MarketIndexQuote)> {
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

async fn run_catalog_stream(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<CatalogStreamEvent, (), ()>,
    token: CancellationToken,
) {
    loop {
        if sender
            .send_event(CatalogStreamEvent::Connecting)
            .await
            .is_err()
        {
            return;
        }

        let session_rx = source.subscribe_entitlements();
        let setup = tokio::select! {
            biased;
            () = token.cancelled() => return,
            result = source.subscribe_market_indices_catalog() => result,
        };

        let mut stream = match setup {
            Ok(stream) => stream,
            Err(error) => {
                let limit = read_session_limit(&session_rx);
                let _ = sender
                    .send_event(CatalogStreamEvent::Failed(
                        MarketIndicesError::from_service(error, limit),
                    ))
                    .await;
                return;
            }
        };

        let mut published_active = false;
        if !handle_catalog_stream_state(stream.state(), &sender, &mut published_active).await {
            return;
        }

        loop {
            tokio::select! {
                biased;
                () = token.cancelled() => return,
                event = stream.recv() => {
                    match event {
                        None => {
                            let reason = match stream.state() {
                                StreamState::Closed(reason) => reason,
                                _ => StreamCloseReason::Disconnected,
                            };
                            let _ = sender
                                .send_event(CatalogStreamEvent::Failed(
                                    MarketIndicesError::from_stream_closed(reason),
                                ))
                                .await;
                            return;
                        }
                        Some(StreamEvent::Status(state)) => {
                            if !handle_catalog_stream_state(
                                state,
                                &sender,
                                &mut published_active,
                            )
                            .await
                            {
                                return;
                            }
                        }
                        Some(StreamEvent::GapDetected) => {
                            break;
                        }
                        Some(StreamEvent::Item(wire)) => {
                            match prepare_catalog(wire) {
                                Ok(catalog) => {
                                    let limit = read_session_limit(&session_rx);
                                    if sender
                                        .send_event(CatalogStreamEvent::Catalog { catalog, limit })
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Err(err) => {
                                    let _ = sender
                                        .send_event(CatalogStreamEvent::Failed(
                                            MarketIndicesError::Data(err),
                                        ))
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
}

async fn handle_catalog_stream_state(
    state: StreamState,
    sender: &ChannelSender<CatalogStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(CatalogStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(CatalogStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(CatalogStreamEvent::Failed(
                    MarketIndicesError::from_stream_closed(reason),
                ))
                .await;
            false
        }
    }
}

async fn run_quote_stream(
    source: Arc<dyn KytrixDataSource>,
    topics: Arc<[MarketIndexTopic]>,
    sender: ChannelSender<QuoteStreamEvent, MarketIndexTopic, MarketIndexQuote>,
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
        result = source.subscribe_market_indices(codes) => result,
    };

    let mut stream = match setup {
        Ok(stream) => stream,
        Err(error) => {
            let limit = read_session_limit(&session_rx);
            let mapped = MarketIndicesError::from_service(error, limit);
            let _ = sender.send_event(QuoteStreamEvent::Failed(mapped)).await;
            return;
        }
    };

    let mut membership = AHashSet::with_capacity(topics.len());
    for topic in topics.iter() {
        membership.insert(topic.clone());
    }
    let mut last_quotes: AHashMap<MarketIndexTopic, MarketIndexQuote> =
        AHashMap::with_capacity(topics.len());
    let mut published_active = false;

    if !handle_quote_stream_state(stream.state(), &sender, &mut published_active).await {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            event = stream.recv() => {
                match event {
                    None => {
                        let reason = match stream.state() {
                            StreamState::Closed(reason) => reason,
                            _ => StreamCloseReason::Disconnected,
                        };
                        let _ = sender
                            .send_event(QuoteStreamEvent::Failed(
                                MarketIndicesError::from_stream_closed(reason),
                            ))
                            .await;
                        return;
                    }
                    Some(StreamEvent::Status(state)) => {
                        if !handle_quote_stream_state(state, &sender, &mut published_active).await {
                            return;
                        }
                    }
                    Some(StreamEvent::GapDetected) => {
                        last_quotes.clear();
                    }
                    Some(StreamEvent::Item(tick)) => {
                        let Some(topic) = MarketIndexTopic::from_code(tick.code.as_str()) else {
                            continue;
                        };
                        if !membership.contains(&topic) {
                            continue;
                        }
                        let Some(quote) = MarketIndexQuote::from_wire(&tick) else {
                            continue;
                        };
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

async fn handle_quote_stream_state(
    state: StreamState,
    sender: &ChannelSender<QuoteStreamEvent, MarketIndexTopic, MarketIndexQuote>,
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
                    MarketIndicesError::from_stream_closed(reason),
                ))
                .await;
            false
        }
    }
}
