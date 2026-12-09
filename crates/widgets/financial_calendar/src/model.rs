use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use i18n::{t_smol, translate::Translate};
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::engine::{ErrorCode, KytrixServiceError};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{Date, Month, OffsetDateTime, UtcOffset, Weekday};
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);

const SECONDS_PER_DAY: u32 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Importance {
    Unspecified,
    Low,
    Medium,
    High,
}

impl Importance {
    pub const DISPLAY_ORDER: [Self; 4] = [Self::High, Self::Medium, Self::Low, Self::Unspecified];

    pub fn from_proto(code: i32) -> Self {
        match proto_types::FinancialCalendarEventImportance::try_from(code) {
            Ok(proto_types::FinancialCalendarEventImportance::Low) => Self::Low,
            Ok(proto_types::FinancialCalendarEventImportance::Medium) => Self::Medium,
            Ok(proto_types::FinancialCalendarEventImportance::High) => Self::High,
            Ok(proto_types::FinancialCalendarEventImportance::Unspecified) | Err(_) => {
                Self::Unspecified
            }
        }
    }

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
            Self::High => "widget.financial_calendar.importance_level.high",
            Self::Medium => "widget.financial_calendar.importance_level.medium",
            Self::Low => "widget.financial_calendar.importance_level.low",
            Self::Unspecified => "widget.financial_calendar.importance_level.unspecified",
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
    pub importance: Importance,
    pub all_day: bool,
}

impl CalendarEvent {
    pub fn from_proto(
        event: proto_types::FinancialCalendarEvent,
    ) -> Result<Self, CalendarParseError> {
        let utc_date = parse_calendar_date(event.year, event.month, event.day)?;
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
            reference: event
                .reference
                .map(|reference| SmolStr::new(reference.trim()))
                .filter(|reference| !reference.is_empty()),
            importance: Importance::from_proto(event.importance),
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

fn parse_calendar_date(year: u32, month: u32, day: u32) -> Result<Date, CalendarParseError> {
    let invalid = || CalendarParseError::InvalidDate { year, month, day };
    let year = i32::try_from(year).map_err(|_| invalid())?;
    let month = u8::try_from(month).map_err(|_| invalid())?;
    let month = Month::try_from(month).map_err(|_| invalid())?;
    let day = u8::try_from(day).map_err(|_| invalid())?;
    Date::from_calendar_date(year, month, day).map_err(|_| invalid())
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarSnapshot {
    events: Arc<[CalendarEvent]>,
}

impl CalendarSnapshot {
    pub fn from_proto(
        calendar: proto_types::FinancialCalendar,
    ) -> Result<Self, CalendarParseError> {
        let mut events = Vec::with_capacity(calendar.events.len());
        for event in calendar.events {
            events.push(CalendarEvent::from_proto(event)?);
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
    pub next_refresh_at: Option<Instant>,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum CalendarParseError {
    #[error("the calendar carried an invalid date: {year}-{month}-{day}")]
    InvalidDate { year: u32, month: u32, day: u32 },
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
            Self::InvalidDate { year, month, day } => t_smol!(
                translate,
                "error.financial_calendar.invalid_date",
                year = year,
                month = month,
                day = day
            ),
            Self::InvalidTimeOfDay { seconds } => t_smol!(
                translate,
                "error.financial_calendar.invalid_time_of_day",
                seconds = seconds
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FinancialCalendarError {
    #[error("the current account is not entitled to the financial calendar")]
    EntitlementRequired,
    #[error("the financial calendar service is unavailable")]
    Unavailable,
    #[error("the financial calendar request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the financial calendar could not be read: {0}")]
    Parse(#[from] CalendarParseError),
}

impl From<KytrixServiceError> for FinancialCalendarError {
    fn from(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl FinancialCalendarError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Parse(parse) => parse.code(),
            Self::Service(service) => match service {
                KytrixServiceError::InvalidUrl(_) => "invalid_url",
                KytrixServiceError::Connect(_) => "connect",
                KytrixServiceError::Authentication(_) => "authentication",
                KytrixServiceError::Read(_) => "read",
                KytrixServiceError::Write(_) => "write",
                KytrixServiceError::Timeout => "timeout",
                KytrixServiceError::Closed => "closed",
                KytrixServiceError::Protocol(_) => "protocol",
                KytrixServiceError::Disconnected => "disconnected",
                KytrixServiceError::SlowSubscriber => "slow_subscriber",
                KytrixServiceError::AccountChanged => "account_changed",
                KytrixServiceError::RouteChanged => "route_changed",
                KytrixServiceError::Server(code) => match code {
                    ErrorCode::Unspecified => "server_unspecified",
                    ErrorCode::RateLimit => "server_rate_limit",
                    ErrorCode::EntitlementRequired => "entitlement_required",
                    ErrorCode::FinancialIndexTopicLimitExceeded => "server_index_limit",
                    ErrorCode::InvalidTopic => "server_invalid_topic",
                    ErrorCode::AuthenticationUnavailable => "server_authentication_unavailable",
                    ErrorCode::InvalidRequest => "server_invalid_request",
                    ErrorCode::NotReady => "server_not_ready",
                    ErrorCode::InvalidArgument => "server_invalid_argument",
                    ErrorCode::NotFound => "server_not_found",
                    ErrorCode::QuotaExceeded => "server_quota_exceeded",
                    ErrorCode::ProtectedAccount => "server_protected_account",
                    ErrorCode::UpstreamUnavailable => "server_upstream_unavailable",
                    ErrorCode::Timeout => "server_timeout",
                    ErrorCode::MutationUnknown => "server_mutation_unknown",
                    ErrorCode::Protocol => "server_protocol",
                },
            },
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.financial_calendar.stream_unavailable"),
            Self::Parse(parse) => parse.localized_message(lang),
            Self::Service(service) => localize_kytrix_service_error(service, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_kytrix_service_error(error: &KytrixServiceError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        KytrixServiceError::InvalidUrl(detail) => {
            t_smol!(translate, "error.kytrix.invalid_url", detail = detail)
        }
        KytrixServiceError::Connect(detail) => {
            t_smol!(translate, "error.kytrix.connect", detail = detail)
        }
        KytrixServiceError::Authentication(detail) => {
            t_smol!(translate, "error.kytrix.authentication", detail = detail)
        }
        KytrixServiceError::Read(detail) => {
            t_smol!(translate, "error.kytrix.read", detail = detail)
        }
        KytrixServiceError::Write(detail) => {
            t_smol!(translate, "error.kytrix.write", detail = detail)
        }
        KytrixServiceError::Timeout => lang.text("error.kytrix.timeout"),
        KytrixServiceError::Closed => lang.text("error.kytrix.closed"),
        KytrixServiceError::Protocol(detail) => {
            t_smol!(translate, "error.kytrix.protocol", detail = detail)
        }
        KytrixServiceError::Disconnected => lang.text("error.kytrix.disconnected"),
        KytrixServiceError::SlowSubscriber => lang.text("error.kytrix.slow_subscriber"),
        KytrixServiceError::AccountChanged => lang.text("error.kytrix.account_changed"),
        KytrixServiceError::RouteChanged => lang.text("error.kytrix.route_changed"),
        KytrixServiceError::Server(code) => lang.text(match code {
            ErrorCode::Unspecified => "error.kytrix.server_unspecified",
            ErrorCode::RateLimit => "error.kytrix.server_rate_limit",
            ErrorCode::EntitlementRequired => "error.kytrix.server_entitlement_required",
            ErrorCode::FinancialIndexTopicLimitExceeded => "error.kytrix.server_index_limit",
            ErrorCode::InvalidTopic => "error.kytrix.server_invalid_topic",
            ErrorCode::AuthenticationUnavailable => {
                "error.kytrix.server_authentication_unavailable"
            }
            ErrorCode::InvalidRequest => "error.kytrix.server_invalid_request",
            ErrorCode::NotReady => "error.kytrix.server_not_ready",
            ErrorCode::InvalidArgument => "error.kytrix.server_invalid_argument",
            ErrorCode::NotFound => "error.kytrix.server_not_found",
            ErrorCode::QuotaExceeded => "error.kytrix.server_quota_exceeded",
            ErrorCode::ProtectedAccount => "error.kytrix.server_protected_account",
            ErrorCode::UpstreamUnavailable => "error.kytrix.server_upstream_unavailable",
            ErrorCode::Timeout => "error.kytrix.server_timeout",
            ErrorCode::MutationUnknown => "error.kytrix.server_mutation_unknown",
            ErrorCode::Protocol => "error.kytrix.server_protocol",
        }),
    }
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
    let weekday = t_smol!(translate, weekday_key(date.weekday()));
    let month = t_smol!(translate, month_key(date.month()));
    t_smol!(
        translate,
        "widget.financial_calendar.day_label",
        weekday = weekday,
        month = month,
        day = date.day(),
        year = date.year()
    )
}

pub const fn month_key(month: Month) -> &'static str {
    match month {
        Month::January => "widget.financial_calendar.month.january",
        Month::February => "widget.financial_calendar.month.february",
        Month::March => "widget.financial_calendar.month.march",
        Month::April => "widget.financial_calendar.month.april",
        Month::May => "widget.financial_calendar.month.may",
        Month::June => "widget.financial_calendar.month.june",
        Month::July => "widget.financial_calendar.month.july",
        Month::August => "widget.financial_calendar.month.august",
        Month::September => "widget.financial_calendar.month.september",
        Month::October => "widget.financial_calendar.month.october",
        Month::November => "widget.financial_calendar.month.november",
        Month::December => "widget.financial_calendar.month.december",
    }
}

pub const fn weekday_key(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "widget.financial_calendar.weekday.monday",
        Weekday::Tuesday => "widget.financial_calendar.weekday.tuesday",
        Weekday::Wednesday => "widget.financial_calendar.weekday.wednesday",
        Weekday::Thursday => "widget.financial_calendar.weekday.thursday",
        Weekday::Friday => "widget.financial_calendar.weekday.friday",
        Weekday::Saturday => "widget.financial_calendar.weekday.saturday",
        Weekday::Sunday => "widget.financial_calendar.weekday.sunday",
    }
}

pub fn filter_choice_text(translate: &Translate, filter: &SmolStr, value: &SmolStr) -> SmolStr {
    t_smol!(
        translate,
        "widget.financial_calendar.filter_choice",
        filter = filter,
        value = value
    )
}

pub fn format_countdown(remaining_secs: u64) -> SmolStr {
    let hours = remaining_secs / 3600;
    let minutes = (remaining_secs % 3600) / 60;
    let seconds = remaining_secs % 60;
    if hours > 0 {
        format_smolstr!("{:02}:{:02}:{:02}", hours, minutes, seconds)
    } else {
        format_smolstr!("{:02}:{:02}", minutes, seconds)
    }
}

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.financial_calendar.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(ui_kit::kit::IconName::Lock))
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
