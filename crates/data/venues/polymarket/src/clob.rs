use ahash::{AHashMap, AHashSet};
use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    error::MarketError,
    market::OrderBookLevel,
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionOrderBook, PredictionPricePoint,
        PredictionRange, PredictionSeries,
    },
};
use market_runtime::adapter::VenueContext;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::{
    adapter::validate_predict_route,
    http_client::{WireNumber, WireTimestamp, build_url, get_json, post_json},
};

const MAX_HISTORY_BATCH_SIZE: usize = 20;
const SECS_HOUR_1: i64 = 3_600;
const SECS_HOUR_6: i64 = 21_600;
const SECS_DAY_1: i64 = 86_400;
const SECS_WEEK_1: i64 = 604_800;

pub(crate) struct HistoryWindow {
    pub fidelity: u32,
    pub interval: Option<&'static str>,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
}

pub(crate) fn history_window(range: PredictionRange, now_secs: i64) -> HistoryWindow {
    match range {
        PredictionRange::Hour1 => HistoryWindow {
            fidelity: 1,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_HOUR_1)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Hour6 => HistoryWindow {
            fidelity: 5,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_HOUR_6)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Day1 => HistoryWindow {
            fidelity: 10,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_DAY_1)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Week1 => HistoryWindow {
            fidelity: 60,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_WEEK_1)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Month1 => HistoryWindow {
            fidelity: 60,
            interval: Some("1m"),
            start_ts: None,
            end_ts: None,
        },
        PredictionRange::All => HistoryWindow {
            fidelity: 720,
            interval: Some("max"),
            start_ts: None,
            end_ts: None,
        },
    }
}

#[derive(Serialize)]
struct BatchPricesHistoryRequest<'a> {
    #[serde(rename = "markets")]
    markets: &'a [SmolStr],
    #[serde(rename = "fidelity")]
    fidelity: u32,
    #[serde(rename = "interval", skip_serializing_if = "Option::is_none")]
    interval: Option<&'static str>,
    #[serde(rename = "start_ts", skip_serializing_if = "Option::is_none")]
    start_ts: Option<i64>,
    #[serde(rename = "end_ts", skip_serializing_if = "Option::is_none")]
    end_ts: Option<i64>,
}

#[derive(Deserialize)]
struct PriceHistoryPointDto {
    #[serde(rename = "t")]
    timestamp_secs: i64,
    #[serde(rename = "p")]
    price: WireNumber,
}

#[derive(Deserialize)]
struct BatchPricesHistoryResponse {
    #[serde(default, rename = "history")]
    history: AHashMap<SmolStr, Vec<PriceHistoryPointDto>>,
}

#[derive(Deserialize)]
pub(crate) struct ClobBookLevelDto {
    #[serde(rename = "price")]
    pub price: WireNumber,
    #[serde(rename = "size")]
    pub size: WireNumber,
}

#[derive(Deserialize)]
struct ClobBookResponse {
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
    #[serde(default, rename = "bids")]
    bids: Vec<ClobBookLevelDto>,
    #[serde(default, rename = "asks")]
    asks: Vec<ClobBookLevelDto>,
    #[serde(default, rename = "tick_size")]
    tick_size: Option<WireNumber>,
    #[serde(default, rename = "last_trade_price")]
    last_trade_price: Option<WireNumber>,
}

pub(crate) fn parse_snapshot_levels(
    raw: &[ClobBookLevelDto],
    descending: bool,
) -> Vec<OrderBookLevel> {
    let mut levels = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some(price) = entry.price.to_decimal().filter(|p| !p.is_sign_negative()) else {
            continue;
        };
        let Some(quantity) = entry.size.to_decimal().filter(|q| *q > Decimal::ZERO) else {
            continue;
        };
        levels.push(OrderBookLevel { price, quantity });
    }
    if descending {
        levels.sort_by_key(|level| std::cmp::Reverse(level.price));
    } else {
        levels.sort_by_key(|level| level.price);
    }
    levels
}

pub(crate) async fn fetch_prediction_series(
    ctx: &VenueContext,
    clob_http: &str,
    event: PredictionEventRef,
    legs: Vec<PredictionLegRef>,
    range: PredictionRange,
) -> Result<Vec<PredictionSeries>, MarketError> {
    validate_predict_route(&event.route)?;
    if legs.is_empty() {
        return Ok(Vec::new());
    }

    let mut seen = AHashSet::with_capacity(legs.len());
    let mut unique_tokens = Vec::with_capacity(legs.len());
    for leg in &legs {
        validate_predict_route(&leg.market.event.route)?;
        let token = leg.leg_id.trim();
        if token.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("prediction leg id must not be empty"),
            });
        }
        let token_id = SmolStr::new(token);
        if seen.insert(token_id.clone()) {
            unique_tokens.push(token_id);
        }
    }

    let now_secs = jiff::Timestamp::now().as_second();
    let window = history_window(range, now_secs);
    let url = build_url(clob_http, &["batch-prices-history"], &[])?;

    let mut points_by_token: AHashMap<SmolStr, Vec<PredictionPricePoint>> =
        AHashMap::with_capacity(unique_tokens.len());

    for chunk in unique_tokens.chunks(MAX_HISTORY_BATCH_SIZE) {
        let payload = BatchPricesHistoryRequest {
            markets: chunk,
            fidelity: window.fidelity,
            interval: window.interval,
            start_ts: window.start_ts,
            end_ts: window.end_ts,
        };
        let resp: BatchPricesHistoryResponse = post_json(ctx, url.clone(), &payload).await?;
        for (asset_id, raw_points) in resp.history {
            let mut points = Vec::with_capacity(raw_points.len());
            for pt in raw_points {
                let Some(timestamp) = UnixMillis::from_secs(pt.timestamp_secs) else {
                    continue;
                };
                let Some(probability) = pt.price.to_decimal().filter(|p| !p.is_sign_negative())
                else {
                    continue;
                };
                points.push(PredictionPricePoint {
                    timestamp,
                    probability,
                });
            }
            points.sort_by_key(|pt| pt.timestamp);
            points_by_token.insert(asset_id, points);
        }
    }

    let series = legs
        .into_iter()
        .map(|leg| {
            let points = points_by_token
                .get(leg.leg_id.trim())
                .cloned()
                .unwrap_or_default();
            PredictionSeries { leg, points }
        })
        .collect();
    Ok(series)
}

pub(crate) async fn fetch_prediction_order_book(
    ctx: &VenueContext,
    clob_http: &str,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<PredictionOrderBook, MarketError> {
    validate_predict_route(&event.route)?;
    validate_predict_route(&leg.market.event.route)?;
    let token = leg.leg_id.trim();
    if token.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("prediction leg id must not be empty"),
        });
    }

    let url = build_url(clob_http, &["book"], &[("token_id", token)])?;
    let resp: ClobBookResponse = get_json(ctx, url, true).await?;

    let timestamp = resp
        .timestamp
        .as_ref()
        .and_then(WireTimestamp::to_unix_millis)
        .ok_or_else(|| MarketError::Protocol {
            reason: SmolStr::new_static("missing or invalid polymarket order book timestamp"),
        })?;
    let tick_size = match resp.tick_size.as_ref() {
        Some(raw) => raw
            .to_decimal()
            .filter(|d| *d > Decimal::ZERO)
            .ok_or_else(|| MarketError::Protocol {
                reason: SmolStr::new_static("invalid polymarket order book tick size"),
            })?,
        None => Decimal::new(1, 2),
    };
    let last_trade_price = resp
        .last_trade_price
        .as_ref()
        .and_then(WireNumber::to_decimal)
        .filter(|p| !p.is_sign_negative());
    let bids = parse_snapshot_levels(&resp.bids, true);
    let asks = parse_snapshot_levels(&resp.asks, false);

    Ok(PredictionOrderBook {
        leg,
        tick_size,
        bids,
        asks,
        last_trade_price,
        timestamp,
    })
}
