use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use config::schema::LongbridgeRegion;
use data_core::{
    stream::StreamCloseReason,
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use longbridge_proto::{
    control::{AuthRequest, AuthResponse, Command as ControlCommand, Heartbeat},
    quote::{
        Command as QuoteCommand, RateLimit, SubscribeRequest, UnsubscribeRequest,
        UserQuoteProfileRequest, UserQuoteProfileResponse,
    },
};
use market_model::error::MarketError;
use market_runtime::{adapter::VenueContext, ws_pool::WsConnectionPool};
use parking_lot::Mutex;
use prost::Message;
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;
use transport::{
    hub::TransportHub,
    proxy::router::{ProxyRouter, ResolvedRoute, RouteCheck, RouteKey},
    rtt::{WsRttAction, WsRttConfig, WsRttProber},
    ws::{WsMessage, WsStream},
};
use url::Url;

use crate::{
    auth::fetch_socket_token,
    credentials::load_credentials,
    endpoints::{LongbridgeEndpoints, longbridge_route_key, map_transport_error},
    protocol::{
        DEFAULT_FRAME_TIMEOUT_MS, DecodedFrame, decode_frame, encode_request, map_proto_error,
    },
};

const PUSH_CHANNEL_CAPACITY: usize = 256;
const NATURAL_CLOSE_SENTINEL: u8 = u8::MAX;
pub(crate) const LONGBRIDGE_METRIC_ID: &str = "longbridge:us";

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

pub(crate) fn decode_close_reason(raw: u8) -> StreamCloseReason {
    if raw == NATURAL_CLOSE_SENTINEL {
        return StreamCloseReason::Disconnected;
    }
    CLOSE_REASONS
        .get(raw as usize)
        .copied()
        .unwrap_or(StreamCloseReason::Disconnected)
}

struct TokenBucket {
    capacity: f64,
    rate_per_sec: f64,
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(rate_per_sec: f64, capacity: f64, now: Instant) -> Self {
        Self {
            capacity,
            rate_per_sec,
            tokens: capacity,
            last_refill: now,
        }
    }

    fn take(&mut self, now: Instant) -> Duration {
        let elapsed = now
            .saturating_duration_since(self.last_refill)
            .as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.rate_per_sec).min(self.capacity);
        self.last_refill = now;
        self.tokens -= 1.0;
        if self.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((-self.tokens) / self.rate_per_sec)
        }
    }
}

pub(crate) struct CommandRateLimiter {
    buckets: Mutex<AHashMap<u8, TokenBucket>>,
}

impl CommandRateLimiter {
    pub(crate) fn from_profile(limits: &[RateLimit]) -> Self {
        let now = Instant::now();
        let mut map = AHashMap::with_capacity(limits.len());
        for rl in limits {
            if let Ok(cmd) = u8::try_from(rl.command)
                && cmd > 0
                && rl.limit > 0
            {
                let rate = f64::from(rl.limit);
                let capacity = if rl.burst > 0 {
                    f64::from(rl.burst)
                } else {
                    rate
                };
                map.insert(cmd, TokenBucket::new(rate, capacity, now));
            }
        }
        Self {
            buckets: Mutex::new(map),
        }
    }

    pub(crate) async fn acquire(
        &self,
        cmd: u8,
        cancel: &CancellationToken,
    ) -> Result<(), MarketError> {
        let wait = {
            let mut guard = self.buckets.lock();
            match guard.get_mut(&cmd) {
                Some(bucket) => bucket.take(Instant::now()),
                None => Duration::ZERO,
            }
        };
        if !wait.is_zero() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                _ = tokio::time::sleep(wait) => {}
            }
        }
        Ok(())
    }
}

pub(crate) struct UserQuoteProfile {
    pub subscribe_limit: usize,
    pub history_candlestick_limit: usize,
    pub rate_limiter: CommandRateLimiter,
}

impl UserQuoteProfile {
    pub(crate) fn from_proto(
        resp: UserQuoteProfileResponse,
        now_secs: i64,
    ) -> Result<Self, MarketError> {
        let us = resp
            .quote_level_detail
            .as_ref()
            .and_then(|detail| detail.by_market_code.get("US"))
            .ok_or(MarketError::Protocol {
                reason: SmolStr::new_static("missing US market quote package"),
            })?;
        let has_active = us
            .packages
            .iter()
            .any(|pkg| pkg.end == 0 || pkg.end >= now_secs);
        if !has_active {
            let trimmed = us.warning_msg.trim();
            let reason = if trimmed.is_empty() {
                SmolStr::new_static("no active US market quote package")
            } else {
                SmolStr::new(trimmed)
            };
            return Err(MarketError::Protocol { reason });
        }
        Ok(Self {
            subscribe_limit: usize::try_from(resp.subscribe_limit.max(0)).expect("non-negative"),
            history_candlestick_limit: usize::try_from(resp.history_candlestick_limit.max(0))
                .expect("non-negative"),
            rate_limiter: CommandRateLimiter::from_profile(&resp.rate_limit),
        })
    }
}

struct PushSubscription {
    symbol: SmolStr,
    sub_types: Vec<i32>,
    push_cmds: Vec<u8>,
    tx: mpsc::Sender<(u8, Bytes)>,
}

enum SessionCmd {
    Rpc {
        req_id: u32,
        frame: Bytes,
        reply: oneshot::Sender<Result<Bytes, MarketError>>,
    },
    CancelRpc {
        req_id: u32,
    },
    RegisterPush {
        id: u64,
        symbol: SmolStr,
        sub_types: Vec<i32>,
        push_cmds: Vec<u8>,
        tx: mpsc::Sender<(u8, Bytes)>,
        reply: oneshot::Sender<Result<Vec<i32>, MarketError>>,
    },
    UnregisterPush {
        id: u64,
    },
}

pub(crate) struct PushSubGuard {
    id: u64,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
}

impl Drop for PushSubGuard {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SessionCmd::UnregisterPush { id: self.id });
    }
}

pub(crate) struct QuoteSession {
    route_key: RouteKey,
    ws_url: Url,
    active_route: Mutex<ResolvedRoute>,
    region: LongbridgeRegion,
    credentials_generation: u64,
    close_reason: Arc<AtomicU8>,
    metric_gate: Arc<Mutex<bool>>,
    rpc_timeout: Duration,
    profile: UserQuoteProfile,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
    cancel: CancellationToken,
    next_req_id: Arc<AtomicU32>,
    next_sub_id: AtomicU64,
}

impl QuoteSession {
    pub(crate) async fn connect(
        ctx: &VenueContext,
        endpoints: &LongbridgeEndpoints,
        credentials_generation: u64,
        region: LongbridgeRegion,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, MarketError> {
        Self::connect_with_rtt(
            ctx,
            endpoints,
            credentials_generation,
            region,
            WsRttConfig::market_default(),
            cancel,
        )
        .await
    }

    pub(crate) async fn connect_with_rtt(
        ctx: &VenueContext,
        endpoints: &LongbridgeEndpoints,
        credentials_generation: u64,
        region: LongbridgeRegion,
        rtt_config: WsRttConfig,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, MarketError> {
        let creds = load_credentials(ctx.secrets.as_ref()).await?;
        let token = fetch_socket_token(ctx, endpoints, &creds, cancel).await?;
        let route_key = longbridge_route_key();
        let ws_url = endpoints.quote_ws_url()?;
        let probe_url = ws_url.clone();
        let headers = creds.base_headers();

        let mut stream = ctx
            .transport
            .ws_pool()
            .connect(
                ctx.transport.router(),
                ctx.transport.lifecycle(),
                &route_key,
                ws_url.clone(),
                headers,
                cancel,
            )
            .await
            .map_err(map_transport_error)?;
        let active_route = stream.route().clone();
        let route_generation = active_route.route_generation;

        let mut metadata = HashMap::with_capacity(1);
        metadata.insert("need_over_night_quote".to_owned(), "true".to_owned());
        let auth_req = AuthRequest {
            token: token.otp.as_str().to_owned(),
            metadata,
        };
        let auth_bytes = handshake_rpc(
            &mut stream,
            ControlCommand::CmdAuth as u8,
            1,
            &auth_req.encode_to_vec(),
            endpoints.rpc_timeout,
            cancel,
        )
        .await?;
        let auth_resp = AuthResponse::decode(auth_bytes).map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid longbridge auth response"),
        })?;
        if auth_resp.limit > 0 && auth_resp.online > auth_resp.limit {
            stream.close().await;
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("longbridge session connection limit exceeded"),
            });
        }

        let profile_req = UserQuoteProfileRequest {
            language: "en".to_owned(),
        };
        let profile_bytes = handshake_rpc(
            &mut stream,
            QuoteCommand::QueryUserQuoteProfile as u8,
            2,
            &profile_req.encode_to_vec(),
            endpoints.rpc_timeout,
            cancel,
        )
        .await?;
        let profile_resp =
            UserQuoteProfileResponse::decode(profile_bytes).map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid longbridge user quote profile"),
            })?;
        let profile =
            UserQuoteProfile::from_proto(profile_resp, jiff::Timestamp::now().as_second())?;

        if cancel.is_cancelled() {
            stream.close().await;
            return Err(MarketError::Cancelled);
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let session_cancel = ctx.transport.lifecycle().token().child_token();
        let next_req_id = Arc::new(AtomicU32::new(3));
        let close_reason = Arc::new(AtomicU8::new(NATURAL_CLOSE_SENTINEL));
        let metric_gate = Arc::new(Mutex::new(false));
        let prober_seed = (credentials_generation ^ route_generation.rotate_left(17))
            ^ (jiff::Timestamp::now().as_nanosecond() as u64).max(1);

        let actor_cfg = ActorConfig {
            runtime: ctx.runtime.clone(),
            transport: Arc::clone(&ctx.transport),
            route_key: route_key.clone(),
            probe_url,
            rtt_config,
            prober_seed,
            heartbeat_interval: endpoints.heartbeat_interval,
            liveness_timeout: endpoints.liveness_timeout,
            subscribe_limit: profile.subscribe_limit,
            next_req_id: Arc::clone(&next_req_id),
            ws_pool: Arc::clone(&ctx.ws_pool),
            metric_gate: Arc::clone(&metric_gate),
            cancel: session_cancel.clone(),
        };
        ctx.runtime.spawn(async move {
            run_session_actor(actor_cfg, stream, cmd_rx).await;
        });

        Ok(Arc::new(Self {
            route_key,
            ws_url,
            active_route: Mutex::new(active_route),
            region,
            credentials_generation,
            close_reason,
            metric_gate,
            rpc_timeout: endpoints.rpc_timeout,
            profile,
            cmd_tx,
            cancel: session_cancel,
            next_req_id,
            next_sub_id: AtomicU64::new(0),
        }))
    }

    pub(crate) fn check_route(&self, router: &ProxyRouter) -> RouteCheck {
        let mut active = self.active_route.lock();
        let check = router.check_route(&self.route_key, &self.ws_url, &active);
        if let RouteCheck::MetadataUpdated(next) = &check {
            *active = next.clone();
        }
        check
    }

    pub(crate) fn matches_credentials(&self, credentials_generation: u64) -> bool {
        self.credentials_generation == credentials_generation
    }

    pub(crate) fn matches_region(&self, region: LongbridgeRegion) -> bool {
        self.region == region
    }

    pub(crate) fn matches_venue_config(
        &self,
        region: LongbridgeRegion,
        credentials_generation: u64,
    ) -> bool {
        self.matches_region(region) && self.matches_credentials(credentials_generation)
    }

    pub(crate) fn matches(
        &self,
        router: &ProxyRouter,
        region: LongbridgeRegion,
        credentials_generation: u64,
    ) -> bool {
        !self.is_closed()
            && self.region == region
            && self.credentials_generation == credentials_generation
            && self.check_route(router) != RouteCheck::Changed
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.cancel.is_cancelled() || self.cmd_tx.is_closed()
    }

    pub(crate) fn close_with_reason(&self, reason: StreamCloseReason) {
        self.close_reason.store(reason as u8, Ordering::Release);
        self.cancel.cancel();
    }

    pub(crate) fn close_reason_handle(&self) -> Arc<AtomicU8> {
        Arc::clone(&self.close_reason)
    }

    pub(crate) fn close_external_with_reason(
        &self,
        ws_pool: &WsConnectionPool,
        reason: StreamCloseReason,
    ) {
        let mut gate = self.metric_gate.lock();
        *gate = true;
        self.close_with_reason(reason);
        ws_pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
    }

    pub(crate) fn close_external(&self, ws_pool: Option<&WsConnectionPool>) {
        let mut gate = self.metric_gate.lock();
        *gate = true;
        self.close();
        if let Some(pool) = ws_pool {
            pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
        }
    }

    pub(crate) fn close(&self) {
        self.cancel.cancel();
    }

    pub(crate) fn history_candlestick_limit(&self) -> usize {
        self.profile.history_candlestick_limit
    }

    pub(crate) async fn rpc(
        &self,
        cmd: u8,
        body: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Bytes, MarketError> {
        self.profile.rate_limiter.acquire(cmd, cancel).await?;
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let timeout_ms = u16::try_from(self.rpc_timeout.as_millis())
            .unwrap_or(DEFAULT_FRAME_TIMEOUT_MS)
            .max(1);
        let frame = encode_request(cmd, req_id, timeout_ms, body)?;
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SessionCmd::Rpc {
                req_id,
                frame,
                reply: tx,
            })
            .is_err()
        {
            return Err(MarketError::ServiceClosed);
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = self.cmd_tx.send(SessionCmd::CancelRpc { req_id });
                Err(MarketError::Cancelled)
            }
            _ = tokio::time::sleep(self.rpc_timeout) => {
                let _ = self.cmd_tx.send(SessionCmd::CancelRpc { req_id });
                Err(MarketError::Timeout)
            }
            res = rx => res.unwrap_or(Err(MarketError::ServiceClosed)),
        }
    }

    pub(crate) async fn subscribe_push(
        &self,
        symbol: SmolStr,
        sub_types: Vec<i32>,
        push_cmds: Vec<u8>,
        cancel: &CancellationToken,
    ) -> Result<(mpsc::Receiver<(u8, Bytes)>, PushSubGuard), MarketError> {
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel(PUSH_CHANNEL_CAPACITY);
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SessionCmd::RegisterPush {
                id,
                symbol: symbol.clone(),
                sub_types,
                push_cmds,
                tx,
                reply: reply_tx,
            })
            .is_err()
        {
            return Err(MarketError::ServiceClosed);
        }
        let to_subscribe = reply_rx.await.unwrap_or(Err(MarketError::ServiceClosed))?;
        let guard = PushSubGuard {
            id,
            cmd_tx: self.cmd_tx.clone(),
        };
        if !to_subscribe.is_empty() {
            let req = SubscribeRequest {
                symbol: vec![symbol.to_string()],
                sub_type: to_subscribe,
                is_first_push: true,
            };
            self.rpc(QuoteCommand::Subscribe as u8, &req.encode_to_vec(), cancel)
                .await?;
        }
        Ok((rx, guard))
    }
}

impl Drop for QuoteSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(crate) async fn handshake_rpc(
    stream: &mut WsStream,
    cmd: u8,
    req_id: u32,
    body: &[u8],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    let timeout_ms = u16::try_from(timeout.as_millis())
        .unwrap_or(DEFAULT_FRAME_TIMEOUT_MS)
        .max(1);
    let frame = encode_request(cmd, req_id, timeout_ms, body)
        .expect("handshake request fits within frame limit");
    stream
        .send_binary(frame, cancel)
        .await
        .map_err(map_transport_error)?;

    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => return Err(MarketError::Timeout),
            incoming = stream.recv(cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Binary(raw))) => {
                        match decode_frame(&raw)? {
                            DecodedFrame::Response {
                                cmd: resp_cmd,
                                req_id: resp_id,
                                status,
                                body,
                            } if resp_id == req_id => {
                                if status == 0 {
                                    return Ok(body);
                                }
                                return Err(map_proto_error(resp_cmd, status, &body));
                            }
                            DecodedFrame::Push { cmd, .. }
                                if cmd == ControlCommand::CmdClose as u8 =>
                            {
                                return Err(MarketError::Network {
                                    reason: SmolStr::new_static(
                                        "longbridge server closed session during handshake",
                                    ),
                                    retryable: true,
                                });
                            }
                            _ => {}
                        }
                    }
                    Ok(Some(WsMessage::Close)) | Ok(None) => {
                        return Err(MarketError::Network {
                            reason: SmolStr::new_static(
                                "longbridge websocket closed during handshake",
                            ),
                            retryable: true,
                        });
                    }
                    Ok(Some(_)) => {}
                    Err(err) => return Err(map_transport_error(err)),
                }
            }
        }
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct ActorConfig {
    runtime: Handle,
    transport: Arc<TransportHub>,
    route_key: RouteKey,
    probe_url: Url,
    rtt_config: WsRttConfig,
    prober_seed: u64,
    heartbeat_interval: Duration,
    liveness_timeout: Duration,
    subscribe_limit: usize,
    next_req_id: Arc<AtomicU32>,
    ws_pool: Arc<WsConnectionPool>,
    metric_gate: Arc<Mutex<bool>>,
    cancel: CancellationToken,
}

fn upsert_metric_if_active(cfg: &ActorConfig, rtt_ms: Option<u32>) {
    let gate = cfg.metric_gate.lock();
    if !*gate && !cfg.cancel.is_cancelled() {
        cfg.ws_pool
            .upsert_external_metric(longbridge_ws_metric(rtt_ms));
    }
}

fn remove_metric_on_exit(cfg: &ActorConfig) {
    let mut gate = cfg.metric_gate.lock();
    if !*gate {
        *gate = true;
        cfg.ws_pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
    }
}

fn longbridge_ws_metric(rtt_ms: Option<u32>) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(LONGBRIDGE_METRIC_ID),
        label: SmolStr::new_static("Longbridge"),
        short_label: SmolStr::new_static("LB"),
        scope: SmolStr::new_static("US"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms,
        updated_at: UnixMillis::now(),
    }
}

async fn run_session_actor(
    cfg: ActorConfig,
    mut stream: WsStream,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
) {
    if cfg.cancel.is_cancelled() {
        remove_metric_on_exit(&cfg);
        stream.close().await;
        return;
    }

    let conn_cancel = cfg.cancel.child_token();
    let _conn_guard = CancelOnDrop(conn_cancel.clone());
    let mut prober = WsRttProber::new(cfg.rtt_config, cfg.prober_seed, Instant::now());
    let (fallback_tx, mut fallback_rx) = mpsc::channel::<Result<u32, ()>>(1);

    let mut pending: AHashMap<u32, oneshot::Sender<Result<Bytes, MarketError>>> = AHashMap::new();
    let mut subs: AHashMap<u64, PushSubscription> = AHashMap::new();
    let mut refcounts: AHashMap<(SmolStr, i32), usize> = AHashMap::new();
    let mut hb_seq: i32 = 0;
    let mut next_hb = tokio::time::Instant::now() + cfg.heartbeat_interval;
    let mut liveness_deadline = tokio::time::Instant::now() + cfg.liveness_timeout;
    upsert_metric_if_active(&cfg, None);

    let close_err: MarketError = loop {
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
            _ = cfg.cancel.cancelled() => break MarketError::Cancelled,
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    SessionCmd::Rpc { req_id, frame, reply } => {
                        pending.insert(req_id, reply);
                        let _ = stream.send_binary(frame, &cfg.cancel).await;
                    }
                    SessionCmd::CancelRpc { req_id } => {
                        pending.remove(&req_id);
                    }
                    SessionCmd::RegisterPush {
                        id,
                        symbol,
                        sub_types,
                        push_cmds,
                        tx,
                        reply,
                    } => {
                        let sub = PushSubscription {
                            symbol,
                            sub_types,
                            push_cmds,
                            tx,
                        };
                        let res =
                            register_push_sub(cfg.subscribe_limit, &mut subs, &mut refcounts, id, sub);
                        let _ = reply.send(res);
                    }
                    SessionCmd::UnregisterPush { id } => {
                        if let Some((symbol, to_unsub)) = unregister_push_sub(&mut subs, &mut refcounts, id) {
                            let req = UnsubscribeRequest {
                                symbol: vec![symbol.to_string()],
                                sub_type: to_unsub,
                                unsub_all: false,
                            };
                            let req_id = cfg.next_req_id.fetch_add(1, Ordering::Relaxed);
                            let frame = encode_request(
                                QuoteCommand::Unsubscribe as u8,
                                req_id,
                                DEFAULT_FRAME_TIMEOUT_MS,
                                &req.encode_to_vec(),
                            )
                            .expect("unsubscribe request fits within frame limit");
                            let _ = stream.send_binary(frame, &cfg.cancel).await;
                        }
                    }
                }
            }
            Some(res) = fallback_rx.recv() => {
                let now = Instant::now();
                let update = match res {
                    Ok(ms) => prober.on_fallback_rtt(ms, now),
                    Err(()) => prober.on_fallback_failed(now),
                };
                if update.changed {
                    upsert_metric_if_active(&cfg, update.rtt_ms);
                }
            }
            _ = tokio::time::sleep_until(next_hb) => {
                hb_seq = hb_seq.wrapping_add(1);
                next_hb = tokio::time::Instant::now() + cfg.heartbeat_interval;
                let hb = Heartbeat {
                    timestamp: jiff::Timestamp::now().as_second(),
                    heartbeat_id: Some(hb_seq),
                };
                let req_id = cfg.next_req_id.fetch_add(1, Ordering::Relaxed);
                let frame = encode_request(
                    ControlCommand::CmdHeartbeat as u8,
                    req_id,
                    DEFAULT_FRAME_TIMEOUT_MS,
                    &hb.encode_to_vec(),
                )
                .expect("heartbeat frame fits within frame limit");
                let _ = stream.send_binary(frame, &cfg.cancel).await;
            }
            _ = tokio::time::sleep_until(liveness_deadline) => {
                break MarketError::Timeout;
            }
            _ = rtt_sleep => {
                let mut rtt_err: Option<MarketError> = None;
                loop {
                    let now = Instant::now();
                    let (action, update) = prober.poll_action(now);
                    if update.changed {
                        upsert_metric_if_active(&cfg, update.rtt_ms);
                    }
                    match action {
                        WsRttAction::None => break,
                        WsRttAction::SendPing(token) => {
                            if let Err(err) = stream
                                .send_ping(Bytes::copy_from_slice(&token), &cfg.cancel)
                                .await
                            {
                                rtt_err = Some(map_transport_error(err));
                                break;
                            }
                            prober.mark_ping_sent(token, Instant::now());
                        }
                        WsRttAction::TriggerFallbackProbe => {
                            let transport = Arc::clone(&cfg.transport);
                            let route_key = cfg.route_key.clone();
                            let url = cfg.probe_url.clone();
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
                        WsRttAction::DeadConnection => {
                            rtt_err = Some(MarketError::Timeout);
                            break;
                        }
                    }
                }
                if let Some(err) = rtt_err {
                    break err;
                }
            }
            incoming = stream.recv(&cfg.cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Binary(raw))) => {
                        liveness_deadline = tokio::time::Instant::now() + cfg.liveness_timeout;
                        prober.on_non_pong_frame();
                        if let Ok(decoded) = decode_frame(&raw) {
                            match decoded {
                                DecodedFrame::Response { cmd, req_id, status, body } => {
                                    if let Some(reply) = pending.remove(&req_id) {
                                        let result = if status == 0 {
                                            Ok(body)
                                        } else {
                                            Err(map_proto_error(cmd, status, &body))
                                        };
                                        let _ = reply.send(result);
                                    }
                                }
                                DecodedFrame::Push { cmd, body } => {
                                    if cmd == ControlCommand::CmdClose as u8 {
                                        break MarketError::Network {
                                            reason: SmolStr::new_static(
                                                "longbridge server closed session",
                                            ),
                                            retryable: true,
                                        };
                                    }
                                    for sub in subs.values() {
                                        if sub.push_cmds.contains(&cmd) {
                                            let _ = sub.tx.try_send((cmd, body.clone()));
                                        }
                                    }
                                }
                                DecodedFrame::Request { .. } => {}
                            }
                        }
                    }
                    Ok(Some(WsMessage::Ping(_))) | Ok(Some(WsMessage::Text(_))) => {
                        liveness_deadline = tokio::time::Instant::now() + cfg.liveness_timeout;
                        prober.on_non_pong_frame();
                    }
                    Ok(Some(WsMessage::Pong(payload))) => {
                        liveness_deadline = tokio::time::Instant::now() + cfg.liveness_timeout;
                        let update = prober.on_pong(&payload, Instant::now());
                        if update.changed {
                            upsert_metric_if_active(&cfg, update.rtt_ms);
                        }
                    }
                    Ok(Some(WsMessage::Close)) | Ok(None) | Err(_) => {
                        break MarketError::Network {
                            reason: SmolStr::new_static("longbridge websocket disconnected"),
                            retryable: true,
                        };
                    }
                }
            }
        }
    };

    cfg.cancel.cancel();
    remove_metric_on_exit(&cfg);
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(close_err.clone()));
    }
    subs.clear();
    stream.close().await;
}

fn register_push_sub(
    subscribe_limit: usize,
    subs: &mut AHashMap<u64, PushSubscription>,
    refcounts: &mut AHashMap<(SmolStr, i32), usize>,
    id: u64,
    sub: PushSubscription,
) -> Result<Vec<i32>, MarketError> {
    if subscribe_limit > 0 {
        let mut distinct: AHashSet<&str> = AHashSet::with_capacity(refcounts.len());
        for (sym, _) in refcounts.keys() {
            distinct.insert(sym.as_str());
        }
        if !distinct.contains(sub.symbol.as_str()) && distinct.len() >= subscribe_limit {
            return Err(MarketError::RateLimited);
        }
    }
    let mut to_subscribe = Vec::with_capacity(sub.sub_types.len());
    for &st in &sub.sub_types {
        let entry = refcounts.entry((sub.symbol.clone(), st)).or_insert(0);
        if *entry == 0 {
            to_subscribe.push(st);
        }
        *entry += 1;
    }
    subs.insert(id, sub);
    Ok(to_subscribe)
}

fn unregister_push_sub(
    subs: &mut AHashMap<u64, PushSubscription>,
    refcounts: &mut AHashMap<(SmolStr, i32), usize>,
    id: u64,
) -> Option<(SmolStr, Vec<i32>)> {
    let sub = subs.remove(&id).expect("registered push subscription");
    let mut to_unsub = Vec::with_capacity(sub.sub_types.len());
    for st in sub.sub_types {
        let key = (sub.symbol.clone(), st);
        let count = refcounts
            .get_mut(&key)
            .expect("active subscription has refcount");
        *count -= 1;
        if *count == 0 {
            refcounts.remove(&key);
            to_unsub.push(st);
        }
    }
    if to_unsub.is_empty() {
        None
    } else {
        Some((sub.symbol, to_unsub))
    }
}
