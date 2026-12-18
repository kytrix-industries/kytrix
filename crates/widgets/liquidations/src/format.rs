use data_core::{
    decimal::{Decimal, format_decimal_places},
    time::UnixMillis,
};
use market_model::venue::{CapabilityId, VenueId, VenueRoute, venues_supporting};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::kit::{
    format::{format_compact_volume, format_percent, format_price},
    icon::IconName,
};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

use crate::stream::LiquidationsError;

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

pub fn joined_supported_venues(lang: &LanguageState) -> SmolStr {
    let venues = venues_supporting(CapabilityId::ForceOrder);
    let mut out = String::with_capacity(venues.len() * 12);
    for (idx, venue) in venues.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(venue_display_name(*venue, lang).as_str());
    }
    SmolStr::new(out)
}

pub fn grid_a11y_label(lang: &LanguageState) -> SmolStr {
    let markets = joined_supported_venues(lang);
    lang.translate()
        .format("widget.liquidations.table", &[("markets", &markets)])
}

pub fn market_unloaded_notice(lang: &LanguageState) -> NoticeSpec {
    let markets = joined_supported_venues(lang);
    let markets_btn = lang.text("window.market_participants.title");
    let raw = lang
        .translate()
        .format("common.market_not_loaded", &[("markets", &markets)]);
    let unwrapped = strip_paragraph_markup(raw.as_str());
    let cleaned = replace_kbd_markup(unwrapped.as_str(), markets_btn.as_str());
    let mut lines = cleaned.lines().map(str::trim).filter(|l| !l.is_empty());
    let title = lines
        .next()
        .map(SmolStr::new)
        .unwrap_or_else(|| SmolStr::new(cleaned.as_str()));
    let rest: Vec<&str> = lines.collect();
    let mut notice = NoticeSpec::new(LocalizedText::literal(title)).with_icon(Some(IconName::Info));
    if !rest.is_empty() {
        notice = notice.with_description(LocalizedText::literal(rest.join(" ")));
    }
    notice
}

pub fn format_route_failures(
    failures: &[(VenueRoute, LiquidationsError)],
    lang: &LanguageState,
) -> FailureSpec {
    if let [(route, error)] = failures {
        let route_label = route_display_label(route, lang);
        let msg = format_smolstr!("{route_label}: {}", error.localized_message(lang));
        return FailureSpec::new(
            SmolStr::new_static(error.code()),
            LocalizedText::literal(msg),
        );
    }
    let mut joined = String::with_capacity(failures.len() * 48);
    for (idx, (route, error)) in failures.iter().enumerate() {
        if idx > 0 {
            joined.push_str(" · ");
        }
        let route_label = route_display_label(route, lang);
        joined.push_str(route_label.as_str());
        joined.push_str(": ");
        joined.push_str(error.localized_message(lang).as_str());
    }
    FailureSpec::new(
        SmolStr::new_static("multi_route_error"),
        LocalizedText::literal(SmolStr::new(joined)),
    )
}

pub fn format_order_price(price: Decimal, decimals: Option<u32>) -> SmolStr {
    match decimals {
        Some(places) => format_decimal_places(price, places.min(8)),
        None => format_decimal_places(price, price.normalize().scale().clamp(2, 8)),
    }
}

pub fn format_order_base_qty(qty: Decimal, decimals: Option<u32>) -> SmolStr {
    let val = qty.to_f64().unwrap_or(0.0);
    if val >= 10_000.0 {
        return format_compact_volume(val);
    }
    let places = match decimals {
        Some(p) => p.min(6),
        None => qty.normalize().scale().clamp(0, 6),
    };
    format_decimal_places(qty, places)
}

pub fn format_raw_contracts(qty: Decimal) -> SmolStr {
    let places = qty.normalize().scale().min(6);
    format_decimal_places(qty, places)
}

pub fn format_usd_notional_compact(value_f64: f64) -> SmolStr {
    if !value_f64.is_finite() || value_f64 <= 0.0 {
        return SmolStr::new_static("$0");
    }
    if value_f64 < 100.0 {
        let num = format_price(value_f64, 2);
        return prefix_dollar(&num);
    }
    if value_f64 < 1_000.0 {
        let num = format_price(value_f64, 0);
        return prefix_dollar(&num);
    }
    let compact = format_compact_volume(value_f64);
    prefix_dollar(&compact)
}

pub fn format_usd_notional_exact(value: Decimal) -> SmolStr {
    let f = value.to_f64().unwrap_or(0.0);
    if !f.is_finite() || f < 0.0 {
        return SmolStr::new_static("$0.00");
    }
    let num = format_price(f, 2);
    prefix_dollar(&num)
}

pub fn format_ratio_percent(ratio: f32) -> SmolStr {
    let pct = (f64::from(ratio.clamp(0.0, 1.0)) * 100.0).clamp(0.0, 100.0);
    format_percent(pct, 1, false)
}

pub fn format_time_sec(ts: UnixMillis, tz: UtcOffset) -> SmolStr {
    let Some(local_ms) = ts
        .as_i64()
        .checked_add(i64::from(tz.whole_seconds()) * 1_000)
    else {
        return SmolStr::new_static("--:--:--");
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

pub fn format_time_ms(ts: UnixMillis, tz: UtcOffset) -> SmolStr {
    let Some(local_ms) = ts
        .as_i64()
        .checked_add(i64::from(tz.whole_seconds()) * 1_000)
    else {
        return SmolStr::new_static("--:--:--.---");
    };
    let day_ms = local_ms.rem_euclid(86_400_000) as u32;
    let ms = day_ms % 1_000;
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
        b'.',
        b'0' + ((ms / 100) as u8),
        b'0' + (((ms / 10) % 10) as u8),
        b'0' + ((ms % 10) as u8),
    ];
    SmolStr::new(std::str::from_utf8(&buf).expect("ascii hh:mm:ss.mmm"))
}

pub fn find_trailing_zero_start(text: &str) -> Option<usize> {
    let dot = text.find('.')?;
    let frac = &text[dot + 1..];
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = frac.trim_end_matches('0').len();
    (trimmed < frac.len()).then_some(dot + 1 + trimmed)
}

fn prefix_dollar(num: &str) -> SmolStr {
    let mut buf = [0u8; 40];
    if num.len() < buf.len() {
        buf[0] = b'$';
        buf[1..1 + num.len()].copy_from_slice(num.as_bytes());
        return SmolStr::new(std::str::from_utf8(&buf[..1 + num.len()]).expect("ascii usd"));
    }
    format_smolstr!("${num}")
}

fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}

fn replace_kbd_markup(text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<kbd>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 5..];
        if let Some(end) = after.find("</kbd>") {
            out.push_str(replacement);
            rest = &after[end + 6..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}
