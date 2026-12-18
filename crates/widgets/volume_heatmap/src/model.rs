use std::{
    cmp::Ordering,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, format_decimal_places, parse_decimal},
    error::LocalizedError as _,
};
use i18n::t;
use market_model::{
    error::MarketError,
    instrument::{CatalogSnapshot, InstrumentKind, ListingKey},
    venue::{
        CapabilityId, ScopeDescriptor, VenueId, VenueRoute, supported_venues, venues_supporting,
    },
};
use rust_decimal::RoundingStrategy;
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui::{finance::treemap::TreemapTone, kit::icon::IconName};
use widget::services::LanguageState;

pub const MAX_TILE_LIMIT: usize = 30;
pub const MAX_TICKERS_PER_ROUTE: usize = 10_000;
pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(600);
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15);

const USDT_CODE: &str = "USDT";
const USDC_CODE: &str = "USDC";

const DISPLAY_UNITS: [(u64, &str); 6] = [
    (1_000_000_000_000_000, "Q"),
    (1_000_000_000_000, "T"),
    (1_000_000_000, "B"),
    (1_000_000, "M"),
    (1_000, "K"),
    (1, ""),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeatmapTiming {
    pub refresh_interval: Duration,
    pub attempt_timeout: Duration,
}

impl Default for HeatmapTiming {
    fn default() -> Self {
        Self {
            refresh_interval: DEFAULT_REFRESH_INTERVAL,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceDirection {
    Down,
    Flat,
    Up,
}

impl PriceDirection {
    pub const fn to_treemap_tone(self) -> TreemapTone {
        match self {
            Self::Up => TreemapTone::Up,
            Self::Down => TreemapTone::Down,
            Self::Flat => TreemapTone::Flat,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VenueBaseStats {
    pub base: SmolStr,
    pub usdt_listed: bool,
    pub usdc_listed: bool,
    pub usdt_notional: Decimal,
    pub usdc_notional: Decimal,
    pub weighted_change_num: f64,
    pub weighted_change_den: f64,
}

#[derive(Clone, Debug)]
pub struct VenueSpotSnapshot {
    pub venue: VenueId,
    pub entries: Arc<[VenueBaseStats]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VenueVolumeBreakdown {
    pub venue: VenueId,
    pub usdt_notional: Option<Decimal>,
    pub usdc_notional: Option<Decimal>,
    pub subtotal: Decimal,
    pub usdt_label: Option<SmolStr>,
    pub usdc_label: Option<SmolStr>,
}

#[derive(Clone, Debug)]
pub struct HeatmapTile {
    pub base_label: SmolStr,
    pub total_notional: Decimal,
    pub notional_weight: f64,
    pub notional_label: SmolStr,
    pub direction: PriceDirection,
    pub venues: SmallVec<[VenueVolumeBreakdown; 5]>,
}

impl PartialEq for HeatmapTile {
    fn eq(&self, other: &Self) -> bool {
        self.base_label == other.base_label
            && self.total_notional == other.total_notional
            && self.direction == other.direction
            && self.venues == other.venues
    }
}

impl Eq for HeatmapTile {}

#[derive(Clone, Debug)]
pub struct VolumeHeatmapWarm {
    pub venues: Vec<VenueId>,
    pub venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    pub tiles: Arc<[HeatmapTile]>,
    pub next_refresh_at_ms: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct RouteTickerAnswer {
    pub listings: Vec<market_model::instrument::ListingInfo>,
    pub tickers: Vec<market_model::market::Ticker>,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum VolumeHeatmapError {
    #[error("market request failed: {0}")]
    Market(#[source] MarketError),
    #[error("combined notional overflow for {pair}")]
    NotionalOverflow { pair: SmolStr },
    #[error("listing {listing:?} has no base asset code")]
    AssetNotNamed { listing: ListingKey },
    #[error("route {route:?} returned {count} tickers, exceeding limit {limit}")]
    TooManyTickers {
        route: VenueRoute,
        count: usize,
        limit: usize,
    },
    #[error("volume heatmap request timed out after {seconds}s")]
    Timeout { seconds: u64 },
}

impl VolumeHeatmapError {
    pub fn code(&self) -> SmolStr {
        match self {
            Self::Market(_) => SmolStr::new_static("volume_heatmap.market"),
            Self::NotionalOverflow { .. } => {
                SmolStr::new_static("volume_heatmap.notional_overflow")
            }
            Self::AssetNotNamed { .. } => SmolStr::new_static("volume_heatmap.asset_not_named"),
            Self::TooManyTickers { .. } => SmolStr::new_static("volume_heatmap.too_many_tickers"),
            Self::Timeout { .. } => SmolStr::new_static("volume_heatmap.timeout"),
        }
    }

    pub const fn is_catalog_not_loaded(&self) -> bool {
        matches!(self, Self::Market(MarketError::VenueNotLoaded(_)))
    }

    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Market(error) => localize_market_error(error, lang),
            Self::NotionalOverflow { .. } => lang.text("error.volume_heatmap.notional_overflow"),
            Self::AssetNotNamed { .. } => lang.text("error.volume_heatmap.asset_not_named"),
            Self::TooManyTickers {
                route,
                count,
                limit,
            } => t!(
                lang.translate(),
                "error.volume_heatmap.too_many_tickers",
                route = route_display_label(route, lang),
                count = count,
                limit = limit,
            ),
            Self::Timeout { seconds } => t!(
                lang.translate(),
                "error.volume_heatmap.timeout",
                seconds = seconds,
            ),
        }
    }
}

fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = venue_display_name(*venue, lang);
            lang.translate().format(key, &[("market", &market)])
        }
        MarketError::UnsupportedCapability { route, capability } => {
            let route_label = route_display_label(route, lang);
            let cap_label = format_smolstr!("{capability:?}");
            lang.translate()
                .format(key, &[("capability", &cap_label), ("route", &route_label)])
        }
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } => lang.translate().format(key, &[("operation", reason)]),
        _ => lang.text(key),
    }
}

pub fn is_excluded_base(base: &str) -> bool {
    matches!(
        base,
        "USDT"
            | "USDC"
            | "FDUSD"
            | "USD"
            | "USD1"
            | "USDS"
            | "USDE"
            | "DAI"
            | "TUSD"
            | "PYUSD"
            | "RLUSD"
            | "USDP"
            | "BUSD"
            | "USDG"
            | "BFUSD"
            | "XUSD"
            | "U"
            | "EUR"
            | "EURI"
    )
}

pub fn reads_all_tickers(scope: &ScopeDescriptor) -> bool {
    scope.has_catalog && scope.capabilities.contains(CapabilityId::AllTickers)
}

fn is_spot_readable_scope(snapshot: &CatalogSnapshot, scope: &ScopeDescriptor) -> bool {
    reads_all_tickers(scope)
        && snapshot
            .listings_for_route(&scope.route)
            .any(|info| info.kind() == InstrumentKind::Spot && !info.status.is_terminal())
}

pub fn spot_readable_venues(snapshot: &CatalogSnapshot) -> Vec<VenueId> {
    supported_venues()
        .iter()
        .copied()
        .filter(|&venue| {
            snapshot
                .scopes()
                .iter()
                .any(|scope| scope.route.venue == venue && is_spot_readable_scope(snapshot, scope))
        })
        .collect()
}

pub fn spot_routes_of(snapshot: &CatalogSnapshot, venue: VenueId) -> Vec<VenueRoute> {
    snapshot
        .scopes()
        .iter()
        .filter(|scope| scope.route.venue == venue && is_spot_readable_scope(snapshot, scope))
        .map(|scope| scope.route.clone())
        .collect()
}

pub const fn venue_brand_icon(venue: VenueId) -> IconName {
    match venue {
        VenueId::Binance => IconName::BrandBinance,
        VenueId::Okx => IconName::BrandOkx,
        VenueId::Hyperliquid => IconName::BrandHyperliquid,
        VenueId::Longbridge => IconName::BrandLongbridge,
        VenueId::Polymarket => IconName::BrandPolymarket,
    }
}

pub fn venue_display_name(venue: VenueId, lang: &LanguageState) -> SmolStr {
    lang.text(venue.display_name_key())
}

pub fn route_display_label(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let venue = venue_display_name(route.venue, lang);
    let scope = match route.scope.as_str() {
        "spot" | "core-spot" => "Spot",
        "usd-m-perp" | "core-perp" => "Perp",
        "swap" => "Swap",
        "us" => "US",
        other => other,
    };
    format_smolstr!("{venue} · {scope}")
}

pub fn supported_markets_description(lang: &LanguageState) -> SmolStr {
    let names: Vec<SmolStr> = venues_supporting(CapabilityId::AllTickers)
        .into_iter()
        .map(|venue| venue_display_name(venue, lang))
        .collect();
    SmolStr::new(names.join(" · "))
}

#[derive(Clone, Copy)]
enum QuoteKind {
    Usdt,
    Usdc,
}

impl QuoteKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Usdt => USDT_CODE,
            Self::Usdc => USDC_CODE,
        }
    }
}

#[derive(Clone, Copy)]
struct FreshTicker {
    base_idx: usize,
    quote: QuoteKind,
    monotonic_id: Option<i64>,
    notional: Decimal,
    last: Decimal,
    open: Decimal,
}

fn is_fresher_ticker(candidate: &FreshTicker, current: &FreshTicker) -> bool {
    (
        candidate.monotonic_id,
        candidate.notional,
        candidate.last,
        candidate.open,
    ) > (
        current.monotonic_id,
        current.notional,
        current.last,
        current.open,
    )
}

pub fn parse_venue_spot_snapshot(
    venue: VenueId,
    answers: Vec<RouteTickerAnswer>,
) -> Result<VenueSpotSnapshot, VolumeHeatmapError> {
    let total_listings: usize = answers.iter().map(|a| a.listings.len()).sum();
    let total_tickers: usize = answers.iter().map(|a| a.tickers.len()).sum();

    let mut base_indices: AHashMap<&str, usize> = AHashMap::with_capacity(total_listings / 2);
    let mut entries: Vec<VenueBaseStats> = Vec::with_capacity(total_listings / 2);
    let mut listing_lookup: AHashMap<&ListingKey, (usize, QuoteKind)> =
        AHashMap::with_capacity(total_listings);

    for answer in &answers {
        for info in &answer.listings {
            if info.kind() != InstrumentKind::Spot || info.status.is_terminal() {
                continue;
            }
            let quote = match info.quote() {
                USDT_CODE => QuoteKind::Usdt,
                USDC_CODE => QuoteKind::Usdc,
                _ => continue,
            };
            let base = info.base();
            if base.is_empty() {
                return Err(VolumeHeatmapError::AssetNotNamed {
                    listing: info.key.clone(),
                });
            }
            if is_excluded_base(base) {
                continue;
            }
            let base_idx = match base_indices.get(base) {
                Some(&idx) => idx,
                None => {
                    let idx = entries.len();
                    base_indices.insert(base, idx);
                    entries.push(VenueBaseStats {
                        base: SmolStr::new(base),
                        usdt_listed: false,
                        usdc_listed: false,
                        usdt_notional: Decimal::ZERO,
                        usdc_notional: Decimal::ZERO,
                        weighted_change_num: 0.0,
                        weighted_change_den: 0.0,
                    });
                    idx
                }
            };
            match quote {
                QuoteKind::Usdt => entries[base_idx].usdt_listed = true,
                QuoteKind::Usdc => entries[base_idx].usdc_listed = true,
            }
            listing_lookup.insert(&info.key, (base_idx, quote));
        }
    }

    let mut fresh: AHashMap<&ListingKey, FreshTicker> =
        AHashMap::with_capacity(total_tickers.min(listing_lookup.len()));

    for answer in &answers {
        for ticker in &answer.tickers {
            let Some(&(base_idx, quote)) = listing_lookup.get(&ticker.listing) else {
                continue;
            };
            let Some(notional) = ticker.quote_volume else {
                continue;
            };
            if notional.is_sign_negative() {
                continue;
            }
            let cand = FreshTicker {
                base_idx,
                quote,
                monotonic_id: ticker.monotonic_id,
                notional,
                last: ticker.last,
                open: ticker.open,
            };
            match fresh.get_mut(&ticker.listing) {
                Some(cur) => {
                    if is_fresher_ticker(&cand, cur) {
                        *cur = cand;
                    }
                }
                None => {
                    fresh.insert(&ticker.listing, cand);
                }
            }
        }
    }

    for item in fresh.values() {
        let entry = &mut entries[item.base_idx];
        match item.quote {
            QuoteKind::Usdt => {
                entry.usdt_notional =
                    entry
                        .usdt_notional
                        .checked_add(item.notional)
                        .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                            pair: format_smolstr!("{}/{}", entry.base, item.quote.as_str()),
                        })?;
            }
            QuoteKind::Usdc => {
                entry.usdc_notional =
                    entry
                        .usdc_notional
                        .checked_add(item.notional)
                        .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                            pair: format_smolstr!("{}/{}", entry.base, item.quote.as_str()),
                        })?;
            }
        }
        if item.open > Decimal::ZERO && item.notional > Decimal::ZERO {
            let n_f = decimal_to_f64(item.notional);
            let open_f = decimal_to_f64(item.open);
            let last_f = decimal_to_f64(item.last);
            if n_f.is_finite() && open_f.is_finite() && open_f > 0.0 && last_f.is_finite() {
                let change = (last_f - open_f) / open_f;
                entry.weighted_change_num += n_f * change;
                entry.weighted_change_den += n_f;
            }
        }
    }

    Ok(VenueSpotSnapshot {
        venue,
        entries: entries.into(),
    })
}

const MAX_VENUE_SLOTS: usize = 5;

#[derive(Clone, Copy, Default)]
struct VenueAccumSlot {
    usdt_listed: bool,
    usdc_listed: bool,
    usdt_notional: Decimal,
    usdc_notional: Decimal,
}

struct BaseAccum<'a> {
    base: &'a str,
    slots: [VenueAccumSlot; MAX_VENUE_SLOTS],
    total_notional: Decimal,
    weighted_change_num: f64,
    weighted_change_den: f64,
}

fn compare_base_accum(left: &BaseAccum<'_>, right: &BaseAccum<'_>) -> Ordering {
    right
        .total_notional
        .cmp(&left.total_notional)
        .then_with(|| left.base.cmp(right.base))
}

pub fn combine_venue_snapshots(
    selected_venues: &[VenueId],
    snapshots: &[Arc<VenueSpotSnapshot>],
) -> Result<Arc<[HeatmapTile]>, VolumeHeatmapError> {
    let mut unique_venues: SmallVec<[VenueId; MAX_VENUE_SLOTS]> = SmallVec::new();
    for &v in selected_venues {
        if !unique_venues.contains(&v) && unique_venues.len() < MAX_VENUE_SLOTS {
            unique_venues.push(v);
        }
    }
    if unique_venues.is_empty() {
        return Ok(Arc::from([]));
    }

    let est_bases = snapshots.iter().map(|s| s.entries.len()).max().unwrap_or(0);
    let mut base_map: AHashMap<&str, usize> = AHashMap::with_capacity(est_bases);
    let mut accums: Vec<BaseAccum<'_>> = Vec::with_capacity(est_bases);

    for snap in snapshots {
        let Some(slot_idx) = unique_venues.iter().position(|&v| v == snap.venue) else {
            continue;
        };
        for entry in snap.entries.iter() {
            let base_str = entry.base.as_str();
            let accum_idx = match base_map.get(base_str) {
                Some(&idx) => idx,
                None => {
                    let idx = accums.len();
                    base_map.insert(base_str, idx);
                    accums.push(BaseAccum {
                        base: base_str,
                        slots: [VenueAccumSlot::default(); MAX_VENUE_SLOTS],
                        total_notional: Decimal::ZERO,
                        weighted_change_num: 0.0,
                        weighted_change_den: 0.0,
                    });
                    idx
                }
            };
            let accum = &mut accums[accum_idx];
            let slot = &mut accum.slots[slot_idx];
            slot.usdt_listed |= entry.usdt_listed;
            slot.usdc_listed |= entry.usdc_listed;
            if !entry.usdt_notional.is_zero() {
                slot.usdt_notional = slot
                    .usdt_notional
                    .checked_add(entry.usdt_notional)
                    .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                        pair: format_smolstr!("{base_str}/{USDT_CODE}"),
                    })?;
                accum.total_notional = accum
                    .total_notional
                    .checked_add(entry.usdt_notional)
                    .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                        pair: SmolStr::new(base_str),
                    })?;
            }
            if !entry.usdc_notional.is_zero() {
                slot.usdc_notional = slot
                    .usdc_notional
                    .checked_add(entry.usdc_notional)
                    .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                        pair: format_smolstr!("{base_str}/{USDC_CODE}"),
                    })?;
                accum.total_notional = accum
                    .total_notional
                    .checked_add(entry.usdc_notional)
                    .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                        pair: SmolStr::new(base_str),
                    })?;
            }
            accum.weighted_change_num += entry.weighted_change_num;
            accum.weighted_change_den += entry.weighted_change_den;
        }
    }

    accums.retain(|a| !a.total_notional.is_zero());
    if accums.is_empty() {
        return Ok(Arc::from([]));
    }

    if accums.len() > MAX_TILE_LIMIT {
        accums.select_nth_unstable_by(MAX_TILE_LIMIT, compare_base_accum);
        accums.truncate(MAX_TILE_LIMIT);
    }
    accums.sort_unstable_by(compare_base_accum);

    let max_notional = accums
        .first()
        .map(|a| decimal_to_f64(a.total_notional))
        .unwrap_or(0.0);

    let mut tiles = Vec::with_capacity(accums.len());
    for accum in accums {
        let notional_weight = if max_notional > 0.0 {
            (decimal_to_f64(accum.total_notional) / max_notional).max(1e-9)
        } else {
            1.0
        };
        let direction = if accum.weighted_change_den > 0.0 {
            let avg = accum.weighted_change_num / accum.weighted_change_den;
            if avg > 0.0 {
                PriceDirection::Up
            } else if avg < 0.0 {
                PriceDirection::Down
            } else {
                PriceDirection::Flat
            }
        } else {
            PriceDirection::Flat
        };

        let mut venues: SmallVec<[VenueVolumeBreakdown; 5]> =
            SmallVec::with_capacity(unique_venues.len());
        for (slot_idx, &venue) in unique_venues.iter().enumerate() {
            let slot = accum.slots[slot_idx];
            let usdt_notional = slot.usdt_listed.then_some(slot.usdt_notional);
            let usdc_notional = slot.usdc_listed.then_some(slot.usdc_notional);
            let subtotal = slot
                .usdt_notional
                .checked_add(slot.usdc_notional)
                .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                    pair: SmolStr::new(accum.base),
                })?;
            venues.push(VenueVolumeBreakdown {
                venue,
                usdt_notional,
                usdc_notional,
                subtotal,
                usdt_label: usdt_notional.map(format_integer_grouped),
                usdc_label: usdc_notional.map(format_integer_grouped),
            });
        }
        venues.sort_unstable_by(|left, right| {
            right
                .subtotal
                .cmp(&left.subtotal)
                .then_with(|| left.venue.cmp(&right.venue))
        });

        tiles.push(HeatmapTile {
            base_label: SmolStr::new(accum.base),
            total_notional: accum.total_notional,
            notional_weight,
            notional_label: format_compact_notional(accum.total_notional),
            direction,
            venues,
        });
    }

    Ok(tiles.into())
}

fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

pub fn format_integer_grouped(value: Decimal) -> SmolStr {
    let rounded = value.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let divisor = 10_i128.checked_pow(rounded.scale()).unwrap_or(1);
    let integer = rounded.mantissa() / divisor;
    if integer == 0 {
        return SmolStr::new_static("0");
    }
    let neg = integer < 0;
    let mut n = integer.unsigned_abs();
    let mut buf = [0u8; 48];
    let mut pos = buf.len();
    let mut digits = 0usize;
    while n > 0 {
        if digits > 0 && digits.is_multiple_of(3) {
            pos -= 1;
            buf[pos] = b',';
        }
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        digits += 1;
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    let slice = std::str::from_utf8(&buf[pos..]).unwrap_or("0");
    SmolStr::new(slice)
}

pub fn format_compact_notional(value: Decimal) -> SmolStr {
    let abs = value.abs();
    let mut unit_index = DISPLAY_UNITS
        .iter()
        .position(|&(multiplier, _)| abs >= Decimal::from(multiplier))
        .unwrap_or(DISPLAY_UNITS.len() - 1);

    let thousand = Decimal::from(1_000u32);
    let hundred = Decimal::from(100u32);
    let ten = Decimal::from(10u32);

    loop {
        let (multiplier, suffix) = DISPLAY_UNITS[unit_index];
        let scaled = abs / Decimal::from(multiplier);
        let whole = scaled.trunc();
        let decimals = if whole >= hundred {
            0
        } else if whole >= ten {
            1
        } else {
            2
        };
        let rounded_text = format_decimal_places(scaled, decimals);
        if unit_index > 0
            && parse_decimal(rounded_text.as_str()).is_some_and(|rounded| rounded >= thousand)
        {
            unit_index -= 1;
            continue;
        }
        let cleaned = match rounded_text.split_once('.') {
            Some((int_part, frac_part)) => {
                let trimmed = frac_part.trim_end_matches('0');
                if trimmed.is_empty() {
                    int_part
                } else {
                    let keep = int_part.len() + 1 + trimmed.len();
                    &rounded_text[..keep]
                }
            }
            None => rounded_text.as_str(),
        };
        return format_smolstr!("{cleaned}{suffix}");
    }
}

pub fn format_countdown(remaining_ms: i64) -> SmolStr {
    let total_secs = (remaining_ms.max(0) as u64).div_ceil(1_000);
    if total_secs >= 3600 {
        let total_mins = total_secs.div_ceil(60);
        let hours = total_mins / 60;
        let minutes = total_mins % 60;
        format_smolstr!("{hours}h{minutes:02}m")
    } else if total_secs > 60 {
        let minutes = total_secs.div_ceil(60);
        format_smolstr!("{minutes}m")
    } else {
        format_smolstr!("{total_secs}s")
    }
}

pub fn unix_millis_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}
