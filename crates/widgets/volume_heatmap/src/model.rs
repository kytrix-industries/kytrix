use std::{
    cmp::Ordering,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use data_core::{Decimal, LocalizedError as _, format_decimal_places, parse_decimal};
use i18n::t;
use market_model::{
    CapabilityId, CatalogSnapshot, InstrumentKind, ListingInfo, ListingKey, MarketError,
    ScopeDescriptor, Ticker, VenueId, VenueRoute, supported_venues, venues_supporting,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui::{
    finance::treemap::TreemapTone,
    kit::format::{format_percent, format_price},
};
use widget::services::LanguageState;

pub const TILE_LIMIT: usize = 20;
pub const MAX_TICKERS_PER_ROUTE: usize = 10_000;
pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(600);
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15);

const USDT_CODE: &str = "USDT";
const USDC_CODE: &str = "USDC";
const EXCLUDED_BASE_CODES: [&str; 6] = ["U", "USDC", "USD1", "USD", "FDUSD", "USDS"];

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

#[derive(Clone, Debug)]
pub struct HeatmapTile {
    pub base_label: SmolStr,
    pub quote_label: SmolStr,
    pub pair_label: SmolStr,
    pub last_price: Decimal,
    pub open_price: Decimal,
    pub price_label: SmolStr,
    pub change_pct: Option<f64>,
    pub change_pct_label: SmolStr,
    pub notional: Decimal,
    pub notional_weight: f64,
    pub notional_label: SmolStr,
    pub direction: PriceDirection,
}

impl PartialEq for HeatmapTile {
    fn eq(&self, other: &Self) -> bool {
        self.base_label == other.base_label
            && self.quote_label == other.quote_label
            && self.last_price == other.last_price
            && self.open_price == other.open_price
            && self.notional == other.notional
            && self.direction == other.direction
    }
}

impl Eq for HeatmapTile {}

#[derive(Clone, Debug)]
pub struct VolumeHeatmapWarm {
    pub venue: Option<VenueId>,
    pub tiles: Arc<[HeatmapTile]>,
    pub next_refresh_at_ms: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct RouteTickerAnswer {
    pub listings: Vec<ListingInfo>,
    pub tickers: Vec<Ticker>,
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

pub fn reads_all_tickers(scope: &ScopeDescriptor) -> bool {
    scope.has_catalog && scope.capabilities.contains(CapabilityId::AllTickers)
}

pub fn readable_venues(snapshot: &CatalogSnapshot) -> Vec<VenueId> {
    supported_venues()
        .iter()
        .copied()
        .filter(|&venue| {
            snapshot
                .scopes()
                .iter()
                .any(|scope| scope.route.venue == venue && reads_all_tickers(scope))
        })
        .collect()
}

pub fn routes_of(snapshot: &CatalogSnapshot, venue: VenueId) -> Vec<VenueRoute> {
    snapshot
        .scopes()
        .iter()
        .filter(|scope| scope.route.venue == venue && reads_all_tickers(scope))
        .map(|scope| scope.route.clone())
        .collect()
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

struct SpotReading {
    listing: ListingKey,
    price_tick: Decimal,
    base_label: SmolStr,
    quote_label: SmolStr,
    monotonic_id: Option<i64>,
    open: Decimal,
    last: Decimal,
    notional: Decimal,
}

struct CombinedReading {
    price_tick: Decimal,
    base_label: SmolStr,
    quote_label: SmolStr,
    notional: Decimal,
    representative_notional: Decimal,
    open: Decimal,
    last: Decimal,
    direction: PriceDirection,
}

fn extract_spot_readings(
    answer: RouteTickerAnswer,
) -> Result<Vec<SpotReading>, VolumeHeatmapError> {
    let RouteTickerAnswer { listings, tickers } = answer;

    let mut spots: AHashMap<ListingKey, ListingInfo> = AHashMap::with_capacity(listings.len());
    for info in listings {
        if info.kind() == InstrumentKind::Spot {
            spots.insert(info.key.clone(), info);
        }
    }

    let mut readings = Vec::with_capacity(tickers.len());
    for ticker in tickers {
        let Some(info) = spots.get(&ticker.listing) else {
            continue;
        };
        let Some(notional) = ticker.quote_volume else {
            continue;
        };
        if notional.is_sign_negative() {
            continue;
        }
        let quote = info.quote();
        if !matches!(quote, USDT_CODE | USDC_CODE) {
            continue;
        }
        let base = info.base();
        if base.is_empty() {
            return Err(VolumeHeatmapError::AssetNotNamed {
                listing: ticker.listing,
            });
        }
        if EXCLUDED_BASE_CODES.contains(&base) {
            continue;
        }

        readings.push(SpotReading {
            listing: ticker.listing,
            price_tick: info.price_tick,
            base_label: SmolStr::new(base),
            quote_label: SmolStr::new(quote),
            monotonic_id: ticker.monotonic_id,
            open: ticker.open,
            last: ticker.last,
            notional,
        });
    }
    Ok(readings)
}

fn compare_freshness(left: &SpotReading, right: &SpotReading) -> Ordering {
    left.listing
        .cmp(&right.listing)
        .then_with(|| right.monotonic_id.cmp(&left.monotonic_id))
        .then_with(|| right.notional.cmp(&left.notional))
        .then_with(|| right.last.cmp(&left.last))
        .then_with(|| right.open.cmp(&left.open))
}

fn direction_of(open: Decimal, last: Decimal) -> PriceDirection {
    match last.cmp(&open) {
        Ordering::Less => PriceDirection::Down,
        Ordering::Equal => PriceDirection::Flat,
        Ordering::Greater => PriceDirection::Up,
    }
}

pub fn combine_market_tickers(
    groups: Vec<RouteTickerAnswer>,
) -> Result<Arc<[HeatmapTile]>, VolumeHeatmapError> {
    let capacity = groups.iter().map(|g| g.tickers.len()).sum();
    let mut combined: AHashMap<(SmolStr, SmolStr), CombinedReading> =
        AHashMap::with_capacity(capacity);

    for group in groups {
        let mut readings = extract_spot_readings(group)?;
        readings.sort_by(compare_freshness);
        readings.dedup_by(|left, right| left.listing == right.listing);

        for reading in readings {
            let key = (reading.base_label.clone(), reading.quote_label.clone());
            let entry = combined.entry(key).or_insert_with(|| CombinedReading {
                price_tick: reading.price_tick,
                base_label: reading.base_label.clone(),
                quote_label: reading.quote_label.clone(),
                notional: Decimal::ZERO,
                representative_notional: Decimal::ZERO,
                open: reading.open,
                last: reading.last,
                direction: direction_of(reading.open, reading.last),
            });

            let is_representative = reading.notional > entry.representative_notional;
            entry.notional = entry
                .notional
                .checked_add(reading.notional)
                .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                    pair: format_smolstr!("{}/{}", entry.base_label, entry.quote_label),
                })?;
            if is_representative {
                entry.representative_notional = reading.notional;
                entry.open = reading.open;
                entry.last = reading.last;
                entry.direction = direction_of(reading.open, reading.last);
                entry.price_tick = reading.price_tick;
            }
        }
    }

    let mut tiles: Vec<HeatmapTile> = combined
        .into_values()
        .filter(|entry| !entry.notional.is_zero())
        .map(build_tile)
        .collect();

    tiles.sort_by(compare_tile_rank);
    tiles.truncate(TILE_LIMIT);

    let max_notional = tiles
        .iter()
        .map(|tile| decimal_to_f64(tile.notional))
        .fold(0.0_f64, f64::max);
    if max_notional > 0.0 {
        for tile in &mut tiles {
            tile.notional_weight = (decimal_to_f64(tile.notional) / max_notional).max(1e-9);
        }
    }

    Ok(tiles.into())
}

fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

fn build_tile(entry: CombinedReading) -> HeatmapTile {
    let pair_label = format_smolstr!("{}/{}", entry.base_label, entry.quote_label);
    let tick_decimals = if entry.price_tick > Decimal::ZERO {
        entry.price_tick.normalize().scale() as usize
    } else {
        2
    };
    let price_decimals = tick_decimals
        .max(entry.last.normalize().scale() as usize)
        .clamp(0, 8);
    let last_f64 = decimal_to_f64(entry.last);
    let price_label = format_price(last_f64, price_decimals);

    let (change_pct, change_pct_label) = if entry.open.is_zero() {
        (None, SmolStr::new_static("--"))
    } else {
        let open_f64 = decimal_to_f64(entry.open);
        let pct = ((last_f64 - open_f64) / open_f64) * 100.0;
        (Some(pct), format_percent(pct, 2, true))
    };

    let notional_label = format_compact_notional(entry.notional);

    HeatmapTile {
        base_label: entry.base_label,
        quote_label: entry.quote_label,
        pair_label,
        last_price: entry.last,
        open_price: entry.open,
        price_label,
        change_pct,
        change_pct_label,
        notional: entry.notional,
        notional_weight: 1.0,
        notional_label,
        direction: entry.direction,
    }
}

fn compare_tile_rank(left: &HeatmapTile, right: &HeatmapTile) -> Ordering {
    right
        .notional
        .cmp(&left.notional)
        .then_with(|| left.base_label.cmp(&right.base_label))
        .then_with(|| left.quote_label.cmp(&right.quote_label))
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
        let hours = total_secs / 3600;
        let minutes = (total_secs % 3600).div_ceil(60);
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
