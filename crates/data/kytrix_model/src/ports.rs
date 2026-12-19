use bytes::Bytes;
use data_core::{download::BoxFuture, stream::DataStream};
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection,
        XUserProfile,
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

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>>;
    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>>;
    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>>;
    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>>;
    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>>;

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>>;
    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexQuote>, KytrixError>>;
    fn subscribe_shipping_chokepoint(
        &self,
        area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>>;

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>>;
    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>>;
    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>>;
    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>>;

    fn search_x_users(
        &self,
        query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>>;
    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>>;
    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>>;
    fn remove_x_selection(&self, x_user_id: u64)
    -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>>;
    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>>;
    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>>;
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
