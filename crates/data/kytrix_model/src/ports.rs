use bytes::Bytes;
use data_core::{download::BoxFuture, stream::DataStream};
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    domains::{
        CryptocurrencyEtf, FearAndGreedIndex, FinancialCalendar, FinancialIndexTick,
        FinancialIndicesCatalog, NewsItem, PentagonPizzaIndex, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletSelectionsPage, WalletTransfer, XPostsBatch,
        XSelection, XSelectionsPage, XStreamEvent, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    session::{AccountIdentity, AuthSessionState, LoginFlowStarted, SessionEntitlements},
};

pub type LoginCompletion = BoxFuture<'static, Result<AccountIdentity, KytrixError>>;

pub trait KytrixAuthService: Send + Sync {
    fn session_state(&self) -> AuthSessionState;
    fn subscribe_session(&self) -> watch::Receiver<AuthSessionState>;
    fn account_portal_url(&self) -> &str;
    fn start_browser_login(
        &self,
    ) -> BoxFuture<'_, Result<(LoginFlowStarted, LoginCompletion), KytrixError>>;
    fn cancel_pending_login(&self);
    fn restore_session(&self) -> BoxFuture<'_, Result<AuthSessionState, KytrixError>>;
    fn dashboard_handoff_url(&self) -> BoxFuture<'_, Result<SmolStr, KytrixError>>;
    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>>;
}

pub trait KytrixDataSource: Send + Sync {
    fn account_portal_url(&self) -> &str;
    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>>;

    fn fetch_cryptocurrency_etf(&self) -> BoxFuture<'_, Result<CryptocurrencyEtf, KytrixError>>;
    fn fetch_financial_indices(
        &self,
    ) -> BoxFuture<'_, Result<FinancialIndicesCatalog, KytrixError>>;
    fn fetch_financial_calendar(&self) -> BoxFuture<'_, Result<FinancialCalendar, KytrixError>>;
    fn fetch_fear_and_greed(&self) -> BoxFuture<'_, Result<FearAndGreedIndex, KytrixError>>;
    fn fetch_pentagon_pizza(&self) -> BoxFuture<'_, Result<PentagonPizzaIndex, KytrixError>>;

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsItem>, KytrixError>>;
    fn subscribe_financial_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<FinancialIndexTick>, KytrixError>>;
    fn subscribe_shipping_chokepoint(
        &self,
        area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>>;

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<WalletSelectionsPage, KytrixError>>;
    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<WalletSelection>>;
    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<()>>;
    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>>;

    fn search_x_users(
        &self,
        query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>>;
    fn x_selections(&self) -> BoxFuture<'_, Result<XSelectionsPage, KytrixError>>;
    fn add_x_selection(&self, username: SmolStr) -> BoxFuture<'_, MutationOutcome<XSelection>>;
    fn remove_x_selection(&self, x_user_id: SmolStr) -> BoxFuture<'_, MutationOutcome<()>>;
    fn fetch_x_posts(&self) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>>;
    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XStreamEvent>, KytrixError>>;
}

pub trait MediaStore: Send + Sync {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>>;
    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()>;
}
