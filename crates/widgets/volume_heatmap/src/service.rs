use std::{sync::Arc, time::Duration};

use futures::future::join_all;
use market_participants_connector::{
    connector::MarketParticipantsConnector, market::provider::MarketCapability,
};
use market_participants_model::{identifier::VenueId, listing::route::VenueRoute};
use tokio::{
    runtime::Handle,
    sync::mpsc,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;
use ui_core::platform::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamEpoch, StreamScope, WidgetChannel};

use crate::model::{
    HeatmapTile, HeatmapTiming, MAX_TICKERS_PER_ROUTE, RouteListing, RouteTickerAnswer,
    VolumeHeatmapError, collect_route_assets, combine_market_tickers, unix_millis_now,
};

#[derive(Clone, Debug)]
pub enum VolumeHeatmapEvent {
    Loading {
        venue: VenueId,
    },
    Snapshot {
        venue: VenueId,
        tiles: Arc<[HeatmapTile]>,
        next_refresh_at_ms: i64,
    },
    CountdownTick {
        venue: VenueId,
        remaining_ms: i64,
    },
    Failed {
        venue: VenueId,
        error: VolumeHeatmapError,
    },
}

pub struct VolumeHeatmapService {
    connector: Arc<MarketParticipantsConnector>,
    timing: HeatmapTiming,
    channel: WidgetChannel<VolumeHeatmapEvent>,
    scope: StreamScope<()>,
    refresh_tx: Option<mpsc::Sender<()>>,
}

impl VolumeHeatmapService {
    pub fn new(
        connector: Arc<MarketParticipantsConnector>,
        timing: HeatmapTiming,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(64, dispatcher);
        let scope = StreamScope::new(runtime);
        Self {
            connector,
            timing,
            channel,
            scope,
            refresh_tx: None,
        }
    }

    pub fn start_venue(&mut self, venue: VenueId, routes: Vec<VenueRoute>) -> StreamEpoch {
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let (refresh_tx, refresh_rx) = mpsc::channel(1);
        self.refresh_tx = Some(refresh_tx);

        let connector = Arc::clone(&self.connector);
        let timing = self.timing;
        self.scope
            .start_or_replace((), move |_scope_epoch, cancel| {
                run_venue_poll(connector, venue, routes, timing, refresh_rx, sender, cancel)
            });
        epoch
    }

    pub fn trigger_refresh(&self) -> bool {
        self.refresh_tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(()).is_ok())
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        self.refresh_tx = None;
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<VolumeHeatmapEvent> {
        self.channel.drain_events()
    }
}

fn next_countdown_delay(remaining: Duration) -> Duration {
    let total_secs = remaining.as_millis().div_ceil(1_000) as u64;
    if total_secs > 60 {
        let rem_in_min = total_secs % 60;
        let wait_secs = if rem_in_min == 0 { 60 } else { rem_in_min };
        Duration::from_secs(wait_secs)
    } else {
        Duration::from_secs(1)
    }
}

enum RoundOutcome {
    Scheduled(Instant),
    Waiting,
    Stopped,
}

async fn run_venue_poll(
    connector: Arc<MarketParticipantsConnector>,
    venue: VenueId,
    routes: Vec<VenueRoute>,
    timing: HeatmapTiming,
    mut refresh_rx: mpsc::Receiver<()>,
    sender: ChannelSender<VolumeHeatmapEvent>,
    cancel: CancellationToken,
) {
    let mut state = run_refresh_round(&connector, venue, &routes, timing, &sender, &cancel).await;

    loop {
        match state {
            RoundOutcome::Stopped => return,
            RoundOutcome::Scheduled(next_refresh) => {
                let now = Instant::now();
                let remaining = next_refresh.saturating_duration_since(now);
                let tick_step = next_countdown_delay(remaining);
                let next_tick = (now + tick_step).min(next_refresh);
                let has_tick_before_refresh = next_tick < next_refresh;

                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_refresh_round(
                            &connector,
                            venue,
                            &routes,
                            timing,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_refresh) => {
                        state = run_refresh_round(
                            &connector,
                            venue,
                            &routes,
                            timing,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_tick), if has_tick_before_refresh => {
                        let remaining_ms = next_refresh
                            .saturating_duration_since(Instant::now())
                            .as_millis()
                            .min(i64::MAX as u128) as i64;
                        if sender
                            .send_event(VolumeHeatmapEvent::CountdownTick {
                                venue,
                                remaining_ms,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            RoundOutcome::Waiting => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_refresh_round(
                            &connector,
                            venue,
                            &routes,
                            timing,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                }
            }
        }
    }
}

async fn run_refresh_round(
    connector: &MarketParticipantsConnector,
    venue: VenueId,
    routes: &[VenueRoute],
    timing: HeatmapTiming,
    sender: &ChannelSender<VolumeHeatmapEvent>,
    cancel: &CancellationToken,
) -> RoundOutcome {
    if sender
        .send_event(VolumeHeatmapEvent::Loading { venue })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }

    let attempt_timeout = timing.attempt_timeout.max(Duration::from_millis(1));
    let refresh_interval = timing.refresh_interval.max(Duration::from_millis(1));
    let started = Instant::now();
    let fetch_fut = fetch_venue_snapshot(connector, routes);

    let outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => return RoundOutcome::Stopped,
        res = timeout(attempt_timeout, fetch_fut) => res,
    };

    match outcome {
        Ok(Ok(_)) if started.elapsed() >= attempt_timeout => {
            let seconds = attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed {
                    venue,
                    error: VolumeHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
        Ok(Ok(tiles)) => {
            let next_refresh = Instant::now() + refresh_interval;
            let next_refresh_at_ms = unix_millis_now()
                .saturating_add(refresh_interval.as_millis().min(i64::MAX as u128) as i64);
            if sender
                .send_event(VolumeHeatmapEvent::Snapshot {
                    venue,
                    tiles,
                    next_refresh_at_ms,
                })
                .await
                .is_err()
            {
                return RoundOutcome::Stopped;
            }
            RoundOutcome::Scheduled(next_refresh)
        }
        Ok(Err(error)) => {
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed { venue, error })
                .await;
            RoundOutcome::Waiting
        }
        Err(_) => {
            let seconds = attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed {
                    venue,
                    error: VolumeHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
    }
}

async fn fetch_venue_snapshot(
    connector: &MarketParticipantsConnector,
    routes: &[VenueRoute],
) -> Result<Arc<[HeatmapTile]>, VolumeHeatmapError> {
    let capability = connector.market();
    let answers = join_all(routes.iter().cloned().map(|route| {
        let capability = capability.clone();
        async move { fetch_route_tickers(&capability, route).await }
    }))
    .await
    .into_iter()
    .collect::<Result<Vec<_>, VolumeHeatmapError>>()?;

    combine_market_tickers(answers)
}

async fn fetch_route_tickers(
    capability: &MarketCapability,
    route: VenueRoute,
) -> Result<RouteTickerAnswer, VolumeHeatmapError> {
    let raw_listings = capability
        .listings(&route)
        .map_err(VolumeHeatmapError::Market)?;
    let tickers = capability
        .market(route.clone())
        .all_tickers()
        .fetch()
        .await
        .map_err(VolumeHeatmapError::Market)?;

    if tickers.len() > MAX_TICKERS_PER_ROUTE {
        return Err(VolumeHeatmapError::TooManyTickers {
            route,
            count: tickers.len(),
            limit: MAX_TICKERS_PER_ROUTE,
        });
    }

    let display = capability.catalog().cached_display();
    let listings: Vec<RouteListing> = raw_listings
        .into_iter()
        .map(|entry| {
            let precision = display.listing_precision(&entry.listing);
            RouteListing {
                listing: entry.listing,
                instrument: entry.instrument,
                precision,
            }
        })
        .collect();
    let generation = capability.catalog().generation();
    let (asset_labels, asset_terms) = collect_route_assets(&generation, &listings, &tickers);

    Ok(RouteTickerAnswer {
        listings,
        asset_labels,
        asset_terms,
        tickers,
    })
}
