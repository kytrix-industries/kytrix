use data_core::{decimal::Decimal, time::UnixMillis};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::{
    market::OrderBookLevel,
    venue::{VenueId, VenueRoute},
};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum PredictionRange {
    #[serde(rename = "1h")]
    Hour1,
    #[serde(rename = "6h")]
    Hour6,
    #[serde(rename = "1d")]
    Day1,
    #[serde(rename = "1w")]
    Week1,
    #[serde(rename = "1m")]
    Month1,
    #[default]
    #[serde(rename = "all")]
    All,
}

impl PredictionRange {
    pub const ALL: [Self; 6] = [
        Self::Hour1,
        Self::Hour6,
        Self::Day1,
        Self::Week1,
        Self::Month1,
        Self::All,
    ];
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct PredictionEventRef {
    pub route: VenueRoute,
    pub event_id: SmolStr,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct PredictionMarketRef {
    pub event: PredictionEventRef,
    pub market_id: SmolStr,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct PredictionLegRef {
    pub market: PredictionMarketRef,
    pub leg_id: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionCategory {
    pub key: SmolStr,
    pub label: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionOptionSummary {
    pub label: SmolStr,
    pub probability: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventCard {
    pub event: PredictionEventRef,
    pub title: SmolStr,
    pub category: PredictionCategory,
    pub options: Vec<PredictionOptionSummary>,
    pub volume: Option<Decimal>,
    pub liquidity: Option<Decimal>,
    pub end_time: Option<UnixMillis>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventsQuery {
    pub venue: VenueId,
    pub category: Option<SmolStr>,
    pub search: Option<SmolStr>,
    pub cursor: Option<SmolStr>,
    pub page_size: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventsPage {
    pub events: Vec<PredictionEventCard>,
    pub categories: Vec<PredictionCategory>,
    pub next_cursor: Option<SmolStr>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionLeg {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionMarket {
    pub market: PredictionMarketRef,
    pub label: SmolStr,
    pub group_key: SmolStr,
    pub group_label: SmolStr,
    pub open: bool,
    pub headline: bool,
    pub legs: Vec<PredictionLeg>,
    pub default_leg: Option<PredictionLegRef>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventDetail {
    pub event: PredictionEventRef,
    pub title: SmolStr,
    pub markets: Vec<PredictionMarket>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PredictionPricePoint {
    pub timestamp: UnixMillis,
    pub probability: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionSeries {
    pub leg: PredictionLegRef,
    pub points: Vec<PredictionPricePoint>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionOrderBook {
    pub leg: PredictionLegRef,
    pub tick_size: Decimal,
    pub bids: Vec<OrderBookLevel>,
    pub asks: Vec<OrderBookLevel>,
    pub last_trade_price: Option<Decimal>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PredictionOrderBookUpdate {
    Replace {
        bids: Vec<OrderBookLevel>,
        asks: Vec<OrderBookLevel>,
        timestamp: UnixMillis,
    },
    Levels {
        bids: Vec<OrderBookLevel>,
        asks: Vec<OrderBookLevel>,
        timestamp: UnixMillis,
    },
    TickSize {
        tick_size: Decimal,
        timestamp: UnixMillis,
    },
    LastTrade {
        price: Decimal,
        timestamp: UnixMillis,
    },
}
