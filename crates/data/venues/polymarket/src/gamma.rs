use ahash::AHashSet;
use data_core::decimal::Decimal;
use market_model::{
    error::MarketError,
    prediction::{
        PredictionEventCard, PredictionEventDetail, PredictionEventRef, PredictionEventsPage,
        PredictionEventsQuery, PredictionLeg, PredictionLegRef, PredictionMarket,
        PredictionMarketRef, PredictionOptionSummary,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use market_runtime::adapter::VenueContext;
use serde::Deserialize;
use smol_str::{SmolStr, format_smolstr};

use crate::{
    adapter::validate_predict_route,
    categories::{all_categories, classify_tags, resolve_category_filter},
    http_client::{
        WireId, WireNumber, build_url, extend_url, get_json, parse_base_url, parse_iso_timestamp,
    },
};

const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 100;

#[derive(Deserialize)]
pub(crate) struct GammaTagDto {
    #[serde(default, rename = "id")]
    pub id: Option<WireId>,
    #[serde(default, rename = "slug")]
    pub slug: Option<SmolStr>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StringListField {
    List(Vec<SmolStr>),
    Encoded(String),
}

impl StringListField {
    fn parse_into_vec(&self) -> Result<Vec<SmolStr>, MarketError> {
        match self {
            Self::List(items) => Ok(items.clone()),
            Self::Encoded(raw) => {
                if raw.trim().is_empty() {
                    return Ok(Vec::new());
                }
                serde_json::from_str::<Vec<SmolStr>>(raw).map_err(|_| MarketError::Protocol {
                    reason: SmolStr::new_static("malformed polymarket stringified string array"),
                })
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DecimalListField {
    List(Vec<WireNumber>),
    Encoded(String),
}

impl DecimalListField {
    fn parse_into_vec(&self) -> Result<Vec<Option<Decimal>>, MarketError> {
        match self {
            Self::List(items) => Ok(items.iter().map(WireNumber::to_decimal).collect()),
            Self::Encoded(raw) => {
                if raw.trim().is_empty() {
                    return Ok(Vec::new());
                }
                let parsed = serde_json::from_str::<Vec<WireNumber>>(raw).map_err(|_| {
                    MarketError::Protocol {
                        reason: SmolStr::new_static(
                            "malformed polymarket stringified decimal array",
                        ),
                    }
                })?;
                Ok(parsed.iter().map(WireNumber::to_decimal).collect())
            }
        }
    }
}

#[derive(Deserialize)]
struct GammaMarketDto {
    #[serde(rename = "id")]
    id: WireId,
    #[serde(default, rename = "question")]
    question: Option<SmolStr>,
    #[serde(default, rename = "groupItemTitle")]
    group_item_title: Option<SmolStr>,
    #[serde(default, rename = "version")]
    version: Option<SmolStr>,
    #[serde(default, rename = "clobTokenIds")]
    clob_token_ids: Option<StringListField>,
    #[serde(default, rename = "positionIds")]
    position_ids: Option<StringListField>,
    #[serde(default, rename = "outcomes")]
    outcomes: Option<StringListField>,
    #[serde(default, rename = "outcomePrices")]
    outcome_prices: Option<DecimalListField>,
    #[serde(default, rename = "active")]
    active: Option<bool>,
    #[serde(default, rename = "closed")]
    closed: Option<bool>,
}

#[derive(Deserialize)]
struct GammaEventDto {
    #[serde(rename = "id")]
    id: WireId,
    #[serde(default, rename = "title")]
    title: Option<SmolStr>,
    #[serde(default, rename = "slug")]
    slug: Option<SmolStr>,
    #[serde(default, rename = "volume")]
    volume: Option<WireNumber>,
    #[serde(default, rename = "volume24hr")]
    volume24hr: Option<WireNumber>,
    #[serde(default, rename = "liquidity")]
    liquidity: Option<WireNumber>,
    #[serde(default, rename = "endDate")]
    end_date: Option<SmolStr>,
    #[serde(default, rename = "tags")]
    tags: Vec<GammaTagDto>,
    #[serde(default, rename = "markets")]
    markets: Vec<GammaMarketDto>,
}

#[derive(Deserialize)]
struct GammaEventsKeysetResponse {
    #[serde(default, rename = "events")]
    events: Vec<GammaEventDto>,
    #[serde(default, rename = "next_cursor")]
    next_cursor: Option<SmolStr>,
}

#[derive(Deserialize)]
struct GammaSearchPaginationDto {
    #[serde(default, rename = "hasMore")]
    has_more: bool,
}

#[derive(Deserialize)]
struct GammaPublicSearchResponse {
    #[serde(default, rename = "events")]
    events: Vec<GammaEventDto>,
    #[serde(default, rename = "pagination")]
    pagination: Option<GammaSearchPaginationDto>,
}

pub(crate) async fn fetch_events_page(
    ctx: &VenueContext,
    gamma_http: &str,
    query: PredictionEventsQuery,
) -> Result<PredictionEventsPage, MarketError> {
    if query.venue != VenueId::Polymarket {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported venue for polymarket adapter"),
        });
    }
    let category_filter = resolve_category_filter(query.category.as_deref())?;
    let limit = if query.page_size == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        query.page_size.min(MAX_PAGE_SIZE)
    };
    let limit_str = format_smolstr!("{limit}");
    let search = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (raw_events, next_cursor) = if let Some(search_query) = search {
        let page = parse_search_page(query.cursor.as_deref())?;
        let page_str = format_smolstr!("{page}");
        let mut params: Vec<(&str, &str)> = Vec::with_capacity(5);
        params.push(("q", search_query));
        params.push(("events_status", "active"));
        params.push(("limit_per_type", limit_str.as_str()));
        params.push(("page", page_str.as_str()));
        if let Some(cat) = category_filter {
            params.push(("events_tag", cat.key));
        }
        let url = build_url(gamma_http, &["public-search"], &params)?;
        let resp: GammaPublicSearchResponse = get_json(ctx, url, false).await?;
        let has_more = resp.pagination.is_some_and(|p| p.has_more) && !resp.events.is_empty();
        let next = has_more.then(|| format_smolstr!("{}", page + 1));
        (resp.events, next)
    } else {
        let mut params: Vec<(&str, &str)> = Vec::with_capacity(6);
        params.push(("closed", "false"));
        params.push(("order", "volume24hr"));
        params.push(("ascending", "false"));
        params.push(("limit", limit_str.as_str()));
        if let Some(cat) = category_filter {
            params.push(("tag_id", cat.tag_id));
        }
        if let Some(cursor) = query
            .cursor
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            params.push(("after_cursor", cursor));
        }
        let url = build_url(gamma_http, &["events", "keyset"], &params)?;
        let resp: GammaEventsKeysetResponse = get_json(ctx, url, false).await?;
        let next = resp.next_cursor.filter(|c| !c.trim().is_empty());
        (resp.events, next)
    };

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let mut events = Vec::with_capacity(raw_events.len());
    for raw in raw_events {
        if let Some(card) = map_event_card(&route, raw)? {
            events.push(card);
        }
    }

    Ok(PredictionEventsPage {
        events,
        categories: all_categories(),
        next_cursor,
    })
}

pub(crate) async fn fetch_event_detail(
    ctx: &VenueContext,
    gamma_http: &str,
    event: PredictionEventRef,
) -> Result<PredictionEventDetail, MarketError> {
    validate_predict_route(&event.route)?;
    let event_id = event.event_id.trim();
    if event_id.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("prediction event id must not be empty"),
        });
    }

    let base_url = parse_base_url(gamma_http)?;
    let detail_url = extend_url(&base_url, &["events", event_id], &[]);
    let parent: GammaEventDto = get_json(ctx, detail_url, false).await?;
    let parent_id = parent.id.to_smol_str();
    let parent_title = event_display_title(&parent, &parent_id);

    let mut seen_markets = AHashSet::with_capacity(parent.markets.len());
    let mut markets = Vec::with_capacity(parent.markets.len());
    append_event_markets(
        &event,
        &parent_id,
        &parent_title,
        true,
        &parent.markets,
        &mut seen_markets,
        &mut markets,
    )?;

    let mut after_cursor: Option<SmolStr> = None;
    let mut seen_cursors: AHashSet<SmolStr> = AHashSet::new();
    loop {
        let mut params: Vec<(&str, &str)> = Vec::with_capacity(4);
        params.push(("parent_event_id", event_id));
        params.push(("include_children", "true"));
        params.push(("limit", "100"));
        if let Some(cursor) = after_cursor.as_deref() {
            params.push(("after_cursor", cursor));
        }
        let child_url = extend_url(&base_url, &["events", "keyset"], &params);
        let resp: GammaEventsKeysetResponse = get_json(ctx, child_url, false).await?;
        let fetched_empty = resp.events.is_empty();
        for child in resp.events {
            let child_id = child.id.to_smol_str();
            let child_title = event_display_title(&child, &child_id);
            append_event_markets(
                &event,
                &child_id,
                &child_title,
                false,
                &child.markets,
                &mut seen_markets,
                &mut markets,
            )?;
        }
        let next = resp.next_cursor.filter(|c| !c.trim().is_empty());
        match next {
            Some(cursor) if !fetched_empty && seen_cursors.insert(cursor.clone()) => {
                after_cursor = Some(cursor);
            }
            _ => break,
        }
    }

    Ok(PredictionEventDetail {
        event,
        title: parent_title,
        markets,
    })
}

fn parse_search_page(cursor: Option<&str>) -> Result<u32, MarketError> {
    let Some(raw) = cursor.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(1);
    };
    let page =
        raw.parse::<u32>()
            .ok()
            .filter(|&p| p >= 1)
            .ok_or_else(|| MarketError::InvalidRequest {
                reason: format_smolstr!("invalid polymarket search page cursor `{raw}`"),
            })?;
    Ok(page)
}

fn event_display_title(raw: &GammaEventDto, fallback_id: &SmolStr) -> SmolStr {
    raw.title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| raw.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(SmolStr::new)
        .unwrap_or_else(|| fallback_id.clone())
}

fn market_display_label(raw: &GammaMarketDto, fallback_id: &SmolStr) -> SmolStr {
    raw.group_item_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw.question
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(SmolStr::new)
        .unwrap_or_else(|| fallback_id.clone())
}

fn is_market_open(raw: &GammaMarketDto) -> bool {
    raw.active.unwrap_or(true) && !raw.closed.unwrap_or(false)
}

fn is_supported_version(version: Option<&str>) -> bool {
    match version.map(str::trim) {
        None => true,
        Some(v) => v.is_empty() || v.eq_ignore_ascii_case("v1") || v.eq_ignore_ascii_case("v2"),
    }
}

fn extract_market_tokens(market: &GammaMarketDto) -> Result<Option<Vec<SmolStr>>, MarketError> {
    let field = match market.version.as_deref().map(str::trim) {
        None => market.clob_token_ids.as_ref(),
        Some(v) if v.is_empty() || v.eq_ignore_ascii_case("v1") => market.clob_token_ids.as_ref(),
        Some(v) if v.eq_ignore_ascii_case("v2") => market.position_ids.as_ref(),
        Some(_) => return Ok(None),
    };
    let tokens = match field {
        Some(list) => list.parse_into_vec()?,
        None => Vec::new(),
    };
    Ok(Some(tokens))
}

fn parse_outcomes(field: Option<&StringListField>) -> Result<Vec<SmolStr>, MarketError> {
    match field {
        Some(list) => list.parse_into_vec(),
        None => Ok(Vec::new()),
    }
}

fn parse_outcome_prices(
    field: Option<&DecimalListField>,
) -> Result<Vec<Option<Decimal>>, MarketError> {
    match field {
        Some(list) => list.parse_into_vec(),
        None => Ok(Vec::new()),
    }
}

fn map_event_card(
    route: &VenueRoute,
    raw: GammaEventDto,
) -> Result<Option<PredictionEventCard>, MarketError> {
    let event_id = raw.id.to_smol_str();
    if event_id.trim().is_empty() {
        return Ok(None);
    }
    let title = event_display_title(&raw, &event_id);
    let category = classify_tags(&raw.tags);
    let options = extract_event_options(&raw.markets)?;
    let volume = raw
        .volume
        .as_ref()
        .and_then(WireNumber::to_decimal)
        .or_else(|| raw.volume24hr.as_ref().and_then(WireNumber::to_decimal));
    let liquidity = raw.liquidity.as_ref().and_then(WireNumber::to_decimal);
    let end_time = raw.end_date.as_deref().and_then(parse_iso_timestamp);
    Ok(Some(PredictionEventCard {
        event: PredictionEventRef {
            route: route.clone(),
            event_id,
        },
        title,
        category,
        options,
        volume,
        liquidity,
        end_time,
    }))
}

fn extract_event_options(
    markets: &[GammaMarketDto],
) -> Result<Vec<PredictionOptionSummary>, MarketError> {
    let supported: Vec<&GammaMarketDto> = markets
        .iter()
        .filter(|m| is_supported_version(m.version.as_deref()))
        .collect();
    if supported.is_empty() {
        return Ok(Vec::new());
    }
    if supported.len() == 1 {
        let single = supported[0];
        let outcomes = parse_outcomes(single.outcomes.as_ref())?;
        let prices = parse_outcome_prices(single.outcome_prices.as_ref())?;
        let options = outcomes
            .into_iter()
            .enumerate()
            .map(|(idx, label)| PredictionOptionSummary {
                label,
                probability: prices.get(idx).copied().flatten(),
            })
            .collect();
        return Ok(options);
    }

    let open_only: Vec<&GammaMarketDto> = supported
        .iter()
        .copied()
        .filter(|m| is_market_open(m))
        .collect();
    let chosen = if open_only.is_empty() {
        &supported
    } else {
        &open_only
    };
    let mut options = Vec::with_capacity(chosen.len());
    for market in chosen {
        let outcomes = parse_outcomes(market.outcomes.as_ref())?;
        let prices = parse_outcome_prices(market.outcome_prices.as_ref())?;
        let primary_idx = outcomes
            .iter()
            .position(|o| o.trim().eq_ignore_ascii_case("yes"))
            .unwrap_or(0);
        let market_id = market.id.to_smol_str();
        options.push(PredictionOptionSummary {
            label: market_display_label(market, &market_id),
            probability: prices.get(primary_idx).copied().flatten(),
        });
    }
    options.sort_by_key(|opt| std::cmp::Reverse(opt.probability));
    Ok(options)
}

fn append_event_markets(
    event: &PredictionEventRef,
    group_key: &SmolStr,
    group_label: &SmolStr,
    headline: bool,
    raw_markets: &[GammaMarketDto],
    seen_markets: &mut AHashSet<SmolStr>,
    out: &mut Vec<PredictionMarket>,
) -> Result<(), MarketError> {
    for raw in raw_markets {
        let Some(tokens) = extract_market_tokens(raw)? else {
            continue;
        };
        let market_id = raw.id.to_smol_str();
        if market_id.trim().is_empty() || !seen_markets.insert(market_id.clone()) {
            continue;
        }
        let outcomes = parse_outcomes(raw.outcomes.as_ref())?;
        let market_ref = PredictionMarketRef {
            event: event.clone(),
            market_id: market_id.clone(),
        };
        let mut legs = Vec::with_capacity(tokens.len());
        for (idx, token_id) in tokens.into_iter().enumerate() {
            let trimmed = token_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            let leg_label = outcomes
                .get(idx)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(SmolStr::new)
                .unwrap_or_else(|| format_smolstr!("Outcome {}", idx + 1));
            legs.push(PredictionLeg {
                leg: PredictionLegRef {
                    market: market_ref.clone(),
                    leg_id: SmolStr::new(trimmed),
                },
                label: leg_label,
            });
        }
        if legs.is_empty() {
            continue;
        }
        let default_leg = legs
            .iter()
            .find(|l| l.label.eq_ignore_ascii_case("yes"))
            .or_else(|| legs.first())
            .map(|l| l.leg.clone());
        out.push(PredictionMarket {
            market: market_ref,
            label: market_display_label(raw, &market_id),
            group_key: group_key.clone(),
            group_label: group_label.clone(),
            open: is_market_open(raw),
            headline,
            legs,
            default_leg,
        });
    }
    Ok(())
}
