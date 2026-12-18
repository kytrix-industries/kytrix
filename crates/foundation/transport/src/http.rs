use std::{collections::VecDeque, sync::Arc, time::Duration};

use ahash::AHashMap;
use bytes::{Bytes, BytesMut};
use http::{HeaderMap, Method, StatusCode, header::LOCATION};
use parking_lot::RwLock;
use reqwest::{Certificate, Client, Proxy, redirect::Policy as RedirectPolicy};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    dns::LocalhostDnsResolver,
    error::TransportError,
    hub::{LifecycleBarrier, TransportPermit, TransportPolicy},
    proxy::router::{ProxyRouter, ResolvedProxy, ResolvedRoute, RouteKey},
};

const MAX_POOLED_CLIENTS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct HttpProfile {
    pub name: &'static str,
    pub connect_timeout: Duration,
    pub request_timeout: Option<Duration>,
    pub max_redirects: usize,
    pub max_body_bytes: usize,
}

impl HttpProfile {
    pub const fn api() -> Self {
        Self {
            name: "api",
            connect_timeout: Duration::from_secs(10),
            request_timeout: Some(Duration::from_secs(15)),
            max_redirects: 0,
            max_body_bytes: 30 * 1024 * 1024,
        }
    }

    pub const fn media() -> Self {
        Self {
            name: "media",
            connect_timeout: Duration::from_secs(10),
            request_timeout: Some(Duration::from_secs(30)),
            max_redirects: 4,
            max_body_bytes: 32 * 1024 * 1024,
        }
    }

    pub const fn metadata() -> Self {
        Self {
            name: "metadata",
            connect_timeout: Duration::from_secs(10),
            request_timeout: Some(Duration::from_secs(30)),
            max_redirects: 10,
            max_body_bytes: 64 * 1024,
        }
    }

    pub const fn download(max_body_bytes: usize) -> Self {
        Self {
            name: "download",
            connect_timeout: Duration::from_secs(10),
            request_timeout: None,
            max_redirects: 10,
            max_body_bytes,
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct PoolKey {
    proxy: ResolvedProxy,
    profile: HttpProfile,
    table_generation: u64,
}

struct LruPool {
    entries: AHashMap<PoolKey, Client>,
    order: VecDeque<PoolKey>,
    capacity: usize,
}

impl LruPool {
    fn new(capacity: usize) -> Self {
        Self {
            entries: AHashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    fn get(&self, key: &PoolKey) -> Option<Client> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: PoolKey, client: Client) {
        if self.entries.len() >= self.capacity
            && let Some(evicted) = self.order.pop_front()
        {
            self.entries.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, client);
    }

    fn evict_stale(&mut self, current_generation: u64) {
        self.order
            .retain(|k| k.table_generation >= current_generation);
        self.entries
            .retain(|k, _| k.table_generation >= current_generation);
    }
}

pub struct HttpClientPool {
    policy: TransportPolicy,
    pool: RwLock<LruPool>,
}

impl HttpClientPool {
    pub fn new(policy: TransportPolicy) -> Self {
        Self::with_capacity(policy, MAX_POOLED_CLIENTS)
    }

    pub fn with_capacity(policy: TransportPolicy, capacity: usize) -> Self {
        Self {
            policy,
            pool: RwLock::new(LruPool::new(capacity.max(1))),
        }
    }

    pub fn len(&self) -> usize {
        self.pool.read().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pool.read().entries.is_empty()
    }

    pub fn evict_stale(&self, current_generation: u64) {
        self.pool.write().evict_stale(current_generation);
    }

    pub fn client(
        &self,
        route: &ResolvedRoute,
        profile: HttpProfile,
    ) -> Result<Client, TransportError> {
        let key = PoolKey {
            proxy: route.proxy.clone(),
            profile,
            table_generation: route.table_generation,
        };
        if let Some(existing) = self.pool.read().get(&key) {
            return Ok(existing);
        }
        let built = build_http_client(&self.policy, &route.proxy, profile)?;
        self.pool.write().insert(key, built.clone());
        Ok(built)
    }
}

pub(crate) fn build_http_client(
    policy: &TransportPolicy,
    proxy: &ResolvedProxy,
    profile: HttpProfile,
) -> Result<Client, TransportError> {
    let mut builder = Client::builder()
        .connect_timeout(profile.connect_timeout)
        .https_only(!policy.allow_plaintext)
        .tcp_nodelay(true)
        .redirect(RedirectPolicy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .dns_resolver(LocalhostDnsResolver)
        .user_agent(policy.user_agent.as_str());

    if let Some(timeout) = profile.request_timeout {
        builder = builder.timeout(timeout);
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

pub type HostAllowlist = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub route_key: RouteKey,
    pub method: Method,
    pub url: Url,
    pub profile: HttpProfile,
    pub headers: HeaderMap,
    pub body: Option<Bytes>,
}

impl HttpRequest {
    pub fn get(route_key: RouteKey, url: Url, profile: HttpProfile) -> Self {
        Self {
            route_key,
            method: Method::GET,
            url,
            profile,
            headers: HeaderMap::new(),
            body: None,
        }
    }
}

pub struct HttpResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub final_url: Url,
    pub route: ResolvedRoute,
    raw: reqwest::Response,
    _permit: TransportPermit,
}

impl HttpResponse {
    pub fn content_length(&self) -> Option<u64> {
        self.raw.content_length()
    }

    pub async fn next_chunk(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<Bytes>, TransportError> {
        next_chunk_cancellable(&mut self.raw, cancel).await
    }

    pub async fn read_bytes_limited(
        mut self,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Bytes, TransportError> {
        if let Some(len) = self.raw.content_length()
            && len > limit as u64
        {
            return Err(TransportError::ResponseBodyTooLarge {
                limit,
                actual: Some(len),
            });
        }
        let initial_cap = self
            .raw
            .content_length()
            .map(|n| (n as usize).min(limit).min(256 * 1024))
            .unwrap_or(0);
        let mut buf = BytesMut::with_capacity(initial_cap);
        while let Some(chunk) = next_chunk_cancellable(&mut self.raw, cancel).await? {
            if buf.len().saturating_add(chunk.len()) > limit {
                return Err(TransportError::ResponseBodyTooLarge {
                    limit,
                    actual: Some((buf.len() + chunk.len()) as u64),
                });
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf.freeze())
    }

    pub async fn stream_limited(
        mut self,
        limit: usize,
        cancel: &CancellationToken,
        on_chunk: &mut dyn FnMut(Bytes) -> Result<(), TransportError>,
    ) -> Result<u64, TransportError> {
        if let Some(len) = self.raw.content_length()
            && len > limit as u64
        {
            return Err(TransportError::ResponseBodyTooLarge {
                limit,
                actual: Some(len),
            });
        }
        let mut total = 0u64;
        while let Some(chunk) = next_chunk_cancellable(&mut self.raw, cancel).await? {
            total = total.saturating_add(chunk.len() as u64);
            if total > limit as u64 {
                return Err(TransportError::ResponseBodyTooLarge {
                    limit,
                    actual: Some(total),
                });
            }
            on_chunk(chunk)?;
        }
        Ok(total)
    }
}

async fn next_chunk_cancellable(
    response: &mut reqwest::Response,
    cancel: &CancellationToken,
) -> Result<Option<Bytes>, TransportError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(TransportError::Cancelled),
        chunk = response.chunk() => chunk.map_err(|err| TransportError::ResponseRead {
            reason: SmolStr::new(err.to_string()),
        }),
    }
}

#[derive(Clone)]
pub struct HttpExecutor {
    router: Arc<ProxyRouter>,
    pool: Arc<HttpClientPool>,
    lifecycle: Arc<LifecycleBarrier>,
}

impl HttpExecutor {
    pub fn new(
        router: Arc<ProxyRouter>,
        pool: Arc<HttpClientPool>,
        lifecycle: Arc<LifecycleBarrier>,
    ) -> Self {
        Self {
            router,
            pool,
            lifecycle,
        }
    }

    pub async fn send(
        &self,
        request: HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, TransportError> {
        let permit = self.lifecycle.begin()?;
        let combined = cancel.child_token();
        let hub_token = self.lifecycle.token();
        let route = self.router.resolve(&request.route_key, &request.url)?;
        let client = self.pool.client(&route, request.profile)?;

        let mut req = client
            .request(request.method, request.url.clone())
            .headers(request.headers);
        if let Some(payload) = request.body {
            req = req.body(payload);
        }

        let raw = tokio::select! {
            biased;
            _ = combined.cancelled() => return Err(TransportError::Cancelled),
            _ = hub_token.cancelled() => return Err(TransportError::Closed),
            res = req.send() => res.map_err(map_reqwest_error)?,
        };

        Ok(HttpResponse {
            status: raw.status(),
            headers: raw.headers().clone(),
            final_url: request.url,
            route,
            raw,
            _permit: permit,
        })
    }

    pub async fn get_with_redirects(
        &self,
        route_key: &RouteKey,
        initial_url: Url,
        profile: HttpProfile,
        headers: HeaderMap,
        allow_host: Option<&HostAllowlist>,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, TransportError> {
        let mut current_url = initial_url;
        if let Some(check) = allow_host
            && !check(&current_url)
        {
            return Err(TransportError::RedirectDisallowedHost {
                host: SmolStr::new(current_url.host_str().unwrap_or("")),
            });
        }

        let mut hops = 0usize;
        loop {
            let response = self
                .send(
                    HttpRequest {
                        route_key: route_key.clone(),
                        method: Method::GET,
                        url: current_url.clone(),
                        profile,
                        headers: headers.clone(),
                        body: None,
                    },
                    cancel,
                )
                .await?;

            if !is_followable_redirect(response.status) {
                return Ok(response);
            }

            if hops >= profile.max_redirects {
                return Err(TransportError::RedirectLimit {
                    limit: profile.max_redirects,
                });
            }

            let location_raw = response
                .headers
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(TransportError::RedirectMissingLocation)?;

            let next_url = current_url.join(location_raw).map_err(|_| {
                TransportError::RedirectMalformedLocation {
                    location: SmolStr::new(location_raw),
                }
            })?;

            validate_redirect_target(&current_url, &next_url, allow_host)?;
            current_url = next_url;
            hops += 1;
        }
    }
}

pub(crate) fn is_followable_redirect(status: StatusCode) -> bool {
    status.is_redirection() && status != StatusCode::NOT_MODIFIED
}

pub(crate) fn validate_redirect_target(
    from: &Url,
    to: &Url,
    allow_host: Option<&HostAllowlist>,
) -> Result<(), TransportError> {
    if !matches!(to.scheme(), "http" | "https") {
        return Err(TransportError::RedirectDisallowedScheme {
            scheme: SmolStr::new(to.scheme()),
        });
    }
    if from.scheme() == "https" && to.scheme() != "https" {
        return Err(TransportError::RedirectDowngrade);
    }
    if let Some(check) = allow_host
        && !check(to)
    {
        return Err(TransportError::RedirectDisallowedHost {
            host: SmolStr::new(to.host_str().unwrap_or("")),
        });
    }
    Ok(())
}

fn map_reqwest_error(err: reqwest::Error) -> TransportError {
    TransportError::Request {
        reason: SmolStr::new(err.to_string()),
        is_connect: err.is_connect(),
        is_timeout: err.is_timeout(),
    }
}
