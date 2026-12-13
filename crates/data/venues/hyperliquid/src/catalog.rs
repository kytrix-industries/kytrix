use std::time::{SystemTime, UNIX_EPOCH};

use ahash::{AHashMap, AHashSet};
use data_core::{Decimal, UnixMillis};
use market_model::{
    Candle, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, InstrumentKind, ListingInfo, ListingKey,
    ListingStatus, MarketError, MarketTrade, OrderBookLevel, PredictionCategory, QuantityKind,
    ScopeDescriptor, Ticker, VenueId, VenueRoute,
};
use market_runtime::{LoadedCatalog, VenueContext};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;

use crate::{
    client::HyperliquidClient,
    config::{
        HL_OUTCOME_CAPS, HL_PERP_CAPS, HL_PERP_DEX_CAPS, HL_SPOT_CAPS, HYPERLIQUID_MAX_PERP_DEXS,
        HYPERLIQUID_OUTCOME_CORE, HYPERLIQUID_OUTCOME_VENUE_PREFIX, HYPERLIQUID_PERP_DEX_PREFIX,
        is_valid_outcome_venue_name, is_valid_perp_dex_name,
    },
    rate_limit::WEIGHT_HEAVY,
    wire::{
        InfoDexReq, InfoTypeReq, WireAssetCtx, WireCandle, WireL2Book, WireL2Level, WireOutcome,
        WireOutcomeMeta, WireOutcomeTemplates, WirePerpDex, WirePerpMeta, WireSpotMeta, WireTrade,
    },
};

#[derive(Default)]
pub(crate) struct CatalogIndex {
    listing_to_coin: AHashMap<ListingKey, SmolStr>,
    coin_to_listing: AHashMap<SmolStr, ListingKey>,
}

impl CatalogIndex {
    pub(crate) fn resolve_wire_coin(&self, listing: &ListingKey) -> Result<SmolStr, MarketError> {
        self.listing_to_coin
            .get(listing)
            .cloned()
            .ok_or_else(|| MarketError::ListingNotFound(listing.clone()))
    }

    pub(crate) fn resolve_listing_for_coin(
        &self,
        coin: &str,
        allowed_routes: &[VenueRoute],
    ) -> Option<ListingKey> {
        if let Some(key) = self.coin_to_listing.get(coin) {
            return allowed_routes.contains(&key.route).then(|| key.clone());
        }
        infer_listing_from_coin(coin, allowed_routes)
    }
}

fn infer_listing_from_coin(coin: &str, allowed_routes: &[VenueRoute]) -> Option<ListingKey> {
    if let Some(rest) = coin.strip_prefix('#')
        && let Ok(enc) = rest.parse::<u64>()
    {
        let symbol = format_smolstr!("{}:{}", enc / 10, enc % 10);
        let route = allowed_routes.iter().find(|r| {
            r.venue == VenueId::Hyperliquid
                && (r.scope.as_str() == HYPERLIQUID_OUTCOME_CORE
                    || r.scope
                        .as_str()
                        .starts_with(HYPERLIQUID_OUTCOME_VENUE_PREFIX))
        })?;
        return Some(ListingKey::new(route.clone(), symbol));
    }
    if let Some((dex, sym)) = coin.split_once(':') {
        let scope = format_smolstr!("{HYPERLIQUID_PERP_DEX_PREFIX}{dex}");
        let route = VenueRoute::new(VenueId::Hyperliquid, scope);
        return allowed_routes
            .contains(&route)
            .then(|| ListingKey::new(route, sym));
    }
    if coin.starts_with('@') || coin.contains('/') {
        let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
        return allowed_routes
            .contains(&route)
            .then(|| ListingKey::new(route, coin));
    }
    let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    allowed_routes
        .contains(&route)
        .then(|| ListingKey::new(route, coin))
}

pub(crate) async fn fetch_full_catalog(
    client: &HyperliquidClient,
    ctx: &VenueContext,
    cancel: &CancellationToken,
) -> Result<(LoadedCatalog, CatalogIndex), MarketError> {
    let core_perp_meta: WirePerpMeta = client
        .post_info(ctx, &InfoTypeReq { kind: "meta" }, WEIGHT_HEAVY, cancel)
        .await?;
    let spot_meta: WireSpotMeta = client
        .post_info(ctx, &InfoTypeReq { kind: "spotMeta" }, WEIGHT_HEAVY, cancel)
        .await?;
    let perp_dexs: Vec<Option<WirePerpDex>> = client
        .post_info(ctx, &InfoTypeReq { kind: "perpDexs" }, WEIGHT_HEAVY, cancel)
        .await?;
    let outcome_meta: WireOutcomeMeta = client
        .post_info(
            ctx,
            &InfoTypeReq {
                kind: "outcomeMeta",
            },
            WEIGHT_HEAVY,
            cancel,
        )
        .await?;
    let outcome_templates: WireOutcomeTemplates = client
        .post_info(
            ctx,
            &InfoTypeReq {
                kind: "outcomeTemplates",
            },
            WEIGHT_HEAVY,
            cancel,
        )
        .await?;

    let mut dex_names: Vec<SmolStr> = Vec::with_capacity(HYPERLIQUID_MAX_PERP_DEXS);
    let mut seen_dexes: AHashSet<SmolStr> = AHashSet::with_capacity(HYPERLIQUID_MAX_PERP_DEXS);
    for entry in perp_dexs.into_iter().flatten() {
        if is_valid_perp_dex_name(entry.name.as_str())
            && seen_dexes.insert(entry.name.clone())
            && dex_names.len() < HYPERLIQUID_MAX_PERP_DEXS
        {
            dex_names.push(entry.name);
        }
    }

    let mut dex_metas: Vec<(SmolStr, WirePerpMeta)> = Vec::with_capacity(dex_names.len());
    for dex in dex_names {
        let meta: WirePerpMeta = client
            .post_info(
                ctx,
                &InfoDexReq {
                    kind: "meta",
                    dex: Some(dex.as_str()),
                },
                WEIGHT_HEAVY,
                cancel,
            )
            .await?;
        dex_metas.push((dex, meta));
    }

    Ok(build_catalog_from_wire(
        core_perp_meta,
        spot_meta,
        dex_metas,
        outcome_meta,
        outcome_templates,
    ))
}

fn build_catalog_from_wire(
    core_perp_meta: WirePerpMeta,
    spot_meta: WireSpotMeta,
    dex_metas: Vec<(SmolStr, WirePerpMeta)>,
    outcome_meta: WireOutcomeMeta,
    outcome_templates: WireOutcomeTemplates,
) -> (LoadedCatalog, CatalogIndex) {
    let mut scopes = Vec::with_capacity(2 + dex_metas.len());
    let mut listings = Vec::new();
    let mut index = CatalogIndex::default();

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    scopes.push(ScopeDescriptor {
        route: spot_route.clone(),
        capabilities: HL_SPOT_CAPS,
        has_catalog: true,
    });
    populate_spot_catalog(&spot_meta, &spot_route, &mut listings, &mut index);

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    scopes.push(ScopeDescriptor {
        route: perp_route.clone(),
        capabilities: HL_PERP_CAPS,
        has_catalog: true,
    });
    populate_perp_catalog(
        &core_perp_meta,
        &perp_route,
        None,
        HL_PERP_CAPS,
        &mut listings,
        &mut index,
    );

    for (dex, meta) in dex_metas {
        let scope_name = format_smolstr!("{HYPERLIQUID_PERP_DEX_PREFIX}{dex}");
        let dex_route = VenueRoute::new(VenueId::Hyperliquid, scope_name);
        scopes.push(ScopeDescriptor {
            route: dex_route.clone(),
            capabilities: HL_PERP_DEX_CAPS,
            has_catalog: true,
        });
        populate_perp_catalog(
            &meta,
            &dex_route,
            Some(dex.as_str()),
            HL_PERP_DEX_CAPS,
            &mut listings,
            &mut index,
        );
    }

    let templates = build_template_map(&outcome_templates);
    let mut seen_outcome_scopes: AHashSet<VenueRoute> = AHashSet::new();
    for outcome in &outcome_meta.outcomes {
        let route = outcome_route_for_venue(outcome.venue.as_deref());
        if seen_outcome_scopes.insert(route.clone()) {
            scopes.push(ScopeDescriptor {
                route: route.clone(),
                capabilities: HL_OUTCOME_CAPS,
                has_catalog: true,
            });
        }
        populate_outcome_listings(outcome, &route, &templates, &mut listings, &mut index);
    }

    (LoadedCatalog { scopes, listings }, index)
}

fn populate_spot_catalog(
    spot_meta: &WireSpotMeta,
    route: &VenueRoute,
    listings: &mut Vec<ListingInfo>,
    index: &mut CatalogIndex,
) {
    let mut tokens = AHashMap::with_capacity(spot_meta.tokens.len());
    for token in &spot_meta.tokens {
        tokens.insert(token.index, token);
    }
    let mut used_symbols: AHashSet<SmolStr> = AHashSet::with_capacity(spot_meta.universe.len());
    for pair in &spot_meta.universe {
        let Some(base) = tokens.get(&pair.tokens[0]) else {
            continue;
        };
        let Some(quote) = tokens.get(&pair.tokens[1]) else {
            continue;
        };
        let primary_sym = format_smolstr!("{}/{}", base.name, quote.name);
        let symbol = if used_symbols.insert(primary_sym.clone()) {
            primary_sym
        } else {
            let disambiguated = format_smolstr!("{}/{}#{}", base.name, quote.name, pair.index);
            used_symbols.insert(disambiguated.clone());
            disambiguated
        };
        let key = ListingKey::new(route.clone(), symbol.clone());
        index.listing_to_coin.insert(key.clone(), pair.name.clone());
        index.coin_to_listing.insert(pair.name.clone(), key.clone());
        let at_coin = format_smolstr!("@{}", pair.index);
        index.coin_to_listing.entry(at_coin).or_insert(key.clone());

        listings.push(ListingInfo {
            key,
            kind: InstrumentKind::Spot,
            status: ListingStatus::Trading,
            base: base.name.clone(),
            quote: quote.name.clone(),
            settle: None,
            display_name: symbol.clone(),
            native_symbol: symbol,
            price_tick: decimal_step(8u32.saturating_sub(base.sz_decimals)),
            qty_step: decimal_step(base.sz_decimals),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: HL_SPOT_CAPS,
        });
    }
}

fn populate_perp_catalog(
    meta: &WirePerpMeta,
    route: &VenueRoute,
    dex: Option<&str>,
    capabilities: market_model::CapabilitySet,
    listings: &mut Vec<ListingInfo>,
    index: &mut CatalogIndex,
) {
    for asset in &meta.universe {
        let (symbol, wire_coin) = normalize_perp_coin(asset.name.as_str(), dex);
        let key = ListingKey::new(route.clone(), symbol.clone());
        index.listing_to_coin.insert(key.clone(), wire_coin.clone());
        index.coin_to_listing.insert(wire_coin, key.clone());
        let status = if asset.is_delisted {
            ListingStatus::Expired
        } else {
            ListingStatus::Trading
        };
        listings.push(ListingInfo {
            key,
            kind: InstrumentKind::Perpetual,
            status,
            base: symbol.clone(),
            quote: SmolStr::new_static("USDC"),
            settle: Some(SmolStr::new_static("USDC")),
            display_name: format_smolstr!("{symbol}/USDC"),
            native_symbol: symbol,
            price_tick: decimal_step(6u32.saturating_sub(asset.sz_decimals)),
            qty_step: decimal_step(asset.sz_decimals),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities,
        });
    }
}

pub(crate) fn normalize_perp_coin(raw_name: &str, dex: Option<&str>) -> (SmolStr, SmolStr) {
    match dex {
        Some(d) => {
            let prefix = format_smolstr!("{d}:");
            if let Some(stripped) = raw_name.strip_prefix(prefix.as_str()) {
                (SmolStr::new(stripped), SmolStr::new(raw_name))
            } else {
                (SmolStr::new(raw_name), format_smolstr!("{d}:{raw_name}"))
            }
        }
        None => (SmolStr::new(raw_name), SmolStr::new(raw_name)),
    }
}

pub(crate) fn build_template_map(templates: &WireOutcomeTemplates) -> AHashMap<SmolStr, SmolStr> {
    let mut map = AHashMap::with_capacity(templates.templates.len());
    for tpl in &templates.templates {
        map.insert(format_smolstr!("{}", tpl.id), tpl.name.clone());
    }
    map
}

pub(crate) fn outcome_route_for_venue(venue: Option<&str>) -> VenueRoute {
    match venue.filter(|v| is_valid_outcome_venue_name(v)) {
        Some(v) => VenueRoute::new(
            VenueId::Hyperliquid,
            format_smolstr!("{HYPERLIQUID_OUTCOME_VENUE_PREFIX}{v}"),
        ),
        None => VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
    }
}

pub(crate) fn parse_kv_description(desc: &str) -> AHashMap<&str, &str> {
    let mut kv = AHashMap::new();
    for segment in desc.split('|') {
        if let Some((k, v)) = segment.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                kv.insert(key, val);
            }
        }
    }
    kv
}

pub(crate) fn substitute_template(template: &str, kv: &AHashMap<&str, &str>) -> SmolStr {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 1..];
        if let Some(end) = after_open.find('}') {
            let key = &after_open[..end];
            if let Some(val) = kv.get(key) {
                out.push_str(val);
            } else {
                out.push('{');
                out.push_str(key);
                out.push('}');
            }
            rest = &after_open[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    SmolStr::new(out)
}

pub(crate) fn resolve_outcome_title(
    raw_name: &str,
    kv: &AHashMap<&str, &str>,
    templates: &AHashMap<SmolStr, SmolStr>,
) -> SmolStr {
    if let Some(tpl_key) = raw_name.strip_prefix("template:") {
        if let Some(tpl) = templates.get(tpl_key) {
            return substitute_template(tpl.as_str(), kv);
        }
        return SmolStr::new(tpl_key);
    }
    if raw_name == "Recurring"
        && let Some(underlying) = kv.get("underlying")
    {
        return match kv.get("targetPrice") {
            Some(target) => format_smolstr!("{underlying} > {target}"),
            None => SmolStr::new(underlying),
        };
    }
    SmolStr::new(raw_name)
}

pub(crate) fn resolve_side_label(raw: &str, kv: &AHashMap<&str, &str>) -> SmolStr {
    match raw.strip_prefix("template:") {
        Some(tpl) => substitute_template(tpl, kv),
        None => SmolStr::new(raw),
    }
}

pub(crate) fn outcome_side_labels(
    outcome: &WireOutcome,
    kv: &AHashMap<&str, &str>,
) -> Vec<SmolStr> {
    if outcome.side_specs.is_empty() {
        return vec![SmolStr::new_static("Yes"), SmolStr::new_static("No")];
    }
    outcome
        .side_specs
        .iter()
        .map(|s| resolve_side_label(s.name.as_str(), kv))
        .collect()
}

pub(crate) fn derive_outcome_category(
    kv: &AHashMap<&str, &str>,
    venue: Option<&str>,
) -> PredictionCategory {
    if kv.contains_key("competition") {
        return PredictionCategory {
            key: SmolStr::new_static("sports"),
            label: SmolStr::new_static("Sports"),
        };
    }
    if kv.get("class").is_some_and(|c| *c == "priceBinary") {
        return PredictionCategory {
            key: SmolStr::new_static("crypto"),
            label: SmolStr::new_static("Crypto"),
        };
    }
    if let Some(v) = venue.filter(|v| !v.is_empty()) {
        return PredictionCategory {
            key: SmolStr::new(v),
            label: SmolStr::new(v),
        };
    }
    PredictionCategory {
        key: SmolStr::new_static("other"),
        label: SmolStr::new_static("Other"),
    }
}

pub(crate) fn extract_end_time(kv: &AHashMap<&str, &str>) -> Option<UnixMillis> {
    kv.get("expiry")
        .or_else(|| kv.get("resolutionDeadline"))
        .and_then(|raw| parse_compact_utc(raw))
}

pub(crate) fn parse_compact_utc(raw: &str) -> Option<UnixMillis> {
    let bytes = raw.as_bytes();
    if bytes.len() != 13 || bytes[8] != b'-' {
        return None;
    }
    let y: i64 = raw[0..4].parse().ok()?;
    let m: u32 = raw[4..6].parse().ok()?;
    let d: u32 = raw[6..8].parse().ok()?;
    let hh: u32 = raw[9..11].parse().ok()?;
    let mm: u32 = raw[11..13].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh >= 24 || mm >= 60 {
        return None;
    }
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let m_adj = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * m_adj + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh as i64 * 3_600 + mm as i64 * 60;
    UnixMillis::from_secs(secs)
}

fn populate_outcome_listings(
    outcome: &WireOutcome,
    route: &VenueRoute,
    templates: &AHashMap<SmolStr, SmolStr>,
    listings: &mut Vec<ListingInfo>,
    index: &mut CatalogIndex,
) {
    let kv = parse_kv_description(outcome.description.as_str());
    let title = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let quote = outcome
        .quote_token
        .clone()
        .unwrap_or_else(|| SmolStr::new_static("USDC"));
    let labels = outcome_side_labels(outcome, &kv);
    for (side_idx, side_label) in labels.into_iter().enumerate() {
        let encoding = outcome.outcome * 10 + side_idx as u64;
        let wire_coin = format_smolstr!("#{encoding}");
        let symbol = format_smolstr!("{}:{side_idx}", outcome.outcome);
        let key = ListingKey::new(route.clone(), symbol.clone());
        index.listing_to_coin.insert(key.clone(), wire_coin.clone());
        index.coin_to_listing.insert(wire_coin, key.clone());
        listings.push(ListingInfo {
            key,
            kind: InstrumentKind::Outcome,
            status: ListingStatus::Trading,
            base: side_label.clone(),
            quote: quote.clone(),
            settle: None,
            display_name: format_smolstr!("{title} ({side_label})"),
            native_symbol: symbol,
            price_tick: Decimal::new(1, 4),
            qty_step: Decimal::new(1, 2),
            contract_size: None,
            quantity_kind: QuantityKind::OutcomeShares,
            capabilities: HL_OUTCOME_CAPS,
        });
    }
}

pub(crate) fn now_millis() -> UnixMillis {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch");
    UnixMillis::new(dur.as_millis() as i64).expect("unix millis fits i64")
}

pub(crate) fn decimal_step(decimals: u32) -> Decimal {
    Decimal::new(1, decimals.min(28))
}

pub(crate) fn convert_l2_levels(raw: &[WireL2Level], limit: usize) -> Vec<OrderBookLevel> {
    raw.iter()
        .take(limit)
        .map(|lvl| OrderBookLevel {
            price: lvl.px.0,
            quantity: lvl.sz.0,
        })
        .collect()
}

pub(crate) fn convert_book_parts(
    raw: &WireL2Book,
    limit: usize,
) -> (UnixMillis, Vec<OrderBookLevel>, Vec<OrderBookLevel>) {
    (
        raw.time,
        convert_l2_levels(&raw.levels[0], limit),
        convert_l2_levels(&raw.levels[1], limit),
    )
}

pub(crate) fn convert_candle(raw: &WireCandle, now: UnixMillis) -> Candle {
    Candle {
        open_time: raw.open_time,
        open: raw.open.0,
        high: raw.high.0,
        low: raw.low.0,
        close: raw.close.0,
        volume: raw.volume.0,
        quote_volume: Decimal::ZERO,
        is_closed: raw.close_time < now,
    }
}

pub(crate) fn convert_trade(raw: &WireTrade) -> MarketTrade {
    MarketTrade {
        id: raw.tid,
        timestamp: raw.time,
        side: raw.side.into_trade_side(),
        price: raw.px.0,
        quantity: raw.sz.0,
    }
}

pub(crate) fn convert_ticker(
    listing: ListingKey,
    ctx: &WireAssetCtx,
    timestamp: UnixMillis,
) -> Ticker {
    let mark = ctx.mark_px.0;
    Ticker {
        listing,
        timestamp,
        monotonic_id: None,
        open: ctx.prev_day_px.0,
        high: None,
        low: None,
        last: ctx.mid_px.map(|m| m.0).unwrap_or(mark),
        volume: ctx.day_base_vlm.map(|v| v.0).unwrap_or(Decimal::ZERO),
        quote_volume: ctx.day_ntl_vlm.map(|v| v.0),
        mark_price: Some(mark),
        index_price: ctx.oracle_px.map(|v| v.0),
    }
}
