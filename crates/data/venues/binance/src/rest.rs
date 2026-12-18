use data_core::{
    decimal::{Decimal, parse_positive_decimal},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{
        Adjustment, Candle, CandleQuery, LongShortRatioPoint, MarketTrade, OpenInterestPoint,
        OrderBookSnapshot, StatsQuery, TakerVolumePoint, Ticker, TradeSide,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId,
        VenueRoute, venue_descriptor,
    },
};
use market_runtime::adapter::{LoadedCatalog, VenueContext};
use parking_lot::RwLock;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    dto::{
        DepthSnapshotDto, ExchangeFilterDto, ExchangeInfoResponse, ExchangeSymbolDto, KlineRowDto,
        OneOrMany, OpenInterestDto, RatioDto, RestTickerDto, RestTradeDto, TakerVolumeDto,
    },
    endpoints::{
        BinanceEndpoints, BinanceScope, CatalogIndex, binance_interval, depth_request_limit,
        resolve_http_origin, resolve_listing, url_with_path,
    },
    http::{
        get_json, now_millis, parse_levels, parse_opt_non_negative, parse_req_non_negative,
        parse_req_positive, sort_levels,
    },
};

pub(crate) async fn load_catalog(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    cancel: &CancellationToken,
    catalog: &RwLock<CatalogIndex>,
) -> Result<LoadedCatalog, MarketError> {
    let spot_origin = resolve_http_origin(endpoints, ctx, BinanceScope::Spot);
    let perp_origin = resolve_http_origin(endpoints, ctx, BinanceScope::UsdMPerp);
    let spot_url = url_with_path(spot_origin.as_str(), "/api/v3/exchangeInfo")?;
    let perp_url = url_with_path(perp_origin.as_str(), "/fapi/v1/exchangeInfo")?;

    let (spot_info, perp_info) = tokio::try_join!(
        get_json::<ExchangeInfoResponse>(ctx, spot_url, cancel),
        get_json::<ExchangeInfoResponse>(ctx, perp_url, cancel),
    )?;

    let descriptor = venue_descriptor(VenueId::Binance);
    let scopes: Vec<ScopeDescriptor> = descriptor
        .scopes
        .iter()
        .map(|spec| ScopeDescriptor {
            route: VenueRoute::new_static(VenueId::Binance, spec.scope),
            capabilities: spec.capabilities,
            has_catalog: spec.has_catalog,
        })
        .collect();
    let spot_caps = scopes[0].capabilities;
    let perp_caps = scopes[1].capabilities;

    let mut listings = Vec::with_capacity(spot_info.symbols.len() + perp_info.symbols.len());
    let mut index = CatalogIndex::default();
    append_exchange_listings(
        BinanceScope::Spot,
        spot_info.symbols,
        spot_caps,
        &mut listings,
        &mut index,
    );
    append_exchange_listings(
        BinanceScope::UsdMPerp,
        perp_info.symbols,
        perp_caps,
        &mut listings,
        &mut index,
    );

    *catalog.write() = index;

    Ok(LoadedCatalog { scopes, listings })
}

fn append_exchange_listings(
    scope: BinanceScope,
    symbols: Vec<ExchangeSymbolDto>,
    capabilities: CapabilitySet,
    out: &mut Vec<ListingInfo>,
    index: &mut CatalogIndex,
) {
    let route = match scope {
        BinanceScope::Spot => VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        BinanceScope::UsdMPerp => VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
    };

    for sym in symbols {
        if scope == BinanceScope::UsdMPerp
            && !matches!(
                sym.contract_type.as_deref(),
                Some("PERPETUAL" | "TRADIFI_PERPETUAL")
            )
        {
            continue;
        }
        if sym.symbol.is_empty() || sym.base_asset.is_empty() || sym.quote_asset.is_empty() {
            continue;
        }
        let Some((price_tick, qty_step)) = extract_tick_and_step(&sym.filters) else {
            continue;
        };
        let instrument = match scope {
            BinanceScope::Spot => Instrument::Spot {
                base: sym.base_asset,
                quote: sym.quote_asset,
                disambiguator: None,
            },
            BinanceScope::UsdMPerp => {
                let settle = sym
                    .margin_asset
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| sym.quote_asset.clone());
                Instrument::Perpetual {
                    base: sym.base_asset,
                    quote: sym.quote_asset,
                    settle,
                }
            }
        };
        let key = instrument.listing_key(route.clone());
        index.insert(key.clone(), sym.symbol.as_str());
        out.push(ListingInfo {
            key,
            instrument,
            status: map_listing_status(sym.status.as_str()),
            description: None,
            native_symbol: sym.symbol,
            price_tick,
            qty_step,
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities,
        });
    }
}

fn extract_tick_and_step(filters: &[ExchangeFilterDto]) -> Option<(Decimal, Decimal)> {
    let mut price_tick = None;
    let mut qty_step = None;
    for filter in filters {
        if filter.filter_type.as_str() == "PRICE_FILTER"
            && let Some(raw) = filter.tick_size.as_deref()
        {
            price_tick = parse_positive_decimal(raw);
        } else if filter.filter_type.as_str() == "LOT_SIZE"
            && let Some(raw) = filter.step_size.as_deref()
        {
            qty_step = parse_positive_decimal(raw);
        }
    }
    Some((price_tick?, qty_step?))
}

pub(crate) fn map_listing_status(raw: &str) -> ListingStatus {
    match raw {
        "TRADING" => ListingStatus::Trading,
        "PRE_TRADING" | "PENDING_TRADING" => ListingStatus::Scheduled,
        "DELIVERING" | "DELIVERED" | "CLOSE" => ListingStatus::Expired,
        "PRE_SETTLE" | "SETTLING" => ListingStatus::Settled,
        _ => ListingStatus::Halted,
    }
}

pub(crate) fn parse_candle_row(row: KlineRowDto, now: i64) -> Result<Candle, MarketError> {
    let open = parse_req_non_negative(row.open.as_str(), "open")?;
    let high = parse_req_non_negative(row.high.as_str(), "high")?;
    let low = parse_req_non_negative(row.low.as_str(), "low")?;
    let close = parse_req_non_negative(row.close.as_str(), "close")?;
    let volume = parse_req_non_negative(row.volume.as_str(), "volume")?;
    let quote_volume = parse_opt_non_negative(row.quote_volume.as_deref(), "quote_volume")?
        .unwrap_or(Decimal::ZERO);
    let is_closed = row.close_time.is_none_or(|ct| ct.as_i64() <= now);
    Ok(Candle {
        open_time: row.open_time,
        open,
        high,
        low,
        close,
        volume,
        quote_volume,
        is_closed,
    })
}

pub(crate) async fn fetch_candles(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: CandleQuery,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Vec<Candle>, MarketError> {
    let (scope, symbol) = resolve_listing(&query.listing, catalog)?;
    if query.adjustment != Adjustment::None {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("binance does not support price adjustments"),
        });
    }
    let interval = binance_interval(scope, query.timeframe)?;
    if let (Some(start), Some(end)) = (query.start, query.end)
        && start > end
    {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("candle start time exceeds end time"),
        });
    }
    if query.limit == 0 {
        return Ok(Vec::new());
    }

    let (path, max_limit) = match scope {
        BinanceScope::Spot => ("/api/v3/klines", 1000usize),
        BinanceScope::UsdMPerp => ("/fapi/v1/klines", 1500usize),
    };
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{}", query.limit.min(max_limit));
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("symbol", symbol.as_str());
        pairs.append_pair("interval", interval);
        pairs.append_pair("limit", limit_str.as_str());
        if let Some(start) = query.start {
            let start_str = format_smolstr!("{}", start.as_i64());
            pairs.append_pair("startTime", start_str.as_str());
        }
        if let Some(end) = query.end {
            let end_str = format_smolstr!("{}", end.as_i64());
            pairs.append_pair("endTime", end_str.as_str());
        }
    }

    let cancel = ctx.transport.lifecycle().token();
    let rows: Vec<KlineRowDto> = get_json(ctx, url, &cancel).await?;
    let now = now_millis();
    let mut candles = Vec::with_capacity(rows.len());
    for row in rows {
        candles.push(parse_candle_row(row, now)?);
    }
    Ok(candles)
}

pub(crate) async fn fetch_order_book(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    depth: u16,
    cancel: &CancellationToken,
    catalog: &RwLock<CatalogIndex>,
) -> Result<OrderBookSnapshot, MarketError> {
    let (scope, symbol) = resolve_listing(&listing, catalog)?;
    let limit = depth_request_limit(scope, depth)?;
    let path = match scope {
        BinanceScope::Spot => "/api/v3/depth",
        BinanceScope::UsdMPerp => "/fapi/v1/depth",
    };
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{limit}");
    url.query_pairs_mut()
        .append_pair("symbol", symbol.as_str())
        .append_pair("limit", limit_str.as_str());

    let dto: DepthSnapshotDto = get_json(ctx, url, cancel).await?;
    let mut bids = parse_levels(&dto.bids, true)?;
    let mut asks = parse_levels(&dto.asks, true)?;
    sort_levels(&mut bids, &mut asks);
    bids.truncate(depth as usize);
    asks.truncate(depth as usize);

    Ok(OrderBookSnapshot {
        listing,
        sequence: dto.last_update_id,
        timestamp: dto.event_time.unwrap_or(UnixMillis::ZERO),
        bids,
        asks,
    })
}

pub(crate) async fn fetch_trades(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    limit: usize,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Vec<MarketTrade>, MarketError> {
    let (scope, symbol) = resolve_listing(&listing, catalog)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let path = match scope {
        BinanceScope::Spot => "/api/v3/trades",
        BinanceScope::UsdMPerp => "/fapi/v1/trades",
    };
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{}", limit.min(1000));
    url.query_pairs_mut()
        .append_pair("symbol", symbol.as_str())
        .append_pair("limit", limit_str.as_str());

    let cancel = ctx.transport.lifecycle().token();
    let dtos: Vec<RestTradeDto> = get_json(ctx, url, &cancel).await?;
    let mut trades = Vec::with_capacity(dtos.len());
    for dto in dtos {
        let price = parse_req_positive(dto.price.as_str(), "price")?;
        let quantity = parse_req_non_negative(dto.qty.as_str(), "qty")?;
        let side = if dto.is_buyer_maker {
            TradeSide::Sell
        } else {
            TradeSide::Buy
        };
        trades.push(MarketTrade {
            id: dto.id,
            timestamp: dto.time,
            side,
            price,
            quantity,
        });
    }
    Ok(trades)
}

pub(crate) async fn fetch_ticker(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Ticker, MarketError> {
    let (scope, symbol) = resolve_listing(&listing, catalog)?;
    let path = ticker_path(scope);
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    url.query_pairs_mut().append_pair("symbol", symbol.as_str());

    let cancel = ctx.transport.lifecycle().token();
    let dto: RestTickerDto = get_json(ctx, url, &cancel).await?;
    parse_ticker(listing, dto)
}

pub(crate) async fn fetch_all_tickers(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    route: VenueRoute,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Vec<Ticker>, MarketError> {
    let scope = BinanceScope::from_route(&route)?;
    let path = ticker_path(scope);
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let url = url_with_path(origin.as_str(), path)?;

    let cancel = ctx.transport.lifecycle().token();
    let dtos: Vec<RestTickerDto> = get_json(ctx, url, &cancel).await?;
    let index = catalog.read();
    let mut tickers = Vec::with_capacity(dtos.len());
    for dto in dtos {
        let Some(listing) = index.resolve_native(&route, dto.symbol.as_str()) else {
            continue;
        };
        tickers.push(parse_ticker(listing, dto)?);
    }
    Ok(tickers)
}

const fn ticker_path(scope: BinanceScope) -> &'static str {
    match scope {
        BinanceScope::Spot => "/api/v3/ticker/24hr",
        BinanceScope::UsdMPerp => "/fapi/v1/ticker/24hr",
    }
}

pub(crate) fn parse_ticker(listing: ListingKey, dto: RestTickerDto) -> Result<Ticker, MarketError> {
    let open = parse_req_non_negative(dto.open_price.as_str(), "openPrice")?;
    let high = parse_opt_non_negative(dto.high_price.as_deref(), "highPrice")?;
    let low = parse_opt_non_negative(dto.low_price.as_deref(), "lowPrice")?;
    let last = parse_req_non_negative(dto.last_price.as_str(), "lastPrice")?;
    let volume = parse_req_non_negative(dto.volume.as_str(), "volume")?;
    let quote_volume = parse_opt_non_negative(dto.quote_volume.as_deref(), "quoteVolume")?;
    Ok(Ticker {
        listing,
        timestamp: dto.close_time.unwrap_or(UnixMillis::ZERO),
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

fn build_stats_url(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: &StatsQuery,
    capability: CapabilityId,
    path: &'static str,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Option<Url>, MarketError> {
    BinanceScope::require_perp(&query.listing.route, capability)?;
    let (_, symbol) = resolve_listing(&query.listing, catalog)?;
    if query.limit == 0 {
        return Ok(None);
    }
    let origin = resolve_http_origin(endpoints, ctx, BinanceScope::UsdMPerp);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{}", query.limit.min(500));
    url.query_pairs_mut()
        .append_pair("symbol", symbol.as_str())
        .append_pair("period", query.timeframe.label())
        .append_pair("limit", limit_str.as_str());
    Ok(Some(url))
}

pub(crate) async fn fetch_open_interest(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: StatsQuery,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Vec<OpenInterestPoint>, MarketError> {
    let Some(url) = build_stats_url(
        endpoints,
        ctx,
        &query,
        CapabilityId::OpenInterest,
        "/futures/data/openInterestHist",
        catalog,
    )?
    else {
        return Ok(Vec::new());
    };
    let cancel = ctx.transport.lifecycle().token();
    let rows = get_json::<OneOrMany<OpenInterestDto>>(ctx, url, &cancel)
        .await?
        .into_vec();
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        let quantity = parse_req_non_negative(row.sum_open_interest.as_str(), "sumOpenInterest")?;
        let notional = parse_opt_non_negative(
            row.sum_open_interest_value.as_deref(),
            "sumOpenInterestValue",
        )?;
        points.push(OpenInterestPoint {
            timestamp: row.timestamp,
            quantity,
            notional,
        });
    }
    Ok(points)
}

pub(crate) async fn fetch_ratio(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: StatsQuery,
    capability: CapabilityId,
    path: &'static str,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Vec<LongShortRatioPoint>, MarketError> {
    let Some(url) = build_stats_url(endpoints, ctx, &query, capability, path, catalog)? else {
        return Ok(Vec::new());
    };
    let cancel = ctx.transport.lifecycle().token();
    let rows = get_json::<OneOrMany<RatioDto>>(ctx, url, &cancel)
        .await?
        .into_vec();
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        let ratio = parse_req_non_negative(row.long_short_ratio.as_str(), "longShortRatio")?;
        points.push(LongShortRatioPoint {
            timestamp: row.timestamp,
            ratio,
        });
    }
    Ok(points)
}

pub(crate) async fn fetch_taker_volume(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: StatsQuery,
    catalog: &RwLock<CatalogIndex>,
) -> Result<Vec<TakerVolumePoint>, MarketError> {
    let Some(url) = build_stats_url(
        endpoints,
        ctx,
        &query,
        CapabilityId::TakerVolume,
        "/futures/data/takerlongshortRatio",
        catalog,
    )?
    else {
        return Ok(Vec::new());
    };
    let cancel = ctx.transport.lifecycle().token();
    let rows = get_json::<OneOrMany<TakerVolumeDto>>(ctx, url, &cancel)
        .await?
        .into_vec();
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        let buy_volume = parse_req_non_negative(row.buy_vol.as_str(), "buyVol")?;
        let sell_volume = parse_req_non_negative(row.sell_vol.as_str(), "sellVol")?;
        points.push(TakerVolumePoint {
            timestamp: row.timestamp,
            buy_volume,
            sell_volume,
        });
    }
    Ok(points)
}
