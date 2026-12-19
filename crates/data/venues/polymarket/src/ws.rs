use std::{sync::Arc, time::Duration};

use ahash::{AHashMap, AHashSet};
use data_core::{
    decimal::Decimal,
    stream::{
        DataStream, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
};
use http::HeaderMap;
use market_model::{
    error::MarketError,
    market::OrderBookLevel,
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionOrderBookUpdate, PredictionPricePoint,
        PredictionSeries,
    },
    venue::{POLYMARKET_PREDICT, VenueId},
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{KeepaliveSpec, WsConnKey, WsSession},
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;

use crate::{
    adapter::validate_predict_route,
    clob::{ClobBookLevelDto, parse_snapshot_levels},
    http_client::{POLYMARKET_ROUTE_KEY, WireNumber, WireTimestamp},
};

pub(crate) const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const WS_STREAM_CAPACITY: usize = 256;

#[derive(Default)]
struct TrackerState {
    epoch: u64,
    counts: AHashMap<SmolStr, usize>,
}

#[derive(Default)]
pub(crate) struct AssetRefTracker {
    state: Mutex<TrackerState>,
}

impl AssetRefTracker {
    pub(crate) fn acquire(&self, assets: &[SmolStr]) -> u64 {
        let mut state = self.state.lock();
        for asset in assets {
            *state.counts.entry(asset.clone()).or_insert(0) += 1;
        }
        state.epoch
    }

    pub(crate) fn release(&self, epoch: u64, assets: &[SmolStr]) -> Vec<SmolStr> {
        let mut state = self.state.lock();
        if state.epoch != epoch {
            return Vec::new();
        }
        let mut unsub = Vec::new();
        for asset in assets {
            if let Some(count) = state.counts.get_mut(asset) {
                *count -= 1;
                if *count == 0 {
                    state.counts.remove(asset);
                    unsub.push(asset.clone());
                }
            }
        }
        unsub
    }

    pub(crate) fn clear(&self) {
        let mut state = self.state.lock();
        state.epoch = state.epoch.wrapping_add(1);
        state.counts.clear();
    }
}

#[derive(Serialize)]
struct WsSubscribePayload<'a> {
    #[serde(rename = "assets_ids")]
    assets_ids: &'a [SmolStr],
    #[serde(rename = "type")]
    channel_type: &'static str,
    #[serde(rename = "operation")]
    operation: &'static str,
    #[serde(rename = "custom_feature_enabled")]
    custom_feature_enabled: bool,
}

#[derive(Serialize)]
struct WsUnsubscribePayload<'a> {
    #[serde(rename = "assets_ids")]
    assets_ids: &'a [SmolStr],
    #[serde(rename = "operation")]
    operation: &'static str,
}

#[derive(Deserialize)]
struct WsPriceChangeDto {
    #[serde(default, rename = "asset_id")]
    asset_id: SmolStr,
    #[serde(default, rename = "price")]
    price: Option<WireNumber>,
    #[serde(default, rename = "size")]
    size: Option<WireNumber>,
    #[serde(default, rename = "side")]
    side: SmolStr,
    #[serde(default, rename = "best_bid")]
    best_bid: Option<WireNumber>,
    #[serde(default, rename = "best_ask")]
    best_ask: Option<WireNumber>,
}

#[derive(Deserialize)]
pub(crate) struct WsEventDto {
    #[serde(default, rename = "event_type")]
    event_type: SmolStr,
    #[serde(default, rename = "asset_id")]
    asset_id: Option<SmolStr>,
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
    #[serde(default, rename = "bids")]
    bids: Vec<ClobBookLevelDto>,
    #[serde(default, rename = "asks")]
    asks: Vec<ClobBookLevelDto>,
    #[serde(default, rename = "price_changes")]
    price_changes: Vec<WsPriceChangeDto>,
    #[serde(default, rename = "best_bid")]
    best_bid: Option<WireNumber>,
    #[serde(default, rename = "best_ask")]
    best_ask: Option<WireNumber>,
    #[serde(default, rename = "new_tick_size")]
    new_tick_size: Option<WireNumber>,
    #[serde(default, rename = "price")]
    price: Option<WireNumber>,
    #[serde(default, rename = "last_trade_price")]
    last_trade_price: Option<WireNumber>,
}

pub(crate) fn encode_subscribe(assets_ids: &[SmolStr]) -> WsMessage {
    let payload = WsSubscribePayload {
        assets_ids,
        channel_type: "market",
        operation: "subscribe",
        custom_feature_enabled: true,
    };
    let text = serde_json::to_string(&payload).expect("ws subscribe serialization is infallible");
    WsMessage::Text(SmolStr::new(text))
}

pub(crate) fn encode_unsubscribe(assets_ids: &[SmolStr]) -> WsMessage {
    let payload = WsUnsubscribePayload {
        assets_ids,
        operation: "unsubscribe",
    };
    let text = serde_json::to_string(&payload).expect("ws unsubscribe serialization is infallible");
    WsMessage::Text(SmolStr::new(text))
}

pub(crate) fn parse_ws_events(text: &str) -> Vec<WsEventDto> {
    let trimmed = text.trim();
    match trimmed.as_bytes().first() {
        Some(b'[') => serde_json::from_str::<Vec<WsEventDto>>(trimmed).unwrap_or_default(),
        Some(b'{') => serde_json::from_str::<WsEventDto>(trimmed)
            .map(|ev| vec![ev])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(crate) fn midpoint_probability(
    best_bid: Option<Decimal>,
    best_ask: Option<Decimal>,
) -> Option<Decimal> {
    match (best_bid, best_ask) {
        (Some(bid), Some(ask)) => Some((bid + ask) / Decimal::TWO),
        (Some(bid), None) => Some(bid),
        (None, Some(ask)) => Some(ask),
        (None, None) => None,
    }
}

fn non_negative_wire(field: Option<&WireNumber>) -> Option<Decimal> {
    field
        .and_then(WireNumber::to_decimal)
        .filter(|d| !d.is_sign_negative())
}

pub(crate) fn decode_order_book_updates(
    text: &str,
    target_asset: &str,
) -> Vec<PredictionOrderBookUpdate> {
    let events = parse_ws_events(text);
    let mut updates = Vec::new();
    for event in events {
        let Some(timestamp) = event
            .timestamp
            .as_ref()
            .and_then(WireTimestamp::to_unix_millis)
        else {
            continue;
        };
        match event.event_type.as_str() {
            "book" => {
                if event.asset_id.as_deref() != Some(target_asset) {
                    continue;
                }
                let bids = parse_snapshot_levels(&event.bids, true);
                let asks = parse_snapshot_levels(&event.asks, false);
                updates.push(PredictionOrderBookUpdate::Replace {
                    bids,
                    asks,
                    timestamp,
                });
                if let Some(price) = non_negative_wire(event.last_trade_price.as_ref()) {
                    updates.push(PredictionOrderBookUpdate::LastTrade { price, timestamp });
                }
            }
            "price_change" => {
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for change in &event.price_changes {
                    if change.asset_id.as_str() != target_asset {
                        continue;
                    }
                    let Some(price) = non_negative_wire(change.price.as_ref()) else {
                        continue;
                    };
                    let Some(quantity) = non_negative_wire(change.size.as_ref()) else {
                        continue;
                    };
                    let level = OrderBookLevel { price, quantity };
                    if change.side.eq_ignore_ascii_case("buy") {
                        bids.push(level);
                    } else if change.side.eq_ignore_ascii_case("sell") {
                        asks.push(level);
                    }
                }
                if !bids.is_empty() || !asks.is_empty() {
                    updates.push(PredictionOrderBookUpdate::Levels {
                        bids,
                        asks,
                        timestamp,
                    });
                }
            }
            "tick_size_change" => {
                if event.asset_id.as_deref() != Some(target_asset) {
                    continue;
                }
                if let Some(tick_size) = event
                    .new_tick_size
                    .as_ref()
                    .and_then(WireNumber::to_decimal)
                    .filter(|d| *d > Decimal::ZERO)
                {
                    updates.push(PredictionOrderBookUpdate::TickSize {
                        tick_size,
                        timestamp,
                    });
                }
            }
            "last_trade_price" => {
                if event.asset_id.as_deref() != Some(target_asset) {
                    continue;
                }
                if let Some(price) = non_negative_wire(event.price.as_ref()) {
                    updates.push(PredictionOrderBookUpdate::LastTrade { price, timestamp });
                }
            }
            _ => {}
        }
    }
    updates
}

pub(crate) fn decode_series_updates(
    text: &str,
    legs: &[PredictionLegRef],
    leg_index: &AHashMap<SmolStr, usize>,
) -> Vec<PredictionSeries> {
    let events = parse_ws_events(text);
    if events.is_empty() {
        return Vec::new();
    }
    let mut per_leg: Vec<Vec<PredictionPricePoint>> = vec![Vec::new(); legs.len()];
    for event in events {
        let Some(timestamp) = event
            .timestamp
            .as_ref()
            .and_then(WireTimestamp::to_unix_millis)
        else {
            continue;
        };
        match event.event_type.as_str() {
            "best_bid_ask" => {
                let Some(&idx) = event.asset_id.as_deref().and_then(|id| leg_index.get(id)) else {
                    continue;
                };
                let bid = non_negative_wire(event.best_bid.as_ref());
                let ask = non_negative_wire(event.best_ask.as_ref());
                if let Some(probability) = midpoint_probability(bid, ask) {
                    per_leg[idx].push(PredictionPricePoint {
                        timestamp,
                        probability,
                    });
                }
            }
            "price_change" => {
                for change in &event.price_changes {
                    let Some(&idx) = leg_index.get(change.asset_id.as_str()) else {
                        continue;
                    };
                    let bid = non_negative_wire(change.best_bid.as_ref());
                    let ask = non_negative_wire(change.best_ask.as_ref());
                    if let Some(probability) = midpoint_probability(bid, ask) {
                        per_leg[idx].push(PredictionPricePoint {
                            timestamp,
                            probability,
                        });
                    }
                }
            }
            "last_trade_price" => {
                let Some(&idx) = event.asset_id.as_deref().and_then(|id| leg_index.get(id)) else {
                    continue;
                };
                if let Some(probability) = non_negative_wire(event.price.as_ref()) {
                    per_leg[idx].push(PredictionPricePoint {
                        timestamp,
                        probability,
                    });
                }
            }
            "book" => {
                let Some(&idx) = event.asset_id.as_deref().and_then(|id| leg_index.get(id)) else {
                    continue;
                };
                let bids = parse_snapshot_levels(&event.bids, true);
                let asks = parse_snapshot_levels(&event.asks, false);
                let best_bid = bids.first().map(|l| l.price);
                let best_ask = asks.first().map(|l| l.price);
                let prob = midpoint_probability(best_bid, best_ask)
                    .or_else(|| non_negative_wire(event.last_trade_price.as_ref()));
                if let Some(probability) = prob {
                    per_leg[idx].push(PredictionPricePoint {
                        timestamp,
                        probability,
                    });
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (idx, points) in per_leg.into_iter().enumerate() {
        if !points.is_empty() {
            out.push(PredictionSeries {
                leg: legs[idx].clone(),
                points,
            });
        }
    }
    out
}

pub(crate) enum WsStreamSink {
    Series {
        legs: Vec<PredictionLegRef>,
        leg_index: AHashMap<SmolStr, usize>,
        producer: StreamProducer<Vec<PredictionSeries>>,
    },
    OrderBook {
        target_asset: SmolStr,
        producer: StreamProducer<Vec<PredictionOrderBookUpdate>>,
    },
}

impl WsStreamSink {
    fn cancel_token(&self) -> CancellationToken {
        match self {
            Self::Series { producer, .. } => producer.cancel_token(),
            Self::OrderBook { producer, .. } => producer.cancel_token(),
        }
    }

    fn set_state(&self, state: StreamState) {
        match self {
            Self::Series { producer, .. } => producer.set_state(state),
            Self::OrderBook { producer, .. } => producer.set_state(state),
        }
    }

    fn mark_gap(&self) {
        match self {
            Self::Series { producer, .. } => producer.mark_gap(),
            Self::OrderBook { producer, .. } => producer.mark_gap(),
        }
    }

    fn close(self, reason: StreamCloseReason) {
        match self {
            Self::Series { producer, .. } => producer.close(reason),
            Self::OrderBook { producer, .. } => producer.close(reason),
        }
    }

    fn push_text(&self, text: &str) {
        match self {
            Self::Series {
                legs,
                leg_index,
                producer,
            } => {
                let items = decode_series_updates(text, legs, leg_index);
                if !items.is_empty() {
                    let _ = producer.try_push(items);
                }
            }
            Self::OrderBook {
                target_asset,
                producer,
            } => {
                let items = decode_order_book_updates(text, target_asset.as_str());
                if !items.is_empty() {
                    let _ = producer.try_push(items);
                }
            }
        }
    }
}

pub(crate) async fn drive_ws_bridge(mut raw_stream: DataStream<WsMessage>, sink: WsStreamSink) {
    let out_cancel = sink.cancel_token();
    loop {
        let next = tokio::select! {
            biased;
            _ = out_cancel.cancelled() => return,
            ev = raw_stream.recv() => ev,
        };
        match next {
            None => {
                sink.close(StreamCloseReason::Disconnected);
                return;
            }
            Some(StreamEvent::Item(WsMessage::Text(text))) => {
                sink.push_text(text.as_str());
            }
            Some(StreamEvent::Item(_)) => {}
            Some(StreamEvent::GapDetected) => {
                sink.mark_gap();
            }
            Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                sink.close(reason);
                return;
            }
            Some(StreamEvent::Status(state)) => {
                sink.set_state(state);
            }
        }
    }
}

pub(crate) fn attach_ws_session(
    runtime: &Handle,
    session: Arc<WsSession>,
    tracker: Arc<AssetRefTracker>,
    asset_ids: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let sub_msg = encode_subscribe(&asset_ids);
    let raw_sub = session.subscribe(WS_STREAM_CAPACITY, Some(sub_msg), None)?;
    let tracker_epoch = tracker.acquire(&asset_ids);
    let (raw_stream, sub_guard) = raw_sub.into_parts();
    runtime.spawn(async move {
        drive_ws_bridge(raw_stream, sink).await;
        drop(sub_guard);
        let to_unsub = tracker.release(tracker_epoch, &asset_ids);
        if !to_unsub.is_empty() && !session.is_closed() {
            let _ = session.send(encode_unsubscribe(&to_unsub)).await;
        }
    });
    Ok(())
}

async fn open_ws_stream(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    asset_ids: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let cancel = ctx.transport.lifecycle().token();
    let key = WsConnKey {
        venue: VenueId::Polymarket,
        scope: SmolStr::new_static(POLYMARKET_PREDICT),
        url: ws_url,
        credential_generation: 0,
    };
    let session = ctx
        .ws_pool
        .get_or_connect(
            key,
            POLYMARKET_ROUTE_KEY,
            HeaderMap::new(),
            Some(keepalive),
            &cancel,
        )
        .await?;
    attach_ws_session(&ctx.runtime, session, tracker, asset_ids, sink)
}

pub(crate) async fn subscribe_series(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    event: PredictionEventRef,
    legs: Vec<PredictionLegRef>,
) -> Result<DataStream<Vec<PredictionSeries>>, MarketError> {
    validate_predict_route(&event.route)?;
    if legs.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("at least one prediction leg is required"),
        });
    }

    let mut seen = AHashSet::with_capacity(legs.len());
    let mut asset_ids = Vec::with_capacity(legs.len());
    let mut leg_index = AHashMap::with_capacity(legs.len());
    for (idx, leg) in legs.iter().enumerate() {
        validate_predict_route(&leg.market.event.route)?;
        let token = leg.leg_id.trim();
        if token.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("prediction leg id must not be empty"),
            });
        }
        let token_id = SmolStr::new(token);
        if seen.insert(token_id.clone()) {
            asset_ids.push(token_id.clone());
            leg_index.insert(token_id, idx);
        }
    }

    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::Series {
        legs,
        leg_index,
        producer,
    };
    open_ws_stream(ctx, ws_url, keepalive, tracker, asset_ids, sink).await?;
    Ok(out_stream)
}

pub(crate) async fn subscribe_order_book(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError> {
    validate_predict_route(&event.route)?;
    validate_predict_route(&leg.market.event.route)?;
    let token = leg.leg_id.trim();
    if token.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("prediction leg id must not be empty"),
        });
    }
    let target_asset = SmolStr::new(token);
    let asset_ids = vec![target_asset.clone()];
    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::OrderBook {
        target_asset,
        producer,
    };
    open_ws_stream(ctx, ws_url, keepalive, tracker, asset_ids, sink).await?;
    Ok(out_stream)
}
