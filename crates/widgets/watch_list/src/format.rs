use std::cmp::Ordering;

use data_core::{Decimal, UnixMillis};
use i18n::t;
use market_model::{
    InstrumentKind, LONGBRIDGE_US, ListingInfo, QuantityKind, Ticker, VenueId, VenueRoute,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::kit::{
    format::{format_compact_volume, format_percent, format_price, format_signed_delta},
    icon::IconName,
};
use widget::services::LanguageState;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PriceDirection {
    Up,
    Down,
    Flat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedSpanText {
    pub text: SmolStr,
    pub dim_start: Option<usize>,
}

impl FormattedSpanText {
    pub fn empty_placeholder() -> Self {
        Self {
            text: SmolStr::new_static("--"),
            dim_start: None,
        }
    }

    pub fn numeric_with_trailing_zero_dim(text: SmolStr) -> Self {
        let dim_start = find_trailing_zero_start(text.as_str());
        Self { text, dim_start }
    }

    pub fn value_with_unit(value: SmolStr, unit: Option<&str>) -> Self {
        match unit.filter(|u| !u.is_empty()) {
            Some(u) if value != "--" => {
                let dim_start = value.len();
                Self {
                    text: format_smolstr!("{value} {u}"),
                    dim_start: Some(dim_start),
                }
            }
            _ => Self {
                text: value,
                dim_start: None,
            },
        }
    }
}

fn find_trailing_zero_start(text: &str) -> Option<usize> {
    let dot = text.find('.')?;
    let frac = &text[dot + 1..];
    let trimmed = frac.trim_end_matches('0').len();
    (trimmed < frac.len()).then_some(dot + 1 + trimmed)
}

#[derive(Clone, Debug)]
pub struct FormattedTickerMetrics {
    pub direction: PriceDirection,
    pub price: FormattedSpanText,
    pub change: FormattedSpanText,
    pub change_percent: SmolStr,
    pub volume: FormattedSpanText,
    pub notional: FormattedSpanText,
    pub price_decimals: usize,
    pub last_f64: f64,
    pub change_f64: f64,
    pub change_pct_f64: Option<f64>,
    pub volume_f64: f64,
    pub notional_f64: Option<f64>,
    pub range_ratio: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct HoverTickerDetails {
    pub open_text: SmolStr,
    pub high_low_text: SmolStr,
    pub amplitude_text: SmolStr,
    pub mark_index_text: SmolStr,
}

pub fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

pub fn tick_decimals_from_opt(price_tick: Option<Decimal>) -> usize {
    price_tick
        .filter(|t| *t > Decimal::ZERO)
        .map_or(2, |t| t.normalize().scale() as usize)
}

fn effective_scale(value: Decimal, min_decimals: usize) -> usize {
    let raw = value.scale() as usize;
    if raw <= min_decimals {
        min_decimals
    } else {
        min_decimals.max(value.normalize().scale() as usize)
    }
}

pub fn format_ticker_metrics(
    ticker: &Ticker,
    price_tick: Option<Decimal>,
    quote_code: &str,
    quantity_unit_label: &str,
) -> FormattedTickerMetrics {
    format_ticker_metrics_with_decimals(
        ticker,
        tick_decimals_from_opt(price_tick),
        quote_code,
        quantity_unit_label,
    )
}

pub fn format_ticker_metrics_with_decimals(
    ticker: &Ticker,
    tick_decimals: usize,
    quote_code: &str,
    quantity_unit_label: &str,
) -> FormattedTickerMetrics {
    let open = ticker.open;
    let last = ticker.last;
    let price_decimals = effective_scale(last, tick_decimals).clamp(0, 8);
    let last_f64 = decimal_to_f64(last);
    let open_f64 = decimal_to_f64(open);

    let diff = last - open;
    let (direction, delta_f64, change_decimals) = match last.cmp(&open) {
        Ordering::Greater => (
            PriceDirection::Up,
            decimal_to_f64(diff),
            effective_scale(diff, tick_decimals).clamp(0, 8),
        ),
        Ordering::Less => (
            PriceDirection::Down,
            decimal_to_f64(diff),
            effective_scale(diff, tick_decimals).clamp(0, 8),
        ),
        Ordering::Equal => (PriceDirection::Flat, 0.0, tick_decimals.clamp(0, 8)),
    };

    let price =
        FormattedSpanText::numeric_with_trailing_zero_dim(format_price(last_f64, price_decimals));
    let change = FormattedSpanText::numeric_with_trailing_zero_dim(format_signed_delta(
        delta_f64,
        change_decimals,
    ));
    let (change_percent, change_pct_f64) = if open.is_zero() {
        (SmolStr::new_static("--"), None)
    } else {
        let pct = (delta_f64 / open_f64) * 100.0;
        (format_percent(pct, 2, true), Some(pct))
    };

    let volume_f64 = decimal_to_f64(ticker.volume);
    let volume = FormattedSpanText::value_with_unit(
        format_quantity_value(ticker.volume),
        Some(quantity_unit_label),
    );
    let (notional, notional_f64) = match ticker.quote_volume {
        Some(amt) => (
            FormattedSpanText::value_with_unit(format_quantity_value(amt), Some(quote_code)),
            Some(decimal_to_f64(amt)),
        ),
        None => (FormattedSpanText::empty_placeholder(), None),
    };

    let range_ratio = match (ticker.high, ticker.low) {
        (Some(high), Some(low)) if high >= low => {
            let hi = decimal_to_f64(high);
            let lo = decimal_to_f64(low);
            let span = hi - lo;
            if span > 1e-12 {
                Some(((last_f64 - lo) / span).clamp(0.0, 1.0) as f32)
            } else {
                Some(0.5)
            }
        }
        _ => None,
    };

    FormattedTickerMetrics {
        direction,
        price,
        change,
        change_percent,
        volume,
        notional,
        price_decimals,
        last_f64,
        change_f64: delta_f64,
        change_pct_f64,
        volume_f64,
        notional_f64,
        range_ratio,
    }
}

pub fn format_hover_ticker_details(ticker: &Ticker, price_decimals: usize) -> HoverTickerDetails {
    let open_f64 = decimal_to_f64(ticker.open);
    let open_text = if ticker.open.is_zero() {
        SmolStr::new_static("--")
    } else {
        format_price(open_f64, price_decimals)
    };
    let high_low_text = match (ticker.high, ticker.low) {
        (None, None) => SmolStr::new_static("--"),
        (hi, lo) => {
            let h = hi
                .map(|v| format_price(decimal_to_f64(v), price_decimals))
                .unwrap_or_else(|| SmolStr::new_static("--"));
            let l = lo
                .map(|v| format_price(decimal_to_f64(v), price_decimals))
                .unwrap_or_else(|| SmolStr::new_static("--"));
            format_smolstr!("{h} / {l}")
        }
    };
    let amplitude_text = match (ticker.high, ticker.low) {
        (Some(high), Some(low)) if high >= low => {
            let hi = decimal_to_f64(high);
            let lo = decimal_to_f64(low);
            let span = hi - lo;
            if lo > 1e-12 {
                format_percent((span / lo) * 100.0, 2, false)
            } else if open_f64 > 1e-12 {
                format_percent((span / open_f64) * 100.0, 2, false)
            } else {
                SmolStr::new_static("--")
            }
        }
        _ => SmolStr::new_static("--"),
    };
    let mark_index_text = match (ticker.mark_price, ticker.index_price) {
        (None, None) => SmolStr::new_static("--"),
        (mp, ip) => {
            let m = mp
                .map(|v| format_price(decimal_to_f64(v), price_decimals))
                .unwrap_or_else(|| SmolStr::new_static("--"));
            let i = ip
                .map(|v| format_price(decimal_to_f64(v), price_decimals))
                .unwrap_or_else(|| SmolStr::new_static("--"));
            format_smolstr!("{m} / {i}")
        }
    };
    HoverTickerDetails {
        open_text,
        high_low_text,
        amplitude_text,
        mark_index_text,
    }
}

pub fn format_quantity_value(qty: Decimal) -> SmolStr {
    let val = decimal_to_f64(qty);
    if val > 0.0 && val < 1.0 {
        format_price(val, (qty.normalize().scale() as usize).clamp(2, 6))
    } else {
        format_compact_volume(val)
    }
}

pub fn format_quantity_unit(info: &ListingInfo, lang: &LanguageState) -> SmolStr {
    match info.quantity_kind {
        QuantityKind::BaseUnits => info.base.clone(),
        QuantityKind::QuoteNotional => info.quote.clone(),
        QuantityKind::Contracts => lang.text("widget.watch_list.contracts"),
        QuantityKind::OutcomeShares => lang.text("widget.watch_list.outcome_tokens"),
    }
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

pub fn compact_kind_badge(route: &VenueRoute, kind: Option<InstrumentKind>) -> &'static str {
    if route.venue == VenueId::Longbridge && route.scope.as_str() == LONGBRIDGE_US {
        return "US";
    }
    match kind {
        Some(InstrumentKind::Perpetual) => "PERP",
        Some(InstrumentKind::Spot) => "SPOT",
        Some(InstrumentKind::Outcome) => "OUT",
        None => match route.scope.as_str() {
            "usd-m-perp" | "core-perp" | "swap" => "PERP",
            "us" => "US",
            _ => "SPOT",
        },
    }
}

pub fn unloaded_route_notice(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let market = venue_display_name(route.venue, lang);
    t!(
        lang.translate(),
        "window.market_participants.unloaded",
        market = market
    )
}

pub fn format_updated_time(ts: UnixMillis, tz: UtcOffset) -> SmolStr {
    let raw_ms = ts.as_i64();
    if raw_ms <= 0 {
        return SmolStr::new_static("--");
    }
    let Some(local_ms) = raw_ms.checked_add(i64::from(tz.whole_seconds()) * 1_000) else {
        return SmolStr::new_static("--");
    };
    let day_ms = local_ms.rem_euclid(86_400_000) as u32;
    let total_sec = day_ms / 1_000;
    let h = (total_sec / 3_600) as u8;
    let m = ((total_sec / 60) % 60) as u8;
    let s = (total_sec % 60) as u8;
    let buf = [
        b'0' + (h / 10),
        b'0' + (h % 10),
        b':',
        b'0' + (m / 10),
        b'0' + (m % 10),
        b':',
        b'0' + (s / 10),
        b'0' + (s % 10),
    ];
    SmolStr::new(std::str::from_utf8(&buf).expect("ascii hh:mm:ss"))
}
