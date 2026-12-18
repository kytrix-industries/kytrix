use ahash::{AHashMap, AHashSet};
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
};
use market_model::{
    error::MarketError,
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
        PredictionEventsPage, PredictionEventsQuery, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionMarketRef, PredictionOptionSummary, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
    },
    venue::VenueId,
};
use market_runtime::adapter::{PredictionAdapter, VenueContext};
use smol_str::{SmolStr, format_smolstr};

use crate::{
    adapter::HyperliquidAdapter,
    catalog::{
        build_template_map, convert_book_parts, convert_candle, derive_outcome_category,
        extract_end_time, now_millis, outcome_route_for_venue, outcome_side_labels,
        parse_kv_description, resolve_outcome_title,
    },
    client::noop_gap,
    config::{HYPERLIQUID_MAX_ORDER_BOOK_DEPTH, parse_route},
    rate_limit::{WEIGHT_HEAVY, WEIGHT_LIGHT},
    wire::{
        CandleSnapshotInner, CandleSnapshotReq, InfoCoinReq, InfoTypeReq, WireAssetCtx, WireCandle,
        WireL2Book, WireOutcome, WireOutcomeMeta, WireOutcomeQuestion, WireOutcomeTemplates,
        WireSpotMeta, WsAllMidsData, WsCoinSub, WsSimpleSub, decode_ws_channel,
    },
};

struct OutcomePricing {
    probability: Option<Decimal>,
    volume: Option<Decimal>,
}

impl PredictionAdapter for HyperliquidAdapter {
    fn prediction_events<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>> {
        Box::pin(async move {
            if query.venue != VenueId::Hyperliquid {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("prediction query venue is not hyperliquid"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let outcome_meta: WireOutcomeMeta = self
                .client()
                .post_info(
                    ctx,
                    &InfoTypeReq {
                        kind: "outcomeMeta",
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let outcome_templates: WireOutcomeTemplates = self
                .client()
                .post_info(
                    ctx,
                    &InfoTypeReq {
                        kind: "outcomeTemplates",
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let (_, spot_ctxs): (WireSpotMeta, Vec<WireAssetCtx>) = self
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

            let templates = build_template_map(&outcome_templates);
            let pricing = build_outcome_pricing(&spot_ctxs);
            let mut outcome_by_id: AHashMap<u64, &WireOutcome> =
                AHashMap::with_capacity(outcome_meta.outcomes.len());
            for o in &outcome_meta.outcomes {
                outcome_by_id.insert(o.outcome, o);
            }

            let mut grouped_ids: AHashSet<u64> = AHashSet::new();
            let mut all_cards: Vec<PredictionEventCard> = Vec::new();
            for q in &outcome_meta.questions {
                for &id in &q.named_outcomes {
                    grouped_ids.insert(id);
                }
                if let Some(fb) = q.fallback_outcome {
                    grouped_ids.insert(fb);
                }
                all_cards.push(build_question_card(q, &outcome_by_id, &templates, &pricing));
            }
            for o in &outcome_meta.outcomes {
                if !grouped_ids.contains(&o.outcome) {
                    all_cards.push(build_standalone_card(o, &templates, &pricing));
                }
            }

            let mut categories: Vec<PredictionCategory> = Vec::new();
            let mut seen_cats: AHashSet<SmolStr> = AHashSet::new();
            for card in &all_cards {
                if seen_cats.insert(card.category.key.clone()) {
                    categories.push(card.category.clone());
                }
            }

            let search_lower = query
                .search
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            let filtered: Vec<PredictionEventCard> = all_cards
                .into_iter()
                .filter(|card| {
                    let cat_ok = query
                        .category
                        .as_ref()
                        .is_none_or(|c| card.category.key == *c);
                    let search_ok = search_lower.as_deref().is_none_or(|needle| {
                        card.title.to_ascii_lowercase().contains(needle)
                            || card
                                .options
                                .iter()
                                .any(|opt| opt.label.to_ascii_lowercase().contains(needle))
                    });
                    cat_ok && search_ok
                })
                .collect();

            let offset = match query.cursor.as_deref() {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| MarketError::InvalidRequest {
                        reason: SmolStr::new_static("invalid prediction cursor"),
                    })?,
                None => 0,
            };
            let page_size = query.page_size.max(1);
            let end = offset.saturating_add(page_size).min(filtered.len());
            let page_events = if offset < filtered.len() {
                filtered[offset..end].to_vec()
            } else {
                Vec::new()
            };
            let next_cursor = (end < filtered.len()).then(|| format_smolstr!("{end}"));

            Ok(PredictionEventsPage {
                events: page_events,
                categories,
                next_cursor,
            })
        })
    }

    fn prediction_event<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
    ) -> BoxFuture<'a, Result<PredictionEventDetail, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let cancel = ctx.transport.lifecycle().token();
            let outcome_meta: WireOutcomeMeta = self
                .client()
                .post_info(
                    ctx,
                    &InfoTypeReq {
                        kind: "outcomeMeta",
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let outcome_templates: WireOutcomeTemplates = self
                .client()
                .post_info(
                    ctx,
                    &InfoTypeReq {
                        kind: "outcomeTemplates",
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let templates = build_template_map(&outcome_templates);
            let mut outcome_by_id: AHashMap<u64, &WireOutcome> =
                AHashMap::with_capacity(outcome_meta.outcomes.len());
            for o in &outcome_meta.outcomes {
                outcome_by_id.insert(o.outcome, o);
            }

            if let Some(raw_qid) = event.event_id.as_str().strip_prefix("q:") {
                let qid = raw_qid
                    .parse::<u64>()
                    .map_err(|_| MarketError::InvalidRequest {
                        reason: SmolStr::new_static("invalid question event id"),
                    })?;
                let q = outcome_meta
                    .questions
                    .iter()
                    .find(|q| q.question == qid)
                    .ok_or_else(|| MarketError::InvalidRequest {
                        reason: SmolStr::new_static("prediction question not found"),
                    })?;
                return Ok(build_question_detail(event, q, &outcome_by_id, &templates));
            }
            if let Some(raw_oid) = event.event_id.as_str().strip_prefix("o:") {
                let oid = raw_oid
                    .parse::<u64>()
                    .map_err(|_| MarketError::InvalidRequest {
                        reason: SmolStr::new_static("invalid outcome event id"),
                    })?;
                let o = outcome_by_id.get(&oid).copied().ok_or_else(|| {
                    MarketError::InvalidRequest {
                        reason: SmolStr::new_static("prediction outcome not found"),
                    }
                })?;
                return Ok(build_standalone_detail(event, o, &templates));
            }
            Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("unknown hyperliquid prediction event id format"),
            })
        })
    }

    fn prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'a, Result<Vec<PredictionSeries>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let (interval, lookback_ms) = prediction_range_params(range);
            let now = now_millis();
            let end_ms = now.as_i64();
            let start_ms = end_ms.saturating_sub(lookback_ms).max(0);
            let cancel = ctx.transport.lifecycle().token();

            let mut out = Vec::with_capacity(legs.len());
            for leg in legs {
                let coin = leg_to_outcome_coin(&leg)?;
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
                let mut points: Vec<PredictionPricePoint> = raw
                    .iter()
                    .map(|item| {
                        let c = convert_candle(item, now);
                        PredictionPricePoint {
                            timestamp: c.open_time,
                            probability: c.close,
                        }
                    })
                    .collect();
                points.sort_by_key(|p| p.timestamp);
                out.push(PredictionSeries { leg, points });
            }
            Ok(out)
        })
    }

    fn subscribe_prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            if legs.is_empty() {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("prediction series subscription requires legs"),
                });
            }
            let mut coin_legs: Vec<(SmolStr, PredictionLegRef)> = Vec::with_capacity(legs.len());
            for leg in legs {
                let coin = leg_to_outcome_coin(&leg)?;
                coin_legs.push((coin, leg));
            }
            let sub = WsSimpleSub { kind: "allMids" };
            self.client()
                .subscribe_ws(ctx, sub, coin_legs, noop_gap, |text, targets, producer| {
                    let Some(data) = decode_ws_channel::<WsAllMidsData>(text, &["allMids"]) else {
                        return;
                    };
                    let ts = now_millis();
                    let mut batch = Vec::new();
                    for (coin, leg) in targets.iter() {
                        if let Some(raw_px) = data.mids.get(coin)
                            && let Some(probability) = parse_decimal(raw_px.as_str())
                        {
                            batch.push(PredictionSeries {
                                leg: leg.clone(),
                                points: vec![PredictionPricePoint {
                                    timestamp: ts,
                                    probability,
                                }],
                            });
                        }
                    }
                    if !batch.is_empty() {
                        let _ = producer.try_push(batch);
                    }
                })
                .await
        })
    }

    fn prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let coin = leg_to_outcome_coin(&leg)?;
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
            let limit = HYPERLIQUID_MAX_ORDER_BOOK_DEPTH as usize;
            let (timestamp, bids, asks) = convert_book_parts(&raw, limit);
            Ok(PredictionOrderBook {
                leg,
                tick_size: Decimal::new(1, 4),
                bids,
                asks,
                last_trade_price: None,
                timestamp,
            })
        })
    }

    fn subscribe_prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let coin = leg_to_outcome_coin(&leg)?;
            let sub = WsCoinSub {
                kind: "l2Book",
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
                        let Some(data) = decode_ws_channel::<WireL2Book>(text, &["l2Book"]) else {
                            return;
                        };
                        if data.coin != *target_coin {
                            return;
                        }
                        let limit = HYPERLIQUID_MAX_ORDER_BOOK_DEPTH as usize;
                        let (timestamp, bids, asks) = convert_book_parts(&data, limit);
                        let _ = producer.try_push(vec![PredictionOrderBookUpdate::Replace {
                            bids,
                            asks,
                            timestamp,
                        }]);
                    },
                )
                .await
        })
    }
}

fn leg_to_outcome_coin(leg: &PredictionLegRef) -> Result<SmolStr, MarketError> {
    let enc = leg
        .leg_id
        .as_str()
        .parse::<u64>()
        .map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("invalid hyperliquid outcome leg id"),
        })?;
    Ok(format_smolstr!("#{enc}"))
}

fn prediction_range_params(range: PredictionRange) -> (&'static str, i64) {
    match range {
        PredictionRange::Hour1 => ("1m", 3_600_000),
        PredictionRange::Hour6 => ("5m", 6 * 3_600_000),
        PredictionRange::Day1 => ("15m", 24 * 3_600_000),
        PredictionRange::Week1 => ("1h", 7 * 86_400_000),
        PredictionRange::Month1 => ("4h", 30 * 86_400_000),
        PredictionRange::All => ("1d", 365 * 86_400_000),
    }
}

fn build_outcome_pricing(ctxs: &[WireAssetCtx]) -> AHashMap<SmolStr, OutcomePricing> {
    let mut map = AHashMap::new();
    for ctx in ctxs {
        let Some(coin) = ctx.coin.as_ref().filter(|c| c.starts_with('#')) else {
            continue;
        };
        map.insert(
            coin.clone(),
            OutcomePricing {
                probability: Some(ctx.mid_px.map(|m| m.0).unwrap_or(ctx.mark_px.0)),
                volume: ctx.day_ntl_vlm.map(|v| v.0),
            },
        );
    }
    map
}

fn build_standalone_card(
    outcome: &WireOutcome,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
) -> PredictionEventCard {
    let kv = parse_kv_description(outcome.description.as_str());
    let title = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let route = outcome_route_for_venue(outcome.venue.as_deref());
    let category = derive_outcome_category(&kv, outcome.venue.as_deref());
    let labels = outcome_side_labels(outcome, &kv);
    let mut options = Vec::with_capacity(labels.len());
    let mut total_volume = Decimal::ZERO;
    let mut has_volume = false;
    for (idx, label) in labels.into_iter().enumerate() {
        let coin = format_smolstr!("#{}", outcome.outcome * 10 + idx as u64);
        let entry = pricing.get(&coin);
        if let Some(v) = entry.and_then(|p| p.volume) {
            total_volume += v;
            has_volume = true;
        }
        options.push(PredictionOptionSummary {
            label,
            probability: entry.and_then(|p| p.probability),
        });
    }

    PredictionEventCard {
        event: PredictionEventRef {
            route,
            event_id: format_smolstr!("o:{}", outcome.outcome),
        },
        title,
        category,
        options,
        volume: has_volume.then_some(total_volume),
        liquidity: None,
        end_time: extract_end_time(&kv),
    }
}

fn build_question_card(
    question: &WireOutcomeQuestion,
    outcomes: &AHashMap<u64, &WireOutcome>,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
) -> PredictionEventCard {
    let kv = parse_kv_description(question.description.as_str());
    let title = resolve_outcome_title(question.name.as_str(), &kv, templates);
    let first_outcome = question
        .named_outcomes
        .first()
        .or(question.fallback_outcome.as_ref())
        .and_then(|id| outcomes.get(id).copied());
    let venue = first_outcome.and_then(|o| o.venue.as_deref());
    let route = outcome_route_for_venue(venue);
    let category = derive_outcome_category(&kv, venue);

    let mut member_ids: Vec<u64> = question.named_outcomes.clone();
    if let Some(fb) = question.fallback_outcome {
        member_ids.push(fb);
    }

    let mut options = Vec::with_capacity(member_ids.len());
    let mut total_volume = Decimal::ZERO;
    let mut has_volume = false;
    for id in member_ids {
        let label = match outcomes.get(&id) {
            Some(o) => {
                let o_kv = parse_kv_description(o.description.as_str());
                resolve_outcome_title(o.name.as_str(), &o_kv, templates)
            }
            None => format_smolstr!("Outcome {id}"),
        };
        let yes_coin = format_smolstr!("#{}", id * 10);
        let entry = pricing.get(&yes_coin);
        if let Some(v) = entry.and_then(|p| p.volume) {
            total_volume += v;
            has_volume = true;
        }
        options.push(PredictionOptionSummary {
            label,
            probability: entry.and_then(|p| p.probability),
        });
    }

    PredictionEventCard {
        event: PredictionEventRef {
            route,
            event_id: format_smolstr!("q:{}", question.question),
        },
        title,
        category,
        options,
        volume: has_volume.then_some(total_volume),
        liquidity: None,
        end_time: extract_end_time(&kv),
    }
}

fn build_outcome_market(
    event: &PredictionEventRef,
    outcome: &WireOutcome,
    templates: &AHashMap<SmolStr, SmolStr>,
    open: bool,
    headline: bool,
) -> PredictionMarket {
    let kv = parse_kv_description(outcome.description.as_str());
    let label = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let market_ref = PredictionMarketRef {
        event: event.clone(),
        market_id: format_smolstr!("{}", outcome.outcome),
    };
    let side_labels = outcome_side_labels(outcome, &kv);
    let mut legs = Vec::with_capacity(side_labels.len());
    for (idx, side_label) in side_labels.into_iter().enumerate() {
        legs.push(PredictionLeg {
            leg: PredictionLegRef {
                market: market_ref.clone(),
                leg_id: format_smolstr!("{}", outcome.outcome * 10 + idx as u64),
            },
            label: side_label,
        });
    }
    let default_leg = legs.first().map(|l| l.leg.clone());
    PredictionMarket {
        market: market_ref,
        label,
        group_key: SmolStr::new_static("outcomes"),
        group_label: SmolStr::new_static("Outcomes"),
        open,
        headline,
        legs,
        default_leg,
    }
}

fn build_standalone_detail(
    event: PredictionEventRef,
    outcome: &WireOutcome,
    templates: &AHashMap<SmolStr, SmolStr>,
) -> PredictionEventDetail {
    let kv = parse_kv_description(outcome.description.as_str());
    let title = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let market = build_outcome_market(&event, outcome, templates, true, true);
    PredictionEventDetail {
        event,
        title,
        markets: vec![market],
    }
}

fn build_question_detail(
    event: PredictionEventRef,
    question: &WireOutcomeQuestion,
    outcomes: &AHashMap<u64, &WireOutcome>,
    templates: &AHashMap<SmolStr, SmolStr>,
) -> PredictionEventDetail {
    let kv = parse_kv_description(question.description.as_str());
    let title = resolve_outcome_title(question.name.as_str(), &kv, templates);
    let settled: AHashSet<u64> = question.settled_named_outcomes.iter().copied().collect();
    let mut member_ids: Vec<u64> = question.named_outcomes.clone();
    if let Some(fb) = question.fallback_outcome {
        member_ids.push(fb);
    }
    let mut markets = Vec::with_capacity(member_ids.len());
    for (idx, id) in member_ids.into_iter().enumerate() {
        if let Some(&o) = outcomes.get(&id) {
            let is_open = !settled.contains(&id);
            markets.push(build_outcome_market(
                &event,
                o,
                templates,
                is_open,
                idx == 0,
            ));
        }
    }
    PredictionEventDetail {
        event,
        title,
        markets,
    }
}
