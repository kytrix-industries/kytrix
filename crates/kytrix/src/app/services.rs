use std::{path::PathBuf, sync::Arc};

use ahash::AHashMap;
use config::{
    hub::ConfigHub,
    schema::{AppConfig, MarketColorScheme, NetworkSettings, ProxyProtocol, ProxyRoute},
    secret::{KeyringSecretStore, SecretKey, SecretStore},
    storage::RecoveryInfo,
};
use data_core::{
    download::{DownloadManager, ReleaseFetcher},
    ws_metrics::WsConnectionMetrics,
};
use download::{provider::DownloadProvider, release::HttpReleaseFetcher};
use jiff::{Timestamp, tz::TimeZone};
use kytrix_client::{
    auth::service::AuthClient,
    endpoints::{KytrixEndpoints, ROUTE_ACCOUNT, ROUTE_KYTRIX},
    media::XMediaStore,
    ws::client::KytrixClient,
};
use kytrix_model::ports::{KytrixAuthService, KytrixDataSource, MediaStore};
use market_model::{
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::VenueId,
};
use market_runtime::{adapter::VenueAdapter, hub::MarketHub, ws_pool::ReconnectPolicy};
use semver::Version;
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use transport::{
    hub::{TransportHub, TransportPolicy},
    proxy::router::{ProxyAuth, ProxyEndpoint, ProxyRule, ProxyTable, RouteKey, Socks5Endpoint},
};
use ui::theme::{MarketColorScheme as KitMarketColorScheme, ThemeConfig};
use venue_binance::adapter::BinanceAdapter;
use venue_hyperliquid::adapter::HyperliquidAdapter;
use venue_longbridge::adapter::LongbridgeAdapter;
use venue_okx::adapter::OkxAdapter;
use venue_polymarket::adapter::PolymarketAdapter;

use crate::{
    app::ai_runtime::SwappableLocalTranslator,
    updater::{
        controller::{ROUTE_UPDATER, UpdaterController},
        install::{InstallerBackend, NativeInstallerBackend},
    },
};

pub const ROUTE_BINANCE: &str = "venue:binance";
pub const ROUTE_OKX: &str = "venue:okx";
pub const ROUTE_HYPERLIQUID: &str = "venue:hyperliquid";
pub const ROUTE_LONGBRIDGE: &str = "venue:longbridge";
pub const ROUTE_LONGBRIDGE_SYMDIR: &str = "venue:longbridge:symdir";
pub const ROUTE_POLYMARKET: &str = "venue:polymarket";
pub const ROUTE_MODEL_DOWNLOAD: &str = "model_download";

#[derive(Clone)]
pub struct ShellServices {
    pub runtime: Handle,
    pub clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    pub local_time_zone: TimeZone,
    pub config: Arc<ConfigHub>,
    pub config_recovery: Option<RecoveryInfo>,
    pub workspaces_path: PathBuf,
    pub secrets: Arc<dyn SecretStore>,
    pub transport: Option<Arc<TransportHub>>,
    pub venue_directory: Arc<dyn VenueDirectory>,
    pub catalog: Arc<dyn CatalogReader>,
    pub market_data: Arc<dyn MarketDataSource>,
    pub hl_wallet: Arc<dyn HyperliquidWalletSource>,
    pub auth: Arc<dyn KytrixAuthService>,
    pub kytrix_data: Arc<dyn KytrixDataSource>,
    pub media_store: Arc<dyn MediaStore>,
    pub downloads: Arc<dyn DownloadManager>,
    pub updater: Arc<UpdaterController>,
    pub ai_translator: Arc<SwappableLocalTranslator>,
    pub market_ws_metrics: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    pub kytrix_ws_metrics: watch::Receiver<Option<WsConnectionMetrics>>,
}

pub fn build_production_services(
    runtime: Handle,
) -> Result<ShellServices, config::error::ConfigError> {
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecretStore::new(runtime.clone()));
    let (config_hub, config_recovery) =
        ConfigHub::open_at(config::paths::config_file(), Arc::clone(&secrets))?;
    let config = Arc::new(config_hub);

    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: !cfg!(feature = "production"),
        ..TransportPolicy::default()
    }));

    let net_initial = config.current().network.clone();
    let rt_sync = runtime.clone();
    let transport_sync = Arc::clone(&transport);
    let secrets_sync = Arc::clone(&secrets);
    let mut net_rx = config.subscribe_network();
    rt_sync.spawn(async move {
        let initial_table = build_proxy_table(&net_initial, secrets_sync.as_ref()).await;
        transport_sync.router().update_table(initial_table);
        while net_rx.changed().await.is_ok() {
            let snap = net_rx.borrow_and_update().clone();
            let next_table = build_proxy_table(&snap.settings, secrets_sync.as_ref()).await;
            let outcome = transport_sync.router().update_table(next_table);
            if outcome.changed {
                transport_sync.evict_stale();
            }
        }
    });

    let adapters: Vec<Arc<dyn VenueAdapter>> = vec![
        Arc::new(BinanceAdapter::new()),
        Arc::new(OkxAdapter::new()),
        Arc::new(HyperliquidAdapter::new()),
        Arc::new(LongbridgeAdapter::new()),
        Arc::new(PolymarketAdapter::new()),
    ];
    let market_hub = Arc::new(MarketHub::new(
        runtime.clone(),
        Arc::clone(&transport),
        config.subscribe_venues(),
        Arc::clone(&secrets),
        adapters,
        ReconnectPolicy::default(),
    ));
    let market_ws_metrics = market_hub.subscribe_ws_metrics();

    let endpoints = KytrixEndpoints::default_for_build();
    let auth_client = Arc::new(AuthClient::new(
        endpoints.clone(),
        Arc::clone(&transport),
        Arc::clone(&secrets),
        runtime.clone(),
    ));
    let kytrix_client = Arc::new(KytrixClient::new(
        Arc::clone(&auth_client),
        Arc::clone(&transport),
        endpoints,
        runtime.clone(),
    ));
    let kytrix_ws_metrics = kytrix_client.subscribe_ws_metrics();
    let media_store: Arc<dyn MediaStore> = Arc::new(XMediaStore::new(Arc::clone(&transport)));

    let downloads: Arc<dyn DownloadManager> = Arc::new(DownloadProvider::new(
        runtime.clone(),
        Arc::clone(&transport),
    ));
    let release_fetcher: Arc<dyn ReleaseFetcher> = Arc::new(HttpReleaseFetcher::with_default_url(
        Arc::clone(&transport),
        RouteKey::new_static(ROUTE_UPDATER),
    ));
    let installer: Arc<dyn InstallerBackend> = Arc::new(NativeInstallerBackend);
    let version =
        Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|_| Version::new(0, 0, 1));
    let updater = UpdaterController::new(
        runtime.clone(),
        version,
        release_fetcher,
        Arc::clone(&downloads),
        installer,
    );
    let ai_translator = SwappableLocalTranslator::new(runtime.clone());

    let auth_restore = Arc::clone(&auth_client);
    runtime.spawn(async move {
        let _ = auth_restore.restore_session().await;
    });

    Ok(ShellServices {
        runtime,
        clock: Arc::new(Timestamp::now),
        local_time_zone: TimeZone::system(),
        config,
        config_recovery,
        workspaces_path: config::paths::workspaces_file(),
        secrets,
        transport: Some(transport),
        venue_directory: Arc::clone(&market_hub) as Arc<dyn VenueDirectory>,
        catalog: Arc::clone(&market_hub) as Arc<dyn CatalogReader>,
        market_data: Arc::clone(&market_hub) as Arc<dyn MarketDataSource>,
        hl_wallet: market_hub as Arc<dyn HyperliquidWalletSource>,
        auth: auth_client as Arc<dyn KytrixAuthService>,
        kytrix_data: kytrix_client as Arc<dyn KytrixDataSource>,
        media_store,
        downloads,
        updater,
        ai_translator,
        market_ws_metrics,
        kytrix_ws_metrics,
    })
}

pub async fn build_proxy_table(
    settings: &NetworkSettings,
    secrets: &dyn SecretStore,
) -> ProxyTable {
    let mut passwords: AHashMap<SmolStr, SmolStr> = AHashMap::with_capacity(settings.proxies.len());
    for (name, cfg) in &settings.proxies {
        if cfg.has_password
            && let Ok(Some(pw)) = secrets.get(&SecretKey::ProxyPassword(name.clone())).await
        {
            passwords.insert(name.clone(), SmolStr::new(pw.as_str()));
        }
    }

    let default = resolve_rule(&settings.default_route, settings, &passwords);
    let mut overrides = AHashMap::with_capacity(settings.route_overrides.len());
    for (key, route) in &settings.route_overrides {
        overrides.insert(
            RouteKey::new(key.clone()),
            resolve_rule(route, settings, &passwords),
        );
    }

    ProxyTable { default, overrides }
}

fn resolve_rule(
    route: &ProxyRoute,
    settings: &NetworkSettings,
    passwords: &AHashMap<SmolStr, SmolStr>,
) -> ProxyRule {
    match route {
        ProxyRoute::Direct => ProxyRule::Direct,
        ProxyRoute::System => ProxyRule::System,
        ProxyRoute::Named { name } => {
            let Some(cfg) = settings.proxies.get(name) else {
                return ProxyRule::Direct;
            };
            let auth = cfg.username.as_ref().map(|user| ProxyAuth {
                username: user.clone(),
                password: passwords.get(name).cloned().unwrap_or_default(),
            });
            match cfg.protocol {
                ProxyProtocol::Http => ProxyRule::Http(ProxyEndpoint {
                    host: cfg.host.clone(),
                    port: cfg.port,
                    auth,
                }),
                ProxyProtocol::Socks5 => ProxyRule::Socks5(Socks5Endpoint {
                    host: cfg.host.clone(),
                    port: cfg.port,
                    auth,
                    resolve_dns_at_remote: cfg.resolve_dns_at_remote,
                }),
            }
        }
    }
}

pub fn theme_config_from_app_config(cfg: &AppConfig) -> ThemeConfig {
    let market_scheme = match cfg.market_color_scheme {
        MarketColorScheme::International => KitMarketColorScheme::International,
        MarketColorScheme::Asia => KitMarketColorScheme::Asia,
    };
    ThemeConfig {
        market_scheme,
        reduce_motion: cfg.reduce_motion,
    }
}

pub fn venue_display_name(venue: VenueId, tr: &i18n::translate::Translate) -> SmolStr {
    let key = match venue {
        VenueId::Binance => "venue.binance",
        VenueId::Okx => "venue.okx",
        VenueId::Hyperliquid => "venue.hyperliquid",
        VenueId::Longbridge => "venue.longbridge",
        VenueId::Polymarket => "venue.polymarket",
    };
    tr.try_text(key)
        .unwrap_or_else(|| SmolStr::new_static(venue.as_str()))
}

pub const ROUTE_GROUP_KYTRIX_CLOUD: &[&str] = &[ROUTE_ACCOUNT, ROUTE_KYTRIX];
pub const ROUTE_GROUP_LONGBRIDGE: &[&str] = &[ROUTE_LONGBRIDGE, ROUTE_LONGBRIDGE_SYMDIR];
