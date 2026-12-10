use std::{io, path::PathBuf};

use smol_str::SmolStr;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("secret store unavailable: {reason}")]
    Unavailable { reason: SmolStr },
    #[error("secret store io error: {reason}")]
    Io { reason: SmolStr },
    #[error("secret exceeds maximum size of {limit} bytes (got {actual} bytes)")]
    TooLarge { actual: usize, limit: usize },
    #[error("secret store worker join error: {0}")]
    Join(#[from] tokio::task::JoinError),
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("config io error at {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("config json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid data time zone offset {offset}: must be in -12..=14")]
    InvalidTimeZone { offset: i8 },
    #[error("invalid proxy name `{name}`")]
    InvalidProxyName { name: SmolStr },
    #[error("proxy `{name}` host cannot be empty")]
    EmptyProxyHost { name: SmolStr },
    #[error("proxy `{name}` port cannot be zero")]
    ZeroProxyPort { name: SmolStr },
    #[error("unknown proxy `{name}`")]
    UnknownProxy { name: SmolStr },
    #[error("proxy `{name}` is still referenced by {reference}")]
    ProxyInUse { name: SmolStr, reference: SmolStr },
    #[error("secret error: {0}")]
    Secret(#[from] SecretError),
    #[error("debounced store is closed")]
    Closed,
}
