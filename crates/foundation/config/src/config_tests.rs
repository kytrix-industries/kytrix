use std::{
    error::Error as StdError,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Once,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::{AHashMap, AHashSet};
use i18n::Locale;
use parking_lot::Mutex;
use serde::{Serialize, Serializer};
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use time::UtcOffset;
use tokio::runtime::{Builder, Handle};
use zeroize::Zeroizing;

use crate::{
    AccountMeta, AccountWalletKind, AppConfig, Appearance, BinanceSpotHttpOrigin,
    BinanceSpotWsOrigin, ConfigError, ConfigHub, DEFAULT_KEYRING_SERVICE, DataTimeZone,
    DebouncedJsonStore, DownloadSite, InMemorySecretStore, KeyringBackend, KeyringSecretStore,
    LongbridgeRegion, MAX_SECRET_BYTES, NamedProxyConfig, NetworkSettings, NetworkSnapshot,
    OkxRegion, OsKeyringBackend, ProxyProtocol, ProxyRoute, RecoveryInfo, SecretError, SecretKey,
    SecretStore, TranslationSettings, VenueSettings, VenuesSnapshot, cache_dir, config_dir,
    config_file, default_models_dir, load_or_recover, paths, save_atomic,
    secret::{map_delete_result, map_get_result, map_keyring_error},
    storage::{allocate_backup_path, parent_dir, recover_corrupt_bytes},
    workspaces_file,
};

static KEYRING_TEST_SEQ: AtomicU64 = AtomicU64::new(1);
static LOGGER_INIT: Once = Once::new();

struct TestLogger;

impl log::Log for TestLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _record: &log::Record<'_>) {}

    fn flush(&self) {}
}

static TEST_LOGGER: TestLogger = TestLogger;

fn ensure_test_logger() {
    LOGGER_INIT.call_once(|| {
        let _ = log::set_logger(&TEST_LOGGER);
        log::set_max_level(log::LevelFilter::Warn);
    });
}

fn test_runtime() -> tokio::runtime::Runtime {
    Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn clone_value<T: Clone>(value: &T) -> T {
    value.clone()
}

fn sample_proxy() -> NamedProxyConfig {
    NamedProxyConfig {
        protocol: ProxyProtocol::Http,
        host: SmolStr::new_static("127.0.0.1"),
        port: 7890,
        username: Some(SmolStr::new_static("alice")),
        has_password: true,
        resolve_dns_at_remote: false,
    }
}

struct ToggleSerialize {
    fail: bool,
}

impl Serialize for ToggleSerialize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.fail {
            Err(serde::ser::Error::custom(
                "intentional serialization failure",
            ))
        } else {
            serializer.serialize_bool(true)
        }
    }
}

struct MockKeyringBackend {
    entries: Mutex<AHashMap<(SmolStr, SmolStr), Zeroizing<String>>>,
    fail_with: Mutex<Option<fn() -> SecretError>>,
    panic_on_call: Mutex<bool>,
}

impl MockKeyringBackend {
    fn new() -> Self {
        Self {
            entries: Mutex::new(AHashMap::new()),
            fail_with: Mutex::new(None),
            panic_on_call: Mutex::new(false),
        }
    }

    fn set_error(&self, factory: Option<fn() -> SecretError>) {
        *self.fail_with.lock() = factory;
    }

    fn set_panic(&self, value: bool) {
        *self.panic_on_call.lock() = value;
    }

    fn check_fault(&self) -> Result<(), SecretError> {
        if *self.panic_on_call.lock() {
            panic!("mock keyring panic");
        }
        if let Some(factory) = *self.fail_with.lock() {
            return Err(factory());
        }
        Ok(())
    }
}

impl KeyringBackend for MockKeyringBackend {
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>, SecretError> {
        self.check_fault()?;
        let key = (SmolStr::new(service), SmolStr::new(account));
        Ok(self.entries.lock().get(&key).cloned())
    }

    fn set(
        &self,
        service: &str,
        account: &str,
        secret: Zeroizing<String>,
    ) -> Result<(), SecretError> {
        self.check_fault()?;
        let key = (SmolStr::new(service), SmolStr::new(account));
        self.entries.lock().insert(key, secret);
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), SecretError> {
        self.check_fault()?;
        let key = (SmolStr::new(service), SmolStr::new(account));
        self.entries.lock().remove(&key);
        Ok(())
    }
}

struct KeyringCleanupGuard {
    service: SmolStr,
    accounts: Vec<SmolStr>,
}

impl Drop for KeyringCleanupGuard {
    fn drop(&mut self) {
        for account in &self.accounts {
            if let Ok(entry) = keyring::Entry::new(self.service.as_str(), account.as_str()) {
                let _ = entry.delete_credential();
            }
        }
    }
}

#[test]
fn error_variants_display_debug_and_source() {
    let rt = test_runtime();
    let join_err = rt.block_on(async {
        rt.handle()
            .spawn_blocking(|| -> () { panic!("join failure") })
            .await
            .unwrap_err()
    });

    let secret_errors = [
        SecretError::Unavailable {
            reason: SmolStr::new_static("locked"),
        },
        SecretError::Io {
            reason: SmolStr::new_static("pipe broken"),
        },
        SecretError::TooLarge {
            actual: 5000,
            limit: MAX_SECRET_BYTES,
        },
        SecretError::from(join_err),
    ];

    for err in &secret_errors {
        assert!(!err.to_string().is_empty());
        assert!(!format!("{err:?}").is_empty());
    }
    assert!(secret_errors[0].source().is_none());
    assert!(secret_errors[3].source().is_some());

    let json_err = serde_json::from_str::<AppConfig>("{").unwrap_err();
    let config_errors = [
        ConfigError::Io {
            path: PathBuf::from("a.json"),
            source: io::Error::other("disk"),
        },
        ConfigError::from(json_err),
        ConfigError::InvalidTimeZone { offset: 20 },
        ConfigError::InvalidProxyName {
            name: SmolStr::new_static("bad:name"),
        },
        ConfigError::EmptyProxyHost {
            name: SmolStr::new_static("p"),
        },
        ConfigError::ZeroProxyPort {
            name: SmolStr::new_static("p"),
        },
        ConfigError::UnknownProxy {
            name: SmolStr::new_static("missing"),
        },
        ConfigError::ProxyInUse {
            name: SmolStr::new_static("p"),
            reference: SmolStr::new_static("default_route"),
        },
        ConfigError::from(SecretError::TooLarge {
            actual: 5000,
            limit: MAX_SECRET_BYTES,
        }),
        ConfigError::Closed,
    ];

    for err in &config_errors {
        assert!(!err.to_string().is_empty());
        assert!(!format!("{err:?}").is_empty());
    }
    assert!(config_errors[0].source().is_some());
    assert!(config_errors[1].source().is_some());
    assert!(config_errors[2].source().is_none());
    assert!(config_errors[8].source().is_some());
    assert!(config_errors[9].source().is_none());
}

#[test]
fn paths_helpers_and_fallback() {
    assert_eq!(
        paths::resolve_app_dir(Some(PathBuf::from("base")), "kytrix"),
        PathBuf::from("base").join("kytrix")
    );
    assert_eq!(
        paths::resolve_app_dir(None, "kytrix"),
        PathBuf::from(".").join("kytrix")
    );

    let cfg_dir = config_dir();
    assert_eq!(cfg_dir, paths::config_dir());
    assert!(cfg_dir.ends_with("kytrix"));
    assert_eq!(config_file(), cfg_dir.join("config.json"));
    assert_eq!(workspaces_file(), cfg_dir.join("workspaces.json"));
    assert!(default_models_dir().ends_with("models"));
    assert!(cache_dir().ends_with("kytrix"));
}

#[test]
fn schema_enums_time_zone_and_full_config_serde() {
    assert_eq!(Appearance::default(), Appearance::Dark);
    assert_eq!(clone_value(&Appearance::Light), Appearance::Light);
    assert_ne!(Appearance::Light, Appearance::Dark);
    assert_ne!(Appearance::Dark, Appearance::System);
    assert_eq!(format!("{:?}", Appearance::System), "System");
    for (variant, expected) in [
        (Appearance::Light, "\"light\""),
        (Appearance::Dark, "\"dark\""),
        (Appearance::System, "\"system\""),
    ] {
        let raw = serde_json::to_string(&variant).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<Appearance>(&raw).unwrap(), variant);
    }
    assert!(serde_json::from_str::<Appearance>("\"midnight\"").is_err());

    assert_eq!(DataTimeZone::default(), DataTimeZone::UTC);
    assert_eq!(DataTimeZone::UTC.hours(), 0);
    assert_eq!(DataTimeZone::UTC.utc_offset(), UtcOffset::UTC);
    let tz_min = DataTimeZone::new(DataTimeZone::MIN_HOURS).unwrap();
    let tz_max = DataTimeZone::new(DataTimeZone::MAX_HOURS).unwrap();
    let tz_pos = DataTimeZone::new(8).unwrap();
    assert_eq!(clone_value(&tz_pos), tz_pos);
    assert_ne!(tz_min, tz_max);
    assert_eq!(tz_min.hours(), -12);
    assert_eq!(tz_max.hours(), 14);
    assert_eq!(tz_pos.utc_offset(), UtcOffset::from_hms(8, 0, 0).unwrap());
    assert!(!format!("{tz_pos:?}").is_empty());
    assert!(matches!(
        DataTimeZone::new(-13),
        Err(ConfigError::InvalidTimeZone { offset: -13 })
    ));
    assert!(matches!(
        DataTimeZone::new(15),
        Err(ConfigError::InvalidTimeZone { offset: 15 })
    ));
    assert_eq!(serde_json::to_string(&tz_pos).unwrap(), "8");
    assert_eq!(serde_json::from_str::<DataTimeZone>("8").unwrap(), tz_pos);
    assert_eq!(serde_json::from_str::<DataTimeZone>("-12").unwrap(), tz_min);
    assert_eq!(serde_json::from_str::<DataTimeZone>("14").unwrap(), tz_max);
    assert!(serde_json::from_str::<DataTimeZone>("15").is_err());
    assert!(serde_json::from_str::<DataTimeZone>("-13").is_err());
    assert!(serde_json::from_str::<DataTimeZone>("\"utc\"").is_err());

    assert_eq!(
        clone_value(&AccountWalletKind::Ethereum),
        AccountWalletKind::Ethereum
    );
    assert_ne!(AccountWalletKind::Ethereum, AccountWalletKind::Solana);
    assert_eq!(format!("{:?}", AccountWalletKind::Solana), "Solana");
    for (variant, expected) in [
        (AccountWalletKind::Ethereum, "\"ethereum\""),
        (AccountWalletKind::Solana, "\"solana\""),
    ] {
        let raw = serde_json::to_string(&variant).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(
            serde_json::from_str::<AccountWalletKind>(&raw).unwrap(),
            variant
        );
    }
    assert!(serde_json::from_str::<AccountWalletKind>("\"btc\"").is_err());

    let account = AccountMeta {
        user_id: SmolStr::new_static("u-1"),
        wallet_address: SmolStr::new_static("0xabc"),
        wallet_kind: AccountWalletKind::Ethereum,
    };
    let mut account_diff_user = clone_value(&account);
    account_diff_user.user_id = SmolStr::new_static("u-2");
    assert_ne!(account, account_diff_user);
    let mut account_diff_addr = clone_value(&account);
    account_diff_addr.wallet_address = SmolStr::new_static("0xdef");
    assert_ne!(account, account_diff_addr);
    let mut account_diff_kind = clone_value(&account);
    account_diff_kind.wallet_kind = AccountWalletKind::Solana;
    assert_ne!(account, account_diff_kind);
    assert!(!format!("{account:?}").is_empty());
    let account_json = serde_json::to_string(&account).unwrap();
    assert_eq!(
        serde_json::from_str::<AccountMeta>(&account_json).unwrap(),
        account
    );

    assert_eq!(clone_value(&ProxyProtocol::Http), ProxyProtocol::Http);
    assert_ne!(ProxyProtocol::Http, ProxyProtocol::Socks5);
    assert_eq!(format!("{:?}", ProxyProtocol::Socks5), "Socks5");
    for (variant, expected) in [
        (ProxyProtocol::Http, "\"http\""),
        (ProxyProtocol::Socks5, "\"socks5\""),
    ] {
        let raw = serde_json::to_string(&variant).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(
            serde_json::from_str::<ProxyProtocol>(&raw).unwrap(),
            variant
        );
    }
    assert!(serde_json::from_str::<ProxyProtocol>("\"socks4\"").is_err());

    let proxy = sample_proxy();
    let proxy_clone = clone_value(&proxy);
    assert_eq!(proxy, proxy_clone);
    assert!(!format!("{proxy:?}").is_empty());
    let mut p = clone_value(&proxy);
    p.protocol = ProxyProtocol::Socks5;
    assert_ne!(proxy, p);
    let mut p = clone_value(&proxy);
    p.host = SmolStr::new_static("10.0.0.1");
    assert_ne!(proxy, p);
    let mut p = clone_value(&proxy);
    p.port = 1080;
    assert_ne!(proxy, p);
    let mut p = clone_value(&proxy);
    p.username = None;
    assert_ne!(proxy, p);
    let mut p = clone_value(&proxy);
    p.has_password = false;
    assert_ne!(proxy, p);
    let mut p = clone_value(&proxy);
    p.resolve_dns_at_remote = true;
    assert_ne!(proxy, p);
    let minimal_proxy: NamedProxyConfig =
        serde_json::from_str(r#"{"protocol":"socks5","host":"localhost","port":1080}"#).unwrap();
    assert_eq!(minimal_proxy.username, None);
    assert!(!minimal_proxy.has_password);
    assert!(!minimal_proxy.resolve_dns_at_remote);
    let proxy_json = serde_json::to_string(&proxy).unwrap();
    assert!(!proxy_json.contains("\"password\""));
    assert_eq!(
        serde_json::from_str::<NamedProxyConfig>(&proxy_json).unwrap(),
        proxy
    );

    assert_eq!(ProxyRoute::default(), ProxyRoute::Direct);
    let named_a = ProxyRoute::Named {
        name: SmolStr::new_static("a"),
    };
    let named_b = ProxyRoute::Named {
        name: SmolStr::new_static("b"),
    };
    assert_eq!(clone_value(&named_a), named_a);
    assert_ne!(named_a, named_b);
    assert_ne!(ProxyRoute::Direct, ProxyRoute::System);
    assert_ne!(ProxyRoute::System, named_a);
    assert!(!format!("{named_a:?}").is_empty());
    for (route, expected) in [
        (ProxyRoute::Direct, r#"{"kind":"direct"}"#),
        (ProxyRoute::System, r#"{"kind":"system"}"#),
        (named_a.clone(), r#"{"kind":"named","name":"a"}"#),
    ] {
        let raw = serde_json::to_string(&route).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<ProxyRoute>(&raw).unwrap(), route);
    }
    assert!(serde_json::from_str::<ProxyRoute>(r#"{"kind":"invalid"}"#).is_err());

    assert_eq!(BinanceSpotHttpOrigin::default(), BinanceSpotHttpOrigin::Api);
    assert_eq!(
        clone_value(&BinanceSpotHttpOrigin::Api1),
        BinanceSpotHttpOrigin::Api1
    );
    assert_ne!(BinanceSpotHttpOrigin::Api, BinanceSpotHttpOrigin::Api4);
    assert_eq!(format!("{:?}", BinanceSpotHttpOrigin::Api2), "Api2");
    for (origin, expected) in [
        (BinanceSpotHttpOrigin::Api, "https://api.binance.com"),
        (BinanceSpotHttpOrigin::Api1, "https://api1.binance.com"),
        (BinanceSpotHttpOrigin::Api2, "https://api2.binance.com"),
        (BinanceSpotHttpOrigin::Api3, "https://api3.binance.com"),
        (BinanceSpotHttpOrigin::Api4, "https://api4.binance.com"),
    ] {
        assert_eq!(origin.as_str(), expected);
        assert_eq!(origin.url().as_str().trim_end_matches('/'), expected);
        let raw = serde_json::to_string(&origin).unwrap();
        assert_eq!(raw, format!("\"{expected}\""));
        assert_eq!(
            serde_json::from_str::<BinanceSpotHttpOrigin>(&raw).unwrap(),
            origin
        );
    }
    assert!(serde_json::from_str::<BinanceSpotHttpOrigin>("\"https://evil.example\"").is_err());

    assert_eq!(
        BinanceSpotWsOrigin::default(),
        BinanceSpotWsOrigin::Port9443
    );
    assert_eq!(
        clone_value(&BinanceSpotWsOrigin::Port443),
        BinanceSpotWsOrigin::Port443
    );
    assert_ne!(BinanceSpotWsOrigin::Port9443, BinanceSpotWsOrigin::Port443);
    assert_eq!(format!("{:?}", BinanceSpotWsOrigin::Port443), "Port443");
    for (origin, expected) in [
        (
            BinanceSpotWsOrigin::Port9443,
            "wss://stream.binance.com:9443",
        ),
        (BinanceSpotWsOrigin::Port443, "wss://stream.binance.com:443"),
    ] {
        assert_eq!(origin.as_str(), expected);
        assert_eq!(origin.url().scheme(), "wss");
        let raw = serde_json::to_string(&origin).unwrap();
        assert_eq!(raw, format!("\"{expected}\""));
        assert_eq!(
            serde_json::from_str::<BinanceSpotWsOrigin>(&raw).unwrap(),
            origin
        );
    }
    assert!(serde_json::from_str::<BinanceSpotWsOrigin>("\"wss://bad:1\"").is_err());

    assert_eq!(OkxRegion::default(), OkxRegion::Global);
    assert_eq!(clone_value(&OkxRegion::Europe), OkxRegion::Europe);
    assert_ne!(OkxRegion::Global, OkxRegion::UnitedStatesAustralia);
    assert_eq!(format!("{:?}", OkxRegion::Europe), "Europe");
    for (region, expected) in [
        (OkxRegion::Global, "\"global\""),
        (OkxRegion::UnitedStatesAustralia, "\"us-au\""),
        (OkxRegion::Europe, "\"eu\""),
    ] {
        let raw = serde_json::to_string(&region).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<OkxRegion>(&raw).unwrap(), region);
    }
    assert!(serde_json::from_str::<OkxRegion>("\"jp\"").is_err());

    assert_eq!(LongbridgeRegion::default(), LongbridgeRegion::Global);
    assert_eq!(
        clone_value(&LongbridgeRegion::China),
        LongbridgeRegion::China
    );
    assert_ne!(LongbridgeRegion::Global, LongbridgeRegion::China);
    assert_eq!(format!("{:?}", LongbridgeRegion::China), "China");
    for (region, expected) in [
        (LongbridgeRegion::Global, "\"global\""),
        (LongbridgeRegion::China, "\"china\""),
    ] {
        let raw = serde_json::to_string(&region).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(
            serde_json::from_str::<LongbridgeRegion>(&raw).unwrap(),
            region
        );
    }
    assert!(serde_json::from_str::<LongbridgeRegion>("\"sg\"").is_err());

    let venues_default: VenueSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(venues_default, VenueSettings::default());
    assert!(!format!("{venues_default:?}").is_empty());
    let mut v = clone_value(&venues_default);
    v.binance_spot_http = BinanceSpotHttpOrigin::Api3;
    assert_ne!(venues_default, v);
    let mut v = clone_value(&venues_default);
    v.binance_spot_ws = BinanceSpotWsOrigin::Port443;
    assert_ne!(venues_default, v);
    let mut v = clone_value(&venues_default);
    v.okx_region = OkxRegion::Europe;
    assert_ne!(venues_default, v);
    let mut v = clone_value(&venues_default);
    v.longbridge_region = LongbridgeRegion::China;
    assert_ne!(venues_default, v);
    let mut v = clone_value(&venues_default);
    v.longbridge_has_credentials = true;
    assert_ne!(venues_default, v);

    assert_eq!(DownloadSite::default(), DownloadSite::HuggingFace);
    assert_eq!(
        clone_value(&DownloadSite::ModelScope),
        DownloadSite::ModelScope
    );
    assert_ne!(DownloadSite::HuggingFace, DownloadSite::ModelScope);
    assert_eq!(format!("{:?}", DownloadSite::ModelScope), "ModelScope");
    for (site, expected) in [
        (DownloadSite::HuggingFace, "\"hugging_face\""),
        (DownloadSite::ModelScope, "\"model_scope\""),
    ] {
        let raw = serde_json::to_string(&site).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<DownloadSite>(&raw).unwrap(), site);
    }
    assert!(serde_json::from_str::<DownloadSite>("\"other\"").is_err());

    let tr_default: TranslationSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(tr_default, TranslationSettings::default());
    assert!(!format!("{tr_default:?}").is_empty());
    let mut tr = clone_value(&tr_default);
    tr.model_directory = Some(PathBuf::from("models"));
    assert_ne!(tr_default, tr);
    let mut tr = clone_value(&tr_default);
    tr.selected_model_id = Some(SmolStr::new_static("m-1"));
    assert_ne!(tr_default, tr);
    let mut tr = clone_value(&tr_default);
    tr.download_site = DownloadSite::ModelScope;
    assert_ne!(tr_default, tr);

    let cfg_default: AppConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(cfg_default, AppConfig::default());
    assert!(!format!("{cfg_default:?}").is_empty());
    let mut c = clone_value(&cfg_default);
    c.appearance = Appearance::Light;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.locale = Locale::ZhCn;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.data_time_zone = tz_pos;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.account = Some(account.clone());
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.avatar = Some("avatar-seed".to_owned());
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.network.default_route = ProxyRoute::System;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.venues.longbridge_has_credentials = true;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.translation.download_site = DownloadSite::ModelScope;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.market_color_scheme = crate::MarketColorScheme::Asia;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.density = crate::UiDensity::Compact;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.glass_restraint = crate::GlassRestraint::Crisp;
    assert_ne!(cfg_default, c);
    let mut c = clone_value(&cfg_default);
    c.reduce_motion = true;
    assert_ne!(cfg_default, c);

    let mut full = AppConfig {
        appearance: Appearance::System,
        market_color_scheme: crate::MarketColorScheme::Asia,
        density: crate::UiDensity::Compact,
        glass_restraint: crate::GlassRestraint::Crisp,
        reduce_motion: true,
        locale: Locale::ZhCn,
        data_time_zone: tz_pos,
        account: Some(account),
        avatar: Some("seed-42".to_owned()),
        network: NetworkSettings::default(),
        venues: VenueSettings {
            binance_spot_http: BinanceSpotHttpOrigin::Api2,
            binance_spot_ws: BinanceSpotWsOrigin::Port443,
            okx_region: OkxRegion::UnitedStatesAustralia,
            longbridge_region: LongbridgeRegion::China,
            longbridge_has_credentials: true,
        },
        translation: TranslationSettings {
            model_directory: Some(PathBuf::from("custom_models")),
            selected_model_id: Some(SmolStr::new_static("qwen")),
            download_site: DownloadSite::ModelScope,
        },
    };
    full.network
        .upsert_proxy(SmolStr::new_static("corp-1_a.b"), proxy)
        .unwrap();
    full.network.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("corp-1_a.b"),
    };
    let full_json = serde_json::to_string_pretty(&full).unwrap();
    assert_eq!(serde_json::from_str::<AppConfig>(&full_json).unwrap(), full);
}

#[test]
fn network_settings_validation_and_mutations() {
    let mut net: NetworkSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(net, NetworkSettings::default());
    assert!(!format!("{net:?}").is_empty());
    assert!(net.validate().is_ok());

    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static(""), sample_proxy()),
        Err(ConfigError::InvalidProxyName { .. })
    ));
    assert!(matches!(
        net.upsert_proxy(SmolStr::new("a".repeat(65)), sample_proxy()),
        Err(ConfigError::InvalidProxyName { .. })
    ));
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("bad:name"), sample_proxy()),
        Err(ConfigError::InvalidProxyName { .. })
    ));

    let mut empty_host = sample_proxy();
    empty_host.host = SmolStr::new_static("   ");
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("p1"), empty_host),
        Err(ConfigError::EmptyProxyHost { .. })
    ));

    let mut zero_port = sample_proxy();
    zero_port.port = 0;
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("p1"), zero_port),
        Err(ConfigError::ZeroProxyPort { .. })
    ));

    net.upsert_proxy(SmolStr::new_static("corp-1_a.b"), sample_proxy())
        .unwrap();
    net.upsert_proxy(SmolStr::new_static("backup"), sample_proxy())
        .unwrap();
    net.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("corp-1_a.b"),
    };
    net.route_overrides.insert(
        SmolStr::new_static("binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("backup"),
        },
    );
    net.route_overrides
        .insert(SmolStr::new_static("okx"), ProxyRoute::System);
    assert!(net.validate().is_ok());

    assert_eq!(
        net.route_for("binance"),
        &ProxyRoute::Named {
            name: SmolStr::new_static("backup"),
        }
    );
    assert_eq!(
        net.route_for("unknown-venue"),
        &ProxyRoute::Named {
            name: SmolStr::new_static("corp-1_a.b"),
        }
    );

    assert!(matches!(
        net.remove_proxy("corp-1_a.b"),
        Err(ConfigError::ProxyInUse { reference, .. }) if reference == "default_route"
    ));
    assert!(matches!(
        net.remove_proxy("backup"),
        Err(ConfigError::ProxyInUse { reference, .. }) if reference == "binance"
    ));

    net.route_overrides.remove("binance");
    let removed = net.remove_proxy("backup").unwrap();
    assert_eq!(removed, sample_proxy());
    assert!(matches!(
        net.remove_proxy("backup"),
        Err(ConfigError::UnknownProxy { .. })
    ));

    let mut diff_proxies = clone_value(&net);
    diff_proxies.proxies.clear();
    assert_ne!(net, diff_proxies);
    let mut diff_default = clone_value(&net);
    diff_default.default_route = ProxyRoute::Direct;
    assert_ne!(net, diff_default);
    let mut diff_overrides = clone_value(&net);
    diff_overrides.route_overrides.clear();
    assert_ne!(net, diff_overrides);

    let mut invalid_entry = NetworkSettings::default();
    let mut broken = sample_proxy();
    broken.port = 0;
    invalid_entry
        .proxies
        .insert(SmolStr::new_static("p"), broken);
    assert!(matches!(
        invalid_entry.validate(),
        Err(ConfigError::ZeroProxyPort { .. })
    ));

    let invalid_default = NetworkSettings {
        default_route: ProxyRoute::Named {
            name: SmolStr::new_static("ghost"),
        },
        ..NetworkSettings::default()
    };
    assert!(matches!(
        invalid_default.validate(),
        Err(ConfigError::UnknownProxy { .. })
    ));

    let mut invalid_override = NetworkSettings::default();
    invalid_override.route_overrides.insert(
        SmolStr::new_static("binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("ghost"),
        },
    );
    assert!(matches!(
        invalid_override.validate(),
        Err(ConfigError::UnknownProxy { .. })
    ));
}

#[test]
fn secret_keys_and_in_memory_store() {
    let oauth = SecretKey::KytrixOAuth;
    let proxy = SecretKey::ProxyPassword(SmolStr::new_static("corp"));
    let proxy_other = SecretKey::ProxyPassword(SmolStr::new_static("home"));
    let venue = SecretKey::VenueCredential {
        venue: SmolStr::new_static("longbridge"),
        slot: SmolStr::new_static("app_secret"),
    };
    let venue_diff_venue = SecretKey::VenueCredential {
        venue: SmolStr::new_static("okx"),
        slot: SmolStr::new_static("app_secret"),
    };
    let venue_diff_slot = SecretKey::VenueCredential {
        venue: SmolStr::new_static("longbridge"),
        slot: SmolStr::new_static("token"),
    };

    assert_eq!(oauth.storage_key(), "oauth");
    assert_eq!(proxy.storage_key(), "proxy:corp");
    assert_eq!(venue.storage_key(), "venue:longbridge:app_secret");
    assert_eq!(clone_value(&venue), venue);
    assert_ne!(oauth, proxy);
    assert_ne!(proxy, proxy_other);
    assert_ne!(venue, venue_diff_venue);
    assert_ne!(venue, venue_diff_slot);
    assert!(!format!("{oauth:?}{proxy:?}{venue:?}").is_empty());

    let mut keys = AHashSet::new();
    keys.insert(oauth.clone());
    keys.insert(proxy.clone());
    keys.insert(venue.clone());
    assert_eq!(keys.len(), 3);

    let rt = test_runtime();
    rt.block_on(async {
        let store = InMemorySecretStore::new();
        assert_eq!(store.get(&oauth).await.unwrap(), None);
        store
            .set(&oauth, Zeroizing::new("secret-token-value".to_owned()))
            .await
            .unwrap();
        let debug_text = format!("{store:?}");
        assert!(debug_text.contains("count: 1"));
        assert!(!debug_text.contains("secret-token-value"));
        assert_eq!(
            store
                .get(&oauth)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("secret-token-value")
        );

        let exact_limit = Zeroizing::new("a".repeat(MAX_SECRET_BYTES));
        store.set(&proxy, exact_limit).await.unwrap();
        assert_eq!(
            store.get(&proxy).await.unwrap().unwrap().len(),
            MAX_SECRET_BYTES
        );

        let oversized = Zeroizing::new("a".repeat(MAX_SECRET_BYTES + 1));
        assert!(matches!(
            store.set(&venue, oversized).await,
            Err(SecretError::TooLarge {
                actual,
                limit: MAX_SECRET_BYTES
            }) if actual == MAX_SECRET_BYTES + 1
        ));

        store.delete(&oauth).await.unwrap();
        assert_eq!(store.get(&oauth).await.unwrap(), None);
        store.delete(&oauth).await.unwrap();
    });
}

#[test]
fn keyring_secret_store_mock_and_error_mapping() {
    assert!(matches!(
        map_keyring_error(keyring::Error::NoStorageAccess(Box::new(io::Error::other(
            "locked"
        )))),
        SecretError::Unavailable { .. }
    ));
    assert!(matches!(
        map_keyring_error(keyring::Error::NoDefaultStore),
        SecretError::Unavailable { .. }
    ));
    assert!(matches!(
        map_keyring_error(keyring::Error::Invalid("k".to_owned(), "v".to_owned())),
        SecretError::Io { .. }
    ));

    assert_eq!(
        map_get_result(Ok("pw".to_owned()))
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("pw")
    );
    assert_eq!(map_get_result(Err(keyring::Error::NoEntry)).unwrap(), None);
    assert!(matches!(
        map_get_result(Err(keyring::Error::NoDefaultStore)),
        Err(SecretError::Unavailable { .. })
    ));

    assert!(map_delete_result(Ok(())).is_ok());
    assert!(map_delete_result(Err(keyring::Error::NoEntry)).is_ok());
    assert!(matches!(
        map_delete_result(Err(keyring::Error::NoDefaultStore)),
        Err(SecretError::Unavailable { .. })
    ));

    let rt = test_runtime();
    let handle = rt.handle().clone();
    let backend = Arc::new(MockKeyringBackend::new());
    let store = KeyringSecretStore::with_backend(handle, Arc::clone(&backend), "test.service");
    assert_eq!(store.service(), "test.service");
    assert!(format!("{store:?}").contains("test.service"));

    rt.block_on(async {
        let key = SecretKey::ProxyPassword(SmolStr::new_static("corp"));
        assert_eq!(store.get(&key).await.unwrap(), None);
        store
            .set(&key, Zeroizing::new("pw123".to_owned()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("pw123")
        );

        let oversized = Zeroizing::new("x".repeat(MAX_SECRET_BYTES + 1));
        assert!(matches!(
            store.set(&key, oversized).await,
            Err(SecretError::TooLarge { .. })
        ));

        store.delete(&key).await.unwrap();
        assert_eq!(store.get(&key).await.unwrap(), None);

        backend.set_error(Some(|| SecretError::Io {
            reason: SmolStr::new_static("io fail"),
        }));
        assert!(matches!(store.get(&key).await, Err(SecretError::Io { .. })));
        assert!(matches!(
            store.set(&key, Zeroizing::new("a".to_owned())).await,
            Err(SecretError::Io { .. })
        ));
        assert!(matches!(
            store.delete(&key).await,
            Err(SecretError::Io { .. })
        ));
        backend.set_error(None);

        backend.set_panic(true);
        assert!(matches!(store.get(&key).await, Err(SecretError::Join(_))));
        assert!(matches!(
            store.set(&key, Zeroizing::new("a".to_owned())).await,
            Err(SecretError::Join(_))
        ));
        assert!(matches!(
            store.delete(&key).await,
            Err(SecretError::Join(_))
        ));
        backend.set_panic(false);
    });
}

#[test]
fn os_keyring_backend_real_roundtrip_and_errors() {
    let os_backend = OsKeyringBackend;
    let copied = clone_value(&os_backend);
    assert!(!format!("{copied:?}").is_empty());

    let rt = test_runtime();
    let default_store = KeyringSecretStore::new(rt.handle().clone());
    assert_eq!(default_store.service(), DEFAULT_KEYRING_SERVICE);

    let seq = KEYRING_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let service = format_smolstr!("xyz.kytrix.config.test.{}.{seq}", std::process::id());
    let key = SecretKey::VenueCredential {
        venue: SmolStr::new_static("binance"),
        slot: SmolStr::new_static("secret"),
    };
    let bad_utf16_account = SmolStr::new_static("bad-utf16");
    let _cleanup = KeyringCleanupGuard {
        service: service.clone(),
        accounts: vec![key.storage_key(), bad_utf16_account.clone()],
    };

    let store = KeyringSecretStore::with_service(rt.handle().clone(), service.clone());
    rt.block_on(async {
        assert_eq!(store.get(&key).await.unwrap(), None);
        store.delete(&key).await.unwrap();
        store
            .set(&key, Zeroizing::new("os-secret-value".to_owned()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("os-secret-value")
        );
        store.delete(&key).await.unwrap();
        assert_eq!(store.get(&key).await.unwrap(), None);
    });

    let too_long_account = "a".repeat(600);
    assert!(matches!(
        os_backend.get(service.as_str(), &too_long_account),
        Err(SecretError::Io { .. })
    ));
    assert!(matches!(
        os_backend.set(
            service.as_str(),
            &too_long_account,
            Zeroizing::new("pw".to_owned())
        ),
        Err(SecretError::Io { .. })
    ));
    assert!(matches!(
        os_backend.delete(service.as_str(), &too_long_account),
        Err(SecretError::Io { .. })
    ));

    let too_long_windows_secret = Zeroizing::new("s".repeat(2000));
    assert!(matches!(
        os_backend.set(service.as_str(), "oversize", too_long_windows_secret),
        Err(SecretError::Io { .. })
    ));

    let raw_entry = keyring::Entry::new(service.as_str(), bad_utf16_account.as_str()).unwrap();
    raw_entry.set_secret(&[0xff]).unwrap();
    assert!(matches!(
        os_backend.get(service.as_str(), bad_utf16_account.as_str()),
        Err(SecretError::Io { .. })
    ));
}

#[test]
fn storage_save_atomic_and_load_or_recover() {
    let dir = TempDir::new().unwrap();

    assert_eq!(parent_dir(Path::new("sub/config.json")), Path::new("sub"));
    assert_eq!(parent_dir(Path::new("config.json")), Path::new("."));
    assert_eq!(parent_dir(Path::new("")), Path::new("."));

    let info_a = RecoveryInfo {
        backup_path: PathBuf::from("a.bak"),
        reason: SmolStr::new_static("eof"),
    };
    assert_eq!(clone_value(&info_a), info_a);
    assert!(!format!("{info_a:?}").is_empty());
    let mut info_b = clone_value(&info_a);
    info_b.backup_path = PathBuf::from("b.bak");
    assert_ne!(info_a, info_b);
    let mut info_c = clone_value(&info_a);
    info_c.reason = SmolStr::new_static("syntax");
    assert_ne!(info_a, info_c);

    let missing_path = dir.path().join("nested").join("config.json");
    let (loaded, recovery) = load_or_recover::<AppConfig>(&missing_path).unwrap();
    assert_eq!(loaded, AppConfig::default());
    assert!(recovery.is_none());
    assert!(!missing_path.exists());

    let custom = AppConfig {
        appearance: Appearance::Light,
        ..AppConfig::default()
    };
    save_atomic(&missing_path, &custom).unwrap();
    let raw = fs::read_to_string(&missing_path).unwrap();
    assert!(raw.ends_with('\n'));

    let (reloaded, recovery) = load_or_recover::<AppConfig>(&missing_path).unwrap();
    assert_eq!(reloaded, custom);
    assert!(recovery.is_none());

    let toggle_path = dir.path().join("toggle.json");
    save_atomic(&toggle_path, &ToggleSerialize { fail: false }).unwrap();
    assert!(matches!(
        save_atomic(&toggle_path, &ToggleSerialize { fail: true }),
        Err(ConfigError::Json(_))
    ));

    let blocker = dir.path().join("blocker");
    fs::write(&blocker, b"file").unwrap();
    assert!(matches!(
        save_atomic(&blocker.join("child.json"), &custom),
        Err(ConfigError::Io { .. })
    ));

    let dir_target = dir.path().join("existing_dir");
    fs::create_dir(&dir_target).unwrap();
    assert!(matches!(
        save_atomic(&dir_target, &custom),
        Err(ConfigError::Io { .. })
    ));
    assert!(matches!(
        load_or_recover::<AppConfig>(&dir_target),
        Err(ConfigError::Io { .. })
    ));

    let corrupt_path = dir.path().join("corrupt.json");
    fs::write(&corrupt_path, b"{not valid json").unwrap();
    let (recovered, info1) = load_or_recover::<AppConfig>(&corrupt_path).unwrap();
    assert_eq!(recovered, AppConfig::default());
    let info1 = info1.unwrap();
    assert!(
        info1
            .backup_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("corrupt.json.corrupt-1.bak")
    );
    assert_eq!(fs::read(&info1.backup_path).unwrap(), b"{not valid json");
    assert_eq!(
        load_or_recover::<AppConfig>(&corrupt_path).unwrap().0,
        AppConfig::default()
    );

    fs::write(&corrupt_path, b"second corruption").unwrap();
    let (_, info2) = load_or_recover::<AppConfig>(&corrupt_path).unwrap();
    let info2 = info2.unwrap();
    assert!(
        info2
            .backup_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("corrupt.json.corrupt-2.bak")
    );
    assert_eq!(fs::read(&info2.backup_path).unwrap(), b"second corruption");

    assert!(matches!(
        allocate_backup_path(&corrupt_path, 2),
        Err(ConfigError::Io { .. })
    ));
    assert!(matches!(
        recover_corrupt_bytes(
            &corrupt_path,
            SmolStr::new_static("exhausted"),
            b"{}".to_vec(),
            2
        ),
        Err(ConfigError::Io { .. })
    ));

    let nonexistent = dir.path().join("never_existed.json");
    assert!(matches!(
        recover_corrupt_bytes(
            &nonexistent,
            SmolStr::new_static("missing"),
            b"{}".to_vec(),
            4
        ),
        Err(ConfigError::Io { .. })
    ));
}

#[test]
fn debounced_json_store_coalesce_flush_shutdown_and_errors() {
    ensure_test_logger();
    let rt = test_runtime();
    let handle: Handle = rt.handle().clone();

    rt.block_on(async {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state.json");
        let initial = AppConfig::default();
        let store = DebouncedJsonStore::new(
            path.clone(),
            initial.clone(),
            Duration::from_millis(30),
            &handle,
        );
        assert_eq!(store.path(), path.as_path());
        assert_eq!(*store.current(), initial);
        assert!(format!("{store:?}").contains("DebouncedJsonStore"));

        store.flush().await.unwrap();
        assert!(!path.exists());

        let mut modified = initial.clone();
        modified.appearance = Appearance::Light;
        store.schedule(modified.clone()).unwrap();
        store.schedule(initial.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!path.exists());

        let mut step1 = initial.clone();
        step1.appearance = Appearance::Light;
        let mut step2 = initial.clone();
        step2.appearance = Appearance::System;
        step2.locale = Locale::ZhCn;
        store.schedule(step1).unwrap();
        store.schedule(step2.clone()).unwrap();
        assert_eq!(*store.current(), step2);
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert_eq!(load_or_recover::<AppConfig>(&path).unwrap().0, step2);

        let mut step3 = step2.clone();
        step3.avatar = Some("flushed".to_owned());
        store.schedule(step3.clone()).unwrap();
        store.flush().await.unwrap();
        assert_eq!(load_or_recover::<AppConfig>(&path).unwrap().0, step3);

        let mut step4 = step3.clone();
        step4.avatar = Some("final-shutdown".to_owned());
        store.schedule(step4.clone()).unwrap();
        store.shutdown().await.unwrap();
        assert_eq!(load_or_recover::<AppConfig>(&path).unwrap().0, step4);

        assert!(matches!(store.shutdown().await, Err(ConfigError::Closed)));
        assert!(matches!(
            store.schedule(initial.clone()),
            Err(ConfigError::Closed)
        ));
        assert!(matches!(store.flush().await, Err(ConfigError::Closed)));

        let bad_dir = dir.path().join("unwritable_dir");
        fs::create_dir(&bad_dir).unwrap();
        let failing_store = DebouncedJsonStore::new(
            bad_dir.clone(),
            initial.clone(),
            Duration::from_millis(20),
            &handle,
        );
        let mut bad_next = initial.clone();
        bad_next.appearance = Appearance::Light;
        failing_store.schedule(bad_next.clone()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        failing_store.schedule(bad_next).unwrap();
        assert!(matches!(
            failing_store.flush().await,
            Err(ConfigError::Io { .. })
        ));
        failing_store.shutdown().await.unwrap();

        let drop_path = dir.path().join("drop_flush.json");
        let drop_store = DebouncedJsonStore::new(
            drop_path.clone(),
            initial.clone(),
            Duration::from_secs(60),
            &handle,
        );
        let mut drop_next = initial;
        drop_next.avatar = Some("saved-on-drop".to_owned());
        drop_store.schedule(drop_next.clone()).unwrap();
        drop(drop_store);
        for _ in 0..50 {
            if drop_path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            load_or_recover::<AppConfig>(&drop_path).unwrap().0,
            drop_next
        );
    });
}

#[test]
fn config_hub_lifecycle_atomicity_and_subscriptions() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("hub").join("config.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());

    let (hub, recovery) = ConfigHub::open_at(path.clone(), Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_none());
    assert_eq!(hub.path(), path.as_path());
    assert!(Arc::ptr_eq(hub.secrets(), &secrets));
    assert!(format!("{hub:?}").contains("ConfigHub"));
    assert_eq!(*hub.current(), AppConfig::default());

    let mut cfg_rx = hub.subscribe_config();
    let mut net_rx = hub.subscribe_network();
    let mut venues_rx = hub.subscribe_venues();

    let init_net: NetworkSnapshot = clone_value(&**net_rx.borrow());
    assert_eq!(init_net.generation, 1);
    assert!(!format!("{init_net:?}").is_empty());
    let mut net_diff_gen = clone_value(&init_net);
    net_diff_gen.generation = 2;
    assert_ne!(init_net, net_diff_gen);
    let mut net_diff_settings = clone_value(&init_net);
    net_diff_settings.settings.default_route = ProxyRoute::System;
    assert_ne!(init_net, net_diff_settings);

    let init_venues: VenuesSnapshot = clone_value(&**venues_rx.borrow());
    assert_eq!(init_venues.generation, 1);
    assert!(!format!("{init_venues:?}").is_empty());
    let mut venues_diff_gen = clone_value(&init_venues);
    venues_diff_gen.generation = 2;
    assert_ne!(init_venues, venues_diff_gen);
    let mut venues_diff_settings = clone_value(&init_venues);
    venues_diff_settings.settings.longbridge_has_credentials = true;
    assert_ne!(init_venues, venues_diff_settings);

    let updated = hub
        .update(|cfg| {
            cfg.appearance = Appearance::Light;
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .unwrap();
    assert_eq!(updated.appearance, Appearance::Light);
    assert!(cfg_rx.has_changed().unwrap());
    assert_eq!(cfg_rx.borrow_and_update().appearance, Appearance::Light);
    assert!(!net_rx.has_changed().unwrap());
    assert!(!venues_rx.has_changed().unwrap());

    hub.update(|cfg| {
        cfg.network
            .upsert_proxy(SmolStr::new_static("corp"), sample_proxy())?;
        cfg.network.default_route = ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        };
        Ok(())
    })
    .unwrap();
    assert!(net_rx.has_changed().unwrap());
    let net_snap = net_rx.borrow_and_update().clone();
    assert_eq!(net_snap.generation, 2);
    assert_eq!(
        net_snap.settings.default_route,
        ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        }
    );
    assert!(!venues_rx.has_changed().unwrap());

    hub.update(|cfg| {
        cfg.venues.okx_region = OkxRegion::Europe;
        cfg.venues.longbridge_has_credentials = true;
        Ok(())
    })
    .unwrap();
    assert!(!net_rx.has_changed().unwrap());
    assert!(venues_rx.has_changed().unwrap());
    let venues_snap = venues_rx.borrow_and_update().clone();
    assert_eq!(venues_snap.generation, 2);
    assert_eq!(venues_snap.settings.okx_region, OkxRegion::Europe);
    assert!(venues_snap.settings.longbridge_has_credentials);

    let bumped = hub.bump_venue_credentials();
    assert_eq!(bumped, 3);
    assert!(venues_rx.has_changed().unwrap());
    assert_eq!(venues_rx.borrow_and_update().generation, 3);

    let before_err = hub.current();
    assert!(matches!(
        hub.update(|cfg| {
            cfg.appearance = Appearance::System;
            Err(ConfigError::InvalidTimeZone { offset: 99 })
        }),
        Err(ConfigError::InvalidTimeZone { offset: 99 })
    ));
    assert_eq!(hub.current(), before_err);

    assert!(matches!(
        hub.update(|cfg| {
            cfg.network.default_route = ProxyRoute::Named {
                name: SmolStr::new_static("nonexistent"),
            };
            Ok(())
        }),
        Err(ConfigError::UnknownProxy { .. })
    ));
    assert_eq!(hub.current(), before_err);
    assert!(!net_rx.has_changed().unwrap());

    let (reopened, recovery) = ConfigHub::open_at(path.clone(), Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_none());
    assert_eq!(*reopened.current(), *before_err);

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        hub.update(|cfg| {
            cfg.appearance = Appearance::System;
            Ok(())
        }),
        Err(ConfigError::Io { .. })
    ));
    assert_eq!(hub.current(), before_err);

    assert!(matches!(
        ConfigHub::open_at(path.clone(), Arc::clone(&secrets)),
        Err(ConfigError::Io { .. })
    ));

    let invalid_net_path = dir.path().join("invalid_net.json");
    let mut bad_cfg = AppConfig::default();
    bad_cfg.network.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("missing"),
    };
    save_atomic(&invalid_net_path, &bad_cfg).unwrap();
    assert!(matches!(
        ConfigHub::open_at(invalid_net_path, Arc::clone(&secrets)),
        Err(ConfigError::UnknownProxy { .. })
    ));

    let corrupt_hub_path = dir.path().join("corrupt_hub.json");
    fs::write(&corrupt_hub_path, b"not-json").unwrap();
    let (recovered_hub, recovery) = ConfigHub::open_at(corrupt_hub_path, secrets).unwrap();
    assert!(recovery.is_some());
    assert_eq!(*recovered_hub.current(), AppConfig::default());
}

#[test]
fn visual_theme_config_enums_roundtrip() {
    use crate::{GlassRestraint, MarketColorScheme, UiDensity};

    let schemes = [MarketColorScheme::International, MarketColorScheme::Asia];
    for s in schemes {
        assert_eq!(clone_value(&s), s);
        assert!(!format!("{s:?}").is_empty());
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<MarketColorScheme>(&json).unwrap(), s);
    }
    assert_eq!(
        MarketColorScheme::default(),
        MarketColorScheme::International
    );
    assert!(serde_json::from_str::<MarketColorScheme>("\"bad\"").is_err());

    let densities = [
        UiDensity::Compact,
        UiDensity::Balanced,
        UiDensity::Comfortable,
    ];
    for d in densities {
        assert_eq!(clone_value(&d), d);
        assert!(!format!("{d:?}").is_empty());
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(serde_json::from_str::<UiDensity>(&json).unwrap(), d);
    }
    assert_eq!(UiDensity::default(), UiDensity::Balanced);
    assert!(serde_json::from_str::<UiDensity>("\"bad\"").is_err());

    let restraints = [
        GlassRestraint::Subtle,
        GlassRestraint::Standard,
        GlassRestraint::Crisp,
    ];
    for r in restraints {
        assert_eq!(clone_value(&r), r);
        assert!(!format!("{r:?}").is_empty());
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<GlassRestraint>(&json).unwrap(), r);
    }
    assert_eq!(GlassRestraint::default(), GlassRestraint::Standard);
    assert!(serde_json::from_str::<GlassRestraint>("\"bad\"").is_err());

    let cfg = AppConfig {
        market_color_scheme: MarketColorScheme::Asia,
        density: UiDensity::Compact,
        glass_restraint: GlassRestraint::Crisp,
        reduce_motion: true,
        ..AppConfig::default()
    };
    let raw = serde_json::to_string(&cfg).unwrap();
    let parsed: AppConfig = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed, cfg);
}
