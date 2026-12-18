use std::sync::Arc;

use data_core::{
    error::LocalizedError as _,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
};
use futures::FutureExt;
use market_model::{
    error::MarketError,
    instrument::{InstrumentSelection, ListingKey, QuantityKind},
    market::{OrderBookSnapshot, OrderBookUpdate},
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueRoute},
};
use smol_str::SmolStr;
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use widget::async_bridge::ChannelSender;

use crate::book::{
    ContinuityOutcome, ListingDisplayMeta, ListingPrecision, QuantityUnitLabel, SyncReconcile,
    check_live_continuity, reconcile_snapshot_and_buffer,
};

const MAX_SNAPSHOT_SYNC_ATTEMPTS: usize = 3;
const MAX_BUFFERED_UPDATES: usize = 2_048;
const MAX_DRAIN_PER_FETCH: usize = 256;
const MAX_REQUESTED_DEPTH: u16 = 5_000;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum OrderBookError {
    #[error("market participant is not loaded")]
    MarketUnloaded { venue: SmolStr, scope: SmolStr },
    #[error("order book is not supported on this route")]
    UnsupportedCapability,
    #[error("{0}")]
    Market(MarketError),
    #[error("order book stream disconnected")]
    StreamClosed(StreamCloseReason),
    #[error("order book snapshot lagged behind live stream")]
    SyncFailed,
}

impl OrderBookError {
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::MarketUnloaded { .. } | Self::UnsupportedCapability => false,
            Self::Market(err) => match err {
                MarketError::Network { retryable, .. } => *retryable,
                MarketError::VenueNotLoaded(_)
                | MarketError::CredentialsRequired(_)
                | MarketError::UnsupportedCapability { .. }
                | MarketError::ServiceClosed => false,
                MarketError::ListingNotFound(_)
                | MarketError::NoOrderBook
                | MarketError::RateLimited
                | MarketError::Timeout
                | MarketError::Protocol { .. }
                | MarketError::InvalidRequest { .. }
                | MarketError::Cancelled => true,
            },
            Self::StreamClosed(_) | Self::SyncFailed => true,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::MarketUnloaded { .. } => "market_unloaded",
            Self::UnsupportedCapability => "error.market.unsupported_capability",
            Self::Market(err) => err.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
            Self::SyncFailed => "sync_failed",
        }
    }
}

#[derive(Clone, Debug)]
pub enum SyncEvent {
    Synced {
        snapshot: OrderBookSnapshot,
        buffered: Vec<OrderBookUpdate>,
    },
    Delta(OrderBookUpdate),
    Error(OrderBookError),
}

pub fn resolve_listing_meta(
    catalog: &dyn CatalogReader,
    selection: &InstrumentSelection,
) -> Result<ListingDisplayMeta, OrderBookError> {
    let route = &selection.listing.route;
    let snapshot = catalog.snapshot();
    if snapshot.scope(route).is_none() {
        return Err(OrderBookError::MarketUnloaded {
            venue: SmolStr::new_static(route.venue.as_str()),
            scope: SmolStr::new(route.scope.as_str()),
        });
    }
    let info = snapshot.get(&selection.listing).ok_or_else(|| {
        classify_market_error(
            MarketError::ListingNotFound(selection.listing.clone()),
            route,
        )
    })?;
    if !info.capabilities.contains(CapabilityId::OrderBook) {
        return Err(OrderBookError::UnsupportedCapability);
    }
    let route_depth = catalog
        .order_book_depth(route)
        .map_err(|err| classify_market_error(err, route))?;

    let amount_unit = match info.quantity_kind {
        QuantityKind::BaseUnits => QuantityUnitLabel::Asset(SmolStr::new(info.base())),
        QuantityKind::QuoteNotional => QuantityUnitLabel::Asset(SmolStr::new(info.quote())),
        QuantityKind::Contracts => QuantityUnitLabel::Contracts,
        QuantityKind::OutcomeShares => QuantityUnitLabel::OutcomeTokens,
    };

    Ok(ListingDisplayMeta {
        venue: route.venue,
        precision: ListingPrecision {
            price_tick: info.price_tick,
            quantity_tick: info.qty_step,
        },
        quote_label: SmolStr::new(info.quote()),
        amount_unit,
        route_depth,
    })
}

pub fn classify_market_error(error: MarketError, route: &VenueRoute) -> OrderBookError {
    match error {
        MarketError::VenueNotLoaded(_) => OrderBookError::MarketUnloaded {
            venue: SmolStr::new_static(route.venue.as_str()),
            scope: SmolStr::new(route.scope.as_str()),
        },
        MarketError::UnsupportedCapability { .. } => OrderBookError::UnsupportedCapability,
        other => OrderBookError::Market(other),
    }
}

pub async fn run_order_book_stream(
    source: Arc<dyn MarketDataSource>,
    listing: ListingKey,
    route_depth: u16,
    cancel: CancellationToken,
    sender: ChannelSender<SyncEvent>,
) {
    let route = listing.route.clone();
    let depth = route_depth.clamp(1, MAX_REQUESTED_DEPTH);

    let subscribe_fut = source.subscribe_order_book(listing.clone(), depth);

    let mut stream = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = subscribe_fut => match res {
            Ok(stream) => stream,
            Err(err) => {
                let _ = sender
                    .send_event(SyncEvent::Error(classify_market_error(err, &route)))
                    .await;
                return;
            }
        },
    };

    let mut buffered: Vec<OrderBookUpdate> = Vec::with_capacity(64);

    loop {
        let (snapshot, to_apply, mut synced_seq) = match sync_snapshot_with_stream(
            source.as_ref(),
            &route,
            &listing,
            depth,
            &mut stream,
            &mut buffered,
            &cancel,
        )
        .await
        {
            Ok(Some(synced)) => synced,
            Ok(None) => return,
            Err(err) => {
                let _ = sender.send_event(SyncEvent::Error(err)).await;
                return;
            }
        };

        if sender
            .send_event(SyncEvent::Synced {
                snapshot,
                buffered: to_apply,
            })
            .await
            .is_err()
        {
            return;
        }

        let need_resync = loop {
            let next_item = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                item = stream.recv() => item,
            };

            match next_item {
                Some(StreamEvent::Item(update)) => match check_live_continuity(synced_seq, &update)
                {
                    ContinuityOutcome::Snapshot | ContinuityOutcome::Contiguous => {
                        synced_seq = update.last_sequence;
                        if sender.send_event(SyncEvent::Delta(update)).await.is_err() {
                            return;
                        }
                    }
                    ContinuityOutcome::Stale => {}
                    ContinuityOutcome::GapDetected => {
                        buffered.clear();
                        buffered.push(update);
                        break true;
                    }
                },
                Some(StreamEvent::GapDetected) => {
                    buffered.clear();
                    break true;
                }
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    let _ = sender
                        .send_event(SyncEvent::Error(OrderBookError::StreamClosed(reason)))
                        .await;
                    return;
                }
                Some(StreamEvent::Status(_)) => {}
                None => {
                    let _ = sender
                        .send_event(SyncEvent::Error(OrderBookError::StreamClosed(
                            StreamCloseReason::Disconnected,
                        )))
                        .await;
                    return;
                }
            }
        };

        if !need_resync {
            return;
        }
    }
}

async fn sync_snapshot_with_stream(
    source: &dyn MarketDataSource,
    route: &VenueRoute,
    listing: &ListingKey,
    depth: u16,
    stream: &mut DataStream<OrderBookUpdate>,
    buffered: &mut Vec<OrderBookUpdate>,
    cancel: &CancellationToken,
) -> Result<Option<(OrderBookSnapshot, Vec<OrderBookUpdate>, u64)>, OrderBookError> {
    for _ in 0..MAX_SNAPSHOT_SYNC_ATTEMPTS {
        if cancel.is_cancelled() {
            return Ok(None);
        }

        let fetch_fut = source.order_book(listing.clone(), depth);
        tokio::pin!(fetch_fut);

        let snapshot = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(None),
                res = &mut fetch_fut => {
                    break res.map_err(|err| classify_market_error(err, route))?;
                }
                item = stream.recv() => match item {
                    Some(StreamEvent::Item(update)) => push_buffered_update(buffered, update),
                    Some(StreamEvent::GapDetected) => buffered.clear(),
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        return Err(OrderBookError::StreamClosed(reason));
                    }
                    Some(StreamEvent::Status(_)) => {}
                    None => {
                        return Err(OrderBookError::StreamClosed(
                            StreamCloseReason::Disconnected,
                        ));
                    }
                },
            }
        };

        for _ in 0..MAX_DRAIN_PER_FETCH {
            let Some(item) = stream.recv().now_or_never() else {
                break;
            };
            match item {
                Some(StreamEvent::Item(update)) => push_buffered_update(buffered, update),
                Some(StreamEvent::GapDetected) => buffered.clear(),
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    return Err(OrderBookError::StreamClosed(reason));
                }
                Some(StreamEvent::Status(_)) => {}
                None => {
                    return Err(OrderBookError::StreamClosed(
                        StreamCloseReason::Disconnected,
                    ));
                }
            }
        }

        match reconcile_snapshot_and_buffer(snapshot, buffered) {
            SyncReconcile::Synced {
                snapshot,
                buffered: to_apply,
            } => {
                let final_seq = to_apply
                    .last()
                    .map(|u| u.last_sequence)
                    .unwrap_or(snapshot.sequence);
                buffered.clear();
                return Ok(Some((snapshot, to_apply, final_seq)));
            }
            SyncReconcile::SnapshotBehind => {}
            SyncReconcile::BufferGap => {
                buffered.clear();
            }
        }
    }

    Err(OrderBookError::SyncFailed)
}

fn push_buffered_update(buffered: &mut Vec<OrderBookUpdate>, update: OrderBookUpdate) {
    if update.is_snapshot {
        buffered.clear();
    }
    if buffered.len() < MAX_BUFFERED_UPDATES {
        buffered.push(update);
    }
}
