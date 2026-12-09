use std::{sync::Arc, time::Duration};

use i18n::t_smol;
use market_participants_connector::{
    catalog::{display::catalog::DisplaySnapshot, error::CatalogError},
    connector::MarketParticipantsConnector,
    market::{error::MarketError, timeframe::StatisticsTimeFrame},
};
use market_participants_model::{
    asset::AssetId,
    instrument::InstrumentKind,
    listing::{route::VenueListingKey, rules::ListingPrecision},
    market::{selection::InstrumentSelection, units::QuantityUnit},
};
use smol_str::{SmolStr, format_smolstr};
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
    #[error("statistics request failed: {detail}")]
    Market { detail: SmolStr, retryable: bool },
    #[error("market participants service is unavailable")]
    ServiceUnavailable,
}

impl StatisticsError {
    pub fn code(&self) -> SmolStr {
        SmolStr::new_static(match self {
            Self::MarketUnloaded { .. } => "market_unloaded",
            Self::UnsupportedInstrument => "unsupported_instrument",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::Timeout { .. } => "timeout",
            Self::Market { .. } => "market_error",
            Self::ServiceUnavailable => "service_unavailable",
        })
    }

    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::MarketUnloaded { .. } | Self::Timeout { .. } | Self::ServiceUnavailable => true,
            Self::UnsupportedInstrument | Self::UnsupportedCapability => false,
            Self::Market { retryable, .. } => *retryable,
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> LocalizedText {
        let translate = lang.translate();
        match self {
            Self::MarketUnloaded { venue, scope } => LocalizedText::literal(t_smol!(
                translate,
                "error.market_participants.venue_not_loaded",
                venue = venue,
                scope = scope
            )),
            Self::UnsupportedInstrument | Self::UnsupportedCapability => {
                LocalizedText::key("error.market.unsupported_capability")
            }
            Self::Timeout { seconds } => LocalizedText::literal(t_smol!(
                translate,
                "error.statistics.timeout",
                seconds = *seconds
            )),
            Self::Market { detail, .. } => LocalizedText::literal(detail.clone()),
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
    connector: &MarketParticipantsConnector,
    metric: MetricKind,
    selection: &InstrumentSelection,
) -> Result<ListingMeta, StatisticsError> {
    let route = &selection.listing.route;
    let Some(scope) = connector.venues().scope(route) else {
        return Err(StatisticsError::MarketUnloaded {
            venue: SmolStr::new(route.venue.as_str()),
            scope: SmolStr::new(route.scope.as_str()),
        });
    };
    if !scope
        .capabilities
        .iter()
        .any(|cap| cap.capability == metric.capability())
    {
        return Err(StatisticsError::UnsupportedCapability);
    }
    let resolved = connector
        .catalog()
        .resolve_listing(&selection.listing)
        .map_err(|err| classify_catalog_error(err, &selection.listing))?;
    if resolved.instrument.kind() != InstrumentKind::Perpetual || resolved.status.is_terminal() {
        return Err(StatisticsError::UnsupportedInstrument);
    }
    let display = connector.catalog().cached_display();
    let base_unit = match &resolved.rules.common.quantity.unit {
        QuantityUnit::AssetUnits { asset } | QuantityUnit::Notional { asset } => {
            QuantityUnitLabel::Asset(asset_code(&display, asset))
        }
        QuantityUnit::Contracts => QuantityUnitLabel::Contracts,
        QuantityUnit::OutcomeTokens { .. } => QuantityUnitLabel::OutcomeTokens,
    };
    let quote_label = asset_code(&display, &resolved.rules.common.price.quote_asset);
    Ok(ListingMeta {
        precision: ListingPrecision::of(&resolved.rules),
        base_unit,
        quote_label,
    })
}

fn asset_code(display: &DisplaySnapshot, asset: &AssetId) -> SmolStr {
    display
        .resolver()
        .asset_code(asset)
        .map(|code| SmolStr::new(code.as_str()))
        .unwrap_or_else(|_| SmolStr::new_static(""))
}

fn classify_catalog_error(error: CatalogError, listing: &VenueListingKey) -> StatisticsError {
    match error {
        CatalogError::CatalogNotLoaded { .. } | CatalogError::RouteNotRegistered { .. } => {
            StatisticsError::MarketUnloaded {
                venue: SmolStr::new(listing.route.venue.as_str()),
                scope: SmolStr::new(listing.route.scope.as_str()),
            }
        }
        CatalogError::ListingNotFound { .. } => StatisticsError::UnsupportedInstrument,
        other => StatisticsError::Market {
            detail: format_smolstr!("{other}"),
            retryable: true,
        },
    }
}

fn classify_market_error(error: MarketError, listing: &VenueListingKey) -> StatisticsError {
    if error.is_venue_not_loaded() {
        return StatisticsError::MarketUnloaded {
            venue: SmolStr::new(listing.route.venue.as_str()),
            scope: SmolStr::new(listing.route.scope.as_str()),
        };
    }
    match error {
        MarketError::Catalog(cat) => classify_catalog_error(*cat, listing),
        MarketError::UnsupportedCapability { .. } => StatisticsError::UnsupportedCapability,
        MarketError::Timeout { timeout_ms, .. } => StatisticsError::Timeout {
            seconds: (timeout_ms / 1_000).max(1),
        },
        MarketError::ServiceClosed => StatisticsError::ServiceUnavailable,
        MarketError::Network(net) => StatisticsError::Market {
            retryable: net.is_retryable(),
            detail: format_smolstr!("{net}"),
        },
        other => StatisticsError::Market {
            detail: format_smolstr!("{other}"),
            retryable: true,
        },
    }
}

async fn fetch_metric(
    connector: &MarketParticipantsConnector,
    metric: MetricKind,
    listing: &VenueListingKey,
    timeframe: StatisticsTimeFrame,
) -> Result<StatisticsSeries, MarketError> {
    let analytics = connector.market().market(listing.route.clone()).analytics();
    let result = match metric {
        MetricKind::OpenInterest => analytics
            .open_interest(listing.clone())
            .timeframe(timeframe)
            .limit(POINT_LIMIT)
            .fetch()
            .await
            .map(normalize_open_interest),
        MetricKind::TopTraderAccountRatio => analytics
            .top_trader_account_ratio(listing.clone())
            .timeframe(timeframe)
            .limit(POINT_LIMIT)
            .fetch()
            .await
            .map(normalize_long_short_ratio),
        MetricKind::TopTraderPositionRatio => analytics
            .top_trader_position_ratio(listing.clone())
            .timeframe(timeframe)
            .limit(POINT_LIMIT)
            .fetch()
            .await
            .map(normalize_long_short_ratio),
        MetricKind::LongShortAccountRatio => analytics
            .long_short_ratio(listing.clone())
            .timeframe(timeframe)
            .limit(POINT_LIMIT)
            .fetch()
            .await
            .map(normalize_long_short_ratio),
        MetricKind::TakerVolume => analytics
            .taker_volume(listing.clone())
            .timeframe(timeframe)
            .limit(POINT_LIMIT)
            .fetch()
            .await
            .map(normalize_taker_volume),
    }?;
    result.map_err(MarketError::from)
}

pub struct PollParams {
    pub metric: MetricKind,
    pub listing: VenueListingKey,
    pub timeframe: StatisticsTimeFrame,
    pub initial_meta: Option<ListingMeta>,
}

pub async fn run_statistics_poller(
    connector: Arc<MarketParticipantsConnector>,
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
            if let Ok(meta) = resolve_listing_meta(&connector, metric, &selection) {
                initial_meta = Some(meta);
            }
        }
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = timeout(ATTEMPT_TIMEOUT, fetch_metric(&connector, metric, &listing, timeframe)) => res,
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
