use std::{collections::VecDeque, sync::Arc, time::Duration};

use ahash::AHashMap;
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use http::HeaderMap;
use parking_lot::RwLock;
use reqwest::{Certificate, Client, Proxy, redirect::Policy as RedirectPolicy};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::{
    HttpWebSocket, Options,
    close::CloseCode,
    frame::{Frame, OpCode},
};

use crate::{
    dns::LocalhostDnsResolver,
    error::TransportError,
    hub::{LifecycleBarrier, TransportPermit, TransportPolicy},
    proxy::router::{
        ProxyRouter, ResolvedProxy, ResolvedRoute, RouteKey, RoutePoolStatus, RouterState,
    },
};

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const WS_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const WS_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const WS_MAX_POOLED_CLIENTS: usize = 32;

#[derive(Clone, Eq, Hash, PartialEq)]
struct WsPoolKey {
    route_key: RouteKey,
    proxy: ResolvedProxy,
}

struct PooledWsClient {
    client: Client,
    route_generation: u64,
    rule_is_system: bool,
    system_generation: u64,
}

struct WsLruPool {
    entries: AHashMap<WsPoolKey, PooledWsClient>,
    order: VecDeque<WsPoolKey>,
    capacity: usize,
    watermark: Option<Arc<RouterState>>,
}

impl WsLruPool {
    fn new(capacity: usize) -> Self {
        Self {
            entries: AHashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
            capacity,
            watermark: None,
        }
    }

    fn get(&self, key: &WsPoolKey) -> Option<Client> {
        self.entries.get(key).map(|entry| entry.client.clone())
    }

    fn insert(&mut self, key: WsPoolKey, client: Client, route: &ResolvedRoute) {
        if let Some(wm) = &self.watermark {
            let min_gen = wm.route_generation_for(&key.route_key);
            if route.route_generation < min_gen
                || (route.rule_is_system && route.system_generation < wm.system_generation())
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
        self.entries.insert(
            key,
            PooledWsClient {
                client,
                route_generation: route.route_generation,
                rule_is_system: route.rule_is_system,
                system_generation: route.system_generation,
            },
        );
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
            match current.check_pool_entry(
                &key.route_key,
                &key.proxy,
                entry.route_generation,
                entry.rule_is_system,
                entry.system_generation,
            ) {
                RoutePoolStatus::Keep => true,
                RoutePoolStatus::UpdateMetadata {
                    route_generation,
                    rule_is_system,
                    system_generation,
                } => {
                    entry.route_generation = route_generation;
                    entry.rule_is_system = rule_is_system;
                    entry.system_generation = system_generation;
                    true
                }
                RoutePoolStatus::Evict => {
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

pub struct WsClientPool {
    policy: TransportPolicy,
    pool: RwLock<WsLruPool>,
    connect_timeout: Duration,
    write_timeout: Duration,
}

impl WsClientPool {
    pub fn new(policy: TransportPolicy) -> Self {
        Self::with_capacity(policy, WS_MAX_POOLED_CLIENTS)
    }

    pub fn with_capacity(policy: TransportPolicy, capacity: usize) -> Self {
        Self {
            policy,
            pool: RwLock::new(WsLruPool::new(capacity.max(1))),
            connect_timeout: WS_CONNECT_TIMEOUT,
            write_timeout: WS_WRITE_TIMEOUT,
        }
    }

    pub fn with_timeouts(mut self, connect_timeout: Duration, write_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self.write_timeout = write_timeout;
        self
    }

    pub fn len(&self) -> usize {
        self.pool.read().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pool.read().entries.is_empty()
    }

    pub fn evict_stale(&self, router: &ProxyRouter) {
        self.pool.write().evict_stale(router);
    }

    pub fn client(
        &self,
        route_key: &RouteKey,
        route: &ResolvedRoute,
    ) -> Result<Client, TransportError> {
        let key = WsPoolKey {
            route_key: route_key.clone(),
            proxy: route.proxy.clone(),
        };
        if let Some(existing) = self.pool.read().get(&key) {
            return Ok(existing);
        }
        let built = build_ws_client(&self.policy, &route.proxy, None)?;
        self.pool.write().insert(key, built.clone(), route);
        Ok(built)
    }

    pub async fn connect(
        &self,
        router: &ProxyRouter,
        lifecycle: &Arc<LifecycleBarrier>,
        route_key: &RouteKey,
        url: Url,
        headers: HeaderMap,
        cancel: &CancellationToken,
    ) -> Result<WsStream, TransportError> {
        validate_ws_scheme(&url, self.policy.allow_plaintext)?;
        let permit = lifecycle.begin()?;
        let route = router.resolve(route_key, &url)?;
        let client = if headers.is_empty() {
            self.client(route_key, &route)?
        } else {
            build_ws_client(&self.policy, &route.proxy, Some(headers))?
        };

        let options = Options::default()
            .with_max_payload_read(WS_MAX_FRAME_BYTES)
            .with_low_latency_compression();

        let hub_token = lifecycle.token();
        let connect_timeout = self.connect_timeout;
        let write_timeout = self.write_timeout;
        let socket = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TransportError::Cancelled),
            _ = hub_token.cancelled() => return Err(TransportError::Closed),
            res = tokio::time::timeout(connect_timeout, HttpWebSocket::reqwest(url, client, options)) => {
                match res {
                    Ok(Ok(ws)) => ws,
                    Ok(Err(err)) => return Err(TransportError::WebSocketConnect {
                        reason: SmolStr::new(err.to_string()),
                        is_timeout: false,
                    }),
                    Err(_) => return Err(TransportError::WebSocketConnect {
                        reason: SmolStr::new_static("websocket connect timed out"),
                        is_timeout: true,
                    }),
                }
            }
        };

        Ok(WsStream {
            inner: socket,
            route,
            hub_token,
            write_timeout,
            _permit: permit,
        })
    }
}

pub(crate) fn validate_ws_scheme(url: &Url, allow_plaintext: bool) -> Result<(), TransportError> {
    match url.scheme() {
        "wss" => Ok(()),
        "ws" if allow_plaintext => Ok(()),
        other => Err(TransportError::InvalidWebSocketScheme {
            scheme: SmolStr::new(other),
        }),
    }
}

pub(crate) fn build_ws_client(
    policy: &TransportPolicy,
    proxy: &ResolvedProxy,
    headers: Option<HeaderMap>,
) -> Result<Client, TransportError> {
    let mut builder = Client::builder()
        .http1_only()
        .tcp_nodelay(true)
        .connect_timeout(WS_CONNECT_TIMEOUT)
        .redirect(RedirectPolicy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .dns_resolver(LocalhostDnsResolver)
        .user_agent(policy.user_agent.as_str());

    if let Some(default_headers) = headers {
        builder = builder.default_headers(default_headers);
    }

    if let Some(proxy_url) = proxy.endpoint_url() {
        let parsed = Proxy::all(&proxy_url).map_err(|err| TransportError::InvalidProxy {
            reason: SmolStr::new(err.to_string()),
        })?;
        builder = builder.proxy(parsed);
    }

    for cert in policy
        .extra_root_certificates
        .iter()
        .filter_map(|der| Certificate::from_der(der).ok())
    {
        builder = builder.add_root_certificate(cert);
    }

    builder.build().map_err(|err| TransportError::ClientBuild {
        reason: SmolStr::new(err.to_string()),
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsMessage {
    Text(SmolStr),
    Binary(Bytes),
    Ping(Bytes),
    Pong(Bytes),
    Close,
}

pub struct WsStream {
    inner: HttpWebSocket,
    route: ResolvedRoute,
    hub_token: CancellationToken,
    write_timeout: Duration,
    _permit: TransportPermit,
}

impl WsStream {
    pub fn route(&self) -> &ResolvedRoute {
        &self.route
    }

    pub async fn send_text(
        &mut self,
        text: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        self.send_frame(Frame::text(text.into()), cancel).await
    }

    pub async fn send_binary(
        &mut self,
        data: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        self.send_frame(Frame::binary(data.into()), cancel).await
    }

    pub async fn send_ping(
        &mut self,
        payload: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        self.send_frame(Frame::ping(payload.into()), cancel).await
    }

    pub async fn send_pong(
        &mut self,
        payload: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        self.send_frame(Frame::pong(payload.into()), cancel).await
    }

    async fn send_frame(
        &mut self,
        frame: Frame,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(TransportError::Cancelled),
            _ = self.hub_token.cancelled() => Err(TransportError::Closed),
            res = tokio::time::timeout(self.write_timeout, self.inner.send(frame)) => {
                match res {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(err)) => Err(TransportError::WebSocketIo {
                        reason: SmolStr::new(err.to_string()),
                    }),
                    Err(_) => Err(TransportError::WebSocketIo {
                        reason: SmolStr::new_static("websocket write timed out"),
                    }),
                }
            }
        }
    }

    pub async fn recv(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<WsMessage>, TransportError> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(TransportError::Cancelled),
            _ = self.hub_token.cancelled() => Err(TransportError::Closed),
            next = self.inner.next() => {
                let Some(frame) = next else {
                    return Ok(None);
                };
                decode_frame(frame.opcode(), frame.into_payload()).map(Some)
            }
        }
    }

    pub async fn close(mut self) {
        let _ = tokio::time::timeout(
            WS_CLOSE_TIMEOUT,
            self.inner.send(Frame::close(CloseCode::Normal, [])),
        )
        .await;
    }
}

pub(crate) fn decode_frame(opcode: OpCode, payload: Bytes) -> Result<WsMessage, TransportError> {
    match opcode {
        OpCode::Text => {
            let text = std::str::from_utf8(&payload).map_err(|_| TransportError::WebSocketIo {
                reason: SmolStr::new_static("invalid utf-8 text frame"),
            })?;
            Ok(WsMessage::Text(SmolStr::new(text)))
        }
        OpCode::Binary => Ok(WsMessage::Binary(payload)),
        OpCode::Ping => Ok(WsMessage::Ping(payload)),
        OpCode::Pong => Ok(WsMessage::Pong(payload)),
        OpCode::Close => Ok(WsMessage::Close),
        OpCode::Continuation => Err(TransportError::WebSocketIo {
            reason: SmolStr::new_static("unexpected continuation frame"),
        }),
    }
}
