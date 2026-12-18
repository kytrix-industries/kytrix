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
        CryptocurrencyEtf, FearAndGreedIndex, FinancialCalendar, FinancialIndexTick,
        FinancialIndicesCatalog, NewsItem, PentagonPizzaIndex, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletSelectionsPage, WalletTransfer, XPostsBatch,
        XSelection, XSelectionStatus, XSelectionsPage, XStreamEvent, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    ports::{KytrixAuthService, KytrixDataSource, LoginCompletion, MediaStore},
    session::{
        AccountIdentity, AuthSessionState, LoginFlowStarted, PlanCode, SessionEntitlements,
        WalletKind,
    },
};

pub struct InMemoryKytrixState {
    pub portal_url: SmolStr,
    pub etf: Result<CryptocurrencyEtf, KytrixError>,
    pub indices: Result<FinancialIndicesCatalog, KytrixError>,
    pub calendar: Result<FinancialCalendar, KytrixError>,
    pub fear_and_greed: Result<FearAndGreedIndex, KytrixError>,
    pub pizza: Result<PentagonPizzaIndex, KytrixError>,
    pub eth_selections: Result<WalletSelectionsPage, KytrixError>,
    pub sol_selections: Result<WalletSelectionsPage, KytrixError>,
    pub x_selections: Result<XSelectionsPage, KytrixError>,
    pub x_search: Result<Vec<XUserProfile>, KytrixError>,
    pub x_posts: Result<XPostsBatch, KytrixError>,
    pub media: AHashMap<SmolStr, Bytes>,
    pub news_producers: Vec<StreamProducer<NewsItem>>,
    pub index_producers: Vec<StreamProducer<FinancialIndexTick>>,
    pub shipping_producers: Vec<StreamProducer<ShippingUpdate>>,
    pub eth_producers: Vec<StreamProducer<WalletTransfer>>,
    pub sol_producers: Vec<StreamProducer<WalletTransfer>>,
    pub x_producers: Vec<StreamProducer<XStreamEvent>>,
}

impl Default for InMemoryKytrixState {
    fn default() -> Self {
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            etf: Ok(CryptocurrencyEtf::default()),
            indices: Ok(FinancialIndicesCatalog::default()),
            calendar: Ok(FinancialCalendar::default()),
            fear_and_greed: Ok(FearAndGreedIndex::default()),
            pizza: Ok(PentagonPizzaIndex::default()),
            eth_selections: Ok(WalletSelectionsPage::default()),
            sol_selections: Ok(WalletSelectionsPage::default()),
            x_selections: Ok(XSelectionsPage::default()),
            x_search: Ok(Vec::new()),
            x_posts: Ok(XPostsBatch::default()),
            media: AHashMap::new(),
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
            wallet_kind: WalletKind::Ethereum,
            wallet_address: SmolStr::new_static("0x0000000000000000000000000000000000000001"),
            plan: PlanCode::Pro,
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
        let url = SmolStr::new(format!("{}/dashboard#test", self.portal_url));
        Box::pin(async move { Ok(url) })
    }

    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>> {
        let _ = self.session_tx.send_replace(AuthSessionState::SignedOut);
        Box::pin(async { Ok(()) })
    }
}

impl KytrixDataSource for InMemoryKytrixHub {
    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.entitlements_tx.subscribe()
    }

    fn fetch_cryptocurrency_etf(&self) -> BoxFuture<'_, Result<CryptocurrencyEtf, KytrixError>> {
        let res = self.state.read().etf.clone();
        Box::pin(async move { res })
    }

    fn fetch_financial_indices(
        &self,
    ) -> BoxFuture<'_, Result<FinancialIndicesCatalog, KytrixError>> {
        let res = self.state.read().indices.clone();
        Box::pin(async move { res })
    }

    fn fetch_financial_calendar(&self) -> BoxFuture<'_, Result<FinancialCalendar, KytrixError>> {
        let res = self.state.read().calendar.clone();
        Box::pin(async move { res })
    }

    fn fetch_fear_and_greed(&self) -> BoxFuture<'_, Result<FearAndGreedIndex, KytrixError>> {
        let res = self.state.read().fear_and_greed.clone();
        Box::pin(async move { res })
    }

    fn fetch_pentagon_pizza(&self) -> BoxFuture<'_, Result<PentagonPizzaIndex, KytrixError>> {
        let res = self.state.read().pizza.clone();
        Box::pin(async move { res })
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsItem>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().news_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_financial_indices(
        &self,
        _codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<FinancialIndexTick>, KytrixError>> {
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
    ) -> BoxFuture<'_, Result<WalletSelectionsPage, KytrixError>> {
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
    ) -> BoxFuture<'_, MutationOutcome<WalletSelection>> {
        let item = WalletSelection {
            address,
            created_at: UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO),
        };
        let mut st = self.state.write();
        let target = match chain {
            WalletChain::Ethereum => &mut st.eth_selections,
            WalletChain::Solana => &mut st.sol_selections,
        };
        if let Ok(page) = target {
            page.selections.push(item.clone());
        }
        Box::pin(async move { MutationOutcome::Confirmed(item) })
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<()>> {
        let mut st = self.state.write();
        let target = match chain {
            WalletChain::Ethereum => &mut st.eth_selections,
            WalletChain::Solana => &mut st.sol_selections,
        };
        if let Ok(page) = target {
            page.selections.retain(|s| s.address != address);
        }
        Box::pin(async { MutationOutcome::Confirmed(()) })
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

    fn x_selections(&self) -> BoxFuture<'_, Result<XSelectionsPage, KytrixError>> {
        let res = self.state.read().x_selections.clone();
        Box::pin(async move { res })
    }

    fn add_x_selection(&self, username: SmolStr) -> BoxFuture<'_, MutationOutcome<XSelection>> {
        let item = XSelection {
            x_user_id: username,
            status: XSelectionStatus::Pending,
            created_at: UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO),
            updated_at: UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO),
            profile: None,
        };
        if let Ok(page) = &mut self.state.write().x_selections {
            page.selections.push(item.clone());
        }
        Box::pin(async move { MutationOutcome::Confirmed(item) })
    }

    fn remove_x_selection(&self, x_user_id: SmolStr) -> BoxFuture<'_, MutationOutcome<()>> {
        if let Ok(page) = &mut self.state.write().x_selections {
            page.selections.retain(|s| s.x_user_id != x_user_id);
        }
        Box::pin(async { MutationOutcome::Confirmed(()) })
    }

    fn fetch_x_posts(&self) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        let res = self.state.read().x_posts.clone();
        Box::pin(async move { res })
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XStreamEvent>, KytrixError>> {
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
