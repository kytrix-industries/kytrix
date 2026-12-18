use std::{sync::Arc, time::Duration};

use data_core::{error::LocalizedError as _, time::UnixMillis};
use market_model::{
    error::MarketError,
    instrument::{InstrumentKind, InstrumentSelection, ListingKey, QuantityKind},
    market::{Adjustment, CandleQuery, StatisticsTimeFrame, StatsQuery},
    ports::{CatalogReader, MarketDataSource},
};
use smol_str::SmolStr;
use thiserror::Error;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;
use widget::{async_bridge::ChannelSender, services::LanguageState, status::LocalizedText};

use crate::model::{
    AlignedPriceSeries, FETCH_LIMIT, ListingMeta, MetricKind, QuantityUnitLabel, StatisticsStore,
    align_candles_to_timestamps, normalize_long_short_ratio, normalize_open_interest,
    normalize_taker_volume, stats_timeframe_ms, stats_timeframe_to_candle_timeframe,
};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
pub const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);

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
                "error.perpetual_metrics.timeout",
                seconds = *seconds
            )),
            Self::Market(err) => LocalizedText::key(err.i18n_key()),
            Self::ServiceUnavailable => {
                LocalizedText::key("error.perpetual_metrics.stream_unavailable")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum PollEvent {
    Refreshing,
    Snapshot {
        store: Arc<StatisticsStore>,
        prices: Option<Arc<AlignedPriceSeries>>,
        meta: Option<ListingMeta>,
        next_refresh_secs: u64,
    },
    PriceOverlay(Option<Arc<AlignedPriceSeries>>),
    CountdownTick(u64),
    Failed(StatisticsError),
}

#[derive(Clone, Copy, Debug)]
pub enum PollCommand {
    RefreshNow,
    SetPriceOverlay(bool),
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
) -> Result<Arc<StatisticsStore>, MarketError> {
    let query = StatsQuery {
        listing: listing.clone(),
        timeframe,
        limit: FETCH_LIMIT,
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

async fn fetch_aligned_prices(
    market: &dyn MarketDataSource,
    listing: &ListingKey,
    timeframe: StatisticsTimeFrame,
    store: &StatisticsStore,
) -> Option<Arc<AlignedPriceSeries>> {
    let timestamps = store.timestamps();
    let (&first_ts, &last_ts) = timestamps.first().zip(timestamps.last())?;
    let tf_ms = stats_timeframe_ms(timeframe);
    let query = CandleQuery {
        listing: listing.clone(),
        timeframe: stats_timeframe_to_candle_timeframe(timeframe),
        adjustment: Adjustment::None,
        start: UnixMillis::new(first_ts),
        end: UnixMillis::new(last_ts.saturating_add(tf_ms)),
        limit: store.len().saturating_add(2),
    };
    let candles = timeout(ATTEMPT_TIMEOUT, market.candles(query))
        .await
        .ok()?
        .ok()?;
    Some(Arc::new(align_candles_to_timestamps(
        timestamps, &candles, tf_ms,
    )))
}

fn drain_price_control_commands(
    commands: &mut mpsc::Receiver<PollCommand>,
    price_overlay_enabled: &mut bool,
) -> Option<bool> {
    let mut refresh_requested = false;
    loop {
        match commands.try_recv() {
            Ok(PollCommand::SetPriceOverlay(enabled)) => {
                *price_overlay_enabled = enabled;
            }
            Ok(PollCommand::RefreshNow) => {
                refresh_requested = true;
            }
            Err(mpsc::error::TryRecvError::Empty) => return Some(refresh_requested),
            Err(mpsc::error::TryRecvError::Disconnected) => return None,
        }
    }
}

async fn fetch_prices_with_control(
    market: &dyn MarketDataSource,
    listing: &ListingKey,
    timeframe: StatisticsTimeFrame,
    store: &StatisticsStore,
    cancel: &CancellationToken,
    commands: &mut mpsc::Receiver<PollCommand>,
    price_overlay_enabled: &mut bool,
) -> Option<PriceFetchResult> {
    if drain_price_control_commands(commands, price_overlay_enabled)? {
        return Some(PriceFetchResult::InterruptedByRefresh);
    }
    if !*price_overlay_enabled || store.is_empty() {
        return Some(PriceFetchResult::Ready(None));
    }
    let fut = fetch_aligned_prices(market, listing, timeframe, store);
    tokio::pin!(fut);
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return None,
            cmd = commands.recv() => {
                match cmd {
                    Some(PollCommand::SetPriceOverlay(enabled)) => {
                        *price_overlay_enabled = enabled;
                        if drain_price_control_commands(commands, price_overlay_enabled)? {
                            return Some(PriceFetchResult::InterruptedByRefresh);
                        }
                        if !*price_overlay_enabled {
                            return Some(PriceFetchResult::Ready(None));
                        }
                    }
                    Some(PollCommand::RefreshNow) => {
                        return Some(PriceFetchResult::InterruptedByRefresh);
                    }
                    None => return None,
                }
            }
            res = &mut fut => {
                if cancel.is_cancelled() {
                    return None;
                }
                if drain_price_control_commands(commands, price_overlay_enabled)? {
                    return Some(PriceFetchResult::InterruptedByRefresh);
                }
                if !*price_overlay_enabled {
                    return Some(PriceFetchResult::Ready(None));
                }
                return Some(PriceFetchResult::Ready(res));
            }
        }
    }
}

enum PriceFetchResult {
    Ready(Option<Arc<AlignedPriceSeries>>),
    InterruptedByRefresh,
}

pub struct PollParams {
    pub metric: MetricKind,
    pub listing: ListingKey,
    pub timeframe: StatisticsTimeFrame,
    pub initial_meta: Option<ListingMeta>,
    pub show_price_overlay: bool,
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
        show_price_overlay,
    } = params;
    let mut price_overlay_enabled = show_price_overlay;
    let mut last_store: Option<Arc<StatisticsStore>> = None;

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

        let fetch_fut = timeout(
            ATTEMPT_TIMEOUT,
            fetch_metric(market.as_ref(), metric, &listing, timeframe),
        );
        tokio::pin!(fetch_fut);
        let outcome = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                cmd = commands.recv() => {
                    match cmd {
                        Some(PollCommand::SetPriceOverlay(enabled)) => {
                            price_overlay_enabled = enabled;
                            if !enabled
                                && sender.send_event(PollEvent::PriceOverlay(None)).await.is_err()
                            {
                                return;
                            }
                        }
                        Some(PollCommand::RefreshNow) => {}
                        None => return,
                    }
                }
                res = &mut fetch_fut => {
                    if cancel.is_cancelled() {
                        return;
                    }
                    let prev_overlay = price_overlay_enabled;
                    if drain_price_control_commands(&mut commands, &mut price_overlay_enabled).is_none() {
                        return;
                    }
                    if prev_overlay
                        && !price_overlay_enabled
                        && sender.send_event(PollEvent::PriceOverlay(None)).await.is_err()
                    {
                        return;
                    }
                    break res;
                }
            }
        };

        let scheduled = match outcome {
            Ok(Ok(store)) => {
                let prices = if price_overlay_enabled && !store.is_empty() {
                    match fetch_prices_with_control(
                        market.as_ref(),
                        &listing,
                        timeframe,
                        store.as_ref(),
                        &cancel,
                        &mut commands,
                        &mut price_overlay_enabled,
                    )
                    .await
                    {
                        Some(PriceFetchResult::Ready(p)) => p,
                        Some(PriceFetchResult::InterruptedByRefresh) => continue,
                        None => return,
                    }
                } else {
                    None
                };
                last_store = Some(Arc::clone(&store));
                let next_secs = REFRESH_INTERVAL.as_secs();
                if sender
                    .send_event(PollEvent::Snapshot {
                        store,
                        prices,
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
            let mut next_tick_secs = last_reported.saturating_sub(1);
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let wait_until = deadline
                    .checked_sub(Duration::from_secs(next_tick_secs))
                    .unwrap_or(deadline);
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = commands.recv() => {
                        match cmd {
                            Some(PollCommand::RefreshNow) => break,
                            Some(PollCommand::SetPriceOverlay(enabled)) => {
                                price_overlay_enabled = enabled;
                                if !enabled {
                                    if sender
                                        .send_event(PollEvent::PriceOverlay(None))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                } else if let Some(store) = last_store.as_ref() {
                                    match fetch_prices_with_control(
                                        market.as_ref(),
                                        &listing,
                                        timeframe,
                                        store.as_ref(),
                                        &cancel,
                                        &mut commands,
                                        &mut price_overlay_enabled,
                                    )
                                    .await
                                    {
                                        Some(PriceFetchResult::Ready(prices)) => {
                                            if sender
                                                .send_event(PollEvent::PriceOverlay(prices))
                                                .await
                                                .is_err()
                                            {
                                                return;
                                            }
                                        }
                                        Some(PriceFetchResult::InterruptedByRefresh) => break,
                                        None => return,
                                    }
                                }
                            }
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
                        if remaining > 0 && remaining < last_reported {
                            last_reported = remaining;
                            next_tick_secs = remaining.saturating_sub(1);
                            if sender
                                .send_event(PollEvent::CountdownTick(remaining))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        } else {
                            next_tick_secs = next_tick_secs.saturating_sub(1);
                        }
                    }
                }
            }
        } else {
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = commands.recv() => {
                        match cmd {
                            Some(PollCommand::RefreshNow) => break,
                            Some(PollCommand::SetPriceOverlay(enabled)) => {
                                price_overlay_enabled = enabled;
                                if !enabled {
                                    if sender
                                        .send_event(PollEvent::PriceOverlay(None))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                } else if let Some(store) = last_store.as_ref() {
                                    match fetch_prices_with_control(
                                        market.as_ref(),
                                        &listing,
                                        timeframe,
                                        store.as_ref(),
                                        &cancel,
                                        &mut commands,
                                        &mut price_overlay_enabled,
                                    )
                                    .await
                                    {
                                        Some(PriceFetchResult::Ready(prices)) => {
                                            if sender
                                                .send_event(PollEvent::PriceOverlay(prices))
                                                .await
                                                .is_err()
                                            {
                                                return;
                                            }
                                        }
                                        Some(PriceFetchResult::InterruptedByRefresh) => break,
                                        None => return,
                                    }
                                }
                            }
                            None => return,
                        }
                    }
                }
            }
        }
    }
}
