use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use bytes::Bytes;
use data_core::{
    stream::{
        DataStream, PushOutcome, StreamCloseReason, StreamProducer, StreamState,
        data_stream_channel,
    },
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use http::HeaderMap;
use market_model::{
    error::MarketError,
    venue::{VenueId, VenueMask},
};
use parking_lot::{Mutex, RwLock};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::TransportHub,
    proxy::router::{ProxyRouter, ResolvedRoute, RouteCheck, RouteKey},
    rtt::{WsRttAction, WsRttConfig, WsRttProber},
    ws::{WsMessage, WsStream},
};
use url::Url;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct WsConnKey {
    pub venue: VenueId,
    pub scope: SmolStr,
    pub url: SmolStr,
}

const CLOSE_REASONS: [StreamCloseReason; 9] = [
    StreamCloseReason::Completed,
    StreamCloseReason::Cancelled,
    StreamCloseReason::Disconnected,
    StreamCloseReason::Authentication,
    StreamCloseReason::EntitlementRequired,
    StreamCloseReason::RouteChanged,
    StreamCloseReason::ResyncFailed,
    StreamCloseReason::Protocol,
    StreamCloseReason::ServiceClosed,
];

fn decode_close_reason(raw: u8) -> StreamCloseReason {
    CLOSE_REASONS
        .get(raw as usize)
        .copied()
        .unwrap_or(StreamCloseReason::Cancelled)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeepaliveSpec {
    pub interval: Duration,
    pub send_while_active: bool,
    pub payload: WsMessage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconnectPolicy {
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(8),
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    pub fn delay_for_attempt(self, attempt: u32) -> Duration {
        let shift = attempt.min(16);
        let factor = 1u32 << shift;
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }

    pub const fn allows_attempt(self, attempt: u32) -> bool {
        match self.max_attempts {
            Some(max) => attempt < max,
            None => true,
        }
    }
}

struct RegisteredSub {
    resubscribe_payload: Option<WsMessage>,
    producer: StreamProducer<WsMessage>,
}

enum SessionCmd {
    Send {
        msg: WsMessage,
        reply: oneshot::Sender<Result<(), MarketError>>,
    },
    RegisterSub {
        id: u64,
        resubscribe_payload: Option<WsMessage>,
        producer: StreamProducer<WsMessage>,
    },
    UnregisterSub {
        id: u64,
        unsubscribe_payload: Option<WsMessage>,
    },
}

pub struct WsSession {
    key: WsConnKey,
    route_key: RouteKey,
    url: Url,
    active_route: Arc<Mutex<ResolvedRoute>>,
    close_reason: Arc<AtomicU8>,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
    cancel: CancellationToken,
    next_sub_id: AtomicU64,
}

pub struct WsSubscription {
    id: u64,
    unsubscribe_payload: Option<WsMessage>,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
    stream: DataStream<WsMessage>,
}

impl WsSubscription {
    pub fn into_parts(self) -> (DataStream<WsMessage>, WsSubscriptionGuard) {
        let guard = WsSubscriptionGuard {
            id: self.id,
            unsubscribe_payload: self.unsubscribe_payload,
            cmd_tx: self.cmd_tx,
        };
        (self.stream, guard)
    }

    pub fn stream_mut(&mut self) -> &mut DataStream<WsMessage> {
        &mut self.stream
    }
}

pub struct WsSubscriptionGuard {
    id: u64,
    unsubscribe_payload: Option<WsMessage>,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
}

impl Drop for WsSubscriptionGuard {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SessionCmd::UnregisterSub {
            id: self.id,
            unsubscribe_payload: self.unsubscribe_payload.take(),
        });
    }
}

impl WsSession {
    pub fn key(&self) -> &WsConnKey {
        &self.key
    }

    pub fn active_route(&self) -> ResolvedRoute {
        self.active_route.lock().clone()
    }

    pub fn is_closed(&self) -> bool {
        self.cancel.is_cancelled() || self.cmd_tx.is_closed()
    }

    pub fn close_with_reason(&self, reason: StreamCloseReason) {
        self.close_reason.store(reason as u8, Ordering::Release);
        self.cancel.cancel();
    }

    pub fn close(&self) {
        self.cancel.cancel();
    }

    pub async fn send(&self, msg: WsMessage) -> Result<(), MarketError> {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SessionCmd::Send { msg, reply: tx })
            .is_err()
        {
            return Err(MarketError::ServiceClosed);
        }
        rx.await.unwrap_or(Err(MarketError::ServiceClosed))
    }

    pub fn subscribe(
        &self,
        capacity: usize,
        resubscribe_payload: Option<WsMessage>,
        unsubscribe_payload: Option<WsMessage>,
    ) -> Result<WsSubscription, MarketError> {
        if self.is_closed() {
            return Err(MarketError::ServiceClosed);
        }
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (producer, stream) = data_stream_channel(capacity);
        let _ = self.cmd_tx.send(SessionCmd::RegisterSub {
            id,
            resubscribe_payload,
            producer,
        });
        Ok(WsSubscription {
            id,
            unsubscribe_payload,
            cmd_tx: self.cmd_tx.clone(),
            stream,
        })
    }
}

impl Drop for WsSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct TrackerInner {
    entries: AHashMap<SmolStr, WsConnectionMetrics>,
    idle_probes: [Option<WsConnectionMetrics>; VenueId::ALL.len()],
    last_published: Arc<[WsConnectionMetrics]>,
}

struct WsMetricsTracker {
    inner: Mutex<TrackerInner>,
    tx: watch::Sender<Arc<[WsConnectionMetrics]>>,
}

impl WsMetricsTracker {
    fn new() -> Self {
        let initial: Arc<[WsConnectionMetrics]> = Arc::from([]);
        let (tx, _) = watch::channel(Arc::clone(&initial));
        Self {
            inner: Mutex::new(TrackerInner {
                entries: AHashMap::new(),
                idle_probes: std::array::from_fn(|_| None),
                last_published: initial,
            }),
            tx,
        }
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[WsConnectionMetrics]>> {
        self.tx.subscribe()
    }

    fn publish_locked(inner: &mut TrackerInner, tx: &watch::Sender<Arc<[WsConnectionMetrics]>>) {
        let mut active_mask = VenueMask::EMPTY;
        for metric in inner.entries.values() {
            if metric.kind == WsMetricKind::ActiveStream
                && let Some(venue) = venue_from_metric_id(&metric.id)
            {
                active_mask.insert(venue);
            }
        }
        let mut list = Vec::with_capacity(inner.entries.len() + VenueId::ALL.len());
        list.extend(inner.entries.values().cloned());
        for (idx, probe) in inner.idle_probes.iter().enumerate() {
            let venue = VenueId::ALL[idx];
            if !active_mask.contains(venue)
                && let Some(metric) = probe
            {
                list.push(metric.clone());
            }
        }
        list.sort_by(|a, b| a.id.cmp(&b.id));
        if !metrics_slice_semantically_eq(&list, &inner.last_published) {
            let next: Arc<[WsConnectionMetrics]> = Arc::from(list);
            inner.last_published = Arc::clone(&next);
            let _ = tx.send_replace(next);
        }
    }

    fn upsert(&self, metric: WsConnectionMetrics) {
        let mut guard = self.inner.lock();
        guard.entries.insert(metric.id.clone(), metric);
        Self::publish_locked(&mut guard, &self.tx);
    }

    fn remove(&self, id: &str) {
        let mut guard = self.inner.lock();
        if guard.entries.remove(id).is_some() {
            Self::publish_locked(&mut guard, &self.tx);
        }
    }

    fn upsert_idle_probe(&self, venue: VenueId, metric: WsConnectionMetrics) {
        let mut guard = self.inner.lock();
        guard.idle_probes[venue as usize] = Some(metric);
        Self::publish_locked(&mut guard, &self.tx);
    }

    fn remove_idle_probe(&self, venue: VenueId) {
        let mut guard = self.inner.lock();
        if guard.idle_probes[venue as usize].take().is_some() {
            Self::publish_locked(&mut guard, &self.tx);
        }
    }

    fn has_active_stream(&self, venue: VenueId) -> bool {
        let guard = self.inner.lock();
        guard.entries.values().any(|metric| {
            metric.kind == WsMetricKind::ActiveStream
                && venue_from_metric_id(&metric.id) == Some(venue)
        })
    }

    fn remove_venue(&self, venue: VenueId) {
        let prefix = format_smolstr!("{}:", venue.as_str());
        let mut guard = self.inner.lock();
        let prev_len = guard.entries.len();
        guard
            .entries
            .retain(|id, _| !id.starts_with(prefix.as_str()));
        let had_idle = guard.idle_probes[venue as usize].take().is_some();
        if guard.entries.len() != prev_len || had_idle {
            Self::publish_locked(&mut guard, &self.tx);
        }
    }
}

fn venue_from_metric_id(id: &str) -> Option<VenueId> {
    let (prefix, _) = id.split_once(':')?;
    VenueId::ALL
        .into_iter()
        .find(|venue| venue.as_str() == prefix)
}

fn metrics_slice_semantically_eq(a: &[WsConnectionMetrics], b: &[WsConnectionMetrics]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.id == y.id
                && x.label == y.label
                && x.short_label == y.short_label
                && x.scope == y.scope
                && x.kind == y.kind
                && x.state == y.state
                && x.rtt_ms == y.rtt_ms
        })
}

fn venue_metric_labels(venue: VenueId) -> (&'static str, &'static str) {
    match venue {
        VenueId::Binance => ("Binance", "BN"),
        VenueId::Okx => ("OKX", "OKX"),
        VenueId::Hyperliquid => ("Hyperliquid", "HL"),
        VenueId::Longbridge => ("Longbridge", "LB"),
        VenueId::Polymarket => ("Polymarket", "PM"),
    }
}

fn build_conn_metric(
    id: &SmolStr,
    key: &WsConnKey,
    kind: WsMetricKind,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    let (label, short_label) = venue_metric_labels(key.venue);
    WsConnectionMetrics {
        id: id.clone(),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(short_label),
        scope: key.scope.clone(),
        kind,
        state,
        rtt_ms,
        updated_at: UnixMillis::now(),
    }
}

struct InflightDial {
    route_key: RouteKey,
    url: Url,
    resolved_route: ResolvedRoute,
    cancel: CancellationToken,
}

enum SlotState {
    Empty,
    Connecting(InflightDial),
    Connected(Arc<WsSession>),
}

struct SlotEntry {
    connect_lock: tokio::sync::Mutex<()>,
    state: Mutex<SlotState>,
}

struct ConnectingGuard<'a> {
    slot: &'a SlotEntry,
    armed: bool,
}

impl Drop for ConnectingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.slot.state.lock();
            if matches!(*state, SlotState::Connecting(_)) {
                *state = SlotState::Empty;
            }
        }
    }
}

pub struct WsConnectionPool {
    runtime: Handle,
    transport: Arc<TransportHub>,
    reconnect: ReconnectPolicy,
    rtt_config: WsRttConfig,
    slots: RwLock<AHashMap<WsConnKey, Arc<SlotEntry>>>,
    metrics: Arc<WsMetricsTracker>,
    venue_epochs: [AtomicU64; VenueId::ALL.len()],
    venue_tokens: [Mutex<CancellationToken>; VenueId::ALL.len()],
    next_prober_seed: AtomicU64,
}

impl WsConnectionPool {
    pub fn new(runtime: Handle, transport: Arc<TransportHub>, reconnect: ReconnectPolicy) -> Self {
        let life_token = transport.lifecycle().token();
        let venue_epochs = std::array::from_fn(|_| AtomicU64::new(1));
        let venue_tokens = std::array::from_fn(|_| Mutex::new(life_token.child_token()));
        Self {
            runtime,
            transport,
            reconnect,
            rtt_config: WsRttConfig::market_default(),
            slots: RwLock::new(AHashMap::new()),
            metrics: Arc::new(WsMetricsTracker::new()),
            venue_epochs,
            venue_tokens,
            next_prober_seed: AtomicU64::new(1),
        }
    }

    pub fn with_rtt_config(mut self, rtt_config: WsRttConfig) -> Self {
        self.rtt_config = rtt_config;
        self
    }

    pub fn venue_epoch(&self, venue: VenueId) -> u64 {
        self.venue_epochs[venue as usize].load(Ordering::Acquire)
    }

    pub fn venue_token(&self, venue: VenueId) -> CancellationToken {
        self.venue_tokens[venue as usize].lock().clone()
    }

    pub fn subscribe_metrics(&self) -> watch::Receiver<Arc<[WsConnectionMetrics]>> {
        self.metrics.subscribe()
    }

    pub fn upsert_external_metric(&self, metric: WsConnectionMetrics) {
        self.metrics.upsert(metric);
    }

    pub fn remove_external_metric(&self, id: &str) {
        self.metrics.remove(id);
    }

    pub fn upsert_idle_probe_metric(&self, venue: VenueId, metric: WsConnectionMetrics) {
        self.metrics.upsert_idle_probe(venue, metric);
    }

    pub fn remove_idle_probe_metric(&self, venue: VenueId) {
        self.metrics.remove_idle_probe(venue);
    }

    pub fn has_active_venue_ws(&self, venue: VenueId) -> bool {
        let has_slot = {
            let slots = self.slots.read();
            slots.iter().any(|(key, entry)| {
                key.venue == venue
                    && match &*entry.state.lock() {
                        SlotState::Empty => false,
                        SlotState::Connecting(_) => true,
                        SlotState::Connected(s) => !s.is_closed(),
                    }
            })
        };
        has_slot || self.metrics.has_active_stream(venue)
    }

    pub fn active_sessions(&self) -> usize {
        let slots = self.slots.read();
        slots
            .values()
            .filter(|entry| match &*entry.state.lock() {
                SlotState::Empty => false,
                SlotState::Connecting(_) => true,
                SlotState::Connected(s) => !s.is_closed(),
            })
            .count()
    }

    pub async fn get_or_connect(
        &self,
        key: WsConnKey,
        route_key: RouteKey,
        headers: HeaderMap,
        keepalive: Option<KeepaliveSpec>,
        cancel: &CancellationToken,
    ) -> Result<Arc<WsSession>, MarketError> {
        let epoch_before = self.venue_epoch(key.venue);
        let venue_token = self.venue_token(key.venue);
        if cancel.is_cancelled() || venue_token.is_cancelled() {
            return Err(MarketError::Cancelled);
        }

        let url = Url::parse(key.url.as_str()).map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("invalid websocket url"),
        })?;

        loop {
            if cancel.is_cancelled()
                || self.venue_epoch(key.venue) != epoch_before
                || venue_token.is_cancelled()
            {
                return Err(MarketError::Cancelled);
            }

            let slot = {
                let existing = self.slots.read().get(&key).cloned();
                match existing {
                    Some(slot) => slot,
                    None => self
                        .slots
                        .write()
                        .entry(key.clone())
                        .or_insert_with(|| {
                            Arc::new(SlotEntry {
                                connect_lock: tokio::sync::Mutex::new(()),
                                state: Mutex::new(SlotState::Empty),
                            })
                        })
                        .clone(),
                }
            };

            let _connect_guard = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                _ = venue_token.cancelled() => return Err(MarketError::Cancelled),
                guard = slot.connect_lock.lock() => guard,
            };
            if cancel.is_cancelled()
                || self.venue_epoch(key.venue) != epoch_before
                || venue_token.is_cancelled()
            {
                return Err(MarketError::Cancelled);
            }

            let precheck_registered = {
                let slots = self.slots.read();
                if !slots.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot)) {
                    false
                } else {
                    let state_guard = slot.state.lock();
                    if let SlotState::Connected(existing) = &*state_guard
                        && !existing.is_closed()
                    {
                        return Ok(Arc::clone(existing));
                    }
                    true
                }
            };
            if !precheck_registered {
                continue;
            }

            let resolved_route = self
                .transport
                .router()
                .resolve(&route_key, &url)
                .map_err(map_transport_error)?;
            let dial_cancel = venue_token.child_token();

            let registered = {
                let slots = self.slots.read();
                if !slots.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot)) {
                    false
                } else {
                    let mut state_guard = slot.state.lock();
                    *state_guard = SlotState::Connecting(InflightDial {
                        route_key: route_key.clone(),
                        url: url.clone(),
                        resolved_route,
                        cancel: dial_cancel.clone(),
                    });
                    true
                }
            };
            if !registered {
                continue;
            }

            let mut connecting_guard = ConnectingGuard {
                slot: &slot,
                armed: true,
            };

            let connect_fut = self.transport.ws_pool().connect(
                self.transport.router(),
                self.transport.lifecycle(),
                &route_key,
                url.clone(),
                headers.clone(),
                &dial_cancel,
            );
            let stream = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    dial_cancel.cancel();
                    return Err(MarketError::Cancelled);
                }
                res = connect_fut => res.map_err(map_transport_error)?,
            };

            let session_res = {
                let slots = self.slots.read();
                let still_registered = slots.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot));
                let mut state_guard = slot.state.lock();
                let stale_or_cancelled = !still_registered
                    || dial_cancel.is_cancelled()
                    || self.venue_epoch(key.venue) != epoch_before
                    || venue_token.is_cancelled();
                let route_check = if stale_or_cancelled {
                    RouteCheck::Changed
                } else {
                    self.transport
                        .router()
                        .check_route(&route_key, &url, stream.route())
                };
                match route_check {
                    RouteCheck::Changed => {
                        if matches!(*state_guard, SlotState::Connecting(_)) {
                            *state_guard = SlotState::Empty;
                        }
                        connecting_guard.armed = false;
                        Err(stream)
                    }
                    RouteCheck::Unchanged | RouteCheck::MetadataUpdated(_) => {
                        let final_route = match route_check {
                            RouteCheck::MetadataUpdated(next) => next,
                            _ => stream.route().clone(),
                        };
                        let active_route = Arc::new(Mutex::new(final_route));
                        let close_reason =
                            Arc::new(AtomicU8::new(StreamCloseReason::Cancelled as u8));
                        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
                        let session_cancel = venue_token.child_token();

                        let session = Arc::new(WsSession {
                            key: key.clone(),
                            route_key: route_key.clone(),
                            url: url.clone(),
                            active_route: Arc::clone(&active_route),
                            close_reason: Arc::clone(&close_reason),
                            cmd_tx,
                            cancel: session_cancel.clone(),
                            next_sub_id: AtomicU64::new(0),
                        });

                        let metric_id = format_smolstr!("{}:{}", key.venue.as_str(), key.scope);
                        let prober_seed = self.next_prober_seed.fetch_add(1, Ordering::Relaxed);
                        let actor_cfg = SessionActorConfig {
                            runtime: self.runtime.clone(),
                            key,
                            metric_id,
                            metrics: Arc::clone(&self.metrics),
                            active_route,
                            close_reason,
                            transport: Arc::clone(&self.transport),
                            route_key,
                            url,
                            headers,
                            keepalive,
                            reconnect: self.reconnect,
                            rtt_config: self.rtt_config,
                            prober_seed,
                        };
                        self.runtime.spawn(async move {
                            run_session_actor(actor_cfg, stream, cmd_rx, session_cancel).await;
                        });

                        *state_guard = SlotState::Connected(Arc::clone(&session));
                        connecting_guard.armed = false;
                        Ok(session)
                    }
                }
            };
            match session_res {
                Ok(session) => return Ok(session),
                Err(stream) => {
                    stream.close().await;
                    return Err(MarketError::Cancelled);
                }
            }
        }
    }

    fn remove_emptied_slots(&self, emptied_keys: &[WsConnKey]) {
        let mut removed_metrics = Vec::with_capacity(emptied_keys.len());
        {
            let mut slots = self.slots.write();
            for key in emptied_keys {
                if let Some(slot) = slots.get(key)
                    && matches!(*slot.state.lock(), SlotState::Empty)
                {
                    slots.remove(key);
                    removed_metrics.push(format_smolstr!("{}:{}", key.venue.as_str(), key.scope));
                }
            }
        }
        for id in removed_metrics {
            self.metrics.remove(&id);
        }
    }

    pub fn invalidate_stale_routes(&self, router: &ProxyRouter) -> VenueMask {
        let mut mask = VenueMask::EMPTY;
        let mut emptied_keys = Vec::new();
        {
            let slots = self.slots.read();
            for (key, entry) in slots.iter() {
                let mut state = entry.state.lock();
                match &mut *state {
                    SlotState::Empty => {}
                    SlotState::Connected(session) => {
                        let mut active = session.active_route.lock();
                        match router.check_route(&session.route_key, &session.url, &active) {
                            RouteCheck::Unchanged => {}
                            RouteCheck::MetadataUpdated(next) => {
                                *active = next;
                            }
                            RouteCheck::Changed => {
                                drop(active);
                                session.close_with_reason(StreamCloseReason::RouteChanged);
                                *state = SlotState::Empty;
                                mask.insert(key.venue);
                                emptied_keys.push(key.clone());
                            }
                        }
                    }
                    SlotState::Connecting(dial) => {
                        match router.check_route(&dial.route_key, &dial.url, &dial.resolved_route) {
                            RouteCheck::Unchanged => {}
                            RouteCheck::MetadataUpdated(next) => {
                                dial.resolved_route = next;
                            }
                            RouteCheck::Changed => {
                                dial.cancel.cancel();
                                mask.insert(key.venue);
                            }
                        }
                    }
                }
            }
        }
        if !emptied_keys.is_empty() {
            self.remove_emptied_slots(&emptied_keys);
        }
        mask
    }

    pub fn invalidate_venue_where<F>(
        &self,
        venue: VenueId,
        reason: StreamCloseReason,
        predicate: F,
    ) -> usize
    where
        F: Fn(&WsConnKey) -> bool,
    {
        let mut count = 0usize;
        let mut emptied_keys = Vec::new();
        {
            let slots = self.slots.read();
            for (key, entry) in slots.iter() {
                if key.venue != venue || !predicate(key) {
                    continue;
                }
                let mut state = entry.state.lock();
                match &mut *state {
                    SlotState::Empty => {}
                    SlotState::Connected(session) => {
                        session.close_with_reason(reason);
                        *state = SlotState::Empty;
                        emptied_keys.push(key.clone());
                        count += 1;
                    }
                    SlotState::Connecting(dial) => {
                        dial.cancel.cancel();
                        count += 1;
                    }
                }
            }
        }
        if !emptied_keys.is_empty() {
            self.remove_emptied_slots(&emptied_keys);
        }
        count
    }

    pub fn close_venue(&self, venue: VenueId) {
        self.venue_epochs[venue as usize].fetch_add(1, Ordering::AcqRel);
        let next_token = self.transport.lifecycle().token().child_token();
        let prev_token = {
            let mut guard = self.venue_tokens[venue as usize].lock();
            std::mem::replace(&mut *guard, next_token)
        };
        prev_token.cancel();

        {
            let mut slots = self.slots.write();
            slots.retain(|key, entry| {
                if key.venue != venue {
                    return true;
                }
                let mut state = entry.state.lock();
                match std::mem::replace(&mut *state, SlotState::Empty) {
                    SlotState::Empty => {}
                    SlotState::Connecting(dial) => dial.cancel.cancel(),
                    SlotState::Connected(session) => session.close(),
                }
                false
            });
        }

        self.metrics.remove_venue(venue);
    }

    pub fn close_all(&self) {
        let mut slots = self.slots.write();
        for (_, entry) in slots.drain() {
            let mut state = entry.state.lock();
            match std::mem::replace(&mut *state, SlotState::Empty) {
                SlotState::Empty => {}
                SlotState::Connecting(dial) => dial.cancel.cancel(),
                SlotState::Connected(session) => session.close(),
            }
        }
    }
}

struct SessionActorConfig {
    runtime: Handle,
    key: WsConnKey,
    metric_id: SmolStr,
    metrics: Arc<WsMetricsTracker>,
    active_route: Arc<Mutex<ResolvedRoute>>,
    close_reason: Arc<AtomicU8>,
    transport: Arc<TransportHub>,
    route_key: RouteKey,
    url: Url,
    headers: HeaderMap,
    keepalive: Option<KeepaliveSpec>,
    reconnect: ReconnectPolicy,
    rtt_config: WsRttConfig,
    prober_seed: u64,
}

async fn run_session_actor(
    cfg: SessionActorConfig,
    initial_stream: WsStream,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
    cancel: CancellationToken,
) {
    let subs: Mutex<AHashMap<u64, RegisteredSub>> = Mutex::new(AHashMap::new());
    let mut active_stream = Some(initial_stream);
    let mut attempt: u32 = 0;
    let mut conn_seq: u64 = 0;

    loop {
        if cancel.is_cancelled() {
            if let Some(stream) = active_stream.take() {
                stream.close().await;
            }
            cfg.metrics.remove(&cfg.metric_id);
            let reason = decode_close_reason(cfg.close_reason.load(Ordering::Acquire));
            close_all_subs(&subs, reason);
            return;
        }
        if let Some(mut stream) = active_stream.take() {
            attempt = 0;
            if !cancel.is_cancelled() {
                cfg.metrics.upsert(build_conn_metric(
                    &cfg.metric_id,
                    &cfg.key,
                    WsMetricKind::ActiveStream,
                    WsConnectionState::Connected,
                    None,
                ));
            }
            for sub in subs.lock().values() {
                sub.producer.set_state(StreamState::Live);
            }

            let seed = cfg
                .prober_seed
                .wrapping_add(conn_seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            conn_seq = conn_seq.wrapping_add(1);
            let disconnected =
                drive_connected_stream(&mut stream, &mut cmd_rx, &subs, &cfg, seed, &cancel).await;

            stream.close().await;
            if !disconnected || cancel.is_cancelled() {
                cfg.metrics.remove(&cfg.metric_id);
                let reason = decode_close_reason(cfg.close_reason.load(Ordering::Acquire));
                close_all_subs(&subs, reason);
                return;
            }
        }

        if !cfg.reconnect.allows_attempt(attempt) {
            cancel.cancel();
            cfg.metrics.remove(&cfg.metric_id);
            close_all_subs(&subs, StreamCloseReason::Disconnected);
            return;
        }

        if !cancel.is_cancelled() {
            cfg.metrics.upsert(build_conn_metric(
                &cfg.metric_id,
                &cfg.key,
                WsMetricKind::ActiveStream,
                WsConnectionState::Reconnecting,
                None,
            ));
        }
        for sub in subs.lock().values() {
            sub.producer.set_state(StreamState::Reconnecting {
                attempt: attempt + 1,
            });
        }

        let delay = cfg.reconnect.delay_for_attempt(attempt);
        attempt = attempt.saturating_add(1);

        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    cfg.metrics.remove(&cfg.metric_id);
                    let reason = decode_close_reason(cfg.close_reason.load(Ordering::Acquire));
                    close_all_subs(&subs, reason);
                    return;
                }
                _ = &mut sleep => break,
                Some(cmd) = cmd_rx.recv() => {
                    handle_reconnecting_cmd(cmd, attempt, &subs);
                }
            }
        }

        if let Ok(mut new_stream) = cfg
            .transport
            .ws_pool()
            .connect(
                cfg.transport.router(),
                cfg.transport.lifecycle(),
                &cfg.route_key,
                cfg.url.clone(),
                cfg.headers.clone(),
                &cancel,
            )
            .await
        {
            *cfg.active_route.lock() = new_stream.route().clone();

            let payloads: Vec<WsMessage> = subs
                .lock()
                .values()
                .filter_map(|s| s.resubscribe_payload.clone())
                .collect();

            for payload in payloads {
                let _ = send_ws_message(&mut new_stream, payload, &cancel).await;
            }
            for sub in subs.lock().values() {
                sub.producer.mark_gap();
            }
            active_stream = Some(new_stream);
        }
    }
}

fn handle_reconnecting_cmd(
    cmd: SessionCmd,
    attempt: u32,
    subs: &Mutex<AHashMap<u64, RegisteredSub>>,
) {
    match cmd {
        SessionCmd::Send { reply, .. } => {
            let _ = reply.send(Err(MarketError::Network {
                reason: SmolStr::new_static("websocket reconnecting"),
                retryable: true,
            }));
        }
        SessionCmd::RegisterSub {
            id,
            resubscribe_payload,
            producer,
        } => {
            producer.set_state(StreamState::Reconnecting { attempt });
            subs.lock().insert(
                id,
                RegisteredSub {
                    resubscribe_payload,
                    producer,
                },
            );
        }
        SessionCmd::UnregisterSub { id, .. } => {
            subs.lock().remove(&id);
        }
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn drive_connected_stream(
    stream: &mut WsStream,
    cmd_rx: &mut mpsc::UnboundedReceiver<SessionCmd>,
    subs: &Mutex<AHashMap<u64, RegisteredSub>>,
    cfg: &SessionActorConfig,
    seed: u64,
    cancel: &CancellationToken,
) -> bool {
    let conn_cancel = cancel.child_token();
    let _conn_guard = CancelOnDrop(conn_cancel.clone());
    let mut prober = WsRttProber::new(cfg.rtt_config, seed, std::time::Instant::now());
    let (fallback_tx, mut fallback_rx) = mpsc::channel::<Result<u32, ()>>(1);
    let mut keepalive_state = cfg
        .keepalive
        .as_ref()
        .map(|ka| (ka, tokio::time::Instant::now() + ka.interval));

    loop {
        let keepalive_sleep = async {
            match keepalive_state {
                Some((ka, deadline)) => {
                    tokio::time::sleep_until(deadline).await;
                    ka
                }
                None => std::future::pending::<&KeepaliveSpec>().await,
            }
        };
        let rtt_sleep = async {
            match prober.next_deadline() {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => return false,
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    SessionCmd::Send { msg, reply } => {
                        let res = send_ws_message(stream, msg, cancel).await;
                        let _ = reply.send(res);
                    }
                    SessionCmd::RegisterSub { id, resubscribe_payload, producer } => {
                        producer.set_state(StreamState::Live);
                        let payload_opt = resubscribe_payload.clone();
                        subs.lock().insert(id, RegisteredSub { resubscribe_payload, producer });
                        if let Some(payload) = payload_opt {
                            let _ = send_ws_message(stream, payload, cancel).await;
                        }
                    }
                    SessionCmd::UnregisterSub { id, unsubscribe_payload } => {
                        subs.lock().remove(&id);
                        if let Some(payload) = unsubscribe_payload {
                            let _ = send_ws_message(stream, payload, cancel).await;
                        }
                    }
                }
            }
            Some(res) = fallback_rx.recv() => {
                let now = std::time::Instant::now();
                let update = match res {
                    Ok(ms) => prober.on_fallback_rtt(ms, now),
                    Err(()) => prober.on_fallback_failed(now),
                };
                if update.changed && !cancel.is_cancelled() {
                    cfg.metrics.upsert(build_conn_metric(
                        &cfg.metric_id,
                        &cfg.key,
                        WsMetricKind::ActiveStream,
                        WsConnectionState::Connected,
                        update.rtt_ms,
                    ));
                }
            }
            ka = keepalive_sleep => {
                let sent_at = tokio::time::Instant::now();
                keepalive_state = Some((ka, sent_at + ka.interval));
                let _ = send_ws_message(stream, ka.payload.clone(), cancel).await;
            }
            _ = rtt_sleep => {
                loop {
                    let now = std::time::Instant::now();
                    let (action, update) = prober.poll_action(now);
                    if update.changed && !cancel.is_cancelled() {
                        cfg.metrics.upsert(build_conn_metric(
                            &cfg.metric_id,
                            &cfg.key,
                            WsMetricKind::ActiveStream,
                            WsConnectionState::Connected,
                            update.rtt_ms,
                        ));
                    }
                    match action {
                        WsRttAction::None => break,
                        WsRttAction::SendPing(token) => {
                            if stream
                                .send_ping(Bytes::copy_from_slice(&token), &conn_cancel)
                                .await
                                .is_err()
                            {
                                return true;
                            }
                            prober.mark_ping_sent(token, std::time::Instant::now());
                        }
                        WsRttAction::TriggerFallbackProbe => {
                            let transport = Arc::clone(&cfg.transport);
                            let route_key = cfg.route_key.clone();
                            let url = cfg.url.clone();
                            let probe_cancel = conn_cancel.clone();
                            let tx = fallback_tx.clone();
                            cfg.runtime.spawn(async move {
                                let res = transport
                                    .prober()
                                    .probe(&route_key, &url, &probe_cancel)
                                    .await
                                    .map(|sample| sample.rtt_ms)
                                    .map_err(|_| ());
                                let _ = tx.try_send(res);
                            });
                        }
                        WsRttAction::DeadConnection => return true,
                    }
                }
            }
            incoming = stream.recv(cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Close)) | Ok(None) | Err(_) => return true,
                    Ok(Some(WsMessage::Pong(payload))) => {
                        let update = prober.on_pong(&payload, std::time::Instant::now());
                        if update.changed && !cancel.is_cancelled() {
                            cfg.metrics.upsert(build_conn_metric(
                                &cfg.metric_id,
                                &cfg.key,
                                WsMetricKind::ActiveStream,
                                WsConnectionState::Connected,
                                update.rtt_ms,
                            ));
                        }
                        if let Some((ka, _)) = keepalive_state
                            && !ka.send_while_active
                        {
                            keepalive_state = Some((ka, tokio::time::Instant::now() + ka.interval));
                        }
                        fan_out_message(subs, WsMessage::Pong(payload));
                    }
                    Ok(Some(msg)) => {
                        prober.on_non_pong_frame();
                        if let Some((ka, _)) = keepalive_state
                            && !ka.send_while_active
                        {
                            keepalive_state = Some((ka, tokio::time::Instant::now() + ka.interval));
                        }
                        fan_out_message(subs, msg);
                    }
                }
            }
        }
    }
}

fn fan_out_message(subs: &Mutex<AHashMap<u64, RegisteredSub>>, msg: WsMessage) {
    let mut guard = subs.lock();
    let mut dead = Vec::new();
    for (&id, sub) in guard.iter() {
        if sub.producer.try_push(msg.clone()) == PushOutcome::Closed {
            dead.push(id);
        }
    }
    for id in dead {
        guard.remove(&id);
    }
}

fn close_all_subs(subs: &Mutex<AHashMap<u64, RegisteredSub>>, reason: StreamCloseReason) {
    for (_, sub) in subs.lock().drain() {
        sub.producer.close(reason);
    }
}

async fn send_ws_message(
    stream: &mut WsStream,
    msg: WsMessage,
    cancel: &CancellationToken,
) -> Result<(), MarketError> {
    let res = match msg {
        WsMessage::Text(text) => {
            stream
                .send_text(Bytes::copy_from_slice(text.as_bytes()), cancel)
                .await
        }
        WsMessage::Binary(data) => stream.send_binary(data, cancel).await,
        WsMessage::Ping(data) => stream.send_ping(data, cancel).await,
        WsMessage::Pong(data) => stream.send_pong(data, cancel).await,
        WsMessage::Close => {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("cannot send raw close via send"),
            });
        }
    };
    res.map_err(map_transport_error)
}

pub(crate) fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        MarketError::Network {
            reason: SmolStr::new(err.to_string()),
            retryable: true,
        }
    }
}
