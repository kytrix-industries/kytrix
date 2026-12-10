pub mod parse;

#[cfg(target_os = "linux")]
mod os_linux;
#[cfg(target_os = "macos")]
mod os_macos;
#[cfg(windows)]
pub(crate) mod os_windows;

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use smol_str::SmolStr;
use tokio::sync::watch;
use url::Url;

use crate::error::TransportError;

#[cfg(target_os = "linux")]
pub type DefaultSystemProxy = os_linux::LinuxSystemProxy;
#[cfg(target_os = "macos")]
pub type DefaultSystemProxy = os_macos::MacosSystemProxy;
#[cfg(windows)]
pub type DefaultSystemProxy = os_windows::WindowsSystemProxy;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RouteKey(SmolStr);

impl RouteKey {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self(value.into())
    }

    pub const fn new_static(value: &'static str) -> Self {
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
pub struct ProxyAuth {
    pub username: SmolStr,
    pub password: SmolStr,
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyAuth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ProxyEndpoint {
    pub host: SmolStr,
    pub port: u16,
    pub auth: Option<ProxyAuth>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Socks5Endpoint {
    pub host: SmolStr,
    pub port: u16,
    pub auth: Option<ProxyAuth>,
    pub resolve_dns_at_remote: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ProxyRule {
    Direct,
    System,
    Http(ProxyEndpoint),
    Socks5(Socks5Endpoint),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ResolvedProxy {
    Direct,
    Http(ProxyEndpoint),
    Socks5(Socks5Endpoint),
}

impl ResolvedProxy {
    pub const fn is_direct(&self) -> bool {
        matches!(self, Self::Direct)
    }

    pub fn endpoint_url(&self) -> Option<String> {
        match self {
            Self::Direct => None,
            Self::Http(ep) => Some(format_proxy_url(
                "http",
                &ep.host,
                ep.port,
                ep.auth.as_ref(),
            )),
            Self::Socks5(ep) => {
                let scheme = if ep.resolve_dns_at_remote {
                    "socks5h"
                } else {
                    "socks5"
                };
                Some(format_proxy_url(
                    scheme,
                    &ep.host,
                    ep.port,
                    ep.auth.as_ref(),
                ))
            }
        }
    }
}

fn format_proxy_url(scheme: &str, host: &str, port: u16, auth: Option<&ProxyAuth>) -> String {
    let host_part = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    match auth {
        Some(creds) => {
            let user = utf8_percent_encode(creds.username.as_str(), NON_ALPHANUMERIC);
            let pass = utf8_percent_encode(creds.password.as_str(), NON_ALPHANUMERIC);
            format!("{scheme}://{user}:{pass}@{host_part}:{port}")
        }
        None => format!("{scheme}://{host_part}:{port}"),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedRoute {
    pub proxy: ResolvedProxy,
    pub table_generation: u64,
    pub os_fingerprint: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxyTable {
    pub default: ProxyRule,
    pub overrides: AHashMap<RouteKey, ProxyRule>,
    pub generation: u64,
}

impl Default for ProxyTable {
    fn default() -> Self {
        Self {
            default: ProxyRule::Direct,
            overrides: AHashMap::new(),
            generation: 1,
        }
    }
}

impl ProxyTable {
    pub fn with_default(mut self, rule: ProxyRule) -> Self {
        self.default = rule;
        self
    }

    pub fn with_override(mut self, key: RouteKey, rule: ProxyRule) -> Self {
        self.overrides.insert(key, rule);
        self
    }

    pub fn rule_for(&self, key: &RouteKey) -> &ProxyRule {
        self.overrides.get(key).unwrap_or(&self.default)
    }
}

pub trait SystemProxyProvider: Send + Sync {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError>;
    fn fingerprint(&self) -> u64;
}

const OS_FINGERPRINT_TTL: Duration = Duration::from_secs(2);

struct CachedFingerprint {
    value: u64,
    updated_at: Instant,
}

pub struct ProxyRouter {
    table: ArcSwap<ProxyTable>,
    generation: AtomicU64,
    watch_tx: watch::Sender<Arc<ProxyTable>>,
    system: Arc<dyn SystemProxyProvider>,
    os_cache: Mutex<Option<CachedFingerprint>>,
}

impl ProxyRouter {
    pub fn new(initial: ProxyTable, system: Arc<dyn SystemProxyProvider>) -> Self {
        let generation = initial.generation.max(1);
        let mut table = initial;
        table.generation = generation;
        let shared = Arc::new(table);
        let (watch_tx, _) = watch::channel(Arc::clone(&shared));
        Self {
            table: ArcSwap::from(shared),
            generation: AtomicU64::new(generation),
            watch_tx,
            system,
            os_cache: Mutex::new(None),
        }
    }

    pub fn current_table(&self) -> Arc<ProxyTable> {
        self.table.load_full()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<ProxyTable>> {
        self.watch_tx.subscribe()
    }

    pub fn update_table(&self, mut next: ProxyTable) -> u64 {
        let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        next.generation = next_gen;
        let shared = Arc::new(next);
        self.table.store(Arc::clone(&shared));
        let _ = self.watch_tx.send(shared);
        next_gen
    }

    pub fn refresh_os_fingerprint(&self) -> u64 {
        let value = self.system.fingerprint();
        *self.os_cache.lock() = Some(CachedFingerprint {
            value,
            updated_at: Instant::now(),
        });
        value
    }

    pub fn os_fingerprint(&self) -> u64 {
        let mut guard = self.os_cache.lock();
        if let Some(cached) = guard.as_ref()
            && cached.updated_at.elapsed() < OS_FINGERPRINT_TTL
        {
            return cached.value;
        }
        let value = self.system.fingerprint();
        *guard = Some(CachedFingerprint {
            value,
            updated_at: Instant::now(),
        });
        value
    }

    pub fn resolve(&self, route: &RouteKey, target: &Url) -> Result<ResolvedRoute, TransportError> {
        let snapshot = self.table.load();
        let table_generation = snapshot.generation;
        match snapshot.rule_for(route) {
            ProxyRule::Direct => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Direct,
                table_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Http(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Http(ep.clone()),
                table_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Socks5(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Socks5(ep.clone()),
                table_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::System => {
                let os_fingerprint = self.os_fingerprint();
                let proxy = self.system.resolve(target)?;
                Ok(ResolvedRoute {
                    proxy,
                    table_generation,
                    os_fingerprint,
                })
            }
        }
    }
}
