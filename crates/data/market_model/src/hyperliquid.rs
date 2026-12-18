use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use smol_str::SmolStr;

use crate::{
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HyperliquidOrderKind {
    Market,
    Limit,
    StopMarket { trigger_price: Decimal },
    StopLimit { trigger_price: Decimal },
    TakeProfitMarket { trigger_price: Decimal },
    TakeProfitLimit { trigger_price: Decimal },
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidFillDirection {
    OpenLong,
    CloseLong,
    OpenShort,
    CloseShort,
    LongToShort,
    ShortToLong,
    LiquidatedCrossLong,
    LiquidatedCrossShort,
    LiquidatedIsolatedLong,
    LiquidatedIsolatedShort,
    PartialBorrowLiquidation,
    BackstopBorrowLiquidation,
    AutoDeleveraging,
    Settlement,
    NetChildVaults,
    Buy,
    Sell,
    SpotDustConversion,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidTransferDirection {
    Incoming,
    Outgoing,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidSpotBalance {
    pub asset: SmolStr,
    pub total: Decimal,
    pub hold: Decimal,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidSpotState {
    pub balances: Vec<HyperliquidSpotBalance>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidPerpetualPosition {
    pub listing: ListingKey,
    pub size: Decimal,
    pub side: PositionSide,
    pub entry_price: Option<Decimal>,
    pub mark_price: Option<Decimal>,
    pub liquidation_price: Option<Decimal>,
    pub position_value: Option<Decimal>,
    pub unrealized_pnl: Decimal,
    pub margin: Option<Decimal>,
    pub funding_since_open: Decimal,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidPerpetualState {
    pub positions: Vec<HyperliquidPerpetualPosition>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidSpotPair {
    pub base: SmolStr,
    pub quote: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidOpenOrder {
    pub listing: ListingKey,
    pub order_id: u64,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub price: Decimal,
    pub kind: HyperliquidOrderKind,
    pub reduce_only: bool,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidHistoricalOrder {
    pub listing: ListingKey,
    pub order_id: u64,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub price: Decimal,
    pub kind: HyperliquidOrderKind,
    pub reduce_only: bool,
    pub status: SmolStr,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidUserFill {
    pub address: EvmAddress,
    pub listing: ListingKey,
    pub tid: u64,
    pub timestamp: UnixMillis,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub price: Decimal,
    pub start_position: Decimal,
    pub closed_pnl: Decimal,
    pub fee: Decimal,
    pub fee_token: SmolStr,
    pub liquidation: bool,
    pub direction: Option<HyperliquidFillDirection>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidLedgerEvent {
    pub address: EvmAddress,
    pub hash: SmolStr,
    pub kind: SmolStr,
    pub asset: Option<SmolStr>,
    pub amount: Option<Decimal>,
    pub value: Option<Decimal>,
    pub transfer_direction: Option<HyperliquidTransferDirection>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidAssetContext {
    pub listing: ListingKey,
    pub mark_price: Option<Decimal>,
    pub mid_price: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HyperliquidWalletUpdate {
    UserFills {
        is_snapshot: bool,
        fills: Vec<HyperliquidUserFill>,
    },
    UserLedger {
        is_snapshot: bool,
        events: Vec<HyperliquidLedgerEvent>,
    },
    FastAssetContexts {
        contexts: Vec<HyperliquidAssetContext>,
    },
}
