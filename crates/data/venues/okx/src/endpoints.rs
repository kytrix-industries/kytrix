use std::time::Duration;

use ahash::AHashMap;
use config::schema::OkxRegion;
use market_model::{
    error::MarketError,
    instrument::{ListingInfo, ListingKey},
    market::{Adjustment, StatisticsTimeFrame, TimeFrame},
    venue::{
        CapabilityId, CapabilitySet, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute, venue_descriptor,
    },
};
use market_runtime::ws_pool::HeartbeatSpec;
use parking_lot::RwLock;
use smol_str::{SmolStr, format_smolstr};
use transport::{proxy::router::RouteKey, ws::WsMessage};
use url::Url;

pub(crate) const OKX_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:okx");
pub(crate) const OKX_GLOBAL_HTTP: &str = "https://openapi.okx.com";
pub(crate) const OKX_GLOBAL_WS: &str = "wss://ws.okx.com";
pub(crate) const OKX_US_AU_HTTP: &str = "https://us.okx.com";
pub(crate) const OKX_US_AU_WS: &str = "wss://wsus.okx.com";
pub(crate) const OKX_EU_HTTP: &str = "https://eea.okx.com";
pub(crate) const OKX_EU_WS: &str = "wss://wseea.okx.com";
pub(crate) const OKX_WS_PUBLIC_PATH: &str = "/ws/v5/public";
pub(crate) const OKX_WS_BUSINESS_PATH: &str = "/ws/v5/business";
pub(crate) const OKX_ORDER_BOOK_MAX_DEPTH: u16 = 400;
pub(crate) const OKX_CANDLES_MAX_LIMIT: usize = 300;
pub(crate) const OKX_HISTORY_CANDLES_MAX_LIMIT: usize = 100;
pub(crate) const OKX_TRADES_MAX_LIMIT: usize = 500;
pub(crate) const OKX_RUBIK_MAX_LIMIT: usize = 100;
pub(crate) const OKX_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);

pub(crate) const OKX_TIMEFRAMES: &[TimeFrame] = &[
    TimeFrame::Minute1,
    TimeFrame::Minute3,
    TimeFrame::Minute5,
    TimeFrame::Minute15,
    TimeFrame::Minute30,
    TimeFrame::Hour1,
    TimeFrame::Hour2,
    TimeFrame::Hour4,
    TimeFrame::Hour6,
    TimeFrame::Hour12,
    TimeFrame::Day1,
    TimeFrame::Day2,
    TimeFrame::Day3,
    TimeFrame::Week1,
    TimeFrame::Month1,
    TimeFrame::Month3,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OkxEndpoints {
    pub http_origin: SmolStr,
    pub ws_origin: SmolStr,
}

impl OkxEndpoints {
    pub fn new(http_origin: impl Into<SmolStr>, ws_origin: impl Into<SmolStr>) -> Self {
        Self {
            http_origin: http_origin.into(),
            ws_origin: ws_origin.into(),
        }
    }

    pub const fn for_region(region: OkxRegion) -> Self {
        match region {
            OkxRegion::Global => Self {
                http_origin: SmolStr::new_static(OKX_GLOBAL_HTTP),
                ws_origin: SmolStr::new_static(OKX_GLOBAL_WS),
            },
            OkxRegion::UnitedStatesAustralia => Self {
                http_origin: SmolStr::new_static(OKX_US_AU_HTTP),
                ws_origin: SmolStr::new_static(OKX_US_AU_WS),
            },
            OkxRegion::Europe => Self {
                http_origin: SmolStr::new_static(OKX_EU_HTTP),
                ws_origin: SmolStr::new_static(OKX_EU_WS),
            },
        }
    }

    pub fn http_base_url(&self) -> Result<Url, MarketError> {
        Url::parse(self.http_origin.trim_end_matches('/')).map_err(|_| {
            MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid okx http url"),
            }
        })
    }

    pub fn http_url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, MarketError> {
        let base = self.http_base_url()?;
        Ok(build_http_url(&base, path, query))
    }

    pub fn ws_public_url(&self) -> SmolStr {
        format_smolstr!(
            "{}{OKX_WS_PUBLIC_PATH}",
            self.ws_origin.trim_end_matches('/')
        )
    }

    pub fn ws_business_url(&self) -> SmolStr {
        format_smolstr!(
            "{}{OKX_WS_BUSINESS_PATH}",
            self.ws_origin.trim_end_matches('/')
        )
    }
}

pub(crate) fn build_http_url(base: &Url, path: &str, query: &[(&str, &str)]) -> Url {
    let mut url = base.clone();
    url.set_path(path);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for &(key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    url
}

#[derive(Clone, Copy)]
pub(crate) enum OkxScope {
    Spot,
    Swap,
}

impl OkxScope {
    pub(crate) const fn inst_type(self) -> &'static str {
        match self {
            Self::Spot => "SPOT",
            Self::Swap => "SWAP",
        }
    }
}

pub(crate) const fn scope_capabilities(scope: OkxScope) -> CapabilitySet {
    let scopes = venue_descriptor(VenueId::Okx).scopes;
    match scope {
        OkxScope::Spot => scopes[0].capabilities,
        OkxScope::Swap => scopes[1].capabilities,
    }
}

pub(crate) fn parse_scope(route: &VenueRoute) -> Result<OkxScope, MarketError> {
    if route.venue != VenueId::Okx {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("route venue must be okx"),
        });
    }
    match route.scope.as_str() {
        OKX_SPOT => Ok(OkxScope::Spot),
        OKX_SWAP => Ok(OkxScope::Swap),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported okx scope"),
        }),
    }
}

pub(crate) fn require_swap_scope(
    route: &VenueRoute,
    capability: CapabilityId,
) -> Result<(), MarketError> {
    match parse_scope(route)? {
        OkxScope::Swap => Ok(()),
        OkxScope::Spot => Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability,
        }),
    }
}

#[derive(Default)]
pub(crate) struct CatalogIndex {
    listing_to_native: AHashMap<ListingKey, SmolStr>,
    native_to_listing: AHashMap<(VenueRoute, SmolStr), ListingKey>,
}

impl CatalogIndex {
    pub(crate) fn from_listings(listings: &[ListingInfo]) -> Self {
        let mut listing_to_native = AHashMap::with_capacity(listings.len());
        let mut native_to_listing = AHashMap::with_capacity(listings.len());
        for item in listings {
            listing_to_native.insert(item.key.clone(), item.native_symbol.clone());
            native_to_listing.insert(
                (item.key.route.clone(), item.native_symbol.clone()),
                item.key.clone(),
            );
        }
        Self {
            listing_to_native,
            native_to_listing,
        }
    }

    pub(crate) fn resolve_native(&self, listing: &ListingKey) -> Option<SmolStr> {
        self.listing_to_native.get(listing).cloned()
    }

    pub(crate) fn resolve_listing(&self, route: &VenueRoute, inst_id: &str) -> Option<ListingKey> {
        self.native_to_listing
            .get(&(route.clone(), SmolStr::new(inst_id)))
            .cloned()
    }
}

fn is_valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| !matches!(b, b'/' | b':' | b'-' | b'#' | b' ' | b'\t' | b'\n' | b'\r'))
}

fn parse_spot_inst_id(symbol: &str) -> Option<SmolStr> {
    let (base, quote) = symbol.split_once('/')?;
    if !is_valid_segment(base) || !is_valid_segment(quote) {
        return None;
    }
    Some(format_smolstr!("{base}-{quote}"))
}

fn parse_swap_inst_id(symbol: &str) -> Option<SmolStr> {
    let (base, rest) = symbol.split_once('/')?;
    let (quote, settle) = rest.split_once(':')?;
    if !is_valid_segment(base) || !is_valid_segment(quote) || !is_valid_segment(settle) {
        return None;
    }
    Some(format_smolstr!("{base}-{quote}-SWAP"))
}

fn resolve_inst_id_for_scope(
    catalog: &RwLock<CatalogIndex>,
    scope: OkxScope,
    listing: &ListingKey,
) -> Result<SmolStr, MarketError> {
    if let Some(inst_id) = catalog.read().resolve_native(listing) {
        return Ok(inst_id);
    }
    match scope {
        OkxScope::Spot => parse_spot_inst_id(&listing.symbol),
        OkxScope::Swap => parse_swap_inst_id(&listing.symbol),
    }
    .ok_or_else(|| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid okx listing symbol"),
    })
}

pub(crate) fn resolve_listing_inst_id(
    catalog: &RwLock<CatalogIndex>,
    listing: &ListingKey,
) -> Result<(OkxScope, SmolStr), MarketError> {
    let scope = parse_scope(&listing.route)?;
    let inst_id = resolve_inst_id_for_scope(catalog, scope, listing)?;
    Ok((scope, inst_id))
}

pub(crate) fn resolve_swap_inst_id(
    catalog: &RwLock<CatalogIndex>,
    listing: &ListingKey,
    capability: CapabilityId,
) -> Result<SmolStr, MarketError> {
    require_swap_scope(&listing.route, capability)?;
    resolve_inst_id_for_scope(catalog, OkxScope::Swap, listing)
}

pub(crate) fn validate_adjustment(adjustment: Adjustment) -> Result<(), MarketError> {
    if adjustment != Adjustment::None {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("okx only supports unadjusted candles"),
        });
    }
    Ok(())
}

pub(crate) fn validate_depth(depth: u16) -> Result<u16, MarketError> {
    if depth == 0 {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("order book depth must be greater than zero"),
        });
    }
    Ok(depth.min(OKX_ORDER_BOOK_MAX_DEPTH))
}

pub(crate) fn okx_bar(timeframe: TimeFrame) -> Result<&'static str, MarketError> {
    match timeframe {
        TimeFrame::Minute1 => Ok("1m"),
        TimeFrame::Minute3 => Ok("3m"),
        TimeFrame::Minute5 => Ok("5m"),
        TimeFrame::Minute15 => Ok("15m"),
        TimeFrame::Minute30 => Ok("30m"),
        TimeFrame::Hour1 => Ok("1H"),
        TimeFrame::Hour2 => Ok("2H"),
        TimeFrame::Hour4 => Ok("4H"),
        TimeFrame::Hour6 => Ok("6H"),
        TimeFrame::Hour12 => Ok("12H"),
        TimeFrame::Day1 => Ok("1D"),
        TimeFrame::Day2 => Ok("2D"),
        TimeFrame::Day3 => Ok("3D"),
        TimeFrame::Week1 => Ok("1W"),
        TimeFrame::Month1 => Ok("1M"),
        TimeFrame::Month3 => Ok("3M"),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported okx timeframe"),
        }),
    }
}

pub(crate) const fn okx_stats_period(timeframe: StatisticsTimeFrame) -> &'static str {
    match timeframe {
        StatisticsTimeFrame::Minute5 => "5m",
        StatisticsTimeFrame::Minute15 => "15m",
        StatisticsTimeFrame::Minute30 => "30m",
        StatisticsTimeFrame::Hour1 => "1H",
        StatisticsTimeFrame::Hour2 => "2H",
        StatisticsTimeFrame::Hour4 => "4H",
        StatisticsTimeFrame::Hour6 => "6H",
        StatisticsTimeFrame::Hour12 => "12H",
        StatisticsTimeFrame::Day1 => "1D",
    }
}

pub(crate) fn okx_heartbeat() -> HeartbeatSpec {
    HeartbeatSpec {
        interval: OKX_HEARTBEAT_INTERVAL,
        send_while_active: false,
        payload: WsMessage::Text(SmolStr::new_static("ping")),
    }
}
