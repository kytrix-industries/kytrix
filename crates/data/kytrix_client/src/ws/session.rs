use std::{sync::Arc, time::Duration};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use data_core::{
    download::BoxFuture,
    stream::{StreamCloseReason, StreamProducer, StreamState},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use http::{HeaderMap, HeaderName, HeaderValue, header::AUTHORIZATION};
use kytrix_model::{
    domains::{
        FinancialIndexTick, NewsItem, ShippingArea, ShippingUpdate, WalletChain, WalletTransfer,
        XStreamEvent,
    },
    error::{KytrixError, MutationUnknown},
    ports::KytrixAuthService,
    session::{AuthSessionState, SessionEntitlements},
};
use kytrix_proto as proto;
use rand::Rng;
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::TransportHub,
    proxy::router::{ProxyRouterEvent, ResolvedRoute, RouteCheck},
    rtt::{WsRttAction, WsRttConfig, WsRttProber},
    ws::{WsMessage, WsStream},
};
use zeroize::Zeroizing;

use crate::{
    auth::service::{
        AuthClient, ClockFn, DEFAULT_EARLY_REFRESH_SECS, WS_RENEWAL_EARLY_REFRESH_SECS,
        map_transport_error,
    },
    endpoints::{KytrixEndpoints, ROUTE_KEY_KYTRIX},
    ws::{
        codec::{
            DecodedAuthChallenge, DecodedEvent, DecodedServerMessage, decode_server_message,
            protocol_err,
        },
        protocol::{
            ExternalRpc, ExternalWaiter, KytrixClientConfig, RequestIdGen, RpcFailure,
            SubscriptionTopic, decode_reauthenticate_response, decode_set_subscriptions_response,
            encode_reauthenticate, encode_set_subscriptions,
        },
        replay_cache::{FinancialIndexCache, ShippingAreaState, ShippingSyncError},
    },
};

pub(crate) enum SubscribeRequest {
    News(StreamProducer<NewsItem>),
    FinancialIndices {
        codes: Vec<SmolStr>,
        producer: StreamProducer<FinancialIndexTick>,
    },
    Shipping {
        area: ShippingArea,
        producer: StreamProducer<ShippingUpdate>,
    },
    Wallet {
        chain: WalletChain,
        producer: StreamProducer<WalletTransfer>,
    },
    X(StreamProducer<XStreamEvent>),
}

impl SubscribeRequest {
    fn topics(&self) -> Vec<SubscriptionTopic> {
        match self {
            Self::News(_) => vec![SubscriptionTopic::News],
            Self::FinancialIndices { codes, .. } => codes
                .iter()
                .cloned()
                .map(SubscriptionTopic::FinancialIndex)
                .collect(),
            Self::Shipping { area, .. } => {
                vec![SubscriptionTopic::GlobalShippingChokepoint(*area)]
            }
            Self::Wallet {
                chain: WalletChain::Ethereum,
                ..
            } => vec![SubscriptionTopic::EthereumWallet],
            Self::Wallet {
                chain: WalletChain::Solana,
                ..
            } => vec![SubscriptionTopic::SolanaWallet],
            Self::X(_) => vec![SubscriptionTopic::X],
        }
    }
}

pub(crate) enum SessionCommand {
    Rpc(ExternalRpc),
    Subscribe {
        request: SubscribeRequest,
        reply: oneshot::Sender<Result<(), KytrixError>>,
    },
    SubscriberCancelled(u64),
    ReauthTokenReady {
        nonce: SmolStr,
        outcome: Result<(Zeroizing<String>, String), KytrixError>,
    },
}

enum PendingWaiter {
    External(ExternalWaiter),
    Subscribe {
        sub_id: u64,
        requested: Vec<SubscriptionTopic>,
        reply: oneshot::Sender<Result<(), KytrixError>>,
    },
    InternalSync,
    Reauthenticate {
        nonce: SmolStr,
    },
}

struct PendingRpc {
    deadline: Instant,
    waiter: PendingWaiter,
}

struct PendingReauth {
    nonce: SmolStr,
    deadline: Instant,
    next_attempt_at: Option<Instant>,
    in_flight: bool,
}

pub(crate) trait WsSocket: Send {
    fn resolved_route(&self) -> ResolvedRoute;
    fn send_binary<'a>(
        &'a mut self,
        data: Bytes,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>>;
    fn send_ping<'a>(
        &'a mut self,
        payload: Bytes,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>>;
    fn recv<'a>(
        &'a mut self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>>;
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

impl WsSocket for WsStream {
    fn resolved_route(&self) -> ResolvedRoute {
        self.route().clone()
    }

    fn send_binary<'a>(
        &'a mut self,
        data: Bytes,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(WsStream::send_binary(self, data, cancel))
    }

    fn send_ping<'a>(
        &'a mut self,
        payload: Bytes,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(WsStream::send_ping(self, payload, cancel))
    }

    fn recv<'a>(
        &'a mut self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>> {
        Box::pin(WsStream::recv(self, cancel))
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(WsStream::close(*self))
    }
}

pub(crate) type WsConnectFn = Arc<
    dyn Fn(
            url::Url,
            HeaderMap,
            CancellationToken,
        ) -> BoxFuture<'static, Result<Box<dyn WsSocket>, TransportError>>
        + Send
        + Sync,
>;

pub(crate) fn default_ws_connector(transport: Arc<TransportHub>) -> WsConnectFn {
    Arc::new(move |url, headers, cancel| {
        let transport = Arc::clone(&transport);
        Box::pin(async move {
            let stream = transport
                .ws_pool()
                .connect(
                    transport.router(),
                    transport.lifecycle(),
                    &ROUTE_KEY_KYTRIX,
                    url,
                    headers,
                    &cancel,
                )
                .await?;
            Ok(Box::new(stream) as Box<dyn WsSocket>)
        })
    })
}

struct LiveConnection {
    stream: Box<dyn WsSocket>,
    user_id: SmolStr,
    route: ResolvedRoute,
    rtt_prober: WsRttProber,
    idle_deadline: Option<Instant>,
    active_topics: AHashSet<SubscriptionTopic>,
    pending_reauth: Option<PendingReauth>,
}

#[derive(Default)]
struct Subscribers {
    news: AHashMap<u64, StreamProducer<NewsItem>>,
    indices: AHashMap<u64, (AHashSet<SmolStr>, StreamProducer<FinancialIndexTick>)>,
    shipping: AHashMap<ShippingArea, AHashMap<u64, StreamProducer<ShippingUpdate>>>,
    eth_wallet: AHashMap<u64, StreamProducer<WalletTransfer>>,
    sol_wallet: AHashMap<u64, StreamProducer<WalletTransfer>>,
    x: AHashMap<u64, StreamProducer<XStreamEvent>>,
}

impl Subscribers {
    fn is_empty(&self) -> bool {
        self.news.is_empty()
            && self.indices.is_empty()
            && self.shipping.is_empty()
            && self.eth_wallet.is_empty()
            && self.sol_wallet.is_empty()
            && self.x.is_empty()
    }

    fn insert(&mut self, id: u64, request: SubscribeRequest) -> CancellationToken {
        match request {
            SubscribeRequest::News(producer) => {
                let token = producer.cancel_token();
                self.news.insert(id, producer);
                token
            }
            SubscribeRequest::FinancialIndices { codes, producer } => {
                let token = producer.cancel_token();
                let set: AHashSet<SmolStr> = codes.into_iter().collect();
                self.indices.insert(id, (set, producer));
                token
            }
            SubscribeRequest::Shipping { area, producer } => {
                let token = producer.cancel_token();
                self.shipping.entry(area).or_default().insert(id, producer);
                token
            }
            SubscribeRequest::Wallet {
                chain: WalletChain::Ethereum,
                producer,
            } => {
                let token = producer.cancel_token();
                self.eth_wallet.insert(id, producer);
                token
            }
            SubscribeRequest::Wallet {
                chain: WalletChain::Solana,
                producer,
            } => {
                let token = producer.cancel_token();
                self.sol_wallet.insert(id, producer);
                token
            }
            SubscribeRequest::X(producer) => {
                let token = producer.cancel_token();
                self.x.insert(id, producer);
                token
            }
        }
    }

    fn remove(&mut self, id: u64) -> bool {
        if self.news.remove(&id).is_some()
            || self.indices.remove(&id).is_some()
            || self.eth_wallet.remove(&id).is_some()
            || self.sol_wallet.remove(&id).is_some()
            || self.x.remove(&id).is_some()
        {
            return true;
        }
        let mut removed = false;
        self.shipping.retain(|_, subs| {
            removed |= subs.remove(&id).is_some();
            !subs.is_empty()
        });
        removed
    }

    fn set_live(&self, id: u64) {
        if let Some(p) = self.news.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some((_, p)) = self.indices.get(&id) {
            p.set_state(StreamState::Live);
        }
        for subs in self.shipping.values() {
            if let Some(p) = subs.get(&id) {
                p.set_state(StreamState::Live);
            }
        }
        if let Some(p) = self.eth_wallet.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.sol_wallet.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.x.get(&id) {
            p.set_state(StreamState::Live);
        }
    }

    fn replay_for_subscriber(
        &self,
        id: u64,
        index_cache: &FinancialIndexCache,
        shipping_states: &AHashMap<ShippingArea, ShippingAreaState>,
    ) {
        if let Some((codes, producer)) = self.indices.get(&id) {
            for code in codes {
                if let Some(tick) = index_cache.get(code.as_str()) {
                    let _ = producer.try_push(tick);
                }
            }
        }
        for (area, subs) in &self.shipping {
            if let Some(producer) = subs.get(&id)
                && let Some(state) = shipping_states.get(area)
                && let Some(keyframe) = state.synthesize_keyframe()
            {
                let _ = producer.try_push(keyframe);
            }
        }
    }

    fn desired_topics(&self) -> Vec<SubscriptionTopic> {
        let mut set = AHashSet::new();
        if !self.news.is_empty() {
            set.insert(SubscriptionTopic::News);
        }
        for (codes, _) in self.indices.values() {
            for code in codes {
                set.insert(SubscriptionTopic::FinancialIndex(code.clone()));
            }
        }
        for &area in self.shipping.keys() {
            set.insert(SubscriptionTopic::GlobalShippingChokepoint(area));
        }
        if !self.eth_wallet.is_empty() {
            set.insert(SubscriptionTopic::EthereumWallet);
        }
        if !self.sol_wallet.is_empty() {
            set.insert(SubscriptionTopic::SolanaWallet);
        }
        if !self.x.is_empty() {
            set.insert(SubscriptionTopic::X);
        }
        let mut out: Vec<SubscriptionTopic> = set.into_iter().collect();
        out.sort();
        out
    }

    fn active_index_codes(&self) -> AHashSet<SmolStr> {
        let mut out = AHashSet::new();
        for (codes, _) in self.indices.values() {
            out.extend(codes.iter().cloned());
        }
        out
    }

    fn active_shipping_areas(&self) -> AHashSet<ShippingArea> {
        self.shipping.keys().copied().collect()
    }

    fn set_all_state(&self, state: StreamState) {
        for p in self.news.values() {
            p.set_state(state);
        }
        for (_, p) in self.indices.values() {
            p.set_state(state);
        }
        for subs in self.shipping.values() {
            for p in subs.values() {
                p.set_state(state);
            }
        }
        for p in self.eth_wallet.values() {
            p.set_state(state);
        }
        for p in self.sol_wallet.values() {
            p.set_state(state);
        }
        for p in self.x.values() {
            p.set_state(state);
        }
    }

    fn close_all(&mut self, reason: StreamCloseReason) {
        for (_, p) in self.news.drain() {
            p.close(reason);
        }
        for (_, (_, p)) in self.indices.drain() {
            p.close(reason);
        }
        for (_, mut subs) in self.shipping.drain() {
            for (_, p) in subs.drain() {
                p.close(reason);
            }
        }
        for (_, p) in self.eth_wallet.drain() {
            p.close(reason);
        }
        for (_, p) in self.sol_wallet.drain() {
            p.close(reason);
        }
        for (_, p) in self.x.drain() {
            p.close(reason);
        }
    }

    fn close_shipping_area(&mut self, area: ShippingArea, reason: StreamCloseReason) {
        if let Some(mut subs) = self.shipping.remove(&area) {
            for (_, producer) in subs.drain() {
                producer.close(reason);
            }
        }
    }

    fn dispatch_event(
        &self,
        event: DecodedEvent,
        index_cache: &mut FinancialIndexCache,
        shipping_states: &mut AHashMap<ShippingArea, ShippingAreaState>,
    ) -> Option<ShippingArea> {
        match event {
            DecodedEvent::News(item) => {
                for producer in self.news.values() {
                    let _ = producer.try_push(item.clone());
                }
            }
            DecodedEvent::FinancialIndex(tick) => {
                index_cache.record(tick.clone());
                for (codes, producer) in self.indices.values() {
                    if codes.contains(&tick.code) {
                        let _ = producer.try_push(tick.clone());
                    }
                }
            }
            DecodedEvent::WalletTransfer(transfer) => {
                let targets = match transfer.chain {
                    WalletChain::Ethereum => &self.eth_wallet,
                    WalletChain::Solana => &self.sol_wallet,
                };
                for producer in targets.values() {
                    let _ = producer.try_push(transfer.clone());
                }
            }
            DecodedEvent::XPost(post) => {
                let item = XStreamEvent::Post(post);
                for producer in self.x.values() {
                    let _ = producer.try_push(item.clone());
                }
            }
            DecodedEvent::XUserProfile(profile) => {
                let item = XStreamEvent::Profile(profile);
                for producer in self.x.values() {
                    let _ = producer.try_push(item.clone());
                }
            }
            DecodedEvent::Shipping(update) => {
                let area = update.area;
                let state = shipping_states
                    .entry(area)
                    .or_insert_with(|| ShippingAreaState::new(area));
                if let Err(ShippingSyncError::SequenceGap) = state.apply(&update) {
                    return Some(area);
                }
                if let Some(subs) = self.shipping.get(&area) {
                    for producer in subs.values() {
                        let _ = producer.try_push(update.clone());
                    }
                }
            }
        }
        None
    }
}

pub(crate) struct SessionActorArgs {
    pub auth: Arc<AuthClient>,
    pub transport: Arc<TransportHub>,
    pub endpoints: KytrixEndpoints,
    pub runtime: Handle,
    pub config: KytrixClientConfig,
    pub clock: ClockFn,
    pub connector: WsConnectFn,
    pub entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    pub ws_metrics_tx: watch::Sender<Option<WsConnectionMetrics>>,
    pub shutdown: CancellationToken,
}

pub(crate) struct SessionActor {
    auth: Arc<AuthClient>,
    transport: Arc<TransportHub>,
    endpoints: KytrixEndpoints,
    runtime: Handle,
    config: KytrixClientConfig,
    clock: ClockFn,
    connector: WsConnectFn,
    entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    ws_metrics_tx: watch::Sender<Option<WsConnectionMetrics>>,
    session_rx: watch::Receiver<AuthSessionState>,
    proxy_rx: watch::Receiver<ProxyRouterEvent>,
    cmd_tx: mpsc::WeakUnboundedSender<SessionCommand>,
    cmd_rx: mpsc::UnboundedReceiver<SessionCommand>,
    shutdown: CancellationToken,
    ws: Option<LiveConnection>,
    id_gen: RequestIdGen,
    pending_rpcs: AHashMap<u32, PendingRpc>,
    next_sub_id: u64,
    subscribers: Subscribers,
    index_cache: FinancialIndexCache,
    shipping_states: AHashMap<ShippingArea, ShippingAreaState>,
    reconnect_at: Option<Instant>,
    reconnect_attempt: u32,
}

impl SessionActor {
    pub(crate) fn spawn(args: SessionActorArgs) -> mpsc::UnboundedSender<SessionCommand> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let session_rx = args.auth.subscribe_session();
        let proxy_rx = args.transport.router().subscribe();
        let runtime = args.runtime.clone();
        let actor = Self {
            auth: args.auth,
            transport: args.transport,
            endpoints: args.endpoints,
            runtime: args.runtime,
            config: args.config,
            clock: args.clock,
            connector: args.connector,
            entitlements_tx: args.entitlements_tx,
            ws_metrics_tx: args.ws_metrics_tx,
            session_rx,
            proxy_rx,
            cmd_tx: cmd_tx.downgrade(),
            cmd_rx,
            shutdown: args.shutdown,
            ws: None,
            id_gen: RequestIdGen::new(),
            pending_rpcs: AHashMap::new(),
            next_sub_id: 1,
            subscribers: Subscribers::default(),
            index_cache: FinancialIndexCache::new(),
            shipping_states: AHashMap::new(),
            reconnect_at: None,
            reconnect_attempt: 0,
        };
        runtime.spawn(actor.run());
        cmd_tx
    }

    async fn run(mut self) {
        loop {
            let next_deadline = self.next_timer_deadline();
            let timer_sleep = next_deadline.map(tokio::time::sleep_until);
            tokio::pin!(timer_sleep);

            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => break,
                _ = self.session_rx.changed() => {
                    self.on_auth_session_changed().await;
                }
                _ = self.proxy_rx.changed() => {
                    self.on_proxy_table_changed().await;
                }
                cmd = self.cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        break;
                    };
                    self.handle_command(cmd).await;
                }
                frame = recv_live(&mut self.ws, &self.shutdown), if self.ws.is_some() => {
                    self.handle_ws_recv(frame).await;
                }
                _ = wait_timer(timer_sleep), if next_deadline.is_some() => {
                    self.on_timer_tick(Instant::now()).await;
                }
            }
        }

        if let Some(ws) = self.ws.take() {
            ws.stream.close().await;
        }
        self.publish_ws_metrics(None);
        self.fail_all_pending(RpcFailure::Rejected(KytrixError::Closed));
        self.subscribers.close_all(StreamCloseReason::ServiceClosed);
    }

    fn publish_ws_metrics(&self, state: Option<(WsConnectionState, Option<u32>)>) {
        let next = state.map(|(conn_state, rtt_ms)| WsConnectionMetrics {
            id: SmolStr::new_static("kytrix:cloud"),
            label: SmolStr::new_static("Kytrix Cloud"),
            short_label: SmolStr::new_static("KX"),
            scope: SmolStr::new_static("Intel"),
            kind: WsMetricKind::ActiveStream,
            state: conn_state,
            rtt_ms,
            updated_at: UnixMillis::now(),
        });
        let _ = self.ws_metrics_tx.send_replace(next);
    }

    async fn handle_command(&mut self, cmd: SessionCommand) {
        match cmd {
            SessionCommand::Rpc(rpc) => self.handle_external_rpc(rpc).await,
            SessionCommand::Subscribe { request, reply } => {
                self.handle_subscribe(request, reply).await;
            }
            SessionCommand::SubscriberCancelled(sub_id) => {
                self.handle_subscriber_cancelled(sub_id).await;
            }
            SessionCommand::ReauthTokenReady { nonce, outcome } => {
                self.handle_reauth_token_ready(nonce, outcome).await;
            }
        }
    }

    async fn connect_now(&mut self) -> Result<(), KytrixError> {
        if self.ws.is_some() {
            return Ok(());
        }
        let (access_token, dpop_key, user_id) = self
            .auth
            .access_token_with_user(DEFAULT_EARLY_REFRESH_SECS)
            .await?;
        let now_secs = (self.clock)();
        let htu = self.endpoints.ws_dpop_htu();
        let proof = dpop_key.sign_proof(
            "GET",
            htu.as_str(),
            Some(access_token.as_str()),
            None,
            now_secs,
        );
        let auth_header = Zeroizing::new(format!("DPoP {}", access_token.as_str()));

        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(auth_header.as_str()).expect("valid ascii auth header"),
        );
        headers.insert(
            HeaderName::from_static("dpop"),
            HeaderValue::from_str(&proof).expect("valid ascii dpop header"),
        );

        let _ = self.proxy_rx.borrow_and_update();
        let mut pre_dial_route = self
            .transport
            .router()
            .resolve(&ROUTE_KEY_KYTRIX, &self.endpoints.ws_url)
            .map_err(map_transport_error)?;

        let dial_cancel = self.shutdown.child_token();
        let connect_fut =
            (self.connector)(self.endpoints.ws_url.clone(), headers, dial_cancel.clone());
        tokio::pin!(connect_fut);

        let stream = loop {
            tokio::select! {
                biased;
                _ = self.proxy_rx.changed() => {
                    let _ = self.proxy_rx.borrow_and_update();
                    match self.transport.router().check_route(
                        &ROUTE_KEY_KYTRIX,
                        &self.endpoints.ws_url,
                        &pre_dial_route,
                    ) {
                        RouteCheck::Unchanged => {}
                        RouteCheck::MetadataUpdated(next) => {
                            pre_dial_route = next;
                        }
                        RouteCheck::Changed => {
                            dial_cancel.cancel();
                            self.disconnect_fatal(
                                RpcFailure::Unknown(MutationUnknown::RouteChanged),
                                StreamCloseReason::RouteChanged,
                            )
                            .await;
                            return Err(KytrixError::RouteChanged);
                        }
                    }
                }
                res = &mut connect_fut => {
                    break res.map_err(map_transport_error)?;
                }
            }
        };

        let mut route = stream.resolved_route();
        let _ = self.session_rx.borrow_and_update();
        let _ = self.proxy_rx.borrow_and_update();
        match self
            .transport
            .router()
            .check_route(&ROUTE_KEY_KYTRIX, &self.endpoints.ws_url, &route)
        {
            RouteCheck::Unchanged => {}
            RouteCheck::MetadataUpdated(next) => {
                route = next;
            }
            RouteCheck::Changed => {
                stream.close().await;
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::RouteChanged),
                    StreamCloseReason::RouteChanged,
                )
                .await;
                return Err(KytrixError::RouteChanged);
            }
        }

        let rtt_prober = WsRttProber::new(
            WsRttConfig::strict_cloud(self.config.ping_interval, self.config.pong_timeout),
            rand::rng().next_u64(),
            std::time::Instant::now(),
        );
        self.ws = Some(LiveConnection {
            stream,
            user_id,
            route,
            rtt_prober,
            idle_deadline: None,
            active_topics: AHashSet::new(),
            pending_reauth: None,
        });
        self.reconnect_at = None;
        self.reconnect_attempt = 0;
        self.publish_ws_metrics(Some((WsConnectionState::Connected, None)));
        Ok(())
    }

    async fn send_pending_rpc(&mut self, id: u32, frame: Bytes, waiter: PendingWaiter) {
        self.pending_rpcs.insert(
            id,
            PendingRpc {
                deadline: Instant::now() + self.config.operation_timeout,
                waiter,
            },
        );
        let sent = self
            .ws
            .as_mut()
            .expect("ws connected")
            .stream
            .send_binary(frame, &self.shutdown)
            .await;
        if sent.is_err() {
            self.handle_transient_disconnect(MutationUnknown::Write)
                .await;
        } else {
            self.update_idle_deadline();
        }
    }

    async fn handle_external_rpc(&mut self, rpc: ExternalRpc) {
        if self.pending_rpcs.len() >= self.config.max_pending_rpcs {
            rpc.fail(RpcFailure::Rejected(KytrixError::RateLimited));
            return;
        }
        if let Err(err) = self.connect_now().await {
            rpc.fail(RpcFailure::Rejected(err));
            return;
        }
        let id = self.id_gen.next_id();
        let (frame, waiter) = rpc.into_wire_and_waiter(id);
        self.send_pending_rpc(id, frame, PendingWaiter::External(waiter))
            .await;
    }

    async fn handle_subscribe(
        &mut self,
        request: SubscribeRequest,
        reply: oneshot::Sender<Result<(), KytrixError>>,
    ) {
        let requested = request.topics();
        let sub_id = self.next_sub_id;
        self.next_sub_id += 1;
        let cancel_token = self.subscribers.insert(sub_id, request);

        if let Err(err) = self.connect_now().await {
            self.subscribers.remove(sub_id);
            let _ = reply.send(Err(err));
            return;
        }

        let already_covered = {
            let ws = self.ws.as_ref().expect("ws connected");
            requested.iter().all(|t| ws.active_topics.contains(t))
        };

        if already_covered {
            self.subscribers.replay_for_subscriber(
                sub_id,
                &self.index_cache,
                &self.shipping_states,
            );
            self.subscribers.set_live(sub_id);
            self.spawn_cancel_watcher(sub_id, cancel_token);
            self.update_idle_deadline();
            let _ = reply.send(Ok(()));
            return;
        }

        if self.pending_rpcs.len() >= self.config.max_pending_rpcs {
            self.subscribers.remove(sub_id);
            let _ = reply.send(Err(KytrixError::RateLimited));
            return;
        }

        self.spawn_cancel_watcher(sub_id, cancel_token);
        let desired = self.subscribers.desired_topics();
        let id = self.id_gen.next_id();
        let frame = encode_set_subscriptions(id, &desired);
        self.send_pending_rpc(
            id,
            frame,
            PendingWaiter::Subscribe {
                sub_id,
                requested,
                reply,
            },
        )
        .await;
    }

    fn spawn_cancel_watcher(&self, sub_id: u64, token: CancellationToken) {
        let weak_tx = self.cmd_tx.clone();
        self.runtime.spawn(async move {
            token.cancelled().await;
            if let Some(tx) = weak_tx.upgrade() {
                let _ = tx.send(SessionCommand::SubscriberCancelled(sub_id));
            }
        });
    }

    async fn handle_subscriber_cancelled(&mut self, sub_id: u64) {
        if !self.subscribers.remove(sub_id) {
            return;
        }
        self.prune_caches();
        if self.subscribers.is_empty() {
            self.reconnect_at = None;
            self.reconnect_attempt = 0;
        }
        self.sync_subscriptions_if_needed().await;
        self.update_idle_deadline();
    }

    fn prune_caches(&mut self) {
        let active_codes = self.subscribers.active_index_codes();
        self.index_cache.retain_codes(&active_codes);
        let active_areas = self.subscribers.active_shipping_areas();
        self.shipping_states
            .retain(|area, _| active_areas.contains(area));
    }

    async fn sync_subscriptions_if_needed(&mut self) {
        let Some(ws) = &self.ws else {
            return;
        };
        let desired = self.subscribers.desired_topics();
        let desired_set: AHashSet<SubscriptionTopic> = desired.iter().cloned().collect();
        if desired_set == ws.active_topics {
            return;
        }
        let id = self.id_gen.next_id();
        let frame = encode_set_subscriptions(id, &desired);
        self.send_pending_rpc(id, frame, PendingWaiter::InternalSync)
            .await;
    }

    async fn handle_ws_recv(&mut self, frame: Result<Option<WsMessage>, TransportError>) {
        match frame {
            Ok(Some(WsMessage::Binary(bytes))) => {
                if let Some(ws) = &mut self.ws {
                    ws.rtt_prober.on_non_pong_frame();
                }
                self.handle_binary_frame(&bytes).await;
            }
            Ok(Some(WsMessage::Pong(payload))) => {
                let update = {
                    let ws = self.ws.as_mut().expect("ws active during recv");
                    ws.rtt_prober.on_pong(&payload, std::time::Instant::now())
                };
                if update.changed {
                    self.publish_ws_metrics(Some((WsConnectionState::Connected, update.rtt_ms)));
                }
            }
            Ok(Some(WsMessage::Ping(_))) => {
                if let Some(ws) = &mut self.ws {
                    ws.rtt_prober.on_non_pong_frame();
                }
            }
            Ok(Some(WsMessage::Text(_))) => {
                self.handle_transient_disconnect(MutationUnknown::Protocol)
                    .await;
            }
            Ok(Some(WsMessage::Close)) | Ok(None) => {
                self.handle_transient_disconnect(MutationUnknown::Disconnected)
                    .await;
            }
            Err(_) => {
                self.handle_transient_disconnect(MutationUnknown::Read)
                    .await;
            }
        }
    }

    async fn handle_binary_frame(&mut self, raw: &[u8]) {
        let now_secs = (self.clock)();
        let decoded = match decode_server_message(raw, now_secs) {
            Ok(msg) => msg,
            Err(_) => {
                self.handle_transient_disconnect(MutationUnknown::Protocol)
                    .await;
                return;
            }
        };

        match decoded {
            DecodedServerMessage::Response { id, payload } => {
                self.handle_response(id, payload).await;
            }
            DecodedServerMessage::Event(event) => {
                if let Some(gap_area) = self.subscribers.dispatch_event(
                    event,
                    &mut self.index_cache,
                    &mut self.shipping_states,
                ) {
                    self.subscribers
                        .close_shipping_area(gap_area, StreamCloseReason::ResyncFailed);
                    self.shipping_states.remove(&gap_area);
                    self.sync_subscriptions_if_needed().await;
                    self.update_idle_deadline();
                }
            }
            DecodedServerMessage::SessionState(entitlements) => {
                let _ = self.entitlements_tx.send_replace(Some(entitlements));
            }
            DecodedServerMessage::AuthChallenge(challenge) => {
                self.handle_auth_challenge(challenge, now_secs);
            }
        }
    }

    async fn handle_response(&mut self, id: u32, payload: proto::response::Response) {
        let Some(pending) = self.pending_rpcs.remove(&id) else {
            return;
        };
        match pending.waiter {
            PendingWaiter::External(waiter) => {
                waiter.resolve(payload);
            }
            PendingWaiter::Subscribe {
                sub_id,
                requested,
                reply,
            } => match decode_set_subscriptions_response(payload) {
                Ok(confirmed) => {
                    let active: AHashSet<SubscriptionTopic> = confirmed.into_iter().collect();
                    self.ws
                        .as_mut()
                        .expect("ws active during response")
                        .active_topics = active.clone();
                    if requested.iter().all(|t| active.contains(t)) {
                        self.subscribers.replay_for_subscriber(
                            sub_id,
                            &self.index_cache,
                            &self.shipping_states,
                        );
                        self.subscribers.set_live(sub_id);
                        let _ = reply.send(Ok(()));
                    } else {
                        self.subscribers.remove(sub_id);
                        let _ = reply.send(Err(protocol_err("subscription topic not confirmed")));
                    }
                }
                Err(err) => {
                    self.subscribers.remove(sub_id);
                    let _ = reply.send(Err(err));
                }
            },
            PendingWaiter::InternalSync => match decode_set_subscriptions_response(payload) {
                Ok(confirmed) => {
                    self.ws
                        .as_mut()
                        .expect("ws active during response")
                        .active_topics = confirmed.into_iter().collect();
                    self.subscribers.set_all_state(StreamState::Live);
                }
                Err(KytrixError::EntitlementRequired) => {
                    self.subscribers
                        .close_all(StreamCloseReason::EntitlementRequired);
                }
                Err(_) => {
                    self.handle_transient_disconnect(MutationUnknown::Protocol)
                        .await;
                }
            },
            PendingWaiter::Reauthenticate { nonce } => {
                match decode_reauthenticate_response(payload) {
                    Ok(()) => {
                        let ws = self.ws.as_mut().expect("ws active during response");
                        if ws.pending_reauth.as_ref().is_some_and(|r| r.nonce == nonce) {
                            ws.pending_reauth = None;
                        }
                    }
                    Err(_) => {
                        self.schedule_reauth_retry(nonce);
                    }
                }
            }
        }
        self.update_idle_deadline();
    }

    fn handle_auth_challenge(&mut self, challenge: DecodedAuthChallenge, now_secs: i64) {
        let remaining_secs = (challenge.expires_at - now_secs).max(0) as u64;
        let deadline =
            Instant::now() + Duration::from_secs(remaining_secs) + self.config.auth_grace_period;
        let nonce = challenge.nonce;
        self.ws
            .as_mut()
            .expect("ws active during auth challenge")
            .pending_reauth = Some(PendingReauth {
            nonce: nonce.clone(),
            deadline,
            next_attempt_at: None,
            in_flight: true,
        });
        self.spawn_reauth_token_fetch(nonce);
    }

    fn spawn_reauth_token_fetch(&self, nonce: SmolStr) {
        let auth = Arc::clone(&self.auth);
        let weak_tx = self.cmd_tx.clone();
        let htu = self.endpoints.ws_dpop_htu();
        let clock = Arc::clone(&self.clock);
        self.runtime.spawn(async move {
            let outcome = match auth.access_token(WS_RENEWAL_EARLY_REFRESH_SECS).await {
                Ok((token, dpop_key)) => {
                    let proof = dpop_key.sign_proof(
                        "GET",
                        htu.as_str(),
                        Some(token.as_str()),
                        Some(nonce.as_str()),
                        clock(),
                    );
                    Ok((token, proof))
                }
                Err(err) => Err(err),
            };
            if let Some(tx) = weak_tx.upgrade() {
                let _ = tx.send(SessionCommand::ReauthTokenReady { nonce, outcome });
            }
        });
    }

    async fn handle_reauth_token_ready(
        &mut self,
        nonce: SmolStr,
        outcome: Result<(Zeroizing<String>, String), KytrixError>,
    ) {
        let matches_pending = self
            .ws
            .as_ref()
            .is_some_and(|ws| ws.pending_reauth.as_ref().is_some_and(|r| r.nonce == nonce));
        if !matches_pending {
            return;
        }

        match outcome {
            Ok((token, proof)) => {
                let id = self.id_gen.next_id();
                let frame = encode_reauthenticate(id, &token, proof);
                self.send_pending_rpc(id, frame, PendingWaiter::Reauthenticate { nonce })
                    .await;
            }
            Err(KytrixError::NotSignedIn | KytrixError::Authentication) => {
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
            }
            Err(_) => {
                self.schedule_reauth_retry(nonce);
            }
        }
    }

    fn schedule_reauth_retry(&mut self, nonce: SmolStr) {
        let now = Instant::now();
        if let Some(reauth) = self
            .ws
            .as_mut()
            .and_then(|ws| ws.pending_reauth.as_mut())
            .filter(|reauth| reauth.nonce == nonce)
        {
            reauth.in_flight = false;
            reauth.next_attempt_at =
                Some((now + self.config.auth_retry_delay).min(reauth.deadline));
        }
    }

    async fn on_auth_session_changed(&mut self) {
        let next = self.session_rx.borrow_and_update().clone();
        match next {
            AuthSessionState::SignedIn(identity) => {
                let user_changed = self
                    .ws
                    .as_ref()
                    .is_some_and(|ws| ws.user_id != identity.user_id);
                if user_changed {
                    let _ = self.entitlements_tx.send_replace(None);
                    self.disconnect_fatal(
                        RpcFailure::Rejected(KytrixError::AccountChanged),
                        StreamCloseReason::Authentication,
                    )
                    .await;
                }
            }
            AuthSessionState::SignedOut
            | AuthSessionState::RefreshOutcomeUnknown
            | AuthSessionState::Invalidated => {
                let _ = self.entitlements_tx.send_replace(None);
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
            }
        }
    }

    async fn on_proxy_table_changed(&mut self) {
        let _ = self.proxy_rx.borrow_and_update();
        let Some(ws) = self.ws.as_mut() else {
            return;
        };
        match self.transport.router().check_route(
            &ROUTE_KEY_KYTRIX,
            &self.endpoints.ws_url,
            &ws.route,
        ) {
            RouteCheck::Unchanged => {}
            RouteCheck::MetadataUpdated(next) => {
                ws.route = next;
            }
            RouteCheck::Changed => {
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::RouteChanged),
                    StreamCloseReason::RouteChanged,
                )
                .await;
            }
        }
    }

    async fn handle_transient_disconnect(&mut self, reason: MutationUnknown) {
        self.ws = None;
        self.index_cache.clear();
        self.shipping_states.clear();
        self.fail_all_pending(RpcFailure::Unknown(reason));

        if !self.subscribers.is_empty() {
            self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
            let delay = compute_reconnect_delay(&self.config, self.reconnect_attempt);
            self.subscribers.set_all_state(StreamState::Reconnecting {
                attempt: self.reconnect_attempt,
            });
            self.reconnect_at = Some(Instant::now() + delay);
            self.publish_ws_metrics(Some((WsConnectionState::Reconnecting, None)));
        } else {
            self.publish_ws_metrics(None);
        }
    }

    async fn disconnect_fatal(
        &mut self,
        rpc_failure: RpcFailure,
        stream_reason: StreamCloseReason,
    ) {
        if let Some(ws) = self.ws.take() {
            ws.stream.close().await;
        }
        self.publish_ws_metrics(None);
        self.index_cache.clear();
        self.shipping_states.clear();
        self.reconnect_at = None;
        self.reconnect_attempt = 0;
        self.fail_all_pending(rpc_failure);
        self.subscribers.close_all(stream_reason);
    }

    fn fail_all_pending(&mut self, failure: RpcFailure) {
        for (_, pending) in self.pending_rpcs.drain() {
            match pending.waiter {
                PendingWaiter::External(waiter) => waiter.fail(failure.clone()),
                PendingWaiter::Subscribe { sub_id, reply, .. } => {
                    self.subscribers.remove(sub_id);
                    let _ = reply.send(Err(failure.clone().into_kytrix_error()));
                }
                PendingWaiter::InternalSync | PendingWaiter::Reauthenticate { .. } => {}
            }
        }
    }

    fn update_idle_deadline(&mut self) {
        let Some(ws) = &mut self.ws else {
            return;
        };
        if self.pending_rpcs.is_empty() && self.subscribers.is_empty() {
            if ws.idle_deadline.is_none() {
                ws.idle_deadline = Some(Instant::now() + self.config.idle_grace);
            }
        } else {
            ws.idle_deadline = None;
        }
    }

    fn next_timer_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut consider = |t: Instant| {
            earliest = Some(match earliest {
                Some(cur) => cur.min(t),
                None => t,
            });
        };

        for pending in self.pending_rpcs.values() {
            consider(pending.deadline);
        }
        if let Some(ws) = &self.ws {
            if let Some(idle) = ws.idle_deadline {
                consider(idle);
            }
            if let Some(rtt_deadline) = ws.rtt_prober.next_deadline() {
                consider(Instant::from_std(rtt_deadline));
            }
            if let Some(reauth) = &ws.pending_reauth {
                consider(reauth.deadline);
                if let Some(retry_at) = reauth.next_attempt_at {
                    consider(retry_at);
                }
            }
        }
        if let Some(reconnect_at) = self.reconnect_at {
            consider(reconnect_at);
        }
        earliest
    }

    async fn on_timer_tick(&mut self, now: Instant) {
        let expired_ids: Vec<u32> = self
            .pending_rpcs
            .iter()
            .filter_map(|(&id, p)| (p.deadline <= now).then_some(id))
            .collect();
        for id in expired_ids {
            let pending = self
                .pending_rpcs
                .remove(&id)
                .expect("expired id present in pending_rpcs");
            match pending.waiter {
                PendingWaiter::External(waiter) => {
                    waiter.fail(RpcFailure::Unknown(MutationUnknown::Timeout));
                }
                PendingWaiter::Subscribe { sub_id, reply, .. } => {
                    self.subscribers.remove(sub_id);
                    let _ = reply.send(Err(KytrixError::Timeout));
                }
                PendingWaiter::InternalSync => {
                    self.handle_transient_disconnect(MutationUnknown::Timeout)
                        .await;
                    return;
                }
                PendingWaiter::Reauthenticate { nonce } => {
                    self.schedule_reauth_retry(nonce);
                }
            }
        }

        self.update_idle_deadline();

        let idle_expired = self
            .ws
            .as_ref()
            .and_then(|ws| ws.idle_deadline)
            .is_some_and(|d| d <= now);
        if idle_expired {
            self.ws
                .take()
                .expect("ws present when idle_expired")
                .stream
                .close()
                .await;
            self.publish_ws_metrics(None);
            self.index_cache.clear();
            self.shipping_states.clear();
            return;
        }

        while let Some((action, update)) = self
            .ws
            .as_mut()
            .map(|ws| ws.rtt_prober.poll_action(now.into_std()))
        {
            if update.changed {
                self.publish_ws_metrics(Some((WsConnectionState::Connected, update.rtt_ms)));
            }
            match action {
                WsRttAction::SendPing(token) => {
                    let sent = self
                        .ws
                        .as_mut()
                        .expect("ws present for ping")
                        .stream
                        .send_ping(Bytes::copy_from_slice(&token), &self.shutdown)
                        .await;
                    if sent.is_ok() {
                        if let Some(ws) = self.ws.as_mut() {
                            ws.rtt_prober
                                .mark_ping_sent(token, std::time::Instant::now());
                        }
                    } else {
                        self.handle_transient_disconnect(MutationUnknown::Write)
                            .await;
                        return;
                    }
                }
                WsRttAction::DeadConnection => {
                    self.handle_transient_disconnect(MutationUnknown::Timeout)
                        .await;
                    return;
                }
                WsRttAction::None | WsRttAction::TriggerFallbackProbe => break,
            }
        }

        let reauth_action = self.ws.as_mut().and_then(|ws| {
            let reauth = ws.pending_reauth.as_mut()?;
            if now >= reauth.deadline {
                Some(ReauthTimerAction::Expired)
            } else if !reauth.in_flight && reauth.next_attempt_at.is_some_and(|t| t <= now) {
                reauth.in_flight = true;
                reauth.next_attempt_at = None;
                Some(ReauthTimerAction::Retry(reauth.nonce.clone()))
            } else {
                None
            }
        });
        match reauth_action {
            Some(ReauthTimerAction::Expired) => {
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
                return;
            }
            Some(ReauthTimerAction::Retry(nonce)) => {
                self.spawn_reauth_token_fetch(nonce);
            }
            None => {}
        }

        if self.reconnect_at.is_some_and(|t| t <= now) {
            self.reconnect_at = None;
            match self.connect_now().await {
                Ok(()) => {
                    self.sync_subscriptions_if_needed().await;
                }
                Err(KytrixError::NotSignedIn | KytrixError::Authentication) => {
                    self.subscribers
                        .close_all(StreamCloseReason::Authentication);
                }
                Err(KytrixError::RouteChanged) => {}
                Err(_) => {
                    self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
                    let delay = compute_reconnect_delay(&self.config, self.reconnect_attempt);
                    self.subscribers.set_all_state(StreamState::Reconnecting {
                        attempt: self.reconnect_attempt,
                    });
                    self.reconnect_at = Some(Instant::now() + delay);
                }
            }
        }
    }
}

enum ReauthTimerAction {
    Expired,
    Retry(SmolStr),
}

async fn recv_live(
    ws: &mut Option<LiveConnection>,
    cancel: &CancellationToken,
) -> Result<Option<WsMessage>, TransportError> {
    ws.as_mut()
        .expect("guarded by ws.is_some()")
        .stream
        .recv(cancel)
        .await
}

async fn wait_timer(sleep: std::pin::Pin<&mut Option<tokio::time::Sleep>>) {
    sleep
        .as_pin_mut()
        .expect("guarded by next_deadline.is_some()")
        .await;
}

pub(crate) fn compute_reconnect_delay(config: &KytrixClientConfig, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(16);
    let factor = 1u32 << shift;
    config
        .reconnect_base
        .saturating_mul(factor)
        .min(config.reconnect_max)
}
