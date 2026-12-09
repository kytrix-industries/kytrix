use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use i18n::{language::codes::LanguageCode, t_smol};
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::engine::{
    ErrorCode, FinancialIndexEvent, FinancialIndexTopic, KytrixServiceError, KytrixSessionState,
};
use network::transport::error::{TransportError, UpgradeFailure};
use serde::{Deserialize, Deserializer, Serialize};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui_kit::kit::IconName;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const MAX_SELECTED_INDICES: usize = 256;
pub const MAX_MANIFEST_CATEGORIES: usize = 256;
pub const MAX_MANIFEST_INDICES: usize = 4_096;
pub const MAX_CODE_CHARS: usize = 64;
pub const MAX_NAME_CHARS: usize = 120;

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FinancialIndexDataError {
    #[error("the selection holds more than {limit} indices")]
    SelectionCapacity { limit: usize },
    #[error("the manifest holds more than {limit} entries")]
    ManifestCapacity { limit: usize },
    #[error("invalid index data: {0}")]
    Invalid(FinancialIndexInvalidReason),
}

impl FinancialIndexDataError {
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
            Self::SelectionCapacity { limit } => t_smol!(
                translate,
                "error.financial_index.selection_capacity",
                limit = limit
            ),
            Self::ManifestCapacity { limit } => t_smol!(
                translate,
                "error.financial_index.manifest_too_large",
                limit = limit
            ),
            Self::Invalid(reason) => reason.localized_message(lang),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FinancialIndexInvalidReason {
    #[error("the manifest carries an invalid code")]
    InvalidCode,
    #[error("the manifest repeats the category {code}")]
    DuplicateCategory { code: SmolStr },
    #[error("the manifest repeats the index {code}")]
    DuplicateFinancialIndex { code: SmolStr },
    #[error("index {index} references the undefined category {category}")]
    UnknownCategory { index: SmolStr, category: SmolStr },
    #[error("a manifest entry has no name")]
    MissingName,
    #[error("a name must be 1 to {MAX_NAME_CHARS} characters without surrounding whitespace")]
    NameFormat,
}

impl FinancialIndexInvalidReason {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidCode => "invalid_code",
            Self::DuplicateCategory { .. } => "duplicate_category",
            Self::DuplicateFinancialIndex { .. } => "duplicate_index",
            Self::UnknownCategory { .. } => "unknown_category",
            Self::MissingName => "missing_name",
            Self::NameFormat => "name_format",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::InvalidCode => lang.text("error.financial_index.invalid_code"),
            Self::DuplicateCategory { code } => t_smol!(
                translate,
                "error.financial_index.duplicate_category",
                code = code
            ),
            Self::DuplicateFinancialIndex { code } => t_smol!(
                translate,
                "error.financial_index.duplicate_index",
                code = code
            ),
            Self::UnknownCategory { index, category } => t_smol!(
                translate,
                "error.financial_index.unknown_category",
                index = index,
                category = category
            ),
            Self::MissingName => lang.text("error.financial_index.missing_name"),
            Self::NameFormat => t_smol!(
                translate,
                "error.financial_index.name_format",
                limit = MAX_NAME_CHARS
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FinancialIndexError {
    #[error("the current account is not entitled to Financial Index")]
    EntitlementRequired,
    #[error("the Financial Index service is unavailable")]
    Unavailable,
    #[error("the selection exceeds the financial index limit")]
    IndexLimit { limit: Option<u32> },
    #[error("the Financial Index service request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the Financial Index stream failed: {0}")]
    Transport(#[from] TransportError),
    #[error("the Financial Index data was invalid: {0}")]
    Data(#[from] FinancialIndexDataError),
}

impl FinancialIndexError {
    pub fn from_service(error: KytrixServiceError, limit: Option<u32>) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            KytrixServiceError::Server(ErrorCode::FinancialIndexTopicLimitExceeded) => {
                Self::IndexLimit { limit }
            }
            other => Self::Service(other),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::IndexLimit { .. } => "index_limit",
            Self::Data(data) => data.code(),
            Self::Transport(_) => "transport",
            Self::Service(service) => kytrix_service_error_code(service),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::IndexLimit { limit: Some(limit) } => {
                if *limit == 1 {
                    t_smol!(
                        translate,
                        "error.financial_index.index_limit_one",
                        limit = limit
                    )
                } else {
                    t_smol!(
                        translate,
                        "error.financial_index.index_limit",
                        limit = limit
                    )
                }
            }
            Self::IndexLimit { limit: None } => {
                lang.text("error.financial_index.index_limit_unknown")
            }
            Self::Data(data) => data.localized_message(lang),
            Self::Transport(transport) => localize_transport_error(transport, lang),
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

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct LocalizedFinancialIndexName {
    #[serde(rename = "en")]
    pub en: SmolStr,
    #[serde(rename = "zh")]
    pub zh: SmolStr,
}

impl LocalizedFinancialIndexName {
    pub fn new(en: SmolStr, zh: SmolStr) -> Result<Self, FinancialIndexDataError> {
        let name = Self { en, zh };
        name.validate()?;
        Ok(name)
    }

    pub fn get(&self, language: LanguageCode) -> &str {
        match language {
            LanguageCode::ZhCn => &self.zh,
            _ => &self.en,
        }
    }

    pub fn validate(&self) -> Result<(), FinancialIndexDataError> {
        validate_name(&self.en)?;
        validate_name(&self.zh)
    }
}

impl<'de> Deserialize<'de> for LocalizedFinancialIndexName {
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
pub struct SelectedFinancialIndex {
    #[serde(rename = "topic")]
    pub topic: FinancialIndexTopic,
    #[serde(rename = "name")]
    pub name: LocalizedFinancialIndexName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexCategory {
    pub code: SmolStr,
    pub name: LocalizedFinancialIndexName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexDescriptor {
    pub index: SelectedFinancialIndex,
    pub category: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexCatalog {
    pub categories: Arc<[FinancialIndexCategory]>,
    pub indices: Arc<[FinancialIndexDescriptor]>,
}

impl FinancialIndexCatalog {
    pub fn descriptors_for(
        &self,
        category: Option<&SmolStr>,
        filter: Option<&str>,
    ) -> Vec<FinancialIndexDescriptor> {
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
        selected: &AHashSet<FinancialIndexTopic>,
    ) -> usize {
        self.indices
            .iter()
            .filter(|descriptor| {
                &descriptor.category == category && selected.contains(&descriptor.index.topic)
            })
            .count()
    }
}

fn matches_filter(descriptor: &FinancialIndexDescriptor, needle: &str) -> bool {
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
pub enum FinancialIndexDirection {
    Down,
    Flat,
    Up,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinancialIndexQuote {
    pub latest: u32,
    pub open: u32,
    pub is_trading: bool,
    pub timestamp: i64,
}

impl FinancialIndexQuote {
    pub const fn change(self) -> i64 {
        self.latest as i64 - self.open as i64
    }

    pub fn change_percent(self) -> Option<f64> {
        (self.open != 0).then(|| self.change() as f64 * 100.0 / f64::from(self.open))
    }

    pub const fn direction(self) -> FinancialIndexDirection {
        if self.latest < self.open {
            FinancialIndexDirection::Down
        } else if self.latest > self.open {
            FinancialIndexDirection::Up
        } else {
            FinancialIndexDirection::Flat
        }
    }

    pub const fn from_event(event: &FinancialIndexEvent) -> Self {
        Self {
            latest: event.last_price,
            open: event.open_price,
            is_trading: event.is_trading,
            timestamp: event.timestamp,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialIndexWarm {
    pub account_id: SmolStr,
    pub catalog: Option<FinancialIndexCatalog>,
    pub limit: Option<u32>,
    pub quotes: AHashMap<FinancialIndexTopic, FinancialIndexQuote>,
    pub selection_topics: Vec<FinancialIndexTopic>,
}

pub fn prepare_catalog(
    manifest: proto_types::FinancialIndices,
) -> Result<FinancialIndexCatalog, FinancialIndexDataError> {
    if manifest.categories.len() > MAX_MANIFEST_CATEGORIES {
        return Err(FinancialIndexDataError::ManifestCapacity {
            limit: MAX_MANIFEST_CATEGORIES,
        });
    }
    if manifest.indices.len() > MAX_MANIFEST_INDICES {
        return Err(FinancialIndexDataError::ManifestCapacity {
            limit: MAX_MANIFEST_INDICES,
        });
    }

    let mut category_codes = AHashSet::with_capacity(manifest.categories.len());
    let mut categories = Vec::with_capacity(manifest.categories.len());
    for category in manifest.categories {
        let code = validate_code(&category.code)?;
        if !category_codes.insert(code.clone()) {
            return Err(FinancialIndexDataError::Invalid(
                FinancialIndexInvalidReason::DuplicateCategory { code },
            ));
        }
        categories.push(FinancialIndexCategory {
            code,
            name: parse_name(category.name)?,
        });
    }

    let mut index_codes = AHashSet::with_capacity(manifest.indices.len());
    let mut indices = Vec::with_capacity(manifest.indices.len());
    for index in manifest.indices {
        validate_code(&index.request_code)?;
        let topic = FinancialIndexTopic::from_code(&index.code).ok_or(
            FinancialIndexDataError::Invalid(FinancialIndexInvalidReason::InvalidCode),
        )?;
        if !index_codes.insert(topic.clone()) {
            return Err(FinancialIndexDataError::Invalid(
                FinancialIndexInvalidReason::DuplicateFinancialIndex {
                    code: SmolStr::new(topic.code()),
                },
            ));
        }
        let category = validate_code(&index.category)?;
        if !category_codes.contains(&category) {
            return Err(FinancialIndexDataError::Invalid(
                FinancialIndexInvalidReason::UnknownCategory {
                    index: SmolStr::new(topic.code()),
                    category,
                },
            ));
        }
        indices.push(FinancialIndexDescriptor {
            index: SelectedFinancialIndex {
                topic,
                name: parse_name(index.name)?,
            },
            category,
        });
    }

    Ok(FinancialIndexCatalog {
        categories: categories.into(),
        indices: indices.into(),
    })
}

pub fn normalize_selection(
    selection: &[SelectedFinancialIndex],
) -> Result<Vec<SelectedFinancialIndex>, FinancialIndexDataError> {
    if selection.len() > MAX_SELECTED_INDICES {
        return Err(FinancialIndexDataError::SelectionCapacity {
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
    selection: &[SelectedFinancialIndex],
    catalog: &FinancialIndexCatalog,
) -> (Vec<SelectedFinancialIndex>, bool) {
    let mut by_topic: AHashMap<&str, &SelectedFinancialIndex> =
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

pub fn extract_session_limit(state: &KytrixSessionState) -> u32 {
    state
        .entitlements
        .get("financial_indices")
        .and_then(|entitlement| entitlement.value.as_ref())
        .map_or(0, |value| match value {
            proto_types::entitlement_feature_value::Value::Limit(limit) => *limit,
            proto_types::entitlement_feature_value::Value::Enabled(_) => 0,
        })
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
    let clean = strip_paragraph_markup(lang.text("widget.financial_index.logged_out").as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_selection_notice(lang: &LanguageState) -> NoticeSpec {
    let clean = strip_paragraph_markup(
        lang.text("widget.financial_index.select_at_least_one")
            .as_str(),
    );
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Activity))
}

fn validate_code(code: &str) -> Result<SmolStr, FinancialIndexDataError> {
    if code.is_empty() || code.trim() != code || code.chars().count() > MAX_CODE_CHARS {
        return Err(FinancialIndexDataError::Invalid(
            FinancialIndexInvalidReason::InvalidCode,
        ));
    }
    Ok(SmolStr::new(code))
}

fn validate_name(value: &str) -> Result<(), FinancialIndexDataError> {
    if value.is_empty() || value.trim() != value || value.chars().count() > MAX_NAME_CHARS {
        return Err(FinancialIndexDataError::Invalid(
            FinancialIndexInvalidReason::NameFormat,
        ));
    }
    Ok(())
}

fn parse_name(
    name: Option<proto_types::FinancialIndexLocalizedName>,
) -> Result<LocalizedFinancialIndexName, FinancialIndexDataError> {
    let name = name.ok_or(FinancialIndexDataError::Invalid(
        FinancialIndexInvalidReason::MissingName,
    ))?;
    LocalizedFinancialIndexName::new(SmolStr::new(name.en), SmolStr::new(name.zh))
}

const fn kytrix_service_error_code(service: &KytrixServiceError) -> &'static str {
    match service {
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

fn localize_transport_error(error: &TransportError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        TransportError::ProxyConfiguration => lang.text("error.transport.proxy"),
        TransportError::HttpClientConfiguration => lang.text("error.transport.http_client"),
        TransportError::ClientPoolUnavailable => lang.text("error.transport.client_pool"),
        TransportError::RequestTimedOut => lang.text("error.transport.timeout"),
        TransportError::ResponseReadFailed => lang.text("error.transport.response_read"),
        TransportError::ResponseBodyTooLarge { limit } => {
            t_smol!(
                translate,
                "error.transport.response_too_large",
                limit = limit
            )
        }
        TransportError::Cancelled => lang.text("error.transport.cancelled"),
        TransportError::Disconnected => lang.text("error.transport.disconnected"),
        TransportError::SlowSubscriber => lang.text("error.transport.slow_subscriber"),
        TransportError::RouteChanged => lang.text("error.transport.route_changed"),
        TransportError::CredentialChanged => lang.text("error.transport.credential_changed"),
        TransportError::ResyncFailed => lang.text("error.transport.resync_failed"),
        TransportError::Protocol { operation } => {
            t_smol!(translate, "error.transport.protocol", operation = operation)
        }
        TransportError::SubscriptionRejected { code, message } => t_smol!(
            translate,
            "error.transport.rejected",
            code = code,
            message = message
        ),
        TransportError::Closed => lang.text("error.transport.closed"),
        TransportError::InvalidSubscriptionCapacity => {
            lang.text("error.transport.invalid_capacity")
        }
        TransportError::InvalidWebSocketEndpoint => {
            lang.text("error.transport.invalid_websocket_endpoint")
        }
        TransportError::WebSocketConnect { failure } => {
            let cause = localize_upgrade_failure(failure, lang);
            t_smol!(
                translate,
                "error.transport.websocket_connect",
                cause = cause
            )
        }
        TransportError::WebSocketIo => lang.text("error.transport.websocket_io"),
    }
}

fn localize_upgrade_failure(failure: &UpgradeFailure, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match failure {
        UpgradeFailure::Timeout => lang.text("error.upgrade.timeout"),
        UpgradeFailure::Transport { detail } => {
            t_smol!(translate, "error.upgrade.transport", detail = detail)
        }
        UpgradeFailure::Rejected { status } => {
            t_smol!(translate, "error.upgrade.rejected", status = status)
        }
        UpgradeFailure::Handshake { detail } => {
            t_smol!(translate, "error.upgrade.handshake", detail = detail)
        }
    }
}
