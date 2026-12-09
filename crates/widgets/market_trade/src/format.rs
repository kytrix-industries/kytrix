use market_participants_connector::{
    catalog::{display::catalog::DisplaySnapshot, resolved::ResolvedListing},
    venue::definition::venues_supporting,
};
use market_participants_model::{
    decimal::UnixMillis,
    identifier::VenueId,
    listing::rules::ListingPrecision,
    market::{book::ListingTrade, units::QuantityUnit},
    routing::CapabilityId,
};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};
use ui_kit::kit::IconName;
use widget::prelude::{LanguageState, LocalizedText, NoticeSpec};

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
    pub fn resolve(resolved: &ResolvedListing, display: &DisplaySnapshot) -> Self {
        let precision = ListingPrecision::of(&resolved.rules);
        let resolver = display.resolver();
        let quote_label = resolver
            .asset_code(&resolved.rules.common.price.quote_asset)
            .ok()
            .map(|code| SmolStr::new(code.as_str()));
        let quantity_unit = match &resolved.rules.common.quantity.unit {
            QuantityUnit::AssetUnits { asset } | QuantityUnit::Notional { asset } => resolver
                .asset_code(asset)
                .ok()
                .map(|code| QuantityUnitDisplay::Asset(SmolStr::new(code.as_str())))
                .unwrap_or(QuantityUnitDisplay::Unknown),
            QuantityUnit::Contracts => QuantityUnitDisplay::Contracts,
            QuantityUnit::OutcomeTokens { .. } => QuantityUnitDisplay::OutcomeTokens,
        };
        Self {
            precision,
            quote_label,
            quantity_unit,
        }
    }
}

pub fn format_trade_price(trade: &ListingTrade, precision: Option<ListingPrecision>) -> SmolStr {
    match precision {
        Some(precision) => trade
            .price
            .value
            .format_and_round_tick(precision.price_tick),
        None => format_smolstr!("{}", trade.price.value),
    }
}

pub fn format_trade_amount(trade: &ListingTrade, precision: Option<ListingPrecision>) -> SmolStr {
    match precision {
        Some(precision) => trade
            .quantity
            .value
            .format_and_round_tick(precision.quantity_tick),
        None => format_smolstr!("{}", trade.quantity.value),
    }
}

pub fn format_trade_time(timestamp: UnixMillis, offset: UtcOffset) -> SmolStr {
    let nanos = i128::from(timestamp) * 1_000_000;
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
            .translate_with("widget.market_trade.price_with_unit", &[("unit", unit)]),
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
            .translate_with("widget.market_trade.amount_with_unit", &[("unit", &unit)]),
        None => lang.text("common.amount"),
    }
}

pub fn time_column_label(lang: &LanguageState) -> SmolStr {
    lang.text("common.time")
}

pub fn select_instrument_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.market_trade.select_instrument_prompt");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Activity))
}

pub fn market_unloaded_notice(lang: &LanguageState) -> NoticeSpec {
    let venues = venues_supporting(CapabilityId::MarketTrade);
    let markets = format_venue_list(&venues, lang);
    let markets_btn = lang.text("window.market_participants.title");
    let raw = lang
        .translate()
        .translate_with("common.market_not_loaded", &[("markets", &markets)]);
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
        let key = format_smolstr!("venue.{}", venue.as_str());
        out.push_str(lang.text(key.as_str()).as_str());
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
