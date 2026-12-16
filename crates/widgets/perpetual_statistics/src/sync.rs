use std::{sync::Arc, time::Duration};

use data_core::LocalizedError as _;
use market_model::{
    CatalogReader, InstrumentKind, InstrumentSelection, ListingKey, MarketDataSource, MarketError,
    QuantityKind, StatisticsTimeFrame, StatsQuery,
};
use smol_str::SmolStr;
use thiserror::Error;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;
use widget::prelude::*;

use crate::model::{
    ListingMeta, MetricKind, POINT_LIMIT, QuantityUnitLabel, StatisticsSeries,
    normalize_long_short_ratio, normalize_open_interest, normalize_taker_volume,
};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);

fn next_countdown_delay(remaining: Duration) -> Duration {
    let total_secs = remaining.as_millis().div_ceil(1_000) as u64;
    if total_secs > 15 {
        let rem = total_secs % 10;
        let wait_secs = if rem == 0 { 10 } else { rem };
        Duration::from_secs(wait_secs)
    } else if total_secs > 5 {
        let rem = total_secs % 5;
        let wait_secs = if rem == 0 { 5 } else { rem };
        Duration::from_secs(wait_secs)
    } else {
        Duration::from_secs(1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum StatisticsError {
    #[error("market route {venue}:{scope} is not loaded")]
    MarketUnloaded { venue: SmolStr, scope: SmolStr },
    #[error("listing is not a supported perpetual instrument")]
    UnsupportedInstrument,
    #[error("route does not support this statistics capability")]
    UnsupportedCapability,
    #[error("statistics request timed out after {seconds}s")]
    Timeout { seconds: u64 },
    #[error("statistics request failed: {0}")]
    Market(MarketError),
    #[error("market data service is unavailable")]
    ServiceUnavailable,
}

impl StatisticsError {
    pub fn code(&self) -> SmolStr {
        SmolStr::new_static(match self {
            Self::MarketUnloaded { .. } => "market_unloaded",
            Self::UnsupportedInstrument => "unsupported_instrument",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::Timeout { .. } => "timeout",
            Self::Market(_) => "market_error",
            Self::ServiceUnavailable => "service_unavailable",
        })
    }

    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::MarketUnloaded { .. } | Self::Timeout { .. } | Self::ServiceUnavailable => true,
            Self::UnsupportedInstrument | Self::UnsupportedCapability => false,
            Self::Market(err) => err.is_retryable(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> LocalizedText {
        let translate = lang.translate();
        match self {
            Self::MarketUnloaded { venue, scope } => LocalizedText::literal(i18n::t!(
                translate,
                "error.market_participants.venue_not_loaded",
                venue = venue,
                scope = scope
            )),
            Self::UnsupportedInstrument | Self::UnsupportedCapability => {
                LocalizedText::key("error.market.unsupported_capability")
            }
            Self::Timeout { seconds } => LocalizedText::literal(i18n::t!(
                translate,
                "error.statistics.timeout",
                seconds = *seconds
            )),
            Self::Market(err) => LocalizedText::key(err.i18n_key()),
            Self::ServiceUnavailable => LocalizedText::key("error.statistics.stream_unavailable"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum PollEvent {
    Refreshing,
    Snapshot {
        series: StatisticsSeries,
        meta: Option<ListingMeta>,
        next_refresh_secs: u64,
    },
    CountdownTick(u64),
    Failed(StatisticsError),
}

#[derive(Clone, Copy, Debug)]
pub enum PollCommand {
    RefreshNow,
}

pub fn resolve_listing_meta(
    catalog: &dyn CatalogReader,
    metric: MetricKind,
    selection: &InstrumentSelection,
) -> Result<ListingMeta, StatisticsError> {
    let snapshot = catalog.snapshot();
    let route = &selection.listing.route;
    let Some(scope) = snapshot.scope(route) else {
        return Err(StatisticsError::MarketUnloaded {
            venue: SmolStr::new_static(route.venue.as_str()),
            scope: SmolStr::new(route.scope.as_str()),
        });
    };
    if !scope.capabilities.contains(metric.capability()) {
        return Err(StatisticsError::UnsupportedCapability);
    }
    let Some(listing) = snapshot.get(&selection.listing) else {
        return Err(StatisticsError::UnsupportedInstrument);
    };
    if listing.kind() != InstrumentKind::Perpetual || listing.status.is_terminal() {
        return Err(StatisticsError::UnsupportedInstrument);
    }
    let base_unit = match listing.quantity_kind {
        QuantityKind::BaseUnits => QuantityUnitLabel::Asset(SmolStr::new(listing.base())),
        QuantityKind::QuoteNotional => QuantityUnitLabel::Asset(SmolStr::new(listing.quote())),
        QuantityKind::Contracts => QuantityUnitLabel::Contracts,
        QuantityKind::OutcomeShares => QuantityUnitLabel::OutcomeTokens,
    };
    Ok(ListingMeta {
        price_tick: listing.price_tick,
        qty_step: listing.qty_step,
        base_unit,
        quote_label: SmolStr::new(listing.quote()),
    })
}

fn classify_market_error(error: MarketError, listing: &ListingKey) -> StatisticsError {
    match error {
        MarketError::VenueNotLoaded(_) => StatisticsError::MarketUnloaded {
            venue: SmolStr::new_static(listing.route.venue.as_str()),
            scope: SmolStr::new(listing.route.scope.as_str()),
        },
        MarketError::ListingNotFound(_) => StatisticsError::UnsupportedInstrument,
        MarketError::UnsupportedCapability { .. } => StatisticsError::UnsupportedCapability,
        MarketError::Timeout => StatisticsError::Timeout {
            seconds: ATTEMPT_TIMEOUT.as_secs(),
        },
        MarketError::ServiceClosed => StatisticsError::ServiceUnavailable,
        other => StatisticsError::Market(other),
    }
}

async fn fetch_metric(
    market: &dyn MarketDataSource,
    metric: MetricKind,
    listing: &ListingKey,
    timeframe: StatisticsTimeFrame,
) -> Result<StatisticsSeries, MarketError> {
    let query = StatsQuery {
        listing: listing.clone(),
        timeframe,
        limit: usize::from(POINT_LIMIT),
    };
    match metric {
        MetricKind::OpenInterest => normalize_open_interest(market.open_interest(query).await?),
        MetricKind::TopTraderAccountRatio => {
            normalize_long_short_ratio(market.top_trader_account_ratio(query).await?)
        }
        MetricKind::TopTraderPositionRatio => {
            normalize_long_short_ratio(market.top_trader_position_ratio(query).await?)
        }
        MetricKind::LongShortAccountRatio => {
            normalize_long_short_ratio(market.long_short_account_ratio(query).await?)
        }
        MetricKind::TakerVolume => normalize_taker_volume(market.taker_volume(query).await?),
    }
}

pub struct PollParams {
    pub metric: MetricKind,
    pub listing: ListingKey,
    pub timeframe: StatisticsTimeFrame,
    pub initial_meta: Option<ListingMeta>,
}

pub async fn run_statistics_poller(
    market: Arc<dyn MarketDataSource>,
    catalog: Arc<dyn CatalogReader>,
    params: PollParams,
    mut commands: mpsc::Receiver<PollCommand>,
    cancel: CancellationToken,
    sender: ChannelSender<PollEvent>,
) {
    let PollParams {
        metric,
        listing,
        timeframe,
        mut initial_meta,
    } = params;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        if sender.send_event(PollEvent::Refreshing).await.is_err() {
            return;
        }
        if initial_meta.is_none() {
            let selection = InstrumentSelection {
                listing: listing.clone(),
            };
            if let Ok(meta) = resolve_listing_meta(catalog.as_ref(), metric, &selection) {
                initial_meta = Some(meta);
            }
        }
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = timeout(ATTEMPT_TIMEOUT, fetch_metric(market.as_ref(), metric, &listing, timeframe)) => res,
        };
        let scheduled = match outcome {
            Ok(Ok(series)) => {
                let next_secs = REFRESH_INTERVAL.as_secs();
                if sender
                    .send_event(PollEvent::Snapshot {
                        series,
                        meta: initial_meta.clone(),
                        next_refresh_secs: next_secs,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                true
            }
            Ok(Err(err)) => {
                let classified = classify_market_error(err, &listing);
                if sender
                    .send_event(PollEvent::Failed(classified))
                    .await
                    .is_err()
                {
                    return;
                }
                false
            }
            Err(_) => {
                if sender
                    .send_event(PollEvent::Failed(StatisticsError::Timeout {
                        seconds: ATTEMPT_TIMEOUT.as_secs(),
                    }))
                    .await
                    .is_err()
                {
                    return;
                }
                false
            }
        };

        if scheduled {
            let deadline = Instant::now() + REFRESH_INTERVAL;
            let mut last_reported = REFRESH_INTERVAL.as_secs();
            loop {
                let now = Instant::now();
                let remaining_dur = deadline.saturating_duration_since(now);
                if remaining_dur.is_zero() {
                    break;
                }
                let step = next_countdown_delay(remaining_dur);
                let wait_until = (now + step).min(deadline);
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = commands.recv() => {
                        match cmd {
                            Some(PollCommand::RefreshNow) => break,
                            None => return,
                        }
                    }
                    () = sleep_until(wait_until) => {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        let remaining = deadline
                            .saturating_duration_since(now)
                            .as_millis()
                            .div_ceil(1_000) as u64;
                        let remaining = remaining.min(REFRESH_INTERVAL.as_secs());
                        if remaining != last_reported {
                            last_reported = remaining;
                            if sender
                                .send_event(PollEvent::CountdownTick(remaining))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            }
        } else {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                cmd = commands.recv() => {
                    if !matches!(cmd, Some(PollCommand::RefreshNow)) {
                        return;
                    }
                }
            }
        }
    }
}
