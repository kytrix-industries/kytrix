use data_core::{UnixMillis, format_decimal_places};
use market_model::{
    CapabilityId, ListingInfo, MarketTrade, QuantityKind, VenueId, venues_supporting,
};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};
use ui::kit::icon::IconName;
use widget::prelude::{LanguageState, LocalizedText, NoticeSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListingPrecision {
    pub price_decimals: u32,
    pub qty_decimals: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuantityUnitDisplay {
    Asset(SmolStr),
    Contracts,
    OutcomeTokens,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingDisplayMetadata {
    pub precision: ListingPrecision,
    pub quote_label: Option<SmolStr>,
    pub quantity_unit: QuantityUnitDisplay,
}

impl ListingDisplayMetadata {
    pub fn from_listing(info: &ListingInfo) -> Self {
        let precision = ListingPrecision {
            price_decimals: info.price_decimals(),
            qty_decimals: info.qty_decimals(),
        };
        let quote_label = (!info.quote.is_empty()).then(|| info.quote.clone());
        let quantity_unit = match info.quantity_kind {
            QuantityKind::BaseUnits => {
                if !info.base.is_empty() {
                    QuantityUnitDisplay::Asset(info.base.clone())
                } else {
                    QuantityUnitDisplay::Unknown
                }
            }
            QuantityKind::QuoteNotional => {
                if !info.quote.is_empty() {
                    QuantityUnitDisplay::Asset(info.quote.clone())
                } else {
                    QuantityUnitDisplay::Unknown
                }
            }
            QuantityKind::Contracts => QuantityUnitDisplay::Contracts,
            QuantityKind::OutcomeShares => QuantityUnitDisplay::OutcomeTokens,
        };
        Self {
            precision,
            quote_label,
            quantity_unit,
        }
    }
}

pub fn format_trade_price(trade: &MarketTrade, precision: Option<ListingPrecision>) -> SmolStr {
    match precision {
        Some(precision) => format_decimal_places(trade.price, precision.price_decimals),
        None => format_smolstr!("{}", trade.price.normalize()),
    }
}

pub fn format_trade_amount(trade: &MarketTrade, precision: Option<ListingPrecision>) -> SmolStr {
    match precision {
        Some(precision) => format_decimal_places(trade.quantity, precision.qty_decimals),
        None => format_smolstr!("{}", trade.quantity.normalize()),
    }
}

pub fn format_trade_time(timestamp: UnixMillis, offset: UtcOffset) -> SmolStr {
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

pub fn price_column_label(
    metadata: Option<&ListingDisplayMetadata>,
    lang: &LanguageState,
) -> SmolStr {
    match metadata.and_then(|meta| meta.quote_label.as_ref()) {
        Some(unit) => lang
            .translate()
            .format("widget.market_trade.price_with_unit", &[("unit", unit)]),
        None => lang.text("common.price"),
    }
}

pub fn amount_column_label(
    metadata: Option<&ListingDisplayMetadata>,
    lang: &LanguageState,
) -> SmolStr {
    let unit = metadata.and_then(|meta| match &meta.quantity_unit {
        QuantityUnitDisplay::Asset(code) => Some(code.clone()),
        QuantityUnitDisplay::Contracts => Some(lang.text("widget.market_trade.contracts")),
        QuantityUnitDisplay::OutcomeTokens => Some(lang.text("widget.market_trade.outcome_tokens")),
        QuantityUnitDisplay::Unknown => None,
    });
    match unit {
        Some(unit) => lang
            .translate()
            .format("widget.market_trade.amount_with_unit", &[("unit", &unit)]),
        None => lang.text("common.amount"),
    }
}

pub fn time_column_label(lang: &LanguageState) -> SmolStr {
    lang.text("common.time")
}

pub fn select_instrument_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.market_trade.select_instrument_prompt");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean))
        .with_icon(Some(IconName::Activity))
        .with_action(LocalizedText::key("widget.market_trade.select_instrument"))
}

pub fn market_unloaded_notice(lang: &LanguageState) -> NoticeSpec {
    let venues = venues_supporting(CapabilityId::MarketTrade);
    let markets = format_venue_list(&venues, lang);
    let markets_btn = lang.text("window.market_participants.title");
    let raw = lang
        .translate()
        .format("common.market_not_loaded", &[("markets", &markets)]);
    let stripped = strip_paragraph_markup(raw.as_str()).replace(
        "<kbd>![](file://icons/phosphoricons/bank.svg)</kbd>",
        markets_btn.as_str(),
    );
    let mut lines = stripped.lines().map(str::trim).filter(|l| !l.is_empty());
    let title = lines
        .next()
        .map(SmolStr::new)
        .unwrap_or_else(|| SmolStr::new(stripped.as_str()));
    let rest: Vec<&str> = lines.collect();
    let mut notice = NoticeSpec::new(LocalizedText::literal(title)).with_icon(Some(IconName::Info));
    if !rest.is_empty() {
        notice = notice.with_description(LocalizedText::literal(rest.join(" ")));
    }
    notice
}

pub fn empty_trades_notice() -> NoticeSpec {
    NoticeSpec::new(LocalizedText::key("common.no_data")).with_icon(Some(IconName::Activity))
}

fn format_venue_list(venues: &[VenueId], lang: &LanguageState) -> SmolStr {
    let mut out = String::new();
    for (idx, venue) in venues.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(lang.text(venue.display_name_key()).as_str());
    }
    SmolStr::new(out)
}

fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}
