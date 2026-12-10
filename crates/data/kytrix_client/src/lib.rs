pub mod auth;
pub mod endpoints;
pub mod media;
pub mod ws;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod codec_tests;
#[cfg(test)]
mod endpoints_tests;
#[cfg(test)]
mod media_tests;
#[cfg(test)]
mod replay_cache_tests;
#[cfg(test)]
mod ws_client_tests;

pub use auth::{AuthClient, ClockFn, DpopKey, LoopbackCallbackServer, PkceChallenge};
pub use endpoints::{
    CLIENT_ID, DASHBOARD_HANDOFF_PATH, KytrixEndpoints, ROUTE_ACCOUNT, ROUTE_KEY_ACCOUNT,
    ROUTE_KEY_KYTRIX, ROUTE_KEY_X_MEDIA, ROUTE_KYTRIX, ROUTE_X_MEDIA, SCOPE,
};
pub use media::{
    DEFAULT_MEDIA_MAX_BYTES, DEFAULT_MEDIA_MAX_FILES, DEFAULT_MEDIA_MAX_REDIRECTS,
    DEFAULT_MEDIA_OVERALL_DEADLINE, MAX_MEDIA_BODY_BYTES, MAX_MEDIA_URL_BYTES, XMediaStore,
    XMediaStoreConfig, default_x_media_cache_dir, is_allowed_x_media_url,
};
pub use ws::{
    FinancialIndexCache, KytrixClient, KytrixClientConfig, ShippingAreaState, ShippingSyncError,
    SubscriptionTopic,
};
