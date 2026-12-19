use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TransportError {
    #[error("invalid proxy configuration: {reason}")]
    InvalidProxy { reason: SmolStr },
    #[error("system proxy resolution failed: {reason}")]
    SystemProxy { reason: SmolStr },
    #[error("failed to build http client: {reason}")]
    ClientBuild { reason: SmolStr },
    #[error("http request failed: {reason}")]
    Request {
        reason: SmolStr,
        is_connect: bool,
        is_timeout: bool,
    },
    #[error("failed reading response body: {reason}")]
    ResponseRead { reason: SmolStr },
    #[error("response body exceeds limit of {limit} bytes")]
    ResponseBodyTooLarge { limit: usize, actual: Option<u64> },
    #[error("redirect limit of {limit} exceeded")]
    RedirectLimit { limit: usize },
    #[error("redirect response missing Location header")]
    RedirectMissingLocation,
    #[error("malformed redirect Location `{location}`")]
    RedirectMalformedLocation { location: SmolStr },
    #[error("disallowed redirect scheme `{scheme}`")]
    RedirectDisallowedScheme { scheme: SmolStr },
    #[error("redirect attempted https to http downgrade")]
    RedirectDowngrade,
    #[error("redirect target host `{host}` is not allowed")]
    RedirectDisallowedHost { host: SmolStr },
    #[error("operation cancelled")]
    Cancelled,
    #[error("invalid websocket scheme `{scheme}`")]
    InvalidWebSocketScheme { scheme: SmolStr },
    #[error("websocket connect failed: {reason}")]
    WebSocketConnect { reason: SmolStr, is_timeout: bool },
    #[error("websocket io failed: {reason}")]
    WebSocketIo { reason: SmolStr },
    #[error("probe failed: {reason}")]
    Probe { reason: SmolStr, is_timeout: bool },
    #[error("invalid probe scheme `{scheme}`")]
    InvalidProbeScheme { scheme: SmolStr },
    #[error("transport closed")]
    Closed,
}

impl TransportError {
    pub const fn is_connect_only(&self) -> bool {
        matches!(
            self,
            Self::Request {
                is_connect: true,
                ..
            } | Self::InvalidProxy { .. }
                | Self::SystemProxy { .. }
                | Self::ClientBuild { .. }
        )
    }

    pub const fn is_timeout(&self) -> bool {
        matches!(
            self,
            Self::Request {
                is_timeout: true,
                ..
            } | Self::WebSocketConnect {
                is_timeout: true,
                ..
            } | Self::Probe {
                is_timeout: true,
                ..
            }
        )
    }

    pub const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Closed)
    }
}
