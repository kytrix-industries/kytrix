use std::{collections::VecDeque, sync::Arc};

use ahash::AHashSet;
use i18n::t_smol;
use kytrix_proto::types::v1 as proto_types;
use kytrix_service_provider::service::{
    engine::{ErrorCode, EthereumWalletTransfer, KytrixServiceError, KytrixSessionState},
    ethereum_wallet::{
        EthereumWalletApiError, EthereumWalletMutationUnknown, EthereumWalletSelection,
        EthereumWalletSelectionsResponse, compare_ethereum_wallet_selections,
        ethereum_wallet_address,
    },
};
use network::transport::error::TransportError;
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui_kit::kit::IconName;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const MAX_TRANSFERS: usize = 50;
pub const ETHEREUM_WALLET_ENTITLEMENT_KEY: &str = "ethereum_wallet_monitoring";
const TX_HASH_LEN: usize = 66;

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum AddressValidationError {
    #[error("the Ethereum wallet address is empty")]
    Empty,
    #[error("the Ethereum wallet address is invalid")]
    InvalidFormat,
}

impl AddressValidationError {
    pub fn localized_message(self, lang: &LanguageState) -> SmolStr {
        let _ = self;
        lang.text("widget.ethereum_wallet.invalid_address")
    }
}

pub fn canonicalize_ethereum_address(input: &str) -> Result<SmolStr, AddressValidationError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AddressValidationError::Empty);
    }
    let Some(hex_body) = trimmed.strip_prefix("0x") else {
        return Err(AddressValidationError::InvalidFormat);
    };
    if hex_body.len() != 40 || !hex_body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AddressValidationError::InvalidFormat);
    }
    let canonical = format_smolstr!("0x{}", hex_body.to_ascii_lowercase());
    if ethereum_wallet_address(&canonical).is_none() {
        return Err(AddressValidationError::InvalidFormat);
    }
    Ok(canonical)
}

pub fn extract_session_limit(state: &KytrixSessionState) -> u32 {
    state
        .entitlements
        .get(ETHEREUM_WALLET_ENTITLEMENT_KEY)
        .and_then(|entitlement| entitlement.value.as_ref())
        .map_or(0, |value| match value {
            proto_types::entitlement_feature_value::Value::Limit(limit) => *limit,
            proto_types::entitlement_feature_value::Value::Enabled(_) => 0,
        })
}

pub fn explorer_url_for_address(address: &str) -> SmolStr {
    format_smolstr!("https://etherscan.io/address/{address}")
}

pub fn extract_tx_hash(event_id: &str) -> Option<SmolStr> {
    for segment in event_id.split(':') {
        let trimmed = segment.trim();
        if trimmed.len() == TX_HASH_LEN
            && let Some(hex) = trimmed.strip_prefix("0x")
            && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Some(format_smolstr!("0x{}", hex.to_ascii_lowercase()));
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferDirection {
    Incoming,
    Outgoing,
    Internal,
    Transfer,
}

impl TransferDirection {
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Incoming => "IN",
            Self::Outgoing => "OUT",
            Self::Internal => "SELF",
            Self::Transfer => "TX",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferItem {
    pub event_id: SmolStr,
    pub timestamp: i64,
    pub from_address: SmolStr,
    pub to_address: SmolStr,
    pub amount: SmolStr,
    pub token_symbol: SmolStr,
}

impl TransferItem {
    pub fn from_transfer(transfer: EthereumWalletTransfer) -> Self {
        Self {
            event_id: transfer.event_id,
            timestamp: transfer.timestamp,
            from_address: transfer.from_address,
            to_address: transfer.to_address,
            amount: transfer.amount,
            token_symbol: transfer.token_symbol,
        }
    }

    pub fn formatted_amount(&self) -> SmolStr {
        format_smolstr!("{} {}", self.amount, self.token_symbol)
    }

    pub fn formatted_time(&self, zone: UtcOffset) -> SmolStr {
        format_time(self.timestamp, zone)
    }

    pub fn direction(&self, monitored: &AHashSet<SmolStr>) -> TransferDirection {
        let from_watched = monitored.contains(&self.from_address);
        let to_watched = monitored.contains(&self.to_address);
        match (from_watched, to_watched) {
            (false, true) => TransferDirection::Incoming,
            (true, false) => TransferDirection::Outgoing,
            (true, true) => TransferDirection::Internal,
            (false, false) => TransferDirection::Transfer,
        }
    }

    pub fn primary_address(&self, monitored: &AHashSet<SmolStr>) -> &SmolStr {
        if monitored.contains(&self.from_address) {
            &self.from_address
        } else if monitored.contains(&self.to_address) {
            &self.to_address
        } else {
            &self.from_address
        }
    }

    pub fn explorer_url(&self, monitored: &AHashSet<SmolStr>) -> SmolStr {
        if let Some(tx_hash) = extract_tx_hash(&self.event_id) {
            format_smolstr!("https://etherscan.io/tx/{tx_hash}")
        } else {
            explorer_url_for_address(self.primary_address(monitored))
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TransferFeed {
    items: VecDeque<Arc<TransferItem>>,
}

impl TransferFeed {
    pub fn new() -> Self {
        Self {
            items: VecDeque::with_capacity(MAX_TRANSFERS),
        }
    }

    pub fn from_items(items: Vec<Arc<TransferItem>>) -> Self {
        let mut feed = Self::new();
        for item in items.into_iter().take(MAX_TRANSFERS) {
            feed.push_item(item);
        }
        feed
    }

    pub fn push(&mut self, transfer: EthereumWalletTransfer) -> Option<usize> {
        self.push_item(Arc::new(TransferItem::from_transfer(transfer)))
    }

    pub fn push_item(&mut self, item: Arc<TransferItem>) -> Option<usize> {
        if self
            .items
            .iter()
            .any(|current| current.event_id == item.event_id)
        {
            return None;
        }
        let insertion = self.items.iter().position(|current| {
            current.timestamp < item.timestamp
                || (current.timestamp == item.timestamp
                    && current.event_id.as_str() < item.event_id.as_str())
        });
        if self.items.len() == MAX_TRANSFERS && insertion.is_none() {
            return None;
        }
        if self.items.len() == MAX_TRANSFERS {
            self.items.pop_back();
        }
        let index = match insertion {
            Some(index) => {
                self.items.insert(index, item);
                index
            }
            None => {
                let index = self.items.len();
                self.items.push_back(item);
                index
            }
        };
        Some(index)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&Arc<TransferItem>> {
        self.items.get(index)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn to_vec(&self) -> Vec<Arc<TransferItem>> {
        self.items.iter().cloned().collect()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionData {
    selections: Arc<[EthereumWalletSelection]>,
    limit: usize,
}

impl SelectionData {
    pub fn from_response(response: EthereumWalletSelectionsResponse) -> Self {
        Self {
            selections: response.selections.into(),
            limit: response.ethereum_wallet_monitor_address_limit,
        }
    }

    pub fn selections(&self) -> &[EthereumWalletSelection] {
        &self.selections
    }

    pub fn len(&self) -> usize {
        self.selections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selections.is_empty()
    }

    pub const fn limit(&self) -> usize {
        self.limit
    }

    pub fn contains(&self, address: &str) -> bool {
        self.selections
            .iter()
            .any(|selection| selection.address == address)
    }

    pub fn address_set(&self) -> AHashSet<SmolStr> {
        let mut set = AHashSet::with_capacity(self.selections.len());
        for selection in self.selections.iter() {
            set.insert(selection.address.clone());
        }
        set
    }

    pub fn with_added(
        &self,
        requested: &str,
        selection: EthereumWalletSelection,
        effective_limit: usize,
    ) -> Result<Self, SelectionDataError> {
        if selection.address != requested
            || self.selections.len() >= effective_limit
            || self.contains(&selection.address)
        {
            return Err(SelectionDataError::InconsistentSelections);
        }
        let mut next = Vec::with_capacity(self.selections.len() + 1);
        next.extend(self.selections.iter().cloned());
        next.push(selection);
        next.sort_by(compare_ethereum_wallet_selections);
        Ok(Self {
            selections: next.into(),
            limit: self.limit,
        })
    }

    pub fn with_deleted(&self, address: &str) -> Self {
        let next: Vec<EthereumWalletSelection> = self
            .selections
            .iter()
            .filter(|current| current.address != address)
            .cloned()
            .collect();
        if next.len() == self.selections.len() {
            return self.clone();
        }
        Self {
            selections: next.into(),
            limit: self.limit,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SelectionDataError {
    #[error("the confirmed Ethereum wallet address does not fit the list it was added to")]
    InconsistentSelections,
}

#[derive(Clone, Debug)]
pub struct EthereumWalletWarm {
    pub account_id: SmolStr,
    pub selections: Option<SelectionData>,
    pub session_limit: Option<u32>,
    pub session_limit_override: Option<u32>,
    pub transfers: Vec<Arc<TransferItem>>,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EthereumWalletError {
    #[error("the current account is not entitled to Ethereum wallet monitoring")]
    EntitlementRequired,
    #[error("the Ethereum wallet stream is unavailable")]
    Unavailable,
    #[error("the Ethereum wallet service failed: {0}")]
    Service(KytrixServiceError),
    #[error("the Ethereum wallet transport failed: {0}")]
    Transport(TransportError),
    #[error("the Ethereum wallet API failed: {0}")]
    Api(EthereumWalletApiError),
}

impl EthereumWalletError {
    pub fn from_service(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }

    pub fn from_api(error: EthereumWalletApiError) -> Self {
        match error {
            EthereumWalletApiError::Service(KytrixServiceError::Server(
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
            Self::Service(service) => service_error_code(service),
            Self::Transport(_) => "transport",
            Self::Api(api) => api_error_code(api),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("widget.ethereum_wallet.stream_unavailable"),
            Self::Service(service) => localize_kytrix_service_error(service, lang),
            Self::Transport(transport) => localize_transport_error(transport, lang),
            Self::Api(api) => localize_api_error(api, lang),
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
pub enum DialogError {
    InvalidAddress,
    Duplicate,
    QuotaFull { current: usize, limit: usize },
    InconsistentSelections,
    Api(EthereumWalletApiError),
    Unknown(EthereumWalletMutationUnknown),
    StreamUnavailable,
}

impl DialogError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::InvalidAddress => lang.text("widget.ethereum_wallet.invalid_address"),
            Self::Duplicate | Self::QuotaFull { .. } => {
                lang.text("widget.ethereum_wallet.conflict")
            }
            Self::InconsistentSelections => {
                lang.text("widget.ethereum_wallet.inconsistent_selections")
            }
            Self::Api(error) => localize_api_error(error, lang),
            Self::Unknown(error) => localize_mutation_unknown(error, lang),
            Self::StreamUnavailable => lang.text("widget.ethereum_wallet.stream_unavailable"),
        }
    }

    pub fn detail(&self) -> Option<SmolStr> {
        match self {
            Self::QuotaFull { current, limit } => Some(format_smolstr!("{current}/{limit}")),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialogNotice {
    Added,
    Error(DialogError),
}

const fn service_error_code(error: &KytrixServiceError) -> &'static str {
    match error {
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

const fn api_error_code(error: &EthereumWalletApiError) -> &'static str {
    match error {
        EthereumWalletApiError::InvalidAddress => "invalid_address",
        EthereumWalletApiError::Conflict => "conflict",
        EthereumWalletApiError::NotFound => "not_found",
        EthereumWalletApiError::Unavailable => "unavailable",
        EthereumWalletApiError::Authentication => "authentication",
        EthereumWalletApiError::Network(_) => "network",
        EthereumWalletApiError::Service(service) => service_error_code(service),
        EthereumWalletApiError::Transport(_) => "transport",
        EthereumWalletApiError::Protocol(_) => "protocol",
        EthereumWalletApiError::ResponseTooLarge => "response_too_large",
        EthereumWalletApiError::InvalidResponse => "invalid_response",
        EthereumWalletApiError::Server(_) => "server",
        EthereumWalletApiError::Timeout => "timeout",
        EthereumWalletApiError::Closed => "closed",
        EthereumWalletApiError::AccountChanged => "account_changed",
        EthereumWalletApiError::NotReady => "not_ready",
    }
}

pub fn localize_kytrix_service_error(error: &KytrixServiceError, lang: &LanguageState) -> SmolStr {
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

pub fn localize_transport_error(error: &TransportError, lang: &LanguageState) -> SmolStr {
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
            let cause = format_smolstr!("{failure}");
            t_smol!(
                translate,
                "error.transport.websocket_connect",
                cause = cause
            )
        }
        TransportError::WebSocketIo => lang.text("error.transport.websocket_io"),
    }
}

pub fn localize_api_error(error: &EthereumWalletApiError, lang: &LanguageState) -> SmolStr {
    let translate = lang.translate();
    match error {
        EthereumWalletApiError::InvalidAddress => {
            lang.text("widget.ethereum_wallet.invalid_address")
        }
        EthereumWalletApiError::Conflict => lang.text("widget.ethereum_wallet.conflict"),
        EthereumWalletApiError::NotFound => lang.text("widget.ethereum_wallet.not_found"),
        EthereumWalletApiError::Unavailable => lang.text("widget.ethereum_wallet.unavailable"),
        EthereumWalletApiError::Authentication => {
            lang.text("widget.ethereum_wallet.authentication_failed")
        }
        EthereumWalletApiError::Network(detail) => {
            t_smol!(translate, "error.ethereum_wallet.network", detail = detail)
        }
        EthereumWalletApiError::Service(service) => localize_kytrix_service_error(service, lang),
        EthereumWalletApiError::Transport(transport) => localize_transport_error(transport, lang),
        EthereumWalletApiError::Protocol(detail) => {
            t_smol!(translate, "error.ethereum_wallet.protocol", detail = detail)
        }
        EthereumWalletApiError::ResponseTooLarge => {
            lang.text("error.ethereum_wallet.response_too_large")
        }
        EthereumWalletApiError::InvalidResponse => {
            lang.text("error.ethereum_wallet.invalid_response")
        }
        EthereumWalletApiError::Server(status) => t_smol!(
            translate,
            "error.ethereum_wallet.server",
            status = status.as_u16()
        ),
        EthereumWalletApiError::Timeout => lang.text("error.ethereum_wallet.timeout"),
        EthereumWalletApiError::Closed => lang.text("error.ethereum_wallet.closed"),
        EthereumWalletApiError::AccountChanged => {
            lang.text("error.ethereum_wallet.account_changed")
        }
        EthereumWalletApiError::NotReady => lang.text("error.ethereum_wallet.not_ready"),
    }
}

pub fn localize_mutation_unknown(
    error: &EthereumWalletMutationUnknown,
    lang: &LanguageState,
) -> SmolStr {
    let translate = lang.translate();
    match error {
        EthereumWalletMutationUnknown::Timeout => lang.text("error.mutation.timeout"),
        EthereumWalletMutationUnknown::Transport => lang.text("error.mutation.transport"),
        EthereumWalletMutationUnknown::ResponseLost => lang.text("error.mutation.response_lost"),
        EthereumWalletMutationUnknown::InvalidResponse => {
            lang.text("error.mutation.invalid_response")
        }
        EthereumWalletMutationUnknown::Server(status) => {
            t_smol!(translate, "error.mutation.server", status = status.as_u16())
        }
        EthereumWalletMutationUnknown::AccountChanged => {
            lang.text("error.mutation.account_changed")
        }
        EthereumWalletMutationUnknown::ServiceClosed => lang.text("error.mutation.service_closed"),
    }
}

pub fn format_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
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
    let raw = lang.text("widget.ethereum_wallet.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_addresses_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.ethereum_wallet.empty_addresses");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Wallet))
}
