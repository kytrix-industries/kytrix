use ahash::AHashSet;
use i18n::t_smol;
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::{
    engine::{ErrorCode, KytrixServiceError, KytrixSessionState, SolanaWalletTransfer},
    solana_wallet::{
        SolanaWalletApiError, SolanaWalletMutationUnknown, SolanaWalletSelection,
        SolanaWalletSelectionsResponse, compare_solana_wallet_selections, solana_wallet_address,
    },
};
use network::transport::error::{TransportError, UpgradeFailure};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui_kit::{controls::AlertTone, kit::IconName};
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const MAX_TRANSFERS: usize = 50;
pub const SOLSCAN_TX_BASE_URL: &str = "https://solscan.io/tx/";
pub const SOLSCAN_ACCOUNT_BASE_URL: &str = "https://solscan.io/account/";

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SolanaAddressValidationError {
    #[error("the Solana wallet address is empty")]
    Empty,
    #[error("the Solana wallet address is not valid canonical Base58")]
    InvalidBase58,
}

impl SolanaAddressValidationError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Empty | Self::InvalidBase58 => lang.text("widget.solana_wallet.invalid_address"),
        }
    }
}

pub fn validate_solana_address(raw: &str) -> Result<SmolStr, SolanaAddressValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SolanaAddressValidationError::Empty);
    }
    solana_wallet_address(trimmed)
        .map(SmolStr::new)
        .ok_or(SolanaAddressValidationError::InvalidBase58)
}

pub fn solscan_tx_url(event_id: &str) -> SmolStr {
    format_smolstr!("{SOLSCAN_TX_BASE_URL}{event_id}")
}

pub fn solscan_account_url(address: &str) -> SmolStr {
    format_smolstr!("{SOLSCAN_ACCOUNT_BASE_URL}{address}")
}

pub fn format_transfer_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            },
        )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferDirection {
    Incoming,
    Outgoing,
    SelfTransfer,
    Observed,
}

impl TransferDirection {
    pub fn resolve(from: &str, to: &str, monitored: &AHashSet<SmolStr>) -> Self {
        let from_monitored = monitored.contains(from);
        let to_monitored = monitored.contains(to);
        match (from_monitored, to_monitored) {
            (true, true) => Self::SelfTransfer,
            (false, true) => Self::Incoming,
            (true, false) => Self::Outgoing,
            (false, false) => Self::Observed,
        }
    }

    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Incoming => "IN",
            Self::Outgoing => "OUT",
            Self::SelfTransfer => "SELF",
            Self::Observed => "TX",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransferFeed {
    items: Vec<SolanaWalletTransfer>,
}

impl TransferFeed {
    pub fn with_capacity() -> Self {
        Self {
            items: Vec::with_capacity(MAX_TRANSFERS),
        }
    }

    pub fn from_items(items: Vec<SolanaWalletTransfer>) -> Self {
        let mut feed = Self::with_capacity();
        for item in items {
            let _ = feed.push(item);
        }
        feed
    }

    pub fn push(&mut self, transfer: SolanaWalletTransfer) -> bool {
        if self
            .items
            .iter()
            .any(|current| current.event_id == transfer.event_id)
        {
            return false;
        }
        let insertion = self.items.iter().position(|current| {
            current.timestamp < transfer.timestamp
                || (current.timestamp == transfer.timestamp
                    && current.event_id.as_str() < transfer.event_id.as_str())
        });
        if self.items.len() >= MAX_TRANSFERS && insertion.is_none() {
            return false;
        }
        if self.items.len() >= MAX_TRANSFERS {
            self.items.pop();
        }
        match insertion {
            Some(index) => self.items.insert(index, transfer),
            None => self.items.push(transfer),
        }
        true
    }

    pub fn items(&self) -> &[SolanaWalletTransfer] {
        &self.items
    }

    pub const fn len(&self) -> usize {
        self.items.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionQuota {
    pub revision: u64,
    pub limit: usize,
}

pub fn extract_solana_wallet_limit(state: &KytrixSessionState) -> usize {
    state
        .entitlements
        .get("solana_wallet_monitoring")
        .and_then(|entitlement| entitlement.value.as_ref())
        .map_or(0, |value| match value {
            proto_types::entitlement_feature_value::Value::Limit(limit) => *limit as usize,
            proto_types::entitlement_feature_value::Value::Enabled(_) => 0,
        })
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SolanaWalletDataError {
    #[error("the confirmed Solana wallet address does not fit the monitored address list")]
    InconsistentSelections,
}

impl SolanaWalletDataError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::InconsistentSelections => {
                lang.text("widget.solana_wallet.inconsistent_selections")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionData {
    pub selections: Vec<SolanaWalletSelection>,
    pub limit: usize,
}

impl SelectionData {
    pub fn from_response(response: SolanaWalletSelectionsResponse) -> Self {
        Self {
            selections: response.selections,
            limit: response.solana_wallet_monitor_address_limit,
        }
    }

    pub fn contains(&self, address: &str) -> bool {
        self.selections
            .iter()
            .any(|current| current.address.as_str() == address)
    }

    pub fn address_set(&self) -> AHashSet<SmolStr> {
        let mut set = AHashSet::with_capacity(self.selections.len());
        for selection in &self.selections {
            set.insert(selection.address.clone());
        }
        set
    }

    pub fn with_added(
        &self,
        requested: &str,
        selection: SolanaWalletSelection,
        effective_limit: usize,
    ) -> Result<Self, SolanaWalletDataError> {
        if selection.address.as_str() != requested
            || self.selections.len() >= effective_limit
            || self.contains(selection.address.as_str())
        {
            return Err(SolanaWalletDataError::InconsistentSelections);
        }
        let mut selections = Vec::with_capacity(self.selections.len() + 1);
        selections.extend(self.selections.iter().cloned());
        selections.push(selection);
        selections.sort_by(compare_solana_wallet_selections);
        Ok(Self {
            selections,
            limit: self.limit,
        })
    }

    pub fn with_deleted(&self, address: &str) -> Self {
        let selections = self
            .selections
            .iter()
            .filter(|current| current.address.as_str() != address)
            .cloned()
            .collect();
        Self {
            selections,
            limit: self.limit,
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum SolanaWalletError {
    #[error("the current account is not entitled to Solana wallet monitoring")]
    EntitlementRequired,
    #[error("the Solana wallet service is unavailable")]
    Unavailable,
    #[error("the Solana wallet service request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the Solana wallet stream failed: {0}")]
    Transport(#[from] TransportError),
    #[error("the Solana wallet API request failed: {0}")]
    Api(SolanaWalletApiError),
}

impl SolanaWalletError {
    pub fn from_service(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }

    pub fn from_api(error: SolanaWalletApiError) -> Self {
        match error {
            SolanaWalletApiError::Service(KytrixServiceError::Server(
                ErrorCode::EntitlementRequired,
            )) => Self::EntitlementRequired,
            other => Self::Api(other),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Service(service) => kytrix_service_error_code(service),
            Self::Transport(_) => "transport",
            Self::Api(api) => solana_api_error_code(api),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::Service(service) => localize_kytrix_service_error(service, lang),
            Self::Transport(transport) => localize_transport_error(transport, lang),
            Self::Api(api) => localize_solana_api_error(api, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectionFeedback {
    Added,
    Validation(SolanaAddressValidationError),
    Duplicate,
    QuotaFull,
    Rejected(SolanaWalletApiError),
    Unknown(SolanaWalletMutationUnknown),
    Inconsistent(SolanaWalletDataError),
    Service(SolanaWalletError),
}

impl SelectionFeedback {
    pub const fn tone(&self) -> AlertTone {
        match self {
            Self::Added => AlertTone::Success,
            Self::Duplicate | Self::QuotaFull | Self::Unknown(_) => AlertTone::Warning,
            Self::Validation(_) | Self::Rejected(_) | Self::Inconsistent(_) | Self::Service(_) => {
                AlertTone::Danger
            }
        }
    }

    pub const fn is_validation_error(&self) -> bool {
        matches!(self, Self::Validation(_))
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Added => lang.text("widget.solana_wallet.add_success"),
            Self::Validation(err) => err.localized_message(lang),
            Self::Duplicate | Self::QuotaFull => lang.text("widget.solana_wallet.conflict"),
            Self::Rejected(err) => localize_solana_api_error(err, lang),
            Self::Unknown(unknown) => localize_mutation_unknown(unknown, lang),
            Self::Inconsistent(err) => err.localized_message(lang),
            Self::Service(err) => err.localized_message(lang),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SolanaWalletWarm {
    pub account_id: SmolStr,
    pub selections: Option<SelectionData>,
    pub session_quota: Option<SessionQuota>,
    pub transfers: Vec<SolanaWalletTransfer>,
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
    let clean = strip_paragraph_markup(lang.text("widget.solana_wallet.logged_out").as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_addresses_notice(lang: &LanguageState) -> NoticeSpec {
    let clean = strip_paragraph_markup(lang.text("widget.solana_wallet.empty_addresses").as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Wallet))
}

const fn solana_api_error_code(error: &SolanaWalletApiError) -> &'static str {
    match error {
        SolanaWalletApiError::InvalidAddress => "invalid_address",
        SolanaWalletApiError::Conflict => "conflict",
        SolanaWalletApiError::NotFound => "not_found",
        SolanaWalletApiError::Unavailable => "unavailable",
        SolanaWalletApiError::Authentication => "authentication",
        SolanaWalletApiError::Network(_) => "network",
        SolanaWalletApiError::Service(service) => kytrix_service_error_code(service),
        SolanaWalletApiError::Transport(_) => "transport",
        SolanaWalletApiError::Protocol(_) => "protocol",
        SolanaWalletApiError::ResponseTooLarge => "response_too_large",
        SolanaWalletApiError::InvalidResponse => "invalid_response",
        SolanaWalletApiError::Server(_) => "server",
        SolanaWalletApiError::Timeout => "timeout",
        SolanaWalletApiError::Closed => "closed",
        SolanaWalletApiError::AccountChanged => "account_changed",
        SolanaWalletApiError::NotReady => "not_ready",
    }
}

pub fn localize_solana_api_error(error: &SolanaWalletApiError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        SolanaWalletApiError::InvalidAddress => lang.text("widget.solana_wallet.invalid_address"),
        SolanaWalletApiError::Conflict => lang.text("widget.solana_wallet.conflict"),
        SolanaWalletApiError::NotFound => lang.text("widget.solana_wallet.not_found"),
        SolanaWalletApiError::Unavailable => lang.text("widget.solana_wallet.unavailable"),
        SolanaWalletApiError::Authentication => {
            lang.text("widget.solana_wallet.authentication_failed")
        }
        SolanaWalletApiError::Network(detail) => {
            t_smol!(translate, "error.solana_wallet.network", detail = detail)
        }
        SolanaWalletApiError::Service(service) => localize_kytrix_service_error(service, lang),
        SolanaWalletApiError::Transport(transport) => localize_transport_error(transport, lang),
        SolanaWalletApiError::Protocol(detail) => {
            t_smol!(translate, "error.solana_wallet.protocol", detail = detail)
        }
        SolanaWalletApiError::ResponseTooLarge => {
            lang.text("error.solana_wallet.response_too_large")
        }
        SolanaWalletApiError::InvalidResponse => lang.text("error.solana_wallet.invalid_response"),
        SolanaWalletApiError::Server(status) => {
            let code = status.as_u16();
            t_smol!(translate, "error.solana_wallet.server", status = code)
        }
        SolanaWalletApiError::Timeout => lang.text("error.solana_wallet.timeout"),
        SolanaWalletApiError::Closed => lang.text("error.solana_wallet.closed"),
        SolanaWalletApiError::AccountChanged => lang.text("error.solana_wallet.account_changed"),
        SolanaWalletApiError::NotReady => lang.text("error.solana_wallet.not_ready"),
    }
}

fn localize_mutation_unknown(error: &SolanaWalletMutationUnknown, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        SolanaWalletMutationUnknown::Timeout => lang.text("error.mutation.timeout"),
        SolanaWalletMutationUnknown::Transport => lang.text("error.mutation.transport"),
        SolanaWalletMutationUnknown::ResponseLost => lang.text("error.mutation.response_lost"),
        SolanaWalletMutationUnknown::InvalidResponse => {
            lang.text("error.mutation.invalid_response")
        }
        SolanaWalletMutationUnknown::Server(status) => {
            let code = status.as_u16();
            t_smol!(translate, "error.mutation.server", status = code)
        }
        SolanaWalletMutationUnknown::AccountChanged => lang.text("error.mutation.account_changed"),
        SolanaWalletMutationUnknown::ServiceClosed => lang.text("error.mutation.service_closed"),
    }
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
