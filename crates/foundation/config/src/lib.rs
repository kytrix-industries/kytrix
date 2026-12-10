mod error;
mod hub;
pub mod paths;
mod schema;
mod secret;
mod storage;

#[cfg(test)]
mod config_tests;

pub use error::{ConfigError, SecretError};
pub use hub::{ConfigHub, NetworkSnapshot, VenuesSnapshot};
pub use paths::{cache_dir, config_dir, config_file, default_models_dir, workspaces_file};
pub use schema::{
    AccountMeta, AccountWalletKind, AppConfig, Appearance, BinanceSpotHttpOrigin,
    BinanceSpotWsOrigin, DataTimeZone, DownloadSite, GlassRestraint, LongbridgeRegion,
    MarketColorScheme, NamedProxyConfig, NetworkSettings, OkxRegion, ProxyProtocol, ProxyRoute,
    TranslationSettings, UiDensity, VenueSettings,
};
pub use secret::{
    DEFAULT_KEYRING_SERVICE, InMemorySecretStore, KeyringBackend, KeyringSecretStore,
    MAX_SECRET_BYTES, OsKeyringBackend, SecretFuture, SecretKey, SecretStore,
};
pub use storage::{DebouncedJsonStore, RecoveryInfo, load_or_recover, save_atomic};
