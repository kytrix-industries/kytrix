use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub const BINANCE_SPOT: &str = "spot";
pub const BINANCE_USD_M_PERP: &str = "usd-m-perp";
pub const OKX_SPOT: &str = "spot";
pub const OKX_SWAP: &str = "swap";
pub const HYPERLIQUID_CORE_SPOT: &str = "core-spot";
pub const HYPERLIQUID_CORE_PERP: &str = "core-perp";
pub const LONGBRIDGE_US: &str = "us";
pub const POLYMARKET_PREDICT: &str = "predict";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[repr(u8)]
pub enum VenueId {
    #[serde(rename = "binance")]
    Binance = 0,
    #[serde(rename = "okx")]
    Okx = 1,
    #[serde(rename = "hyperliquid")]
    Hyperliquid = 2,
    #[serde(rename = "longbridge")]
    Longbridge = 3,
    #[serde(rename = "polymarket")]
    Polymarket = 4,
}

impl VenueId {
    pub const ALL: [Self; 5] = [
        Self::Binance,
        Self::Okx,
        Self::Hyperliquid,
        Self::Longbridge,
        Self::Polymarket,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binance => "binance",
            Self::Okx => "okx",
            Self::Hyperliquid => "hyperliquid",
            Self::Longbridge => "longbridge",
            Self::Polymarket => "polymarket",
        }
    }

    pub const fn display_name_key(self) -> &'static str {
        match self {
            Self::Binance => "venue.binance",
            Self::Okx => "venue.okx",
            Self::Hyperliquid => "venue.hyperliquid",
            Self::Longbridge => "venue.longbridge",
            Self::Polymarket => "venue.polymarket",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct VenueScope(SmolStr);

impl VenueScope {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self(value.into())
    }

    pub const fn new_static(value: &'static str) -> Self {
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct VenueRoute {
    pub venue: VenueId,
    pub scope: VenueScope,
}

impl VenueRoute {
    pub fn new(venue: VenueId, scope: impl Into<SmolStr>) -> Self {
        Self {
            venue,
            scope: VenueScope::new(scope),
        }
    }

    pub const fn new_static(venue: VenueId, scope: &'static str) -> Self {
        Self {
            venue,
            scope: VenueScope::new_static(scope),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[repr(u8)]
pub enum CapabilityId {
    #[serde(rename = "candlesticks")]
    Candlesticks = 0,
    #[serde(rename = "order_book")]
    OrderBook = 1,
    #[serde(rename = "market_trade")]
    MarketTrade = 2,
    #[serde(rename = "force_order")]
    ForceOrder = 3,
    #[serde(rename = "tickers")]
    Tickers = 4,
    #[serde(rename = "all_tickers")]
    AllTickers = 5,
    #[serde(rename = "open_interest")]
    OpenInterest = 6,
    #[serde(rename = "top_trader_account_ratio")]
    TopTraderAccountRatio = 7,
    #[serde(rename = "top_trader_position_ratio")]
    TopTraderPositionRatio = 8,
    #[serde(rename = "long_short_account_ratio")]
    LongShortAccountRatio = 9,
    #[serde(rename = "taker_volume")]
    TakerVolume = 10,
    #[serde(rename = "prediction_events")]
    PredictionEvents = 11,
    #[serde(rename = "prediction_order_book")]
    PredictionOrderBook = 12,
    #[serde(rename = "wallet")]
    Wallet = 13,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct CapabilitySet(u32);

impl CapabilitySet {
    pub const EMPTY: Self = Self(0);

    pub const fn bit(cap: CapabilityId) -> Self {
        Self(1u32 << (cap as u8))
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn with(self, cap: CapabilityId) -> Self {
        Self(self.0 | (1u32 << (cap as u8)))
    }

    pub const fn contains(self, cap: CapabilityId) -> bool {
        (self.0 & (1u32 << (cap as u8))) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopeDescriptor {
    pub route: VenueRoute,
    pub capabilities: CapabilitySet,
    pub has_catalog: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StaticScopeSpec {
    pub scope: &'static str,
    pub capabilities: CapabilitySet,
    pub has_catalog: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VenueDescriptor {
    pub id: VenueId,
    pub requires_credentials_to_load: bool,
    pub scopes: &'static [StaticScopeSpec],
}

const SPOT_CORE_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Candlesticks)
    .with(CapabilityId::OrderBook)
    .with(CapabilityId::MarketTrade)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

const PERP_FULL_CAPS: CapabilitySet = SPOT_CORE_CAPS
    .with(CapabilityId::ForceOrder)
    .with(CapabilityId::OpenInterest)
    .with(CapabilityId::TopTraderAccountRatio)
    .with(CapabilityId::TopTraderPositionRatio)
    .with(CapabilityId::LongShortAccountRatio)
    .with(CapabilityId::TakerVolume);

const HL_SPOT_CAPS: CapabilitySet = SPOT_CORE_CAPS.with(CapabilityId::Wallet);
const HL_PERP_CAPS: CapabilitySet = SPOT_CORE_CAPS
    .with(CapabilityId::Wallet)
    .with(CapabilityId::PredictionEvents);

const LB_US_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Candlesticks)
    .with(CapabilityId::Tickers);

const POLY_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::PredictionEvents)
    .with(CapabilityId::PredictionOrderBook);

const BINANCE_SCOPES: &[StaticScopeSpec] = &[
    StaticScopeSpec {
        scope: BINANCE_SPOT,
        capabilities: SPOT_CORE_CAPS,
        has_catalog: true,
    },
    StaticScopeSpec {
        scope: BINANCE_USD_M_PERP,
        capabilities: PERP_FULL_CAPS,
        has_catalog: true,
    },
];

const OKX_SCOPES: &[StaticScopeSpec] = &[
    StaticScopeSpec {
        scope: OKX_SPOT,
        capabilities: SPOT_CORE_CAPS,
        has_catalog: true,
    },
    StaticScopeSpec {
        scope: OKX_SWAP,
        capabilities: PERP_FULL_CAPS,
        has_catalog: true,
    },
];

const HYPERLIQUID_SCOPES: &[StaticScopeSpec] = &[
    StaticScopeSpec {
        scope: HYPERLIQUID_CORE_SPOT,
        capabilities: HL_SPOT_CAPS,
        has_catalog: true,
    },
    StaticScopeSpec {
        scope: HYPERLIQUID_CORE_PERP,
        capabilities: HL_PERP_CAPS,
        has_catalog: true,
    },
];

const LONGBRIDGE_SCOPES: &[StaticScopeSpec] = &[StaticScopeSpec {
    scope: LONGBRIDGE_US,
    capabilities: LB_US_CAPS,
    has_catalog: true,
}];

const POLYMARKET_SCOPES: &[StaticScopeSpec] = &[StaticScopeSpec {
    scope: POLYMARKET_PREDICT,
    capabilities: POLY_CAPS,
    has_catalog: false,
}];

pub const fn supported_venues() -> &'static [VenueId] {
    &VenueId::ALL
}

pub const fn venue_descriptor(id: VenueId) -> VenueDescriptor {
    match id {
        VenueId::Binance => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: BINANCE_SCOPES,
        },
        VenueId::Okx => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: OKX_SCOPES,
        },
        VenueId::Hyperliquid => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: HYPERLIQUID_SCOPES,
        },
        VenueId::Longbridge => VenueDescriptor {
            id,
            requires_credentials_to_load: true,
            scopes: LONGBRIDGE_SCOPES,
        },
        VenueId::Polymarket => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: POLYMARKET_SCOPES,
        },
    }
}

pub const fn venue_requires_credentials(id: VenueId) -> bool {
    venue_descriptor(id).requires_credentials_to_load
}

pub fn venues_supporting(cap: CapabilityId) -> Vec<VenueId> {
    VenueId::ALL
        .iter()
        .copied()
        .filter(|&id| {
            venue_descriptor(id)
                .scopes
                .iter()
                .any(|s| s.capabilities.contains(cap))
        })
        .collect()
}
