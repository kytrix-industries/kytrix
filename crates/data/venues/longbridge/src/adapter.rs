use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::AHashMap;
use config::schema::LongbridgeRegion;
use data_core::{
    decimal::{Decimal, parse_decimal, parse_non_negative_decimal, parse_positive_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason, StreamProducer, StreamState, data_stream_channel},
    time::UnixMillis,
};
use jiff::Span;
use longbridge_proto::quote::{
    Candlestick, Command as QuoteCommand, Depth, Direction, HistoryCandlestickQueryType,
    MarketTradeDayRequest, MarketTradeDayResponse, MultiSecurityRequest, PushDepth, PushQuote,
    PushTrade, SecurityCandlestickRequest, SecurityCandlestickResponse, SecurityDepthResponse,
    SecurityHistoryCandlestickRequest, SecurityQuote, SecurityQuoteResponse, SecurityRequest,
    SecurityTradeRequest, SecurityTradeResponse, SubType, Trade,
    security_history_candlestick_request::OffsetQuery,
};
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, MarketTrade, OrderBookLevel,
        OrderBookSnapshot, OrderBookUpdate, Ticker, TimeFrame, TradeSide,
    },
    venue::{CapabilityId, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
    },
    ws_pool::WsConnectionPool,
};
use prost::Message;
use smol_str::SmolStr;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use transport::proxy::router::{ResolvedRoute, RouteCheck, RouteKey};
use url::Url;

use crate::{
    candle_synth::{
        CandleSynthesizer, MarketCalendar, adjustment_to_proto, format_ny_offset_query,
        format_yyyymmdd, ny_timezone, supported_us_timeframes, timeframe_to_period,
    },
    catalog::fetch_us_catalog,
    credentials::load_credentials,
    endpoints::{
        LongbridgeEndpoints, longbridge_route_key, map_transport_error,
        normalize_us_listing_symbol, validate_us_route,
    },
    session::{LONGBRIDGE_METRIC_ID, PushSubGuard, QuoteSession, decode_close_reason},
};

const TRADE_SESSION_ALL: i32 = 100;
const CALENDAR_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_CANDLESTICK_COUNT: usize = 1000;
const MAX_TRADE_COUNT: usize = 1000;
const DEFAULT_ORDER_BOOK_DEPTH: u16 = 10;
const STREAM_CAPACITY: usize = 128;

struct CachedCalendar {
    calendar: MarketCalendar,
    fetched_at: Instant,
}

struct InflightLongbridgeDial {
    route_key: RouteKey,
    ws_url: Url,
    resolved_route: ResolvedRoute,
    region: LongbridgeRegion,
    credentials_generation: u64,
    cancel: CancellationToken,
}

struct InflightDialGuard<'a> {
    slot: &'a parking_lot::Mutex<Option<InflightLongbridgeDial>>,
}

impl Drop for InflightDialGuard<'_> {
    fn drop(&mut self) {
        *self.slot.lock() = None;
    }
}

pub struct LongbridgeAdapter {
    endpoints_override: Option<LongbridgeEndpoints>,
    session: parking_lot::Mutex<Option<Arc<QuoteSession>>>,
    inflight_dial: parking_lot::Mutex<Option<InflightLongbridgeDial>>,
    connect_lock: tokio::sync::Mutex<()>,
    calendar: parking_lot::Mutex<Option<CachedCalendar>>,
    calendar_lock: tokio::sync::Mutex<()>,
    catalog: parking_lot::RwLock<AHashMap<ListingKey, SmolStr>>,
    ws_pool: parking_lot::Mutex<Option<Arc<WsConnectionPool>>>,
    disconnect_token: parking_lot::Mutex<CancellationToken>,
    epoch: AtomicU64,
}

impl Default for LongbridgeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl LongbridgeAdapter {
    pub fn new() -> Self {
        Self {
            endpoints_override: None,
            session: parking_lot::Mutex::new(None),
            inflight_dial: parking_lot::Mutex::new(None),
            connect_lock: tokio::sync::Mutex::new(()),
            calendar: parking_lot::Mutex::new(None),
            calendar_lock: tokio::sync::Mutex::new(()),
            catalog: parking_lot::RwLock::new(AHashMap::new()),
            ws_pool: parking_lot::Mutex::new(None),
            disconnect_token: parking_lot::Mutex::new(CancellationToken::new()),
            epoch: AtomicU64::new(1),
        }
    }

    pub fn with_endpoints(endpoints: LongbridgeEndpoints) -> Self {
        Self {
            endpoints_override: Some(endpoints),
            session: parking_lot::Mutex::new(None),
            inflight_dial: parking_lot::Mutex::new(None),
            connect_lock: tokio::sync::Mutex::new(()),
            calendar: parking_lot::Mutex::new(None),
            calendar_lock: tokio::sync::Mutex::new(()),
            catalog: parking_lot::RwLock::new(AHashMap::new()),
            ws_pool: parking_lot::Mutex::new(None),
            disconnect_token: parking_lot::Mutex::new(CancellationToken::new()),
            epoch: AtomicU64::new(1),
        }
    }

    fn resolve_endpoints(&self, ctx: &VenueContext) -> LongbridgeEndpoints {
        match &self.endpoints_override {
            Some(ep) => ep.clone(),
            None => LongbridgeEndpoints::for_region(
                ctx.venues_config.borrow().settings.longbridge_region,
            ),
        }
    }

    pub(crate) fn current_epoch_and_token(&self) -> (u64, CancellationToken) {
        let guard = self.disconnect_token.lock();
        (self.epoch.load(Ordering::Acquire), guard.child_token())
    }

    pub(crate) fn commit_session(
        &self,
        ctx: &VenueContext,
        epoch: u64,
        adapter_cancel: &CancellationToken,
        cancel: &CancellationToken,
        fresh: Arc<QuoteSession>,
    ) -> Result<Arc<QuoteSession>, MarketError> {
        let venues_snap = ctx.venues_config.borrow().clone();
        let region = venues_snap.settings.longbridge_region;
        let cred_gen = venues_snap.longbridge_credentials_generation;
        let mut slot = self.session.lock();
        if self.epoch.load(Ordering::Acquire) != epoch
            || adapter_cancel.is_cancelled()
            || cancel.is_cancelled()
            || !fresh.matches(ctx.transport.router(), region, cred_gen)
        {
            drop(slot);
            fresh.close();
            return Err(MarketError::Cancelled);
        }
        *slot = Some(Arc::clone(&fresh));
        Ok(fresh)
    }

    async fn ensure_session(
        &self,
        ctx: &VenueContext,
        epoch: u64,
        adapter_cancel: &CancellationToken,
        cancel: &CancellationToken,
    ) -> Result<Arc<QuoteSession>, MarketError> {
        *self.ws_pool.lock() = Some(Arc::clone(&ctx.ws_pool));

        let venues_snap = ctx.venues_config.borrow().clone();
        let region = venues_snap.settings.longbridge_region;
        let cred_gen = venues_snap.longbridge_credentials_generation;
        let router = ctx.transport.router();

        if let Some(existing) = self.session.lock().as_ref().cloned()
            && existing.matches(router, region, cred_gen)
        {
            return Ok(existing);
        }

        let _connect_guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            _ = adapter_cancel.cancelled() => return Err(MarketError::Cancelled),
            guard = self.connect_lock.lock() => guard,
        };

        if self.epoch.load(Ordering::Acquire) != epoch
            || adapter_cancel.is_cancelled()
            || cancel.is_cancelled()
        {
            return Err(MarketError::Cancelled);
        }

        let venues_snap = ctx.venues_config.borrow().clone();
        let region = venues_snap.settings.longbridge_region;
        let cred_gen = venues_snap.longbridge_credentials_generation;

        {
            let mut slot = self.session.lock();
            if let Some(existing) = slot.as_ref() {
                if existing.matches(router, region, cred_gen) {
                    return Ok(Arc::clone(existing));
                }
                let existing = slot.take().expect("checked Some");
                if !existing.matches_credentials(cred_gen) {
                    existing.close_external_with_reason(
                        &ctx.ws_pool,
                        StreamCloseReason::Authentication,
                    );
                } else if !existing.matches_region(region)
                    || existing.check_route(router) == RouteCheck::Changed
                {
                    existing
                        .close_external_with_reason(&ctx.ws_pool, StreamCloseReason::RouteChanged);
                } else {
                    existing.close_external(Some(&ctx.ws_pool));
                }
            }
        }

        let endpoints = self.resolve_endpoints(ctx);
        let route_key = longbridge_route_key();
        let ws_url = endpoints.quote_ws_url()?;
        let resolved_route = router
            .resolve(&route_key, &ws_url)
            .map_err(map_transport_error)?;
        let connect_cancel = adapter_cancel.child_token();
        *self.inflight_dial.lock() = Some(InflightLongbridgeDial {
            route_key,
            ws_url,
            resolved_route,
            region,
            credentials_generation: cred_gen,
            cancel: connect_cancel.clone(),
        });
        let _dial_guard = InflightDialGuard {
            slot: &self.inflight_dial,
        };

        let fresh = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                connect_cancel.cancel();
                return Err(MarketError::Cancelled);
            }
            res = QuoteSession::connect(ctx, &endpoints, cred_gen, region, &connect_cancel) => res?,
        };
        if connect_cancel.is_cancelled() {
            fresh.close();
            return Err(MarketError::Cancelled);
        }

        self.commit_session(ctx, epoch, adapter_cancel, cancel, fresh)
    }

    fn resolve_native_symbol(&self, listing: &ListingKey) -> Result<SmolStr, MarketError> {
        if let Some(native) = self.catalog.read().get(listing) {
            return Ok(native.clone());
        }
        normalize_us_listing_symbol(listing.symbol.as_str())
    }

    async fn prepare_listing_session(
        &self,
        ctx: &VenueContext,
        listing: &ListingKey,
        capability: CapabilityId,
        cancel: &CancellationToken,
    ) -> Result<(SmolStr, Arc<QuoteSession>), MarketError> {
        validate_us_route(&listing.route, capability)?;
        let (epoch, adapter_cancel) = self.current_epoch_and_token();
        if cancel.is_cancelled() || adapter_cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let native = self.resolve_native_symbol(listing)?;
        let session = self
            .ensure_session(ctx, epoch, &adapter_cancel, cancel)
            .await?;
        Ok((native, session))
    }

    async fn ensure_calendar(
        &self,
        session: &QuoteSession,
        cancel: &CancellationToken,
    ) -> Result<MarketCalendar, MarketError> {
        if let Some(cached) = self.calendar.lock().as_ref()
            && cached.fetched_at.elapsed() < CALENDAR_TTL
        {
            return Ok(cached.calendar.clone());
        }

        let _calendar_guard = self.calendar_lock.lock().await;
        if let Some(cached) = self.calendar.lock().as_ref()
            && cached.fetched_at.elapsed() < CALENDAR_TTL
        {
            return Ok(cached.calendar.clone());
        }

        let epoch = self.epoch.load(Ordering::Acquire);
        let today = jiff::Timestamp::now().to_zoned(ny_timezone()).date();
        let beg = today
            .checked_sub(Span::new().days(5))
            .expect("today minus 5 days is valid");
        let end = today
            .checked_add(Span::new().days(30))
            .expect("today plus 30 days is valid");
        let req = MarketTradeDayRequest {
            market: "US".to_owned(),
            beg_day: format_yyyymmdd(beg),
            end_day: format_yyyymmdd(end),
        };
        let raw = session
            .rpc(
                QuoteCommand::QueryMarketTradeDay as u8,
                &req.encode_to_vec(),
                cancel,
            )
            .await?;
        let resp = MarketTradeDayResponse::decode(raw).map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid market trade day response"),
        })?;
        let calendar = MarketCalendar::from_yyyymmdd(&resp.half_trade_day);
        let mut slot = self.calendar.lock();
        if self.epoch.load(Ordering::Acquire) != epoch {
            return Err(MarketError::Cancelled);
        }
        *slot = Some(CachedCalendar {
            calendar: calendar.clone(),
            fetched_at: Instant::now(),
        });
        Ok(calendar)
    }
}

impl VenueAdapter for LongbridgeAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Longbridge
    }

    fn probe_target(&self, ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = Url::parse(self.resolve_endpoints(ctx).ws_origin.as_str()).ok()?;
        Some(VenueProbeTarget {
            route_key: longbridge_route_key(),
            url,
            label: SmolStr::new_static("Longbridge"),
            short_label: SmolStr::new_static("LB"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async move {
            *self.ws_pool.lock() = Some(Arc::clone(&ctx.ws_pool));
            let (epoch, adapter_cancel) = self.current_epoch_and_token();
            let _ = load_credentials(ctx.secrets.as_ref()).await?;
            let endpoints = self.resolve_endpoints(ctx);
            let loaded = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    adapter_cancel.cancel();
                    return Err(MarketError::Cancelled);
                }
                res = fetch_us_catalog(ctx, &endpoints, &adapter_cancel) => res?,
            };
            let mut map = AHashMap::with_capacity(loaded.listings.len());
            for listing in &loaded.listings {
                map.insert(listing.key.clone(), listing.native_symbol.clone());
            }
            let mut catalog = self.catalog.write();
            if self.epoch.load(Ordering::Acquire) != epoch
                || adapter_cancel.is_cancelled()
                || cancel.is_cancelled()
            {
                return Err(MarketError::Cancelled);
            }
            *catalog = map;
            Ok(loaded)
        })
    }

    fn disconnect(&self) {
        let prev_token = {
            let mut guard = self.disconnect_token.lock();
            self.epoch.fetch_add(1, Ordering::AcqRel);
            std::mem::replace(&mut *guard, CancellationToken::new())
        };
        prev_token.cancel();

        if let Some(dial) = self.inflight_dial.lock().as_ref() {
            dial.cancel.cancel();
        }
        let ws_pool = self.ws_pool.lock().take();
        if let Some(session) = self.session.lock().take() {
            session.close_external(ws_pool.as_deref());
        } else if let Some(pool) = ws_pool {
            pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
        }
        *self.calendar.lock() = None;
        self.catalog.write().clear();
    }

    fn on_proxy_changed(&self, ctx: &VenueContext) -> bool {
        let router = ctx.transport.router();
        let mut changed = false;
        {
            let mut slot = self.session.lock();
            if let Some(session) = slot.as_ref()
                && !session.is_closed()
                && session.check_route(router) == RouteCheck::Changed
            {
                let session = slot.take().expect("checked Some");
                session.close_external_with_reason(&ctx.ws_pool, StreamCloseReason::RouteChanged);
                changed = true;
            }
        }
        {
            let mut dial_guard = self.inflight_dial.lock();
            if let Some(dial) = dial_guard.as_mut()
                && !dial.cancel.is_cancelled()
            {
                match router.check_route(&dial.route_key, &dial.ws_url, &dial.resolved_route) {
                    RouteCheck::Unchanged => {}
                    RouteCheck::MetadataUpdated(next) => {
                        dial.resolved_route = next;
                    }
                    RouteCheck::Changed => {
                        dial.cancel.cancel();
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn on_venue_config_changed(&self, ctx: &VenueContext, reason: StreamCloseReason) {
        let venues_snap = ctx.venues_config.borrow().clone();
        let region = venues_snap.settings.longbridge_region;
        let cred_gen = venues_snap.longbridge_credentials_generation;
        {
            let mut slot = self.session.lock();
            if let Some(session) = slot.as_ref()
                && !session.is_closed()
                && !session.matches_venue_config(region, cred_gen)
            {
                let session = slot.take().expect("checked Some");
                session.close_external_with_reason(&ctx.ws_pool, reason);
            }
        }
        {
            let dial_guard = self.inflight_dial.lock();
            if let Some(dial) = dial_guard.as_ref()
                && (dial.region != region || dial.credentials_generation != cred_gen)
            {
                dial.cancel.cancel();
            }
        }
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        validate_us_route(route, CapabilityId::Candlesticks)?;
        Ok(supported_us_timeframes())
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        validate_us_route(route, CapabilityId::Candlesticks)?;
        Ok(vec![Adjustment::None, Adjustment::Forward])
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        validate_us_route(route, CapabilityId::OrderBook)?;
        Ok(DEFAULT_ORDER_BOOK_DEPTH)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        Some(self)
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        None
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

impl MarketFeedAdapter for LongbridgeAdapter {
    fn candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let period = timeframe_to_period(query.timeframe)?;
            let adjust = adjustment_to_proto(query.adjustment);
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &query.listing, CapabilityId::Candlesticks, &cancel)
                .await?;

            let max_limit = if session.history_candlestick_limit() > 0 {
                MAX_CANDLESTICK_COUNT.min(session.history_candlestick_limit())
            } else {
                MAX_CANDLESTICK_COUNT
            };
            let count = query.limit.clamp(1, max_limit);

            let raw = if query.start.is_none() && query.end.is_none() {
                let req = SecurityCandlestickRequest {
                    symbol: native.to_string(),
                    period: period as i32,
                    count: i32::try_from(count).expect("clamped count fits i32"),
                    adjust_type: adjust as i32,
                    trade_session: TRADE_SESSION_ALL,
                };
                session
                    .rpc(
                        QuoteCommand::QueryCandlestick as u8,
                        &req.encode_to_vec(),
                        &cancel,
                    )
                    .await?
            } else {
                let (direction, anchor) = match query.end {
                    Some(end) => (Direction::Backward, end),
                    None => (
                        Direction::Forward,
                        query.start.expect("start or end is set"),
                    ),
                };
                let (date, minute) = format_ny_offset_query(anchor, query.timeframe)?;
                let req = SecurityHistoryCandlestickRequest {
                    symbol: native.to_string(),
                    period: period as i32,
                    adjust_type: adjust as i32,
                    query_type: HistoryCandlestickQueryType::QueryByOffset as i32,
                    offset_request: Some(OffsetQuery {
                        direction: direction as i32,
                        date,
                        minute,
                        count: i32::try_from(count).expect("clamped count fits i32"),
                    }),
                    date_request: None,
                    trade_session: TRADE_SESSION_ALL,
                };
                session
                    .rpc(
                        QuoteCommand::QueryHistoryCandlestick as u8,
                        &req.encode_to_vec(),
                        &cancel,
                    )
                    .await?
            };

            let resp =
                SecurityCandlestickResponse::decode(raw).map_err(|_| MarketError::Protocol {
                    reason: SmolStr::new_static("invalid candlestick response"),
                })?;

            let mut candles: Vec<Candle> = resp
                .candlesticks
                .iter()
                .filter_map(parse_candlestick)
                .filter(|c| query.start.is_none_or(|s| c.open_time >= s))
                .filter(|c| query.end.is_none_or(|e| c.open_time <= e))
                .collect();
            candles.sort_by_key(|c| c.open_time);
            candles.dedup_by_key(|c| c.open_time);
            if candles.len() > count {
                let start_idx = candles.len() - count;
                candles.drain(0..start_idx);
            }
            Ok(candles)
        })
    }

    fn subscribe_candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async move {
            let _ = timeframe_to_period(timeframe)?;
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::Candlesticks, &cancel)
                .await?;
            let calendar = self.ensure_calendar(&session, &cancel).await?;

            let (rx, guard) = session
                .subscribe_push(
                    native.clone(),
                    vec![SubType::Quote as i32, SubType::Trade as i32],
                    vec![
                        QuoteCommand::PushQuoteData as u8,
                        QuoteCommand::PushTradeData as u8,
                    ],
                    &cancel,
                )
                .await?;

            let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
            producer.set_state(StreamState::Live);
            ctx.runtime.spawn(pump_candles(
                native,
                CandleSynthesizer::new(timeframe, calendar),
                rx,
                guard,
                session.close_reason_handle(),
                producer,
            ));
            Ok(stream)
        })
    }

    fn order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::OrderBook, &cancel)
                .await?;

            let req = SecurityRequest {
                symbol: native.to_string(),
            };
            let raw = session
                .rpc(
                    QuoteCommand::QueryDepth as u8,
                    &req.encode_to_vec(),
                    &cancel,
                )
                .await?;
            let resp = SecurityDepthResponse::decode(raw).map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid depth response"),
            })?;

            Ok(OrderBookSnapshot {
                listing,
                sequence: 0,
                timestamp: now_unix_millis(),
                bids: parse_depth_levels(&resp.bid, depth),
                asks: parse_depth_levels(&resp.ask, depth),
            })
        })
    }

    fn subscribe_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::OrderBook, &cancel)
                .await?;

            let (rx, guard) = session
                .subscribe_push(
                    native.clone(),
                    vec![SubType::Depth as i32],
                    vec![QuoteCommand::PushDepthData as u8],
                    &cancel,
                )
                .await?;

            let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
            producer.set_state(StreamState::Live);
            ctx.runtime.spawn(pump_order_book(
                native,
                listing,
                depth,
                rx,
                guard,
                session.close_reason_handle(),
                producer,
            ));
            Ok(stream)
        })
    }

    fn trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::MarketTrade, &cancel)
                .await?;

            let count = limit.clamp(1, MAX_TRADE_COUNT);
            let req = SecurityTradeRequest {
                symbol: native.to_string(),
                count: i32::try_from(count).expect("clamped trade count fits i32"),
            };
            let raw = session
                .rpc(
                    QuoteCommand::QueryTrade as u8,
                    &req.encode_to_vec(),
                    &cancel,
                )
                .await?;
            let resp = SecurityTradeResponse::decode(raw).map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid trade response"),
            })?;

            let mut trades = Vec::with_capacity(resp.trades.len());
            for (idx, trade) in resp.trades.iter().enumerate() {
                if let Some(parsed) = parse_trade(trade, (idx + 1) as u64) {
                    trades.push(parsed);
                }
            }
            Ok(trades)
        })
    }

    fn subscribe_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::MarketTrade, &cancel)
                .await?;

            let (rx, guard) = session
                .subscribe_push(
                    native.clone(),
                    vec![SubType::Trade as i32],
                    vec![QuoteCommand::PushTradeData as u8],
                    &cancel,
                )
                .await?;

            let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
            producer.set_state(StreamState::Live);
            ctx.runtime.spawn(pump_trades(
                native,
                rx,
                guard,
                session.close_reason_handle(),
                producer,
            ));
            Ok(stream)
        })
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async move {
            Err(MarketError::UnsupportedCapability {
                route,
                capability: CapabilityId::ForceOrder,
            })
        })
    }

    fn ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::Tickers, &cancel)
                .await?;

            let req = MultiSecurityRequest {
                symbol: vec![native.to_string()],
            };
            let raw = session
                .rpc(
                    QuoteCommand::QuerySecurityQuote as u8,
                    &req.encode_to_vec(),
                    &cancel,
                )
                .await?;
            let resp = SecurityQuoteResponse::decode(raw).map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid security quote response"),
            })?;
            let quote = resp
                .secu_quote
                .iter()
                .find(|q| q.symbol.eq_ignore_ascii_case(native.as_str()))
                .ok_or_else(|| MarketError::ListingNotFound(listing.clone()))?;
            parse_security_quote(listing, quote).ok_or(MarketError::Protocol {
                reason: SmolStr::new_static("malformed security quote fields"),
            })
        })
    }

    fn all_tickers<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async move {
            Err(MarketError::UnsupportedCapability {
                route,
                capability: CapabilityId::AllTickers,
            })
        })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token().child_token();
            let (native, session) = self
                .prepare_listing_session(ctx, &listing, CapabilityId::Tickers, &cancel)
                .await?;

            let (rx, guard) = session
                .subscribe_push(
                    native.clone(),
                    vec![SubType::Quote as i32],
                    vec![QuoteCommand::PushQuoteData as u8],
                    &cancel,
                )
                .await?;

            let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
            producer.set_state(StreamState::Live);
            ctx.runtime.spawn(pump_ticker(
                native,
                listing,
                rx,
                guard,
                session.close_reason_handle(),
                producer,
            ));
            Ok(stream)
        })
    }
}

async fn pump_candles(
    native: SmolStr,
    mut synth: CandleSynthesizer,
    mut rx: mpsc::Receiver<(u8, bytes::Bytes)>,
    _guard: PushSubGuard,
    close_reason: Arc<AtomicU8>,
    producer: StreamProducer<Candle>,
) {
    let cancel = producer.cancel_token();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                producer.close(StreamCloseReason::Cancelled);
                return;
            }
            item = rx.recv() => {
                let Some((cmd, body)) = item else {
                    producer.close(decode_close_reason(close_reason.load(Ordering::Acquire)));
                    return;
                };
                if cmd == QuoteCommand::PushTradeData as u8 {
                    if let Ok(push) = PushTrade::decode(body)
                        && push.symbol.eq_ignore_ascii_case(native.as_str())
                    {
                        for trade in &push.trade {
                            if let Some(price) = parse_positive_decimal(&trade.price) {
                                let volume = Decimal::from(trade.volume);
                                for candle in synth.apply_trade(
                                    trade.timestamp,
                                    price,
                                    volume,
                                    &trade.trade_type,
                                ) {
                                    let _ = producer.try_push(candle);
                                }
                            }
                        }
                    }
                } else if let Ok(push) = PushQuote::decode(body)
                    && push.symbol.eq_ignore_ascii_case(native.as_str())
                    && let Some(price) = parse_positive_decimal(&push.last_done)
                {
                    let volume = Decimal::from(push.current_volume);
                    let turnover = parse_non_negative_decimal(&push.current_turnover)
                        .unwrap_or(Decimal::ZERO);
                    for candle in synth.apply_quote(push.timestamp, price, volume, turnover) {
                        let _ = producer.try_push(candle);
                    }
                }
            }
        }
    }
}

async fn pump_order_book(
    native: SmolStr,
    listing: ListingKey,
    depth: u16,
    mut rx: mpsc::Receiver<(u8, bytes::Bytes)>,
    _guard: PushSubGuard,
    close_reason: Arc<AtomicU8>,
    producer: StreamProducer<OrderBookUpdate>,
) {
    let cancel = producer.cancel_token();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                producer.close(StreamCloseReason::Cancelled);
                return;
            }
            item = rx.recv() => {
                let Some((_, body)) = item else {
                    producer.close(decode_close_reason(close_reason.load(Ordering::Acquire)));
                    return;
                };
                if let Ok(push) = PushDepth::decode(body)
                    && push.symbol.eq_ignore_ascii_case(native.as_str())
                {
                    let seq = u64::try_from(push.sequence.max(0)).expect("non-negative");
                    let update = OrderBookUpdate {
                        listing: listing.clone(),
                        is_snapshot: true,
                        first_sequence: seq,
                        last_sequence: seq,
                        previous_sequence: None,
                        timestamp: now_unix_millis(),
                        bids: parse_depth_levels(&push.bid, depth),
                        asks: parse_depth_levels(&push.ask, depth),
                    };
                    let _ = producer.try_push(update);
                }
            }
        }
    }
}

async fn pump_trades(
    native: SmolStr,
    mut rx: mpsc::Receiver<(u8, bytes::Bytes)>,
    _guard: PushSubGuard,
    close_reason: Arc<AtomicU8>,
    producer: StreamProducer<MarketTrade>,
) {
    let cancel = producer.cancel_token();
    let mut next_id: u64 = 0;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                producer.close(StreamCloseReason::Cancelled);
                return;
            }
            item = rx.recv() => {
                let Some((_, body)) = item else {
                    producer.close(decode_close_reason(close_reason.load(Ordering::Acquire)));
                    return;
                };
                if let Ok(push) = PushTrade::decode(body)
                    && push.symbol.eq_ignore_ascii_case(native.as_str())
                {
                    for trade in &push.trade {
                        next_id += 1;
                        if let Some(parsed) = parse_trade(trade, next_id) {
                            let _ = producer.try_push(parsed);
                        }
                    }
                }
            }
        }
    }
}

async fn pump_ticker(
    native: SmolStr,
    listing: ListingKey,
    mut rx: mpsc::Receiver<(u8, bytes::Bytes)>,
    _guard: PushSubGuard,
    close_reason: Arc<AtomicU8>,
    producer: StreamProducer<Ticker>,
) {
    let cancel = producer.cancel_token();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                producer.close(StreamCloseReason::Cancelled);
                return;
            }
            item = rx.recv() => {
                let Some((_, body)) = item else {
                    producer.close(decode_close_reason(close_reason.load(Ordering::Acquire)));
                    return;
                };
                if let Ok(push) = PushQuote::decode(body)
                    && push.symbol.eq_ignore_ascii_case(native.as_str())
                    && let Some(ticker) = parse_push_quote(listing.clone(), &push)
                {
                    let _ = producer.try_push(ticker);
                }
            }
        }
    }
}

pub(crate) fn parse_candlestick(raw: &Candlestick) -> Option<Candle> {
    let open_time = UnixMillis::from_secs(raw.timestamp)?;
    let open = parse_positive_decimal(&raw.open)?;
    let high = parse_positive_decimal(&raw.high)?;
    let low = parse_positive_decimal(&raw.low)?;
    let close = parse_positive_decimal(&raw.close)?;
    let volume = Decimal::from(raw.volume.max(0));
    let quote_volume = parse_non_negative_decimal(&raw.turnover).unwrap_or(Decimal::ZERO);
    Some(Candle {
        open_time,
        open,
        high,
        low,
        close,
        volume,
        quote_volume,
        is_closed: true,
    })
}

fn parse_depth_levels(levels: &[Depth], max_depth: u16) -> Vec<OrderBookLevel> {
    let cap = if max_depth > 0 {
        levels.len().min(usize::from(max_depth))
    } else {
        levels.len()
    };
    let mut out = Vec::with_capacity(cap);
    for level in levels {
        if max_depth > 0 && out.len() >= usize::from(max_depth) {
            break;
        }
        if level.volume > 0
            && let Some(price) = parse_positive_decimal(&level.price)
        {
            out.push(OrderBookLevel {
                price,
                quantity: Decimal::from(level.volume),
            });
        }
    }
    out
}

pub(crate) fn parse_trade(raw: &Trade, id: u64) -> Option<MarketTrade> {
    if raw.volume <= 0 {
        return None;
    }
    let timestamp = UnixMillis::from_secs(raw.timestamp)?;
    let price = parse_positive_decimal(&raw.price)?;
    let side = if raw.direction == 1 {
        TradeSide::Sell
    } else {
        TradeSide::Buy
    };
    Some(MarketTrade {
        id,
        timestamp,
        side,
        price,
        quantity: Decimal::from(raw.volume),
    })
}

pub(crate) fn parse_security_quote(listing: ListingKey, q: &SecurityQuote) -> Option<Ticker> {
    let mut best_ts = q.timestamp;
    let mut best_last = q.last_done.as_str();
    let mut best_high = q.high.as_str();
    let mut best_low = q.low.as_str();
    let mut best_vol = q.volume;
    let mut best_turnover = q.turnover.as_str();

    for ext in [
        q.pre_market_quote.as_ref(),
        q.post_market_quote.as_ref(),
        q.over_night_quote.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if ext.timestamp > best_ts && parse_positive_decimal(&ext.last_done).is_some() {
            best_ts = ext.timestamp;
            best_last = ext.last_done.as_str();
            best_high = ext.high.as_str();
            best_low = ext.low.as_str();
            best_vol = ext.volume;
            best_turnover = ext.turnover.as_str();
        }
    }

    let timestamp = UnixMillis::from_secs(best_ts)?;
    let last = parse_decimal(best_last)?;
    let open = parse_positive_decimal(&q.open)
        .or_else(|| parse_positive_decimal(&q.prev_close))
        .unwrap_or(last);
    Some(Ticker {
        listing,
        timestamp,
        monotonic_id: None,
        open,
        high: parse_positive_decimal(best_high),
        low: parse_positive_decimal(best_low),
        last,
        volume: Decimal::from(best_vol.max(0)),
        quote_volume: parse_non_negative_decimal(best_turnover),
        mark_price: None,
        index_price: None,
    })
}

pub(crate) fn parse_push_quote(listing: ListingKey, q: &PushQuote) -> Option<Ticker> {
    let timestamp = UnixMillis::from_secs(q.timestamp)?;
    let last = parse_decimal(&q.last_done)?;
    let open = parse_positive_decimal(&q.open).unwrap_or(last);
    Some(Ticker {
        listing,
        timestamp,
        monotonic_id: Some(q.sequence),
        open,
        high: parse_positive_decimal(&q.high),
        low: parse_positive_decimal(&q.low),
        last,
        volume: Decimal::from(q.volume.max(0)),
        quote_volume: parse_non_negative_decimal(&q.turnover),
        mark_price: None,
        index_price: None,
    })
}

fn now_unix_millis() -> UnixMillis {
    UnixMillis::new(jiff::Timestamp::now().as_millisecond()).unwrap_or(UnixMillis::ZERO)
}
