use std::{
    fmt,
    sync::Arc,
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

pub type DefaultSystemProxy = super::system::OsSystemProxy;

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

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub enum ProxyRule {
    #[default]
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
    pub rule_is_system: bool,
    pub route_generation: u64,
    pub system_generation: u64,
    pub os_fingerprint: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RouteCheck {
    Unchanged,
    MetadataUpdated(ResolvedRoute),
    Changed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxyUpdateOutcome {
    pub table_generation: u64,
    pub changed: bool,
    pub default_changed: bool,
    pub changed_routes: Arc<[RouteKey]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxyRouterEvent {
    pub table_generation: u64,
    pub system_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RoutePoolStatus {
    Keep,
    UpdateMetadata {
        route_generation: u64,
        rule_is_system: bool,
        system_generation: u64,
    },
    Evict,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProxyTable {
    pub default: ProxyRule,
    pub overrides: AHashMap<RouteKey, ProxyRule>,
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

    pub fn uses_system(&self) -> bool {
        matches!(self.default, ProxyRule::System)
            || self
                .overrides
                .values()
                .any(|r| matches!(r, ProxyRule::System))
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

pub(crate) struct RouterState {
    table: Arc<ProxyTable>,
    table_generation: u64,
    default_generation: u64,
    route_generations: Arc<AHashMap<RouteKey, u64>>,
    system_generation: u64,
}

impl RouterState {
    pub(crate) fn table_generation(&self) -> u64 {
        self.table_generation
    }

    pub(crate) fn system_generation(&self) -> u64 {
        self.system_generation
    }

    pub(crate) fn route_generation_for(&self, key: &RouteKey) -> u64 {
        self.route_generations
            .get(key)
            .copied()
            .unwrap_or(self.default_generation)
    }

    pub(crate) fn check_pool_entry(
        &self,
        route_key: &RouteKey,
        proxy: &ResolvedProxy,
        route_gen: u64,
        rule_is_system: bool,
        system_gen: u64,
    ) -> RoutePoolStatus {
        let cur_route_gen = self.route_generation_for(route_key);
        let cur_sys_gen = self.system_generation;
        if route_gen == cur_route_gen && (!rule_is_system || system_gen == cur_sys_gen) {
            return RoutePoolStatus::Keep;
        }
        let concrete_proxy = match self.table.rule_for(route_key) {
            ProxyRule::Direct => Some(ResolvedProxy::Direct),
            ProxyRule::Http(ep) => Some(ResolvedProxy::Http(ep.clone())),
            ProxyRule::Socks5(ep) => Some(ResolvedProxy::Socks5(ep.clone())),
            ProxyRule::System => None,
        };
        match concrete_proxy {
            Some(ref resolved) if resolved == proxy => RoutePoolStatus::UpdateMetadata {
                route_generation: cur_route_gen,
                rule_is_system: false,
                system_generation: cur_sys_gen,
            },
            _ => RoutePoolStatus::Evict,
        }
    }
}

pub struct ProxyRouter {
    state: ArcSwap<RouterState>,
    write_lock: Mutex<()>,
    watch_tx: watch::Sender<ProxyRouterEvent>,
    system: Arc<dyn SystemProxyProvider>,
    os_cache: Mutex<Option<CachedFingerprint>>,
}

impl ProxyRouter {
    pub fn new(initial: ProxyTable, system: Arc<dyn SystemProxyProvider>) -> Self {
        let state = Arc::new(RouterState {
            table: Arc::new(initial),
            table_generation: 1,
            default_generation: 1,
            route_generations: Arc::new(AHashMap::new()),
            system_generation: 1,
        });
        let initial_event = ProxyRouterEvent {
            table_generation: 1,
            system_generation: 1,
        };
        let (watch_tx, _) = watch::channel(initial_event);
        Self {
            state: ArcSwap::from(state),
            write_lock: Mutex::new(()),
            watch_tx,
            system,
            os_cache: Mutex::new(None),
        }
    }

    pub fn current_table(&self) -> Arc<ProxyTable> {
        Arc::clone(&self.state.load().table)
    }

    pub fn current_event(&self) -> ProxyRouterEvent {
        let state = self.state.load();
        ProxyRouterEvent {
            table_generation: state.table_generation,
            system_generation: state.system_generation,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<ProxyRouterEvent> {
        self.watch_tx.subscribe()
    }

    pub fn update_table(&self, next: ProxyTable) -> ProxyUpdateOutcome {
        let _write = self.write_lock.lock();
        let prev = self.state.load_full();
        let default_changed = prev.table.default != next.default;
        let next_seq = prev.table_generation + 1;

        let mut changed_routes = Vec::new();
        let (next_default_gen, next_route_generations) = if !default_changed {
            for (key, new_rule) in &next.overrides {
                if prev.table.rule_for(key) != new_rule {
                    changed_routes.push(key.clone());
                }
            }
            for (key, old_rule) in &prev.table.overrides {
                if !next.overrides.contains_key(key) && old_rule != &next.default {
                    changed_routes.push(key.clone());
                }
            }
            if changed_routes.is_empty() {
                return ProxyUpdateOutcome {
                    table_generation: prev.table_generation,
                    changed: false,
                    default_changed: false,
                    changed_routes: Arc::from([]),
                };
            }
            let mut next_gens = (*prev.route_generations).clone();
            for key in &changed_routes {
                next_gens.insert(key.clone(), next_seq);
            }
            (prev.default_generation, next_gens)
        } else {
            let mut next_gens =
                AHashMap::with_capacity(prev.route_generations.len() + next.overrides.len());
            for (key, new_rule) in &next.overrides {
                if prev.table.rule_for(key) != new_rule {
                    changed_routes.push(key.clone());
                } else {
                    next_gens.insert(key.clone(), prev.route_generation_for(key));
                }
            }
            for (key, old_rule) in &prev.table.overrides {
                if next.overrides.contains_key(key) {
                    continue;
                }
                if old_rule != &next.default {
                    changed_routes.push(key.clone());
                } else {
                    next_gens.insert(key.clone(), prev.route_generation_for(key));
                }
            }
            for key in prev.route_generations.keys() {
                if next.overrides.contains_key(key) || prev.table.overrides.contains_key(key) {
                    continue;
                }
                changed_routes.push(key.clone());
            }
            (next_seq, next_gens)
        };

        let next_state = Arc::new(RouterState {
            table: Arc::new(next),
            table_generation: next_seq,
            default_generation: next_default_gen,
            route_generations: Arc::new(next_route_generations),
            system_generation: prev.system_generation,
        });
        let event = ProxyRouterEvent {
            table_generation: next_seq,
            system_generation: prev.system_generation,
        };
        self.state.store(next_state);
        let _ = self.watch_tx.send(event);

        ProxyUpdateOutcome {
            table_generation: next_seq,
            changed: true,
            default_changed,
            changed_routes: Arc::from(changed_routes),
        }
    }

    pub fn refresh_system_proxy(&self) -> bool {
        let value = self.system.fingerprint();
        {
            let mut cache = self.os_cache.lock();
            match cache.as_mut() {
                None => {
                    *cache = Some(CachedFingerprint {
                        value,
                        updated_at: Instant::now(),
                    });
                    return false;
                }
                Some(prev) if prev.value == value => {
                    prev.updated_at = Instant::now();
                    return false;
                }
                Some(_) => {}
            }
        }

        let _write = self.write_lock.lock();
        let mut cache = self.os_cache.lock();
        let changed = match cache.as_mut() {
            None => {
                *cache = Some(CachedFingerprint {
                    value,
                    updated_at: Instant::now(),
                });
                false
            }
            Some(prev) if prev.value == value => {
                prev.updated_at = Instant::now();
                false
            }
            Some(prev) => {
                prev.value = value;
                prev.updated_at = Instant::now();
                true
            }
        };
        if !changed {
            return false;
        }
        self.bump_system_generation_locked()
    }

    pub fn os_fingerprint(&self) -> u64 {
        {
            let cache = self.os_cache.lock();
            if let Some(cached) = cache.as_ref()
                && cached.updated_at.elapsed() < OS_FINGERPRINT_TTL
            {
                return cached.value;
            }
        }

        let value = self.system.fingerprint();
        {
            let mut cache = self.os_cache.lock();
            match cache.as_mut() {
                None => {
                    *cache = Some(CachedFingerprint {
                        value,
                        updated_at: Instant::now(),
                    });
                    return value;
                }
                Some(prev) if prev.value == value => {
                    prev.updated_at = Instant::now();
                    return value;
                }
                Some(_) => {}
            }
        }

        let _write = self.write_lock.lock();
        let mut cache = self.os_cache.lock();
        let changed = match cache.as_mut() {
            None => {
                *cache = Some(CachedFingerprint {
                    value,
                    updated_at: Instant::now(),
                });
                false
            }
            Some(prev) if prev.value == value => {
                prev.updated_at = Instant::now();
                false
            }
            Some(prev) => {
                prev.value = value;
                prev.updated_at = Instant::now();
                true
            }
        };
        if changed {
            self.bump_system_generation_locked();
        }
        value
    }

    pub fn resolve(&self, route: &RouteKey, target: &Url) -> Result<ResolvedRoute, TransportError> {
        let state = self.state.load();
        self.resolve_from_state(&state, route, target)
    }

    pub fn check_route(
        &self,
        route: &RouteKey,
        target: &Url,
        active: &ResolvedRoute,
    ) -> RouteCheck {
        let state = self.state.load();
        self.check_route_with_state(&state, route, target, active)
    }

    pub(crate) fn check_route_with_state(
        &self,
        state: &RouterState,
        route: &RouteKey,
        target: &Url,
        active: &ResolvedRoute,
    ) -> RouteCheck {
        if state.route_generation_for(route) == active.route_generation
            && (!active.rule_is_system || state.system_generation == active.system_generation)
        {
            return RouteCheck::Unchanged;
        }
        match self.resolve_from_state(state, route, target) {
            Ok(next) if next.proxy == active.proxy => RouteCheck::MetadataUpdated(next),
            Ok(_) | Err(_) => RouteCheck::Changed,
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<RouterState> {
        self.state.load_full()
    }

    #[cfg(test)]
    pub(crate) fn pool_generations(&self) -> (u64, u64, AHashMap<RouteKey, u64>, u64) {
        let state = self.state.load();
        (
            state.table_generation,
            state.default_generation,
            (*state.route_generations).clone(),
            state.system_generation,
        )
    }

    #[cfg(test)]
    pub(crate) fn expire_os_cache_for_test(&self) {
        if let Some(cached) = self.os_cache.lock().as_mut() {
            cached.updated_at = Instant::now() - OS_FINGERPRINT_TTL - Duration::from_secs(1);
        }
    }

    fn bump_system_generation_locked(&self) -> bool {
        let prev = self.state.load_full();
        let next_sys_gen = prev.system_generation + 1;
        let uses_system = prev.table.uses_system();
        let next_state = Arc::new(RouterState {
            table: Arc::clone(&prev.table),
            table_generation: prev.table_generation,
            default_generation: prev.default_generation,
            route_generations: Arc::clone(&prev.route_generations),
            system_generation: next_sys_gen,
        });
        let event = ProxyRouterEvent {
            table_generation: prev.table_generation,
            system_generation: next_sys_gen,
        };
        self.state.store(next_state);
        if uses_system {
            let _ = self.watch_tx.send(event);
        }
        uses_system
    }

    fn resolve_from_state(
        &self,
        state: &RouterState,
        route: &RouteKey,
        target: &Url,
    ) -> Result<ResolvedRoute, TransportError> {
        let route_generation = state.route_generation_for(route);
        match state.table.rule_for(route) {
            ProxyRule::Direct => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Direct,
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Http(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Http(ep.clone()),
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Socks5(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Socks5(ep.clone()),
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::System => {
                let os_fingerprint = self.os_fingerprint();
                let system_generation = self.state.load().system_generation;
                let proxy = self.system.resolve(target)?;
                Ok(ResolvedRoute {
                    proxy,
                    rule_is_system: true,
                    route_generation,
                    system_generation,
                    os_fingerprint,
                })
            }
        }
    }
}
