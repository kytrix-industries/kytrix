use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use bytes::Bytes;
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex as AsyncMutex, Notify},
};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    error::TransportError,
    hub::{LifecycleBarrier, TransportPolicy},
    proxy::router::{ProxyRouter, ResolvedProxy, ResolvedRoute, RouteCheck, RouteKey, RouterState},
    tunnel::{ProbeIo, build_probe_tls_config, connect_probe_stream},
};

const MAX_H1_HEADER_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeProtocol {
    Http2Ping,
    Http1Head,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbeSample {
    pub rtt_ms: u32,
    pub protocol: ProbeProtocol,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbeConfig {
    pub connect_timeout: Duration,
    pub probe_timeout: Duration,
    pub idle_ttl: Duration,
    pub max_pooled: usize,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
            idle_ttl: Duration::from_secs(120),
            max_pooled: 32,
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct ProbePoolKey {
    route_key: RouteKey,
    proxy: ResolvedProxy,
    scheme: &'static str,
    host: SmolStr,
    port: u16,
}

struct PooledH2 {
    ping_pong: AsyncMutex<h2::PingPong>,
    _send_req: h2::client::SendRequest<Bytes>,
    driver_cancel: CancellationToken,
}

impl Drop for PooledH2 {
    fn drop(&mut self) {
        self.driver_cancel.cancel();
    }
}

struct PooledH1 {
    io: AsyncMutex<Option<ProbeIo>>,
    request_bytes: Bytes,
}

enum PooledTransport {
    H2(PooledH2),
    H1(PooledH1),
}

struct PooledEntry {
    origin_url: Url,
    route: Mutex<ResolvedRoute>,
    transport: PooledTransport,
    last_used: Mutex<Instant>,
}

struct InflightConnect {
    notify: Notify,
    result: Mutex<Option<Result<Arc<PooledEntry>, TransportError>>>,
}

impl InflightConnect {
    fn new() -> Self {
        Self {
            notify: Notify::new(),
            result: Mutex::new(None),
        }
    }
}

struct ProberState {
    entries: AHashMap<ProbePoolKey, Arc<PooledEntry>>,
    order: VecDeque<ProbePoolKey>,
    inflight: AHashMap<ProbePoolKey, Arc<InflightConnect>>,
    capacity: usize,
    watermark: Option<Arc<RouterState>>,
}

impl ProberState {
    fn new(capacity: usize) -> Self {
        Self {
            entries: AHashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
            inflight: AHashMap::new(),
            capacity,
            watermark: None,
        }
    }

    fn take_live_or_evict_expired(
        &mut self,
        key: &ProbePoolKey,
        idle_ttl: Duration,
    ) -> Option<Arc<PooledEntry>> {
        let entry = self.entries.get(key)?;
        let expired = entry.last_used.lock().elapsed() >= idle_ttl;
        let dead_h2 = matches!(
            &entry.transport,
            PooledTransport::H2(h2) if h2.driver_cancel.is_cancelled()
        );
        if expired || dead_h2 {
            self.remove_entry(key);
            return None;
        }
        Some(Arc::clone(entry))
    }

    fn insert(&mut self, key: ProbePoolKey, entry: Arc<PooledEntry>) {
        if let Some(wm) = &self.watermark {
            let min_gen = wm.route_generation_for(&key.route_key);
            let route_guard = entry.route.lock();
            if route_guard.route_generation < min_gen
                || (route_guard.rule_is_system
                    && route_guard.system_generation < wm.system_generation())
            {
                return;
            }
        }
        if self.entries.contains_key(&key) {
            self.order.retain(|existing| existing != &key);
        } else if self.entries.len() >= self.capacity
            && let Some(evicted) = self.order.pop_front()
        {
            self.entries.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, entry);
    }

    fn remove_entry(&mut self, key: &ProbePoolKey) {
        self.entries.remove(key);
        self.order.retain(|existing| existing != key);
    }

    fn evict_if_same(&mut self, key: &ProbePoolKey, target: &Arc<PooledEntry>) {
        if self
            .entries
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, target))
        {
            self.remove_entry(key);
        }
    }

    fn evict_stale(&mut self, router: &ProxyRouter) {
        let current = router.snapshot();
        if self.watermark.as_ref().is_some_and(|prev| {
            (prev.table_generation(), prev.system_generation())
                >= (current.table_generation(), current.system_generation())
        }) {
            return;
        }
        self.watermark = Some(Arc::clone(&current));

        let mut removed = false;
        self.entries.retain(|key, entry| {
            let current_route = entry.route.lock().clone();
            match router.check_route_with_state(
                &current,
                &key.route_key,
                &entry.origin_url,
                &current_route,
            ) {
                RouteCheck::Unchanged => true,
                RouteCheck::MetadataUpdated(next) => {
                    *entry.route.lock() = next;
                    true
                }
                RouteCheck::Changed => {
                    removed = true;
                    false
                }
            }
        });
        if removed {
            self.order.retain(|k| self.entries.contains_key(k));
        }
    }
}

struct LeaderGuard {
    state: Arc<Mutex<ProberState>>,
    key: ProbePoolKey,
    inflight: Arc<InflightConnect>,
    completed: bool,
}

impl Drop for LeaderGuard {
    fn drop(&mut self) {
        if !self.completed {
            let mut guard = self.state.lock();
            if guard
                .inflight
                .get(&self.key)
                .is_some_and(|current| Arc::ptr_eq(current, &self.inflight))
            {
                guard.inflight.remove(&self.key);
            }
            *self.inflight.result.lock() = Some(Err(TransportError::Cancelled));
            drop(guard);
            self.inflight.notify.notify_waiters();
        }
    }
}

enum ProbeOutcome {
    Fatal(TransportError),
    DeadPooled(TransportError),
}

pub struct EndpointProber {
    policy: TransportPolicy,
    router: Arc<ProxyRouter>,
    lifecycle: Arc<LifecycleBarrier>,
    config: ProbeConfig,
    tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    state: Arc<Mutex<ProberState>>,
}

impl EndpointProber {
    pub fn new(
        policy: TransportPolicy,
        router: Arc<ProxyRouter>,
        lifecycle: Arc<LifecycleBarrier>,
    ) -> Self {
        Self::with_config(policy, router, lifecycle, ProbeConfig::default())
    }

    pub fn with_config(
        policy: TransportPolicy,
        router: Arc<ProxyRouter>,
        lifecycle: Arc<LifecycleBarrier>,
        config: ProbeConfig,
    ) -> Self {
        let tls_config = build_probe_tls_config(&policy);
        let max_pooled = config.max_pooled.max(1);
        Self {
            policy,
            router,
            lifecycle,
            config: ProbeConfig {
                max_pooled,
                ..config
            },
            tls_config,
            state: Arc::new(Mutex::new(ProberState::new(max_pooled))),
        }
    }

    pub fn pooled_len(&self) -> usize {
        self.state.lock().entries.len()
    }

    pub fn evict_stale(&self, router: &ProxyRouter) {
        self.state.lock().evict_stale(router);
    }

    pub async fn probe(
        &self,
        route_key: &RouteKey,
        url: &Url,
        cancel: &CancellationToken,
    ) -> Result<ProbeSample, TransportError> {
        let (scheme, host, port, use_tls) = normalize_origin(url, self.policy.allow_plaintext)?;
        let _permit = self.lifecycle.begin()?;
        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        let hub_token = self.lifecycle.token();
        let tls_config = self.tls_config.as_ref().map_err(Clone::clone)?;
        let route = self.router.resolve(route_key, url)?;
        let key = ProbePoolKey {
            route_key: route_key.clone(),
            proxy: route.proxy.clone(),
            scheme,
            host,
            port,
        };

        let (entry, was_pooled) = self
            .acquire_entry(&key, url, &route, use_tls, tls_config, cancel, &hub_token)
            .await?;

        match self.execute_probe(&key, &entry, cancel, &hub_token).await {
            Ok(sample) => Ok(sample),
            Err(ProbeOutcome::Fatal(err)) => {
                self.state.lock().evict_if_same(&key, &entry);
                Err(err)
            }
            Err(ProbeOutcome::DeadPooled(err)) => {
                self.state.lock().evict_if_same(&key, &entry);
                if !was_pooled {
                    return Err(err);
                }
                let (fresh_entry, _) = self
                    .acquire_entry(&key, url, &route, use_tls, tls_config, cancel, &hub_token)
                    .await?;
                self.execute_probe(&key, &fresh_entry, cancel, &hub_token)
                    .await
                    .map_err(|outcome| match outcome {
                        ProbeOutcome::Fatal(e) | ProbeOutcome::DeadPooled(e) => {
                            self.state.lock().evict_if_same(&key, &fresh_entry);
                            e
                        }
                    })
            }
        }
    }

    async fn acquire_entry(
        &self,
        key: &ProbePoolKey,
        origin_url: &Url,
        resolved_route: &ResolvedRoute,
        use_tls: bool,
        tls_config: &Arc<rustls::ClientConfig>,
        cancel: &CancellationToken,
        hub_token: &CancellationToken,
    ) -> Result<(Arc<PooledEntry>, bool), TransportError> {
        let maybe_wait = {
            let mut guard = self.state.lock();
            if let Some(entry) = guard.take_live_or_evict_expired(key, self.config.idle_ttl) {
                return Ok((entry, true));
            }
            if let Some(inflight) = guard.inflight.get(key) {
                Ok(Arc::clone(inflight))
            } else {
                let inflight = Arc::new(InflightConnect::new());
                guard.inflight.insert(key.clone(), Arc::clone(&inflight));
                Err(inflight)
            }
        };

        match maybe_wait {
            Ok(inflight) => {
                let notified = inflight.notify.notified();
                if let Some(res) = inflight.result.lock().clone() {
                    return res.map(|entry| (entry, false));
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(TransportError::Cancelled),
                    _ = hub_token.cancelled() => Err(TransportError::Closed),
                    _ = notified => inflight
                        .result
                        .lock()
                        .clone()
                        .unwrap_or(Err(TransportError::Cancelled))
                        .map(|entry| (entry, false)),
                }
            }
            Err(inflight) => {
                let mut leader_guard = LeaderGuard {
                    state: Arc::clone(&self.state),
                    key: key.clone(),
                    inflight: Arc::clone(&inflight),
                    completed: false,
                };
                let res = self
                    .connect_entry(
                        key,
                        origin_url,
                        resolved_route,
                        use_tls,
                        tls_config,
                        cancel,
                        hub_token,
                    )
                    .await;
                let route_check = res.as_ref().ok().map(|_| {
                    self.router
                        .check_route(&key.route_key, origin_url, resolved_route)
                });
                {
                    let mut guard = self.state.lock();
                    if guard
                        .inflight
                        .get(key)
                        .is_some_and(|current| Arc::ptr_eq(current, &inflight))
                    {
                        guard.inflight.remove(key);
                    }
                    if let (Ok(entry), Some(check)) = (&res, route_check) {
                        match check {
                            RouteCheck::Unchanged => {
                                guard.insert(key.clone(), Arc::clone(entry));
                            }
                            RouteCheck::MetadataUpdated(next) => {
                                *entry.route.lock() = next;
                                guard.insert(key.clone(), Arc::clone(entry));
                            }
                            RouteCheck::Changed => {}
                        }
                    }
                    *inflight.result.lock() = Some(res.clone());
                    leader_guard.completed = true;
                }
                inflight.notify.notify_waiters();
                res.map(|entry| (entry, false))
            }
        }
    }

    async fn connect_entry(
        &self,
        key: &ProbePoolKey,
        origin_url: &Url,
        resolved_route: &ResolvedRoute,
        use_tls: bool,
        tls_config: &Arc<rustls::ClientConfig>,
        cancel: &CancellationToken,
        hub_token: &CancellationToken,
    ) -> Result<Arc<PooledEntry>, TransportError> {
        let connected = connect_probe_stream(
            &key.proxy,
            key.host.as_str(),
            key.port,
            use_tls,
            tls_config,
            self.config.connect_timeout,
            cancel,
            hub_token,
        )
        .await?;

        let transport = if connected.is_h2 {
            let (send_req, mut conn) = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(TransportError::Cancelled),
                _ = hub_token.cancelled() => return Err(TransportError::Closed),
                res = tokio::time::timeout(self.config.connect_timeout, h2::client::handshake(connected.io)) => {
                    match res {
                        Ok(Ok(pair)) => pair,
                        Ok(Err(err)) => return Err(TransportError::Probe {
                            reason: SmolStr::new(format!("h2 handshake failed: {err}")),
                            is_timeout: false,
                        }),
                        Err(_) => return Err(TransportError::Probe {
                            reason: SmolStr::new_static("h2 handshake timed out"),
                            is_timeout: true,
                        }),
                    }
                }
            };
            let ping_pong = conn.ping_pong().ok_or_else(|| TransportError::Probe {
                reason: SmolStr::new_static("h2 connection missing ping_pong handle"),
                is_timeout: false,
            })?;
            let driver_cancel = hub_token.child_token();
            let task_cancel = driver_cancel.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = task_cancel.cancelled() => {}
                    _ = conn => {}
                }
                task_cancel.cancel();
            });
            PooledTransport::H2(PooledH2 {
                ping_pong: AsyncMutex::new(ping_pong),
                _send_req: send_req,
                driver_cancel,
            })
        } else {
            let request_bytes = format_h1_head_request(
                key.host.as_str(),
                key.port,
                use_tls,
                self.policy.user_agent.as_str(),
            );
            PooledTransport::H1(PooledH1 {
                io: AsyncMutex::new(Some(connected.io)),
                request_bytes,
            })
        };

        Ok(Arc::new(PooledEntry {
            origin_url: origin_url.clone(),
            route: Mutex::new(resolved_route.clone()),
            transport,
            last_used: Mutex::new(Instant::now()),
        }))
    }

    async fn execute_probe(
        &self,
        key: &ProbePoolKey,
        entry: &Arc<PooledEntry>,
        cancel: &CancellationToken,
        hub_token: &CancellationToken,
    ) -> Result<ProbeSample, ProbeOutcome> {
        match &entry.transport {
            PooledTransport::H2(h2_entry) => {
                let mut pp = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Closed)),
                    guard = h2_entry.ping_pong.lock() => guard,
                };
                if h2_entry.driver_cancel.is_cancelled() {
                    return Err(ProbeOutcome::DeadPooled(TransportError::Probe {
                        reason: SmolStr::new_static("h2 connection closed"),
                        is_timeout: false,
                    }));
                }
                let t0 = Instant::now();
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Closed)),
                    res = tokio::time::timeout(self.config.probe_timeout, pp.ping(h2::Ping::opaque())) => res,
                };
                match res {
                    Ok(Ok(_pong)) => {
                        let elapsed = t0.elapsed();
                        *entry.last_used.lock() = Instant::now();
                        Ok(ProbeSample {
                            rtt_ms: u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX),
                            protocol: ProbeProtocol::Http2Ping,
                        })
                    }
                    Ok(Err(err)) => Err(ProbeOutcome::DeadPooled(TransportError::Probe {
                        reason: SmolStr::new(format!("h2 ping failed: {err}")),
                        is_timeout: false,
                    })),
                    Err(_) => Err(ProbeOutcome::Fatal(TransportError::Probe {
                        reason: SmolStr::new_static("h2 ping timed out"),
                        is_timeout: true,
                    })),
                }
            }
            PooledTransport::H1(h1_entry) => {
                let mut io_slot = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Closed)),
                    guard = h1_entry.io.lock() => guard,
                };
                let Some(mut io) = io_slot.take() else {
                    return Err(ProbeOutcome::DeadPooled(TransportError::Probe {
                        reason: SmolStr::new_static("h1 connection unavailable"),
                        is_timeout: false,
                    }));
                };
                let t0 = Instant::now();
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Closed)),
                    res = tokio::time::timeout(self.config.probe_timeout, run_h1_head(&mut io, &h1_entry.request_bytes)) => res,
                };
                match res {
                    Ok(Ok(keep_alive)) => {
                        let elapsed = t0.elapsed();
                        *entry.last_used.lock() = Instant::now();
                        if keep_alive {
                            *io_slot = Some(io);
                        } else {
                            drop(io);
                            drop(io_slot);
                            self.state.lock().evict_if_same(key, entry);
                        }
                        Ok(ProbeSample {
                            rtt_ms: u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX),
                            protocol: ProbeProtocol::Http1Head,
                        })
                    }
                    Ok(Err(err)) => Err(ProbeOutcome::DeadPooled(err)),
                    Err(_) => Err(ProbeOutcome::Fatal(TransportError::Probe {
                        reason: SmolStr::new_static("h1 head probe timed out"),
                        is_timeout: true,
                    })),
                }
            }
        }
    }
}

fn normalize_origin(
    url: &Url,
    allow_plaintext: bool,
) -> Result<(&'static str, SmolStr, u16, bool), TransportError> {
    let (scheme, default_port, use_tls) = match url.scheme() {
        "wss" | "https" => ("https", 443u16, true),
        "ws" | "http" if allow_plaintext => ("http", 80u16, false),
        other => {
            return Err(TransportError::InvalidProbeScheme {
                scheme: SmolStr::new(other),
            });
        }
    };
    let raw_host = url.host_str().ok_or_else(|| TransportError::Probe {
        reason: SmolStr::new_static("probe url missing host"),
        is_timeout: false,
    })?;
    let host = raw_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_host);
    if host.is_empty() {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("probe url empty host"),
            is_timeout: false,
        });
    }
    let port = url.port().unwrap_or(default_port);
    Ok((scheme, SmolStr::new(host), port, use_tls))
}

fn format_h1_head_request(host: &str, port: u16, use_tls: bool, user_agent: &str) -> Bytes {
    let default_port = if use_tls { 443 } else { 80 };
    let host_part = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let host_header = if port == default_port {
        host_part
    } else {
        format!("{host_part}:{port}")
    };
    Bytes::from(format!(
        "HEAD / HTTP/1.1\r\nHost: {host_header}\r\nConnection: keep-alive\r\nUser-Agent: {user_agent}\r\n\r\n"
    ))
}

async fn run_h1_head(io: &mut ProbeIo, request_bytes: &[u8]) -> Result<bool, TransportError> {
    io.write_all(request_bytes)
        .await
        .map_err(|err| TransportError::Probe {
            reason: SmolStr::new(format!("h1 write failed: {err}")),
            is_timeout: false,
        })?;
    io.flush().await.map_err(|err| TransportError::Probe {
        reason: SmolStr::new(format!("h1 flush failed: {err}")),
        is_timeout: false,
    })?;

    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|err| TransportError::Probe {
                reason: SmolStr::new(format!("h1 read failed: {err}")),
                is_timeout: false,
            })?;
        if n == 0 {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("h1 server closed before response headers"),
                is_timeout: false,
            });
        }
        if buf.len() + n > MAX_H1_HEADER_BYTES {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("h1 response headers exceed limit"),
                is_timeout: false,
            });
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };

    parse_h1_response(&buf, header_end)
}

fn parse_h1_response(buf: &[u8], header_end: usize) -> Result<bool, TransportError> {
    let header_str =
        std::str::from_utf8(&buf[..header_end]).map_err(|_| TransportError::Probe {
            reason: SmolStr::new_static("h1 response invalid utf-8 headers"),
            is_timeout: false,
        })?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().ok_or_else(|| TransportError::Probe {
        reason: SmolStr::new_static("h1 response missing status line"),
        is_timeout: false,
    })?;
    let (is_http11, rest) = if let Some(rest) = status_line.strip_prefix("HTTP/1.1 ") {
        (true, rest)
    } else if let Some(rest) = status_line.strip_prefix("HTTP/1.0 ") {
        (false, rest)
    } else {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("h1 response invalid protocol version"),
            is_timeout: false,
        });
    };
    let code_str = rest.split_ascii_whitespace().next().unwrap_or("");
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("h1 response invalid status code"),
            is_timeout: false,
        });
    }

    let mut connection_close = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("connection")
            && value
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("close"))
        {
            connection_close = true;
        }
    }

    let has_trailing = buf.len() != header_end + 4;
    Ok(is_http11 && !connection_close && !has_trailing)
}
