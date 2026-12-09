use std::sync::Arc;

use futures::StreamExt;
use market_participants_connector::{
    catalog::error::CatalogError, connector::MarketParticipantsConnector,
    market::error::MarketError,
};
use market_participants_model::{
    decimal::validate_timestamp,
    listing::route::VenueListingKey,
    market::{book::ListingTrade, selection::InstrumentSelection},
};
use smol_str::{SmolStr, format_smolstr};
use widget::prelude::{ChannelSender, FailureSpec, LanguageState, LocalizedText, StreamScope};

use crate::model::MAX_TRADES;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarketTradeError {
    MarketNotLoaded,
    UnsupportedCapability { route: SmolStr, capability: SmolStr },
    Disconnected { cause: SmolStr },
    Timeout { operation: SmolStr, timeout_ms: u64 },
    ServiceClosed,
    Network { cause: SmolStr },
    Protocol { operation: SmolStr },
    Configuration { detail: SmolStr },
    Catalog { detail: SmolStr },
}

impl MarketTradeError {
    pub fn from_market_error(error: &MarketError) -> Self {
        if error.is_venue_not_loaded() {
            return Self::MarketNotLoaded;
        }
        match error {
            MarketError::Catalog(catalog_error)
                if matches!(
                    catalog_error.as_ref(),
                    CatalogError::RouteNotRegistered { .. } | CatalogError::CatalogNotLoaded { .. }
                ) =>
            {
                Self::MarketNotLoaded
            }
            MarketError::UnsupportedCapability { route, capability } => {
                Self::UnsupportedCapability {
                    route: format_smolstr!("{route}"),
                    capability: format_smolstr!("{capability}"),
                }
            }
            MarketError::Disconnected(reason) => Self::Disconnected {
                cause: format_smolstr!("{reason}"),
            },
            MarketError::Timeout {
                operation,
                timeout_ms,
            } => Self::Timeout {
                operation: operation.clone(),
                timeout_ms: *timeout_ms,
            },
            MarketError::ServiceClosed => Self::ServiceClosed,
            MarketError::Network(network) => Self::Network {
                cause: format_smolstr!("{network}"),
            },
            MarketError::Protocol { operation } => Self::Protocol {
                operation: operation.clone(),
            },
            MarketError::Configuration(detail) => Self::Configuration {
                detail: detail.clone(),
            },
            MarketError::Catalog(catalog_error) => Self::Catalog {
                detail: format_smolstr!("{catalog_error}"),
            },
            MarketError::CatalogSource(source_error) => Self::Catalog {
                detail: format_smolstr!("{source_error}"),
            },
            MarketError::ListingRouteMismatch { .. }
            | MarketError::Model(_)
            | MarketError::InvalidRequest { .. } => Self::Configuration {
                detail: format_smolstr!("{error}"),
            },
        }
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::MarketNotLoaded => "market_not_loaded",
            Self::UnsupportedCapability { .. } => "unsupported_capability",
            Self::Disconnected { .. } => "disconnected",
            Self::Timeout { .. } => "timeout",
            Self::ServiceClosed => "service_closed",
            Self::Network { .. } => "network",
            Self::Protocol { .. } => "protocol",
            Self::Configuration { .. } => "configuration",
            Self::Catalog { .. } => "catalog",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
            Self::MarketNotLoaded => lang.text("instrument_selector.market_not_loaded"),
            Self::UnsupportedCapability { route, capability } => tr.translate_with(
                "error.market.unsupported_capability",
                &[("capability", capability), ("route", route)],
            ),
            Self::Disconnected { cause } => {
                tr.translate_with("error.market.disconnected", &[("cause", cause)])
            }
            Self::Timeout {
                operation,
                timeout_ms,
            } => tr.translate_with(
                "error.market.timeout",
                &[("operation", operation), ("timeout_ms", timeout_ms)],
            ),
            Self::ServiceClosed => lang.text("error.market.service_closed"),
            Self::Network { cause } => {
                tr.translate_with("error.market.network", &[("cause", cause)])
            }
            Self::Protocol { operation } => {
                tr.translate_with("error.market.protocol", &[("operation", operation)])
            }
            Self::Configuration { detail } => {
                tr.translate_with("error.market.configuration", &[("detail", detail)])
            }
            Self::Catalog { detail } => detail.clone(),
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
        history: Vec<ListingTrade>,
        buffered: Vec<ListingTrade>,
    },
    LiveTrade(Box<ListingTrade>),
    Failed(MarketTradeError),
}

pub fn spawn_trade_stream(
    scope: &mut StreamScope<()>,
    connector: Arc<MarketParticipantsConnector>,
    selection: InstrumentSelection,
    sender: ChannelSender<TradeStreamEvent>,
) {
    let listing = selection.listing;
    let route = listing.route.clone();
    scope.start_or_replace((), move |_epoch, cancel| async move {
        let market = connector.market();
        let subscribed = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = market.market(route.clone()).trades(listing.clone()).subscribe() => res,
        };
        let mut trade_stream = match subscribed {
            Ok(stream) => stream,
            Err(error) => {
                let _ = sender
                    .send_event(TradeStreamEvent::Failed(
                        MarketTradeError::from_market_error(&error),
                    ))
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

        let history_fut = market
            .market(route)
            .trades(listing.clone())
            .limit(MAX_TRADES as u16)
            .fetch();
        tokio::pin!(history_fut);

        let mut buffered: Vec<ListingTrade> = Vec::with_capacity(32);
        let mut stream_ended_during_fetch = false;

        let history_result = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                res = &mut history_fut => break res,
                next = trade_stream.next(), if !stream_ended_during_fetch => {
                    match next {
                        Some(Ok(trade)) => {
                            if is_valid_trade_for_listing(&listing, &trade) {
                                buffered.push(trade);
                            }
                        }
                        Some(Err(error)) => {
                            let _ = sender
                                .send_event(TradeStreamEvent::Failed(
                                    MarketTradeError::from_market_error(&error),
                                ))
                                .await;
                            return;
                        }
                        None => {
                            stream_ended_during_fetch = true;
                        }
                    }
                }
            }
        };

        let history = match history_result {
            Ok(trades) => trades
                .into_iter()
                .filter(|trade| is_valid_trade_for_listing(&listing, trade))
                .collect(),
            Err(error) => {
                let _ = sender
                    .send_event(TradeStreamEvent::Failed(
                        MarketTradeError::from_market_error(&error),
                    ))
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
                next = trade_stream.next() => {
                    match next {
                        Some(Ok(trade)) => {
                            if is_valid_trade_for_listing(&listing, &trade)
                                && sender
                                    .send_event(TradeStreamEvent::LiveTrade(Box::new(trade)))
                                    .await
                                    .is_err()
                            {
                                return;
                            }
                        }
                        Some(Err(error)) => {
                            let _ = sender
                                .send_event(TradeStreamEvent::Failed(
                                    MarketTradeError::from_market_error(&error),
                                ))
                                .await;
                            return;
                        }
                        None => return,
                    }
                }
            }
        }
    });
}

fn is_valid_trade_for_listing(expected: &VenueListingKey, trade: &ListingTrade) -> bool {
    trade.listing == *expected
        && validate_timestamp(trade.timestamp, "trade.timestamp").is_ok()
        && trade.validate().is_ok()
}
