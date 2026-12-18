use data_core::{decimal::Decimal, time::UnixMillis};
use serde::{Deserialize, Serialize};

use crate::instrument::ListingKey;

const _: () = assert!(std::mem::size_of::<OrderBookLevel>() == 32);
const _: () = assert!(std::mem::size_of::<Candle>() <= 120);
const _: () = assert!(std::mem::size_of::<MarketTrade>() <= 56);

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
pub enum TimeFrame {
    #[serde(rename = "1s")]
    Second1,
    #[default]
    #[serde(rename = "1m")]
    Minute1,
    #[serde(rename = "2m")]
    Minute2,
    #[serde(rename = "3m")]
    Minute3,
    #[serde(rename = "5m")]
    Minute5,
    #[serde(rename = "10m")]
    Minute10,
    #[serde(rename = "15m")]
    Minute15,
    #[serde(rename = "20m")]
    Minute20,
    #[serde(rename = "30m")]
    Minute30,
    #[serde(rename = "45m")]
    Minute45,
    #[serde(rename = "1h")]
    Hour1,
    #[serde(rename = "2h")]
    Hour2,
    #[serde(rename = "3h")]
    Hour3,
    #[serde(rename = "4h")]
    Hour4,
    #[serde(rename = "6h")]
    Hour6,
    #[serde(rename = "8h")]
    Hour8,
    #[serde(rename = "12h")]
    Hour12,
    #[serde(rename = "1d")]
    Day1,
    #[serde(rename = "2d")]
    Day2,
    #[serde(rename = "3d")]
    Day3,
    #[serde(rename = "1w")]
    Week1,
    #[serde(rename = "1M")]
    Month1,
    #[serde(rename = "3M")]
    Month3,
    #[serde(rename = "1Q")]
    Quarter1,
    #[serde(rename = "1Y")]
    Year1,
}

impl TimeFrame {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Second1 => "1s",
            Self::Minute1 => "1m",
            Self::Minute2 => "2m",
            Self::Minute3 => "3m",
            Self::Minute5 => "5m",
            Self::Minute10 => "10m",
            Self::Minute15 => "15m",
            Self::Minute20 => "20m",
            Self::Minute30 => "30m",
            Self::Minute45 => "45m",
            Self::Hour1 => "1h",
            Self::Hour2 => "2h",
            Self::Hour3 => "3h",
            Self::Hour4 => "4h",
            Self::Hour6 => "6h",
            Self::Hour8 => "8h",
            Self::Hour12 => "12h",
            Self::Day1 => "1d",
            Self::Day2 => "2d",
            Self::Day3 => "3d",
            Self::Week1 => "1w",
            Self::Month1 => "1M",
            Self::Month3 => "3M",
            Self::Quarter1 => "1Q",
            Self::Year1 => "1Y",
        }
    }

    pub const fn duration_ms(self) -> Option<i64> {
        match self {
            Self::Second1 => Some(1_000),
            Self::Minute1 => Some(60_000),
            Self::Minute2 => Some(120_000),
            Self::Minute3 => Some(180_000),
            Self::Minute5 => Some(300_000),
            Self::Minute10 => Some(600_000),
            Self::Minute15 => Some(900_000),
            Self::Minute20 => Some(1_200_000),
            Self::Minute30 => Some(1_800_000),
            Self::Minute45 => Some(2_700_000),
            Self::Hour1 => Some(3_600_000),
            Self::Hour2 => Some(7_200_000),
            Self::Hour3 => Some(10_800_000),
            Self::Hour4 => Some(14_400_000),
            Self::Hour6 => Some(21_600_000),
            Self::Hour8 => Some(28_800_000),
            Self::Hour12 => Some(43_200_000),
            Self::Day1 => Some(86_400_000),
            Self::Day2 => Some(172_800_000),
            Self::Day3 => Some(259_200_000),
            Self::Week1 => Some(604_800_000),
            Self::Month1 | Self::Month3 | Self::Quarter1 | Self::Year1 => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Adjustment {
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "forward")]
    Forward,
}

impl Adjustment {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Forward => "Forward",
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
pub enum StatisticsTimeFrame {
    #[default]
    #[serde(rename = "5m")]
    Minute5,
    #[serde(rename = "15m")]
    Minute15,
    #[serde(rename = "30m")]
    Minute30,
    #[serde(rename = "1h")]
    Hour1,
    #[serde(rename = "2h")]
    Hour2,
    #[serde(rename = "4h")]
    Hour4,
    #[serde(rename = "6h")]
    Hour6,
    #[serde(rename = "12h")]
    Hour12,
    #[serde(rename = "1d")]
    Day1,
}

impl StatisticsTimeFrame {
    pub const ALL: [Self; 9] = [
        Self::Minute5,
        Self::Minute15,
        Self::Minute30,
        Self::Hour1,
        Self::Hour2,
        Self::Hour4,
        Self::Hour6,
        Self::Hour12,
        Self::Day1,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Minute5 => "5m",
            Self::Minute15 => "15m",
            Self::Minute30 => "30m",
            Self::Hour1 => "1h",
            Self::Hour2 => "2h",
            Self::Hour4 => "4h",
            Self::Hour6 => "6h",
            Self::Hour12 => "12h",
            Self::Day1 => "1d",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum TradeSide {
    #[serde(rename = "buy")]
    Buy,
    #[serde(rename = "sell")]
    Sell,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum PositionSide {
    #[serde(rename = "long")]
    Long,
    #[serde(rename = "short")]
    Short,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrderBookLevel {
    pub price: Decimal,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrderBookSnapshot {
    pub listing: ListingKey,
    pub sequence: u64,
    pub timestamp: UnixMillis,
    pub bids: Vec<OrderBookLevel>,
    pub asks: Vec<OrderBookLevel>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrderBookUpdate {
    pub listing: ListingKey,
    pub is_snapshot: bool,
    pub first_sequence: u64,
    pub last_sequence: u64,
    pub previous_sequence: Option<u64>,
    pub timestamp: UnixMillis,
    pub bids: Vec<OrderBookLevel>,
    pub asks: Vec<OrderBookLevel>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Candle {
    pub open_time: UnixMillis,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub quote_volume: Decimal,
    pub is_closed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MarketTrade {
    pub id: u64,
    pub timestamp: UnixMillis,
    pub side: TradeSide,
    pub price: Decimal,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForceOrder {
    pub listing: ListingKey,
    pub position_side: PositionSide,
    pub price: Decimal,
    pub quantity: Decimal,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ticker {
    pub listing: ListingKey,
    pub timestamp: UnixMillis,
    pub monotonic_id: Option<i64>,
    pub open: Decimal,
    pub high: Option<Decimal>,
    pub low: Option<Decimal>,
    pub last: Decimal,
    pub volume: Decimal,
    pub quote_volume: Option<Decimal>,
    pub mark_price: Option<Decimal>,
    pub index_price: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenInterestPoint {
    pub timestamp: UnixMillis,
    pub quantity: Decimal,
    pub notional: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LongShortRatioPoint {
    pub timestamp: UnixMillis,
    pub ratio: Decimal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TakerVolumePoint {
    pub timestamp: UnixMillis,
    pub buy_volume: Decimal,
    pub sell_volume: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CandleQuery {
    pub listing: ListingKey,
    pub timeframe: TimeFrame,
    pub adjustment: Adjustment,
    pub start: Option<UnixMillis>,
    pub end: Option<UnixMillis>,
    pub limit: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatsQuery {
    pub listing: ListingKey,
    pub timeframe: StatisticsTimeFrame,
    pub limit: usize,
}
