use ahash::AHashMap;
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::TimeFrame,
    venue::{BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, VenueId, VenueRoute},
};
use market_runtime::adapter::VenueContext;
use parking_lot::RwLock;
use smol_str::{SmolStr, format_smolstr};
use transport::proxy::router::RouteKey;
use url::Url;

pub(crate) const BINANCE_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:binance");
pub(crate) const DEFAULT_SPOT_HTTP: &str = "https://api.binance.com";
pub(crate) const DEFAULT_PERP_HTTP: &str = "https://fapi.binance.com";
pub(crate) const DEFAULT_SPOT_WS: &str = "wss://stream.binance.com:9443";
pub(crate) const DEFAULT_PERP_WS: &str = "wss://fstream.binance.com";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BinanceEndpoints {
    pub spot_http: SmolStr,
    pub perp_http: SmolStr,
    pub spot_ws: SmolStr,
    pub perp_ws: SmolStr,
}

impl Default for BinanceEndpoints {
    fn default() -> Self {
        Self {
            spot_http: SmolStr::new_static(DEFAULT_SPOT_HTTP),
            perp_http: SmolStr::new_static(DEFAULT_PERP_HTTP),
            spot_ws: SmolStr::new_static(DEFAULT_SPOT_WS),
            perp_ws: SmolStr::new_static(DEFAULT_PERP_WS),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum BinanceScope {
    Spot,
    UsdMPerp,
}

impl BinanceScope {
    pub(crate) fn from_route(route: &VenueRoute) -> Result<Self, MarketError> {
        if route.venue != VenueId::Binance {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("route venue is not binance"),
            });
        }
        match route.scope.as_str() {
            BINANCE_SPOT => Ok(Self::Spot),
            BINANCE_USD_M_PERP => Ok(Self::UsdMPerp),
            other => Err(MarketError::InvalidRequest {
                reason: format_smolstr!("unsupported binance scope: {other}"),
            }),
        }
    }

    pub(crate) fn require_perp(
        route: &VenueRoute,
        capability: CapabilityId,
    ) -> Result<(), MarketError> {
        match Self::from_route(route)? {
            Self::UsdMPerp => Ok(()),
            Self::Spot => Err(MarketError::UnsupportedCapability {
                route: route.clone(),
                capability,
            }),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum WsChannelKind {
    Market,
    Depth,
}

pub(crate) fn resolve_http_origin(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    scope: BinanceScope,
) -> SmolStr {
    match (endpoints, scope) {
        (Some(ep), BinanceScope::Spot) => ep.spot_http.clone(),
        (Some(ep), BinanceScope::UsdMPerp) => ep.perp_http.clone(),
        (None, BinanceScope::Spot) => SmolStr::new_static(
            ctx.venues_config
                .borrow()
                .settings
                .binance_spot_http
                .as_str(),
        ),
        (None, BinanceScope::UsdMPerp) => SmolStr::new_static(DEFAULT_PERP_HTTP),
    }
}

pub(crate) fn resolve_ws_endpoint(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    scope: BinanceScope,
    channel: WsChannelKind,
) -> Result<(SmolStr, SmolStr), MarketError> {
    let origin = match (endpoints, scope) {
        (Some(ep), BinanceScope::Spot) => ep.spot_ws.clone(),
        (Some(ep), BinanceScope::UsdMPerp) => ep.perp_ws.clone(),
        (None, BinanceScope::Spot) => {
            SmolStr::new_static(ctx.venues_config.borrow().settings.binance_spot_ws.as_str())
        }
        (None, BinanceScope::UsdMPerp) => SmolStr::new_static(DEFAULT_PERP_WS),
    };
    let (pool_scope, path) = match (scope, channel) {
        (BinanceScope::Spot, _) => (SmolStr::new_static("spot"), "/ws"),
        (BinanceScope::UsdMPerp, WsChannelKind::Market) => {
            (SmolStr::new_static("usd-m-perp:market"), "/market/stream")
        }
        (BinanceScope::UsdMPerp, WsChannelKind::Depth) => {
            (SmolStr::new_static("usd-m-perp:public"), "/public/stream")
        }
    };
    let url = url_with_path(origin.as_str(), path)?;
    Ok((pool_scope, SmolStr::new(url.as_str())))
}

pub(crate) fn url_with_path(origin: &str, path: &str) -> Result<Url, MarketError> {
    let mut url = Url::parse(origin).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid binance endpoint url"),
    })?;
    url.set_path(path);
    Ok(url)
}

pub(crate) fn supported_timeframes(scope: BinanceScope) -> Vec<TimeFrame> {
    const COMMON: [TimeFrame; 15] = [
        TimeFrame::Minute1,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute15,
        TimeFrame::Minute30,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour4,
        TimeFrame::Hour6,
        TimeFrame::Hour8,
        TimeFrame::Hour12,
        TimeFrame::Day1,
        TimeFrame::Day3,
        TimeFrame::Week1,
        TimeFrame::Month1,
    ];
    match scope {
        BinanceScope::Spot => {
            let mut list = Vec::with_capacity(COMMON.len() + 1);
            list.push(TimeFrame::Second1);
            list.extend_from_slice(&COMMON);
            list
        }
        BinanceScope::UsdMPerp => COMMON.to_vec(),
    }
}

pub(crate) fn binance_interval(
    scope: BinanceScope,
    timeframe: TimeFrame,
) -> Result<&'static str, MarketError> {
    match timeframe {
        TimeFrame::Second1 if scope == BinanceScope::Spot => Ok("1s"),
        TimeFrame::Minute1 => Ok("1m"),
        TimeFrame::Minute3 => Ok("3m"),
        TimeFrame::Minute5 => Ok("5m"),
        TimeFrame::Minute15 => Ok("15m"),
        TimeFrame::Minute30 => Ok("30m"),
        TimeFrame::Hour1 => Ok("1h"),
        TimeFrame::Hour2 => Ok("2h"),
        TimeFrame::Hour4 => Ok("4h"),
        TimeFrame::Hour6 => Ok("6h"),
        TimeFrame::Hour8 => Ok("8h"),
        TimeFrame::Hour12 => Ok("12h"),
        TimeFrame::Day1 => Ok("1d"),
        TimeFrame::Day3 => Ok("3d"),
        TimeFrame::Week1 => Ok("1w"),
        TimeFrame::Month1 => Ok("1M"),
        other => Err(MarketError::InvalidRequest {
            reason: format_smolstr!("unsupported binance timeframe: {}", other.label()),
        }),
    }
}

pub(crate) const fn order_book_max_depth(scope: BinanceScope) -> u16 {
    match scope {
        BinanceScope::Spot => 5000,
        BinanceScope::UsdMPerp => 1000,
    }
}

pub(crate) fn depth_request_limit(scope: BinanceScope, depth: u16) -> Result<u16, MarketError> {
    if depth == 0 {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("order book depth must be greater than zero"),
        });
    }
    match scope {
        BinanceScope::Spot => Ok(depth.min(5000)),
        BinanceScope::UsdMPerp => {
            const TIERS: [u16; 7] = [5, 10, 20, 50, 100, 500, 1000];
            Ok(TIERS
                .iter()
                .copied()
                .find(|&tier| tier >= depth)
                .unwrap_or(1000))
        }
    }
}

#[derive(Default)]
pub(crate) struct CatalogIndex {
    listing_to_native: AHashMap<ListingKey, SmolStr>,
    native_to_listing: AHashMap<(VenueRoute, SmolStr), ListingKey>,
}

impl CatalogIndex {
    pub(crate) fn insert(&mut self, listing: ListingKey, native_symbol: &str) {
        let upper = to_ascii_upper(native_symbol);
        self.listing_to_native
            .insert(listing.clone(), upper.clone());
        self.native_to_listing
            .insert((listing.route.clone(), upper), listing);
    }

    pub(crate) fn resolve_native(
        &self,
        route: &VenueRoute,
        native_symbol: &str,
    ) -> Option<ListingKey> {
        let upper = to_ascii_upper(native_symbol);
        self.native_to_listing.get(&(route.clone(), upper)).cloned()
    }
}

fn to_ascii_upper(raw: &str) -> SmolStr {
    raw.chars().map(|c| c.to_ascii_uppercase()).collect()
}

fn is_valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b':' | b'-' | b'#'))
}

fn concat_upper(base: &str, quote: &str) -> SmolStr {
    base.chars()
        .chain(quote.chars())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub(crate) fn normalize_cold_start_symbol(
    scope: BinanceScope,
    raw: &str,
) -> Result<SmolStr, MarketError> {
    let Some((base, rest)) = raw.split_once('/') else {
        return Err(MarketError::InvalidRequest {
            reason: format_smolstr!("invalid binance normalized symbol: {raw}"),
        });
    };
    match scope {
        BinanceScope::Spot => {
            if !is_valid_segment(base) || !is_valid_segment(rest) {
                return Err(MarketError::InvalidRequest {
                    reason: format_smolstr!("invalid binance spot symbol: {raw}"),
                });
            }
            Ok(concat_upper(base, rest))
        }
        BinanceScope::UsdMPerp => {
            let Some((quote, settle)) = rest.split_once(':') else {
                return Err(MarketError::InvalidRequest {
                    reason: format_smolstr!("invalid binance perp symbol: {raw}"),
                });
            };
            if !is_valid_segment(base) || !is_valid_segment(quote) || !is_valid_segment(settle) {
                return Err(MarketError::InvalidRequest {
                    reason: format_smolstr!("invalid binance perp symbol: {raw}"),
                });
            }
            Ok(concat_upper(base, quote))
        }
    }
}

pub(crate) fn resolve_listing(
    listing: &ListingKey,
    catalog: &RwLock<CatalogIndex>,
) -> Result<(BinanceScope, SmolStr), MarketError> {
    let scope = BinanceScope::from_route(&listing.route)?;
    if let Some(native) = catalog.read().listing_to_native.get(listing) {
        return Ok((scope, native.clone()));
    }
    let symbol = normalize_cold_start_symbol(scope, listing.symbol.as_str())?;
    Ok((scope, symbol))
}

pub(crate) fn lowercase_symbol(symbol: &str) -> SmolStr {
    symbol.chars().map(|c| c.to_ascii_lowercase()).collect()
}
