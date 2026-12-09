use std::{
    cmp::Ordering,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use i18n::t_smol;
use market_participants_connector::{
    catalog::{error::CatalogError, generation::CatalogGeneration, registry::asset::AssetTerms},
    connector::MarketParticipantsConnector,
    market::error::MarketError,
    venue::definition::{ScopeEntry, venues_supporting},
};
use market_participants_model::{
    asset::{AssetId, TokenReference},
    decimal::{Price, Quantity},
    identifier::VenueId,
    instrument::{Instrument, InstrumentKind, InstrumentTerms},
    listing::{
        route::{VenueListingKey, VenueRoute},
        rules::ListingPrecision,
    },
    market::{
        selection::ListingTicker,
        units::{MarketQuantity, QuantityUnit},
    },
    routing::CapabilityId,
    settlement::InstrumentId,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui_kit::{
    finance::TreemapTone,
    kit::{format_percent, format_price},
};
use widget::services::LanguageState;

pub const TILE_LIMIT: usize = 20;
pub const MAX_TICKERS_PER_ROUTE: usize = 10_000;
pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(600);
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15);

const USDT_CODE: &str = "USDT";
const USDC_CODE: &str = "USDC";
const EXCLUDED_BASE_CODES: [&str; 6] = ["U", "USDC", "USD1", "USD", "FDUSD", "USDS"];
const FIXED_SCALE: u128 = 1_000_000_000_000_000_000;
const DECIMAL_SCALE_F64: f64 = 1_000_000_000_000_000_000.0;

const DISPLAY_UNITS: [(u128, &str); 6] = [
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
    pub instrument_id: InstrumentId,
    pub base_label: SmolStr,
    pub quote_label: SmolStr,
    pub pair_label: SmolStr,
    pub last_price: Price,
    pub open_price: Price,
    pub price_label: SmolStr,
    pub change_pct: Option<f64>,
    pub change_pct_label: SmolStr,
    pub notional_asset: AssetId,
    pub notional: Quantity,
    pub notional_weight: f64,
    pub notional_label: SmolStr,
    pub direction: PriceDirection,
}

impl PartialEq for HeatmapTile {
    fn eq(&self, other: &Self) -> bool {
        self.instrument_id == other.instrument_id
            && self.base_label == other.base_label
            && self.quote_label == other.quote_label
            && self.last_price == other.last_price
            && self.open_price == other.open_price
            && self.notional_asset == other.notional_asset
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
pub struct RouteListing {
    pub listing: VenueListingKey,
    pub instrument: Instrument,
    pub precision: Option<ListingPrecision>,
}

#[derive(Clone, Debug)]
pub struct RouteTickerAnswer {
    pub listings: Vec<RouteListing>,
    pub asset_labels: AHashMap<AssetId, SmolStr>,
    pub asset_terms: AHashMap<AssetId, AssetTerms>,
    pub tickers: Vec<ListingTicker>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotionalClass {
    AcceptedUsdt,
    AcceptedUsdc,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BaseClass {
    Excluded,
    Included,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum VolumeHeatmapError {
    #[error("market request failed: {0}")]
    Market(#[source] MarketError),
    #[error("combined notional overflow for {instrument:?}")]
    NotionalOverflow { instrument: Box<Instrument> },
    #[error("published display catalog gives no code for asset {asset:?}")]
    AssetNotNamed { asset: Box<AssetId> },
    #[error("route {route} returned {count} tickers, exceeding limit {limit}")]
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

    pub fn is_catalog_not_loaded(&self) -> bool {
        let Self::Market(error) = self else {
            return false;
        };
        error.is_venue_not_loaded()
            || matches!(
                error,
                MarketError::Catalog(catalog_err)
                    if matches!(
                        catalog_err.as_ref(),
                        CatalogError::CatalogNotLoaded { .. }
                            | CatalogError::RouteNotRegistered { .. }
                    )
            )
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
            } => t_smol!(
                lang.translate(),
                "error.volume_heatmap.too_many_tickers",
                route = route_display_label(route, lang),
                count = count,
                limit = limit
            ),
            Self::Timeout { seconds } => t_smol!(
                lang.translate(),
                "error.volume_heatmap.timeout",
                seconds = seconds
            ),
        }
    }
}

fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    match error {
        MarketError::Timeout {
            operation,
            timeout_ms,
        } => t_smol!(
            lang.translate(),
            "error.market.timeout",
            operation = operation,
            timeout_ms = timeout_ms
        ),
        MarketError::ServiceClosed => lang.text("error.market.service_closed"),
        MarketError::Disconnected(reason) => t_smol!(
            lang.translate(),
            "error.market.disconnected",
            cause = reason
        ),
        MarketError::UnsupportedCapability { route, capability } => t_smol!(
            lang.translate(),
            "error.market.unsupported_capability",
            capability = capability,
            route = route_display_label(route, lang)
        ),
        MarketError::Network(network) => t_smol!(
            lang.translate(),
            "error.market_participants.internal",
            detail = network.to_string()
        ),
        _ => lang.text("error.volume_heatmap.stream_unavailable"),
    }
}

pub fn reads_all_tickers(entry: &ScopeEntry) -> bool {
    entry.catalog_source.is_some()
        && entry
            .capabilities
            .iter()
            .any(|support| support.capability == CapabilityId::AllTickers)
}

pub fn readable_venues(connector: &MarketParticipantsConnector) -> Vec<VenueId> {
    let entries = connector.venues().entries();
    connector
        .supported_venues()
        .into_iter()
        .filter(|venue| {
            entries.iter().any(|(route, entry)| {
                route.venue == *venue
                    && reads_all_tickers(entry)
                    && connector.catalog().cached_listings(route).is_some()
            })
        })
        .collect()
}

pub fn routes_of(connector: &MarketParticipantsConnector, venue: VenueId) -> Vec<VenueRoute> {
    connector
        .venues()
        .entries()
        .iter()
        .filter(|(route, entry)| {
            route.venue == venue
                && reads_all_tickers(entry)
                && connector.catalog().cached_listings(route).is_some()
        })
        .map(|(route, _)| route.clone())
        .collect()
}

pub fn venue_display_name(venue: VenueId, lang: &LanguageState) -> SmolStr {
    let key = match venue {
        VenueId::Binance => "venue.binance",
        VenueId::Okx => "venue.okx",
        VenueId::Hyperliquid => "venue.hyperliquid",
        VenueId::Longbridge => "venue.longbridge",
        VenueId::Polymarket => "venue.polymarket",
    };
    lang.text(key)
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

pub fn collect_route_assets(
    generation: &CatalogGeneration,
    listings: &[RouteListing],
    tickers: &[ListingTicker],
) -> (AHashMap<AssetId, SmolStr>, AHashMap<AssetId, AssetTerms>) {
    let registry = generation.assets();
    let display = generation.display_catalog();

    let mut assets = Vec::with_capacity(listings.len() * 2 + tickers.len());
    for listing in listings {
        if let InstrumentTerms::Spot(spec) = listing.instrument.terms() {
            assets.push(spec.base().clone());
            assets.push(spec.quote().clone());
        }
    }
    for ticker in tickers {
        if let Some(quantity) = &ticker.traded_notional
            && let Some(asset) = quantity.unit.asset()
        {
            assets.push(asset.clone());
        }
    }

    let mut labels = AHashMap::with_capacity(assets.len());
    let mut terms = AHashMap::with_capacity(assets.len());
    for asset in assets {
        if terms.contains_key(&asset) {
            continue;
        }
        let Some(asset_terms) = registry.terms(&asset) else {
            continue;
        };
        if let Some(code) = display.asset_code(&asset) {
            labels.insert(asset.clone(), SmolStr::new(code.as_str()));
        }
        terms.insert(asset, asset_terms);
    }
    (labels, terms)
}

fn classify_notional(terms: &AssetTerms) -> NotionalClass {
    match terms {
        AssetTerms::CryptoToken(terms) => match terms.origin.token() {
            TokenReference::Native { code } if code.as_str() == USDT_CODE => {
                NotionalClass::AcceptedUsdt
            }
            TokenReference::Native { code } if code.as_str() == USDC_CODE => {
                NotionalClass::AcceptedUsdc
            }
            _ => NotionalClass::Other,
        },
        AssetTerms::Currency(_) | AssetTerms::Security { .. } | AssetTerms::Commodity(_) => {
            NotionalClass::Other
        }
    }
}

fn classify_base(terms: &AssetTerms) -> BaseClass {
    let code = match terms {
        AssetTerms::Currency(terms) => Some(terms.code.as_str()),
        AssetTerms::CryptoToken(terms) => match terms.origin.token() {
            TokenReference::Native { code } => Some(code.as_str()),
            TokenReference::Contract { .. } => None,
        },
        AssetTerms::Security { .. } | AssetTerms::Commodity(_) => None,
    };
    match code {
        Some(code) if EXCLUDED_BASE_CODES.contains(&code) => BaseClass::Excluded,
        _ => BaseClass::Included,
    }
}

fn quote_code_from_notional_class(class: NotionalClass) -> &'static str {
    match class {
        NotionalClass::AcceptedUsdt => USDT_CODE,
        NotionalClass::AcceptedUsdc => USDC_CODE,
        NotionalClass::Other => "",
    }
}

struct SpotReading {
    listing: VenueListingKey,
    instrument: Instrument,
    precision: Option<ListingPrecision>,
    base_label: SmolStr,
    quote_label: SmolStr,
    monotonic_id: Option<i64>,
    open: Price,
    close: Price,
    notional_asset: AssetId,
    notional: Quantity,
}

struct CombinedReading {
    instrument: Instrument,
    precision: Option<ListingPrecision>,
    base_label: SmolStr,
    quote_label: SmolStr,
    notional_asset: AssetId,
    notional: Quantity,
    representative_notional: Quantity,
    open: Price,
    close: Price,
    direction: PriceDirection,
}

fn extract_spot_readings(
    answer: RouteTickerAnswer,
) -> Result<Vec<SpotReading>, VolumeHeatmapError> {
    let RouteTickerAnswer {
        listings,
        asset_labels,
        asset_terms,
        tickers,
    } = answer;

    let mut spots: AHashMap<VenueListingKey, (Instrument, Option<ListingPrecision>)> =
        AHashMap::with_capacity(listings.len());
    for entry in listings {
        if entry.instrument.kind() == InstrumentKind::Spot {
            spots.insert(entry.listing, (entry.instrument, entry.precision));
        }
    }

    let mut readings = Vec::with_capacity(tickers.len());
    for ticker in tickers {
        let Some((instrument, precision)) = spots.get(&ticker.listing) else {
            continue;
        };
        let Some(notional) = ticker.traded_notional.as_ref().and_then(traded_notional) else {
            continue;
        };
        let Some(notional_asset) = notional.unit.asset().cloned() else {
            continue;
        };
        let Some((base_asset, quote_asset)) = spot_assets(instrument) else {
            continue;
        };
        let (Some(notional_terms), Some(base_terms), Some(quote_terms)) = (
            asset_terms.get(&notional_asset),
            asset_terms.get(&base_asset),
            asset_terms.get(&quote_asset),
        ) else {
            continue;
        };
        let notional_class = classify_notional(notional_terms);
        let quote_class = classify_notional(quote_terms);
        if notional_class == NotionalClass::Other
            || quote_class == NotionalClass::Other
            || classify_base(base_terms) == BaseClass::Excluded
        {
            continue;
        }
        let base_label =
            asset_labels
                .get(&base_asset)
                .ok_or_else(|| VolumeHeatmapError::AssetNotNamed {
                    asset: Box::new(base_asset.clone()),
                })?;
        let quote_label = asset_labels
            .get(&notional_asset)
            .cloned()
            .unwrap_or_else(|| SmolStr::new_static(quote_code_from_notional_class(notional_class)));

        readings.push(SpotReading {
            listing: ticker.listing,
            instrument: instrument.clone(),
            precision: *precision,
            base_label: base_label.clone(),
            quote_label,
            monotonic_id: ticker.monotonic_id,
            open: ticker.open.value,
            close: ticker.close.value,
            notional_asset,
            notional: notional.value,
        });
    }
    Ok(readings)
}

fn traded_notional(quantity: &MarketQuantity) -> Option<&MarketQuantity> {
    matches!(quantity.unit, QuantityUnit::Notional { .. }).then_some(quantity)
}

fn spot_assets(instrument: &Instrument) -> Option<(AssetId, AssetId)> {
    let InstrumentTerms::Spot(spec) = instrument.terms() else {
        return None;
    };
    Some((spec.base().clone(), spec.quote().clone()))
}

fn compare_freshness(left: &SpotReading, right: &SpotReading) -> Ordering {
    left.listing
        .cmp(&right.listing)
        .then_with(|| right.monotonic_id.cmp(&left.monotonic_id))
        .then_with(|| right.notional.cmp(&left.notional))
        .then_with(|| right.close.cmp(&left.close))
        .then_with(|| right.open.cmp(&left.open))
}

fn direction_of(open: Price, close: Price) -> PriceDirection {
    match close.cmp(&open) {
        Ordering::Less => PriceDirection::Down,
        Ordering::Equal => PriceDirection::Flat,
        Ordering::Greater => PriceDirection::Up,
    }
}

pub fn combine_market_tickers(
    groups: Vec<RouteTickerAnswer>,
) -> Result<Arc<[HeatmapTile]>, VolumeHeatmapError> {
    let capacity = groups.iter().map(|g| g.tickers.len()).sum();
    let mut combined: AHashMap<(InstrumentId, AssetId), CombinedReading> =
        AHashMap::with_capacity(capacity);

    for group in groups {
        let mut readings = extract_spot_readings(group)?;
        readings.sort_by(compare_freshness);
        readings.dedup_by(|left, right| left.listing == right.listing);

        for reading in readings {
            let key = (*reading.instrument.id(), reading.notional_asset.clone());
            let entry = combined.entry(key).or_insert_with(|| CombinedReading {
                instrument: reading.instrument.clone(),
                precision: reading.precision,
                base_label: reading.base_label.clone(),
                quote_label: reading.quote_label.clone(),
                notional_asset: reading.notional_asset.clone(),
                notional: Quantity::ZERO,
                representative_notional: Quantity::ZERO,
                open: reading.open,
                close: reading.close,
                direction: direction_of(reading.open, reading.close),
            });

            let is_representative = reading.notional > entry.representative_notional;
            entry.notional = entry
                .notional
                .checked_add(reading.notional)
                .ok_or_else(|| VolumeHeatmapError::NotionalOverflow {
                    instrument: Box::new(entry.instrument.clone()),
                })?;
            if is_representative {
                entry.representative_notional = reading.notional;
                entry.open = reading.open;
                entry.close = reading.close;
                entry.direction = direction_of(reading.open, reading.close);
                entry.instrument = reading.instrument;
                entry.precision = reading.precision;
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
        .map(|tile| tile.notional.inner())
        .max()
        .unwrap_or(0) as f64;
    if max_notional > 0.0 {
        for tile in &mut tiles {
            tile.notional_weight = (tile.notional.inner() as f64 / max_notional).max(1e-9);
        }
    }

    Ok(tiles.into())
}

fn build_tile(entry: CombinedReading) -> HeatmapTile {
    let pair_label = format_smolstr!("{}/{}", entry.base_label, entry.quote_label);
    let tick_decimals = entry.precision.map_or(2, |p| p.price_tick.decimal_places());
    let price_decimals = tick_decimals.max(entry.close.decimal_places()).clamp(0, 8);
    let close_f64 = entry.close.inner() as f64 / DECIMAL_SCALE_F64;
    let price_label = format_price(close_f64, price_decimals);

    let (change_pct, change_pct_label) = if entry.open.is_zero() {
        (None, SmolStr::new_static("--"))
    } else {
        let open_f64 = entry.open.inner() as f64 / DECIMAL_SCALE_F64;
        let pct = ((close_f64 - open_f64) / open_f64) * 100.0;
        (Some(pct), format_percent(pct, 2, true))
    };

    let notional_label = format_compact_notional(entry.notional);

    HeatmapTile {
        instrument_id: *entry.instrument.id(),
        base_label: entry.base_label,
        quote_label: entry.quote_label,
        pair_label,
        last_price: entry.close,
        open_price: entry.open,
        price_label,
        change_pct,
        change_pct_label,
        notional_asset: entry.notional_asset,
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
        .then_with(|| left.notional_asset.cmp(&right.notional_asset))
        .then_with(|| left.instrument_id.cmp(&right.instrument_id))
}

pub fn format_compact_notional(value: Quantity) -> SmolStr {
    let raw = value.inner();
    let mut unit_index = DISPLAY_UNITS
        .iter()
        .position(|(multiplier, _)| raw >= FIXED_SCALE * multiplier)
        .unwrap_or(DISPLAY_UNITS.len() - 1);

    loop {
        let (multiplier, suffix) = DISPLAY_UNITS[unit_index];
        let denominator = FIXED_SCALE * multiplier;
        let whole = raw / denominator;
        let decimals = if whole >= 100 {
            0
        } else if whole >= 10 {
            1
        } else {
            2
        };
        let factor = 10_u128.pow(decimals);
        let remainder = raw % denominator;
        let mut fraction = (remainder * factor + denominator / 2) / denominator;
        let mut rounded_whole = whole;
        if fraction == factor {
            rounded_whole += 1;
            fraction = 0;
        }
        if rounded_whole >= 1_000 && unit_index > 0 {
            unit_index -= 1;
            continue;
        }
        if decimals == 0 || fraction == 0 {
            return format_smolstr!("{rounded_whole}{suffix}");
        }
        let fraction_text = format_smolstr!("{fraction:0width$}", width = decimals as usize);
        let trimmed = fraction_text.trim_end_matches('0');
        if trimmed.is_empty() {
            return format_smolstr!("{rounded_whole}{suffix}");
        }
        return format_smolstr!("{rounded_whole}.{trimmed}{suffix}");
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
