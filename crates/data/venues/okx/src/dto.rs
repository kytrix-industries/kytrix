use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: serde::Deserialize<'de>"))]
pub(crate) struct OkxEnvelope<T> {
    #[serde(default = "Vec::new", rename = "data")]
    pub(crate) data: Vec<T>,
}

#[derive(Deserialize)]
pub(crate) struct OkxErrorEnvelope {
    #[serde(rename = "code")]
    pub(crate) code: SmolStr,
    #[serde(default, rename = "msg")]
    pub(crate) msg: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct OkxInstrumentDto {
    #[serde(rename = "instId")]
    pub(crate) inst_id: SmolStr,
    #[serde(default, rename = "baseCcy")]
    pub(crate) base_ccy: SmolStr,
    #[serde(default, rename = "quoteCcy")]
    pub(crate) quote_ccy: SmolStr,
    #[serde(default, rename = "settleCcy")]
    pub(crate) settle_ccy: SmolStr,
    #[serde(default, rename = "tickSz")]
    pub(crate) tick_sz: SmolStr,
    #[serde(default, rename = "lotSz")]
    pub(crate) lot_sz: SmolStr,
    #[serde(default, rename = "ctVal")]
    pub(crate) ct_val: SmolStr,
    #[serde(default, rename = "ctMult")]
    pub(crate) ct_mult: SmolStr,
    #[serde(default, rename = "ctType")]
    pub(crate) ct_type: SmolStr,
    #[serde(default, rename = "uly")]
    pub(crate) uly: SmolStr,
    #[serde(default, rename = "instFamily")]
    pub(crate) inst_family: SmolStr,
    #[serde(default, rename = "state")]
    pub(crate) state: SmolStr,
}

pub(crate) type OkxCandleRow = [SmolStr; 9];
pub(crate) type OkxBookLevelRow = [SmolStr; 4];
pub(crate) type OkxOpenInterestRow = [SmolStr; 4];
pub(crate) type OkxRatioRow = [SmolStr; 2];
pub(crate) type OkxTakerVolumeRow = [SmolStr; 3];

#[derive(Deserialize)]
pub(crate) struct OkxRestBookDto {
    #[serde(rename = "seqId")]
    pub(crate) seq_id: u64,
    #[serde(rename = "ts")]
    pub(crate) ts: SmolStr,
    #[serde(default, rename = "bids")]
    pub(crate) bids: Vec<OkxBookLevelRow>,
    #[serde(default, rename = "asks")]
    pub(crate) asks: Vec<OkxBookLevelRow>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsBookDto {
    #[serde(rename = "seqId")]
    pub(crate) seq_id: u64,
    #[serde(default, rename = "prevSeqId")]
    pub(crate) prev_seq_id: Option<i64>,
    #[serde(rename = "ts")]
    pub(crate) ts: SmolStr,
    #[serde(default, rename = "bids")]
    pub(crate) bids: Vec<OkxBookLevelRow>,
    #[serde(default, rename = "asks")]
    pub(crate) asks: Vec<OkxBookLevelRow>,
}

#[derive(Deserialize)]
pub(crate) struct OkxTradeDto {
    #[serde(rename = "tradeId")]
    pub(crate) trade_id: SmolStr,
    #[serde(rename = "ts")]
    pub(crate) ts: SmolStr,
    #[serde(rename = "px")]
    pub(crate) px: SmolStr,
    #[serde(rename = "sz")]
    pub(crate) sz: SmolStr,
    #[serde(rename = "side")]
    pub(crate) side: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct OkxTickerDto {
    #[serde(rename = "instId")]
    pub(crate) inst_id: SmolStr,
    #[serde(rename = "ts")]
    pub(crate) ts: SmolStr,
    #[serde(rename = "open24h")]
    pub(crate) open_24h: SmolStr,
    #[serde(default, rename = "high24h")]
    pub(crate) high_24h: SmolStr,
    #[serde(default, rename = "low24h")]
    pub(crate) low_24h: SmolStr,
    #[serde(rename = "last")]
    pub(crate) last: SmolStr,
    #[serde(rename = "vol24h")]
    pub(crate) vol_24h: SmolStr,
    #[serde(rename = "volCcy24h")]
    pub(crate) vol_ccy_24h: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct OkxLiquidationDto {
    #[serde(rename = "instId")]
    pub(crate) inst_id: SmolStr,
    #[serde(default, rename = "details")]
    pub(crate) details: Vec<OkxLiquidationDetailDto>,
}

#[derive(Deserialize)]
pub(crate) struct OkxLiquidationDetailDto {
    #[serde(rename = "posSide")]
    pub(crate) pos_side: SmolStr,
    #[serde(default, rename = "side")]
    pub(crate) side: SmolStr,
    #[serde(rename = "bkPx")]
    pub(crate) bk_px: SmolStr,
    #[serde(rename = "sz")]
    pub(crate) sz: SmolStr,
    #[serde(rename = "ts")]
    pub(crate) ts: SmolStr,
}

#[derive(Serialize)]
pub(crate) struct OkxWsOpRequest<'a> {
    #[serde(rename = "id")]
    pub(crate) id: SmolStr,
    #[serde(rename = "op")]
    pub(crate) op: &'static str,
    #[serde(rename = "args")]
    pub(crate) args: [OkxWsArg<'a>; 1],
}

#[derive(Serialize)]
pub(crate) struct OkxWsArg<'a> {
    #[serde(rename = "channel")]
    pub(crate) channel: &'a str,
    #[serde(rename = "instId", skip_serializing_if = "Option::is_none")]
    pub(crate) inst_id: Option<&'a str>,
    #[serde(rename = "instType", skip_serializing_if = "Option::is_none")]
    pub(crate) inst_type: Option<&'a str>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsPushArg {
    #[serde(rename = "channel")]
    pub(crate) channel: SmolStr,
    #[serde(default, rename = "instId")]
    pub(crate) inst_id: Option<SmolStr>,
    #[serde(default, rename = "instType")]
    pub(crate) inst_type: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsHeader {
    #[serde(default, rename = "id")]
    pub(crate) id: Option<SmolStr>,
    #[serde(default, rename = "event")]
    pub(crate) event: Option<SmolStr>,
    #[serde(default, rename = "arg")]
    pub(crate) arg: Option<OkxWsPushArg>,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: serde::Deserialize<'de>"))]
pub(crate) struct OkxWsPush<T> {
    #[serde(default = "Vec::new", rename = "data")]
    pub(crate) data: Vec<T>,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsBookPush {
    #[serde(default, rename = "action")]
    pub(crate) action: Option<SmolStr>,
    #[serde(default, rename = "data")]
    pub(crate) data: Vec<OkxWsBookDto>,
}
