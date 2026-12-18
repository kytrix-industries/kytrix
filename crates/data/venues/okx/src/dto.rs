use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: serde::Deserialize<'de>"))]
pub(crate) struct OkxEnvelope<T> {
    #[serde(default = "Vec::new", rename = "data")]
    pub data: Vec<T>,
}

#[derive(Deserialize)]
pub(crate) struct OkxErrorEnvelope {
    #[serde(rename = "code")]
    pub code: SmolStr,
    #[serde(default, rename = "msg")]
    pub msg: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct OkxInstrumentDto {
    #[serde(rename = "instId")]
    pub inst_id: SmolStr,
    #[serde(default, rename = "baseCcy")]
    pub base_ccy: SmolStr,
    #[serde(default, rename = "quoteCcy")]
    pub quote_ccy: SmolStr,
    #[serde(default, rename = "settleCcy")]
    pub settle_ccy: SmolStr,
    #[serde(default, rename = "tickSz")]
    pub tick_sz: SmolStr,
    #[serde(default, rename = "lotSz")]
    pub lot_sz: SmolStr,
    #[serde(default, rename = "ctVal")]
    pub ct_val: SmolStr,
    #[serde(default, rename = "ctMult")]
    pub ct_mult: SmolStr,
    #[serde(default, rename = "ctType")]
    pub ct_type: SmolStr,
    #[serde(default, rename = "uly")]
    pub uly: SmolStr,
    #[serde(default, rename = "instFamily")]
    pub inst_family: SmolStr,
    #[serde(default, rename = "state")]
    pub state: SmolStr,
}

pub(crate) type OkxCandleRow = [SmolStr; 9];
pub(crate) type OkxBookLevelRow = [SmolStr; 4];
pub(crate) type OkxOpenInterestRow = [SmolStr; 4];
pub(crate) type OkxRatioRow = [SmolStr; 2];
pub(crate) type OkxTakerVolumeRow = [SmolStr; 3];

#[derive(Deserialize)]
pub(crate) struct OkxRestBookDto {
    #[serde(rename = "seqId")]
    pub seq_id: u64,
    #[serde(rename = "ts")]
    pub ts: SmolStr,
    #[serde(default, rename = "bids")]
    pub bids: Vec<OkxBookLevelRow>,
    #[serde(default, rename = "asks")]
    pub asks: Vec<OkxBookLevelRow>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsBookDto {
    #[serde(rename = "seqId")]
    pub seq_id: u64,
    #[serde(default, rename = "prevSeqId")]
    pub prev_seq_id: Option<i64>,
    #[serde(rename = "ts")]
    pub ts: SmolStr,
    #[serde(default, rename = "bids")]
    pub bids: Vec<OkxBookLevelRow>,
    #[serde(default, rename = "asks")]
    pub asks: Vec<OkxBookLevelRow>,
}

#[derive(Deserialize)]
pub(crate) struct OkxTradeDto {
    #[serde(rename = "tradeId")]
    pub trade_id: SmolStr,
    #[serde(rename = "ts")]
    pub ts: SmolStr,
    #[serde(rename = "px")]
    pub px: SmolStr,
    #[serde(rename = "sz")]
    pub sz: SmolStr,
    #[serde(rename = "side")]
    pub side: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct OkxTickerDto {
    #[serde(rename = "instId")]
    pub inst_id: SmolStr,
    #[serde(rename = "ts")]
    pub ts: SmolStr,
    #[serde(rename = "open24h")]
    pub open_24h: SmolStr,
    #[serde(default, rename = "high24h")]
    pub high_24h: SmolStr,
    #[serde(default, rename = "low24h")]
    pub low_24h: SmolStr,
    #[serde(rename = "last")]
    pub last: SmolStr,
    #[serde(rename = "vol24h")]
    pub vol_24h: SmolStr,
    #[serde(rename = "volCcy24h")]
    pub vol_ccy_24h: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct OkxLiquidationDto {
    #[serde(rename = "instId")]
    pub inst_id: SmolStr,
    #[serde(default, rename = "details")]
    pub details: Vec<OkxLiquidationDetailDto>,
}

#[derive(Deserialize)]
pub(crate) struct OkxLiquidationDetailDto {
    #[serde(rename = "posSide")]
    pub pos_side: SmolStr,
    #[serde(default, rename = "side")]
    pub side: SmolStr,
    #[serde(rename = "bkPx")]
    pub bk_px: SmolStr,
    #[serde(rename = "sz")]
    pub sz: SmolStr,
    #[serde(rename = "ts")]
    pub ts: SmolStr,
}

#[derive(Serialize)]
pub(crate) struct OkxWsOpRequest<'a> {
    #[serde(rename = "id")]
    pub id: SmolStr,
    #[serde(rename = "op")]
    pub op: &'static str,
    #[serde(rename = "args")]
    pub args: [OkxWsArg<'a>; 1],
}

#[derive(Serialize)]
pub(crate) struct OkxWsArg<'a> {
    #[serde(rename = "channel")]
    pub channel: &'a str,
    #[serde(rename = "instId", skip_serializing_if = "Option::is_none")]
    pub inst_id: Option<&'a str>,
    #[serde(rename = "instType", skip_serializing_if = "Option::is_none")]
    pub inst_type: Option<&'a str>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsPushArg {
    #[serde(rename = "channel")]
    pub channel: SmolStr,
    #[serde(default, rename = "instId")]
    pub inst_id: Option<SmolStr>,
    #[serde(default, rename = "instType")]
    pub inst_type: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsHeader {
    #[serde(default, rename = "id")]
    pub id: Option<SmolStr>,
    #[serde(default, rename = "event")]
    pub event: Option<SmolStr>,
    #[serde(default, rename = "arg")]
    pub arg: Option<OkxWsPushArg>,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: serde::Deserialize<'de>"))]
pub(crate) struct OkxWsPush<T> {
    #[serde(default = "Vec::new", rename = "data")]
    pub data: Vec<T>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsBookPush {
    #[serde(default, rename = "action")]
    pub action: Option<SmolStr>,
    #[serde(default, rename = "data")]
    pub data: Vec<OkxWsBookDto>,
}
