use std::time::{Duration, Instant};

use i18n::t_smol;
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::engine::{ErrorCode, KytrixServiceError};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DefconLevel {
    FadeOut,
    DoubleTake,
    RoundHouse,
    FastPace,
    ExerciseTerm,
}

impl DefconLevel {
    pub const ALL: [Self; 5] = [
        Self::FadeOut,
        Self::DoubleTake,
        Self::RoundHouse,
        Self::FastPace,
        Self::ExerciseTerm,
    ];

    pub const fn from_number(number: u8) -> Option<Self> {
        match number {
            5 => Some(Self::FadeOut),
            4 => Some(Self::DoubleTake),
            3 => Some(Self::RoundHouse),
            2 => Some(Self::FastPace),
            1 => Some(Self::ExerciseTerm),
            _ => None,
        }
    }

    pub const fn number(self) -> u8 {
        match self {
            Self::FadeOut => 5,
            Self::DoubleTake => 4,
            Self::RoundHouse => 3,
            Self::FastPace => 2,
            Self::ExerciseTerm => 1,
        }
    }

    pub const fn severity_step(self) -> u8 {
        match self {
            Self::FadeOut => 1,
            Self::DoubleTake => 2,
            Self::RoundHouse => 3,
            Self::FastPace => 4,
            Self::ExerciseTerm => 5,
        }
    }

    pub const fn codename(self) -> &'static str {
        match self {
            Self::FadeOut => "FADE OUT",
            Self::DoubleTake => "DOUBLE TAKE",
            Self::RoundHouse => "ROUND HOUSE",
            Self::FastPace => "FAST PACE",
            Self::ExerciseTerm => "EXERCISE TERM",
        }
    }

    pub const fn name_key(self) -> &'static str {
        match self {
            Self::FadeOut => "widget.pentagon_pizza_index.level_5",
            Self::DoubleTake => "widget.pentagon_pizza_index.level_4",
            Self::RoundHouse => "widget.pentagon_pizza_index.level_3",
            Self::FastPace => "widget.pentagon_pizza_index.level_2",
            Self::ExerciseTerm => "widget.pentagon_pizza_index.level_1",
        }
    }

    pub fn localized_title(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.name_key())
    }

    pub fn localized_level_label(self, lang: &LanguageState) -> SmolStr {
        t_smol!(
            lang.translate(),
            "widget.pentagon_pizza_index.level_number",
            level = self.number()
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PentagonPizzaReading {
    pub level: DefconLevel,
    pub observed_at: i64,
    pub published_at: i64,
}

impl PentagonPizzaReading {
    pub fn from_wire(index: proto_types::PentagonPizzaIndex) -> Result<Self, PizzaDataError> {
        if index.observed_at <= 0 {
            return Err(PizzaDataError::MissingObservation);
        }
        let level = u8::try_from(index.defcon_level)
            .ok()
            .and_then(DefconLevel::from_number)
            .ok_or(PizzaDataError::UnknownLevel {
                level: index.defcon_level,
            })?;
        Ok(Self {
            level,
            observed_at: index.observed_at,
            published_at: index.timestamp,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PentagonPizzaWarm {
    pub account_id: SmolStr,
    pub reading: PentagonPizzaReading,
    pub next_refresh_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum PizzaDataError {
    #[error("the Pentagon Pizza Index has not observed a point yet")]
    MissingObservation,
    #[error("the Pentagon Pizza Index published the unknown level {level}")]
    UnknownLevel { level: u32 },
}

impl PizzaDataError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::MissingObservation => "missing_observation",
            Self::UnknownLevel { .. } => "unknown_level",
        }
    }

    pub fn localized_message(self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::MissingObservation => lang.text("error.pentagon_pizza_index.missing_observation"),
            Self::UnknownLevel { level } => t_smol!(
                lang.translate(),
                "error.pentagon_pizza_index.unknown_level",
                level = level
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum PentagonPizzaError {
    #[error("the current account is not entitled to the Pentagon Pizza Index")]
    EntitlementRequired,
    #[error("the Pentagon Pizza Index service is unavailable")]
    Unavailable,
    #[error("the Pentagon Pizza Index request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the Pentagon Pizza Index answer was invalid: {0}")]
    Data(#[from] PizzaDataError),
}

impl From<KytrixServiceError> for PentagonPizzaError {
    fn from(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl PentagonPizzaError {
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
            Self::Unavailable => lang.text("error.pentagon_pizza_index.unavailable"),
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
    let raw = lang.text("widget.pentagon_pizza_index.logged_out");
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

pub fn format_timestamp(unix_millis: i64, offset: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_millis) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(offset))
        .map_or_else(
            || SmolStr::new_static("--"),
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

pub fn format_countdown(remaining_secs: u64) -> SmolStr {
    if remaining_secs >= 3600 {
        let hours = remaining_secs / 3600;
        let minutes = (remaining_secs % 3600).div_ceil(60);
        format_smolstr!("{hours}h{minutes:02}m")
    } else if remaining_secs > 60 {
        let minutes = remaining_secs.div_ceil(60);
        format_smolstr!("{minutes}m")
    } else {
        format_smolstr!("{remaining_secs}s")
    }
}
