use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::StreamExt;
use market_participants_connector::{
    catalog::error::CatalogError,
    connector::MarketParticipantsConnector,
    market::{error::MarketError, prediction::PredictionEventsRequest},
    venue::definition::venues_supporting,
};
use market_participants_model::{
    identifier::VenueId,
    listing::route::VenueRoute,
    prediction::{
        PredictionEventRef, PredictionEventsPage, PredictionMarketRef, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionRange, PredictionSeries,
    },
    routing::CapabilityId,
};
use smol_str::format_smolstr;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use widget::async_bridge::ChannelSender;

use crate::{
    book::{
        PredictionBookState, is_missing_order_book_error, missing_order_book, update_timestamp,
    },
    model::{
        PredictionBookError, PredictionMarketError, PredictionMarketSnapshot,
        PredictionOrderBookTarget, select_market_from_event,
    },
};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub const LIVE_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
pub const MAX_BUFFERED_UPDATES: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamSlot {
    Series,
    OrderBook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DialogRpcSlot {
    EventsPage,
}

#[derive(Clone, Debug)]
pub enum SeriesEvent {
    Snapshot(Arc<PredictionMarketSnapshot>),
    LiveUpdate(Arc<PredictionMarketSnapshot>),
    Error(PredictionMarketError),
}

#[derive(Clone, Debug)]
pub enum BookEvent {
    Snapshot {
        book: Arc<PredictionOrderBook>,
        missing: bool,
        live_update: bool,
    },
    Error(PredictionBookError),
}

pub fn supported_event_venues() -> Vec<VenueId> {
    venues_supporting(CapabilityId::PredictionEvents)
}

pub fn supports_order_book(event: &PredictionEventRef) -> bool {
    venues_supporting(CapabilityId::PredictionOrderBook).contains(&event.route.venue)
}

pub fn loaded_event_venues(connector: &MarketParticipantsConnector) -> Vec<VenueId> {
    let supported = supported_event_venues();
    let mut loaded = Vec::with_capacity(supported.len());
    for venue in supported {
        let has_loaded = connector.venues().entries().iter().any(|(route, entry)| {
            route.venue == venue
                && entry
                    .capabilities
                    .iter()
                    .any(|cap| cap.capability == CapabilityId::PredictionEvents)
        });
        if has_loaded && !loaded.contains(&venue) {
            loaded.push(venue);
        }
    }
    loaded
}

pub fn is_route_loaded(connector: &MarketParticipantsConnector, route: &VenueRoute) -> bool {
    connector.venues().scope(route).is_some()
}

pub async fn fetch_events_page(
    connector: Arc<MarketParticipantsConnector>,
    request: PredictionEventsRequest,
    cancel: CancellationToken,
) -> Result<PredictionEventsPage, PredictionMarketError> {
    let fetch = timeout(
        REQUEST_TIMEOUT,
        connector.market().prediction_events(request).fetch(),
    );
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(PredictionMarketError::Disconnected),
        res = fetch => res,
    };
    match result {
        Ok(Ok(page)) => Ok(page),
        Ok(Err(error)) => Err(map_market_error(error)),
        Err(_) => Err(PredictionMarketError::Timeout {
            seconds: REQUEST_TIMEOUT.as_secs(),
        }),
    }
}

pub async fn run_series_stream(
    connector: Arc<MarketParticipantsConnector>,
    event_ref: PredictionEventRef,
    requested_market: Option<PredictionMarketRef>,
    range: PredictionRange,
    revisions: Arc<AtomicU64>,
    cancel: CancellationToken,
    sender: ChannelSender<SeriesEvent>,
) {
    let market_cap = connector.market();
    let event_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = timeout(REQUEST_TIMEOUT, market_cap.prediction_event(event_ref.clone()).fetch()) => res,
    };
    let event = match event_res {
        Ok(Ok(event)) => event,
        Ok(Err(error)) => {
            let _ = sender
                .send_event(SeriesEvent::Error(map_market_error(error)))
                .await;
            return;
        }
        Err(_) => {
            let _ = sender
                .send_event(SeriesEvent::Error(PredictionMarketError::Timeout {
                    seconds: REQUEST_TIMEOUT.as_secs(),
                }))
                .await;
            return;
        }
    };

    let Some(market) = select_market_from_event(&event, requested_market.as_ref()) else {
        let _ = sender
            .send_event(SeriesEvent::Error(PredictionMarketError::NoMarkets))
            .await;
        return;
    };

    let sub_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = timeout(
            REQUEST_TIMEOUT,
            market_cap.subscribe_prediction_series(event.event.clone(), market.legs.clone()),
        ) => res,
    };
    let mut subscription = match sub_res {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            let _ = sender
                .send_event(SeriesEvent::Error(map_market_error(error)))
                .await;
            return;
        }
        Err(_) => {
            let _ = sender
                .send_event(SeriesEvent::Error(PredictionMarketError::Timeout {
                    seconds: REQUEST_TIMEOUT.as_secs(),
                }))
                .await;
            return;
        }
    };

    let mut buffered: VecDeque<Vec<PredictionSeries>> = VecDeque::new();
    let fetch = timeout(
        REQUEST_TIMEOUT,
        market_cap
            .prediction_series(event.event.clone(), market.legs.clone(), range)
            .fetch(),
    );
    tokio::pin!(fetch);

    let history_res = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = &mut fetch => break res,
            item = subscription.next() => match item {
                Some(Ok(series)) => {
                    buffered.push_back(series);
                    if buffered.len() > MAX_BUFFERED_UPDATES {
                        buffered.pop_front();
                    }
                }
                Some(Err(error)) => {
                    let _ = sender.send_event(SeriesEvent::Error(map_market_error(error))).await;
                    return;
                }
                None => {
                    let _ = sender.send_event(SeriesEvent::Error(PredictionMarketError::Disconnected)).await;
                    return;
                }
            },
        }
    };

    let history = match history_res {
        Ok(Ok(series)) => series,
        Ok(Err(error)) => {
            let _ = sender
                .send_event(SeriesEvent::Error(map_market_error(error)))
                .await;
            return;
        }
        Err(_) => {
            let _ = sender
                .send_event(SeriesEvent::Error(PredictionMarketError::Timeout {
                    seconds: REQUEST_TIMEOUT.as_secs(),
                }))
                .await;
            return;
        }
    };

    let mut rev = next_revision(&revisions);
    let mut snapshot = PredictionMarketSnapshot::from_loaded(rev, range, event, market, history);
    for update in buffered {
        rev = next_revision(&revisions);
        snapshot = snapshot.with_live(update, rev);
    }
    if sender
        .send_event(SeriesEvent::Snapshot(Arc::new(snapshot.clone())))
        .await
        .is_err()
    {
        return;
    }

    let mut flush = tokio::time::interval(LIVE_FLUSH_INTERVAL);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    flush.tick().await;
    let mut pending = false;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            _ = flush.tick() => {
                if !pending {
                    continue;
                }
                pending = false;
                if sender
                    .send_event(SeriesEvent::LiveUpdate(Arc::new(snapshot.clone())))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            item = subscription.next() => match item {
                Some(Ok(update)) => {
                    rev = next_revision(&revisions);
                    snapshot = snapshot.with_live(update, rev);
                    pending = true;
                }
                Some(Err(error)) => {
                    let _ = sender.send_event(SeriesEvent::Error(map_market_error(error))).await;
                    return;
                }
                None => {
                    let _ = sender.send_event(SeriesEvent::Error(PredictionMarketError::Disconnected)).await;
                    return;
                }
            },
        }
    }
}

pub async fn run_order_book_stream(
    connector: Arc<MarketParticipantsConnector>,
    target: PredictionOrderBookTarget,
    cancel: CancellationToken,
    sender: ChannelSender<BookEvent>,
) {
    let market_cap = connector.market();
    let sub_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = timeout(
            REQUEST_TIMEOUT,
            market_cap.subscribe_prediction_order_book(
                target.event.clone(),
                target.legs.clone(),
                target.leg.clone(),
            ),
        ) => res,
    };
    let mut subscription = match sub_res {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) if is_missing_order_book_error(&error) => {
            let _ = sender
                .send_event(BookEvent::Snapshot {
                    book: Arc::new(missing_order_book(&target.leg)),
                    missing: true,
                    live_update: false,
                })
                .await;
            return;
        }
        Ok(Err(error)) => {
            let _ = sender
                .send_event(BookEvent::Error(map_book_error(error)))
                .await;
            return;
        }
        Err(_) => {
            let _ = sender
                .send_event(BookEvent::Error(PredictionBookError::Timeout))
                .await;
            return;
        }
    };

    let mut buffered: VecDeque<Vec<PredictionOrderBookUpdate>> = VecDeque::new();
    let fetch = timeout(
        REQUEST_TIMEOUT,
        market_cap.fetch_prediction_order_book(
            target.event.clone(),
            target.legs.clone(),
            target.leg.clone(),
        ),
    );
    tokio::pin!(fetch);

    let fetch_res = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = &mut fetch => break res,
            item = subscription.next() => match item {
                Some(Ok(updates)) => {
                    buffered.push_back(updates);
                    if buffered.len() > MAX_BUFFERED_UPDATES {
                        buffered.pop_front();
                    }
                }
                Some(Err(error)) if is_missing_order_book_error(&error) => {
                    let _ = sender
                        .send_event(BookEvent::Snapshot {
                            book: Arc::new(missing_order_book(&target.leg)),
                            missing: true,
                            live_update: false,
                        })
                        .await;
                    return;
                }
                Some(Err(error)) => {
                    let _ = sender.send_event(BookEvent::Error(map_book_error(error))).await;
                    return;
                }
                None => {
                    let _ = sender.send_event(BookEvent::Error(PredictionBookError::Disconnected)).await;
                    return;
                }
            },
        }
    };

    let (initial_book, mut is_missing) = match fetch_res {
        Ok(Ok(book)) => (book, false),
        Ok(Err(error)) if is_missing_order_book_error(&error) => {
            (missing_order_book(&target.leg), true)
        }
        Ok(Err(error)) => {
            let _ = sender
                .send_event(BookEvent::Error(map_book_error(error)))
                .await;
            return;
        }
        Err(_) => {
            let _ = sender
                .send_event(BookEvent::Error(PredictionBookError::Timeout))
                .await;
            return;
        }
    };

    let page_ts = initial_book.timestamp;
    let mut state = PredictionBookState::from_snapshot(&initial_book);
    for batch in buffered {
        for update in &batch {
            let ts = update_timestamp(update);
            let applies = match update {
                PredictionOrderBookUpdate::Replace { .. } => page_ts == 0 || ts > page_ts,
                PredictionOrderBookUpdate::Levels { .. }
                | PredictionOrderBookUpdate::TickSize { .. }
                | PredictionOrderBookUpdate::LastTrade { .. } => ts >= page_ts,
            };
            if applies && state.apply(update) {
                is_missing = false;
            }
        }
    }

    if sender
        .send_event(BookEvent::Snapshot {
            book: Arc::new(state.snapshot(&target.leg)),
            missing: is_missing,
            live_update: false,
        })
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            item = subscription.next() => match item {
                Some(Ok(updates)) => {
                    let mut accepted = false;
                    for update in &updates {
                        accepted |= state.apply(update);
                    }
                    if !accepted {
                        continue;
                    }
                    is_missing = false;
                    if sender
                        .send_event(BookEvent::Snapshot {
                            book: Arc::new(state.snapshot(&target.leg)),
                            missing: false,
                            live_update: true,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Some(Err(error)) if is_missing_order_book_error(&error) => {
                    let _ = sender
                        .send_event(BookEvent::Snapshot {
                            book: Arc::new(missing_order_book(&target.leg)),
                            missing: true,
                            live_update: false,
                        })
                        .await;
                    return;
                }
                Some(Err(error)) => {
                    if is_missing {
                        return;
                    }
                    let _ = sender.send_event(BookEvent::Error(map_book_error(error))).await;
                    return;
                }
                None => {
                    if is_missing {
                        return;
                    }
                    let _ = sender.send_event(BookEvent::Error(PredictionBookError::Disconnected)).await;
                    return;
                }
            },
        }
    }
}

fn next_revision(revisions: &AtomicU64) -> u64 {
    revisions.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

fn map_market_error(error: MarketError) -> PredictionMarketError {
    if error.is_venue_not_loaded() {
        return PredictionMarketError::MarketUnloaded {
            venues: supported_event_venues(),
        };
    }
    match error {
        MarketError::Catalog(boxed)
            if matches!(
                boxed.as_ref(),
                CatalogError::CatalogNotLoaded { .. } | CatalogError::RouteNotRegistered { .. }
            ) =>
        {
            PredictionMarketError::MarketUnloaded {
                venues: supported_event_venues(),
            }
        }
        MarketError::UnsupportedCapability { .. } => PredictionMarketError::UnsupportedCapability,
        MarketError::Disconnected(_) => PredictionMarketError::Disconnected,
        MarketError::ServiceClosed => PredictionMarketError::ServiceUnavailable,
        MarketError::Timeout { timeout_ms, .. } => PredictionMarketError::Timeout {
            seconds: (timeout_ms / 1_000).max(1),
        },
        MarketError::Network(net) => PredictionMarketError::Network {
            detail: format_smolstr!("{net}"),
            retryable: net.is_retryable(),
        },
        other => PredictionMarketError::Network {
            detail: format_smolstr!("{other}"),
            retryable: true,
        },
    }
}

fn map_book_error(error: MarketError) -> PredictionBookError {
    match error {
        MarketError::Timeout { .. } => PredictionBookError::Timeout,
        MarketError::Disconnected(_) | MarketError::ServiceClosed => {
            PredictionBookError::Disconnected
        }
        other => PredictionBookError::Network {
            detail: format_smolstr!("{other}"),
        },
    }
}
