use std::{collections::BTreeMap, future::Future, path::PathBuf, pin::Pin, sync::Arc};

use semver::Version;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use thiserror::Error;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::error::LocalizedError;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct DownloadId(Uuid);

impl DownloadId {
    pub fn new_v4() -> Self {
        Self(Uuid::new_v4())
    }

    pub const fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum DownloadFailure {
    #[error("invalid download destination")]
    InvalidDestination,
    #[error("proxy resolution failed")]
    Proxy,
    #[error("network request failed")]
    Network,
    #[error("unexpected http status {0}")]
    HttpStatus(u16),
    #[error("redirect rejected")]
    Redirect,
    #[error("range resume rejected")]
    RangeRejected,
    #[error("download exceeds allowed size")]
    TooLarge,
    #[error("downloaded size mismatch")]
    SizeMismatch,
    #[error("sha256 checksum mismatch")]
    ChecksumMismatch,
    #[error("filesystem io error")]
    Io,
    #[error("download cancelled")]
    Cancelled,
    #[error("duplicate download id")]
    DuplicateId,
}

impl LocalizedError for DownloadFailure {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::InvalidDestination => "error.download.invalid_destination",
            Self::Proxy => "error.download.proxy",
            Self::Network => "error.download.network",
            Self::HttpStatus(_) => "error.download.http_status",
            Self::Redirect => "error.download.redirect",
            Self::RangeRejected => "error.download.range_rejected",
            Self::TooLarge => "error.download.too_large",
            Self::SizeMismatch => "error.download.size_mismatch",
            Self::ChecksumMismatch => "error.download.checksum_mismatch",
            Self::Io => "error.download.io",
            Self::Cancelled => "error.download.cancelled",
            Self::DuplicateId => "error.download.duplicate_id",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadStatus {
    Downloading,
    Pausing,
    Paused,
    Deleting,
    Completed,
    Failed(DownloadFailure),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadRequest {
    pub id: DownloadId,
    pub url: Url,
    pub destination: PathBuf,
    pub route_key: SmolStr,
    pub expected_size: Option<u64>,
    pub expected_sha256: Option<[u8; 32]>,
    pub max_bytes: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DownloadTask {
    pub id: DownloadId,
    pub url: Url,
    pub destination: PathBuf,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub mb_per_second: f32,
}

pub trait DownloadManager: Send + Sync {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>>;
    fn pause(&self, id: DownloadId) -> BoxFuture<'_, ()>;
    fn resume(&self, id: DownloadId) -> BoxFuture<'_, ()>;
    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()>;
    fn tasks(&self) -> Vec<DownloadTask>;
    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ReleaseFormat {
    #[serde(rename = "nsis")]
    Nsis,
    #[serde(rename = "app")]
    App,
    #[serde(rename = "appimage")]
    AppImage,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleasePlatformAsset {
    pub url: Url,
    pub format: ReleaseFormat,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: Version,
    #[serde(default)]
    pub notes: BTreeMap<SmolStr, String>,
    #[serde(default)]
    pub pub_date: Option<SmolStr>,
    pub platforms: BTreeMap<SmolStr, ReleasePlatformAsset>,
}

impl ReleaseManifest {
    pub fn note_for(&self, language_code: &str) -> Option<&str> {
        self.notes
            .get(language_code)
            .or_else(|| self.notes.get("en"))
            .map(String::as_str)
    }

    pub fn asset_for(&self, platform: &str) -> Option<&ReleasePlatformAsset> {
        self.platforms.get(platform)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ReleaseFetchError {
    #[error("release check transport failed: {reason}")]
    Transport { reason: SmolStr },
    #[error("release manifest returned http {0}")]
    HttpStatus(u16),
    #[error("invalid release manifest payload: {reason}")]
    InvalidManifest { reason: SmolStr },
    #[error("unsupported platform `{platform}`")]
    UnsupportedPlatform { platform: SmolStr },
    #[error("release check cancelled")]
    Cancelled,
}

impl LocalizedError for ReleaseFetchError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::Transport { .. } => "error.updater.transport",
            Self::HttpStatus(_) => "error.updater.http_status",
            Self::InvalidManifest { .. } => "error.updater.invalid_manifest",
            Self::UnsupportedPlatform { .. } => "error.updater.unsupported_platform",
            Self::Cancelled => "error.updater.cancelled",
        }
    }
}

pub trait ReleaseFetcher: Send + Sync {
    fn fetch_latest<'a>(
        &'a self,
        current_version: &'a Version,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>>;
}

pub trait LocalTranslator: Send + Sync {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>>;
}
