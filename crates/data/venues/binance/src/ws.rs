use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use data_core::{
    decimal::{Decimal, parse_non_negative_decimal, parse_positive_decimal},
    stream::{
        DataStream, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
    time::UnixMillis,
};
use http::HeaderMap;
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, ForceOrder, MarketTrade, OrderBookLevel, OrderBookSnapshot,
        OrderBookUpdate, PositionSide, Ticker, TimeFrame, TradeSide,
    },
    venue::{CapabilityId, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{HeartbeatSpec, WsConnKey, WsSubscription},
};
use parking_lot::RwLock;
use serde::de::DeserializeOwned;
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;

use crate::{
    dto::{
        CombinedEnvelope, WsAggTradeEventDto, WsCommand, WsDepthEventDto, WsForceOrderEventDto,
        WsKlineEventDto, WsTickerEventDto,
    },
    endpoints::{
        BINANCE_ROUTE_KEY, BinanceEndpoints, BinanceScope, CatalogIndex, WsChannelKind,
        binance_interval, depth_request_limit, lowercase_symbol, resolve_listing,
        resolve_ws_endpoint,
    },
    http::sort_levels,
    rest::fetch_order_book,
};

const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
const STREAM_CAPACITY: usize = 256;

pub(crate) fn build_ws_command(method: &'static str, stream: &str, id: u64) -> WsMessage {
    let cmd = WsCommand {
        method,
        params: [stream],
        id,
    };
    let encoded = serde_json::to_string(&cmd).expect("ws command serializes");
    WsMessage::Text(SmolStr::from(encoded))
}

async fn open_ws_subscription(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    scope: BinanceScope,
    channel: WsChannelKind,
    stream_name: &str,
    next_ws_id: &AtomicU64,
) -> Result<WsSubscription, MarketError> {
    let (pool_scope, url) = resolve_ws_endpoint(endpoints, ctx, scope, channel)?;
    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: pool_scope,
        url,
        credential_generation: 0,
    };
    let heartbeat = Some(HeartbeatSpec {
        interval: WS_HEARTBEAT_INTERVAL,
        send_while_active: false,
        payload: WsMessage::Ping(Bytes::new()),
    });
    let cancel = ctx.transport.lifecycle().token();
    let session = ctx
        .ws_pool
        .get_or_connect(key, BINANCE_ROUTE_KEY, HeaderMap::new(), heartbeat, &cancel)
        .await?;
    let sub_id = next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
    let unsub_id = next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
    let sub_msg = build_ws_command("SUBSCRIBE", stream_name, sub_id);
    let unsub_msg = build_ws_command("UNSUBSCRIBE", stream_name, unsub_id);
    session.subscribe(STREAM_CAPACITY, Some(sub_msg), Some(unsub_msg))
}

fn decode_ws_payload<T: DeserializeOwned>(scope: BinanceScope, text: &str) -> Option<T> {
    match scope {
        BinanceScope::Spot => serde_json::from_str::<T>(text).ok(),
        BinanceScope::UsdMPerp => match serde_json::from_str::<CombinedEnvelope<T>>(text) {
            Ok(env) => Some(env.data),
            Err(_) => None,
        },
    }
}

fn parse_opt_non_negative_ws(raw: Option<&str>) -> Option<Option<Decimal>> {
    match raw {
        Some(text) => parse_non_negative_decimal(text).map(Some),
        None => Some(None),
    }
}

fn parse_ws_levels(raw: &[[SmolStr; 2]]) -> Option<Vec<OrderBookLevel>> {
    let mut levels = Vec::with_capacity(raw.len());
    for entry in raw {
        let price = parse_positive_decimal(entry[0].as_str())?;
        let quantity = parse_non_negative_decimal(entry[1].as_str())?;
        levels.push(OrderBookLevel { price, quantity });
    }
    Some(levels)
}

pub(crate) fn parse_ws_kline(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
    interval: &str,
) -> Option<Candle> {
    let dto: WsKlineEventDto = decode_ws_payload(scope, text)?;
    if dto.event_type.as_str() != "kline"
        || !dto.kline.symbol.eq_ignore_ascii_case(symbol_upper)
        || dto.kline.interval.as_str() != interval
    {
        return None;
    }
    let open = parse_non_negative_decimal(dto.kline.open.as_str())?;
    let high = parse_non_negative_decimal(dto.kline.high.as_str())?;
    let low = parse_non_negative_decimal(dto.kline.low.as_str())?;
    let close = parse_non_negative_decimal(dto.kline.close.as_str())?;
    let volume = parse_non_negative_decimal(dto.kline.volume.as_str())?;
    let quote_volume =
        parse_opt_non_negative_ws(dto.kline.quote_volume.as_deref())?.unwrap_or(Decimal::ZERO);
    Some(Candle {
        open_time: dto.kline.open_time,
        open,
        high,
        low,
        close,
        volume,
        quote_volume,
        is_closed: dto.kline.is_closed,
    })
}

pub(crate) fn parse_ws_trade(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
) -> Option<MarketTrade> {
    let dto: WsAggTradeEventDto = decode_ws_payload(scope, text)?;
    if dto.event_type.as_str() != "aggTrade" || !dto.symbol.eq_ignore_ascii_case(symbol_upper) {
        return None;
    }
    let price = parse_positive_decimal(dto.price.as_str())?;
    let quantity = parse_non_negative_decimal(dto.qty.as_str())?;
    let side = if dto.is_buyer_maker {
        TradeSide::Sell
    } else {
        TradeSide::Buy
    };
    Some(MarketTrade {
        id: dto.agg_id,
        timestamp: dto.trade_time,
        side,
        price,
        quantity,
    })
}

pub(crate) fn parse_ws_ticker(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
    listing: &ListingKey,
) -> Option<Ticker> {
    let dto: WsTickerEventDto = decode_ws_payload(scope, text)?;
    if dto.event_type.as_str() != "24hrTicker" || !dto.symbol.eq_ignore_ascii_case(symbol_upper) {
        return None;
    }
    let open = parse_non_negative_decimal(dto.open.as_str())?;
    let high = parse_opt_non_negative_ws(dto.high.as_deref())?;
    let low = parse_opt_non_negative_ws(dto.low.as_deref())?;
    let last = parse_non_negative_decimal(dto.close.as_str())?;
    let volume = parse_non_negative_decimal(dto.volume.as_str())?;
    let quote_volume = parse_opt_non_negative_ws(dto.quote_volume.as_deref())?;
    Some(Ticker {
        listing: listing.clone(),
        timestamp: dto.event_time.unwrap_or(UnixMillis::ZERO),
        monotonic_id: None,
        open,
        high,
        low,
        last,
        volume,
        quote_volume,
        mark_price: None,
        index_price: None,
    })
}

pub(crate) fn parse_ws_force_order(
    text: &str,
    route: &VenueRoute,
    catalog: &CatalogIndex,
) -> Option<ForceOrder> {
    let dto = match serde_json::from_str::<CombinedEnvelope<WsForceOrderEventDto>>(text) {
        Ok(env) => env.data,
        Err(_) => return None,
    };
    if dto.event_type.as_str() != "forceOrder" {
        return None;
    }
    let listing = catalog.resolve_native(route, dto.order.symbol.as_str())?;
    let position_side = match dto.order.side.as_str() {
        "SELL" => PositionSide::Long,
        "BUY" => PositionSide::Short,
        _ => return None,
    };
    let price = parse_positive_decimal(dto.order.price.as_str())?;
    let quantity = parse_non_negative_decimal(dto.order.qty.as_str())?;
    Some(ForceOrder {
        listing,
        position_side,
        price,
        quantity,
        timestamp: dto.order.trade_time,
    })
}

pub(crate) fn parse_ws_depth(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
    listing: &ListingKey,
) -> Option<OrderBookUpdate> {
    let dto: WsDepthEventDto = decode_ws_payload(scope, text)?;
    if dto.event_type.as_str() != "depthUpdate" || !dto.symbol.eq_ignore_ascii_case(symbol_upper) {
        return None;
    }
    let mut bids = parse_ws_levels(&dto.bids)?;
    let mut asks = parse_ws_levels(&dto.asks)?;
    sort_levels(&mut bids, &mut asks);
    Some(OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: dto.first_update_id,
        last_sequence: dto.final_update_id,
        previous_sequence: dto.prev_final_update_id,
        timestamp: dto.event_time,
        bids,
        asks,
    })
}

enum WsStreamSink {
    Candle {
        scope: BinanceScope,
        symbol_upper: SmolStr,
        interval: &'static str,
        producer: StreamProducer<Candle>,
    },
    Trade {
        scope: BinanceScope,
        symbol_upper: SmolStr,
        producer: StreamProducer<MarketTrade>,
    },
    Ticker {
        scope: BinanceScope,
        symbol_upper: SmolStr,
        listing: ListingKey,
        producer: StreamProducer<Ticker>,
    },
    ForceOrder {
        route: VenueRoute,
        catalog: Arc<RwLock<CatalogIndex>>,
        producer: StreamProducer<ForceOrder>,
    },
}

impl WsStreamSink {
    fn cancel_token(&self) -> CancellationToken {
        match self {
            Self::Candle { producer, .. } => producer.cancel_token(),
            Self::Trade { producer, .. } => producer.cancel_token(),
            Self::Ticker { producer, .. } => producer.cancel_token(),
            Self::ForceOrder { producer, .. } => producer.cancel_token(),
        }
    }

    fn set_state(&self, state: StreamState) {
        match self {
            Self::Candle { producer, .. } => producer.set_state(state),
            Self::Trade { producer, .. } => producer.set_state(state),
            Self::Ticker { producer, .. } => producer.set_state(state),
            Self::ForceOrder { producer, .. } => producer.set_state(state),
        }
    }

    fn mark_gap(&self) {
        match self {
            Self::Candle { producer, .. } => producer.mark_gap(),
            Self::Trade { producer, .. } => producer.mark_gap(),
            Self::Ticker { producer, .. } => producer.mark_gap(),
            Self::ForceOrder { producer, .. } => producer.mark_gap(),
        }
    }

    fn push_text(&self, text: &str) {
        match self {
            Self::Candle {
                scope,
                symbol_upper,
                interval,
                producer,
            } => {
                if let Some(item) = parse_ws_kline(*scope, text, symbol_upper.as_str(), interval) {
                    let _ = producer.try_push(item);
                }
            }
            Self::Trade {
                scope,
                symbol_upper,
                producer,
            } => {
                if let Some(item) = parse_ws_trade(*scope, text, symbol_upper.as_str()) {
                    let _ = producer.try_push(item);
                }
            }
            Self::Ticker {
                scope,
                symbol_upper,
                listing,
                producer,
            } => {
                if let Some(item) = parse_ws_ticker(*scope, text, symbol_upper.as_str(), listing) {
                    let _ = producer.try_push(item);
                }
            }
            Self::ForceOrder {
                route,
                catalog,
                producer,
            } => {
                if let Some(item) = parse_ws_force_order(text, route, &catalog.read()) {
                    let _ = producer.try_push(item);
                }
            }
        }
    }

    fn close(self, reason: StreamCloseReason) {
        match self {
            Self::Candle { producer, .. } => producer.close(reason),
            Self::Trade { producer, .. } => producer.close(reason),
            Self::Ticker { producer, .. } => producer.close(reason),
            Self::ForceOrder { producer, .. } => producer.close(reason),
        }
    }
}

fn spawn_ws_sink(runtime: &Handle, ws_sub: WsSubscription, sink: WsStreamSink) {
    let cancel = sink.cancel_token();
    let (mut raw_stream, guard) = ws_sub.into_parts();
    runtime.spawn(async move {
        let mut close_reason = StreamCloseReason::Disconnected;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    close_reason = StreamCloseReason::Cancelled;
                    break;
                }
                event = raw_stream.recv() => {
                    match event {
                        None => break,
                        Some(StreamEvent::Status(state)) => {
                            if let StreamState::Closed(reason) = state {
                                close_reason = reason;
                            }
                            sink.set_state(state);
                        }
                        Some(StreamEvent::GapDetected) => {
                            sink.mark_gap();
                        }
                        Some(StreamEvent::Item(WsMessage::Text(text))) => {
                            sink.push_text(text.as_str());
                        }
                        Some(StreamEvent::Item(_)) => {}
                    }
                }
            }
        }
        sink.close(close_reason);
        drop(guard);
    });
}

pub(crate) async fn subscribe_candles(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    timeframe: TimeFrame,
    adjustment: Adjustment,
    next_ws_id: &AtomicU64,
    catalog: &RwLock<CatalogIndex>,
) -> Result<DataStream<Candle>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    if adjustment != Adjustment::None {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("binance does not support price adjustments"),
        });
    }
    let interval = binance_interval(scope, timeframe)?;
    let stream_name = format_smolstr!(
        "{}@kline_{}",
        lowercase_symbol(symbol_upper.as_str()),
        interval
    );
    let ws_sub = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Market,
        stream_name.as_str(),
        next_ws_id,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        WsStreamSink::Candle {
            scope,
            symbol_upper,
            interval,
            producer,
        },
    );
    Ok(stream)
}

pub(crate) async fn subscribe_trades(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    next_ws_id: &AtomicU64,
    catalog: &RwLock<CatalogIndex>,
) -> Result<DataStream<MarketTrade>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    let stream_name = format_smolstr!("{}@aggTrade", lowercase_symbol(symbol_upper.as_str()));
    let ws_sub = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Market,
        stream_name.as_str(),
        next_ws_id,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        WsStreamSink::Trade {
            scope,
            symbol_upper,
            producer,
        },
    );
    Ok(stream)
}

pub(crate) async fn subscribe_ticker(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    next_ws_id: &AtomicU64,
    catalog: &RwLock<CatalogIndex>,
) -> Result<DataStream<Ticker>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    let stream_name = format_smolstr!("{}@ticker", lowercase_symbol(symbol_upper.as_str()));
    let ws_sub = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Market,
        stream_name.as_str(),
        next_ws_id,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        WsStreamSink::Ticker {
            scope,
            symbol_upper,
            listing,
            producer,
        },
    );
    Ok(stream)
}

pub(crate) async fn subscribe_force_orders(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    route: VenueRoute,
    next_ws_id: &AtomicU64,
    catalog: Arc<RwLock<CatalogIndex>>,
) -> Result<DataStream<ForceOrder>, MarketError> {
    BinanceScope::require_perp(&route, CapabilityId::ForceOrder)?;
    let ws_sub = open_ws_subscription(
        endpoints,
        ctx,
        BinanceScope::UsdMPerp,
        WsChannelKind::Market,
        "!forceOrder@arr",
        next_ws_id,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        WsStreamSink::ForceOrder {
            route,
            catalog,
            producer,
        },
    );
    Ok(stream)
}

#[derive(Clone, Copy)]
enum DepthSyncState {
    AwaitBridge { snapshot_id: u64 },
    Synced { last_u: u64 },
}

pub(crate) enum DepthAction {
    Ignore,
    Emit(OrderBookUpdate),
    Resync(OrderBookUpdate),
}

pub(crate) struct DepthSyncEngine {
    scope: BinanceScope,
    state: DepthSyncState,
}

impl DepthSyncEngine {
    pub(crate) const fn new(scope: BinanceScope, snapshot_id: u64) -> Self {
        Self {
            scope,
            state: DepthSyncState::AwaitBridge { snapshot_id },
        }
    }

    pub(crate) fn apply(&mut self, update: OrderBookUpdate) -> DepthAction {
        match self.state {
            DepthSyncState::AwaitBridge { snapshot_id } => match self.scope {
                BinanceScope::Spot => {
                    if update.last_sequence <= snapshot_id {
                        DepthAction::Ignore
                    } else if update.first_sequence <= snapshot_id + 1 {
                        self.state = DepthSyncState::Synced {
                            last_u: update.last_sequence,
                        };
                        DepthAction::Emit(update)
                    } else {
                        DepthAction::Resync(update)
                    }
                }
                BinanceScope::UsdMPerp => {
                    if update.last_sequence < snapshot_id {
                        DepthAction::Ignore
                    } else if update.first_sequence <= snapshot_id
                        || update.previous_sequence == Some(snapshot_id)
                    {
                        self.state = DepthSyncState::Synced {
                            last_u: update.last_sequence,
                        };
                        DepthAction::Emit(update)
                    } else {
                        DepthAction::Resync(update)
                    }
                }
            },
            DepthSyncState::Synced { last_u } => {
                if update.last_sequence <= last_u {
                    return DepthAction::Ignore;
                }
                let contiguous = match self.scope {
                    BinanceScope::Spot => update.first_sequence == last_u + 1,
                    BinanceScope::UsdMPerp => update.previous_sequence == Some(last_u),
                };
                if contiguous {
                    self.state = DepthSyncState::Synced {
                        last_u: update.last_sequence,
                    };
                    DepthAction::Emit(update)
                } else {
                    DepthAction::Resync(update)
                }
            }
        }
    }
}

fn snapshot_to_update(snapshot: OrderBookSnapshot) -> OrderBookUpdate {
    OrderBookUpdate {
        listing: snapshot.listing,
        is_snapshot: true,
        first_sequence: snapshot.sequence,
        last_sequence: snapshot.sequence,
        previous_sequence: None,
        timestamp: snapshot.timestamp,
        bids: snapshot.bids,
        asks: snapshot.asks,
    }
}

struct OrderBookTaskConfig {
    endpoints: Option<BinanceEndpoints>,
    ctx: VenueContext,
    scope: BinanceScope,
    listing: ListingKey,
    symbol_upper: SmolStr,
    depth: u16,
    catalog: Arc<RwLock<CatalogIndex>>,
}

async fn resync_snapshot(
    cfg: &OrderBookTaskConfig,
    cancel: &CancellationToken,
    producer: &StreamProducer<OrderBookUpdate>,
    pending: Option<OrderBookUpdate>,
) -> Option<DepthSyncEngine> {
    let snapshot = fetch_order_book(
        cfg.endpoints.as_ref(),
        &cfg.ctx,
        cfg.listing.clone(),
        cfg.depth,
        cancel,
        &cfg.catalog,
    )
    .await
    .ok()?;
    let mut next_engine = DepthSyncEngine::new(cfg.scope, snapshot.sequence);
    let _ = producer.try_push(snapshot_to_update(snapshot));
    if let Some(update) = pending
        && let DepthAction::Emit(delta) = next_engine.apply(update)
    {
        let _ = producer.try_push(delta);
    }
    producer.set_state(StreamState::Live);
    Some(next_engine)
}

pub(crate) async fn subscribe_order_book(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    depth: u16,
    next_ws_id: &AtomicU64,
    catalog: &Arc<RwLock<CatalogIndex>>,
) -> Result<DataStream<OrderBookUpdate>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    let _ = depth_request_limit(scope, depth)?;
    let stream_name = format_smolstr!("{}@depth@100ms", lowercase_symbol(symbol_upper.as_str()));
    let ws_sub = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Depth,
        stream_name.as_str(),
        next_ws_id,
    )
    .await?;

    let req_cancel = ctx.transport.lifecycle().token();
    let initial =
        fetch_order_book(endpoints, ctx, listing.clone(), depth, &req_cancel, catalog).await?;
    let initial_seq = initial.sequence;

    let (producer, out_stream) = data_stream_channel(STREAM_CAPACITY);
    let _ = producer.try_push(snapshot_to_update(initial));
    producer.set_state(StreamState::Live);

    let cfg = OrderBookTaskConfig {
        endpoints: endpoints.cloned(),
        ctx: ctx.clone(),
        scope,
        listing,
        symbol_upper,
        depth,
        catalog: Arc::clone(catalog),
    };
    ctx.runtime.spawn(async move {
        run_order_book_task(cfg, ws_sub, producer, initial_seq).await;
    });
    Ok(out_stream)
}

async fn run_order_book_task(
    cfg: OrderBookTaskConfig,
    ws_sub: WsSubscription,
    producer: StreamProducer<OrderBookUpdate>,
    initial_seq: u64,
) {
    let cancel = producer.cancel_token();
    let (mut raw_stream, guard) = ws_sub.into_parts();
    let mut engine = DepthSyncEngine::new(cfg.scope, initial_seq);
    let mut close_reason = StreamCloseReason::Disconnected;

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                close_reason = StreamCloseReason::Cancelled;
                break;
            }
            event = raw_stream.recv() => {
                let resync_target = match event {
                    None => break,
                    Some(StreamEvent::Status(state)) => {
                        if let StreamState::Closed(reason) = state {
                            close_reason = reason;
                        }
                        producer.set_state(state);
                        None
                    }
                    Some(StreamEvent::GapDetected) => Some(None),
                    Some(StreamEvent::Item(WsMessage::Text(text))) => {
                        match parse_ws_depth(
                            cfg.scope,
                            text.as_str(),
                            cfg.symbol_upper.as_str(),
                            &cfg.listing,
                        ) {
                            Some(update) => match engine.apply(update) {
                                DepthAction::Ignore => None,
                                DepthAction::Emit(delta) => {
                                    let _ = producer.try_push(delta);
                                    None
                                }
                                DepthAction::Resync(pending) => Some(Some(pending)),
                            },
                            None => None,
                        }
                    }
                    Some(StreamEvent::Item(_)) => None,
                };
                if let Some(pending) = resync_target {
                    producer.mark_gap();
                    match resync_snapshot(&cfg, &cancel, &producer, pending).await {
                        Some(next_engine) => engine = next_engine,
                        None => {
                            close_reason = StreamCloseReason::ResyncFailed;
                            break;
                        }
                    }
                }
            }
        }
    }

    producer.close(close_reason);
    drop(guard);
}
