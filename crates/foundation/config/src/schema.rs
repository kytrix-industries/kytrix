use std::{collections::BTreeMap, path::PathBuf};

use i18n::Locale;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smol_str::SmolStr;
use time::UtcOffset;
use url::Url;

use crate::error::ConfigError;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Appearance {
    #[serde(rename = "light")]
    Light,
    #[default]
    #[serde(rename = "dark")]
    Dark,
    #[serde(rename = "system")]
    System,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MarketColorScheme {
    #[default]
    #[serde(rename = "international")]
    International,
    #[serde(rename = "asia")]
    Asia,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum UiDensity {
    #[serde(rename = "compact")]
    Compact,
    #[default]
    #[serde(rename = "balanced")]
    Balanced,
    #[serde(rename = "comfortable")]
    Comfortable,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum GlassRestraint {
    #[serde(rename = "subtle")]
    Subtle,
    #[default]
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "crisp")]
    Crisp,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DataTimeZone(i8);

impl DataTimeZone {
    pub const MIN_HOURS: i8 = -12;
    pub const MAX_HOURS: i8 = 14;
    pub const UTC: Self = Self(0);

    pub fn new(hours: i8) -> Result<Self, ConfigError> {
        if !(Self::MIN_HOURS..=Self::MAX_HOURS).contains(&hours) {
            return Err(ConfigError::InvalidTimeZone { offset: hours });
        }
        Ok(Self(hours))
    }

    pub const fn hours(self) -> i8 {
        self.0
    }

    pub fn utc_offset(self) -> UtcOffset {
        UtcOffset::from_hms(self.0, 0, 0).expect("validated data time zone offset")
    }
}

impl Serialize for DataTimeZone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i8(self.0)
    }
}

impl<'de> Deserialize<'de> for DataTimeZone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hours = i8::deserialize(deserializer)?;
        Self::new(hours).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AccountWalletKind {
    #[serde(rename = "ethereum")]
    Ethereum,
    #[serde(rename = "solana")]
    Solana,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AccountMeta {
    pub user_id: SmolStr,
    pub wallet_address: SmolStr,
    pub wallet_kind: AccountWalletKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ProxyProtocol {
    #[serde(rename = "http")]
    Http,
    #[serde(rename = "socks5")]
    Socks5,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NamedProxyConfig {
    pub protocol: ProxyProtocol,
    pub host: SmolStr,
    pub port: u16,
    #[serde(default)]
    pub username: Option<SmolStr>,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub resolve_dns_at_remote: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ProxyRoute {
    #[default]
    #[serde(rename = "direct")]
    Direct,
    #[serde(rename = "system")]
    System,
    #[serde(rename = "named")]
    Named { name: SmolStr },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSettings {
    pub proxies: BTreeMap<SmolStr, NamedProxyConfig>,
    pub default_route: ProxyRoute,
    pub route_overrides: BTreeMap<SmolStr, ProxyRoute>,
}

impl NetworkSettings {
    pub fn validate(&self) -> Result<(), ConfigError> {
        for (name, cfg) in &self.proxies {
            validate_proxy_entry(name, cfg)?;
        }
        self.validate_route(&self.default_route)?;
        for route in self.route_overrides.values() {
            self.validate_route(route)?;
        }
        Ok(())
    }

    pub fn upsert_proxy(
        &mut self,
        name: SmolStr,
        cfg: NamedProxyConfig,
    ) -> Result<(), ConfigError> {
        validate_proxy_entry(&name, &cfg)?;
        self.proxies.insert(name, cfg);
        Ok(())
    }

    pub fn remove_proxy(&mut self, name: &str) -> Result<NamedProxyConfig, ConfigError> {
        if matches!(&self.default_route, ProxyRoute::Named { name: target } if target == name) {
            return Err(ConfigError::ProxyInUse {
                name: SmolStr::new(name),
                reference: SmolStr::new_static("default_route"),
            });
        }
        for (route_key, route) in &self.route_overrides {
            if matches!(route, ProxyRoute::Named { name: target } if target == name) {
                return Err(ConfigError::ProxyInUse {
                    name: SmolStr::new(name),
                    reference: route_key.clone(),
                });
            }
        }
        self.proxies
            .remove(name)
            .ok_or_else(|| ConfigError::UnknownProxy {
                name: SmolStr::new(name),
            })
    }

    pub fn route_for(&self, key: &str) -> &ProxyRoute {
        self.route_overrides.get(key).unwrap_or(&self.default_route)
    }

    fn validate_route(&self, route: &ProxyRoute) -> Result<(), ConfigError> {
        if let ProxyRoute::Named { name } = route
            && !self.proxies.contains_key(name)
        {
            return Err(ConfigError::UnknownProxy { name: name.clone() });
        }
        Ok(())
    }
}

fn validate_proxy_entry(name: &str, cfg: &NamedProxyConfig) -> Result<(), ConfigError> {
    if !is_valid_proxy_name(name) {
        return Err(ConfigError::InvalidProxyName {
            name: SmolStr::new(name),
        });
    }
    if cfg.host.trim().is_empty() {
        return Err(ConfigError::EmptyProxyHost {
            name: SmolStr::new(name),
        });
    }
    if cfg.port == 0 {
        return Err(ConfigError::ZeroProxyPort {
            name: SmolStr::new(name),
        });
    }
    Ok(())
}

fn is_valid_proxy_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum BinanceSpotHttpOrigin {
    #[default]
    #[serde(rename = "https://api.binance.com")]
    Api,
    #[serde(rename = "https://api1.binance.com")]
    Api1,
    #[serde(rename = "https://api2.binance.com")]
    Api2,
    #[serde(rename = "https://api3.binance.com")]
    Api3,
    #[serde(rename = "https://api4.binance.com")]
    Api4,
}

impl BinanceSpotHttpOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Api => "https://api.binance.com",
            Self::Api1 => "https://api1.binance.com",
            Self::Api2 => "https://api2.binance.com",
            Self::Api3 => "https://api3.binance.com",
            Self::Api4 => "https://api4.binance.com",
        }
    }

    pub fn url(self) -> Url {
        Url::parse(self.as_str()).expect("static binance http origin is valid url")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum BinanceSpotWsOrigin {
    #[default]
    #[serde(rename = "wss://stream.binance.com:9443")]
    Port9443,
    #[serde(rename = "wss://stream.binance.com:443")]
    Port443,
}

impl BinanceSpotWsOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Port9443 => "wss://stream.binance.com:9443",
            Self::Port443 => "wss://stream.binance.com:443",
        }
    }

    pub fn url(self) -> Url {
        Url::parse(self.as_str()).expect("static binance ws origin is valid url")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum OkxRegion {
    #[default]
    #[serde(rename = "global")]
    Global,
    #[serde(rename = "us-au")]
    UnitedStatesAustralia,
    #[serde(rename = "eu")]
    Europe,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum LongbridgeRegion {
    #[default]
    #[serde(rename = "global")]
    Global,
    #[serde(rename = "china")]
    China,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VenueSettings {
    pub binance_spot_http: BinanceSpotHttpOrigin,
    pub binance_spot_ws: BinanceSpotWsOrigin,
    pub okx_region: OkxRegion,
    pub longbridge_region: LongbridgeRegion,
    pub longbridge_has_credentials: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum DownloadSite {
    #[default]
    #[serde(rename = "hugging_face")]
    HuggingFace,
    #[serde(rename = "model_scope")]
    ModelScope,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSettings {
    pub model_directory: Option<PathBuf>,
    pub selected_model_id: Option<SmolStr>,
    pub download_site: DownloadSite,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub appearance: Appearance,
    pub market_color_scheme: MarketColorScheme,
    pub density: UiDensity,
    pub glass_restraint: GlassRestraint,
    pub reduce_motion: bool,
    pub locale: Locale,
    pub data_time_zone: DataTimeZone,
    pub account: Option<AccountMeta>,
    pub avatar: Option<String>,
    pub network: NetworkSettings,
    pub venues: VenueSettings,
    pub translation: TranslationSettings,
}
