use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use i18n::t_smol;
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::engine::{ErrorCode, KytrixServiceError};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

pub const MISSING_VALUE: &str = "—";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SentimentLevel {
    ExtremeFear,
    Fear,
    Neutral,
    Greed,
    ExtremeGreed,
}

impl SentimentLevel {
    pub const ALL: [Self; 5] = [
        Self::ExtremeFear,
        Self::Fear,
        Self::Neutral,
        Self::Greed,
        Self::ExtremeGreed,
    ];

    pub const fn from_score(score: u8) -> Self {
        match score {
            0..=19 => Self::ExtremeFear,
            20..=39 => Self::Fear,
            40..=59 => Self::Neutral,
            60..=79 => Self::Greed,
            _ => Self::ExtremeGreed,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::ExtremeFear => 0,
            Self::Fear => 1,
            Self::Neutral => 2,
            Self::Greed => 3,
            Self::ExtremeGreed => 4,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::ExtremeFear => "widget.coin_market_cap_fear_and_greed_index.level.extreme_fear",
            Self::Fear => "widget.coin_market_cap_fear_and_greed_index.level.fear",
            Self::Neutral => "widget.coin_market_cap_fear_and_greed_index.level.neutral",
            Self::Greed => "widget.coin_market_cap_fear_and_greed_index.level.greed",
            Self::ExtremeGreed => "widget.coin_market_cap_fear_and_greed_index.level.extreme_greed",
        }
    }

    pub const fn range_label(self) -> &'static str {
        match self {
            Self::ExtremeFear => "0–19",
            Self::Fear => "20–39",
            Self::Neutral => "40–59",
            Self::Greed => "60–79",
            Self::ExtremeGreed => "80–100",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FearAndGreedPoint {
    pub date: SmolStr,
    pub score: u8,
}

impl FearAndGreedPoint {
    pub const fn level(&self) -> SentimentLevel {
        SentimentLevel::from_score(self.score)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FearAndGreedSnapshot {
    pub current: u8,
    pub yesterday: Option<FearAndGreedPoint>,
    pub last_week: Option<FearAndGreedPoint>,
    pub last_month: Option<FearAndGreedPoint>,
    pub last_year: Option<FearAndGreedPoint>,
    pub yearly_high: Option<FearAndGreedPoint>,
    pub yearly_low: Option<FearAndGreedPoint>,
    pub collected_at: i64,
}

impl FearAndGreedSnapshot {
    pub const fn is_empty(&self) -> bool {
        self.collected_at <= 0
    }

    pub const fn current_level(&self) -> SentimentLevel {
        SentimentLevel::from_score(self.current)
    }

    pub fn from_wire(
        index: proto_types::CoinMarketCapFearAndGreedIndex,
    ) -> Result<Self, FearAndGreedDataError> {
        Ok(Self {
            current: validate_score(index.current)?,
            yesterday: index.yesterday.map(parse_point).transpose()?,
            last_week: index.last_week.map(parse_point).transpose()?,
            last_month: index.last_month.map(parse_point).transpose()?,
            last_year: index.last_year.map(parse_point).transpose()?,
            yearly_high: index.yearly_high.map(parse_point).transpose()?,
            yearly_low: index.yearly_low.map(parse_point).transpose()?,
            collected_at: index.timestamp,
        })
    }
}

fn parse_point(
    point: proto_types::CoinMarketCapFearAndGreedIndexPoint,
) -> Result<FearAndGreedPoint, FearAndGreedDataError> {
    Ok(FearAndGreedPoint {
        date: SmolStr::new(point.date),
        score: validate_score(point.score)?,
    })
}

pub fn validate_score(value: u32) -> Result<u8, FearAndGreedDataError> {
    u8::try_from(value)
        .ok()
        .filter(|&score| score <= 100)
        .ok_or(FearAndGreedDataError::ScoreOutOfRange { value })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FearAndGreedWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<FearAndGreedSnapshot>,
    pub next_refresh_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum FearAndGreedDataError {
    #[error("the fear and greed snapshot carried score {value}, outside 0..=100")]
    ScoreOutOfRange { value: u32 },
}

impl FearAndGreedDataError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ScoreOutOfRange { .. } => "score_out_of_range",
        }
    }

    pub fn localized_message(self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::ScoreOutOfRange { value } => t_smol!(
                lang.translate(),
                "error.coin_market_cap_fear_and_greed_index.score_out_of_range",
                value = value
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FearAndGreedError {
    #[error("the current account is not entitled to the fear and greed index")]
    EntitlementRequired,
    #[error("the fear and greed service is unavailable")]
    Unavailable,
    #[error("the fear and greed request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the fear and greed answer was invalid: {0}")]
    Data(#[from] FearAndGreedDataError),
}

impl From<KytrixServiceError> for FearAndGreedError {
    fn from(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl FearAndGreedError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Data(data) => data.code(),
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
            Self::Unavailable => {
                lang.text("error.coin_market_cap_fear_and_greed_index.stream_unavailable")
            }
            Self::Data(data) => data.localized_message(lang),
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

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.coin_market_cap_fear_and_greed_index.logged_out");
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

pub fn format_observed_timestamp(unix_millis: i64, offset: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_millis) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(offset))
        .map_or_else(
            || SmolStr::new_static(MISSING_VALUE),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute()
                )
            },
        )
}

pub fn format_point_date(raw: &str, offset: UtcOffset) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SmolStr::new_static(MISSING_VALUE);
    }
    if let Some(dt) = parse_iso_timestamp(trimmed)
        && let Some(shifted) = dt.checked_to_offset(offset)
    {
        return format_date(shifted.date());
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit())
        && let Ok(val) = trimmed.parse::<i64>()
    {
        let dt = if val >= 10_000_000_000 {
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(val) * 1_000_000).ok()
        } else {
            OffsetDateTime::from_unix_timestamp(val).ok()
        };
        if let Some(shifted) = dt.and_then(|dt| dt.checked_to_offset(offset)) {
            return format_date(shifted.date());
        }
    }
    if let Some(date) = parse_calendar_date(trimmed) {
        return format_date(date);
    }
    SmolStr::new(trimmed)
}

fn format_date(date: Date) -> SmolStr {
    format_smolstr!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn parse_calendar_date(s: &str) -> Option<Date> {
    if s.len() != 10 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = s[0..4].parse().ok()?;
    let month: u8 = s[5..7].parse().ok()?;
    let day: u8 = s[8..10].parse().ok()?;
    Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()
}

fn parse_iso_timestamp(s: &str) -> Option<OffsetDateTime> {
    if s.len() < 19 {
        return None;
    }
    let sep = s.as_bytes()[10];
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let date = parse_calendar_date(&s[0..10])?;
    let time_and_tz = &s[11..];
    if time_and_tz.len() < 8 {
        return None;
    }
    let tb = time_and_tz.as_bytes();
    if tb[2] != b':' || tb[5] != b':' {
        return None;
    }
    let hour: u8 = time_and_tz[0..2].parse().ok()?;
    let minute: u8 = time_and_tz[3..5].parse().ok()?;
    let second: u8 = time_and_tz[6..8].parse().ok()?;
    let time = Time::from_hms(hour, minute, second).ok()?;
    let mut rest = &time_and_tz[8..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        rest = &after_dot[digits_len..];
    }
    let src_offset = if rest.is_empty() || rest.eq_ignore_ascii_case("Z") {
        UtcOffset::UTC
    } else {
        parse_utc_offset(rest)?
    };
    Some(PrimitiveDateTime::new(date, time).assume_offset(src_offset))
}

fn parse_utc_offset(s: &str) -> Option<UtcOffset> {
    let sign: i8 = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let body = &s[1..];
    let (h_str, m_str) = if body.len() == 5 && body.as_bytes()[2] == b':' {
        (&body[0..2], &body[3..5])
    } else if body.len() == 4 {
        (&body[0..2], &body[2..4])
    } else {
        return None;
    };
    let h: i8 = h_str.parse().ok()?;
    let m: i8 = m_str.parse().ok()?;
    UtcOffset::from_hms(sign * h, sign * m, 0).ok()
}

pub fn format_utc_offset(offset: UtcOffset) -> SmolStr {
    if offset == UtcOffset::UTC {
        return SmolStr::new_static("UTC");
    }
    let (hours, minutes, _) = offset.as_hms();
    let sign = if offset.is_negative() { '-' } else { '+' };
    format_smolstr!(
        "UTC{}{:02}:{:02}",
        sign,
        hours.unsigned_abs(),
        minutes.unsigned_abs()
    )
}
