use std::{fmt, sync::Arc};

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::{t, translate::Translate};
use kytrix_model::{
    domains::{
        CalendarDate, CalendarEvent as ModelCalendarEvent, CalendarImportance,
        EconomicCalendarSnapshot,
    },
    error::KytrixError,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{Date, Month, OffsetDateTime, UtcOffset, Weekday};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

const SECONDS_PER_DAY: u32 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Importance {
    Unspecified,
    Low,
    Medium,
    High,
}

impl From<CalendarImportance> for Importance {
    fn from(importance: CalendarImportance) -> Self {
        match importance {
            CalendarImportance::Low => Self::Low,
            CalendarImportance::Medium => Self::Medium,
            CalendarImportance::High => Self::High,
            CalendarImportance::Unspecified => Self::Unspecified,
        }
    }
}

impl Importance {
    pub const DISPLAY_ORDER: [Self; 4] = [Self::High, Self::Medium, Self::Low, Self::Unspecified];

    pub const fn marks(self) -> usize {
        match self {
            Self::Unspecified => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::High => "widget.economic_calendar.importance_level.high",
            Self::Medium => "widget.economic_calendar.importance_level.medium",
            Self::Low => "widget.economic_calendar.importance_level.low",
            Self::Unspecified => "widget.economic_calendar.importance_level.unspecified",
        }
    }

    pub const fn choice_id(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::Unspecified => "unspecified",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarEvent {
    pub at: i64,
    pub utc_date: Date,
    pub country: SmolStr,
    pub name: SmolStr,
    pub reference: Option<SmolStr>,
    pub actual: Option<SmolStr>,
    pub forecast: Option<SmolStr>,
    pub previous: Option<SmolStr>,
    pub importance: Importance,
    pub all_day: bool,
}

fn clean_optional_text(value: Option<SmolStr>) -> Option<SmolStr> {
    value
        .map(|text| SmolStr::new(text.trim()))
        .filter(|text| !text.is_empty())
}

impl CalendarEvent {
    pub fn from_model(event: ModelCalendarEvent) -> Result<Self, CalendarParseError> {
        let utc_date = parse_calendar_date(event.date)?;
        let seconds_of_day = match event.seconds_of_day {
            Some(seconds) if seconds < SECONDS_PER_DAY => Some(seconds),
            Some(seconds) => return Err(CalendarParseError::InvalidTimeOfDay { seconds }),
            None => None,
        };
        let at = utc_date.midnight().assume_utc().unix_timestamp() * 1_000
            + i64::from(seconds_of_day.unwrap_or_default()) * 1_000;

        Ok(Self {
            at,
            utc_date,
            country: SmolStr::new(event.country_code.trim().to_uppercase()),
            name: SmolStr::new(event.name.trim()),
            reference: clean_optional_text(event.reference),
            actual: clean_optional_text(event.actual),
            forecast: clean_optional_text(event.forecast),
            previous: clean_optional_text(event.previous),
            importance: Importance::from(event.importance),
            all_day: seconds_of_day.is_none(),
        })
    }

    pub fn local_date(&self, zone: UtcOffset) -> Date {
        if self.all_day {
            return self.utc_date;
        }
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.at) * 1_000_000)
            .ok()
            .and_then(|datetime| datetime.checked_to_offset(zone))
            .map_or(self.utc_date, OffsetDateTime::date)
    }
}

fn parse_calendar_date(date: CalendarDate) -> Result<Date, CalendarParseError> {
    let invalid = || CalendarParseError::InvalidDate {
        year: date.year,
        month: date.month,
        day: date.day,
    };
    let month = Month::try_from(date.month).map_err(|_| invalid())?;
    Date::from_calendar_date(i32::from(date.year), month, date.day).map_err(|_| invalid())
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarSnapshot {
    events: Arc<[CalendarEvent]>,
}

impl CalendarSnapshot {
    pub fn from_model(calendar: EconomicCalendarSnapshot) -> Result<Self, CalendarParseError> {
        let mut events = Vec::with_capacity(calendar.events.len());
        for event in calendar.events {
            events.push(CalendarEvent::from_model(event)?);
        }
        events.sort_by(|one, other| {
            one.at
                .cmp(&other.at)
                .then_with(|| one.country.cmp(&other.country))
                .then_with(|| one.name.cmp(&other.name))
        });
        Ok(Self {
            events: events.into(),
        })
    }

    pub fn from_events(mut events: Vec<CalendarEvent>) -> Self {
        events.sort_by(|one, other| {
            one.at
                .cmp(&other.at)
                .then_with(|| one.country.cmp(&other.country))
                .then_with(|| one.name.cmp(&other.name))
        });
        Self {
            events: events.into(),
        }
    }

    pub fn events(&self) -> &[CalendarEvent] {
        &self.events
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalendarRow {
    Day(Date),
    Event(usize),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarFilter {
    pub importance: Option<Importance>,
    pub date: Option<Date>,
    pub country: Option<SmolStr>,
}

impl CalendarFilter {
    pub fn is_all(&self) -> bool {
        self.importance.is_none() && self.date.is_none() && self.country.is_none()
    }

    fn matches(&self, event: &CalendarEvent, date: Date) -> bool {
        self.importance
            .is_none_or(|selected| event.importance == selected)
            && self.date.is_none_or(|selected| selected == date)
            && self
                .country
                .as_ref()
                .is_none_or(|selected| selected == &event.country)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarTable {
    snapshot: Arc<CalendarSnapshot>,
    filter: CalendarFilter,
    importances: Vec<Importance>,
    dates: Vec<Date>,
    countries: Vec<SmolStr>,
    rows: Vec<CalendarRow>,
    matched_events: usize,
}

impl CalendarTable {
    pub fn rebuild(&mut self, snapshot: Arc<CalendarSnapshot>, zone: UtcOffset) {
        self.snapshot = snapshot;
        self.recompute(zone);
    }

    pub fn restore(
        &mut self,
        snapshot: Arc<CalendarSnapshot>,
        filter: CalendarFilter,
        zone: UtcOffset,
    ) {
        self.snapshot = snapshot;
        self.filter = filter;
        self.recompute(zone);
    }

    pub fn regroup(&mut self, zone: UtcOffset) {
        self.recompute(zone);
    }

    pub fn select_importance(&mut self, importance: Option<Importance>, zone: UtcOffset) {
        self.filter.importance = importance;
        self.recompute(zone);
    }

    pub fn select_date(&mut self, date: Option<Date>, zone: UtcOffset) {
        self.filter.date = date;
        self.recompute(zone);
    }

    pub fn select_country(&mut self, country: Option<SmolStr>, zone: UtcOffset) {
        self.filter.country = country;
        self.recompute(zone);
    }

    pub fn reset_filter(&mut self, zone: UtcOffset) {
        self.filter = CalendarFilter::default();
        self.recompute(zone);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn filter(&self) -> &CalendarFilter {
        &self.filter
    }

    pub fn available_importances(&self) -> &[Importance] {
        &self.importances
    }

    pub fn available_dates(&self) -> &[Date] {
        &self.dates
    }

    pub fn available_countries(&self) -> &[SmolStr] {
        &self.countries
    }

    pub fn rows(&self) -> &[CalendarRow] {
        &self.rows
    }

    pub fn row(&self, index: usize) -> Option<CalendarRow> {
        self.rows.get(index).copied()
    }

    pub fn event(&self, row_index: usize) -> Option<&CalendarEvent> {
        let CalendarRow::Event(event_index) = self.row(row_index)? else {
            return None;
        };
        self.snapshot.events().get(event_index)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn total_events(&self) -> usize {
        self.snapshot.events().len()
    }

    pub fn matched_events(&self) -> usize {
        self.matched_events
    }

    pub fn empty_message_key(&self) -> &'static str {
        if self.filter.is_all() {
            "common.no_data"
        } else {
            "common.no_matches"
        }
    }

    fn recompute(&mut self, zone: UtcOffset) {
        let events = self.snapshot.events();

        self.importances = Importance::DISPLAY_ORDER
            .into_iter()
            .filter(|level| events.iter().any(|event| event.importance == *level))
            .collect();
        if self
            .filter
            .importance
            .is_some_and(|selected| !self.importances.contains(&selected))
        {
            self.filter.importance = None;
        }

        let mut dates: Vec<Date> = events
            .iter()
            .filter(|event| {
                self.filter
                    .importance
                    .is_none_or(|selected| event.importance == selected)
            })
            .map(|event| event.local_date(zone))
            .collect();
        dates.sort_unstable();
        dates.dedup();
        self.dates = dates;
        if self
            .filter
            .date
            .is_some_and(|selected| !self.dates.contains(&selected))
        {
            self.filter.date = None;
        }

        let mut countries: Vec<SmolStr> = events
            .iter()
            .filter(|event| {
                !event.country.is_empty()
                    && self
                        .filter
                        .importance
                        .is_none_or(|selected| event.importance == selected)
                    && self
                        .filter
                        .date
                        .is_none_or(|selected| event.local_date(zone) == selected)
            })
            .map(|event| event.country.clone())
            .collect();
        countries.sort_unstable();
        countries.dedup();
        self.countries = countries;
        if self
            .filter
            .country
            .as_ref()
            .is_some_and(|selected| !self.countries.contains(selected))
        {
            self.filter.country = None;
        }

        let mut dated = Vec::with_capacity(events.len());
        for (index, event) in events.iter().enumerate() {
            let date = event.local_date(zone);
            if self.filter.matches(event, date) {
                dated.push((date, index));
            }
        }
        dated.sort_by(|&(one_date, one_idx), &(other_date, other_idx)| {
            let one = &events[one_idx];
            let other = &events[other_idx];
            one_date
                .cmp(&other_date)
                .then_with(|| one.all_day.cmp(&other.all_day))
                .then_with(|| one.at.cmp(&other.at))
        });

        self.matched_events = dated.len();
        let mut rows = Vec::with_capacity(dated.len().saturating_mul(2));
        let mut current_day = None;
        for (date, index) in dated {
            if current_day != Some(date) {
                current_day = Some(date);
                rows.push(CalendarRow::Day(date));
            }
            rows.push(CalendarRow::Event(index));
        }
        self.rows = rows;
    }
}

#[derive(Clone, Debug)]
pub struct CalendarWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<CalendarSnapshot>,
    pub filter: CalendarFilter,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum CalendarParseError {
    #[error("the calendar carried an invalid date: {year}-{month}-{day}")]
    InvalidDate { year: i16, month: u8, day: u8 },
    #[error("the calendar carried an invalid time of day: {seconds} seconds")]
    InvalidTimeOfDay { seconds: u32 },
}

impl CalendarParseError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidDate { .. } => "invalid_date",
            Self::InvalidTimeOfDay { .. } => "invalid_time_of_day",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::InvalidDate { year, month, day } => t!(
                translate,
                "error.economic_calendar.invalid_date",
                year = year,
                month = month,
                day = day
            ),
            Self::InvalidTimeOfDay { seconds } => t!(
                translate,
                "error.economic_calendar.invalid_time_of_day",
                seconds = seconds
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EconomicCalendarError {
    #[error("the current account is not entitled to the economic calendar")]
    EntitlementRequired,
    #[error("the economic calendar service is unavailable")]
    Unavailable,
    #[error("the economic calendar request failed: {0}")]
    Service(KytrixError),
    #[error("the economic calendar stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the economic calendar could not be read: {0}")]
    Parse(#[from] CalendarParseError),
}

impl From<KytrixError> for EconomicCalendarError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for EconomicCalendarError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::Authentication => Self::Service(KytrixError::Authentication),
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl EconomicCalendarError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Parse(parse) => parse.code(),
            Self::StreamClosed(reason) => {
                let key = reason.i18n_key();
                key.strip_prefix("error.stream.").unwrap_or(key)
            }
            Self::Service(service) => {
                let key = service.i18n_key();
                key.strip_prefix("error.kytrix.").unwrap_or(key)
            }
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(
            self,
            Self::EntitlementRequired | Self::Service(KytrixError::EntitlementRequired)
        )
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => {
                localize_kytrix_error(&KytrixError::EntitlementRequired, lang)
            }
            Self::Unavailable => lang.text("error.economic_calendar.stream_unavailable"),
            Self::Parse(parse) => parse.localized_message(lang),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
            Self::Service(service) => localize_kytrix_error(service, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_kytrix_error(error: &KytrixError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    let detail: &dyn fmt::Display = match error {
        KytrixError::Network { reason }
        | KytrixError::Protocol { reason }
        | KytrixError::InvalidArgument { reason } => reason,
        other => other,
    };
    let args: &[(&str, &dyn fmt::Display)] = &[("detail", detail)];
    let translate = lang.translate();
    if let Some(text) = translate.try_format(key, args) {
        return text;
    }
    if let Some(suffix) = key.strip_prefix("error.kytrix.") {
        let server_key = format_smolstr!("error.kytrix.server_{suffix}");
        if let Some(text) = translate.try_format(server_key.as_str(), args) {
            return text;
        }
    }
    lang.text(key)
}

pub fn format_time(event: &CalendarEvent, zone: UtcOffset) -> SmolStr {
    if event.all_day {
        return SmolStr::default();
    }
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(event.at) * 1_000_000)
        .ok()
        .and_then(|datetime| datetime.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--:--"),
            |datetime| format_smolstr!("{:02}:{:02}", datetime.hour(), datetime.minute()),
        )
}

pub fn day_label_text(date: Date, translate: &Translate) -> SmolStr {
    let weekday = translate.text(weekday_key(date.weekday()));
    let month = translate.text(month_key(date.month()));
    t!(
        translate,
        "widget.economic_calendar.day_label",
        weekday = weekday,
        month = month,
        day = date.day(),
        year = date.year()
    )
}

pub const fn month_key(month: Month) -> &'static str {
    match month {
        Month::January => "widget.economic_calendar.month.january",
        Month::February => "widget.economic_calendar.month.february",
        Month::March => "widget.economic_calendar.month.march",
        Month::April => "widget.economic_calendar.month.april",
        Month::May => "widget.economic_calendar.month.may",
        Month::June => "widget.economic_calendar.month.june",
        Month::July => "widget.economic_calendar.month.july",
        Month::August => "widget.economic_calendar.month.august",
        Month::September => "widget.economic_calendar.month.september",
        Month::October => "widget.economic_calendar.month.october",
        Month::November => "widget.economic_calendar.month.november",
        Month::December => "widget.economic_calendar.month.december",
    }
}

pub const fn weekday_key(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "widget.economic_calendar.weekday.monday",
        Weekday::Tuesday => "widget.economic_calendar.weekday.tuesday",
        Weekday::Wednesday => "widget.economic_calendar.weekday.wednesday",
        Weekday::Thursday => "widget.economic_calendar.weekday.thursday",
        Weekday::Friday => "widget.economic_calendar.weekday.friday",
        Weekday::Saturday => "widget.economic_calendar.weekday.saturday",
        Weekday::Sunday => "widget.economic_calendar.weekday.sunday",
    }
}

pub fn filter_choice_text(translate: &Translate, filter: &SmolStr, value: &SmolStr) -> SmolStr {
    t!(
        translate,
        "widget.economic_calendar.filter_choice",
        filter = filter,
        value = value
    )
}

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.economic_calendar.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(ui::kit::icon::IconName::Lock))
}

pub fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .or_else(|| trimmed.strip_prefix("<p>"))
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}
