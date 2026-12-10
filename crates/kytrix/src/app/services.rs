use std::{path::PathBuf, sync::Arc};

use ahash::AHashMap;
use config::{
    AppConfig, Appearance, ConfigHub, GlassRestraint, KeyringSecretStore, MarketColorScheme,
    NetworkSettings, ProxyProtocol, ProxyRoute, RecoveryInfo, SecretKey, SecretStore, UiDensity,
};
use data_core::{DownloadManager, ReleaseFetcher, WsConnectionMetrics};
use download::{DownloadProvider, HttpReleaseFetcher};
use kytrix_client::{
    AuthClient, KytrixClient, KytrixEndpoints, ROUTE_ACCOUNT, ROUTE_KYTRIX, XMediaStore,
};
use kytrix_model::{KytrixAuthService, KytrixDataSource, MediaStore};
use market_model::{
    CatalogReader, CatalogSnapshot, HyperliquidWalletSource, InstrumentSelection, MarketDataSource,
    VenueDirectory, VenueId,
};
use market_runtime::{MarketHub, ReconnectPolicy, VenueAdapter};
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch};
use transport::{
    ProxyAuth, ProxyEndpoint, ProxyRule, ProxyTable, RouteKey, Socks5Endpoint, TransportHub,
    TransportPolicy,
};
use ui_kit::theme::{
    Appearance as KitAppearance, Density as KitDensity, GlassRestraint as KitGlassRestraint,
    MarketColorScheme as KitMarketColorScheme, ThemeConfig,
};
use venue_binance::BinanceAdapter;
use venue_hyperliquid::HyperliquidAdapter;
use venue_longbridge::LongbridgeAdapter;
use venue_okx::OkxAdapter;
use venue_polymarket::PolymarketAdapter;

use crate::{
    app::ai_runtime::SwappableLocalTranslator,
    updater::{
        ROUTE_UPDATER, UpdaterController,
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

pub fn build_production_services(runtime: Handle) -> Result<ShellServices, config::ConfigError> {
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecretStore::new(runtime.clone()));
    let (config_hub, config_recovery) =
        ConfigHub::open_at(config::config_file(), Arc::clone(&secrets))?;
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
        let initial_table = build_proxy_table(&net_initial, secrets_sync.as_ref(), 1).await;
        transport_sync.router().update_table(initial_table);
        while net_rx.changed().await.is_ok() {
            let snap = net_rx.borrow_and_update().clone();
            let next_table =
                build_proxy_table(&snap.settings, secrets_sync.as_ref(), snap.generation).await;
            transport_sync.router().update_table(next_table);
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
        config,
        config_recovery,
        workspaces_path: config::workspaces_file(),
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
    generation: u64,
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

    ProxyTable {
        default,
        overrides,
        generation,
    }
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

pub fn theme_config_from_app_config(cfg: &AppConfig, system_dark: bool) -> ThemeConfig {
    let appearance = match cfg.appearance {
        Appearance::Light => KitAppearance::Light,
        Appearance::Dark => KitAppearance::Dark,
        Appearance::System => {
            if system_dark {
                KitAppearance::Dark
            } else {
                KitAppearance::Light
            }
        }
    };
    let market_scheme = match cfg.market_color_scheme {
        MarketColorScheme::International => KitMarketColorScheme::International,
        MarketColorScheme::Asia => KitMarketColorScheme::Asia,
    };
    let density = match cfg.density {
        UiDensity::Compact => KitDensity::Compact,
        UiDensity::Balanced => KitDensity::Balanced,
        UiDensity::Comfortable => KitDensity::Comfortable,
    };
    let restraint = match cfg.glass_restraint {
        GlassRestraint::Subtle => KitGlassRestraint::Subtle,
        GlassRestraint::Standard => KitGlassRestraint::Standard,
        GlassRestraint::Crisp => KitGlassRestraint::Crisp,
    };
    ThemeConfig {
        appearance,
        market_scheme,
        density,
        restraint,
        reduce_motion: cfg.reduce_motion,
    }
}

pub fn venue_display_name(venue: VenueId, tr: &i18n::Translate) -> SmolStr {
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

pub fn format_instrument_label(
    catalog: &CatalogSnapshot,
    sel: &InstrumentSelection,
    tr: &i18n::Translate,
) -> SmolStr {
    let name = catalog
        .get(&sel.listing)
        .map(|info| info.display_name.clone())
        .unwrap_or_else(|| sel.listing.symbol.clone());
    let venue_name = venue_display_name(sel.listing.route.venue, tr);
    let scope = sel.listing.route.scope.as_str().to_uppercase();
    format_smolstr!("{name} @ {venue_name}/{scope}")
}

pub const ROUTE_GROUP_KYTRIX_CLOUD: &[&str] = &[ROUTE_ACCOUNT, ROUTE_KYTRIX];
pub const ROUTE_GROUP_LONGBRIDGE: &[&str] = &[ROUTE_LONGBRIDGE, ROUTE_LONGBRIDGE_SYMDIR];
