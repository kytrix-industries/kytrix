use std::{fmt, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::{error::LocalizedError as _, stream::StreamCloseReason, time::UnixMillis};
use i18n::{locale::Locale, t};
use kytrix_model::{
    domains::{
        LocalizedLabel, MarketIndexQuote as ModelMarketIndexQuote,
        MarketIndicesCatalog as ModelMarketIndicesCatalog,
    },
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
            KytrixError::QuotaExceeded => Self::IndexLimit { limit },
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
    pub revision: u64,
    pub categories: Arc<[MarketIndexCategory]>,
    pub indices: Arc<[MarketIndexDescriptor]>,
}

impl MarketIndicesCatalog {
    pub fn category_of(&self, topic: &MarketIndexTopic) -> Option<&str> {
        self.indices
            .iter()
            .find(|descriptor| &descriptor.index.topic == topic)
            .map(|descriptor| descriptor.category.as_str())
    }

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarketIndexQuote {
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub change_pct: f64,
    pub is_trading: bool,
    pub timestamp: UnixMillis,
}

impl MarketIndexQuote {
    pub fn change(self) -> f64 {
        let baseline = if self.prev_close_price > 0.0 {
            self.prev_close_price
        } else if self.open_price > 0.0 {
            self.open_price
        } else {
            return 0.0;
        };
        self.last_price - baseline
    }

    pub fn change_percent(self) -> Option<f64> {
        (self.change_pct.is_finite()
            && (self.prev_close_price > 0.0 || self.open_price > 0.0 || self.change_pct != 0.0))
            .then_some(self.change_pct)
    }

    pub fn direction(self) -> MarketIndexDirection {
        let delta = self.change();
        if delta < 0.0 {
            MarketIndexDirection::Down
        } else if delta > 0.0 {
            MarketIndexDirection::Up
        } else if self.change_pct < 0.0 {
            MarketIndexDirection::Down
        } else if self.change_pct > 0.0 {
            MarketIndexDirection::Up
        } else {
            MarketIndexDirection::Flat
        }
    }

    pub fn from_wire(tick: &ModelMarketIndexQuote) -> Option<Self> {
        if !(tick.last_price.is_finite()
            && tick.open_price.is_finite()
            && tick.high_price.is_finite()
            && tick.low_price.is_finite()
            && tick.prev_close_price.is_finite()
            && tick.change_pct.is_finite())
        {
            return None;
        }
        Some(Self {
            last_price: tick.last_price,
            open_price: tick.open_price,
            high_price: tick.high_price,
            low_price: tick.low_price,
            prev_close_price: tick.prev_close_price,
            change_pct: tick.change_pct,
            is_trading: tick.is_trading,
            timestamp: tick.timestamp_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarketIndicesWarm {
    pub account_id: SmolStr,
    pub catalog: Option<MarketIndicesCatalog>,
    pub limit: Option<u32>,
    pub quotes: AHashMap<MarketIndexTopic, MarketIndexQuote>,
    pub selection_topics: Vec<MarketIndexTopic>,
}

pub fn prepare_catalog(
    manifest: ModelMarketIndicesCatalog,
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
        revision: manifest.revision,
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

pub const fn extract_session_limit(state: &SessionEntitlements) -> u32 {
    state.features.market_indices
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QuoteAssetClass {
    FxNonJpy,
    FxJpy,
    Yield,
    Crypto,
    Standard,
}

fn classify_asset(code: &str, category: Option<&str>) -> QuoteAssetClass {
    let upper_code = code.to_ascii_uppercase();
    if let Some(cat) = category {
        let lower_cat = cat.to_ascii_lowercase();
        if lower_cat.contains("fx") || lower_cat.contains("forex") || lower_cat.contains("currenc")
        {
            return if upper_code.contains("JPY") {
                QuoteAssetClass::FxJpy
            } else {
                QuoteAssetClass::FxNonJpy
            };
        }
        if lower_cat.contains("yield")
            || lower_cat.contains("bond")
            || lower_cat.contains("rate")
            || lower_cat.contains("treasury")
            || lower_cat.contains("fixed_income")
        {
            return QuoteAssetClass::Yield;
        }
        if lower_cat.contains("crypto") {
            return QuoteAssetClass::Crypto;
        }
    }

    if is_fx_code(&upper_code) {
        return if upper_code.contains("JPY") {
            QuoteAssetClass::FxJpy
        } else {
            QuoteAssetClass::FxNonJpy
        };
    }
    if is_yield_code(&upper_code) {
        return QuoteAssetClass::Yield;
    }
    QuoteAssetClass::Standard
}

fn is_fx_code(upper: &str) -> bool {
    let clean: String = upper.chars().filter(char::is_ascii_alphabetic).collect();
    if clean.len() != 6 {
        return false;
    }
    const CURRENCIES: [&str; 12] = [
        "USD", "EUR", "GBP", "JPY", "CHF", "CAD", "AUD", "NZD", "CNH", "CNY", "HKD", "SGD",
    ];
    let (base, quote) = clean.split_at(3);
    CURRENCIES.contains(&base) && CURRENCIES.contains(&quote)
}

fn is_yield_code(upper: &str) -> bool {
    if matches!(upper, "TNX" | "TYX" | "FVX" | "IRX") {
        return true;
    }
    let has_tenor_suffix = upper.ends_with("Y") || upper.ends_with("YR");
    let has_digit = upper.bytes().any(|b| b.is_ascii_digit());
    has_tenor_suffix
        && has_digit
        && (upper.starts_with("US")
            || upper.starts_with("DE")
            || upper.starts_with("UK")
            || upper.starts_with("GB")
            || upper.starts_with("JP")
            || upper.starts_with("CN")
            || upper.starts_with("FR"))
}

fn inferred_precision(value: f64, min_decimals: usize, max_decimals: usize) -> usize {
    if !value.is_finite() {
        return min_decimals;
    }
    let scale = 10_f64.powi(max_decimals as i32);
    let rounded = (value.abs() * scale).round() as u64;
    let mut decimals = max_decimals;
    let mut rem = rounded;
    while decimals > min_decimals && rem.is_multiple_of(10) {
        rem /= 10;
        decimals -= 1;
    }
    decimals
}

pub fn price_decimals(code: &str, category: Option<&str>, value: f64) -> usize {
    match classify_asset(code, category) {
        QuoteAssetClass::FxNonJpy => 4,
        QuoteAssetClass::FxJpy => 3,
        QuoteAssetClass::Yield => inferred_precision(value, 3, 4),
        QuoteAssetClass::Crypto => {
            let abs_val = value.abs();
            if abs_val > 0.0 && abs_val < 1.0 {
                4
            } else if abs_val > 0.0 && abs_val < 10.0 {
                3
            } else {
                2
            }
        }
        QuoteAssetClass::Standard => {
            if value.abs() < 20.0 {
                inferred_precision(value, 2, 4)
            } else {
                2
            }
        }
    }
}

pub fn format_price(code: &str, category: Option<&str>, value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let decimals = price_decimals(code, category, value);
    let normalized = if value.abs() < 0.5 * 10_f64.powi(-(decimals as i32)) {
        0.0
    } else {
        value
    };
    format_smolstr!("{normalized:.decimals$}")
}

pub fn format_signed_change(
    code: &str,
    category: Option<&str>,
    quote: MarketIndexQuote,
) -> SmolStr {
    let delta = quote.change();
    if !delta.is_finite() {
        return SmolStr::new_static("--");
    }
    let decimals = price_decimals(code, category, quote.last_price)
        .max(inferred_precision(delta, 2, 4))
        .min(4);
    let threshold = 0.5 * 10_f64.powi(-(decimals as i32));
    if delta.abs() < threshold {
        return format_smolstr!("{:.decimals$}", 0.0);
    }
    if delta > 0.0 {
        format_smolstr!("+{delta:.decimals$}")
    } else {
        format_smolstr!("{delta:.decimals$}")
    }
}

pub fn format_percent(percent: Option<f64>) -> SmolStr {
    match percent {
        Some(value) if value.is_finite() => {
            if value.abs() < 0.005 {
                SmolStr::new_static("0.00%")
            } else if value > 0.0 {
                format_smolstr!("+{value:.2}%")
            } else {
                format_smolstr!("{value:.2}%")
            }
        }
        _ => SmolStr::new_static("--"),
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
