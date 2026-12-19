use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame,
    },
    venue::{CapabilityId, OKX_SPOT, OKX_SWAP, ScopeDescriptor, VenueId, VenueRoute},
};
use market_runtime::adapter::{
    HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
    PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
};
use parking_lot::RwLock;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    dto::{
        OkxCandleRow, OkxInstrumentDto, OkxLiquidationDto, OkxOpenInterestRow, OkxRatioRow,
        OkxRestBookDto, OkxTakerVolumeRow, OkxTickerDto, OkxTradeDto, OkxWsPush,
    },
    endpoints::{
        CatalogIndex, OKX_CANDLES_MAX_LIMIT, OKX_HISTORY_CANDLES_MAX_LIMIT,
        OKX_ORDER_BOOK_MAX_DEPTH, OKX_ROUTE_KEY, OKX_RUBIK_MAX_LIMIT, OKX_TIMEFRAMES,
        OKX_TRADES_MAX_LIMIT, OkxEndpoints, OkxScope, build_http_url, okx_bar, okx_stats_period,
        parse_scope, require_swap_scope, resolve_listing_inst_id, resolve_swap_inst_id,
        scope_capabilities, validate_adjustment, validate_depth,
    },
    http::get_okx_data,
    parse::{
        parse_candle, parse_instrument, parse_liquidation, parse_open_interest_row,
        parse_ratio_row, parse_rest_book, parse_taker_volume_row, parse_ticker, parse_trade,
    },
    ws::{
        BookPumpConfig, OkxBookTracker, OkxWsFilter, OkxWsTarget, open_ws_subscription,
        spawn_book_stream, spawn_ws_stream,
    },
};

pub struct OkxAdapter {
    endpoints: Option<OkxEndpoints>,
    next_ws_id: AtomicU64,
    catalog: Arc<RwLock<CatalogIndex>>,
}

impl Default for OkxAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl OkxAdapter {
    pub fn new() -> Self {
        Self {
            endpoints: None,
            next_ws_id: AtomicU64::new(0),
            catalog: Arc::new(RwLock::new(CatalogIndex::default())),
        }
    }

    pub fn with_endpoints(endpoints: OkxEndpoints) -> Self {
        Self {
            endpoints: Some(endpoints),
            next_ws_id: AtomicU64::new(0),
            catalog: Arc::new(RwLock::new(CatalogIndex::default())),
        }
    }

    pub fn resolve_endpoints(&self, ctx: &VenueContext) -> OkxEndpoints {
        match &self.endpoints {
            Some(ep) => ep.clone(),
            None => OkxEndpoints::for_region(ctx.venues_config.borrow().settings.okx_region),
        }
    }

    fn next_sub_id(&self) -> SmolStr {
        let id = self.next_ws_id.fetch_add(1, Ordering::Relaxed) + 1;
        format_smolstr!("{id}")
    }

    fn fetch_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
        capability: CapabilityId,
        path: &'static str,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let symbol = resolve_swap_inst_id(&self.catalog, &query.listing, capability)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", query.limit.min(OKX_RUBIK_MAX_LIMIT));
            let period = okx_stats_period(query.timeframe);
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                path,
                &[
                    ("instId", symbol.as_str()),
                    ("period", period),
                    ("limit", limit_str.as_str()),
                ],
            )?;
            let rows: Vec<OkxRatioRow> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let mut points = Vec::with_capacity(rows.len());
            for row in &rows {
                points.push(parse_ratio_row(row)?);
            }
            points.sort_by_key(|p| p.timestamp);
            Ok(points)
        })
    }
}

fn build_candles_url(
    base: &Url,
    path: &str,
    symbol: &str,
    bar: &str,
    limit: usize,
    start: Option<UnixMillis>,
    end: Option<UnixMillis>,
) -> Url {
    let limit_str = format_smolstr!("{limit}");
    let before_str = start.map(|s| format_smolstr!("{}", s.as_i64() - 1));
    let after_str = end.map(|e| format_smolstr!("{}", e.as_i64().saturating_add(1)));
    let mut params = Vec::with_capacity(5);
    params.push(("instId", symbol));
    params.push(("bar", bar));
    params.push(("limit", limit_str.as_str()));
    if let Some(before) = before_str.as_deref() {
        params.push(("before", before));
    }
    if let Some(after) = after_str.as_deref() {
        params.push(("after", after));
    }
    build_http_url(base, path, &params)
}

impl VenueAdapter for OkxAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Okx
    }

    fn probe_target(&self, ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = Url::parse(self.resolve_endpoints(ctx).ws_public_url().as_str()).ok()?;
        Some(VenueProbeTarget {
            route_key: OKX_ROUTE_KEY,
            url,
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async move {
            let base = self.resolve_endpoints(ctx).http_base_url()?;
            let spot_url =
                build_http_url(&base, "/api/v5/public/instruments", &[("instType", "SPOT")]);
            let swap_url =
                build_http_url(&base, "/api/v5/public/instruments", &[("instType", "SWAP")]);
            let (spot_rows, swap_rows): (Vec<OkxInstrumentDto>, Vec<OkxInstrumentDto>) = tokio::try_join!(
                get_okx_data(ctx, spot_url, cancel),
                get_okx_data(ctx, swap_url, cancel),
            )?;

            let spot_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
            let swap_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
            let scopes = vec![
                ScopeDescriptor {
                    route: spot_route.clone(),
                    capabilities: scope_capabilities(OkxScope::Spot),
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: swap_route.clone(),
                    capabilities: scope_capabilities(OkxScope::Swap),
                    has_catalog: true,
                },
            ];

            let mut listings = Vec::with_capacity(spot_rows.len() + swap_rows.len());
            for row in spot_rows {
                if let Some(item) = parse_instrument(OkxScope::Spot, &spot_route, row) {
                    listings.push(item);
                }
            }
            for row in swap_rows {
                if let Some(item) = parse_instrument(OkxScope::Swap, &swap_route, row) {
                    listings.push(item);
                }
            }

            *self.catalog.write() = CatalogIndex::from_listings(&listings);
            Ok(LoadedCatalog { scopes, listings })
        })
    }

    fn disconnect(&self) {
        *self.catalog.write() = CatalogIndex::default();
        self.next_ws_id.store(0, Ordering::Relaxed);
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        parse_scope(route)?;
        Ok(OKX_TIMEFRAMES.to_vec())
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        parse_scope(route)?;
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        parse_scope(route)?;
        Ok(OKX_ORDER_BOOK_MAX_DEPTH)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        Some(self)
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        Some(self)
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        None
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

impl MarketFeedAdapter for OkxAdapter {
    fn candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let (_, symbol) = resolve_listing_inst_id(&self.catalog, &query.listing)?;
            validate_adjustment(query.adjustment)?;
            let bar = okx_bar(query.timeframe)?;
            if let (Some(start), Some(end)) = (query.start, query.end)
                && start > end
            {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("candle start must not exceed end"),
                });
            }
            if query.limit == 0 {
                return Ok(Vec::new());
            }

            let base = self.resolve_endpoints(ctx).http_base_url()?;
            let cancel = ctx.transport.lifecycle().token();
            let recent_url = build_candles_url(
                &base,
                "/api/v5/market/candles",
                symbol.as_str(),
                bar,
                query.limit.min(OKX_CANDLES_MAX_LIMIT),
                query.start,
                query.end,
            );
            let mut rows: Vec<OkxCandleRow> = get_okx_data(ctx, recent_url, &cancel).await?;
            if rows.is_empty() && query.end.is_some() {
                let history_url = build_candles_url(
                    &base,
                    "/api/v5/market/history-candles",
                    symbol.as_str(),
                    bar,
                    query.limit.min(OKX_HISTORY_CANDLES_MAX_LIMIT),
                    query.start,
                    query.end,
                );
                rows = get_okx_data(ctx, history_url, &cancel).await?;
            }

            let mut candles = Vec::with_capacity(rows.len());
            for row in &rows {
                candles.push(parse_candle(row)?);
            }
            candles.sort_by_key(|c| c.open_time);
            Ok(candles)
        })
    }

    fn subscribe_candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async move {
            let (_, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            validate_adjustment(adjustment)?;
            let bar = okx_bar(timeframe)?;
            let channel = format_smolstr!("candle{bar}");
            let endpoints = self.resolve_endpoints(ctx);
            let sub_id = self.next_sub_id();
            let filter = OkxWsFilter::Instrument { channel, inst_id };
            let (_, ws_sub, _, _) =
                open_ws_subscription(ctx, &endpoints, OkxWsTarget::Business, &sub_id, &filter)
                    .await?;
            Ok(spawn_ws_stream(ctx, ws_sub, sub_id, filter, |payload| {
                let Ok(push) = serde_json::from_str::<OkxWsPush<OkxCandleRow>>(payload) else {
                    return Vec::new();
                };
                push.data
                    .iter()
                    .filter_map(|row| parse_candle(row).ok())
                    .collect()
            }))
        })
    }

    fn order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let (_, symbol) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let sz = validate_depth(depth)?;
            let sz_str = format_smolstr!("{sz}");
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/market/books",
                &[("instId", symbol.as_str()), ("sz", sz_str.as_str())],
            )?;
            let rows: Vec<OkxRestBookDto> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let Some(first) = rows.first() else {
                return Err(MarketError::NoOrderBook);
            };
            parse_rest_book(listing, first)
        })
    }

    fn subscribe_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async move {
            let (_, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let sz = validate_depth(depth)?;
            let full_snapshot_channel = sz <= 5;
            let channel = if full_snapshot_channel {
                SmolStr::new_static("books5")
            } else {
                SmolStr::new_static("books")
            };
            let filter = OkxWsFilter::Instrument { channel, inst_id };
            let endpoints = self.resolve_endpoints(ctx);
            let sub_id = self.next_sub_id();
            let (session, ws_sub, unsub_msg, resub_msg) =
                open_ws_subscription(ctx, &endpoints, OkxWsTarget::Public, &sub_id, &filter)
                    .await?;
            let cfg = BookPumpConfig {
                session: Some(session),
                sub_id,
                listing,
                filter,
                tracker: OkxBookTracker::new(full_snapshot_channel),
                unsub_msg,
                resub_msg,
            };
            Ok(spawn_book_stream(ctx, ws_sub, cfg))
        })
    }

    fn trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let (_, symbol) = resolve_listing_inst_id(&self.catalog, &listing)?;
            if limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", limit.min(OKX_TRADES_MAX_LIMIT));
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/market/trades",
                &[("instId", symbol.as_str()), ("limit", limit_str.as_str())],
            )?;
            let rows: Vec<OkxTradeDto> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let mut trades = Vec::with_capacity(rows.len());
            for row in &rows {
                trades.push(parse_trade(row)?);
            }
            trades.sort_by_key(|t| (t.timestamp, t.id));
            Ok(trades)
        })
    }

    fn subscribe_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let (_, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let endpoints = self.resolve_endpoints(ctx);
            let sub_id = self.next_sub_id();
            let filter = OkxWsFilter::Instrument {
                channel: SmolStr::new_static("trades"),
                inst_id,
            };
            let (_, ws_sub, _, _) =
                open_ws_subscription(ctx, &endpoints, OkxWsTarget::Public, &sub_id, &filter)
                    .await?;
            Ok(spawn_ws_stream(ctx, ws_sub, sub_id, filter, |payload| {
                let Ok(push) = serde_json::from_str::<OkxWsPush<OkxTradeDto>>(payload) else {
                    return Vec::new();
                };
                push.data
                    .iter()
                    .filter_map(|row| parse_trade(row).ok())
                    .collect()
            }))
        })
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async move {
            require_swap_scope(&route, CapabilityId::ForceOrder)?;
            let endpoints = self.resolve_endpoints(ctx);
            let sub_id = self.next_sub_id();
            let filter = OkxWsFilter::InstType {
                channel: SmolStr::new_static("liquidation-orders"),
                inst_type: "SWAP",
            };
            let (_, ws_sub, _, _) =
                open_ws_subscription(ctx, &endpoints, OkxWsTarget::Public, &sub_id, &filter)
                    .await?;
            let catalog = Arc::clone(&self.catalog);
            Ok(spawn_ws_stream(
                ctx,
                ws_sub,
                sub_id,
                filter,
                move |payload| {
                    let Ok(push) = serde_json::from_str::<OkxWsPush<OkxLiquidationDto>>(payload)
                    else {
                        return Vec::new();
                    };
                    let guard = catalog.read();
                    push.data
                        .iter()
                        .filter_map(|item| {
                            guard
                                .resolve_listing(&route, &item.inst_id)
                                .map(|listing| parse_liquidation(&listing, item))
                        })
                        .flatten()
                        .collect()
                },
            ))
        })
    }

    fn ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
        Box::pin(async move {
            let (scope, symbol) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let endpoints = self.resolve_endpoints(ctx);
            let url =
                endpoints.http_url("/api/v5/market/ticker", &[("instId", symbol.as_str())])?;
            let rows: Vec<OkxTickerDto> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let Some(first) = rows.into_iter().next() else {
                return Err(MarketError::ListingNotFound(listing));
            };
            parse_ticker(scope, listing, first)
        })
    }

    fn all_tickers<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async move {
            let scope = parse_scope(&route)?;
            let endpoints = self.resolve_endpoints(ctx);
            let url =
                endpoints.http_url("/api/v5/market/tickers", &[("instType", scope.inst_type())])?;
            let rows: Vec<OkxTickerDto> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let catalog = self.catalog.read();
            Ok(rows
                .into_iter()
                .filter_map(|row| {
                    let listing = catalog.resolve_listing(&route, &row.inst_id)?;
                    parse_ticker(scope, listing, row).ok()
                })
                .collect())
        })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async move {
            let (scope, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let endpoints = self.resolve_endpoints(ctx);
            let sub_id = self.next_sub_id();
            let filter = OkxWsFilter::Instrument {
                channel: SmolStr::new_static("tickers"),
                inst_id: inst_id.clone(),
            };
            let (_, ws_sub, _, _) =
                open_ws_subscription(ctx, &endpoints, OkxWsTarget::Public, &sub_id, &filter)
                    .await?;
            Ok(spawn_ws_stream(
                ctx,
                ws_sub,
                sub_id,
                filter,
                move |payload| {
                    let Ok(push) = serde_json::from_str::<OkxWsPush<OkxTickerDto>>(payload) else {
                        return Vec::new();
                    };
                    push.data
                        .into_iter()
                        .filter(|row| row.inst_id == inst_id)
                        .filter_map(|row| parse_ticker(scope, listing.clone(), row).ok())
                        .collect()
                },
            ))
        })
    }
}

impl PerpStatsAdapter for OkxAdapter {
    fn open_interest<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async move {
            let symbol =
                resolve_swap_inst_id(&self.catalog, &query.listing, CapabilityId::OpenInterest)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", query.limit.min(OKX_RUBIK_MAX_LIMIT));
            let period = okx_stats_period(query.timeframe);
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/rubik/stat/contracts/open-interest-history",
                &[
                    ("instId", symbol.as_str()),
                    ("period", period),
                    ("limit", limit_str.as_str()),
                ],
            )?;
            let rows: Vec<OkxOpenInterestRow> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let mut points = Vec::with_capacity(rows.len());
            for row in &rows {
                points.push(parse_open_interest_row(row)?);
            }
            points.sort_by_key(|p| p.timestamp);
            Ok(points)
        })
    }

    fn top_trader_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.fetch_ratio(
            ctx,
            query,
            CapabilityId::TopTraderAccountRatio,
            "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract-top-trader",
        )
    }

    fn top_trader_position_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.fetch_ratio(
            ctx,
            query,
            CapabilityId::TopTraderPositionRatio,
            "/api/v5/rubik/stat/contracts/long-short-position-ratio-contract-top-trader",
        )
    }

    fn long_short_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.fetch_ratio(
            ctx,
            query,
            CapabilityId::LongShortAccountRatio,
            "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract",
        )
    }

    fn taker_volume<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async move {
            let symbol =
                resolve_swap_inst_id(&self.catalog, &query.listing, CapabilityId::TakerVolume)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", query.limit.min(OKX_RUBIK_MAX_LIMIT));
            let period = okx_stats_period(query.timeframe);
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/rubik/stat/taker-volume-contract",
                &[
                    ("instId", symbol.as_str()),
                    ("period", period),
                    ("unit", "0"),
                    ("limit", limit_str.as_str()),
                ],
            )?;
            let rows: Vec<OkxTakerVolumeRow> =
                get_okx_data(ctx, url, &ctx.transport.lifecycle().token()).await?;
            let mut points = Vec::with_capacity(rows.len());
            for row in &rows {
                points.push(parse_taker_volume_row(row)?);
            }
            points.sort_by_key(|p| p.timestamp);
            Ok(points)
        })
    }
}
