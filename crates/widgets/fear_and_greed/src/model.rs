use std::{fmt, sync::Arc};

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::t;
use kytrix_model::{
    domains::{
        CalendarDate, FearAndGreedPoint as ModelFearAndGreedPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot,
    },
    error::KytrixError,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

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
            Self::ExtremeFear => "widget.fear_and_greed.level.extreme_fear",
            Self::Fear => "widget.fear_and_greed.level.fear",
            Self::Neutral => "widget.fear_and_greed.level.neutral",
            Self::Greed => "widget.fear_and_greed.level.greed",
            Self::ExtremeGreed => "widget.fear_and_greed.level.extreme_greed",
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FearAndGreedPoint {
    pub date: CalendarDate,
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

    pub fn from_model(index: ModelFearAndGreedSnapshot) -> Result<Self, FearAndGreedDataError> {
        Ok(Self {
            current: validate_score(index.current)?,
            yesterday: index.yesterday.map(parse_point).transpose()?,
            last_week: index.last_week.map(parse_point).transpose()?,
            last_month: index.last_month.map(parse_point).transpose()?,
            last_year: index.last_year.map(parse_point).transpose()?,
            yearly_high: index.yearly_high.map(parse_point).transpose()?,
            yearly_low: index.yearly_low.map(parse_point).transpose()?,
            collected_at: index.updated_at_ms.as_i64(),
        })
    }
}

fn parse_point(point: ModelFearAndGreedPoint) -> Result<FearAndGreedPoint, FearAndGreedDataError> {
    Ok(FearAndGreedPoint {
        date: point.date,
        score: validate_score(point.score)?,
    })
}

pub const fn validate_score(value: u8) -> Result<u8, FearAndGreedDataError> {
    if value <= 100 {
        Ok(value)
    } else {
        Err(FearAndGreedDataError::ScoreOutOfRange { value })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FearAndGreedWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<FearAndGreedSnapshot>,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum FearAndGreedDataError {
    #[error("the fear and greed snapshot carried score {value}, outside 0..=100")]
    ScoreOutOfRange { value: u8 },
}

impl FearAndGreedDataError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ScoreOutOfRange { .. } => "score_out_of_range",
        }
    }

    pub fn localized_message(self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::ScoreOutOfRange { value } => t!(
                lang.translate(),
                "error.fear_and_greed.score_out_of_range",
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
    Service(KytrixError),
    #[error("the fear and greed stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the fear and greed answer was invalid: {0}")]
    Data(#[from] FearAndGreedDataError),
}

impl From<KytrixError> for FearAndGreedError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for FearAndGreedError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::Authentication => Self::Service(KytrixError::Authentication),
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl FearAndGreedError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Data(data) => data.code(),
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
            Self::Unavailable => lang.text("error.fear_and_greed.stream_unavailable"),
            Self::Data(data) => data.localized_message(lang),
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

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.fear_and_greed.logged_out");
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

pub fn format_point_date(date: CalendarDate) -> SmolStr {
    format_smolstr!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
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
