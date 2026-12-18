use std::cmp::Ordering;

use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::t;
use market_model::{
    instrument::{ListingInfo, QuantityKind},
    market::Ticker,
    venue::{LONGBRIDGE_US, VenueId, VenueRoute},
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
}

pub fn format_value_with_unit(value: &str, unit: &str) -> SmolStr {
    if value == "--" || unit.is_empty() {
        SmolStr::new(value)
    } else {
        format_smolstr!("{value} {unit}")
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
    pub volume: SmolStr,
    pub notional: SmolStr,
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
    pub high_text: SmolStr,
    pub low_text: SmolStr,
    pub amplitude_text: SmolStr,
    pub mark_price_text: SmolStr,
    pub index_price_text: SmolStr,
}

const POW10_F64: [f64; 13] = [
    1.0,
    10.0,
    100.0,
    1_000.0,
    10_000.0,
    100_000.0,
    1_000_000.0,
    10_000_000.0,
    100_000_000.0,
    1_000_000_000.0,
    10_000_000_000.0,
    100_000_000_000.0,
    1_000_000_000_000.0,
];

#[inline]
pub fn decimal_to_f64(value: Decimal) -> f64 {
    let mantissa = value.mantissa();
    let scale = value.scale() as usize;
    if mantissa.unsigned_abs() <= 9_007_199_254_740_991 && scale < POW10_F64.len() {
        (mantissa as f64) / POW10_F64[scale]
    } else {
        f64::try_from(value).unwrap_or(0.0)
    }
}

#[inline]
fn trimmed_scale_at_least(value: Decimal, min_scale: usize) -> usize {
    let mut s = value.scale() as usize;
    if s <= min_scale {
        return min_scale;
    }
    let abs = value.mantissa().unsigned_abs();
    if abs == 0 {
        return min_scale;
    }
    if abs <= u64::MAX as u128 {
        let mut m = abs as u64;
        while s > min_scale && m % 10 == 0 {
            m /= 10;
            s -= 1;
        }
    } else {
        let mut m = abs;
        while s > min_scale && m % 10 == 0 {
            m /= 10;
            s -= 1;
        }
    }
    s
}

pub fn tick_decimals_from_opt(price_tick: Option<Decimal>) -> usize {
    price_tick
        .filter(|t| *t > Decimal::ZERO)
        .map_or(2, |t| trimmed_scale_at_least(t, 0))
}

#[inline]
fn effective_scale(value: Decimal, min_decimals: usize) -> usize {
    trimmed_scale_at_least(value, min_decimals)
}

pub fn format_ticker_metrics(
    ticker: &Ticker,
    price_tick: Option<Decimal>,
) -> FormattedTickerMetrics {
    format_ticker_metrics_with_decimals(ticker, tick_decimals_from_opt(price_tick))
}

pub fn format_ticker_metrics_with_decimals(
    ticker: &Ticker,
    tick_decimals: usize,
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
    let volume = format_quantity_value_with_f64(ticker.volume, volume_f64);
    let (notional, notional_f64) = match ticker.quote_volume {
        Some(amt) => {
            let amt_f64 = decimal_to_f64(amt);
            (format_quantity_value_with_f64(amt, amt_f64), Some(amt_f64))
        }
        None => (SmolStr::new_static("--"), None),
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
    let high_text = ticker
        .high
        .map(|v| format_price(decimal_to_f64(v), price_decimals))
        .unwrap_or_else(|| SmolStr::new_static("--"));
    let low_text = ticker
        .low
        .map(|v| format_price(decimal_to_f64(v), price_decimals))
        .unwrap_or_else(|| SmolStr::new_static("--"));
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
    let mark_price_text = ticker
        .mark_price
        .map(|v| format_price(decimal_to_f64(v), price_decimals))
        .unwrap_or_else(|| SmolStr::new_static("--"));
    let index_price_text = ticker
        .index_price
        .map(|v| format_price(decimal_to_f64(v), price_decimals))
        .unwrap_or_else(|| SmolStr::new_static("--"));
    HoverTickerDetails {
        open_text,
        high_text,
        low_text,
        amplitude_text,
        mark_price_text,
        index_price_text,
    }
}

#[inline]
fn format_quantity_value_with_f64(qty: Decimal, val: f64) -> SmolStr {
    if val > 0.0 && val < 1.0 {
        format_price(val, trimmed_scale_at_least(qty, 2).min(6))
    } else {
        format_compact_volume(val)
    }
}

pub fn format_quantity_value(qty: Decimal) -> SmolStr {
    format_quantity_value_with_f64(qty, decimal_to_f64(qty))
}

pub fn format_quantity_unit(info: &ListingInfo, lang: &LanguageState) -> SmolStr {
    match info.quantity_kind {
        QuantityKind::BaseUnits => SmolStr::new(info.base()),
        QuantityKind::QuoteNotional => SmolStr::new(info.quote()),
        QuantityKind::Contracts => lang.text("widget.watchlist.contracts"),
        QuantityKind::OutcomeShares => lang.text("widget.watchlist.outcome_tokens"),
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
