use std::cmp::Ordering;

use ahash::AHashMap;
use data_core::{Decimal, LocalizedError as _, StreamCloseReason};
use i18n::t;
use market_model::{
    CapabilityId, CatalogSnapshot, InstrumentSelection, LONGBRIDGE_US, ListingInfo, ListingKey,
    MarketError, QuantityKind, Ticker, VenueId, VenueRoute,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui_kit::kit::format::{
    format_compact_volume, format_percent, format_price, format_signed_delta,
};
use widget::services::{LanguageState, WidgetHost};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarketTableKind {
    Continuous,
    UsSession,
}

pub fn market_table_kind(route: &VenueRoute) -> MarketTableKind {
    if route.venue == VenueId::Longbridge && route.scope.as_str() == LONGBRIDGE_US {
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
                t!(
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
    StreamClosed(StreamCloseReason),
    Market(MarketError),
}

impl RowError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::StreamClosed(reason) => lang
                .translate()
                .try_text(reason.i18n_key())
                .unwrap_or_else(|| lang.text("widget.watch_list.ticker_unavailable")),
            Self::Market(error) => format_market_error(error, lang),
        }
    }
}

fn format_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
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

#[derive(Clone, Debug, Default)]
pub struct WatchListWarm {
    pub snapshots: AHashMap<ListingKey, Ticker>,
    pub highlighted: Option<ListingKey>,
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
    pub key: ListingKey,
    pub route_loaded: bool,
    pub route_label: SmolStr,
    pub instrument_label: SmolStr,
    pub quote_code: SmolStr,
    pub quantity_unit_label: SmolStr,
    pub price_tick: Option<Decimal>,
    pub last_ticker: Option<Ticker>,
    pub last_monotonic_id: Option<i64>,
    pub error: Option<RowError>,
    pub stream_generation: u64,
    pub stream_running: bool,
}

impl EntryState {
    pub fn new(key: ListingKey, warm_ticker: Option<Ticker>, host: &WidgetHost) -> Self {
        let last_monotonic_id = warm_ticker.as_ref().and_then(|t| t.monotonic_id);
        let route_label = route_display_label(&key.route, &host.language);
        let instrument_label = host.format_instrument(&InstrumentSelection::new(key.clone()));
        Self {
            key,
            route_loaded: false,
            route_label,
            instrument_label,
            quote_code: SmolStr::new_static(""),
            quantity_unit_label: SmolStr::new_static(""),
            price_tick: None,
            last_ticker: warm_ticker,
            last_monotonic_id,
            error: None,
            stream_generation: 0,
            stream_running: false,
        }
    }

    pub fn apply_ticker(&mut self, ticker: Ticker) -> TickerApplyOutcome {
        if !accept_monotonic(&mut self.last_monotonic_id, ticker.monotonic_id) {
            return TickerApplyOutcome::IgnoredOutOfOrder;
        }
        let tick_direction =
            self.last_ticker
                .as_ref()
                .map(|prev| match ticker.last.cmp(&prev.last) {
                    Ordering::Greater => PriceDirection::Up,
                    Ordering::Less => PriceDirection::Down,
                    Ordering::Equal => PriceDirection::Flat,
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
    snapshot: Option<&CatalogSnapshot>,
    host: &WidgetHost,
) {
    entry.route_label = route_display_label(&entry.key.route, &host.language);
    let Some(snapshot) = snapshot else {
        entry.route_loaded = false;
        return;
    };
    let loaded = snapshot.is_route_loaded(&entry.key.route);
    entry.route_loaded = loaded;
    if !loaded {
        return;
    }

    if let Some(info) = snapshot.get(&entry.key) {
        entry.instrument_label = if !info.display_name.is_empty() {
            info.display_name.clone()
        } else if !info.native_symbol.is_empty() {
            info.native_symbol.clone()
        } else {
            host.format_instrument(&InstrumentSelection::new(entry.key.clone()))
        };
        entry.price_tick = (info.price_tick > Decimal::ZERO).then_some(info.price_tick);
        entry.quote_code = info.quote.clone();
        entry.quantity_unit_label = format_quantity_unit(info, &host.language);
    } else {
        entry.instrument_label =
            host.format_instrument(&InstrumentSelection::new(entry.key.clone()));
    }
}

pub fn has_any_loaded_ticker_route(snapshot: &CatalogSnapshot) -> bool {
    snapshot
        .scopes()
        .iter()
        .any(|scope| scope.capabilities.contains(CapabilityId::Tickers))
}

fn format_quantity_unit(info: &ListingInfo, lang: &LanguageState) -> SmolStr {
    match info.quantity_kind {
        QuantityKind::BaseUnits => info.base.clone(),
        QuantityKind::QuoteNotional => info.quote.clone(),
        QuantityKind::Contracts => lang.text("widget.watch_list.contracts"),
        QuantityKind::OutcomeShares => lang.text("widget.watch_list.outcome_tokens"),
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

pub fn unloaded_route_notice(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let market = venue_display_name(route.venue, lang);
    t!(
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

fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

pub fn format_ticker_metrics(
    ticker: &Ticker,
    price_tick: Option<Decimal>,
    quote_code: &SmolStr,
    quantity_unit_label: &SmolStr,
) -> FormattedTickerMetrics {
    let open = ticker.open;
    let last = ticker.last;
    let tick_decimals = price_tick
        .filter(|t| *t > Decimal::ZERO)
        .map_or(2, |t| t.normalize().scale() as usize);
    let price_decimals = tick_decimals
        .max(last.normalize().scale() as usize)
        .clamp(0, 8);
    let last_f64 = decimal_to_f64(last);

    let diff = last - open;
    let (direction, delta_f64, diff_places) = match last.cmp(&open) {
        Ordering::Greater => (
            PriceDirection::Up,
            decimal_to_f64(diff),
            diff.normalize().scale() as usize,
        ),
        Ordering::Less => (
            PriceDirection::Down,
            decimal_to_f64(diff),
            diff.normalize().scale() as usize,
        ),
        Ordering::Equal => (PriceDirection::Flat, 0.0, 0),
    };

    let change_decimals = tick_decimals.max(diff_places).clamp(0, 8);
    let price = format_price(last_f64, price_decimals);
    let change = format_signed_delta(delta_f64, change_decimals);
    let change_percent = if open.is_zero() {
        SmolStr::new_static("--")
    } else {
        let open_f64 = decimal_to_f64(open);
        let pct = (delta_f64 / open_f64) * 100.0;
        format_percent(pct, 2, true)
    };

    let quote_unit = (!quote_code.is_empty()).then(|| quote_code.clone());
    let vol_unit = (!quantity_unit_label.is_empty()).then(|| quantity_unit_label.clone());

    let (volume, volume_unit) = (format_quantity_value(ticker.volume), vol_unit);
    let (notional, notional_unit) = match ticker.quote_volume {
        Some(amt) => (format_quantity_value(amt), quote_unit.clone()),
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

fn format_quantity_value(qty: Decimal) -> SmolStr {
    let val = decimal_to_f64(qty);
    if val > 0.0 && val < 1.0 {
        format_price(val, (qty.normalize().scale() as usize).clamp(2, 6))
    } else {
        format_compact_volume(val)
    }
}
