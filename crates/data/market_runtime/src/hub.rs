use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::AHashMap;
use config::{hub::VenuesSnapshot, secret::SecretStore};
use data_core::{
    address::EvmAddress,
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualState, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidUserFill,
        HyperliquidWalletUpdate,
    },
    instrument::{CatalogSnapshot, ListingKey},
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame,
    },
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries,
    },
    venue::{
        BINANCE_SPOT, CapabilityId, VenueId, VenueMask, VenueRoute, venue_requires_credentials,
    },
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{
    hub::TransportHub,
    proxy::router::{ProxyRouter, ProxyRouterEvent, ResolvedRoute, RouteCheck},
};
use url::Url;

use crate::{
    adapter::{
        HyperliquidWalletAdapter, MarketFeedAdapter, PerpStatsAdapter, PredictionAdapter,
        VenueAdapter, VenueContext,
    },
    catalog::CatalogStore,
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};

const IDLE_PROBE_COOLDOWN: Duration = Duration::from_secs(5);

struct IdleProbeSlot {
    cancel: Option<CancellationToken>,
    probe_id: u64,
    inflight: bool,
    last_probed_at: Option<Instant>,
    last_target_url: Option<Url>,
    last_route: Option<ResolvedRoute>,
}

impl IdleProbeSlot {
    fn new() -> Self {
        Self {
            cancel: None,
            probe_id: 0,
            inflight: false,
            last_probed_at: None,
            last_target_url: None,
            last_route: None,
        }
    }
}

struct IdleProbeController {
    slots: Mutex<[IdleProbeSlot; VenueId::ALL.len()]>,
    next_probe_id: AtomicU64,
}

impl IdleProbeController {
    fn new() -> Self {
        Self {
            slots: Mutex::new(std::array::from_fn(|_| IdleProbeSlot::new())),
            next_probe_id: AtomicU64::new(0),
        }
    }

    fn cancel_slot(&self, venue: VenueId) {
        let mut slots = self.slots.lock();
        let slot = &mut slots[venue as usize];
        if let Some(cancel) = slot.cancel.take() {
            cancel.cancel();
        }
        slot.probe_id = self.next_probe_id.fetch_add(1, Ordering::Relaxed) + 1;
        slot.inflight = false;
    }

    fn reset_slot(&self, venue: VenueId) {
        let mut slots = self.slots.lock();
        let slot = &mut slots[venue as usize];
        if let Some(cancel) = slot.cancel.take() {
            cancel.cancel();
        }
        slot.probe_id = self.next_probe_id.fetch_add(1, Ordering::Relaxed) + 1;
        slot.inflight = false;
        slot.last_probed_at = None;
        slot.last_target_url = None;
        slot.last_route = None;
    }
}

struct MarketHubRuntime {
    adapters: AHashMap<VenueId, Arc<dyn VenueAdapter>>,
    ctx: VenueContext,
    loaded_mask: AtomicU8,
    venue_epochs: [AtomicU64; VenueId::ALL.len()],
    idle_probes: IdleProbeController,
}

impl MarketHubRuntime {
    fn is_loaded(&self, venue: VenueId) -> bool {
        (self.loaded_mask.load(Ordering::Acquire) & VenueMask::single(venue).bits()) != 0
    }

    fn spawn_idle_probe(self: &Arc<Self>, venue: VenueId, force: bool) {
        if force {
            self.ctx.ws_pool.remove_idle_probe_metric(venue);
        }
        if !self.is_loaded(venue) || self.ctx.ws_pool.has_active_venue_ws(venue) {
            if force {
                self.idle_probes.cancel_slot(venue);
            }
            return;
        }
        let Some(adapter) = self.adapters.get(&venue) else {
            return;
        };
        let Some(target) = adapter.probe_target(&self.ctx) else {
            if force {
                self.idle_probes.cancel_slot(venue);
            }
            return;
        };

        let now = Instant::now();
        let probe_cancel = self.ctx.ws_pool.venue_token(venue).child_token();
        let resolved_route = self
            .ctx
            .transport
            .router()
            .resolve(&target.route_key, &target.url)
            .ok();
        let my_id;
        let expected_epoch;
        {
            let mut slots = self.idle_probes.slots.lock();
            if !self.is_loaded(venue) || self.ctx.ws_pool.has_active_venue_ws(venue) {
                return;
            }
            let slot = &mut slots[venue as usize];
            if !force
                && (slot.inflight
                    || slot
                        .last_probed_at
                        .is_some_and(|t| now.saturating_duration_since(t) < IDLE_PROBE_COOLDOWN))
            {
                return;
            }
            if force && let Some(cancel) = slot.cancel.take() {
                cancel.cancel();
            }
            my_id = self
                .idle_probes
                .next_probe_id
                .fetch_add(1, Ordering::Relaxed)
                + 1;
            slot.cancel = Some(probe_cancel.clone());
            slot.probe_id = my_id;
            slot.inflight = true;
            slot.last_probed_at = Some(now);
            slot.last_target_url = Some(target.url.clone());
            slot.last_route = resolved_route;
            expected_epoch = self.venue_epochs[venue as usize].load(Ordering::Acquire);
        }

        let runtime_ref = Arc::clone(self);
        self.ctx.runtime.spawn(async move {
            let res = runtime_ref
                .ctx
                .transport
                .prober()
                .probe(&target.route_key, &target.url, &probe_cancel)
                .await;
            {
                let mut slots = runtime_ref.idle_probes.slots.lock();
                let slot = &mut slots[venue as usize];
                if slot.probe_id == my_id {
                    slot.inflight = false;
                    slot.cancel = None;
                }
            }
            if let Ok(sample) = res
                && !probe_cancel.is_cancelled()
                && runtime_ref.venue_epochs[venue as usize].load(Ordering::Acquire)
                    == expected_epoch
                && runtime_ref.is_loaded(venue)
                && !runtime_ref.ctx.ws_pool.has_active_venue_ws(venue)
            {
                runtime_ref.ctx.ws_pool.upsert_idle_probe_metric(
                    venue,
                    WsConnectionMetrics {
                        id: format_smolstr!("{}:probe", venue.as_str()),
                        label: target.label,
                        short_label: target.short_label,
                        scope: SmolStr::new_static("probe"),
                        kind: WsMetricKind::IdleProbe,
                        state: WsConnectionState::Connected,
                        rtt_ms: Some(sample.rtt_ms),
                        updated_at: UnixMillis::now(),
                    },
                );
            }
        });
    }

    fn idle_probe_route_changed(&self, venue: VenueId, router: &ProxyRouter) -> bool {
        if !self.is_loaded(venue) || self.ctx.ws_pool.has_active_venue_ws(venue) {
            return false;
        }
        let Some(adapter) = self.adapters.get(&venue) else {
            return false;
        };
        let Some(target) = adapter.probe_target(&self.ctx) else {
            return false;
        };
        let mut slots = self.idle_probes.slots.lock();
        let slot = &mut slots[venue as usize];
        if slot.last_target_url.as_ref() != Some(&target.url) {
            return true;
        }
        match slot.last_route.as_mut() {
            None => slot.inflight || slot.last_probed_at.is_some(),
            Some(active) => match router.check_route(&target.route_key, &target.url, active) {
                RouteCheck::Unchanged => false,
                RouteCheck::MetadataUpdated(next) => {
                    *active = next;
                    false
                }
                RouteCheck::Changed => true,
            },
        }
    }
}

pub struct MarketHub {
    shared: Arc<MarketHubRuntime>,
    catalog: Arc<CatalogStore>,
    states: Mutex<AHashMap<VenueId, VenueLoadState>>,
    states_tx: watch::Sender<Arc<[(VenueId, VenueLoadState)]>>,
    load_cancels: Mutex<AHashMap<VenueId, (u64, CancellationToken)>>,
    next_load_id: AtomicU64,
    active_load_ids: [AtomicU64; VenueId::ALL.len()],
    venue_commits: [Mutex<()>; VenueId::ALL.len()],
}

impl MarketHub {
    pub fn new(
        runtime: Handle,
        transport: Arc<TransportHub>,
        venues_config: watch::Receiver<Arc<VenuesSnapshot>>,
        secrets: Arc<dyn SecretStore>,
        adapters: Vec<Arc<dyn VenueAdapter>>,
        reconnect: ReconnectPolicy,
    ) -> Self {
        let ws_pool = Arc::new(WsConnectionPool::new(
            runtime.clone(),
            Arc::clone(&transport),
            reconnect,
        ));
        let mut adapter_map = AHashMap::with_capacity(adapters.len());
        for adapter in adapters {
            adapter_map.insert(adapter.venue_id(), adapter);
        }
        let mut states_map = AHashMap::with_capacity(VenueId::ALL.len());
        let initial_slice: Arc<[(VenueId, VenueLoadState)]> = VenueId::ALL
            .iter()
            .map(|&v| {
                states_map.insert(v, VenueLoadState::Unloaded);
                (v, VenueLoadState::Unloaded)
            })
            .collect();
        let (states_tx, _) = watch::channel(initial_slice);

        let proxy_rx = transport.router().subscribe();
        let venues_rx = venues_config.clone();
        let router_watch = Arc::clone(transport.router());
        let life_cancel = transport.lifecycle().token();
        let watch_handle = runtime.clone();

        let ctx = VenueContext {
            runtime,
            transport,
            ws_pool,
            venues_config,
            secrets,
        };
        let shared = Arc::new(MarketHubRuntime {
            adapters: adapter_map,
            ctx,
            loaded_mask: AtomicU8::new(0),
            venue_epochs: std::array::from_fn(|_| AtomicU64::new(1)),
            idle_probes: IdleProbeController::new(),
        });

        let weak_shared = Arc::downgrade(&shared);
        watch_handle.spawn(async move {
            watch_config_changes(weak_shared, router_watch, proxy_rx, venues_rx, life_cancel).await;
        });

        Self {
            shared,
            catalog: Arc::new(CatalogStore::new()),
            states: Mutex::new(states_map),
            states_tx,
            load_cancels: Mutex::new(AHashMap::with_capacity(VenueId::ALL.len())),
            next_load_id: AtomicU64::new(0),
            active_load_ids: std::array::from_fn(|_| AtomicU64::new(0)),
            venue_commits: std::array::from_fn(|_| Mutex::new(())),
        }
    }

    pub fn context(&self) -> &VenueContext {
        &self.shared.ctx
    }

    pub fn ws_pool(&self) -> &Arc<WsConnectionPool> {
        &self.shared.ctx.ws_pool
    }

    pub fn subscribe_ws_metrics(&self) -> watch::Receiver<Arc<[WsConnectionMetrics]>> {
        self.shared.ctx.ws_pool.subscribe_metrics()
    }

    fn adapter(&self, venue: VenueId) -> Result<&Arc<dyn VenueAdapter>, MarketError> {
        self.shared
            .adapters
            .get(&venue)
            .ok_or(MarketError::VenueNotLoaded(venue))
    }

    fn ensure_loaded(&self, venue: VenueId) -> Result<(), MarketError> {
        if self.shared.is_loaded(venue) {
            Ok(())
        } else {
            Err(MarketError::VenueNotLoaded(venue))
        }
    }

    fn market_feed_for(
        &self,
        route: &VenueRoute,
        cap: CapabilityId,
    ) -> Result<&dyn MarketFeedAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .market_feed()
            .ok_or_else(|| MarketError::UnsupportedCapability {
                route: route.clone(),
                capability: cap,
            })
    }

    fn perp_stats_for(
        &self,
        route: &VenueRoute,
        cap: CapabilityId,
    ) -> Result<&dyn PerpStatsAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .perp_stats()
            .ok_or_else(|| MarketError::UnsupportedCapability {
                route: route.clone(),
                capability: cap,
            })
    }

    fn prediction_for(
        &self,
        route: &VenueRoute,
        cap: CapabilityId,
    ) -> Result<&dyn PredictionAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?.prediction_feed().ok_or_else(|| {
            MarketError::UnsupportedCapability {
                route: route.clone(),
                capability: cap,
            }
        })
    }

    fn hl_wallet_for(
        &self,
        route: &VenueRoute,
    ) -> Result<&dyn HyperliquidWalletAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .hyperliquid_wallet()
            .ok_or_else(|| MarketError::UnsupportedCapability {
                route: route.clone(),
                capability: CapabilityId::Wallet,
            })
    }

    fn hl_wallet_for_routes(
        &self,
        routes: &[VenueRoute],
    ) -> Result<&dyn HyperliquidWalletAdapter, MarketError> {
        if let Some(first) = routes.first() {
            for route in routes {
                self.ensure_loaded(route.venue)?;
            }
            self.hl_wallet_for(first)
        } else {
            let route = VenueRoute::new_static(VenueId::Hyperliquid, "core-perp");
            self.hl_wallet_for(&route)
        }
    }

    fn set_state(&self, venue: VenueId, next: VenueLoadState) {
        let mut guard = self.states.lock();
        guard.insert(venue, next);
        let snap: Arc<[(VenueId, VenueLoadState)]> = VenueId::ALL
            .iter()
            .map(|&v| {
                (
                    v,
                    guard.get(&v).cloned().unwrap_or(VenueLoadState::Unloaded),
                )
            })
            .collect();
        self.states_tx.send_replace(snap);
    }
}

async fn watch_config_changes(
    shared: Weak<MarketHubRuntime>,
    router: Arc<ProxyRouter>,
    mut proxy_rx: watch::Receiver<ProxyRouterEvent>,
    mut venues_rx: watch::Receiver<Arc<VenuesSnapshot>>,
    cancel: CancellationToken,
) {
    let mut prev_venues: Arc<VenuesSnapshot> = venues_rx.borrow().clone();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            Ok(()) = proxy_rx.changed() => {
                let Some(hub) = shared.upgrade() else {
                    return;
                };
                let _ = proxy_rx.borrow_and_update();
                hub.ctx.transport.evict_stale();
                let mut invalidated = hub.ctx.ws_pool.invalidate_stale_routes(&router);
                for adapter in hub.adapters.values() {
                    if adapter.on_proxy_changed(&hub.ctx) {
                        invalidated.insert(adapter.venue_id());
                    }
                }
                for venue in VenueId::ALL {
                    if invalidated.contains(venue) || hub.idle_probe_route_changed(venue, &router) {
                        hub.ctx.ws_pool.remove_idle_probe_metric(venue);
                        hub.spawn_idle_probe(venue, true);
                    }
                }
            }
            Ok(()) = venues_rx.changed() => {
                let Some(hub) = shared.upgrade() else {
                    return;
                };
                let next = venues_rx.borrow_and_update().clone();
                if prev_venues.settings.binance_spot_ws != next.settings.binance_spot_ws {
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Binance,
                        StreamCloseReason::RouteChanged,
                        |k| k.scope == BINANCE_SPOT,
                    );
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Binance);
                    hub.spawn_idle_probe(VenueId::Binance, true);
                }
                if prev_venues.settings.okx_region != next.settings.okx_region {
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Okx,
                        StreamCloseReason::RouteChanged,
                        |_| true,
                    );
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Okx);
                    hub.spawn_idle_probe(VenueId::Okx, true);
                }
                let lb_region_changed =
                    prev_venues.settings.longbridge_region != next.settings.longbridge_region;
                let lb_creds_changed = prev_venues.settings.longbridge_has_credentials
                    != next.settings.longbridge_has_credentials
                    || prev_venues.longbridge_credentials_generation
                        != next.longbridge_credentials_generation;
                if lb_region_changed || lb_creds_changed {
                    let reason = if lb_creds_changed {
                        StreamCloseReason::Authentication
                    } else {
                        StreamCloseReason::RouteChanged
                    };
                    if let Some(adapter) = hub.adapters.get(&VenueId::Longbridge) {
                        adapter.on_venue_config_changed(&hub.ctx, reason);
                    }
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Longbridge,
                        reason,
                        |_| true,
                    );
                }
                if lb_region_changed {
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Longbridge);
                    hub.spawn_idle_probe(VenueId::Longbridge, true);
                }
                prev_venues = next;
            }
        }
    }
}

impl VenueDirectory for MarketHub {
    fn venues(&self) -> Vec<VenueId> {
        VenueId::ALL
            .iter()
            .copied()
            .filter(|v| self.shared.adapters.contains_key(v))
            .collect()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.states
            .lock()
            .get(&venue)
            .cloned()
            .unwrap_or(VenueLoadState::Unloaded)
    }

    fn is_loaded(&self, venue: VenueId) -> bool {
        self.shared.is_loaded(venue)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.states_tx.subscribe()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        if !venue_requires_credentials(venue) {
            return false;
        }
        !self
            .shared
            .ctx
            .venues_config
            .borrow()
            .settings
            .longbridge_has_credentials
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        Box::pin(async move {
            let adapter = Arc::clone(self.adapter(venue)?);
            let load_id;
            let load_epoch;
            let was_loaded;
            let token = self.shared.ctx.transport.lifecycle().token().child_token();

            {
                let _commit = self.venue_commits[venue as usize].lock();
                load_epoch = self.shared.venue_epochs[venue as usize].load(Ordering::Acquire);
                was_loaded = self.is_loaded(venue);

                if self.needs_credentials(venue) {
                    let err = MarketError::CredentialsRequired(venue);
                    if !was_loaded {
                        self.set_state(venue, VenueLoadState::Failed(err.clone()));
                    }
                    return Err(err);
                }

                load_id = self.next_load_id.fetch_add(1, Ordering::Relaxed) + 1;
                self.active_load_ids[venue as usize].store(load_id, Ordering::Release);
                let mut cancels = self.load_cancels.lock();
                if let Some((_, prev)) = cancels.insert(venue, (load_id, token.clone())) {
                    prev.cancel();
                }
                drop(cancels);
                self.set_state(venue, VenueLoadState::Loading);
            }

            let res = adapter.load_catalog(&self.shared.ctx, &token).await;

            let _commit = self.venue_commits[venue as usize].lock();
            {
                let mut cancels = self.load_cancels.lock();
                if cancels.get(&venue).is_some_and(|(id, _)| *id == load_id) {
                    cancels.remove(&venue);
                }
            }
            let is_current_load =
                self.active_load_ids[venue as usize].load(Ordering::Acquire) == load_id;
            let epoch_changed =
                self.shared.venue_epochs[venue as usize].load(Ordering::Acquire) != load_epoch;

            match res {
                Ok(loaded) => {
                    if epoch_changed || token.is_cancelled() || !is_current_load {
                        return Err(MarketError::Cancelled);
                    }
                    self.shared
                        .loaded_mask
                        .fetch_or(VenueMask::single(venue).bits(), Ordering::AcqRel);
                    self.catalog.replace_venue(venue, loaded);
                    self.set_state(venue, VenueLoadState::Loaded);
                    self.shared.spawn_idle_probe(venue, true);
                    Ok(())
                }
                Err(MarketError::Cancelled) => {
                    if epoch_changed {
                        return Err(MarketError::Cancelled);
                    }
                    if is_current_load {
                        if was_loaded && self.is_loaded(venue) {
                            self.set_state(venue, VenueLoadState::Loaded);
                        } else {
                            self.set_state(venue, VenueLoadState::Unloaded);
                        }
                    }
                    Err(MarketError::Cancelled)
                }
                Err(err) => {
                    if epoch_changed {
                        return Err(MarketError::Cancelled);
                    }
                    if is_current_load {
                        if was_loaded && self.is_loaded(venue) {
                            self.set_state(venue, VenueLoadState::Loaded);
                        } else if !token.is_cancelled() {
                            self.set_state(venue, VenueLoadState::Failed(err.clone()));
                        }
                    }
                    Err(err)
                }
            }
        })
    }

    fn cancel_load(&self, venue: VenueId) {
        let _commit = self.venue_commits[venue as usize].lock();
        if let Some((_, token)) = self.load_cancels.lock().remove(&venue) {
            token.cancel();
            let next = if self.is_loaded(venue) {
                VenueLoadState::Loaded
            } else {
                VenueLoadState::Unloaded
            };
            self.set_state(venue, next);
        }
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _commit = self.venue_commits[venue as usize].lock();
            self.shared
                .loaded_mask
                .fetch_and(!VenueMask::single(venue).bits(), Ordering::AcqRel);
            self.shared.venue_epochs[venue as usize].fetch_add(1, Ordering::AcqRel);
            self.shared.idle_probes.reset_slot(venue);
            if let Some((_, token)) = self.load_cancels.lock().remove(&venue) {
                token.cancel();
            }
            self.catalog.remove_venue(venue);
            if let Ok(adapter) = self.adapter(venue) {
                adapter.disconnect();
            }
            self.shared.ctx.ws_pool.close_venue(venue);
            self.set_state(venue, VenueLoadState::Unloaded);
        })
    }

    fn probe_idle_venues(&self) {
        for venue in VenueId::ALL {
            self.shared.spawn_idle_probe(venue, false);
        }
    }
}

impl CatalogReader for MarketHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.catalog.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.catalog.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.adapter(route.venue)?.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.adapter(route.venue)?.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.adapter(route.venue)?.order_book_depth(route)
    }
}

impl MarketDataSource for MarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&query.listing.route, CapabilityId::Candlesticks)?;
            feed.candles(&self.shared.ctx, query).await
        })
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::Candlesticks)?;
            feed.subscribe_candles(&self.shared.ctx, listing, timeframe, adjustment)
                .await
        })
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::OrderBook)?;
            feed.order_book(&self.shared.ctx, listing, depth).await
        })
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::OrderBook)?;
            feed.subscribe_order_book(&self.shared.ctx, listing, depth)
                .await
        })
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::MarketTrade)?;
            feed.trades(&self.shared.ctx, listing, limit).await
        })
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::MarketTrade)?;
            feed.subscribe_trades(&self.shared.ctx, listing).await
        })
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&route, CapabilityId::ForceOrder)?;
            feed.subscribe_force_orders(&self.shared.ctx, route).await
        })
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::Tickers)?;
            feed.ticker(&self.shared.ctx, listing).await
        })
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&route, CapabilityId::AllTickers)?;
            feed.all_tickers(&self.shared.ctx, route).await
        })
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async move {
            let feed = self.market_feed_for(&listing.route, CapabilityId::Tickers)?;
            feed.subscribe_ticker(&self.shared.ctx, listing).await
        })
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async move {
            let stats = self.perp_stats_for(&query.listing.route, CapabilityId::OpenInterest)?;
            stats.open_interest(&self.shared.ctx, query).await
        })
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let stats =
                self.perp_stats_for(&query.listing.route, CapabilityId::TopTraderAccountRatio)?;
            stats
                .top_trader_account_ratio(&self.shared.ctx, query)
                .await
        })
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let stats =
                self.perp_stats_for(&query.listing.route, CapabilityId::TopTraderPositionRatio)?;
            stats
                .top_trader_position_ratio(&self.shared.ctx, query)
                .await
        })
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let stats =
                self.perp_stats_for(&query.listing.route, CapabilityId::LongShortAccountRatio)?;
            stats
                .long_short_account_ratio(&self.shared.ctx, query)
                .await
        })
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async move {
            let stats = self.perp_stats_for(&query.listing.route, CapabilityId::TakerVolume)?;
            stats.taker_volume(&self.shared.ctx, query).await
        })
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        Box::pin(async move {
            let route = VenueRoute::new_static(query.venue, "predict");
            let pred = self.prediction_for(&route, CapabilityId::PredictionEvents)?;
            pred.prediction_events(&self.shared.ctx, query).await
        })
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        Box::pin(async move {
            let pred = self.prediction_for(&event.route, CapabilityId::PredictionEvents)?;
            pred.prediction_event(&self.shared.ctx, event).await
        })
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        Box::pin(async move {
            let pred = self.prediction_for(&event.route, CapabilityId::PredictionEvents)?;
            pred.prediction_series(&self.shared.ctx, event, legs, range)
                .await
        })
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async move {
            let pred = self.prediction_for(&event.route, CapabilityId::PredictionEvents)?;
            pred.subscribe_prediction_series(&self.shared.ctx, event, legs)
                .await
        })
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        Box::pin(async move {
            let pred = self.prediction_for(&event.route, CapabilityId::PredictionOrderBook)?;
            pred.prediction_order_book(&self.shared.ctx, event, legs, leg)
                .await
        })
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        Box::pin(async move {
            let pred = self.prediction_for(&event.route, CapabilityId::PredictionOrderBook)?;
            pred.subscribe_prediction_order_book(&self.shared.ctx, event, legs, leg)
                .await
        })
    }
}

impl HyperliquidWalletSource for MarketHub {
    fn spot_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for(&route)?;
            hl.spot_state(&self.shared.ctx, route, address).await
        })
    }

    fn perpetual_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for(&route)?;
            hl.perpetual_state(&self.shared.ctx, route, address).await
        })
    }

    fn spot_pairs(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for(&route)?;
            hl.spot_pairs(&self.shared.ctx, route).await
        })
    }

    fn open_orders(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for(&route)?;
            hl.open_orders(&self.shared.ctx, route, address).await
        })
    }

    fn historical_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.historical_orders(&self.shared.ctx, routes, address)
                .await
        })
    }

    fn user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.user_fills(&self.shared.ctx, routes, address, aggregate_by_time)
                .await
        })
    }

    fn user_fills_by_time(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.user_fills_by_time(&self.shared.ctx, routes, address, start, end)
                .await
        })
    }

    fn user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.user_ledger(&self.shared.ctx, routes, address, start)
                .await
        })
    }

    fn subscribe_user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.subscribe_user_fills(&self.shared.ctx, routes, address)
                .await
        })
    }

    fn subscribe_user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.subscribe_user_ledger(&self.shared.ctx, routes, address)
                .await
        })
    }

    fn subscribe_fast_contexts(
        &self,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let hl = self.hl_wallet_for_routes(&routes)?;
            hl.subscribe_fast_contexts(&self.shared.ctx, routes).await
        })
    }
}
