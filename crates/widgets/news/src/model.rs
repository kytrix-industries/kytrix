use std::sync::Arc;

use i18n::t_smol;
use kytrix_service_provider::service::engine::{
    ErrorCode, KytrixServiceError, NewsEvent, NewsKind,
};
use network::transport::error::{TransportError, UpgradeFailure};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui_kit::kit::IconName;
use widget::prelude::{FailureSpec, LanguageState, LocalizedText, NoticeSpec};

pub const MAX_NEWS_ITEMS: usize = 50;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NewsCategory {
    General,
    Crypto,
    Political,
}

impl NewsCategory {
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::General => "widget.news.general",
            Self::Crypto => "widget.news.crypto",
            Self::Political => "widget.news.political",
        }
    }
}

impl From<NewsKind> for NewsCategory {
    fn from(kind: NewsKind) -> Self {
        match kind {
            NewsKind::General => Self::General,
            NewsKind::Crypto => Self::Crypto,
            NewsKind::Political => Self::Political,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewsItem {
    pub id: u64,
    pub timestamp: i64,
    pub title: Option<SmolStr>,
    pub content: SmolStr,
    pub category: NewsCategory,
    pub url: Option<SmolStr>,
}

impl NewsItem {
    pub fn from_event(id: u64, event: NewsEvent) -> Self {
        let title = event
            .title
            .map(|t| SmolStr::new(t.trim()))
            .filter(|t| !t.is_empty());
        let url = extract_first_url(event.content.as_str());
        Self {
            id,
            timestamp: event.timestamp,
            title,
            content: event.content,
            category: NewsCategory::from(event.category),
            url,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NewsSnapshot {
    pub items: Arc<[NewsItem]>,
    pub lead_id: Option<u64>,
}

impl NewsSnapshot {
    pub fn items(&self) -> &[NewsItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NewsFeed {
    items: Vec<NewsItem>,
    next_id: u64,
}

impl NewsFeed {
    pub fn new() -> Self {
        Self {
            items: Vec::with_capacity(MAX_NEWS_ITEMS),
            next_id: 0,
        }
    }

    pub fn from_items(mut items: Vec<NewsItem>) -> Self {
        items.truncate(MAX_NEWS_ITEMS);
        let next_id = items.iter().map(|item| item.id).max().unwrap_or(0);
        Self { items, next_id }
    }

    pub fn items(&self) -> &[NewsItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn lead_id(&self) -> Option<u64> {
        self.items.first().map(|item| item.id)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn push(&mut self, event: NewsEvent) -> bool {
        if self.items.len() == MAX_NEWS_ITEMS
            && self
                .items
                .last()
                .is_some_and(|oldest| event.timestamp < oldest.timestamp)
        {
            return false;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let item = NewsItem::from_event(self.next_id, event);
        let insertion = self
            .items
            .iter()
            .position(|current| current.timestamp <= item.timestamp);
        if self.items.len() == MAX_NEWS_ITEMS {
            self.items.pop();
        }
        match insertion {
            Some(index) => self.items.insert(index, item),
            None => self.items.push(item),
        }
        true
    }

    pub fn snapshot(&self) -> NewsSnapshot {
        let lead_id = self.lead_id();
        let items: Arc<[NewsItem]> = self.items.as_slice().into();
        NewsSnapshot { items, lead_id }
    }

    pub fn replace_from_snapshot(&mut self, snapshot: &NewsSnapshot) -> bool {
        let prev_lead = self.lead_id();
        self.items.clear();
        self.items
            .extend(snapshot.items.iter().take(MAX_NEWS_ITEMS).cloned());
        if let Some(max_id) = self.items.iter().map(|item| item.id).max()
            && max_id > self.next_id
        {
            self.next_id = max_id;
        }
        let next_lead = self.lead_id();
        next_lead.is_some() && next_lead != prev_lead
    }
}

#[derive(Clone, Debug)]
pub struct NewsWarm {
    pub account_id: SmolStr,
    pub items: Vec<NewsItem>,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum NewsError {
    #[error("news access requires an active subscription")]
    EntitlementRequired,
    #[error("the Kytrix service connector is unavailable")]
    Unavailable,
    #[error("the Kytrix service request failed: {0}")]
    Service(KytrixServiceError),
    #[error("the news stream transport failed: {0}")]
    Transport(TransportError),
}

impl From<KytrixServiceError> for NewsError {
    fn from(error: KytrixServiceError) -> Self {
        match error {
            KytrixServiceError::Server(ErrorCode::EntitlementRequired) => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<TransportError> for NewsError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl NewsError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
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
            Self::Transport(transport) => match transport {
                TransportError::ProxyConfiguration => "transport_proxy",
                TransportError::HttpClientConfiguration => "transport_http_client",
                TransportError::ClientPoolUnavailable => "transport_client_pool",
                TransportError::RequestTimedOut => "transport_timeout",
                TransportError::ResponseReadFailed => "transport_response_read",
                TransportError::ResponseBodyTooLarge { .. } => "transport_response_too_large",
                TransportError::Cancelled => "transport_cancelled",
                TransportError::Disconnected => "transport_disconnected",
                TransportError::SlowSubscriber => "transport_slow_subscriber",
                TransportError::RouteChanged => "transport_route_changed",
                TransportError::CredentialChanged => "transport_credential_changed",
                TransportError::ResyncFailed => "transport_resync_failed",
                TransportError::Protocol { .. } => "transport_protocol",
                TransportError::SubscriptionRejected { .. } => "transport_rejected",
                TransportError::Closed => "transport_closed",
                TransportError::InvalidSubscriptionCapacity => "transport_invalid_capacity",
                TransportError::InvalidWebSocketEndpoint => "transport_invalid_endpoint",
                TransportError::WebSocketConnect { .. } => "transport_websocket_connect",
                TransportError::WebSocketIo => "transport_websocket_io",
            },
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => lang.text("error.news.entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::Service(error) => localize_kytrix_service_error(error, lang),
            Self::Transport(error) => localize_transport_error(error, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        let mut spec = FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        );
        if self.is_entitlement_required() {
            spec.retry_label = Some(LocalizedText::key("widget.news.view_plans"));
        }
        spec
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
            ErrorCode::EntitlementRequired => "error.news.entitlement_required",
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
            let cause = match failure {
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
            };
            t_smol!(
                translate,
                "error.transport.websocket_connect",
                cause = cause
            )
        }
        TransportError::WebSocketIo => lang.text("error.transport.websocket_io"),
    }
}

pub fn format_timestamp(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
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

pub fn extract_first_url(content: &str) -> Option<SmolStr> {
    for raw in content.split_whitespace() {
        let trimmed = raw.trim_start_matches(['(', '[', '<', '"', '\'']);
        let candidate =
            trimmed.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '"', '\'']);
        let rest = candidate
            .strip_prefix("https://")
            .or_else(|| candidate.strip_prefix("http://"));
        if let Some(rest) = rest
            && rest.len() >= 3
            && !rest.starts_with('/')
            && rest.contains('.')
        {
            return Some(SmolStr::new(candidate));
        }
    }
    None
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

pub fn sign_in_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.news.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}
