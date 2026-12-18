use ahash::{AHashMap, AHashSet};
use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, MarketTrade, OrderBookSnapshot,
        OrderBookUpdate, Ticker, TimeFrame,
    },
    venue::{CapabilityId, VenueRoute},
};
use market_runtime::adapter::{MarketFeedAdapter, VenueContext};
use smol_str::{SmolStr, format_smolstr};

use crate::{
    adapter::HyperliquidAdapter,
    catalog::{
        convert_book_parts, convert_candle, convert_ticker, convert_trade, normalize_perp_coin,
        now_millis, perp_listing_key, spot_pair_instrument,
    },
    client::noop_gap,
    config::{
        HYPERLIQUID_MAX_CANDLE_LIMIT, HYPERLIQUID_MAX_ORDER_BOOK_DEPTH, ScopeKind, parse_route,
        timeframe_step_ms, timeframe_to_hl,
    },
    rate_limit::{WEIGHT_HEAVY, WEIGHT_LIGHT},
    wire::{
        CandleSnapshotInner, CandleSnapshotReq, InfoCoinReq, InfoDexReq, InfoTypeReq, WireAssetCtx,
        WireCandle, WireL2Book, WirePerpMeta, WireSpotMeta, WireTrade, WsActiveAssetCtxData,
        WsCandleSub, WsCoinSub, decode_ws_channel,
    },
};

impl MarketFeedAdapter for HyperliquidAdapter {
    fn candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            if query.adjustment != Adjustment::None {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("hyperliquid only supports Adjustment::None"),
                });
            }
            let interval = timeframe_to_hl(query.timeframe)?;
            let coin = self.resolve_wire_coin(&query.listing)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit = query.limit.min(HYPERLIQUID_MAX_CANDLE_LIMIT);
            let now = now_millis();
            let end_ms = query.end.unwrap_or(now).as_i64();
            let start_ms = match query.start {
                Some(s) => s.as_i64(),
                None => end_ms
                    .saturating_sub(timeframe_step_ms(query.timeframe).saturating_mul(limit as i64))
                    .max(0),
            };
            if start_ms > end_ms {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("candle start time exceeds end time"),
                });
            }

            let cancel = ctx.transport.lifecycle().token();
            let req = CandleSnapshotReq {
                kind: "candleSnapshot",
                req: CandleSnapshotInner {
                    coin: coin.as_str(),
                    interval,
                    start_time: start_ms,
                    end_time: end_ms,
                },
            };
            let raw: Vec<WireCandle> = self
                .client()
                .post_info(ctx, &req, WEIGHT_HEAVY, &cancel)
                .await?;
            let mut candles: Vec<Candle> = raw.iter().map(|c| convert_candle(c, now)).collect();
            candles.sort_by_key(|c| c.open_time);
            if candles.len() > limit {
                let drop_n = candles.len() - limit;
                candles.drain(..drop_n);
            }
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
            if adjustment != Adjustment::None {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("hyperliquid only supports Adjustment::None"),
                });
            }
            let interval = timeframe_to_hl(timeframe)?;
            let coin = self.resolve_wire_coin(&listing)?;
            let sub = WsCandleSub {
                kind: "candle",
                coin: coin.as_str(),
                interval,
            };
            let target_coin = coin.clone();
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    (target_coin, interval),
                    noop_gap,
                    |text, (target_coin, target_interval), producer| {
                        let Some(data) = decode_ws_channel::<WireCandle>(text, &["candle"]) else {
                            return;
                        };
                        if data.symbol == *target_coin && data.interval.as_str() == *target_interval
                        {
                            let _ = producer.try_push(convert_candle(&data, now_millis()));
                        }
                    },
                )
                .await
        })
    }

    fn order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let coin = self.resolve_wire_coin(&listing)?;
            let limit = depth.min(HYPERLIQUID_MAX_ORDER_BOOK_DEPTH) as usize;
            let cancel = ctx.transport.lifecycle().token();
            let raw: WireL2Book = self
                .client()
                .post_info(
                    ctx,
                    &InfoCoinReq {
                        kind: "l2Book",
                        coin: coin.as_str(),
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let (timestamp, bids, asks) = convert_book_parts(&raw, limit);
            Ok(OrderBookSnapshot {
                listing,
                sequence: timestamp.as_i64() as u64,
                timestamp,
                bids,
                asks,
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
            let coin = self.resolve_wire_coin(&listing)?;
            let limit = depth.min(HYPERLIQUID_MAX_ORDER_BOOK_DEPTH) as usize;
            let sub = WsCoinSub {
                kind: "l2Book",
                coin: coin.as_str(),
            };
            let target_coin = coin.clone();
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    (target_coin, listing, limit),
                    noop_gap,
                    |text, (target_coin, key, max_depth), producer| {
                        let Some(data) = decode_ws_channel::<WireL2Book>(text, &["l2Book"]) else {
                            return;
                        };
                        if data.coin != *target_coin {
                            return;
                        }
                        let (timestamp, bids, asks) = convert_book_parts(&data, *max_depth);
                        let seq = timestamp.as_i64() as u64;
                        let _ = producer.try_push(OrderBookUpdate {
                            listing: key.clone(),
                            is_snapshot: true,
                            first_sequence: seq,
                            last_sequence: seq,
                            previous_sequence: None,
                            timestamp,
                            bids,
                            asks,
                        });
                    },
                )
                .await
        })
    }

    fn trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let coin = self.resolve_wire_coin(&listing)?;
            if limit == 0 {
                return Ok(Vec::new());
            }
            let cancel = ctx.transport.lifecycle().token();
            let raw: Vec<WireTrade> = self
                .client()
                .post_info(
                    ctx,
                    &InfoCoinReq {
                        kind: "recentTrades",
                        coin: coin.as_str(),
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(raw.iter().take(limit).map(convert_trade).collect())
        })
    }

    fn subscribe_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let coin = self.resolve_wire_coin(&listing)?;
            let sub = WsCoinSub {
                kind: "trades",
                coin: coin.as_str(),
            };
            let target_coin = coin.clone();
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    target_coin,
                    noop_gap,
                    |text, target_coin, producer| {
                        let Some(data) = decode_ws_channel::<Vec<WireTrade>>(text, &["trades"])
                        else {
                            return;
                        };
                        for item in &data {
                            if item.coin == *target_coin {
                                let _ = producer.try_push(convert_trade(item));
                            }
                        }
                    },
                )
                .await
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
            let all = self.all_tickers(ctx, listing.route.clone()).await?;
            all.into_iter()
                .find(|t| t.listing == listing)
                .ok_or(MarketError::ListingNotFound(listing))
        })
    }

    fn all_tickers<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async move {
            let scope = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let ts = now_millis();
            match scope {
                ScopeKind::CorePerp => {
                    let (meta, ctxs): (WirePerpMeta, Vec<WireAssetCtx>) = self
                        .client()
                        .post_info(
                            ctx,
                            &InfoDexReq {
                                kind: "metaAndAssetCtxs",
                                dex: None,
                            },
                            WEIGHT_HEAVY,
                            &cancel,
                        )
                        .await?;
                    Ok(build_perp_tickers(&route, None, &meta, &ctxs, ts))
                }
                ScopeKind::PerpDex(dex) => {
                    let (meta, ctxs): (WirePerpMeta, Vec<WireAssetCtx>) = self
                        .client()
                        .post_info(
                            ctx,
                            &InfoDexReq {
                                kind: "metaAndAssetCtxs",
                                dex: Some(dex),
                            },
                            WEIGHT_HEAVY,
                            &cancel,
                        )
                        .await?;
                    Ok(build_perp_tickers(&route, Some(dex), &meta, &ctxs, ts))
                }
                ScopeKind::CoreSpot => {
                    let (spot_meta, ctxs): (WireSpotMeta, Vec<WireAssetCtx>) = self
                        .client()
                        .post_info(
                            ctx,
                            &InfoTypeReq {
                                kind: "spotMetaAndAssetCtxs",
                            },
                            WEIGHT_HEAVY,
                            &cancel,
                        )
                        .await?;
                    Ok(self.build_spot_tickers(&route, &spot_meta, &ctxs, ts))
                }
                ScopeKind::OutcomeCore | ScopeKind::OutcomeVenue => {
                    let (_, ctxs): (WireSpotMeta, Vec<WireAssetCtx>) = self
                        .client()
                        .post_info(
                            ctx,
                            &InfoTypeReq {
                                kind: "spotMetaAndAssetCtxs",
                            },
                            WEIGHT_HEAVY,
                            &cancel,
                        )
                        .await?;
                    Ok(self.build_outcome_tickers(&route, &ctxs, ts))
                }
            }
        })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async move {
            let coin = self.resolve_wire_coin(&listing)?;
            let sub = WsCoinSub {
                kind: "activeAssetCtx",
                coin: coin.as_str(),
            };
            let target_coin = coin.clone();
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    (target_coin, listing),
                    noop_gap,
                    |text, (target_coin, key), producer| {
                        let Some(data) = decode_ws_channel::<WsActiveAssetCtxData>(
                            text,
                            &["activeAssetCtx", "activeSpotAssetCtx"],
                        ) else {
                            return;
                        };
                        if data.coin == *target_coin {
                            let _ = producer.try_push(convert_ticker(
                                key.clone(),
                                &data.ctx,
                                now_millis(),
                            ));
                        }
                    },
                )
                .await
        })
    }
}

fn build_perp_tickers(
    route: &VenueRoute,
    dex: Option<&str>,
    meta: &WirePerpMeta,
    ctxs: &[WireAssetCtx],
    ts: UnixMillis,
) -> Vec<Ticker> {
    let count = meta.universe.len().min(ctxs.len());
    let mut out = Vec::with_capacity(count);
    for (asset, ctx_item) in meta.universe.iter().zip(ctxs.iter()) {
        let (base, _) = normalize_perp_coin(asset.name.as_str(), dex);
        let listing = perp_listing_key(route, base);
        out.push(convert_ticker(listing, ctx_item, ts));
    }
    out
}

pub(crate) fn build_spot_coin_symbols(spot_meta: &WireSpotMeta) -> AHashMap<SmolStr, SmolStr> {
    let mut tokens = AHashMap::with_capacity(spot_meta.tokens.len());
    for token in &spot_meta.tokens {
        tokens.insert(token.index, token.name.as_str());
    }
    let mut used_symbols = AHashSet::with_capacity(spot_meta.universe.len());
    let mut map = AHashMap::with_capacity(spot_meta.universe.len() * 2);
    for pair in &spot_meta.universe {
        if let (Some(&base), Some(&quote)) =
            (tokens.get(&pair.tokens[0]), tokens.get(&pair.tokens[1]))
        {
            let symbol = spot_pair_instrument(
                SmolStr::new(base),
                SmolStr::new(quote),
                pair.index,
                &mut used_symbols,
            )
            .unified_symbol();
            map.insert(pair.name.clone(), symbol.clone());
            map.entry(format_smolstr!("@{}", pair.index))
                .or_insert(symbol);
        }
    }
    map
}
