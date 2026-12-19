use std::fmt;

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::t;
use kytrix_model::{domains::PentagonPizzaIndexSnapshot, error::KytrixError};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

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
        t!(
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
    pub fn from_model(index: PentagonPizzaIndexSnapshot) -> Result<Self, PizzaDataError> {
        if index.observed_at_ms.as_i64() <= 0 {
            return Err(PizzaDataError::MissingObservation);
        }
        let level =
            DefconLevel::from_number(index.defcon_level).ok_or(PizzaDataError::UnknownLevel {
                level: index.defcon_level,
            })?;
        Ok(Self {
            level,
            observed_at: index.observed_at_ms.as_i64(),
            published_at: index.updated_at_ms.as_i64(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PentagonPizzaWarm {
    pub account_id: SmolStr,
    pub reading: PentagonPizzaReading,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum PizzaDataError {
    #[error("the Pentagon Pizza Index has not observed a point yet")]
    MissingObservation,
    #[error("the Pentagon Pizza Index published the unknown level {level}")]
    UnknownLevel { level: u8 },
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
            Self::UnknownLevel { level } => t!(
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
    Service(KytrixError),
    #[error("the Pentagon Pizza Index stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the Pentagon Pizza Index answer was invalid: {0}")]
    Data(#[from] PizzaDataError),
}

impl From<KytrixError> for PentagonPizzaError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for PentagonPizzaError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::Authentication => Self::Service(KytrixError::Authentication),
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl PentagonPizzaError {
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
            Self::Unavailable => lang.text("error.pentagon_pizza_index.unavailable"),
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
    let raw = lang.text("widget.pentagon_pizza_index.logged_out");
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
