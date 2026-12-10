use std::io::Read;

use ahash::AHashMap;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_core::{Decimal, UnixMillis, parse_decimal};
use flate2::read::DeflateDecoder;
use market_model::{MarketError, TradeSide};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use smol_str::SmolStr;

#[derive(Clone, Copy)]
pub(crate) struct WireDecimal(pub(crate) Decimal);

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
    pub(crate) kind: &'static str,
}

#[derive(Serialize)]
pub(crate) struct InfoDexReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub(crate) dex: Option<&'a str>,
}

#[derive(Serialize)]
pub(crate) struct InfoCoinReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "coin")]
    pub(crate) coin: &'a str,
}

#[derive(Serialize)]
pub(crate) struct CandleSnapshotReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "req")]
    pub(crate) req: CandleSnapshotInner<'a>,
}

#[derive(Serialize)]
pub(crate) struct CandleSnapshotInner<'a> {
    #[serde(rename = "coin")]
    pub(crate) coin: &'a str,
    #[serde(rename = "interval")]
    pub(crate) interval: &'a str,
    #[serde(rename = "startTime")]
    pub(crate) start_time: i64,
    #[serde(rename = "endTime")]
    pub(crate) end_time: i64,
}

#[derive(Serialize)]
pub(crate) struct InfoUserReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "user")]
    pub(crate) user: &'a str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub(crate) dex: Option<&'a str>,
}

#[derive(Serialize)]
pub(crate) struct InfoUserFillsReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "user")]
    pub(crate) user: &'a str,
    #[serde(rename = "aggregateByTime")]
    pub(crate) aggregate_by_time: bool,
}

#[derive(Serialize)]
pub(crate) struct InfoUserFillsByTimeReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "user")]
    pub(crate) user: &'a str,
    #[serde(rename = "startTime")]
    pub(crate) start_time: i64,
    #[serde(rename = "endTime")]
    pub(crate) end_time: i64,
    #[serde(rename = "aggregateByTime")]
    pub(crate) aggregate_by_time: bool,
}

#[derive(Serialize)]
pub(crate) struct InfoUserLedgerReq<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "user")]
    pub(crate) user: &'a str,
    #[serde(rename = "startTime")]
    pub(crate) start_time: i64,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpMeta {
    #[serde(rename = "universe")]
    pub(crate) universe: Vec<WirePerpAsset>,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpAsset {
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
    #[serde(rename = "szDecimals")]
    pub(crate) sz_decimals: u32,
    #[serde(default, rename = "isDelisted")]
    pub(crate) is_delisted: bool,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpDex {
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotMeta {
    #[serde(rename = "tokens")]
    pub(crate) tokens: Vec<WireSpotToken>,
    #[serde(rename = "universe")]
    pub(crate) universe: Vec<WireSpotPair>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotToken {
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
    #[serde(rename = "szDecimals")]
    pub(crate) sz_decimals: u32,
    #[serde(rename = "index")]
    pub(crate) index: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotPair {
    #[serde(rename = "tokens")]
    pub(crate) tokens: [u32; 2],
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
    #[serde(rename = "index")]
    pub(crate) index: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeMeta {
    #[serde(default, rename = "outcomes")]
    pub(crate) outcomes: Vec<WireOutcome>,
    #[serde(default, rename = "questions")]
    pub(crate) questions: Vec<WireOutcomeQuestion>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcome {
    #[serde(rename = "outcome")]
    pub(crate) outcome: u64,
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
    #[serde(default, rename = "description")]
    pub(crate) description: SmolStr,
    #[serde(default, rename = "sideSpecs")]
    pub(crate) side_specs: Vec<WireOutcomeSideSpec>,
    #[serde(default, rename = "quoteToken")]
    pub(crate) quote_token: Option<SmolStr>,
    #[serde(default, rename = "venue")]
    pub(crate) venue: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeSideSpec {
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeQuestion {
    #[serde(rename = "question")]
    pub(crate) question: u64,
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
    #[serde(default, rename = "description")]
    pub(crate) description: SmolStr,
    #[serde(default, rename = "fallbackOutcome")]
    pub(crate) fallback_outcome: Option<u64>,
    #[serde(default, rename = "namedOutcomes")]
    pub(crate) named_outcomes: Vec<u64>,
    #[serde(default, rename = "settledNamedOutcomes")]
    pub(crate) settled_named_outcomes: Vec<u64>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeTemplates {
    #[serde(default, rename = "templates")]
    pub(crate) templates: Vec<WireOutcomeTemplate>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeTemplate {
    #[serde(rename = "id")]
    pub(crate) id: u64,
    #[serde(rename = "name")]
    pub(crate) name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireAssetCtx {
    #[serde(default, rename = "coin")]
    pub(crate) coin: Option<SmolStr>,
    #[serde(rename = "prevDayPx")]
    pub(crate) prev_day_px: WireDecimal,
    #[serde(rename = "markPx")]
    pub(crate) mark_px: WireDecimal,
    #[serde(default, rename = "midPx")]
    pub(crate) mid_px: Option<WireDecimal>,
    #[serde(default, rename = "oraclePx")]
    pub(crate) oracle_px: Option<WireDecimal>,
    #[serde(default, rename = "dayBaseVlm")]
    pub(crate) day_base_vlm: Option<WireDecimal>,
    #[serde(default, rename = "dayNtlVlm")]
    pub(crate) day_ntl_vlm: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireCandle {
    #[serde(rename = "t")]
    pub(crate) open_time: UnixMillis,
    #[serde(rename = "T")]
    pub(crate) close_time: UnixMillis,
    #[serde(rename = "s")]
    pub(crate) symbol: SmolStr,
    #[serde(rename = "i")]
    pub(crate) interval: SmolStr,
    #[serde(rename = "o")]
    pub(crate) open: WireDecimal,
    #[serde(rename = "h")]
    pub(crate) high: WireDecimal,
    #[serde(rename = "l")]
    pub(crate) low: WireDecimal,
    #[serde(rename = "c")]
    pub(crate) close: WireDecimal,
    #[serde(rename = "v")]
    pub(crate) volume: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireL2Book {
    #[serde(rename = "coin")]
    pub(crate) coin: SmolStr,
    #[serde(rename = "time")]
    pub(crate) time: UnixMillis,
    #[serde(rename = "levels")]
    pub(crate) levels: [Vec<WireL2Level>; 2],
}

#[derive(Deserialize)]
pub(crate) struct WireL2Level {
    #[serde(rename = "px")]
    pub(crate) px: WireDecimal,
    #[serde(rename = "sz")]
    pub(crate) sz: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireTrade {
    #[serde(rename = "coin")]
    pub(crate) coin: SmolStr,
    #[serde(rename = "side")]
    pub(crate) side: WireTradeSide,
    #[serde(rename = "px")]
    pub(crate) px: WireDecimal,
    #[serde(rename = "sz")]
    pub(crate) sz: WireDecimal,
    #[serde(rename = "time")]
    pub(crate) time: UnixMillis,
    #[serde(rename = "tid")]
    pub(crate) tid: u64,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotClearinghouseState {
    #[serde(default, rename = "balances")]
    pub(crate) balances: Vec<WireSpotBalance>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotBalance {
    #[serde(rename = "coin")]
    pub(crate) coin: SmolStr,
    #[serde(rename = "total")]
    pub(crate) total: WireDecimal,
    #[serde(rename = "hold")]
    pub(crate) hold: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireClearinghouseState {
    #[serde(default, rename = "assetPositions")]
    pub(crate) asset_positions: Vec<WireAssetPositionWrapper>,
}

#[derive(Deserialize)]
pub(crate) struct WireAssetPositionWrapper {
    #[serde(rename = "position")]
    pub(crate) position: WirePerpPosition,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpPosition {
    #[serde(rename = "coin")]
    pub(crate) coin: SmolStr,
    #[serde(rename = "szi")]
    pub(crate) szi: WireDecimal,
    #[serde(default, rename = "entryPx")]
    pub(crate) entry_px: Option<WireDecimal>,
    #[serde(default, rename = "positionValue")]
    pub(crate) position_value: Option<WireDecimal>,
    #[serde(rename = "unrealizedPnl")]
    pub(crate) unrealized_pnl: WireDecimal,
    #[serde(default, rename = "liquidationPx")]
    pub(crate) liquidation_px: Option<WireDecimal>,
    #[serde(default, rename = "marginUsed")]
    pub(crate) margin_used: Option<WireDecimal>,
    #[serde(default, rename = "cumFunding")]
    pub(crate) cum_funding: Option<WireCumFunding>,
}

#[derive(Deserialize)]
pub(crate) struct WireCumFunding {
    #[serde(rename = "sinceOpen")]
    pub(crate) since_open: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireOpenOrder {
    #[serde(rename = "coin")]
    pub(crate) coin: SmolStr,
    #[serde(rename = "side")]
    pub(crate) side: WireTradeSide,
    #[serde(rename = "limitPx")]
    pub(crate) limit_px: WireDecimal,
    #[serde(rename = "sz")]
    pub(crate) sz: WireDecimal,
    #[serde(default, rename = "origSz")]
    pub(crate) orig_sz: Option<WireDecimal>,
    #[serde(rename = "oid")]
    pub(crate) oid: u64,
    #[serde(rename = "timestamp")]
    pub(crate) timestamp: UnixMillis,
    #[serde(default, rename = "orderType")]
    pub(crate) order_type: Option<SmolStr>,
    #[serde(default, rename = "reduceOnly")]
    pub(crate) reduce_only: bool,
    #[serde(default, rename = "triggerPx")]
    pub(crate) trigger_px: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireHistoricalOrder {
    #[serde(rename = "order")]
    pub(crate) order: WireOpenOrder,
    #[serde(rename = "status")]
    pub(crate) status: SmolStr,
    #[serde(rename = "statusTimestamp")]
    pub(crate) status_timestamp: UnixMillis,
}

#[derive(Deserialize)]
pub(crate) struct WireFillLiquidation {
    #[serde(default, rename = "method")]
    pub(crate) method: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireUserFill {
    #[serde(rename = "coin")]
    pub(crate) coin: SmolStr,
    #[serde(rename = "px")]
    pub(crate) px: WireDecimal,
    #[serde(rename = "sz")]
    pub(crate) sz: WireDecimal,
    #[serde(rename = "side")]
    pub(crate) side: WireTradeSide,
    #[serde(rename = "time")]
    pub(crate) time: UnixMillis,
    #[serde(rename = "startPosition")]
    pub(crate) start_position: WireDecimal,
    #[serde(default, rename = "dir")]
    pub(crate) dir: Option<SmolStr>,
    #[serde(rename = "closedPnl")]
    pub(crate) closed_pnl: WireDecimal,
    #[serde(rename = "fee")]
    pub(crate) fee: WireDecimal,
    #[serde(default, rename = "feeToken")]
    pub(crate) fee_token: SmolStr,
    #[serde(rename = "tid")]
    pub(crate) tid: u64,
    #[serde(default, rename = "liquidation")]
    pub(crate) liquidation: Option<WireFillLiquidation>,
}

#[derive(Deserialize)]
pub(crate) struct WireLedgerUpdate {
    #[serde(rename = "time")]
    pub(crate) time: UnixMillis,
    #[serde(rename = "hash")]
    pub(crate) hash: SmolStr,
    #[serde(rename = "delta")]
    pub(crate) delta: WireLedgerDelta,
}

#[derive(Deserialize)]
pub(crate) struct WireLedgerDelta {
    #[serde(rename = "type")]
    pub(crate) kind: SmolStr,
    #[serde(default, rename = "usdc")]
    pub(crate) usdc: Option<WireDecimal>,
    #[serde(default, rename = "usdcValue")]
    pub(crate) usdc_value: Option<WireDecimal>,
    #[serde(default, rename = "requestedUsd")]
    pub(crate) requested_usd: Option<WireDecimal>,
    #[serde(default, rename = "netWithdrawnUsd")]
    pub(crate) net_withdrawn_usd: Option<WireDecimal>,
    #[serde(default, rename = "token")]
    pub(crate) token: Option<SmolStr>,
    #[serde(default, rename = "coin")]
    pub(crate) coin: Option<SmolStr>,
    #[serde(default, rename = "amount")]
    pub(crate) amount: Option<WireDecimal>,
    #[serde(default, rename = "user")]
    pub(crate) user: Option<SmolStr>,
    #[serde(default, rename = "destination")]
    pub(crate) destination: Option<SmolStr>,
    #[serde(default, rename = "toPerp")]
    pub(crate) to_perp: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct WsSubMessage<T: Serialize> {
    #[serde(rename = "method")]
    pub(crate) method: &'static str,
    #[serde(rename = "subscription")]
    pub(crate) subscription: T,
}

#[derive(Serialize)]
pub(crate) struct WsCandleSub<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "coin")]
    pub(crate) coin: &'a str,
    #[serde(rename = "interval")]
    pub(crate) interval: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsCoinSub<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "coin")]
    pub(crate) coin: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsUserSub<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(rename = "user")]
    pub(crate) user: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsSimpleSub {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
}

#[derive(Deserialize)]
pub(crate) struct WsChannelHeader {
    #[serde(rename = "channel")]
    pub(crate) channel: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WsEnvelope<T> {
    #[serde(rename = "data")]
    pub(crate) data: T,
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
    pub(crate) coin: SmolStr,
    #[serde(rename = "ctx")]
    pub(crate) ctx: WireAssetCtx,
}

#[derive(Deserialize)]
pub(crate) struct WsAllMidsData {
    #[serde(rename = "mids")]
    pub(crate) mids: AHashMap<SmolStr, SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserFillsData {
    #[serde(default, rename = "isSnapshot")]
    pub(crate) is_snapshot: bool,
    #[serde(rename = "user")]
    pub(crate) user: SmolStr,
    #[serde(rename = "fills")]
    pub(crate) fills: Vec<WireUserFill>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserLedgerData {
    #[serde(default, rename = "isSnapshot")]
    pub(crate) is_snapshot: bool,
    #[serde(rename = "user")]
    pub(crate) user: SmolStr,
    #[serde(rename = "nonFundingLedgerUpdates")]
    pub(crate) updates: Vec<WireLedgerUpdate>,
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
    pub(crate) mark_px: PatchField,
    #[serde(
        default,
        rename = "midPx",
        deserialize_with = "deserialize_patch_field"
    )]
    pub(crate) mid_px: PatchField,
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
