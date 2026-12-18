use std::sync::Arc;

use data_core::{
    error::LocalizedError as _,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
};
use futures::FutureExt;
use i18n::t;
use market_model::{
    error::MarketError,
    instrument::{InstrumentSelection, ListingKey},
    market::MarketTrade,
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use widget::{
    async_bridge::{ChannelSender, StreamScope},
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

use crate::engine::{ListingDisplayMeta, is_valid_trade};

pub const INITIAL_HISTORY_LIMIT: usize = 500;
const MAX_BUFFERED_DURING_FETCH: usize = 2_048;
const MAX_LIVE_BATCH: usize = 256;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum MarketTradesError {
    #[error("market participant is not loaded")]
    MarketUnloaded { venue: SmolStr, scope: SmolStr },
    #[error("market trades are not supported on this route")]
    UnsupportedCapability,
    #[error("{0}")]
    Market(MarketError),
    #[error("market trades stream closed")]
    StreamClosed(StreamCloseReason),
}

impl MarketTradesError {
    pub const fn is_market_unloaded(&self) -> bool {
        matches!(
            self,
            Self::MarketUnloaded { .. } | Self::Market(MarketError::VenueNotLoaded(_))
        )
    }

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
            Self::StreamClosed(_) => true,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::MarketUnloaded { .. } => "market_unloaded",
            Self::UnsupportedCapability => "error.market.unsupported_capability",
            Self::Market(error) => error.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
            Self::MarketUnloaded { venue, scope } => t!(
                tr,
                "error.market_participants.venue_not_loaded",
                venue = venue,
                scope = scope
            ),
            Self::UnsupportedCapability => lang.text("error.market.unsupported_capability"),
            Self::Market(error) => {
                let key = error.i18n_key();
                match error {
                    MarketError::VenueNotLoaded(_) => {
                        lang.text("instrument_selector.market_not_loaded")
                    }
                    MarketError::CredentialsRequired(venue) => {
                        let market = lang.text(venue.display_name_key());
                        tr.format(key, &[("market", &market)])
                    }
                    MarketError::UnsupportedCapability { route, capability } => {
                        let route_s =
                            format_smolstr!("{}:{}", route.venue.as_str(), route.scope.as_str());
                        let cap_s = format_smolstr!("{capability:?}");
                        tr.format(key, &[("capability", &cap_s), ("route", &route_s)])
                    }
                    MarketError::Network { reason, .. } => tr.format(key, &[("cause", reason)]),
                    MarketError::Protocol { reason } => tr.format(key, &[("operation", reason)]),
                    MarketError::ListingNotFound(_)
                    | MarketError::NoOrderBook
                    | MarketError::RateLimited
                    | MarketError::Timeout
                    | MarketError::InvalidRequest { .. }
                    | MarketError::Cancelled
                    | MarketError::ServiceClosed => lang.text(key),
                }
            }
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
        .retry_enabled(self.is_retryable())
    }
}

pub fn classify_market_error(error: MarketError, route: &VenueRoute) -> MarketTradesError {
    match error {
        MarketError::VenueNotLoaded(_) => MarketTradesError::MarketUnloaded {
            venue: SmolStr::new_static(route.venue.as_str()),
            scope: SmolStr::new(route.scope.as_str()),
        },
        MarketError::UnsupportedCapability { .. } => MarketTradesError::UnsupportedCapability,
        other => MarketTradesError::Market(other),
    }
}

pub fn resolve_listing_meta(
    catalog: &dyn CatalogReader,
    selection: &InstrumentSelection,
) -> Result<ListingDisplayMeta, MarketTradesError> {
    let route = &selection.listing.route;
    let snapshot = catalog.snapshot();
    if snapshot.scope(route).is_none() {
        return Err(MarketTradesError::MarketUnloaded {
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
    if !info.capabilities.contains(CapabilityId::MarketTrade) {
        return Err(MarketTradesError::UnsupportedCapability);
    }
    Ok(ListingDisplayMeta::from_listing(info))
}

#[derive(Clone, Debug)]
pub enum TradeStreamEvent {
    LoadingHistory,
    HistoryLoaded {
        history: Vec<MarketTrade>,
        buffered: Vec<MarketTrade>,
    },
    LiveBatch(Vec<MarketTrade>),
    Failed(MarketTradesError),
}

enum FetchOutcome {
    Loaded {
        history: Vec<MarketTrade>,
        buffered: Vec<MarketTrade>,
        stream_ended: bool,
    },
    Cancelled,
    Failed(MarketTradesError),
}

enum DrainStop {
    None,
    GapDetected,
    StreamEnded,
    Failed(MarketTradesError),
}

pub fn spawn_trade_stream(
    scope: &mut StreamScope<()>,
    source: Arc<dyn MarketDataSource>,
    selection: InstrumentSelection,
    sender: ChannelSender<TradeStreamEvent>,
) {
    let listing = selection.listing;
    scope.start_or_replace((), move |_epoch, cancel| {
        run_trade_stream(source, listing, cancel, sender)
    });
}

async fn run_trade_stream(
    source: Arc<dyn MarketDataSource>,
    listing: ListingKey,
    cancel: CancellationToken,
    sender: ChannelSender<TradeStreamEvent>,
) {
    let route = listing.route.clone();
    let subscribed = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = source.subscribe_trades(listing.clone()) => res,
    };
    let mut trade_stream = match subscribed {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender
                .send_event(TradeStreamEvent::Failed(classify_market_error(
                    error, &route,
                )))
                .await;
            return;
        }
    };

    if sender
        .send_event(TradeStreamEvent::LoadingHistory)
        .await
        .is_err()
    {
        return;
    }

    match fetch_history_with_buffer(
        source.as_ref(),
        &route,
        &listing,
        &mut trade_stream,
        &cancel,
    )
    .await
    {
        FetchOutcome::Loaded {
            history,
            buffered,
            stream_ended,
        } => {
            if sender
                .send_event(TradeStreamEvent::HistoryLoaded { history, buffered })
                .await
                .is_err()
            {
                return;
            }
            if stream_ended {
                return;
            }
        }
        FetchOutcome::Cancelled => return,
        FetchOutcome::Failed(error) => {
            let _ = sender.send_event(TradeStreamEvent::Failed(error)).await;
            return;
        }
    }

    loop {
        let first = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            next = trade_stream.recv() => next,
        };

        let mut batch = Vec::new();
        let mut stop = handle_stream_item(first, &mut batch);

        if matches!(stop, DrainStop::None) {
            while batch.len() < MAX_LIVE_BATCH {
                let Some(next) = trade_stream.recv().now_or_never() else {
                    break;
                };
                stop = handle_stream_item(next, &mut batch);
                if !matches!(stop, DrainStop::None) {
                    break;
                }
            }
        }

        if !batch.is_empty()
            && sender
                .send_event(TradeStreamEvent::LiveBatch(batch))
                .await
                .is_err()
        {
            return;
        }

        match stop {
            DrainStop::None => {}
            DrainStop::GapDetected => {
                match fetch_history_with_buffer(
                    source.as_ref(),
                    &route,
                    &listing,
                    &mut trade_stream,
                    &cancel,
                )
                .await
                {
                    FetchOutcome::Loaded {
                        history,
                        buffered,
                        stream_ended,
                    } => {
                        if sender
                            .send_event(TradeStreamEvent::HistoryLoaded { history, buffered })
                            .await
                            .is_err()
                        {
                            return;
                        }
                        if stream_ended {
                            return;
                        }
                    }
                    FetchOutcome::Cancelled => return,
                    FetchOutcome::Failed(error) => {
                        let _ = sender.send_event(TradeStreamEvent::Failed(error)).await;
                        return;
                    }
                }
            }
            DrainStop::StreamEnded => return,
            DrainStop::Failed(error) => {
                let _ = sender.send_event(TradeStreamEvent::Failed(error)).await;
                return;
            }
        }
    }
}

async fn fetch_history_with_buffer(
    source: &dyn MarketDataSource,
    route: &VenueRoute,
    listing: &ListingKey,
    trade_stream: &mut DataStream<MarketTrade>,
    cancel: &CancellationToken,
) -> FetchOutcome {
    let history_fut = source.trades(listing.clone(), INITIAL_HISTORY_LIMIT);
    tokio::pin!(history_fut);

    let mut buffered = Vec::with_capacity(64);
    let mut stream_ended = false;

    let history_result = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return FetchOutcome::Cancelled,
            res = &mut history_fut => break res,
            next = trade_stream.recv(), if !stream_ended => {
                match next {
                    Some(StreamEvent::Item(trade)) => {
                        if is_valid_trade(&trade) && buffered.len() < MAX_BUFFERED_DURING_FETCH {
                            buffered.push(trade);
                        }
                    }
                    Some(StreamEvent::GapDetected) => {}
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        if matches!(
                            reason,
                            StreamCloseReason::Completed | StreamCloseReason::Cancelled
                        ) {
                            stream_ended = true;
                        } else {
                            return FetchOutcome::Failed(MarketTradesError::StreamClosed(reason));
                        }
                    }
                    Some(StreamEvent::Status(_)) => {}
                    None => {
                        stream_ended = true;
                    }
                }
            }
        }
    };

    if !stream_ended {
        while buffered.len() < MAX_BUFFERED_DURING_FETCH {
            let Some(next) = trade_stream.recv().now_or_never() else {
                break;
            };
            match next {
                Some(StreamEvent::Item(trade)) => {
                    if is_valid_trade(&trade) {
                        buffered.push(trade);
                    }
                }
                Some(StreamEvent::GapDetected) => {}
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    if matches!(
                        reason,
                        StreamCloseReason::Completed | StreamCloseReason::Cancelled
                    ) {
                        stream_ended = true;
                        break;
                    }
                    return FetchOutcome::Failed(MarketTradesError::StreamClosed(reason));
                }
                Some(StreamEvent::Status(_)) => {}
                None => {
                    stream_ended = true;
                    break;
                }
            }
        }
    }

    match history_result {
        Ok(trades) => {
            let history = trades.into_iter().filter(is_valid_trade).collect();
            FetchOutcome::Loaded {
                history,
                buffered,
                stream_ended,
            }
        }
        Err(error) => FetchOutcome::Failed(classify_market_error(error, route)),
    }
}

fn handle_stream_item(
    next: Option<StreamEvent<MarketTrade>>,
    batch: &mut Vec<MarketTrade>,
) -> DrainStop {
    match next {
        Some(StreamEvent::Item(trade)) => {
            if is_valid_trade(&trade) {
                batch.push(trade);
            }
            DrainStop::None
        }
        Some(StreamEvent::GapDetected) => DrainStop::GapDetected,
        Some(StreamEvent::Status(StreamState::Closed(reason))) => {
            if matches!(
                reason,
                StreamCloseReason::Completed | StreamCloseReason::Cancelled
            ) {
                DrainStop::StreamEnded
            } else {
                DrainStop::Failed(MarketTradesError::StreamClosed(reason))
            }
        }
        Some(StreamEvent::Status(_)) => DrainStop::None,
        None => DrainStop::StreamEnded,
    }
}
