use ahash::AHashMap;
use i18n::t_smol;
use market_participants_connector::{
    connector::MarketParticipantsConnector, market::error::MarketError,
    routing::LONGBRIDGE_US_SCOPE,
};
use market_participants_model::{
    identifier::VenueId,
    listing::{
        route::{VenueListingKey, VenueRoute},
        rules::ListingPrecision,
    },
    market::{
        selection::{InstrumentSelection, ListingTicker},
        units::QuantityUnit,
    },
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui_kit::kit::{format_compact_volume, format_percent, format_price, format_signed_delta};
use widget::services::{LanguageState, WidgetHost};

const DECIMAL_SCALE_F64: f64 = 1_000_000_000_000_000_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarketTableKind {
    Continuous,
    UsSession,
}

pub fn market_table_kind(route: &VenueRoute) -> MarketTableKind {
    if route.venue == VenueId::Longbridge && route.scope.as_str() == LONGBRIDGE_US_SCOPE {
        MarketTableKind::UsSession
    } else {
        MarketTableKind::Continuous
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceDirection {
    Up,
    Down,
    Flat,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WatchListError {
    #[error("watch list capacity exceeded (maximum {maximum})")]
    CapacityExceeded { maximum: usize },
    #[error("listing is already in the watch list")]
    DuplicateEntry,
    #[error("listing is no longer in the watch list")]
    EntryNotActive,
    #[error(transparent)]
    Market(#[from] MarketError),
}

impl WatchListError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::CapacityExceeded { maximum } => {
                t_smol!(
                    lang.translate(),
                    "error.watch_list.capacity",
                    maximum = maximum
                )
            }
            Self::DuplicateEntry => lang.text("error.watch_list.duplicate_entry"),
            Self::EntryNotActive => lang.text("error.watch_list.entry_not_active"),
            Self::Market(error) => format_market_error(error, lang),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowError {
    StreamClosed,
    Market(MarketError),
}

impl RowError {
    pub fn from_market_error(error: &MarketError) -> Self {
        Self::Market(error.clone())
    }

    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::StreamClosed => lang.text("widget.watch_list.ticker_unavailable"),
            Self::Market(error) => format_market_error(error, lang),
        }
    }
}

fn format_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    match error {
        MarketError::Timeout {
            operation,
            timeout_ms,
        } => t_smol!(
            lang.translate(),
            "error.market.timeout",
            operation = operation,
            timeout_ms = timeout_ms,
        ),
        MarketError::ServiceClosed => lang.text("error.market.service_closed"),
        MarketError::Disconnected(reason) => t_smol!(
            lang.translate(),
            "error.market.disconnected",
            cause = reason,
        ),
        MarketError::UnsupportedCapability { route, capability } => t_smol!(
            lang.translate(),
            "error.market.unsupported_capability",
            capability = capability,
            route = route,
        ),
        _ => lang.text("widget.watch_list.ticker_unavailable"),
    }
}

#[derive(Clone, Debug, Default)]
pub struct WatchListWarm {
    pub snapshots: AHashMap<VenueListingKey, ListingTicker>,
    pub highlighted: Option<VenueListingKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickerApplyOutcome {
    IgnoredOutOfOrder,
    Applied {
        tick_direction: Option<PriceDirection>,
    },
}

pub fn accept_monotonic(current: &mut Option<i64>, incoming: Option<i64>) -> bool {
    match (*current, incoming) {
        (Some(cur), Some(inc)) if inc < cur => false,
        (_, Some(inc)) => {
            *current = Some(inc);
            true
        }
        (_, None) => true,
    }
}

#[derive(Clone, Debug)]
pub struct EntryState {
    pub key: VenueListingKey,
    pub route_loaded: bool,
    pub route_label: SmolStr,
    pub instrument_label: SmolStr,
    pub quote_code: SmolStr,
    pub quantity_unit_label: SmolStr,
    pub precision: Option<ListingPrecision>,
    pub last_ticker: Option<ListingTicker>,
    pub last_monotonic_id: Option<i64>,
    pub error: Option<RowError>,
    pub stream_generation: u64,
    pub stream_running: bool,
}

impl EntryState {
    pub fn new(
        key: VenueListingKey,
        warm_ticker: Option<ListingTicker>,
        host: &WidgetHost,
    ) -> Self {
        let last_monotonic_id = warm_ticker.as_ref().and_then(|t| t.monotonic_id);
        let route_label = route_display_label(&key.route, &host.language);
        let instrument_label = host.format_instrument(&InstrumentSelection {
            listing: key.clone(),
        });
        Self {
            key,
            route_loaded: false,
            route_label,
            instrument_label,
            quote_code: SmolStr::new_static(""),
            quantity_unit_label: SmolStr::new_static(""),
            precision: None,
            last_ticker: warm_ticker,
            last_monotonic_id,
            error: None,
            stream_generation: 0,
            stream_running: false,
        }
    }

    pub fn apply_ticker(&mut self, ticker: ListingTicker) -> TickerApplyOutcome {
        if !accept_monotonic(&mut self.last_monotonic_id, ticker.monotonic_id) {
            return TickerApplyOutcome::IgnoredOutOfOrder;
        }
        let tick_direction = self.last_ticker.as_ref().map(|prev| {
            if ticker.close.value > prev.close.value {
                PriceDirection::Up
            } else if ticker.close.value < prev.close.value {
                PriceDirection::Down
            } else {
                PriceDirection::Flat
            }
        });
        self.last_ticker = Some(ticker);
        self.error = None;
        TickerApplyOutcome::Applied { tick_direction }
    }

    pub fn table_kind(&self) -> MarketTableKind {
        market_table_kind(&self.key.route)
    }
}

pub fn resolve_entry_metadata(
    entry: &mut EntryState,
    connector: Option<&MarketParticipantsConnector>,
    host: &WidgetHost,
) {
    entry.route_label = route_display_label(&entry.key.route, &host.language);
    let Some(connector) = connector else {
        entry.route_loaded = false;
        return;
    };
    let loaded = is_route_loaded(connector, &entry.key.route);
    entry.route_loaded = loaded;
    if !loaded {
        return;
    }

    let display = connector.catalog().cached_display();
    let resolver = display.resolver();
    if let Ok(name) = display.listing_instrument(&entry.key) {
        entry.instrument_label = SmolStr::new(name.as_str());
    } else if let Some(native) = connector.catalog().native_symbol(&entry.key) {
        entry.instrument_label = SmolStr::new(native.as_str());
    } else {
        entry.instrument_label = host.format_instrument(&InstrumentSelection {
            listing: entry.key.clone(),
        });
    }
    entry.precision = display.listing_precision(&entry.key);

    if let Some(catalog_entry) = connector.catalog().cached_listing(&entry.key) {
        let rules = &catalog_entry.snapshot.rules.common;
        entry.quote_code = resolver
            .asset_code(&rules.price.quote_asset)
            .map(|c| SmolStr::new(c.as_str()))
            .unwrap_or_default();
        entry.quantity_unit_label =
            format_quantity_unit(&rules.quantity.unit, &resolver, &host.language);
    }
}

pub fn is_route_loaded(connector: &MarketParticipantsConnector, route: &VenueRoute) -> bool {
    connector.venues().scope(route).is_some()
        && connector.catalog().cached_listings(route).is_some()
}

pub fn has_any_loaded_ticker_route(connector: &MarketParticipantsConnector) -> bool {
    use market_participants_model::routing::CapabilityId;
    connector.venues().entries().iter().any(|(route, entry)| {
        entry
            .capabilities
            .iter()
            .any(|cap| cap.capability == CapabilityId::Tickers)
            && connector.catalog().cached_listings(route).is_some()
    })
}

fn format_quantity_unit(
    unit: &QuantityUnit,
    resolver: &market_participants_connector::catalog::display::catalog::DisplayResolver<'_>,
    lang: &LanguageState,
) -> SmolStr {
    match unit {
        QuantityUnit::AssetUnits { asset } | QuantityUnit::Notional { asset } => resolver
            .asset_code(asset)
            .map(|c| SmolStr::new(c.as_str()))
            .unwrap_or_default(),
        QuantityUnit::Contracts => lang.text("widget.watch_list.contracts"),
        QuantityUnit::OutcomeTokens { .. } => lang.text("widget.watch_list.outcome_tokens"),
    }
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

pub fn unloaded_route_notice(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let market = venue_display_name(route.venue, lang);
    t_smol!(
        lang.translate(),
        "window.market_participants.unloaded",
        market = market
    )
}

#[derive(Clone, Debug)]
pub struct FormattedTickerMetrics {
    pub direction: PriceDirection,
    pub price: SmolStr,
    pub price_unit: Option<SmolStr>,
    pub change: SmolStr,
    pub change_unit: Option<SmolStr>,
    pub change_percent: SmolStr,
    pub volume: SmolStr,
    pub volume_unit: Option<SmolStr>,
    pub notional: SmolStr,
    pub notional_unit: Option<SmolStr>,
}

pub fn format_ticker_metrics(
    ticker: &ListingTicker,
    precision: Option<ListingPrecision>,
    quote_code: &SmolStr,
    quantity_unit_label: &SmolStr,
) -> FormattedTickerMetrics {
    let open = ticker.open.value;
    let close = ticker.close.value;
    let tick_decimals = precision.map_or(2, |p| p.price_tick.decimal_places());
    let price_decimals = tick_decimals.max(close.decimal_places()).clamp(0, 8);
    let close_f64 = close.inner() as f64 / DECIMAL_SCALE_F64;

    let (direction, delta_f64, diff_places) = if close.inner() > open.inner() {
        let diff = close.inner() - open.inner();
        let diff_price = market_participants_model::decimal::Price::from_inner(diff);
        (
            PriceDirection::Up,
            diff as f64 / DECIMAL_SCALE_F64,
            diff_price.decimal_places(),
        )
    } else if close.inner() < open.inner() {
        let diff = open.inner() - close.inner();
        let diff_price = market_participants_model::decimal::Price::from_inner(diff);
        (
            PriceDirection::Down,
            -(diff as f64 / DECIMAL_SCALE_F64),
            diff_price.decimal_places(),
        )
    } else {
        (PriceDirection::Flat, 0.0, 0)
    };

    let change_decimals = tick_decimals.max(diff_places).clamp(0, 8);
    let price = format_price(close_f64, price_decimals);
    let change = format_signed_delta(delta_f64, change_decimals);
    let change_percent = if open.is_zero() {
        SmolStr::new_static("--")
    } else {
        let open_f64 = open.inner() as f64 / DECIMAL_SCALE_F64;
        let pct = (delta_f64 / open_f64) * 100.0;
        format_percent(pct, 2, true)
    };

    let quote_unit = (!quote_code.is_empty()).then(|| quote_code.clone());
    let vol_unit = (!quantity_unit_label.is_empty()).then(|| quantity_unit_label.clone());

    let (volume, volume_unit) = match &ticker.traded_quantity {
        Some(qty) => (format_quantity_value(qty.value), vol_unit),
        None => (SmolStr::new_static("--"), None),
    };
    let (notional, notional_unit) = match &ticker.traded_notional {
        Some(amt) => (format_quantity_value(amt.value), quote_unit.clone()),
        None => (SmolStr::new_static("--"), None),
    };

    FormattedTickerMetrics {
        direction,
        price,
        price_unit: quote_unit.clone(),
        change,
        change_unit: quote_unit,
        change_percent,
        volume,
        volume_unit,
        notional,
        notional_unit,
    }
}

fn format_quantity_value(qty: market_participants_model::decimal::Quantity) -> SmolStr {
    let val = qty.inner() as f64 / DECIMAL_SCALE_F64;
    if val > 0.0 && val < 1.0 {
        format_price(val, qty.decimal_places().clamp(2, 6))
    } else {
        format_compact_volume(val)
    }
}
