use std::{sync::Arc, time::Duration};

use ahash::AHashMap;
use futures::future::try_join_all;
use market_model::{
    error::MarketError,
    instrument::ListingInfo,
    ports::{CatalogReader, MarketDataSource},
    venue::{VenueId, VenueRoute},
};
use tokio::{
    runtime::Handle,
    sync::mpsc,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamEpoch, StreamScope, WidgetChannel};

use crate::model::{
    HeatmapTile, HeatmapTiming, MAX_TICKERS_PER_ROUTE, RouteTickerAnswer, VenueSpotSnapshot,
    VolumeHeatmapError, combine_venue_snapshots, parse_venue_spot_snapshot, unix_millis_now,
};

#[derive(Clone, Debug)]
pub enum VolumeHeatmapEvent {
    Loading {
        venues: Vec<VenueId>,
    },
    Snapshot {
        venues: Vec<VenueId>,
        tiles: Arc<[HeatmapTile]>,
        venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
        next_refresh_at_ms: i64,
    },
    CountdownTick {
        venues: Vec<VenueId>,
        remaining_ms: i64,
    },
    Failed {
        venues: Vec<VenueId>,
        error: VolumeHeatmapError,
    },
}

struct PollDeps {
    catalog: Arc<dyn CatalogReader>,
    market: Arc<dyn MarketDataSource>,
    timing: HeatmapTiming,
}

pub struct VolumeHeatmapService {
    catalog: Arc<dyn CatalogReader>,
    market: Arc<dyn MarketDataSource>,
    timing: HeatmapTiming,
    channel: WidgetChannel<VolumeHeatmapEvent>,
    scope: StreamScope<()>,
    refresh_tx: Option<mpsc::Sender<()>>,
}

impl VolumeHeatmapService {
    pub fn new(
        catalog: Arc<dyn CatalogReader>,
        market: Arc<dyn MarketDataSource>,
        timing: HeatmapTiming,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(64, dispatcher);
        let scope = StreamScope::new(runtime);
        Self {
            catalog,
            market,
            timing,
            channel,
            scope,
            refresh_tx: None,
        }
    }

    pub fn start_venues(
        &mut self,
        venues: Vec<VenueId>,
        route_map: Vec<(VenueId, Vec<VenueRoute>)>,
        cached: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    ) -> StreamEpoch {
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let (refresh_tx, refresh_rx) = mpsc::channel(1);
        self.refresh_tx = Some(refresh_tx);

        let deps = PollDeps {
            catalog: Arc::clone(&self.catalog),
            market: Arc::clone(&self.market),
            timing: self.timing,
        };
        self.scope
            .start_or_replace((), move |_scope_epoch, cancel| {
                run_venues_poll(deps, venues, route_map, cached, refresh_rx, sender, cancel)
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

async fn run_venues_poll(
    deps: PollDeps,
    venues: Vec<VenueId>,
    route_map: Vec<(VenueId, Vec<VenueRoute>)>,
    mut venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    mut refresh_rx: mpsc::Receiver<()>,
    sender: ChannelSender<VolumeHeatmapEvent>,
    cancel: CancellationToken,
) {
    let mut state = run_refresh_round(
        &deps,
        &venues,
        &route_map,
        &mut venue_cache,
        true,
        &sender,
        &cancel,
    )
    .await;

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
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_refresh) => {
                        state = run_refresh_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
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
                                venues: venues.clone(),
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
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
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
    deps: &PollDeps,
    venues: &[VenueId],
    route_map: &[(VenueId, Vec<VenueRoute>)],
    venue_cache: &mut AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    use_cache: bool,
    sender: &ChannelSender<VolumeHeatmapEvent>,
    cancel: &CancellationToken,
) -> RoundOutcome {
    let mut missing: Vec<(VenueId, &[VenueRoute])> = Vec::with_capacity(venues.len());
    for &venue in venues {
        if use_cache && venue_cache.contains_key(&venue) {
            continue;
        }
        let routes = route_map
            .iter()
            .find(|(v, _)| *v == venue)
            .map_or(&[][..], |(_, r)| r.as_slice());
        missing.push((venue, routes));
    }

    let refresh_interval = deps.timing.refresh_interval.max(Duration::from_millis(1));
    if missing.is_empty() {
        return emit_combined_snapshot(venues, venue_cache, refresh_interval, sender).await;
    }

    if sender
        .send_event(VolumeHeatmapEvent::Loading {
            venues: venues.to_vec(),
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }

    let attempt_timeout = deps.timing.attempt_timeout.max(Duration::from_millis(1));
    let started = Instant::now();
    let fetch_fut = try_join_all(missing.into_iter().map(|(venue, routes)| {
        fetch_and_parse_venue(deps.catalog.as_ref(), deps.market.as_ref(), venue, routes)
    }));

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
                    venues: venues.to_vec(),
                    error: VolumeHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
        Ok(Ok(fetched)) => {
            if !use_cache {
                venue_cache.clear();
            }
            for snap in fetched {
                venue_cache.insert(snap.venue, Arc::new(snap));
            }
            emit_combined_snapshot(venues, venue_cache, refresh_interval, sender).await
        }
        Ok(Err(error)) => {
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed {
                    venues: venues.to_vec(),
                    error,
                })
                .await;
            RoundOutcome::Waiting
        }
        Err(_) => {
            let seconds = attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed {
                    venues: venues.to_vec(),
                    error: VolumeHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
    }
}

async fn emit_combined_snapshot(
    venues: &[VenueId],
    venue_cache: &AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    refresh_interval: Duration,
    sender: &ChannelSender<VolumeHeatmapEvent>,
) -> RoundOutcome {
    let mut snapshots = Vec::with_capacity(venues.len());
    for &venue in venues {
        let Some(snap) = venue_cache.get(&venue) else {
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed {
                    venues: venues.to_vec(),
                    error: VolumeHeatmapError::Market(MarketError::VenueNotLoaded(venue)),
                })
                .await;
            return RoundOutcome::Waiting;
        };
        snapshots.push(Arc::clone(snap));
    }

    match combine_venue_snapshots(venues, &snapshots) {
        Ok(tiles) => {
            let next_refresh = Instant::now() + refresh_interval;
            let next_refresh_at_ms = unix_millis_now()
                .saturating_add(refresh_interval.as_millis().min(i64::MAX as u128) as i64);
            if sender
                .send_event(VolumeHeatmapEvent::Snapshot {
                    venues: venues.to_vec(),
                    tiles,
                    venue_cache: venue_cache.clone(),
                    next_refresh_at_ms,
                })
                .await
                .is_err()
            {
                return RoundOutcome::Stopped;
            }
            RoundOutcome::Scheduled(next_refresh)
        }
        Err(error) => {
            let _ = sender
                .send_event(VolumeHeatmapEvent::Failed {
                    venues: venues.to_vec(),
                    error,
                })
                .await;
            RoundOutcome::Waiting
        }
    }
}

async fn fetch_and_parse_venue(
    catalog: &dyn CatalogReader,
    market: &dyn MarketDataSource,
    venue: VenueId,
    routes: &[VenueRoute],
) -> Result<VenueSpotSnapshot, VolumeHeatmapError> {
    if routes.is_empty() {
        return Err(VolumeHeatmapError::Market(MarketError::VenueNotLoaded(
            venue,
        )));
    }
    let answers = try_join_all(
        routes
            .iter()
            .cloned()
            .map(|route| fetch_route_tickers(catalog, market, route)),
    )
    .await?;
    parse_venue_spot_snapshot(venue, answers)
}

async fn fetch_route_tickers(
    catalog: &dyn CatalogReader,
    market: &dyn MarketDataSource,
    route: VenueRoute,
) -> Result<RouteTickerAnswer, VolumeHeatmapError> {
    let snapshot = catalog.snapshot();
    if !snapshot.is_route_loaded(&route) {
        return Err(VolumeHeatmapError::Market(MarketError::VenueNotLoaded(
            route.venue,
        )));
    }

    let tickers = market
        .all_tickers(route.clone())
        .await
        .map_err(VolumeHeatmapError::Market)?;

    if tickers.len() > MAX_TICKERS_PER_ROUTE {
        return Err(VolumeHeatmapError::TooManyTickers {
            route,
            count: tickers.len(),
            limit: MAX_TICKERS_PER_ROUTE,
        });
    }

    let listings: Vec<ListingInfo> = snapshot.listings_for_route(&route).cloned().collect();
    Ok(RouteTickerAnswer { listings, tickers })
}
