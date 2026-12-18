use data_core::error::LocalizedError;
use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum KytrixError {
    #[error("not signed in")]
    NotSignedIn,
    #[error("authentication failed")]
    Authentication,
    #[error("entitlement required")]
    EntitlementRequired,
    #[error("rate limit exceeded")]
    RateLimited,
    #[error("financial index topic limit exceeded")]
    TopicLimitExceeded,
    #[error("quota exceeded")]
    QuotaExceeded,
    #[error("protected account")]
    ProtectedAccount,
    #[error("resource not found")]
    NotFound,
    #[error("invalid argument: {reason}")]
    InvalidArgument { reason: SmolStr },
    #[error("upstream service unavailable")]
    UpstreamUnavailable,
    #[error("request timed out")]
    Timeout,
    #[error("network error: {reason}")]
    Network { reason: SmolStr },
    #[error("protocol error: {reason}")]
    Protocol { reason: SmolStr },
    #[error("account changed")]
    AccountChanged,
    #[error("route changed")]
    RouteChanged,
    #[error("request cancelled")]
    Cancelled,
    #[error("service closed")]
    Closed,
}

impl LocalizedError for KytrixError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::NotSignedIn => "error.kytrix.authentication",
            Self::Authentication => "error.kytrix.authentication",
            Self::EntitlementRequired => "error.kytrix.entitlement_required",
            Self::RateLimited => "error.kytrix.rate_limit",
            Self::TopicLimitExceeded => "error.kytrix.financial_index_topic_limit",
            Self::QuotaExceeded => "error.kytrix.quota_exceeded",
            Self::ProtectedAccount => "error.kytrix.protected_account",
            Self::NotFound => "error.kytrix.not_found",
            Self::InvalidArgument { .. } => "error.kytrix.invalid_argument",
            Self::UpstreamUnavailable => "error.kytrix.upstream_unavailable",
            Self::Timeout => "error.kytrix.timeout",
            Self::Network { .. } => "error.kytrix.connect",
            Self::Protocol { .. } => "error.kytrix.protocol",
            Self::AccountChanged => "error.kytrix.account_changed",
            Self::RouteChanged => "error.kytrix.route_changed",
            Self::Cancelled => "error.kytrix.closed",
            Self::Closed => "error.kytrix.closed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MutationUnknown {
    Timeout,
    Disconnected,
    Read,
    Write,
    Protocol,
    RouteChanged,
    Authentication,
    ServerUnknown,
}

impl LocalizedError for MutationUnknown {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::Timeout => "error.kytrix.timeout",
            Self::Disconnected => "error.kytrix.disconnected",
            Self::Read => "error.kytrix.read",
            Self::Write => "error.kytrix.write",
            Self::Protocol => "error.kytrix.protocol",
            Self::RouteChanged => "error.kytrix.route_changed",
            Self::Authentication => "error.kytrix.authentication",
            Self::ServerUnknown => "error.kytrix.mutation_unknown",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MutationOutcome<T> {
    Confirmed(T),
    Rejected(KytrixError),
    Unknown(MutationUnknown),
}
