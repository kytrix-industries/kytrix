use std::fmt;

use data_core::time::UnixMillis;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use smol_str::SmolStr;

#[derive(Deserialize)]
pub(crate) struct BinanceErrorEnvelope {
    pub code: i32,
    #[serde(default)]
    pub msg: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeInfoResponse {
    pub symbols: Vec<ExchangeSymbolDto>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeSymbolDto {
    pub symbol: SmolStr,
    pub status: SmolStr,
    #[serde(rename = "baseAsset")]
    pub base_asset: SmolStr,
    #[serde(rename = "quoteAsset")]
    pub quote_asset: SmolStr,
    #[serde(default, rename = "marginAsset")]
    pub margin_asset: Option<SmolStr>,
    #[serde(default, rename = "contractType")]
    pub contract_type: Option<SmolStr>,
    #[serde(default)]
    pub filters: Vec<ExchangeFilterDto>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeFilterDto {
    #[serde(rename = "filterType")]
    pub filter_type: SmolStr,
    #[serde(default, rename = "tickSize")]
    pub tick_size: Option<SmolStr>,
    #[serde(default, rename = "stepSize")]
    pub step_size: Option<SmolStr>,
}

pub(crate) struct KlineRowDto {
    pub open_time: UnixMillis,
    pub open: SmolStr,
    pub high: SmolStr,
    pub low: SmolStr,
    pub close: SmolStr,
    pub volume: SmolStr,
    pub close_time: Option<UnixMillis>,
    pub quote_volume: Option<SmolStr>,
}

struct KlineRowVisitor;

impl<'de> Visitor<'de> for KlineRowVisitor {
    type Value = KlineRowDto;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a binance kline array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let open_time: UnixMillis = match seq.next_element()? {
            Some(value) => value,
            None => return Err(serde::de::Error::invalid_length(0, &self)),
        };
        let mut fields: [SmolStr; 5] = Default::default();
        for (idx, slot) in fields.iter_mut().enumerate() {
            *slot = match seq.next_element()? {
                Some(value) => value,
                None => return Err(serde::de::Error::invalid_length(idx + 1, &self)),
            };
        }
        let close_time: Option<UnixMillis> = seq.next_element()?;
        let quote_volume: Option<SmolStr> = seq.next_element()?;
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        let [open, high, low, close, volume] = fields;
        Ok(KlineRowDto {
            open_time,
            open,
            high,
            low,
            close,
            volume,
            close_time,
            quote_volume,
        })
    }
}

impl<'de> Deserialize<'de> for KlineRowDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(KlineRowVisitor)
    }
}

#[derive(Deserialize)]
pub(crate) struct DepthSnapshotDto {
    #[serde(rename = "lastUpdateId")]
    pub last_update_id: u64,
    #[serde(default, rename = "E")]
    pub event_time: Option<UnixMillis>,
    pub bids: Vec<[SmolStr; 2]>,
    pub asks: Vec<[SmolStr; 2]>,
}

#[derive(Deserialize)]
pub(crate) struct RestTradeDto {
    pub id: u64,
    pub price: SmolStr,
    pub qty: SmolStr,
    pub time: UnixMillis,
    #[serde(rename = "isBuyerMaker")]
    pub is_buyer_maker: bool,
}

#[derive(Deserialize)]
pub(crate) struct RestTickerDto {
    pub symbol: SmolStr,
    #[serde(rename = "openPrice")]
    pub open_price: SmolStr,
    #[serde(default, rename = "highPrice")]
    pub high_price: Option<SmolStr>,
    #[serde(default, rename = "lowPrice")]
    pub low_price: Option<SmolStr>,
    #[serde(rename = "lastPrice")]
    pub last_price: SmolStr,
    pub volume: SmolStr,
    #[serde(default, rename = "quoteVolume")]
    pub quote_volume: Option<SmolStr>,
    #[serde(default, rename = "closeTime")]
    pub close_time: Option<UnixMillis>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum OneOrMany<T> {
    Many(Vec<T>),
    One(T),
}

impl<T> OneOrMany<T> {
    pub(crate) fn into_vec(self) -> Vec<T> {
        match self {
            Self::Many(items) => items,
            Self::One(item) => vec![item],
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct OpenInterestDto {
    pub timestamp: UnixMillis,
    #[serde(rename = "sumOpenInterest")]
    pub sum_open_interest: SmolStr,
    #[serde(default, rename = "sumOpenInterestValue")]
    pub sum_open_interest_value: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct RatioDto {
    pub timestamp: UnixMillis,
    #[serde(rename = "longShortRatio")]
    pub long_short_ratio: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct TakerVolumeDto {
    pub timestamp: UnixMillis,
    #[serde(rename = "buyVol")]
    pub buy_vol: SmolStr,
    #[serde(rename = "sellVol")]
    pub sell_vol: SmolStr,
}

#[derive(Serialize)]
pub(crate) struct WsCommand<'a> {
    pub method: &'static str,
    pub params: [&'a str; 1],
    pub id: u64,
}

#[derive(Deserialize)]
pub(crate) struct CombinedEnvelope<T> {
    pub data: T,
}

#[derive(Deserialize)]
pub(crate) struct WsKlineEventDto {
    #[serde(rename = "e")]
    pub event_type: SmolStr,
    #[serde(rename = "k")]
    pub kline: WsKlineDataDto,
}

#[derive(Deserialize)]
pub(crate) struct WsKlineDataDto {
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "t")]
    pub open_time: UnixMillis,
    #[serde(rename = "i")]
    pub interval: SmolStr,
    #[serde(rename = "o")]
    pub open: SmolStr,
    #[serde(rename = "h")]
    pub high: SmolStr,
    #[serde(rename = "l")]
    pub low: SmolStr,
    #[serde(rename = "c")]
    pub close: SmolStr,
    #[serde(rename = "v")]
    pub volume: SmolStr,
    #[serde(default, rename = "q")]
    pub quote_volume: Option<SmolStr>,
    #[serde(default, rename = "x")]
    pub is_closed: bool,
}

#[derive(Deserialize)]
pub(crate) struct WsDepthEventDto {
    #[serde(rename = "e")]
    pub event_type: SmolStr,
    #[serde(rename = "E")]
    pub event_time: UnixMillis,
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "U")]
    pub first_update_id: u64,
    #[serde(rename = "u")]
    pub final_update_id: u64,
    #[serde(default, rename = "pu")]
    pub prev_final_update_id: Option<u64>,
    #[serde(rename = "b")]
    pub bids: Vec<[SmolStr; 2]>,
    #[serde(rename = "a")]
    pub asks: Vec<[SmolStr; 2]>,
}

#[derive(Deserialize)]
pub(crate) struct WsAggTradeEventDto {
    #[serde(rename = "e")]
    pub event_type: SmolStr,
    #[serde(rename = "a")]
    pub agg_id: u64,
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "p")]
    pub price: SmolStr,
    #[serde(rename = "q")]
    pub qty: SmolStr,
    #[serde(rename = "T")]
    pub trade_time: UnixMillis,
    #[serde(rename = "m")]
    pub is_buyer_maker: bool,
}

#[derive(Deserialize)]
pub(crate) struct WsTickerEventDto {
    #[serde(rename = "e")]
    pub event_type: SmolStr,
    #[serde(default, rename = "E")]
    pub event_time: Option<UnixMillis>,
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "o")]
    pub open: SmolStr,
    #[serde(default, rename = "h")]
    pub high: Option<SmolStr>,
    #[serde(default, rename = "l")]
    pub low: Option<SmolStr>,
    #[serde(rename = "c")]
    pub close: SmolStr,
    #[serde(rename = "v")]
    pub volume: SmolStr,
    #[serde(default, rename = "q")]
    pub quote_volume: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WsForceOrderEventDto {
    #[serde(rename = "e")]
    pub event_type: SmolStr,
    #[serde(rename = "o")]
    pub order: WsForceOrderDetailDto,
}

#[derive(Deserialize)]
pub(crate) struct WsForceOrderDetailDto {
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "S")]
    pub side: SmolStr,
    #[serde(rename = "p")]
    pub price: SmolStr,
    #[serde(rename = "q")]
    pub qty: SmolStr,
    #[serde(rename = "T")]
    pub trade_time: UnixMillis,
}
