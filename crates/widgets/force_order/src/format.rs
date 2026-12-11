use data_core::{Decimal, UnixMillis, format_decimal_places};
use market_model::{CapabilityId, ForceOrder, VenueId, VenueRoute, venues_supporting};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};
use ui_kit::kit::icon::IconName;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

use crate::model::{ForceOrderError, ForceOrderPrecision};

fn format_with_tick(value: Decimal, tick: Decimal) -> SmolStr {
    if tick <= Decimal::ZERO {
        return format_smolstr!("{value}");
    }
    let places = tick.normalize().scale();
    let rounded = value
        .checked_div(tick)
        .and_then(|ratio| ratio.round().checked_mul(tick))
        .unwrap_or(value);
    format_decimal_places(rounded, places)
}

pub fn format_force_order_price(
    order: &ForceOrder,
    precision: Option<ForceOrderPrecision>,
) -> SmolStr {
    match precision {
        Some(precision) => format_with_tick(order.price, precision.price_tick),
        None => format_smolstr!("{}", order.price),
    }
}

pub fn format_force_order_amount(
    order: &ForceOrder,
    precision: Option<ForceOrderPrecision>,
) -> SmolStr {
    match precision {
        Some(precision) => format_with_tick(order.quantity, precision.qty_step),
        None => format_smolstr!("{}", order.quantity),
    }
}

pub fn format_force_order_time(timestamp: UnixMillis, offset: UtcOffset) -> SmolStr {
    let nanos = i128::from(timestamp.as_i64()) * 1_000_000;
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(nanos) else {
        return SmolStr::new_static("--:--:--.---");
    };
    let Some(local) = utc.checked_to_offset(offset) else {
        return SmolStr::new_static("--:--:--.---");
    };
    format_smolstr!(
        "{:02}:{:02}:{:02}.{:03}",
        local.hour(),
        local.minute(),
        local.second(),
        local.millisecond(),
    )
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
        .format("widget.force_order.table", &[("markets", &markets)])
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
    failures: &[(VenueRoute, ForceOrderError)],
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
