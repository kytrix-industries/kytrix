use std::io::Read;

use ahash::AHashMap;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use flate2::read::DeflateDecoder;
use market_model::{error::MarketError, market::TradeSide};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use smol_str::SmolStr;

#[derive(Clone, Copy)]
pub(crate) struct WireDecimal(pub Decimal);

impl<'de> Deserialize<'de> for WireDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = SmolStr::deserialize(deserializer)?;
        parse_decimal(raw.as_str())
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("invalid hyperliquid decimal"))
    }
}

#[derive(Clone, Copy, Deserialize)]
pub(crate) enum WireTradeSide {
    #[serde(rename = "B")]
    Buy,
    #[serde(rename = "A")]
    Sell,
}

impl WireTradeSide {
    pub(crate) const fn into_trade_side(self) -> TradeSide {
        match self {
            Self::Buy => TradeSide::Buy,
            Self::Sell => TradeSide::Sell,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct InfoTypeReq {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

#[derive(Serialize)]
pub(crate) struct InfoDexReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub dex: Option<&'a str>,
}

#[derive(Serialize)]
pub(crate) struct InfoCoinReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "coin")]
    pub coin: &'a str,
}

#[derive(Serialize)]
pub(crate) struct CandleSnapshotReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "req")]
    pub req: CandleSnapshotInner<'a>,
}

#[derive(Serialize)]
pub(crate) struct CandleSnapshotInner<'a> {
    #[serde(rename = "coin")]
    pub coin: &'a str,
    #[serde(rename = "interval")]
    pub interval: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime")]
    pub end_time: i64,
}

#[derive(Serialize)]
pub(crate) struct InfoUserReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub dex: Option<&'a str>,
}

#[derive(Serialize)]
pub(crate) struct InfoUserFillsReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "aggregateByTime")]
    pub aggregate_by_time: bool,
}

#[derive(Serialize)]
pub(crate) struct InfoUserFillsByTimeReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime")]
    pub end_time: i64,
    #[serde(rename = "aggregateByTime")]
    pub aggregate_by_time: bool,
}

#[derive(Serialize)]
pub(crate) struct InfoUserLedgerReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpMeta {
    #[serde(rename = "universe")]
    pub universe: Vec<WirePerpAsset>,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpAsset {
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "szDecimals")]
    pub sz_decimals: u32,
    #[serde(default, rename = "isDelisted")]
    pub is_delisted: bool,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpDex {
    #[serde(rename = "name")]
    pub name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotMeta {
    #[serde(rename = "tokens")]
    pub tokens: Vec<WireSpotToken>,
    #[serde(rename = "universe")]
    pub universe: Vec<WireSpotPair>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotToken {
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "szDecimals")]
    pub sz_decimals: u32,
    #[serde(rename = "index")]
    pub index: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotPair {
    #[serde(rename = "tokens")]
    pub tokens: [u32; 2],
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "index")]
    pub index: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeMeta {
    #[serde(default, rename = "outcomes")]
    pub outcomes: Vec<WireOutcome>,
    #[serde(default, rename = "questions")]
    pub questions: Vec<WireOutcomeQuestion>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcome {
    #[serde(rename = "outcome")]
    pub outcome: u64,
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(default, rename = "description")]
    pub description: SmolStr,
    #[serde(default, rename = "sideSpecs")]
    pub side_specs: Vec<WireOutcomeSideSpec>,
    #[serde(default, rename = "quoteToken")]
    pub quote_token: Option<SmolStr>,
    #[serde(default, rename = "venue")]
    pub venue: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeSideSpec {
    #[serde(rename = "name")]
    pub name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeQuestion {
    #[serde(rename = "question")]
    pub question: u64,
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(default, rename = "description")]
    pub description: SmolStr,
    #[serde(default, rename = "fallbackOutcome")]
    pub fallback_outcome: Option<u64>,
    #[serde(default, rename = "namedOutcomes")]
    pub named_outcomes: Vec<u64>,
    #[serde(default, rename = "settledNamedOutcomes")]
    pub settled_named_outcomes: Vec<u64>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeTemplates {
    #[serde(default, rename = "templates")]
    pub templates: Vec<WireOutcomeTemplate>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeTemplate {
    #[serde(rename = "id")]
    pub id: u64,
    #[serde(rename = "name")]
    pub name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireAssetCtx {
    #[serde(default, rename = "coin")]
    pub coin: Option<SmolStr>,
    #[serde(rename = "prevDayPx")]
    pub prev_day_px: WireDecimal,
    #[serde(rename = "markPx")]
    pub mark_px: WireDecimal,
    #[serde(default, rename = "midPx")]
    pub mid_px: Option<WireDecimal>,
    #[serde(default, rename = "oraclePx")]
    pub oracle_px: Option<WireDecimal>,
    #[serde(default, rename = "dayBaseVlm")]
    pub day_base_vlm: Option<WireDecimal>,
    #[serde(default, rename = "dayNtlVlm")]
    pub day_ntl_vlm: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireCandle {
    #[serde(rename = "t")]
    pub open_time: UnixMillis,
    #[serde(rename = "T")]
    pub close_time: UnixMillis,
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "i")]
    pub interval: SmolStr,
    #[serde(rename = "o")]
    pub open: WireDecimal,
    #[serde(rename = "h")]
    pub high: WireDecimal,
    #[serde(rename = "l")]
    pub low: WireDecimal,
    #[serde(rename = "c")]
    pub close: WireDecimal,
    #[serde(rename = "v")]
    pub volume: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireL2Book {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "levels")]
    pub levels: [Vec<WireL2Level>; 2],
}

#[derive(Deserialize)]
pub(crate) struct WireL2Level {
    #[serde(rename = "px")]
    pub px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireTrade {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "px")]
    pub px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "tid")]
    pub tid: u64,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotClearinghouseState {
    #[serde(default, rename = "balances")]
    pub balances: Vec<WireSpotBalance>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotBalance {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "total")]
    pub total: WireDecimal,
    #[serde(rename = "hold")]
    pub hold: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireClearinghouseState {
    #[serde(default, rename = "assetPositions")]
    pub asset_positions: Vec<WireAssetPositionWrapper>,
}

#[derive(Deserialize)]
pub(crate) struct WireAssetPositionWrapper {
    #[serde(rename = "position")]
    pub position: WirePerpPosition,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpPosition {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "szi")]
    pub szi: WireDecimal,
    #[serde(default, rename = "entryPx")]
    pub entry_px: Option<WireDecimal>,
    #[serde(default, rename = "positionValue")]
    pub position_value: Option<WireDecimal>,
    #[serde(rename = "unrealizedPnl")]
    pub unrealized_pnl: WireDecimal,
    #[serde(default, rename = "liquidationPx")]
    pub liquidation_px: Option<WireDecimal>,
    #[serde(default, rename = "marginUsed")]
    pub margin_used: Option<WireDecimal>,
    #[serde(default, rename = "cumFunding")]
    pub cum_funding: Option<WireCumFunding>,
}

#[derive(Deserialize)]
pub(crate) struct WireCumFunding {
    #[serde(rename = "sinceOpen")]
    pub since_open: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireOpenOrder {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "limitPx")]
    pub limit_px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(default, rename = "origSz")]
    pub orig_sz: Option<WireDecimal>,
    #[serde(rename = "oid")]
    pub oid: u64,
    #[serde(rename = "timestamp")]
    pub timestamp: UnixMillis,
    #[serde(default, rename = "orderType")]
    pub order_type: Option<SmolStr>,
    #[serde(default, rename = "reduceOnly")]
    pub reduce_only: bool,
    #[serde(default, rename = "triggerPx")]
    pub trigger_px: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireHistoricalOrder {
    #[serde(rename = "order")]
    pub order: WireOpenOrder,
    #[serde(rename = "status")]
    pub status: SmolStr,
    #[serde(rename = "statusTimestamp")]
    pub status_timestamp: UnixMillis,
}

#[derive(Deserialize)]
pub(crate) struct WireFillLiquidation {
    #[serde(default, rename = "method")]
    pub method: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireUserFill {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "px")]
    pub px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "startPosition")]
    pub start_position: WireDecimal,
    #[serde(default, rename = "dir")]
    pub dir: Option<SmolStr>,
    #[serde(rename = "closedPnl")]
    pub closed_pnl: WireDecimal,
    #[serde(rename = "fee")]
    pub fee: WireDecimal,
    #[serde(default, rename = "feeToken")]
    pub fee_token: SmolStr,
    #[serde(rename = "tid")]
    pub tid: u64,
    #[serde(default, rename = "liquidation")]
    pub liquidation: Option<WireFillLiquidation>,
}

#[derive(Deserialize)]
pub(crate) struct WireLedgerUpdate {
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "hash")]
    pub hash: SmolStr,
    #[serde(rename = "delta")]
    pub delta: WireLedgerDelta,
}

#[derive(Deserialize)]
pub(crate) struct WireLedgerDelta {
    #[serde(rename = "type")]
    pub kind: SmolStr,
    #[serde(default, rename = "usdc")]
    pub usdc: Option<WireDecimal>,
    #[serde(default, rename = "usdcValue")]
    pub usdc_value: Option<WireDecimal>,
    #[serde(default, rename = "requestedUsd")]
    pub requested_usd: Option<WireDecimal>,
    #[serde(default, rename = "netWithdrawnUsd")]
    pub net_withdrawn_usd: Option<WireDecimal>,
    #[serde(default, rename = "token")]
    pub token: Option<SmolStr>,
    #[serde(default, rename = "coin")]
    pub coin: Option<SmolStr>,
    #[serde(default, rename = "amount")]
    pub amount: Option<WireDecimal>,
    #[serde(default, rename = "user")]
    pub user: Option<SmolStr>,
    #[serde(default, rename = "destination")]
    pub destination: Option<SmolStr>,
    #[serde(default, rename = "toPerp")]
    pub to_perp: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct WsSubMessage<T: Serialize> {
    #[serde(rename = "method")]
    pub method: &'static str,
    #[serde(rename = "subscription")]
    pub subscription: T,
}

#[derive(Serialize)]
pub(crate) struct WsCandleSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "coin")]
    pub coin: &'a str,
    #[serde(rename = "interval")]
    pub interval: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsCoinSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "coin")]
    pub coin: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsUserSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsSimpleSub {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

#[derive(Deserialize)]
pub(crate) struct WsChannelHeader {
    #[serde(rename = "channel")]
    pub channel: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WsEnvelope<T> {
    #[serde(rename = "data")]
    pub data: T,
}

pub(crate) fn matches_ws_channel(text: &str, expected: &[&str]) -> bool {
    serde_json::from_str::<WsChannelHeader>(text)
        .is_ok_and(|hdr| expected.contains(&hdr.channel.as_str()))
}

pub(crate) fn decode_ws_channel<T: DeserializeOwned>(text: &str, expected: &[&str]) -> Option<T> {
    if !matches_ws_channel(text, expected) {
        return None;
    }
    match serde_json::from_str::<WsEnvelope<T>>(text) {
        Ok(env) => Some(env.data),
        Err(_) => None,
    }
}

#[derive(Deserialize)]
pub(crate) struct WsActiveAssetCtxData {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "ctx")]
    pub ctx: WireAssetCtx,
}

#[derive(Deserialize)]
pub(crate) struct WsAllMidsData {
    #[serde(rename = "mids")]
    pub mids: AHashMap<SmolStr, SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserFillsData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(rename = "fills")]
    pub fills: Vec<WireUserFill>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserLedgerData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(rename = "nonFundingLedgerUpdates")]
    pub updates: Vec<WireLedgerUpdate>,
}

#[derive(Default)]
pub(crate) enum PatchField {
    #[default]
    Absent,
    Value(Option<SmolStr>),
}

fn deserialize_patch_field<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PatchField, D::Error> {
    Option::<SmolStr>::deserialize(deserializer).map(PatchField::Value)
}

#[derive(Deserialize)]
pub(crate) struct WireFastAssetCtxPatch {
    #[serde(
        default,
        rename = "markPx",
        deserialize_with = "deserialize_patch_field"
    )]
    pub mark_px: PatchField,
    #[serde(
        default,
        rename = "midPx",
        deserialize_with = "deserialize_patch_field"
    )]
    pub mid_px: PatchField,
}

pub(crate) fn decode_fast_asset_ctxs(
    encoded: &str,
    max_bytes: usize,
) -> Result<AHashMap<SmolStr, WireFastAssetCtxPatch>, MarketError> {
    let compressed = STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid fastAssetCtxs base64"),
        })?;
    let mut decoder = DeflateDecoder::new(compressed.as_slice());
    let mut raw = Vec::new();
    decoder
        .by_ref()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid fastAssetCtxs deflate stream"),
        })?;
    if raw.len() > max_bytes {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("fastAssetCtxs payload exceeds size limit"),
        });
    }
    serde_json::from_slice(&raw).map_err(|_| MarketError::Protocol {
        reason: SmolStr::new_static("invalid fastAssetCtxs json"),
    })
}
