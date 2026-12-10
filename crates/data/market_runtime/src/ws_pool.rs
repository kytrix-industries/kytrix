use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use bytes::Bytes;
use dashmap::DashMap;
use data_core::{
    DataStream, PushOutcome, StreamCloseReason, StreamProducer, StreamState, data_stream_channel,
};
use http::HeaderMap;
use market_model::{MarketError, VenueId};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;
use transport::{RouteKey, TransportError, TransportHub, WsMessage, WsStream};
use url::Url;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct WsConnKey {
    pub venue: VenueId,
    pub scope: SmolStr,
    pub url: SmolStr,
    pub credential_generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HeartbeatSpec {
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
    route_generation: Arc<AtomicU64>,
    os_fingerprint: Arc<AtomicU64>,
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

    pub fn route_generation(&self) -> u64 {
        self.route_generation.load(Ordering::Acquire)
    }

    pub fn os_fingerprint(&self) -> u64 {
        self.os_fingerprint.load(Ordering::Acquire)
    }

    pub fn is_closed(&self) -> bool {
        self.cancel.is_cancelled() || self.cmd_tx.is_closed()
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

pub struct WsConnectionPool {
    runtime: Handle,
    transport: Arc<TransportHub>,
    reconnect: ReconnectPolicy,
    slots: DashMap<WsConnKey, Arc<tokio::sync::Mutex<Option<Arc<WsSession>>>>>,
}

impl WsConnectionPool {
    pub fn new(runtime: Handle, transport: Arc<TransportHub>, reconnect: ReconnectPolicy) -> Self {
        Self {
            runtime,
            transport,
            reconnect,
            slots: DashMap::new(),
        }
    }

    pub fn active_sessions(&self) -> usize {
        self.slots
            .iter()
            .filter(|entry| {
                entry
                    .value()
                    .try_lock()
                    .ok()
                    .and_then(|g| g.as_ref().map(|s| !s.is_closed()))
                    .unwrap_or(true)
            })
            .count()
    }

    pub async fn get_or_connect(
        &self,
        key: WsConnKey,
        route_key: RouteKey,
        headers: HeaderMap,
        heartbeat: Option<HeartbeatSpec>,
        cancel: &CancellationToken,
    ) -> Result<Arc<WsSession>, MarketError> {
        let slot = self
            .slots
            .entry(key.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None)))
            .clone();

        let mut guard = slot.lock().await;
        if let Some(existing) = guard.as_ref()
            && !existing.is_closed()
        {
            return Ok(Arc::clone(existing));
        }

        let url = Url::parse(key.url.as_str()).map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("invalid websocket url"),
        })?;

        let stream = self
            .transport
            .ws_pool()
            .connect(
                self.transport.router(),
                self.transport.lifecycle(),
                &route_key,
                url.clone(),
                headers.clone(),
                cancel,
            )
            .await
            .map_err(map_transport_error)?;

        let route_generation = Arc::new(AtomicU64::new(stream.route().table_generation));
        let os_fingerprint = Arc::new(AtomicU64::new(stream.route().os_fingerprint));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let session_cancel = self.transport.lifecycle().token().child_token();

        let session = Arc::new(WsSession {
            key: key.clone(),
            route_generation: Arc::clone(&route_generation),
            os_fingerprint: Arc::clone(&os_fingerprint),
            cmd_tx,
            cancel: session_cancel.clone(),
            next_sub_id: AtomicU64::new(0),
        });

        let actor_cfg = SessionActorConfig {
            route_generation,
            os_fingerprint,
            transport: Arc::clone(&self.transport),
            route_key,
            url,
            headers,
            heartbeat,
            reconnect: self.reconnect,
        };
        self.runtime.spawn(async move {
            run_session_actor(actor_cfg, stream, cmd_rx, session_cancel).await;
        });

        *guard = Some(Arc::clone(&session));
        Ok(session)
    }

    pub fn invalidate_stale(
        &self,
        min_route_gen: u64,
        current_os_fp: Option<u64>,
        venue_cred_gen: Option<(VenueId, u64)>,
    ) {
        let mut stale_keys = Vec::new();
        for entry in self.slots.iter() {
            let key = entry.key();
            let cred_stale = venue_cred_gen.is_some_and(|(v, cred_gen)| {
                key.venue == v && key.credential_generation < cred_gen
            });
            if let Ok(mut guard) = entry.value().try_lock()
                && let Some(session) = guard.as_ref()
            {
                let route_stale = session.route_generation() < min_route_gen;
                let os_stale = current_os_fp.is_some_and(|fp| {
                    let s_fp = session.os_fingerprint();
                    s_fp != 0 && s_fp != fp
                });
                if route_stale || os_stale || cred_stale {
                    session.close();
                    *guard = None;
                    stale_keys.push(key.clone());
                }
            }
        }
        for key in stale_keys {
            self.slots.remove(&key);
        }
    }

    pub fn close_all(&self) {
        for entry in self.slots.iter() {
            if let Ok(mut guard) = entry.value().try_lock()
                && let Some(session) = guard.take()
            {
                session.close();
            }
        }
        self.slots.clear();
    }
}

struct SessionActorConfig {
    route_generation: Arc<AtomicU64>,
    os_fingerprint: Arc<AtomicU64>,
    transport: Arc<TransportHub>,
    route_key: RouteKey,
    url: Url,
    headers: HeaderMap,
    heartbeat: Option<HeartbeatSpec>,
    reconnect: ReconnectPolicy,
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

    loop {
        if let Some(mut stream) = active_stream.take() {
            attempt = 0;
            for sub in subs.lock().values() {
                sub.producer.set_state(StreamState::Live);
            }

            let disconnected = drive_connected_stream(
                &mut stream,
                &mut cmd_rx,
                &subs,
                cfg.heartbeat.as_ref(),
                &cancel,
            )
            .await;

            stream.close().await;
            if !disconnected || cancel.is_cancelled() {
                close_all_subs(&subs, StreamCloseReason::Cancelled);
                return;
            }
        }

        if !cfg.reconnect.allows_attempt(attempt) {
            cancel.cancel();
            close_all_subs(&subs, StreamCloseReason::Disconnected);
            return;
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
                    close_all_subs(&subs, StreamCloseReason::Cancelled);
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
            cfg.route_generation
                .store(new_stream.route().table_generation, Ordering::Release);
            cfg.os_fingerprint
                .store(new_stream.route().os_fingerprint, Ordering::Release);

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

async fn drive_connected_stream(
    stream: &mut WsStream,
    cmd_rx: &mut mpsc::UnboundedReceiver<SessionCmd>,
    subs: &Mutex<AHashMap<u64, RegisteredSub>>,
    heartbeat: Option<&HeartbeatSpec>,
    cancel: &CancellationToken,
) -> bool {
    let mut hb_state = heartbeat.map(|h| (h, tokio::time::Instant::now() + h.interval));

    loop {
        let hb_sleep = async {
            match hb_state {
                Some((hb, deadline)) => {
                    tokio::time::sleep_until(deadline).await;
                    hb
                }
                None => std::future::pending::<&HeartbeatSpec>().await,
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
            hb = hb_sleep => {
                hb_state = Some((hb, tokio::time::Instant::now() + hb.interval));
                let _ = send_ws_message(stream, hb.payload.clone(), cancel).await;
            }
            incoming = stream.recv(cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Close)) | Ok(None) | Err(_) => return true,
                    Ok(Some(msg)) => {
                        if let Some((hb, _)) = hb_state
                            && !hb.send_while_active
                        {
                            hb_state = Some((hb, tokio::time::Instant::now() + hb.interval));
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
