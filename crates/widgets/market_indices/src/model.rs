use std::{fmt, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::{error::LocalizedError as _, stream::StreamCloseReason, time::UnixMillis};
use i18n::{locale::Locale, t};
use kytrix_model::{
    domains::{FinancialIndexTick, FinancialIndicesCatalog, LocalizedLabel},
    error::KytrixError,
    session::SessionEntitlements,
};
use serde::{Deserialize, Deserializer, Serialize};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

pub const MAX_SELECTED_INDICES: usize = 256;
pub const MAX_MANIFEST_CATEGORIES: usize = 256;
pub const MAX_MANIFEST_INDICES: usize = 4_096;
pub const MAX_CODE_CHARS: usize = 64;
pub const MAX_NAME_CHARS: usize = 120;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct MarketIndexTopic(SmolStr);

impl MarketIndexTopic {
    pub fn code(&self) -> &str {
        self.0.as_str()
    }

    pub fn as_smol_str(&self) -> &SmolStr {
        &self.0
    }

    pub fn from_code(code: &str) -> Option<Self> {
        (!code.is_empty() && code.trim() == code && code.chars().count() <= MAX_CODE_CHARS)
            .then(|| Self(SmolStr::new(code)))
    }
}

impl<'de> Deserialize<'de> for MarketIndexTopic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let code = SmolStr::deserialize(deserializer)?;
        Self::from_code(code.as_str()).ok_or_else(|| {
            serde::de::Error::custom(
                "index code must be 1 to 64 characters without surrounding whitespace",
            )
        })
    }
}

impl fmt::Display for MarketIndexTopic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MarketIndicesDataError {
    #[error("the selection holds more than {limit} indices")]
    SelectionCapacity { limit: usize },
    #[error("the manifest holds more than {limit} entries")]
    ManifestCapacity { limit: usize },
    #[error("invalid index data: {0}")]
    Invalid(MarketIndicesInvalidReason),
}

impl MarketIndicesDataError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::SelectionCapacity { .. } => "selection_capacity",
            Self::ManifestCapacity { .. } => "manifest_capacity",
            Self::Invalid(reason) => reason.code(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::SelectionCapacity { limit } => t!(
                translate,
                "error.market_indices.selection_capacity",
                limit = limit
            ),
            Self::ManifestCapacity { limit } => t!(
                translate,
                "error.market_indices.manifest_too_large",
                limit = limit
            ),
            Self::Invalid(reason) => reason.localized_message(lang),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MarketIndicesInvalidReason {
    #[error("the manifest carries an invalid code")]
    InvalidCode,
    #[error("the manifest repeats the category {code}")]
    DuplicateCategory { code: SmolStr },
    #[error("the manifest repeats the index {code}")]
    DuplicateMarketIndex { code: SmolStr },
    #[error("index {index} references the undefined category {category}")]
    UnknownCategory { index: SmolStr, category: SmolStr },
    #[error("a name must be 1 to {MAX_NAME_CHARS} characters without surrounding whitespace")]
    NameFormat,
}

impl MarketIndicesInvalidReason {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidCode => "invalid_code",
            Self::DuplicateCategory { .. } => "duplicate_category",
            Self::DuplicateMarketIndex { .. } => "duplicate_index",
            Self::UnknownCategory { .. } => "unknown_category",
            Self::NameFormat => "name_format",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::InvalidCode => lang.text("error.market_indices.invalid_code"),
            Self::DuplicateCategory { code } => t!(
                translate,
                "error.market_indices.duplicate_category",
                code = code
            ),
            Self::DuplicateMarketIndex { code } => t!(
                translate,
                "error.market_indices.duplicate_index",
                code = code
            ),
            Self::UnknownCategory { index, category } => t!(
                translate,
                "error.market_indices.unknown_category",
                index = index,
                category = category
            ),
            Self::NameFormat => t!(
                translate,
                "error.market_indices.name_format",
                limit = MAX_NAME_CHARS
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MarketIndicesError {
    #[error("the current account is not entitled to Market Indices")]
    EntitlementRequired,
    #[error("the Market Indices service is unavailable")]
    Unavailable,
    #[error("the selection exceeds the market index limit")]
    IndexLimit { limit: Option<u32> },
    #[error("the Market Indices service request failed: {0}")]
    Service(KytrixError),
    #[error("the Market Indices stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the Market Indices data was invalid: {0}")]
    Data(#[from] MarketIndicesDataError),
}

impl MarketIndicesError {
    pub fn from_service(error: KytrixError, limit: Option<u32>) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            KytrixError::TopicLimitExceeded => Self::IndexLimit { limit },
            other => Self::Service(other),
        }
    }

    pub fn from_stream_closed(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::IndexLimit { .. } => "index_limit",
            Self::Data(data) => data.code(),
            Self::Service(service) => service.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::IndexLimit { limit: Some(limit) } => {
                if *limit == 1 {
                    t!(
                        translate,
                        "error.market_indices.index_limit_one",
                        limit = limit
                    )
                } else {
                    t!(translate, "error.market_indices.index_limit", limit = limit)
                }
            }
            Self::IndexLimit { limit: None } => {
                lang.text("error.market_indices.index_limit_unknown")
            }
            Self::Data(data) => data.localized_message(lang),
            Self::Service(service) => lang.text(service.i18n_key()),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct LocalizedMarketIndexName {
    #[serde(rename = "en")]
    pub en: SmolStr,
    #[serde(rename = "zh")]
    pub zh: SmolStr,
}

impl LocalizedMarketIndexName {
    pub fn new(en: SmolStr, zh: SmolStr) -> Result<Self, MarketIndicesDataError> {
        let name = Self { en, zh };
        name.validate()?;
        Ok(name)
    }

    pub fn get(&self, language: Locale) -> &str {
        match language {
            Locale::ZhCn => &self.zh,
            Locale::En => &self.en,
        }
    }

    pub fn validate(&self) -> Result<(), MarketIndicesDataError> {
        validate_name(&self.en)?;
        validate_name(&self.zh)
    }
}

impl<'de> Deserialize<'de> for LocalizedMarketIndexName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "en")]
            en: SmolStr,
            #[serde(rename = "zh")]
            zh: SmolStr,
        }

        let wire = Wire::deserialize(deserializer)?;
        let name = Self {
            en: wire.en,
            zh: wire.zh,
        };
        name.validate().map_err(serde::de::Error::custom)?;
        Ok(name)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct SelectedMarketIndex {
    #[serde(rename = "topic")]
    pub topic: MarketIndexTopic,
    #[serde(rename = "name")]
    pub name: LocalizedMarketIndexName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexCategory {
    pub code: SmolStr,
    pub name: LocalizedMarketIndexName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexDescriptor {
    pub index: SelectedMarketIndex,
    pub category: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndicesCatalog {
    pub categories: Arc<[MarketIndexCategory]>,
    pub indices: Arc<[MarketIndexDescriptor]>,
}

impl MarketIndicesCatalog {
    pub fn descriptors_for(
        &self,
        category: Option<&SmolStr>,
        filter: Option<&str>,
    ) -> Vec<MarketIndexDescriptor> {
        let Some(category) = category else {
            return Vec::new();
        };
        let normalized_filter = filter
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_lowercase);
        let mut matches = Vec::with_capacity(self.indices.len());
        for descriptor in self.indices.iter() {
            if &descriptor.category != category {
                continue;
            }
            if let Some(needle) = normalized_filter.as_deref()
                && !matches_filter(descriptor, needle)
            {
                continue;
            }
            matches.push(descriptor.clone());
        }
        matches
    }

    pub fn selected_count_in_category(
        &self,
        category: &SmolStr,
        selected: &AHashSet<MarketIndexTopic>,
    ) -> usize {
        self.indices
            .iter()
            .filter(|descriptor| {
                &descriptor.category == category && selected.contains(&descriptor.index.topic)
            })
            .count()
    }
}

fn matches_filter(descriptor: &MarketIndexDescriptor, needle: &str) -> bool {
    let index = &descriptor.index;
    [
        index.topic.code(),
        index.name.en.as_str(),
        index.name.zh.as_str(),
    ]
    .into_iter()
    .any(|field| field.to_lowercase().contains(needle))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarketIndexDirection {
    Down,
    Flat,
    Up,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MarketIndexQuote {
    pub latest: u32,
    pub open: u32,
    pub is_trading: bool,
    pub timestamp: UnixMillis,
}

impl MarketIndexQuote {
    pub const fn change(self) -> i64 {
        self.latest as i64 - self.open as i64
    }

    pub fn change_percent(self) -> Option<f64> {
        (self.open != 0).then(|| self.change() as f64 * 100.0 / f64::from(self.open))
    }

    pub const fn direction(self) -> MarketIndexDirection {
        if self.latest < self.open {
            MarketIndexDirection::Down
        } else if self.latest > self.open {
            MarketIndexDirection::Up
        } else {
            MarketIndexDirection::Flat
        }
    }

    pub const fn from_tick(tick: &FinancialIndexTick) -> Self {
        Self {
            latest: tick.last_cents,
            open: tick.open_cents,
            is_trading: tick.is_trading,
            timestamp: tick.timestamp,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndicesWarm {
    pub account_id: SmolStr,
    pub catalog: Option<MarketIndicesCatalog>,
    pub limit: Option<u32>,
    pub quotes: AHashMap<MarketIndexTopic, MarketIndexQuote>,
    pub selection_topics: Vec<MarketIndexTopic>,
}

pub fn prepare_catalog(
    manifest: FinancialIndicesCatalog,
) -> Result<MarketIndicesCatalog, MarketIndicesDataError> {
    if manifest.categories.len() > MAX_MANIFEST_CATEGORIES {
        return Err(MarketIndicesDataError::ManifestCapacity {
            limit: MAX_MANIFEST_CATEGORIES,
        });
    }
    if manifest.indices.len() > MAX_MANIFEST_INDICES {
        return Err(MarketIndicesDataError::ManifestCapacity {
            limit: MAX_MANIFEST_INDICES,
        });
    }

    let mut category_codes = AHashSet::with_capacity(manifest.categories.len());
    let mut categories = Vec::with_capacity(manifest.categories.len());
    for category in manifest.categories {
        let code = validate_code(category.code.as_str())?;
        if !category_codes.insert(code.clone()) {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::DuplicateCategory { code },
            ));
        }
        categories.push(MarketIndexCategory {
            code,
            name: parse_name(category.name)?,
        });
    }

    let mut index_codes = AHashSet::with_capacity(manifest.indices.len());
    let mut indices = Vec::with_capacity(manifest.indices.len());
    for index in manifest.indices {
        validate_code(index.request_code.as_str())?;
        let topic = MarketIndexTopic::from_code(index.code.as_str()).ok_or(
            MarketIndicesDataError::Invalid(MarketIndicesInvalidReason::InvalidCode),
        )?;
        if !index_codes.insert(topic.clone()) {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::DuplicateMarketIndex {
                    code: topic.as_smol_str().clone(),
                },
            ));
        }
        let category = validate_code(index.category.as_str())?;
        if !category_codes.contains(&category) {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::UnknownCategory {
                    index: topic.as_smol_str().clone(),
                    category,
                },
            ));
        }
        indices.push(MarketIndexDescriptor {
            index: SelectedMarketIndex {
                topic,
                name: parse_name(index.name)?,
            },
            category,
        });
    }

    Ok(MarketIndicesCatalog {
        categories: categories.into(),
        indices: indices.into(),
    })
}

pub fn normalize_selection(
    selection: &[SelectedMarketIndex],
) -> Result<Vec<SelectedMarketIndex>, MarketIndicesDataError> {
    if selection.len() > MAX_SELECTED_INDICES {
        return Err(MarketIndicesDataError::SelectionCapacity {
            limit: MAX_SELECTED_INDICES,
        });
    }
    for index in selection {
        index.name.validate()?;
    }

    let mut seen = AHashSet::with_capacity(selection.len());
    let mut normalized = Vec::with_capacity(selection.len());
    for index in selection {
        if seen.insert(index.topic.clone()) {
            normalized.push(index.clone());
        }
    }
    Ok(normalized)
}

pub fn reconcile_selection(
    selection: &[SelectedMarketIndex],
    catalog: &MarketIndicesCatalog,
) -> (Vec<SelectedMarketIndex>, bool) {
    let mut by_topic: AHashMap<&str, &SelectedMarketIndex> =
        AHashMap::with_capacity(catalog.indices.len());
    for descriptor in catalog.indices.iter() {
        by_topic.insert(descriptor.index.topic.code(), &descriptor.index);
    }

    let mut reconciled = Vec::with_capacity(selection.len());
    let mut changed = false;
    for selected in selection {
        if let Some(live) = by_topic.get(selected.topic.code()) {
            if live.name != selected.name {
                changed = true;
            }
            reconciled.push((*live).clone());
        } else {
            changed = true;
        }
    }
    (reconciled, changed)
}

pub fn extract_session_limit(state: &SessionEntitlements) -> u32 {
    state.limit_for("financial_indices").unwrap_or(0)
}

pub fn format_price(cents: u32) -> SmolStr {
    let major = cents / 100;
    let minor = cents % 100;
    format_smolstr!("{major}.{minor:02}")
}

pub fn format_signed_cents(cents: i64) -> SmolStr {
    let magnitude = cents.unsigned_abs();
    let major = magnitude / 100;
    let minor = magnitude % 100;
    let sign = if cents < 0 {
        "-"
    } else if cents > 0 {
        "+"
    } else {
        ""
    };
    format_smolstr!("{sign}{major}.{minor:02}")
}

pub fn format_percent(percent: Option<f64>) -> SmolStr {
    match percent {
        Some(value) if value > 0.0 => format_smolstr!("+{value:.2}%"),
        Some(value) => format_smolstr!("{value:.2}%"),
        None => SmolStr::new_static("--"),
    }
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

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let clean = strip_paragraph_markup(lang.text("widget.market_indices.logged_out").as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_selection_notice(lang: &LanguageState) -> NoticeSpec {
    let clean = strip_paragraph_markup(
        lang.text("widget.market_indices.select_at_least_one")
            .as_str(),
    );
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Activity))
}

fn validate_code(code: &str) -> Result<SmolStr, MarketIndicesDataError> {
    if code.is_empty() || code.trim() != code || code.chars().count() > MAX_CODE_CHARS {
        return Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::InvalidCode,
        ));
    }
    Ok(SmolStr::new(code))
}

fn validate_name(value: &str) -> Result<(), MarketIndicesDataError> {
    if value.is_empty() || value.trim() != value || value.chars().count() > MAX_NAME_CHARS {
        return Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::NameFormat,
        ));
    }
    Ok(())
}

fn parse_name(name: LocalizedLabel) -> Result<LocalizedMarketIndexName, MarketIndicesDataError> {
    LocalizedMarketIndexName::new(name.en, name.zh)
}
