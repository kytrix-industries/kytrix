use std::sync::Arc;

use futures::{FutureExt, StreamExt};
use market_participants_connector::{
    catalog::error::CatalogError,
    connector::MarketParticipantsConnector,
    market::{error::MarketError, streams::OrderBookStream},
};
use market_participants_model::{
    asset::AssetId,
    listing::{
        route::{VenueListingKey, VenueRoute},
        rules::ListingPrecision,
    },
    market::{
        book::{ListingOrderBook, ListingOrderBookUpdate, MarketSequence},
        selection::InstrumentSelection,
        units::QuantityUnit,
    },
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use widget::async_bridge::ChannelSender;

use crate::book::{
    ContinuityOutcome, ListingDisplayMeta, QuantityUnitLabel, SyncReconcile, check_live_continuity,
    reconcile_snapshot_and_buffer,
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
    #[error("order book request failed: {detail}")]
    Network { detail: SmolStr, retryable: bool },
    #[error("order book stream disconnected: {detail}")]
    Disconnected { detail: SmolStr },
    #[error("order book snapshot lagged behind live stream")]
    SyncFailed,
    #[error("order book data error: {detail}")]
    Data { detail: SmolStr },
}

impl OrderBookError {
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::MarketUnloaded { .. } | Self::UnsupportedCapability => false,
            Self::Network { retryable, .. } => *retryable,
            Self::Disconnected { .. } | Self::SyncFailed | Self::Data { .. } => true,
        }
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::MarketUnloaded { .. } => "market_unloaded",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::Network { .. } => "network_error",
            Self::Disconnected { .. } => "stream_disconnected",
            Self::SyncFailed => "sync_failed",
            Self::Data { .. } => "data_error",
        }
    }
}

#[derive(Clone, Debug)]
pub enum SyncEvent {
    Synced {
        snapshot: ListingOrderBook,
        buffered: Vec<ListingOrderBookUpdate>,
    },
    Delta(ListingOrderBookUpdate),
    Error(OrderBookError),
}

pub fn resolve_listing_meta(
    connector: &MarketParticipantsConnector,
    selection: &InstrumentSelection,
) -> Result<ListingDisplayMeta, OrderBookError> {
    let route = &selection.listing.route;
    let resolved = connector
        .market()
        .resolve_listing(&selection.listing)
        .map_err(|err| classify_market_error(err, route))?;
    let route_depth = connector
        .market()
        .order_book_depth(route)
        .map_err(|err| classify_market_error(err, route))?;

    let display = connector.catalog().cached_display();
    let resolver = display.resolver();

    let quote_asset = &resolved.rules.common.price.quote_asset;
    let quote_label = resolver
        .asset_code(quote_asset)
        .ok()
        .map(|code| SmolStr::new(code.as_str()))
        .unwrap_or_else(|| fallback_asset_code(quote_asset));

    let amount_unit = match &resolved.rules.common.quantity.unit {
        QuantityUnit::AssetUnits { asset } | QuantityUnit::Notional { asset } => {
            let label = resolver
                .asset_code(asset)
                .ok()
                .map(|code| SmolStr::new(code.as_str()))
                .unwrap_or_else(|| fallback_asset_code(asset));
            QuantityUnitLabel::Asset(label)
        }
        QuantityUnit::Contracts => QuantityUnitLabel::Contracts,
        QuantityUnit::OutcomeTokens { .. } => QuantityUnitLabel::OutcomeTokens,
    };

    Ok(ListingDisplayMeta {
        precision: ListingPrecision::of(&resolved.rules),
        quote_label,
        amount_unit,
        route_depth,
    })
}

fn fallback_asset_code(asset: &AssetId) -> SmolStr {
    format_smolstr!("{asset}")
}

pub fn classify_market_error(error: MarketError, route: &VenueRoute) -> OrderBookError {
    if error.is_venue_not_loaded() {
        return OrderBookError::MarketUnloaded {
            venue: SmolStr::new_static(route.venue.as_str()),
            scope: SmolStr::new(route.scope.as_str()),
        };
    }
    match error {
        MarketError::Catalog(catalog_err) => match catalog_err.as_ref() {
            CatalogError::RouteNotRegistered { route }
            | CatalogError::CatalogNotLoaded { route } => OrderBookError::MarketUnloaded {
                venue: SmolStr::new_static(route.venue.as_str()),
                scope: SmolStr::new(route.scope.as_str()),
            },
            other => OrderBookError::Data {
                detail: format_smolstr!("{other}"),
            },
        },
        MarketError::UnsupportedCapability { .. } => OrderBookError::UnsupportedCapability,
        MarketError::Network(net) => OrderBookError::Network {
            retryable: net.is_retryable(),
            detail: format_smolstr!("{net}"),
        },
        MarketError::Disconnected(reason) => OrderBookError::Disconnected {
            detail: format_smolstr!("{reason}"),
        },
        MarketError::Timeout {
            operation,
            timeout_ms,
        } => OrderBookError::Network {
            detail: format_smolstr!("{operation} timed out after {timeout_ms}ms"),
            retryable: true,
        },
        MarketError::ServiceClosed => OrderBookError::Network {
            detail: SmolStr::new_static("market service closed"),
            retryable: false,
        },
        other => OrderBookError::Data {
            detail: format_smolstr!("{other}"),
        },
    }
}

pub async fn run_order_book_stream(
    connector: Arc<MarketParticipantsConnector>,
    listing: VenueListingKey,
    route_depth: u16,
    cancel: CancellationToken,
    sender: ChannelSender<SyncEvent>,
) {
    let route = listing.route.clone();
    let depth = route_depth.clamp(1, MAX_REQUESTED_DEPTH);

    let subscribe_fut = connector
        .market()
        .market(route.clone())
        .order_book(listing.clone())
        .depth(depth)
        .subscribe();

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

    let mut buffered: Vec<ListingOrderBookUpdate> = Vec::with_capacity(64);

    loop {
        let (snapshot, to_apply, mut synced_seq) = match sync_snapshot_with_stream(
            &connector,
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
                item = stream.next() => item,
            };

            match next_item {
                Some(Ok(update)) => match check_live_continuity(&synced_seq, &update) {
                    ContinuityOutcome::Snapshot | ContinuityOutcome::Contiguous => {
                        synced_seq = update.last_sequence.clone();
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
                Some(Err(err)) => {
                    let _ = sender
                        .send_event(SyncEvent::Error(classify_market_error(err, &route)))
                        .await;
                    return;
                }
                None => {
                    let _ = sender
                        .send_event(SyncEvent::Error(OrderBookError::Disconnected {
                            detail: SmolStr::new_static("stream closed"),
                        }))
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
    connector: &MarketParticipantsConnector,
    route: &VenueRoute,
    listing: &VenueListingKey,
    depth: u16,
    stream: &mut OrderBookStream,
    buffered: &mut Vec<ListingOrderBookUpdate>,
    cancel: &CancellationToken,
) -> Result<
    Option<(
        ListingOrderBook,
        Vec<ListingOrderBookUpdate>,
        MarketSequence,
    )>,
    OrderBookError,
> {
    for _ in 0..MAX_SNAPSHOT_SYNC_ATTEMPTS {
        if cancel.is_cancelled() {
            return Ok(None);
        }

        let fetch_fut = connector
            .market()
            .market(route.clone())
            .order_book(listing.clone())
            .depth(depth)
            .fetch();
        tokio::pin!(fetch_fut);

        let snapshot = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(None),
                res = &mut fetch_fut => {
                    break res.map_err(|err| classify_market_error(err, route))?;
                }
                item = stream.next() => match item {
                    Some(Ok(update)) => push_buffered_update(buffered, update),
                    Some(Err(err)) => return Err(classify_market_error(err, route)),
                    None => {
                        return Err(OrderBookError::Disconnected {
                            detail: SmolStr::new_static("stream closed during snapshot sync"),
                        });
                    }
                },
            }
        };

        for _ in 0..MAX_DRAIN_PER_FETCH {
            let Some(item) = stream.next().now_or_never() else {
                break;
            };
            match item {
                Some(Ok(update)) => push_buffered_update(buffered, update),
                Some(Err(err)) => return Err(classify_market_error(err, route)),
                None => {
                    return Err(OrderBookError::Disconnected {
                        detail: SmolStr::new_static("stream closed during snapshot sync"),
                    });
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
                    .map(|u| u.last_sequence.clone())
                    .unwrap_or_else(|| snapshot.sequence.clone());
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

fn push_buffered_update(
    buffered: &mut Vec<ListingOrderBookUpdate>,
    update: ListingOrderBookUpdate,
) {
    if update.snapshot {
        buffered.clear();
    }
    if buffered.len() < MAX_BUFFERED_UPDATES {
        buffered.push(update);
    }
}
