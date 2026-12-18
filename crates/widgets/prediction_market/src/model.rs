use std::{collections::BTreeMap, sync::Arc};

use data_core::{decimal::Decimal, error::LocalizedError as _, time::UnixMillis};
use market_model::{
    error::MarketError,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionMarketRef, PredictionOrderBook, PredictionPricePoint,
        PredictionRange, PredictionSeries,
    },
    venue::VenueId,
};
use smol_str::SmolStr;
use thiserror::Error;
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

pub const MAX_SERIES: usize = 12;
pub const MAX_POINTS: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredictionMarketGroup {
    pub key: SmolStr,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PredictionMarketSeries {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
    pub color_index: usize,
    pub points: Arc<[PredictionPricePoint]>,
    pub latest: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredictionMarketChoice {
    pub market: PredictionMarketRef,
    pub label: SmolStr,
    pub group: PredictionMarketGroup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredictionOrderBookTarget {
    pub event: PredictionEventRef,
    pub legs: Vec<PredictionLegRef>,
    pub leg: PredictionLegRef,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PredictionMarketSnapshot {
    pub revision: u64,
    pub range: PredictionRange,
    pub event: PredictionEventRef,
    pub title: SmolStr,
    pub market: PredictionMarketRef,
    pub legs: Arc<[PredictionLeg]>,
    pub default_leg: Option<PredictionLegRef>,
    pub markets: Arc<[PredictionMarketChoice]>,
    pub series: Arc<[PredictionMarketSeries]>,
    pub omitted: usize,
}

impl PredictionMarketSnapshot {
    pub fn from_loaded(
        revision: u64,
        range: PredictionRange,
        event: PredictionEventDetail,
        market: PredictionMarket,
        series: Vec<PredictionSeries>,
    ) -> Self {
        let selected = market.market.clone();
        let legs: Arc<[PredictionLeg]> = market.legs.clone().into();
        let default_leg = market.default_leg.clone();
        let labels: BTreeMap<PredictionLegRef, SmolStr> = market
            .legs
            .iter()
            .map(|leg| (leg.leg.clone(), leg.label.clone()))
            .collect();
        let has_open = event.markets.iter().any(|candidate| candidate.open);
        let markets: Arc<[PredictionMarketChoice]> = event
            .markets
            .iter()
            .filter(|candidate| !has_open || candidate.open || candidate.market == selected)
            .map(|candidate| PredictionMarketChoice {
                market: candidate.market.clone(),
                label: candidate.label.clone(),
                group: PredictionMarketGroup {
                    key: candidate.group_key.clone(),
                    label: candidate.group_label.clone(),
                },
            })
            .collect();

        let mut lines: Vec<PredictionMarketSeries> = series
            .into_iter()
            .map(|mut item| {
                let label = labels
                    .get(&item.leg)
                    .cloned()
                    .unwrap_or_else(|| SmolStr::new_static("Option"));
                if item.points.len() > MAX_POINTS {
                    let drop_count = item.points.len() - MAX_POINTS;
                    item.points.drain(..drop_count);
                }
                let latest = item.points.last().map(|pt| pt.probability);
                PredictionMarketSeries {
                    leg: item.leg,
                    label,
                    color_index: 0,
                    points: item.points.into(),
                    latest,
                }
            })
            .collect();

        let omitted = lines.len().saturating_sub(MAX_SERIES);
        lines.truncate(MAX_SERIES);
        for (idx, line) in lines.iter_mut().enumerate() {
            line.color_index = idx;
        }

        Self {
            revision,
            range,
            event: event.event,
            title: event.title,
            market: selected,
            legs,
            default_leg,
            markets,
            series: lines.into(),
            omitted,
        }
    }

    pub fn with_live(mut self, updates: Vec<PredictionSeries>, revision: u64) -> Self {
        let mut by_leg: BTreeMap<PredictionLegRef, PredictionPricePoint> = updates
            .into_iter()
            .filter_map(|item| {
                item.points
                    .into_iter()
                    .next_back()
                    .map(|point| (item.leg, point))
            })
            .collect();

        let next_series: Vec<PredictionMarketSeries> = self
            .series
            .iter()
            .cloned()
            .map(|mut line| {
                let Some(point) = by_leg.remove(&line.leg) else {
                    return line;
                };
                if line
                    .points
                    .last()
                    .is_some_and(|last| point.timestamp < last.timestamp)
                {
                    return line;
                }
                let mut points = line.points.to_vec();
                if points
                    .last()
                    .is_some_and(|last| last.timestamp == point.timestamp)
                {
                    if let Some(last) = points.last_mut() {
                        *last = point;
                    }
                } else {
                    points.push(point);
                    if points.len() > MAX_POINTS {
                        let drop_count = points.len() - MAX_POINTS;
                        points.drain(..drop_count);
                    }
                }
                line.latest = points.last().map(|pt| pt.probability);
                line.points = points.into();
                line
            })
            .collect();

        self.revision = revision;
        self.series = next_series.into();
        self
    }

    pub fn has_points(&self) -> bool {
        self.series.iter().any(|line| !line.points.is_empty())
    }

    pub fn latest_timestamp(&self) -> Option<UnixMillis> {
        self.series
            .iter()
            .flat_map(|line| line.points.iter())
            .map(|pt| pt.timestamp)
            .max()
    }

    pub fn book_target(&self) -> Option<PredictionOrderBookTarget> {
        if self.legs.is_empty() {
            return None;
        }
        let has_leg = |leg: &PredictionLegRef| self.legs.iter().any(|item| &item.leg == leg);
        let leg = self
            .default_leg
            .clone()
            .filter(has_leg)
            .or_else(|| self.series.iter().map(|s| s.leg.clone()).find(has_leg))
            .or_else(|| self.legs.first().map(|item| item.leg.clone()))?;
        Some(PredictionOrderBookTarget {
            event: self.event.clone(),
            legs: self.legs.iter().map(|item| item.leg.clone()).collect(),
            leg,
        })
    }

    pub fn leg_label(&self, leg: &PredictionLegRef) -> Option<SmolStr> {
        self.legs
            .iter()
            .find(|item| &item.leg == leg)
            .map(|item| item.label.clone())
    }

    pub fn market_groups(&self) -> Vec<&PredictionMarketGroup> {
        let mut groups: Vec<&PredictionMarketGroup> = Vec::with_capacity(8);
        for choice in self.markets.iter() {
            if !groups.iter().any(|group| group.key == choice.group.key) {
                groups.push(&choice.group);
            }
        }
        groups
    }

    pub fn selected_choice(
        &self,
        requested: Option<&PredictionMarketRef>,
    ) -> Option<&PredictionMarketChoice> {
        requested
            .and_then(|market| self.markets.iter().find(|c| &c.market == market))
            .or_else(|| self.markets.iter().find(|c| c.market == self.market))
            .or_else(|| self.markets.first())
    }

    pub fn markets_in_group<'a>(
        &'a self,
        group_key: &'a str,
    ) -> impl Iterator<Item = &'a PredictionMarketChoice> + 'a {
        self.markets
            .iter()
            .filter(move |choice| choice.group.key.as_str() == group_key)
    }
}

pub fn select_market_from_event(
    event: &PredictionEventDetail,
    requested: Option<&PredictionMarketRef>,
) -> Option<PredictionMarket> {
    if let Some(requested) = requested
        && let Some(market) = event
            .markets
            .iter()
            .find(|candidate| &candidate.market == requested)
    {
        return Some(market.clone());
    }
    event
        .markets
        .iter()
        .filter(|candidate| candidate.open)
        .find(|candidate| candidate.headline)
        .or_else(|| event.markets.iter().find(|candidate| candidate.open))
        .or_else(|| event.markets.iter().find(|candidate| candidate.headline))
        .or_else(|| event.markets.first())
        .cloned()
}

pub fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } | MarketError::InvalidRequest { reason } => {
            lang.translate().format(key, &[("operation", reason)])
        }
        _ => lang.text(key),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PredictionMarketError {
    #[error("prediction market venue not loaded")]
    MarketUnloaded { venues: Vec<VenueId> },
    #[error("prediction event publishes no tradable market")]
    NoMarkets,
    #[error("prediction market request timed out after {seconds}s")]
    Timeout { seconds: u64 },
    #[error("prediction market stream disconnected")]
    Disconnected,
    #[error("prediction market capability unsupported")]
    UnsupportedCapability,
    #[error("market service unavailable")]
    ServiceUnavailable,
    #[error("prediction market error: {0}")]
    Market(MarketError),
}

impl PredictionMarketError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::MarketUnloaded { .. } => "market_unloaded",
            Self::NoMarkets => "no_markets",
            Self::Timeout { .. } => "timeout",
            Self::Disconnected => "disconnected",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::ServiceUnavailable => "service_unavailable",
            Self::Market(_) => "market",
        }
    }

    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::NoMarkets | Self::UnsupportedCapability => false,
            Self::MarketUnloaded { .. }
            | Self::Timeout { .. }
            | Self::Disconnected
            | Self::ServiceUnavailable => true,
            Self::Market(err) => err.is_retryable(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::MarketUnloaded { venues } => {
                let names = format_venue_list(venues, lang);
                strip_html_tags(&i18n::t!(
                    translate,
                    "common.market_not_loaded",
                    markets = names
                ))
            }
            Self::NoMarkets => lang.text("error.prediction_market.no_markets"),
            Self::Timeout { seconds } => i18n::t!(
                translate,
                "error.prediction_market.timeout",
                seconds = seconds
            ),
            Self::Disconnected => i18n::t!(
                translate,
                "error.market.disconnected",
                cause = lang.text("error.prediction_selector.interrupted")
            ),
            Self::UnsupportedCapability => lang.text("error.market.unsupported_capability"),
            Self::ServiceUnavailable => lang.text("error.prediction_selector.interrupted"),
            Self::Market(err) => localize_market_error(err, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            self.code(),
            LocalizedText::literal(self.localized_message(lang)),
        )
        .retry_enabled(self.is_retryable())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PredictionBookError {
    #[error("prediction order book request timed out")]
    Timeout,
    #[error("prediction order book stream disconnected")]
    Disconnected,
    #[error("prediction order book error: {0}")]
    Market(MarketError),
}

impl PredictionBookError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Timeout => lang.text("widget.prediction_market.book.timed_out"),
            Self::Disconnected => lang.text("error.prediction_selector.interrupted"),
            Self::Market(err) => localize_market_error(err, lang),
        }
    }
}

pub fn market_not_loaded_notice(venues: &[VenueId], lang: &LanguageState) -> NoticeSpec {
    let names = format_venue_list(venues, lang);
    let desc = strip_html_tags(&i18n::t!(
        lang.translate(),
        "common.market_not_loaded",
        markets = names
    ));
    NoticeSpec::new(LocalizedText::key("common.market_participants"))
        .with_description(LocalizedText::literal(desc))
        .with_icon(Some(IconName::Info))
}

pub fn select_event_notice(lang: &LanguageState) -> NoticeSpec {
    let desc = strip_html_tags(&lang.text("widget.prediction_market.select_event_prompt"));
    NoticeSpec::new(LocalizedText::key("widget.prediction_market.select_event"))
        .with_description(LocalizedText::literal(desc))
        .with_icon(Some(IconName::Activity))
}

pub fn format_venue_name(venue: VenueId, lang: &LanguageState) -> SmolStr {
    lang.translate()
        .try_text(venue.display_name_key())
        .unwrap_or_else(|| SmolStr::new_static(venue.as_str()))
}

pub fn format_venue_list(venues: &[VenueId], lang: &LanguageState) -> SmolStr {
    let mut out = String::with_capacity(venues.len() * 12);
    for (idx, &venue) in venues.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(format_venue_name(venue, lang).as_str());
    }
    SmolStr::new(out)
}

pub fn strip_html_tags(input: &str) -> SmolStr {
    let mut no_tags = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => no_tags.push(ch),
            _ => {}
        }
    }
    let mut cleaned = String::with_capacity(no_tags.len());
    let mut rest = no_tags.as_str();
    while let Some(idx) = rest.find("![") {
        cleaned.push_str(&rest[..idx]);
        let after = &rest[idx + 2..];
        if let Some(close_bracket) = after.find("](")
            && let Some(close_paren) = after[close_bracket + 2..].find(')')
        {
            rest = &after[close_bracket + 2 + close_paren + 1..];
        } else {
            cleaned.push_str("![");
            rest = after;
        }
    }
    cleaned.push_str(rest);
    let collapsed: Vec<&str> = cleaned.split_whitespace().collect();
    SmolStr::new(collapsed.join(" "))
}

pub fn truncate_chars(text: &str, max_chars: usize) -> SmolStr {
    if max_chars == 0 {
        return SmolStr::new_static("");
    }
    let count = text.chars().count();
    if count <= max_chars {
        return SmolStr::new(text);
    }
    let keep = max_chars.saturating_sub(1);
    let mut out = String::with_capacity(text.len().min(max_chars * 4));
    for ch in text.chars().take(keep) {
        out.push(ch);
    }
    out.push('…');
    SmolStr::new(out)
}

pub fn range_label(range: PredictionRange, lang: &LanguageState) -> SmolStr {
    let key = match range {
        PredictionRange::Hour1 => "widget.prediction_market.range.hour_1",
        PredictionRange::Hour6 => "widget.prediction_market.range.hour_6",
        PredictionRange::Day1 => "widget.prediction_market.range.day_1",
        PredictionRange::Week1 => "widget.prediction_market.range.week_1",
        PredictionRange::Month1 => "widget.prediction_market.range.month_1",
        PredictionRange::All => "widget.prediction_market.range.all",
    };
    lang.text(key)
}

pub const fn range_id(range: PredictionRange) -> &'static str {
    match range {
        PredictionRange::Hour1 => "hour_1",
        PredictionRange::Hour6 => "hour_6",
        PredictionRange::Day1 => "day_1",
        PredictionRange::Week1 => "week_1",
        PredictionRange::Month1 => "month_1",
        PredictionRange::All => "all",
    }
}

pub struct PredictionMarketWarm {
    pub event: Option<PredictionEventRef>,
    pub event_title: Option<SmolStr>,
    pub market: Option<PredictionMarketRef>,
    pub range: PredictionRange,
    pub snapshot: Option<Arc<PredictionMarketSnapshot>>,
    pub book_snapshot: Option<Arc<PredictionOrderBook>>,
    pub book_leg_label: Option<SmolStr>,
    pub book_missing: bool,
}
