use ahash::AHashMap;
use bytes::Bytes;
use data_core::{
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use parking_lot::RwLock;
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection,
        XSelectionStatus, XUserProfile, compare_wallet_selections,
    },
    error::{KytrixError, MutationOutcome},
    ports::{KytrixAuthService, KytrixDataSource, LoginCompletion, MediaStore},
    session::{
        AccountIdentity, AuthSessionState, LinkedIdentity, LoginFlowStarted, OAuthProvider,
        PlanCode, SessionEntitlements,
    },
};

pub struct InMemoryKytrixState {
    pub portal_url: SmolStr,
    pub etf: Result<Option<CryptoEtfSnapshot>, KytrixError>,
    pub market_indices_catalog: Result<Option<MarketIndicesCatalog>, KytrixError>,
    pub calendar: Result<Option<EconomicCalendarSnapshot>, KytrixError>,
    pub fear_and_greed: Result<Option<FearAndGreedSnapshot>, KytrixError>,
    pub pizza: Result<Option<PentagonPizzaIndexSnapshot>, KytrixError>,
    pub eth_selections: Result<Vec<WalletSelection>, KytrixError>,
    pub sol_selections: Result<Vec<WalletSelection>, KytrixError>,
    pub x_selections: Result<Vec<XSelection>, KytrixError>,
    pub x_search: Result<Vec<XUserProfile>, KytrixError>,
    pub x_posts: Result<XPostsBatch, KytrixError>,
    pub media: AHashMap<SmolStr, Bytes>,
    pub etf_producers: Vec<StreamProducer<CryptoEtfSnapshot>>,
    pub market_indices_catalog_producers: Vec<StreamProducer<MarketIndicesCatalog>>,
    pub calendar_producers: Vec<StreamProducer<EconomicCalendarSnapshot>>,
    pub fear_and_greed_producers: Vec<StreamProducer<FearAndGreedSnapshot>>,
    pub pizza_producers: Vec<StreamProducer<PentagonPizzaIndexSnapshot>>,
    pub news_producers: Vec<StreamProducer<NewsEvent>>,
    pub index_producers: Vec<StreamProducer<MarketIndexQuote>>,
    pub shipping_producers: Vec<StreamProducer<ShippingUpdate>>,
    pub eth_producers: Vec<StreamProducer<WalletTransfer>>,
    pub sol_producers: Vec<StreamProducer<WalletTransfer>>,
    pub x_producers: Vec<StreamProducer<XFeedEvent>>,
}

impl Default for InMemoryKytrixState {
    fn default() -> Self {
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            etf: Ok(None),
            market_indices_catalog: Ok(None),
            calendar: Ok(None),
            fear_and_greed: Ok(None),
            pizza: Ok(None),
            eth_selections: Ok(Vec::new()),
            sol_selections: Ok(Vec::new()),
            x_selections: Ok(Vec::new()),
            x_search: Ok(Vec::new()),
            x_posts: Ok(XPostsBatch::default()),
            media: AHashMap::new(),
            etf_producers: Vec::new(),
            market_indices_catalog_producers: Vec::new(),
            calendar_producers: Vec::new(),
            fear_and_greed_producers: Vec::new(),
            pizza_producers: Vec::new(),
            news_producers: Vec::new(),
            index_producers: Vec::new(),
            shipping_producers: Vec::new(),
            eth_producers: Vec::new(),
            sol_producers: Vec::new(),
            x_producers: Vec::new(),
        }
    }
}

pub struct InMemoryKytrixHub {
    portal_url: SmolStr,
    session_tx: watch::Sender<AuthSessionState>,
    entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    pub state: RwLock<InMemoryKytrixState>,
}

impl Default for InMemoryKytrixHub {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryKytrixHub {
    pub fn new() -> Self {
        let (session_tx, _) = watch::channel(AuthSessionState::SignedOut);
        let (entitlements_tx, _) = watch::channel(None);
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            session_tx,
            entitlements_tx,
            state: RwLock::new(InMemoryKytrixState::default()),
        }
    }

    pub fn set_session(&self, state: AuthSessionState) {
        let _ = self.session_tx.send_replace(state);
    }

    pub fn set_entitlements(&self, entitlements: Option<SessionEntitlements>) {
        let _ = self.entitlements_tx.send_replace(entitlements);
    }
}

impl KytrixAuthService for InMemoryKytrixHub {
    fn session_state(&self) -> AuthSessionState {
        self.session_tx.borrow().clone()
    }

    fn subscribe_session(&self) -> watch::Receiver<AuthSessionState> {
        self.session_tx.subscribe()
    }

    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn start_browser_login(
        &self,
    ) -> BoxFuture<'_, Result<(LoginFlowStarted, LoginCompletion), KytrixError>> {
        let url = SmolStr::new(format!("{}/login", self.portal_url));
        let identity = AccountIdentity {
            user_id: SmolStr::new_static("00000000-0000-0000-0000-000000000001"),
            display_name: SmolStr::new_static("Kytrix Test User"),
            plan: PlanCode::Pro,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("user@example.com")),
            }],
        };
        let tx = self.session_tx.clone();
        Box::pin(async move {
            let started = LoginFlowStarted { authorize_url: url };
            let completion: BoxFuture<'static, Result<AccountIdentity, KytrixError>> =
                Box::pin(async move {
                    let _ = tx.send_replace(AuthSessionState::SignedIn(identity.clone()));
                    Ok(identity)
                });
            Ok((started, completion))
        })
    }

    fn cancel_pending_login(&self) {}

    fn restore_session(&self) -> BoxFuture<'_, Result<AuthSessionState, KytrixError>> {
        let current = self.session_tx.borrow().clone();
        Box::pin(async move { Ok(current) })
    }

    fn dashboard_handoff_url(&self) -> BoxFuture<'_, Result<SmolStr, KytrixError>> {
        let url = SmolStr::new(format!("{}/account#test", self.portal_url));
        Box::pin(async move { Ok(url) })
    }

    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>> {
        let _ = self.session_tx.send_replace(AuthSessionState::SignedOut);
        Box::pin(async { Ok(()) })
    }
}

fn subscribe_snapshot_stream<T: Clone>(
    slot: &Result<Option<T>, KytrixError>,
    producers: &mut Vec<StreamProducer<T>>,
) -> Result<DataStream<T>, KytrixError> {
    let initial = slot.as_ref().map_err(Clone::clone)?;
    let (prod, stream) = data_stream_channel(64);
    if let Some(snapshot) = initial {
        let _ = prod.try_push(snapshot.clone());
    }
    producers.push(prod);
    Ok(stream)
}

impl KytrixDataSource for InMemoryKytrixHub {
    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.entitlements_tx.subscribe()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            etf, etf_producers, ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(etf, etf_producers);
        Box::pin(async move { res })
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            market_indices_catalog,
            market_indices_catalog_producers,
            ..
        } = &mut *st;
        let res =
            subscribe_snapshot_stream(market_indices_catalog, market_indices_catalog_producers);
        Box::pin(async move { res })
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            calendar,
            calendar_producers,
            ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(calendar, calendar_producers);
        Box::pin(async move { res })
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            fear_and_greed,
            fear_and_greed_producers,
            ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(fear_and_greed, fear_and_greed_producers);
        Box::pin(async move { res })
    }

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            pizza,
            pizza_producers,
            ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(pizza, pizza_producers);
        Box::pin(async move { res })
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().news_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_market_indices(
        &self,
        _codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexQuote>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().index_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_shipping_chokepoint(
        &self,
        _area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().shipping_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        let res = match chain {
            WalletChain::Ethereum => self.state.read().eth_selections.clone(),
            WalletChain::Solana => self.state.read().sol_selections.clone(),
        };
        Box::pin(async move { res })
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        let item = WalletSelection {
            address: address.clone(),
            created_at_ms: UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO),
        };
        let mut st = self.state.write();
        let target = match chain {
            WalletChain::Ethereum => &mut st.eth_selections,
            WalletChain::Solana => &mut st.sol_selections,
        };
        let outcome = match target {
            Ok(list) => {
                if !list.iter().any(|s| s.address == address) {
                    list.push(item);
                    list.sort_by(compare_wallet_selections);
                }
                list.clone()
            }
            Err(_) => vec![item],
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        let mut st = self.state.write();
        let target = match chain {
            WalletChain::Ethereum => &mut st.eth_selections,
            WalletChain::Solana => &mut st.sol_selections,
        };
        let outcome = match target {
            Ok(list) => {
                list.retain(|s| s.address != address);
                list.clone()
            }
            Err(_) => Vec::new(),
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        match chain {
            WalletChain::Ethereum => self.state.write().eth_producers.push(prod),
            WalletChain::Solana => self.state.write().sol_producers.push(prod),
        }
        Box::pin(async move { Ok(stream) })
    }

    fn search_x_users(
        &self,
        _query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        let res = self.state.read().x_search.clone();
        Box::pin(async move { res })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        let res = self.state.read().x_selections.clone();
        Box::pin(async move { res })
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        let now = UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO);
        let item = XSelection {
            x_user_id,
            status: XSelectionStatus::Pending,
            created_at_ms: now,
            updated_at_ms: now,
            profile: None,
        };
        let mut st = self.state.write();
        let outcome = match &mut st.x_selections {
            Ok(list) => {
                if !list.iter().any(|s| s.x_user_id == x_user_id) {
                    list.push(item);
                }
                list.clone()
            }
            Err(_) => vec![item],
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        let mut st = self.state.write();
        let outcome = match &mut st.x_selections {
            Ok(list) => {
                list.retain(|s| s.x_user_id != x_user_id);
                list.clone()
            }
            Err(_) => Vec::new(),
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        let res = self.state.read().x_posts.clone().map(|mut batch| {
            if let Some(uid) = x_user_id {
                batch.posts.retain(|p| p.content.x_user_id == uid);
            }
            if let Some(lim) = limit {
                batch.posts.truncate(usize::from(lim));
            }
            batch
        });
        Box::pin(async move { res })
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().x_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }
}

impl MediaStore for InMemoryKytrixHub {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        _bypass_cache: bool,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        let res = self
            .state
            .read()
            .media
            .get(url)
            .cloned()
            .ok_or(KytrixError::NotFound);
        Box::pin(async move { res })
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        self.state.write().media.remove(url);
        Box::pin(async {})
    }
}
