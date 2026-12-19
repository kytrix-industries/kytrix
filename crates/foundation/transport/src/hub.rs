use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use smol_str::SmolStr;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    error::TransportError,
    http::{HttpClientPool, HttpExecutor},
    probe::EndpointProber,
    proxy::router::{DefaultSystemProxy, ProxyRouter, ProxyTable, SystemProxyProvider},
    ws::WsClientPool,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransportPolicy {
    pub allow_plaintext: bool,
    pub extra_root_certificates: Vec<Bytes>,
    pub user_agent: SmolStr,
}

impl Default for TransportPolicy {
    fn default() -> Self {
        Self {
            allow_plaintext: false,
            extra_root_certificates: Vec::new(),
            user_agent: SmolStr::new_static(concat!("Kytrix/", env!("CARGO_PKG_VERSION"))),
        }
    }
}

pub struct LifecycleBarrier {
    cancel: CancellationToken,
    active: AtomicUsize,
    idle: Notify,
}

impl Default for LifecycleBarrier {
    fn default() -> Self {
        Self::new()
    }
}

impl LifecycleBarrier {
    pub fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            active: AtomicUsize::new(0),
            idle: Notify::new(),
        }
    }

    pub fn child(self: &Arc<Self>) -> Arc<Self> {
        Arc::new(Self {
            cancel: self.cancel.child_token(),
            active: AtomicUsize::new(0),
            idle: Notify::new(),
        })
    }

    pub fn token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn active_count(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn begin(self: &Arc<Self>) -> Result<TransportPermit, TransportError> {
        if self.cancel.is_cancelled() {
            return Err(TransportError::Closed);
        }
        self.active.fetch_add(1, Ordering::AcqRel);
        Ok(TransportPermit {
            barrier: Arc::clone(self),
        })
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub async fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        self.cancel.cancel();
        let wait_fut = async {
            loop {
                let notified = self.idle.notified();
                if self.active.load(Ordering::Acquire) == 0 {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(timeout, wait_fut).await.is_ok()
    }
}

pub struct TransportPermit {
    barrier: Arc<LifecycleBarrier>,
}

impl Drop for TransportPermit {
    fn drop(&mut self) {
        if self.barrier.active.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.barrier.idle.notify_waiters();
        }
    }
}

pub struct TransportHub {
    policy: TransportPolicy,
    router: Arc<ProxyRouter>,
    http_pool: Arc<HttpClientPool>,
    ws_pool: Arc<WsClientPool>,
    prober: Arc<EndpointProber>,
    lifecycle: Arc<LifecycleBarrier>,
}

impl TransportHub {
    pub fn new(policy: TransportPolicy) -> Self {
        Self::with_proxy_router(
            policy,
            Arc::new(ProxyRouter::new(
                ProxyTable::default(),
                Arc::new(DefaultSystemProxy::default()),
            )),
        )
    }

    pub fn with_system_proxy(
        policy: TransportPolicy,
        initial: ProxyTable,
        system: Arc<dyn SystemProxyProvider>,
    ) -> Self {
        Self::with_proxy_router(policy, Arc::new(ProxyRouter::new(initial, system)))
    }

    pub fn with_proxy_router(policy: TransportPolicy, router: Arc<ProxyRouter>) -> Self {
        let http_pool = Arc::new(HttpClientPool::new(policy.clone()));
        let ws_pool = Arc::new(WsClientPool::new(policy.clone()));
        let lifecycle = Arc::new(LifecycleBarrier::new());
        let prober = Arc::new(EndpointProber::new(
            policy.clone(),
            Arc::clone(&router),
            Arc::clone(&lifecycle),
        ));
        Self {
            policy,
            router,
            http_pool,
            ws_pool,
            prober,
            lifecycle,
        }
    }

    pub fn policy(&self) -> &TransportPolicy {
        &self.policy
    }

    pub fn router(&self) -> &Arc<ProxyRouter> {
        &self.router
    }

    pub fn http_pool(&self) -> &Arc<HttpClientPool> {
        &self.http_pool
    }

    pub fn ws_pool(&self) -> &Arc<WsClientPool> {
        &self.ws_pool
    }

    pub fn prober(&self) -> &Arc<EndpointProber> {
        &self.prober
    }

    pub fn lifecycle(&self) -> &Arc<LifecycleBarrier> {
        &self.lifecycle
    }

    pub fn evict_stale(&self, current_generation: u64) {
        self.http_pool.evict_stale(current_generation);
        self.ws_pool.evict_stale(current_generation);
        self.prober.evict_stale(current_generation);
    }

    pub fn http(&self) -> HttpExecutor {
        HttpExecutor::new(
            Arc::clone(&self.router),
            Arc::clone(&self.http_pool),
            Arc::clone(&self.lifecycle),
        )
    }

    pub async fn shutdown(&self, timeout: Duration) -> bool {
        self.lifecycle.shutdown_and_wait(timeout).await
    }
}
