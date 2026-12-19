use std::sync::Arc;

use ahash::AHashSet;
use data_core::{
    download::BoxFuture,
    stream::{DataStream, data_stream_channel},
    ws_metrics::WsConnectionMetrics,
};
use kytrix_model::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection,
        XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use transport::hub::TransportHub;

use crate::{
    auth::{
        dpop::unix_now_secs,
        service::{AuthClient, ClockFn},
    },
    endpoints::KytrixEndpoints,
    ws::{
        codec::{
            invalid_arg, normalize_wallet_address, validate_index_code, validate_x_posts_limit,
            validate_x_search_query, validate_x_user_id_num,
        },
        protocol::{ExternalRpc, KytrixClientConfig},
        session::{
            SessionActor, SessionActorArgs, SessionCommand, SubscribeRequest, WsConnectFn,
            default_ws_connector,
        },
    },
};

struct ClientInner {
    endpoints: KytrixEndpoints,
    stream_capacity: usize,
    entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    ws_metrics_tx: watch::Sender<Option<WsConnectionMetrics>>,
    cmd_tx: mpsc::UnboundedSender<SessionCommand>,
    shutdown: CancellationToken,
}

#[derive(Clone)]
pub struct KytrixClient {
    inner: Arc<ClientInner>,
}

impl KytrixClient {
    pub fn new(
        auth: Arc<AuthClient>,
        transport: Arc<TransportHub>,
        endpoints: KytrixEndpoints,
        runtime: Handle,
    ) -> Self {
        Self::with_config(
            auth,
            transport,
            endpoints,
            runtime,
            KytrixClientConfig::default(),
        )
    }

    pub fn with_config(
        auth: Arc<AuthClient>,
        transport: Arc<TransportHub>,
        endpoints: KytrixEndpoints,
        runtime: Handle,
        config: KytrixClientConfig,
    ) -> Self {
        Self::with_config_and_clock(
            auth,
            transport,
            endpoints,
            runtime,
            config,
            Arc::new(unix_now_secs),
        )
    }

    pub fn with_config_and_clock(
        auth: Arc<AuthClient>,
        transport: Arc<TransportHub>,
        endpoints: KytrixEndpoints,
        runtime: Handle,
        config: KytrixClientConfig,
        clock: ClockFn,
    ) -> Self {
        let connector = default_ws_connector(Arc::clone(&transport));
        Self::with_connector(
            auth, transport, endpoints, runtime, config, clock, connector,
        )
    }

    pub(crate) fn with_connector(
        auth: Arc<AuthClient>,
        transport: Arc<TransportHub>,
        endpoints: KytrixEndpoints,
        runtime: Handle,
        config: KytrixClientConfig,
        clock: ClockFn,
        connector: WsConnectFn,
    ) -> Self {
        let (entitlements_tx, _) = watch::channel(None);
        let (ws_metrics_tx, _) = watch::channel(None);
        let shutdown = transport.lifecycle().token().child_token();
        let stream_capacity = config.stream_capacity;
        let cmd_tx = SessionActor::spawn(SessionActorArgs {
            auth,
            transport,
            endpoints: endpoints.clone(),
            runtime,
            config,
            clock,
            connector,
            entitlements_tx: entitlements_tx.clone(),
            ws_metrics_tx: ws_metrics_tx.clone(),
            shutdown: shutdown.clone(),
        });
        Self {
            inner: Arc::new(ClientInner {
                endpoints,
                stream_capacity,
                entitlements_tx,
                ws_metrics_tx,
                cmd_tx,
                shutdown,
            }),
        }
    }

    pub fn subscribe_ws_metrics(&self) -> watch::Receiver<Option<WsConnectionMetrics>> {
        self.inner.ws_metrics_tx.subscribe()
    }

    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
    }

    async fn send_read<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, KytrixError>>) -> ExternalRpc,
    ) -> Result<T, KytrixError> {
        let (tx, rx) = oneshot::channel();
        if self
            .inner
            .cmd_tx
            .send(SessionCommand::Rpc(build(tx)))
            .is_err()
        {
            return Err(KytrixError::Closed);
        }
        rx.await.unwrap_or(Err(KytrixError::Closed))
    }

    async fn send_mutation<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<MutationOutcome<T>>) -> ExternalRpc,
    ) -> MutationOutcome<T> {
        let (tx, rx) = oneshot::channel();
        if self
            .inner
            .cmd_tx
            .send(SessionCommand::Rpc(build(tx)))
            .is_err()
        {
            return MutationOutcome::Rejected(KytrixError::Closed);
        }
        rx.await
            .unwrap_or(MutationOutcome::Rejected(KytrixError::Closed))
    }

    async fn send_subscribe(&self, request: SubscribeRequest) -> Result<(), KytrixError> {
        let (tx, rx) = oneshot::channel();
        if self
            .inner
            .cmd_tx
            .send(SessionCommand::Subscribe { request, reply: tx })
            .is_err()
        {
            return Err(KytrixError::Closed);
        }
        rx.await.unwrap_or(Err(KytrixError::Closed))
    }
}

impl KytrixDataSource for KytrixClient {
    fn account_portal_url(&self) -> &str {
        self.inner.endpoints.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.inner.entitlements_tx.subscribe()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::CryptoEtf(producer))
                .await?;
            Ok(stream)
        })
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::MarketIndicesCatalog(producer))
                .await?;
            Ok(stream)
        })
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::EconomicCalendar(producer))
                .await?;
            Ok(stream)
        })
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::FearAndGreed(producer))
                .await?;
            Ok(stream)
        })
    }

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::PentagonPizzaIndex(producer))
                .await?;
            Ok(stream)
        })
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::News(producer))
                .await?;
            Ok(stream)
        })
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexQuote>, KytrixError>> {
        Box::pin(async move {
            if codes.is_empty() {
                return Err(invalid_arg(
                    "market index subscription codes cannot be empty",
                ));
            }
            let mut dedup = AHashSet::with_capacity(codes.len());
            let mut normalized = Vec::with_capacity(codes.len());
            for raw in codes {
                let code = validate_index_code(raw.as_str())?;
                if dedup.insert(code.clone()) {
                    normalized.push(code);
                }
            }
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::MarketIndices {
                codes: normalized,
                producer,
            })
            .await?;
            Ok(stream)
        })
    }

    fn subscribe_shipping_chokepoint(
        &self,
        area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::Shipping { area, producer })
                .await?;
            Ok(stream)
        })
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        Box::pin(self.send_read(move |tx| ExternalRpc::GetWalletSelections(chain, tx)))
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        Box::pin(async move {
            let normalized = match normalize_wallet_address(chain, address.as_str()) {
                Ok(addr) => addr,
                Err(err) => return MutationOutcome::Rejected(err),
            };
            self.send_mutation(move |tx| ExternalRpc::AddWalletSelection(chain, normalized, tx))
                .await
        })
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        Box::pin(async move {
            let normalized = match normalize_wallet_address(chain, address.as_str()) {
                Ok(addr) => addr,
                Err(err) => return MutationOutcome::Rejected(err),
            };
            self.send_mutation(move |tx| ExternalRpc::RemoveWalletSelection(chain, normalized, tx))
                .await
        })
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::Wallet { chain, producer })
                .await?;
            Ok(stream)
        })
    }

    fn search_x_users(
        &self,
        query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        Box::pin(async move {
            let validated = validate_x_search_query(query.as_str())?;
            self.send_read(move |tx| ExternalRpc::SearchXUsers(validated, tx))
                .await
        })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        Box::pin(self.send_read(ExternalRpc::GetXSelections))
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async move {
            let validated = match validate_x_user_id_num(x_user_id) {
                Ok(id) => id,
                Err(err) => return MutationOutcome::Rejected(err),
            };
            self.send_mutation(move |tx| ExternalRpc::AddXSelection(validated, tx))
                .await
        })
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async move {
            let validated = match validate_x_user_id_num(x_user_id) {
                Ok(id) => id,
                Err(err) => return MutationOutcome::Rejected(err),
            };
            self.send_mutation(move |tx| ExternalRpc::RemoveXSelection(validated, tx))
                .await
        })
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        Box::pin(async move {
            if let Some(id) = x_user_id {
                validate_x_user_id_num(id)?;
            }
            validate_x_posts_limit(limit)?;
            self.send_read(move |tx| ExternalRpc::GetXPosts(x_user_id, limit, tx))
                .await
        })
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        Box::pin(async move {
            let (producer, stream) = data_stream_channel(self.inner.stream_capacity);
            self.send_subscribe(SubscribeRequest::X(producer)).await?;
            Ok(stream)
        })
    }
}
