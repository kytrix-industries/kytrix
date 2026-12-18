use std::time::Duration;

use market_model::{
    error::MarketError,
    market::TimeFrame,
    venue::{
        CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId,
        VenueRoute,
    },
};
use smol_str::SmolStr;

pub const DEFAULT_HTTP_URL: &str = "https://api.hyperliquid.xyz/info";
pub const DEFAULT_WS_URL: &str = "wss://api.hyperliquid.xyz/ws";
pub const HYPERLIQUID_OUTCOME_CORE: &str = "outcome-core";
pub const HYPERLIQUID_PERP_DEX_PREFIX: &str = "perp-dex/";
pub const HYPERLIQUID_OUTCOME_VENUE_PREFIX: &str = "outcome-venue/";
pub const HYPERLIQUID_MAX_ORDER_BOOK_DEPTH: u16 = 20;
pub const HYPERLIQUID_MAX_CANDLE_LIMIT: usize = 5_000;
pub const HYPERLIQUID_MAX_PERP_DEXS: usize = 16;
pub const HYPERLIQUID_MAX_FAST_CTX_BYTES: usize = 16 * 1024 * 1024;
pub const HYPERLIQUID_MAX_FILLS_WINDOW_MS: i64 = 6 * 60 * 60 * 1000;

pub const HL_BASE_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Candlesticks)
    .with(CapabilityId::OrderBook)
    .with(CapabilityId::MarketTrade)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

pub const HL_SPOT_CAPS: CapabilitySet = HL_BASE_CAPS.with(CapabilityId::Wallet);

pub const HL_PERP_CAPS: CapabilitySet = HL_BASE_CAPS
    .with(CapabilityId::Wallet)
    .with(CapabilityId::PredictionEvents);

pub const HL_PERP_DEX_CAPS: CapabilitySet = HL_BASE_CAPS.with(CapabilityId::Wallet);

pub const HL_OUTCOME_CAPS: CapabilitySet = HL_BASE_CAPS
    .with(CapabilityId::PredictionEvents)
    .with(CapabilityId::PredictionOrderBook);

pub const SUPPORTED_TIMEFRAMES: [TimeFrame; 14] = [
    TimeFrame::Minute1,
    TimeFrame::Minute3,
    TimeFrame::Minute5,
    TimeFrame::Minute15,
    TimeFrame::Minute30,
    TimeFrame::Hour1,
    TimeFrame::Hour2,
    TimeFrame::Hour4,
    TimeFrame::Hour8,
    TimeFrame::Hour12,
    TimeFrame::Day1,
    TimeFrame::Day3,
    TimeFrame::Week1,
    TimeFrame::Month1,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidEndpoints {
    pub info_url: SmolStr,
    pub ws_url: SmolStr,
    pub heartbeat_interval: Duration,
}

impl Default for HyperliquidEndpoints {
    fn default() -> Self {
        Self {
            info_url: SmolStr::new_static(DEFAULT_HTTP_URL),
            ws_url: SmolStr::new_static(DEFAULT_WS_URL),
            heartbeat_interval: Duration::from_secs(20),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RateLimitConfig {
    pub capacity: u32,
    pub refill_interval: Duration,
    pub max_retries: u32,
    pub base_retry_delay: Duration,
    pub max_retry_delay: Duration,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            capacity: 1_000,
            refill_interval: Duration::from_secs(60),
            max_retries: 3,
            base_retry_delay: Duration::from_millis(250),
            max_retry_delay: Duration::from_secs(30),
        }
    }
}

pub(crate) enum ScopeKind<'a> {
    CoreSpot,
    CorePerp,
    PerpDex(&'a str),
    OutcomeCore,
    OutcomeVenue,
}

pub(crate) fn is_valid_perp_dex_name(name: &str) -> bool {
    (2..=4).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase())
}

pub(crate) fn is_valid_outcome_venue_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn parse_route(route: &VenueRoute) -> Result<ScopeKind<'_>, MarketError> {
    if route.venue != VenueId::Hyperliquid {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("route venue is not hyperliquid"),
        });
    }
    let scope = route.scope.as_str();
    if scope == HYPERLIQUID_CORE_SPOT {
        return Ok(ScopeKind::CoreSpot);
    }
    if scope == HYPERLIQUID_CORE_PERP {
        return Ok(ScopeKind::CorePerp);
    }
    if scope == HYPERLIQUID_OUTCOME_CORE {
        return Ok(ScopeKind::OutcomeCore);
    }
    if let Some(dex) = scope.strip_prefix(HYPERLIQUID_PERP_DEX_PREFIX)
        && is_valid_perp_dex_name(dex)
    {
        return Ok(ScopeKind::PerpDex(dex));
    }
    if let Some(venue) = scope.strip_prefix(HYPERLIQUID_OUTCOME_VENUE_PREFIX)
        && is_valid_outcome_venue_name(venue)
    {
        return Ok(ScopeKind::OutcomeVenue);
    }
    Err(MarketError::InvalidRequest {
        reason: SmolStr::new_static("unsupported hyperliquid scope"),
    })
}

pub(crate) fn timeframe_to_hl(tf: TimeFrame) -> Result<&'static str, MarketError> {
    match tf {
        TimeFrame::Minute1
        | TimeFrame::Minute3
        | TimeFrame::Minute5
        | TimeFrame::Minute15
        | TimeFrame::Minute30
        | TimeFrame::Hour1
        | TimeFrame::Hour2
        | TimeFrame::Hour4
        | TimeFrame::Hour8
        | TimeFrame::Hour12
        | TimeFrame::Day1
        | TimeFrame::Day3
        | TimeFrame::Week1
        | TimeFrame::Month1 => Ok(tf.label()),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported hyperliquid timeframe"),
        }),
    }
}

pub(crate) fn timeframe_step_ms(tf: TimeFrame) -> i64 {
    tf.duration_ms().unwrap_or(31 * 86_400_000)
}
