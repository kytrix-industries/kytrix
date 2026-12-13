use std::fmt;

use data_core::UnixMillis;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use smol_str::SmolStr;

#[derive(Deserialize)]
pub(crate) struct BinanceErrorEnvelope {
    pub(crate) code: i32,
    #[serde(default)]
    pub(crate) msg: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeInfoResponse {
    pub(crate) symbols: Vec<ExchangeSymbolDto>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeSymbolDto {
    pub(crate) symbol: SmolStr,
    pub(crate) status: SmolStr,
    #[serde(rename = "baseAsset")]
    pub(crate) base_asset: SmolStr,
    #[serde(rename = "quoteAsset")]
    pub(crate) quote_asset: SmolStr,
    #[serde(default, rename = "marginAsset")]
    pub(crate) margin_asset: Option<SmolStr>,
    #[serde(default, rename = "contractType")]
    pub(crate) contract_type: Option<SmolStr>,
    #[serde(default)]
    pub(crate) filters: Vec<ExchangeFilterDto>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeFilterDto {
    #[serde(rename = "filterType")]
    pub(crate) filter_type: SmolStr,
    #[serde(default, rename = "tickSize")]
    pub(crate) tick_size: Option<SmolStr>,
    #[serde(default, rename = "stepSize")]
    pub(crate) step_size: Option<SmolStr>,
}

pub(crate) struct KlineRowDto {
    pub(crate) open_time: UnixMillis,
    pub(crate) open: SmolStr,
    pub(crate) high: SmolStr,
    pub(crate) low: SmolStr,
    pub(crate) close: SmolStr,
    pub(crate) volume: SmolStr,
    pub(crate) close_time: Option<UnixMillis>,
    pub(crate) quote_volume: Option<SmolStr>,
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
    pub(crate) last_update_id: u64,
    #[serde(default, rename = "E")]
    pub(crate) event_time: Option<UnixMillis>,
    pub(crate) bids: Vec<[SmolStr; 2]>,
    pub(crate) asks: Vec<[SmolStr; 2]>,
}

#[derive(Deserialize)]
pub(crate) struct RestTradeDto {
    pub(crate) id: u64,
    pub(crate) price: SmolStr,
    pub(crate) qty: SmolStr,
    pub(crate) time: UnixMillis,
    #[serde(rename = "isBuyerMaker")]
    pub(crate) is_buyer_maker: bool,
}

#[derive(Deserialize)]
pub(crate) struct RestTickerDto {
    pub(crate) symbol: SmolStr,
    #[serde(rename = "openPrice")]
    pub(crate) open_price: SmolStr,
    #[serde(default, rename = "highPrice")]
    pub(crate) high_price: Option<SmolStr>,
    #[serde(default, rename = "lowPrice")]
    pub(crate) low_price: Option<SmolStr>,
    #[serde(rename = "lastPrice")]
    pub(crate) last_price: SmolStr,
    pub(crate) volume: SmolStr,
    #[serde(default, rename = "quoteVolume")]
    pub(crate) quote_volume: Option<SmolStr>,
    #[serde(default, rename = "closeTime")]
    pub(crate) close_time: Option<UnixMillis>,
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
    pub(crate) timestamp: UnixMillis,
    #[serde(rename = "sumOpenInterest")]
    pub(crate) sum_open_interest: SmolStr,
    #[serde(default, rename = "sumOpenInterestValue")]
    pub(crate) sum_open_interest_value: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct RatioDto {
    pub(crate) timestamp: UnixMillis,
    #[serde(rename = "longShortRatio")]
    pub(crate) long_short_ratio: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct TakerVolumeDto {
    pub(crate) timestamp: UnixMillis,
    #[serde(rename = "buyVol")]
    pub(crate) buy_vol: SmolStr,
    #[serde(rename = "sellVol")]
    pub(crate) sell_vol: SmolStr,
}

#[derive(Serialize)]
pub(crate) struct WsCommand<'a> {
    pub(crate) method: &'static str,
    pub(crate) params: [&'a str; 1],
    pub(crate) id: u64,
}

#[derive(Deserialize)]
pub(crate) struct CombinedEnvelope<T> {
    pub(crate) data: T,
}

#[derive(Deserialize)]
pub(crate) struct WsKlineEventDto {
    #[serde(rename = "e")]
    pub(crate) event_type: SmolStr,
    #[serde(rename = "k")]
    pub(crate) kline: WsKlineDataDto,
}

#[derive(Deserialize)]
pub(crate) struct WsKlineDataDto {
    #[serde(rename = "s")]
    pub(crate) symbol: SmolStr,
    #[serde(rename = "t")]
    pub(crate) open_time: UnixMillis,
    #[serde(rename = "i")]
    pub(crate) interval: SmolStr,
    #[serde(rename = "o")]
    pub(crate) open: SmolStr,
    #[serde(rename = "h")]
    pub(crate) high: SmolStr,
    #[serde(rename = "l")]
    pub(crate) low: SmolStr,
    #[serde(rename = "c")]
    pub(crate) close: SmolStr,
    #[serde(rename = "v")]
    pub(crate) volume: SmolStr,
    #[serde(default, rename = "q")]
    pub(crate) quote_volume: Option<SmolStr>,
    #[serde(default, rename = "x")]
    pub(crate) is_closed: bool,
}

#[derive(Deserialize)]
pub(crate) struct WsDepthEventDto {
    #[serde(rename = "e")]
    pub(crate) event_type: SmolStr,
    #[serde(rename = "E")]
    pub(crate) event_time: UnixMillis,
    #[serde(rename = "s")]
    pub(crate) symbol: SmolStr,
    #[serde(rename = "U")]
    pub(crate) first_update_id: u64,
    #[serde(rename = "u")]
    pub(crate) final_update_id: u64,
    #[serde(default, rename = "pu")]
    pub(crate) prev_final_update_id: Option<u64>,
    #[serde(rename = "b")]
    pub(crate) bids: Vec<[SmolStr; 2]>,
    #[serde(rename = "a")]
    pub(crate) asks: Vec<[SmolStr; 2]>,
}

#[derive(Deserialize)]
pub(crate) struct WsAggTradeEventDto {
    #[serde(rename = "e")]
    pub(crate) event_type: SmolStr,
    #[serde(rename = "a")]
    pub(crate) agg_id: u64,
    #[serde(rename = "s")]
    pub(crate) symbol: SmolStr,
    #[serde(rename = "p")]
    pub(crate) price: SmolStr,
    #[serde(rename = "q")]
    pub(crate) qty: SmolStr,
    #[serde(rename = "T")]
    pub(crate) trade_time: UnixMillis,
    #[serde(rename = "m")]
    pub(crate) is_buyer_maker: bool,
}

#[derive(Deserialize)]
pub(crate) struct WsTickerEventDto {
    #[serde(rename = "e")]
    pub(crate) event_type: SmolStr,
    #[serde(default, rename = "E")]
    pub(crate) event_time: Option<UnixMillis>,
    #[serde(rename = "s")]
    pub(crate) symbol: SmolStr,
    #[serde(rename = "o")]
    pub(crate) open: SmolStr,
    #[serde(default, rename = "h")]
    pub(crate) high: Option<SmolStr>,
    #[serde(default, rename = "l")]
    pub(crate) low: Option<SmolStr>,
    #[serde(rename = "c")]
    pub(crate) close: SmolStr,
    #[serde(rename = "v")]
    pub(crate) volume: SmolStr,
    #[serde(default, rename = "q")]
    pub(crate) quote_volume: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WsForceOrderEventDto {
    #[serde(rename = "e")]
    pub(crate) event_type: SmolStr,
    #[serde(rename = "o")]
    pub(crate) order: WsForceOrderDetailDto,
}

#[derive(Deserialize)]
pub(crate) struct WsForceOrderDetailDto {
    #[serde(rename = "s")]
    pub(crate) symbol: SmolStr,
    #[serde(rename = "S")]
    pub(crate) side: SmolStr,
    #[serde(rename = "p")]
    pub(crate) price: SmolStr,
    #[serde(rename = "q")]
    pub(crate) qty: SmolStr,
    #[serde(rename = "T")]
    pub(crate) trade_time: UnixMillis,
}
