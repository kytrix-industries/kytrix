use std::sync::Arc;

use data_core::{LocalizedError as _, StreamCloseReason, StreamEvent, StreamState};
use market_model::{InstrumentSelection, MarketDataSource, MarketError, MarketTrade};
use smol_str::{SmolStr, format_smolstr};
use widget::prelude::{ChannelSender, FailureSpec, LanguageState, LocalizedText, StreamScope};

use crate::model::{MAX_TRADES, is_valid_trade};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarketTradeError {
    Market(MarketError),
    StreamClosed(StreamCloseReason),
}

impl MarketTradeError {
    pub const fn is_market_unloaded(&self) -> bool {
        matches!(self, Self::Market(MarketError::VenueNotLoaded(_)))
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Market(error) => error.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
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
    }
}

#[derive(Clone, Debug)]
pub enum TradeStreamEvent {
    LoadingHistory,
    HistoryLoaded {
        history: Vec<MarketTrade>,
        buffered: Vec<MarketTrade>,
    },
    LiveTrade(MarketTrade),
    Failed(MarketTradeError),
}

pub fn spawn_trade_stream(
    scope: &mut StreamScope<()>,
    source: Arc<dyn MarketDataSource>,
    selection: InstrumentSelection,
    sender: ChannelSender<TradeStreamEvent>,
) {
    let listing = selection.listing;
    scope.start_or_replace((), move |_epoch, cancel| async move {
        let subscribed = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = source.subscribe_trades(listing.clone()) => res,
        };
        let mut trade_stream = match subscribed {
            Ok(stream) => stream,
            Err(error) => {
                let _ = sender
                    .send_event(TradeStreamEvent::Failed(MarketTradeError::Market(error)))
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

        let history_fut = source.trades(listing.clone(), MAX_TRADES);
        tokio::pin!(history_fut);

        let mut buffered: Vec<MarketTrade> = Vec::with_capacity(32);
        let mut stream_ended_during_fetch = false;

        let history_result = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                res = &mut history_fut => break res,
                next = trade_stream.recv(), if !stream_ended_during_fetch => {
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
                                stream_ended_during_fetch = true;
                            } else {
                                let _ = sender
                                    .send_event(TradeStreamEvent::Failed(
                                        MarketTradeError::StreamClosed(reason),
                                    ))
                                    .await;
                                return;
                            }
                        }
                        Some(StreamEvent::Status(_)) => {}
                        None => {
                            stream_ended_during_fetch = true;
                        }
                    }
                }
            }
        };

        let history = match history_result {
            Ok(trades) => trades.into_iter().filter(is_valid_trade).collect(),
            Err(error) => {
                let _ = sender
                    .send_event(TradeStreamEvent::Failed(MarketTradeError::Market(error)))
                    .await;
                return;
            }
        };

        if sender
            .send_event(TradeStreamEvent::HistoryLoaded { history, buffered })
            .await
            .is_err()
        {
            return;
        }

        if stream_ended_during_fetch {
            return;
        }

        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                next = trade_stream.recv() => {
                    match next {
                        Some(StreamEvent::Item(trade)) => {
                            if is_valid_trade(&trade)
                                && sender
                                    .send_event(TradeStreamEvent::LiveTrade(trade))
                                    .await
                                    .is_err()
                            {
                                return;
                            }
                        }
                        Some(StreamEvent::GapDetected) => {
                            let resync = tokio::select! {
                                biased;
                                () = cancel.cancelled() => return,
                                res = source.trades(listing.clone(), MAX_TRADES) => res,
                            };
                            match resync {
                                Ok(trades) => {
                                    let valid = trades.into_iter().filter(is_valid_trade).collect();
                                    if sender
                                        .send_event(TradeStreamEvent::HistoryLoaded {
                                            history: valid,
                                            buffered: Vec::new(),
                                        })
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Err(error) => {
                                    let _ = sender
                                        .send_event(TradeStreamEvent::Failed(
                                            MarketTradeError::Market(error),
                                        ))
                                        .await;
                                    return;
                                }
                            }
                        }
                        Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                            if !matches!(
                                reason,
                                StreamCloseReason::Completed | StreamCloseReason::Cancelled
                            ) {
                                let _ = sender
                                    .send_event(TradeStreamEvent::Failed(
                                        MarketTradeError::StreamClosed(reason),
                                    ))
                                    .await;
                            }
                            return;
                        }
                        Some(StreamEvent::Status(_)) => {}
                        None => return,
                    }
                }
            }
        }
    });
}
