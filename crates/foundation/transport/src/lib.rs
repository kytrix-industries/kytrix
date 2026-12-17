mod dns;
mod error;
mod http;
mod hub;
mod proxy;
mod ws;

#[cfg(test)]
mod transport_tests;

pub use error::TransportError;
pub use http::{
    HostAllowlist, HttpClientPool, HttpExecutor, HttpProfile, HttpRequest, HttpResponse,
};
pub use hub::{LifecycleBarrier, TransportHub, TransportPermit, TransportPolicy};
pub use proxy::{
    DefaultSystemProxy, ProxyAuth, ProxyEndpoint, ProxyRouter, ProxyRule, ProxyTable,
    ResolvedProxy, ResolvedRoute, RouteKey, Socks5Endpoint, SystemProxyProvider, parse,
};
pub use ws::{WsClientPool, WsMessage, WsStream};
