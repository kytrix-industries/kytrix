use ahash::AHashMap;
use data_core::{
    address::EvmAddress,
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidOrderKind,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTransferDirection,
        HyperliquidUserFill, HyperliquidWalletUpdate,
    },
    instrument::ListingKey,
    market::PositionSide,
    venue::VenueRoute,
};
use market_runtime::adapter::{HyperliquidWalletAdapter, VenueContext};
use smol_str::SmolStr;

use crate::{
    adapter::HyperliquidAdapter,
    client::noop_gap,
    config::{
        HYPERLIQUID_MAX_FAST_CTX_BYTES, HYPERLIQUID_MAX_FILLS_WINDOW_MS, ScopeKind, parse_route,
    },
    rate_limit::{WEIGHT_HEAVY, WEIGHT_LIGHT},
    wire::{
        InfoTypeReq, InfoUserFillsByTimeReq, InfoUserFillsReq, InfoUserLedgerReq, InfoUserReq,
        PatchField, WireClearinghouseState, WireDecimal, WireHistoricalOrder, WireLedgerUpdate,
        WireOpenOrder, WireSpotClearinghouseState, WireSpotMeta, WireUserFill, WsSimpleSub,
        WsUserFillsData, WsUserLedgerData, WsUserSub, decode_fast_asset_ctxs, decode_ws_channel,
    },
};

#[derive(Default)]
struct CachedFastPrice {
    mark_price: Option<Decimal>,
    mid_price: Option<Decimal>,
}

struct FastCtxState {
    catalog: std::sync::Arc<parking_lot::RwLock<crate::catalog::CatalogIndex>>,
    routes: Vec<VenueRoute>,
    cache: AHashMap<SmolStr, CachedFastPrice>,
}

fn clear_fast_ctx_cache(state: &mut FastCtxState) {
    state.cache.clear();
}

impl HyperliquidWalletAdapter for HyperliquidAdapter {
    fn spot_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidSpotState, MarketError>> {
        Box::pin(async move {
            if !matches!(parse_route(&route)?, ScopeKind::CoreSpot) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("spot_state requires core-spot route"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireSpotClearinghouseState = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "spotClearinghouseState",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let balances = raw
                .balances
                .iter()
                .map(|bal| HyperliquidSpotBalance {
                    asset: bal.coin.clone(),
                    total: bal.total.0,
                    hold: bal.hold.0,
                })
                .collect();
            Ok(HyperliquidSpotState { balances })
        })
    }

    fn perpetual_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPerpetualState, MarketError>> {
        Box::pin(async move {
            let dex = match parse_route(&route)? {
                ScopeKind::CorePerp => None,
                ScopeKind::PerpDex(d) => Some(SmolStr::new(d)),
                _ => {
                    return Err(MarketError::InvalidRequest {
                        reason: SmolStr::new_static("perpetual_state requires perp route"),
                    });
                }
            };
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireClearinghouseState = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "clearinghouseState",
                        user: user.as_str(),
                        dex: dex.as_deref(),
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let allowed = [route];
            let mut positions = Vec::with_capacity(raw.asset_positions.len());
            for wrapper in &raw.asset_positions {
                let pos = &wrapper.position;
                let szi = pos.szi.0;
                if szi.is_zero() {
                    continue;
                }
                let Some(listing) = self.resolve_listing_for_coin(pos.coin.as_str(), &allowed)
                else {
                    continue;
                };
                let (side, size) = if szi.is_sign_positive() {
                    (PositionSide::Long, szi)
                } else {
                    (PositionSide::Short, szi.abs())
                };
                let position_value = pos.position_value.map(|v| v.0);
                let mark_price = position_value.and_then(|pv| pv.checked_div(size));
                let funding_since_open = pos
                    .cum_funding
                    .as_ref()
                    .map(|cf| cf.since_open.0)
                    .unwrap_or(Decimal::ZERO);
                positions.push(HyperliquidPerpetualPosition {
                    listing,
                    size,
                    side,
                    entry_price: pos.entry_px.map(|v| v.0),
                    mark_price,
                    liquidation_price: pos.liquidation_px.map(|v| v.0),
                    position_value,
                    unrealized_pnl: pos.unrealized_pnl.0,
                    margin: pos.margin_used.map(|v| v.0),
                    funding_since_open,
                });
            }
            Ok(HyperliquidPerpetualState { positions })
        })
    }

    fn spot_pairs<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        Box::pin(async move {
            if !matches!(parse_route(&route)?, ScopeKind::CoreSpot) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("spot_pairs requires core-spot route"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let spot_meta: WireSpotMeta = self
                .client()
                .post_info(
                    ctx,
                    &InfoTypeReq { kind: "spotMeta" },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let mut tokens = AHashMap::with_capacity(spot_meta.tokens.len());
            for tok in &spot_meta.tokens {
                tokens.insert(tok.index, tok.name.clone());
            }
            let mut pairs = Vec::with_capacity(spot_meta.universe.len());
            for pair in &spot_meta.universe {
                if let (Some(base), Some(quote)) =
                    (tokens.get(&pair.tokens[0]), tokens.get(&pair.tokens[1]))
                {
                    pairs.push(HyperliquidSpotPair {
                        base: base.clone(),
                        quote: quote.clone(),
                    });
                }
            }
            Ok(pairs)
        })
    }

    fn open_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        Box::pin(async move {
            let dex = match parse_route(&route)? {
                ScopeKind::PerpDex(d) => Some(SmolStr::new(d)),
                _ => None,
            };
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireOpenOrder> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "frontendOpenOrders",
                        user: user.as_str(),
                        dex: dex.as_deref(),
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let allowed = [route];
            let mut out = Vec::with_capacity(raw.len());
            for item in &raw {
                let Some(listing) = self.resolve_listing_for_coin(item.coin.as_str(), &allowed)
                else {
                    continue;
                };
                out.push(convert_open_order(listing, item)?);
            }
            Ok(out)
        })
    }

    fn historical_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireHistoricalOrder> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "historicalOrders",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let mut out = Vec::with_capacity(raw.len());
            for entry in &raw {
                let Some(listing) =
                    self.resolve_listing_for_coin(entry.order.coin.as_str(), &routes)
                else {
                    continue;
                };
                out.push(convert_historical_order(listing, entry)?);
            }
            Ok(out)
        })
    }

    fn user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireUserFill> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserFillsReq {
                        kind: "userFills",
                        user: user.as_str(),
                        aggregate_by_time,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(self.map_user_fills(address, &routes, &raw))
        })
    }

    fn user_fills_by_time<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            if start > end {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_fills_by_time start exceeds end"),
                });
            }
            if end.as_i64() - start.as_i64() > HYPERLIQUID_MAX_FILLS_WINDOW_MS {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_fills_by_time window exceeds 6 hours"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireUserFill> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserFillsByTimeReq {
                        kind: "userFillsByTime",
                        user: user.as_str(),
                        start_time: start.as_i64(),
                        end_time: end.as_i64(),
                        aggregate_by_time: false,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(self.map_user_fills(address, &routes, &raw))
        })
    }

    fn user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireLedgerUpdate> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserLedgerReq {
                        kind: "userNonFundingLedgerUpdates",
                        user: user.as_str(),
                        start_time: start.as_i64(),
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(map_ledger_events(address, &raw))
        })
    }

    fn subscribe_user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userFills",
                user: user.as_str(),
            };
            let catalog = std::sync::Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    (catalog, routes, address),
                    noop_gap,
                    |text, (cat, allowed, addr), producer| {
                        let Some(data) = decode_ws_channel::<WsUserFillsData>(text, &["userFills"])
                        else {
                            return;
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let guard = cat.read();
                        let mut fills = Vec::with_capacity(data.fills.len());
                        for item in &data.fills {
                            if let Some(listing) =
                                guard.resolve_listing_for_coin(item.coin.as_str(), allowed)
                            {
                                fills.push(convert_user_fill(*addr, listing, item));
                            }
                        }
                        if data.is_snapshot || !fills.is_empty() {
                            let _ = producer.try_push(HyperliquidWalletUpdate::UserFills {
                                is_snapshot: data.is_snapshot,
                                fills,
                            });
                        }
                    },
                )
                .await
        })
    }

    fn subscribe_user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userNonFundingLedgerUpdates",
                user: user.as_str(),
            };
            self.client()
                .subscribe_ws(ctx, sub, address, noop_gap, |text, addr, producer| {
                    let Some(data) = decode_ws_channel::<WsUserLedgerData>(
                        text,
                        &["userNonFundingLedgerUpdates"],
                    ) else {
                        return;
                    };
                    if !addresses_match(data.user.as_str(), *addr) {
                        return;
                    }
                    let events = map_ledger_events(*addr, &data.updates);
                    if data.is_snapshot || !events.is_empty() {
                        let _ = producer.try_push(HyperliquidWalletUpdate::UserLedger {
                            is_snapshot: data.is_snapshot,
                            events,
                        });
                    }
                })
                .await
        })
    }

    fn subscribe_fast_contexts<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let sub = WsSimpleSub {
                kind: "fastAssetCtxs",
            };
            let state = FastCtxState {
                catalog: std::sync::Arc::clone(self.catalog()),
                routes,
                cache: AHashMap::new(),
            };
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    state,
                    clear_fast_ctx_cache,
                    |text, st, producer| {
                        let Some(encoded) = decode_ws_channel::<String>(text, &["fastAssetCtxs"])
                        else {
                            return;
                        };
                        let Ok(patches) = decode_fast_asset_ctxs(
                            encoded.as_str(),
                            HYPERLIQUID_MAX_FAST_CTX_BYTES,
                        ) else {
                            return;
                        };
                        let guard = st.catalog.read();
                        let mut contexts = Vec::with_capacity(patches.len());
                        for (coin, patch) in patches {
                            let entry = st.cache.entry(coin.clone()).or_default();
                            apply_patch_field(&mut entry.mark_price, patch.mark_px);
                            apply_patch_field(&mut entry.mid_price, patch.mid_px);
                            if let Some(listing) =
                                guard.resolve_listing_for_coin(coin.as_str(), &st.routes)
                            {
                                contexts.push(HyperliquidAssetContext {
                                    listing,
                                    mark_price: entry.mark_price,
                                    mid_price: entry.mid_price,
                                });
                            }
                        }
                        contexts.sort_by(|a, b| a.listing.cmp(&b.listing));
                        if !contexts.is_empty() {
                            let _ = producer
                                .try_push(HyperliquidWalletUpdate::FastAssetContexts { contexts });
                        }
                    },
                )
                .await
        })
    }
}

fn validate_routes(routes: &[VenueRoute]) -> Result<(), MarketError> {
    if routes.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("at least one hyperliquid route is required"),
        });
    }
    for route in routes {
        let _ = parse_route(route)?;
    }
    Ok(())
}

fn addresses_match(raw: &str, expected: EvmAddress) -> bool {
    EvmAddress::parse_case_insensitive(raw).is_ok_and(|parsed| parsed == expected)
}

fn apply_patch_field(slot: &mut Option<Decimal>, field: PatchField) {
    match field {
        PatchField::Absent => {}
        PatchField::Value(None) => *slot = None,
        PatchField::Value(Some(raw)) => {
            if let Some(dec) = parse_decimal(raw.as_str()) {
                *slot = Some(dec);
            }
        }
    }
}

fn parse_order_kind(
    order_type: Option<&SmolStr>,
    trigger_px: Option<WireDecimal>,
) -> Result<HyperliquidOrderKind, MarketError> {
    match order_type.map(SmolStr::as_str) {
        Some("Market") => Ok(HyperliquidOrderKind::Market),
        Some(
            kind @ ("Stop Market" | "Stop Limit" | "Take Profit Market" | "Take Profit Limit"),
        ) => {
            let trigger_price = trigger_px
                .map(|v| v.0)
                .ok_or_else(|| MarketError::Protocol {
                    reason: SmolStr::new_static("trigger order missing triggerPx"),
                })?;
            Ok(match kind {
                "Stop Market" => HyperliquidOrderKind::StopMarket { trigger_price },
                "Stop Limit" => HyperliquidOrderKind::StopLimit { trigger_price },
                "Take Profit Market" => HyperliquidOrderKind::TakeProfitMarket { trigger_price },
                _ => HyperliquidOrderKind::TakeProfitLimit { trigger_price },
            })
        }
        _ => Ok(HyperliquidOrderKind::Limit),
    }
}

fn convert_open_order(
    listing: ListingKey,
    raw: &WireOpenOrder,
) -> Result<HyperliquidOpenOrder, MarketError> {
    Ok(HyperliquidOpenOrder {
        listing,
        order_id: raw.oid,
        side: raw.side.into_trade_side(),
        quantity: raw.sz.0,
        price: raw.limit_px.0,
        kind: parse_order_kind(raw.order_type.as_ref(), raw.trigger_px)?,
        reduce_only: raw.reduce_only,
        timestamp: raw.timestamp,
    })
}

fn convert_historical_order(
    listing: ListingKey,
    entry: &WireHistoricalOrder,
) -> Result<HyperliquidHistoricalOrder, MarketError> {
    let quantity = entry.order.orig_sz.unwrap_or(entry.order.sz).0;
    Ok(HyperliquidHistoricalOrder {
        listing,
        order_id: entry.order.oid,
        side: entry.order.side.into_trade_side(),
        quantity,
        price: entry.order.limit_px.0,
        kind: parse_order_kind(entry.order.order_type.as_ref(), entry.order.trigger_px)?,
        reduce_only: entry.order.reduce_only,
        status: entry.status.clone(),
        timestamp: entry.status_timestamp,
    })
}

pub(crate) fn parse_fill_direction(raw: &str) -> Option<HyperliquidFillDirection> {
    match raw {
        "Open Long" => Some(HyperliquidFillDirection::OpenLong),
        "Close Long" => Some(HyperliquidFillDirection::CloseLong),
        "Open Short" => Some(HyperliquidFillDirection::OpenShort),
        "Close Short" => Some(HyperliquidFillDirection::CloseShort),
        "Long > Short" => Some(HyperliquidFillDirection::LongToShort),
        "Short > Long" => Some(HyperliquidFillDirection::ShortToLong),
        "Liquidated Cross Long" => Some(HyperliquidFillDirection::LiquidatedCrossLong),
        "Liquidated Cross Short" => Some(HyperliquidFillDirection::LiquidatedCrossShort),
        "Liquidated Isolated Long" => Some(HyperliquidFillDirection::LiquidatedIsolatedLong),
        "Liquidated Isolated Short" => Some(HyperliquidFillDirection::LiquidatedIsolatedShort),
        "Partial Borrow Liquidation" => Some(HyperliquidFillDirection::PartialBorrowLiquidation),
        "Backstop Borrow Liquidation" => Some(HyperliquidFillDirection::BackstopBorrowLiquidation),
        "Auto-Deleveraging" => Some(HyperliquidFillDirection::AutoDeleveraging),
        "Settlement" => Some(HyperliquidFillDirection::Settlement),
        "Net Child Vaults" => Some(HyperliquidFillDirection::NetChildVaults),
        "Buy" => Some(HyperliquidFillDirection::Buy),
        "Sell" => Some(HyperliquidFillDirection::Sell),
        "Spot Dust Conversion" => Some(HyperliquidFillDirection::SpotDustConversion),
        _ => None,
    }
}

pub(crate) fn convert_user_fill(
    address: EvmAddress,
    listing: ListingKey,
    raw: &WireUserFill,
) -> HyperliquidUserFill {
    let liquidation = raw.liquidation.as_ref().map(|l| &l.method).is_some();
    HyperliquidUserFill {
        address,
        listing,
        tid: raw.tid,
        timestamp: raw.time,
        side: raw.side.into_trade_side(),
        quantity: raw.sz.0,
        price: raw.px.0,
        start_position: raw.start_position.0,
        closed_pnl: raw.closed_pnl.0,
        fee: raw.fee.0,
        fee_token: raw.fee_token.clone(),
        liquidation,
        direction: raw.dir.as_deref().and_then(parse_fill_direction),
    }
}

fn map_ledger_events(address: EvmAddress, raw: &[WireLedgerUpdate]) -> Vec<HyperliquidLedgerEvent> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let d = &item.delta;
        let usdc = d.usdc.map(|v| v.0);
        let usdc_value = d.usdc_value.map(|v| v.0);
        let net_withdrawn = d.net_withdrawn_usd.map(|v| v.0);
        let requested_usd = d.requested_usd.map(|v| v.0);
        let raw_amount = d.amount.map(|v| v.0);

        let usd_fallback = usdc.or(net_withdrawn).or(requested_usd);
        let amount = raw_amount.or(usd_fallback);
        let value = usdc_value.or(usd_fallback);
        let asset = d
            .token
            .clone()
            .or_else(|| d.coin.clone())
            .or_else(|| usd_fallback.map(|_| SmolStr::new_static("USDC")));
        let transfer_direction = derive_transfer_direction(address, d);

        out.push(HyperliquidLedgerEvent {
            address,
            hash: item.hash.clone(),
            kind: d.kind.clone(),
            asset,
            amount,
            value,
            transfer_direction,
            timestamp: item.time,
        });
    }
    out
}

fn derive_transfer_direction(
    address: EvmAddress,
    d: &crate::wire::WireLedgerDelta,
) -> Option<HyperliquidTransferDirection> {
    let dest_is_me = d
        .destination
        .as_deref()
        .is_some_and(|raw| addresses_match(raw, address));
    let src_is_me = d
        .user
        .as_deref()
        .is_some_and(|raw| addresses_match(raw, address));
    if dest_is_me && !src_is_me {
        return Some(HyperliquidTransferDirection::Incoming);
    }
    if src_is_me && d.destination.is_some() {
        return Some(HyperliquidTransferDirection::Outgoing);
    }
    match d.kind.as_str() {
        "deposit" | "vaultDistribution" | "vaultWithdraw" | "spotGenesis" | "rewardsClaim" => {
            Some(HyperliquidTransferDirection::Incoming)
        }
        "withdraw" | "vaultDeposit" | "vaultCreate" => Some(HyperliquidTransferDirection::Outgoing),
        "accountClassTransfer" => d.to_perp.map(|to_perp| {
            if to_perp {
                HyperliquidTransferDirection::Incoming
            } else {
                HyperliquidTransferDirection::Outgoing
            }
        }),
        _ => None,
    }
}
