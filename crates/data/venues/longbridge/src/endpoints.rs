use std::time::Duration;

use config::LongbridgeRegion;
use market_model::{CapabilityId, LONGBRIDGE_US, MarketError, VenueId, VenueRoute};
use smol_str::{SmolStr, format_smolstr};
use transport::{RouteKey, TransportError};
use url::Url;

const GLOBAL_HTTP_ORIGIN: &str = "https://openapi.longbridge.com";
const GLOBAL_WS_ORIGIN: &str = "wss://openapi-quote.longbridge.com/v2";
const CHINA_HTTP_ORIGIN: &str = "https://openapi.longbridge.cn";
const CHINA_WS_ORIGIN: &str = "wss://openapi-quote.longbridge.cn/v2";
const NASDAQ_LISTED_URL: &str = "https://www.nasdaqtrader.com/dynamic/SymDir/nasdaqlisted.txt";
const OTHER_LISTED_URL: &str = "https://www.nasdaqtrader.com/dynamic/SymDir/otherlisted.txt";

const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const DEFAULT_LIVENESS_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LongbridgeEndpoints {
    pub http_origin: SmolStr,
    pub ws_origin: SmolStr,
    pub nasdaq_listed_url: SmolStr,
    pub other_listed_url: SmolStr,
    pub heartbeat_interval: Duration,
    pub liveness_timeout: Duration,
    pub rpc_timeout: Duration,
}

impl LongbridgeEndpoints {
    pub fn for_region(region: LongbridgeRegion) -> Self {
        let (http_origin, ws_origin) = match region {
            LongbridgeRegion::Global => (GLOBAL_HTTP_ORIGIN, GLOBAL_WS_ORIGIN),
            LongbridgeRegion::China => (CHINA_HTTP_ORIGIN, CHINA_WS_ORIGIN),
        };
        Self {
            http_origin: SmolStr::new_static(http_origin),
            ws_origin: SmolStr::new_static(ws_origin),
            nasdaq_listed_url: SmolStr::new_static(NASDAQ_LISTED_URL),
            other_listed_url: SmolStr::new_static(OTHER_LISTED_URL),
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            liveness_timeout: DEFAULT_LIVENESS_TIMEOUT,
            rpc_timeout: DEFAULT_RPC_TIMEOUT,
        }
    }

    pub fn socket_token_url(&self) -> Result<Url, MarketError> {
        let base = self.http_origin.trim_end_matches('/');
        let raw = format_smolstr!("{base}/v1/socket/token");
        Url::parse(raw.as_str()).map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("invalid longbridge http origin"),
        })
    }

    pub fn quote_ws_url(&self) -> Result<Url, MarketError> {
        let mut url =
            Url::parse(self.ws_origin.as_str()).map_err(|_| MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid longbridge websocket origin"),
            })?;
        url.query_pairs_mut()
            .append_pair("version", "1")
            .append_pair("codec", "1")
            .append_pair("platform", "9");
        Ok(url)
    }
}

pub(crate) fn longbridge_route_key() -> RouteKey {
    RouteKey::new_static("venue:longbridge")
}

pub(crate) fn symdir_route_key() -> RouteKey {
    RouteKey::new_static("venue:longbridge:symdir")
}

pub(crate) fn validate_us_route(
    route: &VenueRoute,
    capability: CapabilityId,
) -> Result<(), MarketError> {
    if route.venue == VenueId::Longbridge && route.scope.as_str() == LONGBRIDGE_US {
        Ok(())
    } else {
        Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability,
        })
    }
}

pub(crate) fn normalize_us_symbol(raw: &str) -> Result<SmolStr, MarketError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("empty symbol"),
        });
    }
    let upper = trimmed.to_ascii_uppercase();
    let base = upper.strip_suffix(".US").unwrap_or(upper.as_str());
    let normalized = normalize_ticker_code(base).ok_or(MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid US equity symbol"),
    })?;
    Ok(format_smolstr!("{normalized}.US"))
}

pub(crate) fn normalize_ticker_code(raw: &str) -> Option<SmolStr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_dot = true;
    for b in trimmed.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push((b as char).to_ascii_uppercase());
            prev_dot = false;
        } else if (b == b'.' || b == b'-') && !prev_dot {
            out.push('.');
            prev_dot = true;
        } else {
            return None;
        }
    }
    if prev_dot {
        return None;
    }
    Some(SmolStr::new(out))
}

pub(crate) fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        MarketError::Network {
            reason: SmolStr::new(err.to_string()),
            retryable: true,
        }
    }
}
