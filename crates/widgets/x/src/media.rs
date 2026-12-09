use std::{
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, SystemTime},
};

use app_config::network::{Config, KytrixServiceCapability, RouteTarget, ServiceTarget};
use bytes::{Bytes, BytesMut};
use network::transport::{http::HttpClientClass, hub::TransportHub};
use reqwest::{StatusCode, header::LOCATION};
use sha2::{Digest, Sha256};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio::{fs::File, io::AsyncWriteExt, sync::OnceCell, time::Instant};
use tokio_util::sync::CancellationToken;
use ui_core::resources::{DecodedImage, ResourceId, decode_image_bytes};
use url::Url;

pub const MEDIA_MAX_BYTES: u64 = 32 * 1_024 * 1_024;
pub const MEDIA_URL_MAX_BYTES: usize = 2_048;
pub const MEDIA_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
pub const CACHE_FILE_LIMIT: usize = 512;
pub const CACHE_BYTE_LIMIT: u64 = 512 * 1_024 * 1_024;

static NEXT_MEDIA_RESOURCE_ID: AtomicU32 = AtomicU32::new(100_000);

pub fn next_media_resource_id() -> ResourceId {
    ResourceId(NEXT_MEDIA_RESOURCE_ID.fetch_add(1, Ordering::Relaxed))
}

pub fn valid_x_media_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none_or(|port| port == 443)
        && matches!(url.host_str(), Some("pbs.twimg.com" | "video.twimg.com"))
}

pub fn plausible_media_url(url: &str) -> bool {
    if url.is_empty() || url.len() > MEDIA_URL_MAX_BYTES {
        return false;
    }
    Url::parse(url).is_ok_and(|parsed| valid_x_media_url(&parsed))
}

pub fn cache_key_for_url(url: &Url) -> SmolStr {
    SmolStr::new(const_hex::encode(Sha256::digest(url.as_str().as_bytes())))
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum XMediaError {
    #[error("the X media URL is invalid")]
    InvalidUrl,
    #[error("the X media proxy route is unavailable: {0}")]
    Route(SmolStr),
    #[error("the X media request failed: {0}")]
    Network(SmolStr),
    #[error("the X media response is too large")]
    TooLarge,
    #[error("the X media response was incomplete")]
    Incomplete,
    #[error("the X media redirect target is invalid")]
    Redirect,
    #[error("X media returned HTTP {0}")]
    Server(StatusCode),
    #[error("the X media request timed out")]
    Timeout,
    #[error("the X media request was cancelled")]
    Cancelled,
    #[error("the X media cache is unavailable: {0}")]
    Cache(SmolStr),
    #[error("the X media image could not be decoded: {0}")]
    Decode(SmolStr),
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MediaCacheError {
    #[error("the X media cache directory is unavailable")]
    DirectoryUnavailable,
    #[error("X media cache I/O failed: {0}")]
    Io(SmolStr),
    #[error("the X media cache operation was cancelled")]
    Cancelled,
}

impl From<MediaCacheError> for XMediaError {
    fn from(error: MediaCacheError) -> Self {
        match error {
            MediaCacheError::Cancelled => Self::Cancelled,
            other => Self::Cache(format_smolstr!("{other}")),
        }
    }
}

pub type XMediaFuture<'a> = Pin<Box<dyn Future<Output = Result<Bytes, XMediaError>> + Send + 'a>>;

pub trait XMediaTransport: Send + Sync + 'static {
    fn fetch<'a>(
        &'a self,
        url: &'a Url,
        max_bytes: u64,
        cancellation: &'a CancellationToken,
    ) -> XMediaFuture<'a>;
}

#[derive(Clone)]
pub struct XMediaTransportHandle {
    inner: Arc<dyn XMediaTransport>,
}

impl XMediaTransportHandle {
    pub fn new(transport: impl XMediaTransport) -> Self {
        Self {
            inner: Arc::new(transport),
        }
    }

    pub fn from_arc(inner: Arc<dyn XMediaTransport>) -> Self {
        Self { inner }
    }
}

impl XMediaTransport for XMediaTransportHandle {
    fn fetch<'a>(
        &'a self,
        url: &'a Url,
        max_bytes: u64,
        cancellation: &'a CancellationToken,
    ) -> XMediaFuture<'a> {
        self.inner.fetch(url, max_bytes, cancellation)
    }
}

#[derive(Clone)]
pub struct SharedXMediaTransport {
    hub: Arc<TransportHub>,
    config: Arc<Config>,
}

impl SharedXMediaTransport {
    pub fn new(hub: Arc<TransportHub>, config: Arc<Config>) -> Self {
        Self { hub, config }
    }
}

impl XMediaTransport for SharedXMediaTransport {
    fn fetch<'a>(
        &'a self,
        url: &'a Url,
        max_bytes: u64,
        cancellation: &'a CancellationToken,
    ) -> XMediaFuture<'a> {
        Box::pin(async move {
            let deadline = Instant::now() + MEDIA_OPERATION_TIMEOUT;
            let mut current = url.clone();
            if !valid_x_media_url(&current) {
                return Err(XMediaError::InvalidUrl);
            }
            let limit = HttpClientClass::XMedia.redirect_limit();
            let mut response = None;
            for hop in 0..limit {
                let route = network::proxy::resolve(
                    &self.config,
                    &RouteTarget::Service(ServiceTarget::KytrixService {
                        capability: KytrixServiceCapability::XMedia,
                    }),
                    &current,
                )
                .map_err(|error| XMediaError::Route(format_smolstr!("{error}")))?;
                let client = self
                    .hub
                    .http()
                    .client(&route, HttpClientClass::XMedia)
                    .map_err(|error| XMediaError::Route(format_smolstr!("{error}")))?;
                let resp = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(XMediaError::Cancelled),
                    result = tokio::time::timeout_at(
                        deadline,
                        client
                            .get(current.clone())
                            .header(reqwest::header::ACCEPT_ENCODING, "identity")
                            .send(),
                    ) => result.map_err(|_| XMediaError::Timeout)?.map_err(network_error)?,
                };
                if !resp.status().is_redirection() {
                    response = Some(resp);
                    break;
                }
                if hop + 1 == limit {
                    return Err(XMediaError::Redirect);
                }
                let location = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(XMediaError::Redirect)?;
                let next = current.join(location).map_err(|_| XMediaError::Redirect)?;
                if !valid_x_media_url(&next) {
                    return Err(XMediaError::Redirect);
                }
                current = next;
            }
            let mut resp = response.ok_or(XMediaError::Redirect)?;
            if !resp.status().is_success() {
                return Err(XMediaError::Server(resp.status()));
            }
            let total = resp.content_length();
            if total.is_some_and(|total| total > max_bytes) {
                return Err(XMediaError::TooLarge);
            }
            let initial_cap = total
                .map(|len| len.min(1_024 * 1_024) as usize)
                .unwrap_or(16_384);
            let mut buf = BytesMut::with_capacity(initial_cap);
            let mut received = 0u64;
            loop {
                let chunk = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(XMediaError::Cancelled),
                    result = tokio::time::timeout_at(deadline, resp.chunk()) => {
                        result.map_err(|_| XMediaError::Timeout)?.map_err(network_error)?
                    }
                };
                let Some(chunk) = chunk else {
                    break;
                };
                received = received
                    .checked_add(chunk.len() as u64)
                    .ok_or(XMediaError::TooLarge)?;
                if received > max_bytes || total.is_some_and(|total| received > total) {
                    return Err(XMediaError::TooLarge);
                }
                buf.extend_from_slice(&chunk);
            }
            if received == 0 || total.is_some_and(|total| total != received) {
                return Err(XMediaError::Incomplete);
            }
            Ok(buf.freeze())
        })
    }
}

fn network_error(error: reqwest::Error) -> XMediaError {
    if error.is_timeout() {
        XMediaError::Timeout
    } else {
        XMediaError::Network(format_smolstr!("{error}"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XMediaCacheConfig {
    pub root: Option<PathBuf>,
    pub file_limit: usize,
    pub byte_limit: u64,
}

impl XMediaCacheConfig {
    pub fn new(root: PathBuf, file_limit: usize, byte_limit: u64) -> Self {
        Self {
            root: Some(root),
            file_limit,
            byte_limit,
        }
    }
}

impl Default for XMediaCacheConfig {
    fn default() -> Self {
        let root = dirs::cache_dir().map(|root| root.join("kytrix").join("x"));
        Self {
            root,
            file_limit: CACHE_FILE_LIMIT,
            byte_limit: CACHE_BYTE_LIMIT,
        }
    }
}

#[derive(Clone)]
pub struct XMediaCache {
    inner: Arc<XMediaCacheInner>,
}

struct XMediaCacheInner {
    root: Option<PathBuf>,
    initialized: OnceCell<Result<(), MediaCacheError>>,
    file_limit: usize,
    byte_limit: u64,
}

impl XMediaCache {
    pub fn from_config(config: XMediaCacheConfig) -> Self {
        Self {
            inner: Arc::new(XMediaCacheInner {
                root: config.root,
                initialized: OnceCell::new(),
                file_limit: config.file_limit,
                byte_limit: config.byte_limit,
            }),
        }
    }

    pub fn root(&self) -> Option<&Path> {
        self.inner.root.as_deref()
    }

    async fn initialize(&self, cancellation: &CancellationToken) -> Result<&Path, MediaCacheError> {
        let root = self
            .inner
            .root
            .as_deref()
            .ok_or(MediaCacheError::DirectoryUnavailable)?;
        let initialization = self.inner.initialized.get_or_init(|| async {
            tokio::fs::create_dir_all(root).await.map_err(io_error)?;
            let mut entries = tokio::fs::read_dir(root).await.map_err(io_error)?;
            while let Some(entry) = entries.next_entry().await.map_err(io_error)? {
                if entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "tmp")
                {
                    match tokio::fs::remove_file(entry.path()).await {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(io_error(error)),
                    }
                }
            }
            Ok(())
        });
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
            result = initialization => result.clone()?,
        }
        Ok(root)
    }

    pub async fn lookup_bytes(
        &self,
        url: &Url,
        max_entry_bytes: u64,
        cancellation: &CancellationToken,
    ) -> Result<Option<(PathBuf, Bytes)>, MediaCacheError> {
        let root = self.initialize(cancellation).await?.to_path_buf();
        let path = root.join(cache_key_for_url(url).as_str());
        let metadata = match tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
            result = tokio::fs::metadata(&path) => result,
        } {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max_entry_bytes {
            if metadata.is_file() {
                remove_if_present(&path, cancellation).await?;
            }
            return Ok(None);
        }
        let bytes = match tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
            result = tokio::fs::read(&path) => result,
        } {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        if bytes.is_empty() || bytes.len() as u64 > max_entry_bytes {
            remove_if_present(&path, cancellation).await?;
            return Ok(None);
        }
        touch_mtime(&path);
        Ok(Some((path, Bytes::from(bytes))))
    }

    pub async fn store_atomic(
        &self,
        url: &Url,
        bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<PathBuf, MediaCacheError> {
        let root = self.initialize(cancellation).await?.to_path_buf();
        let final_path = root.join(cache_key_for_url(url).as_str());
        let temp_path = root.join(format_smolstr!("{}.tmp", uuid::Uuid::new_v4()).as_str());
        let mut options = tokio::fs::OpenOptions::new();
        options.create_new(true).write(true);
        let open = options.open(temp_path.clone());
        tokio::pin!(open);
        let file = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                if let Ok(file) = open.await {
                    let _ = cleanup_temporary_file(Some(file), Some(temp_path)).await;
                }
                return Err(MediaCacheError::Cancelled);
            }
            result = &mut open => result.map_err(io_error)?,
        };
        let mut guard = TempWriteGuard {
            file: Some(file),
            temp_path: Some(temp_path),
        };
        if let Some(file) = guard.file.as_mut() {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    let _ = guard.cleanup().await;
                    return Err(MediaCacheError::Cancelled);
                }
                result = file.write_all(bytes) => {
                    if let Err(error) = result {
                        let _ = guard.cleanup().await;
                        return Err(io_error(error));
                    }
                }
            }
            tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    let _ = guard.cleanup().await;
                    return Err(MediaCacheError::Cancelled);
                }
                result = file.sync_all() => {
                    if let Err(error) = result {
                        let _ = guard.cleanup().await;
                        return Err(io_error(error));
                    }
                }
            }
        }
        drop(guard.file.take());
        let temp = guard.temp_path.clone().ok_or_else(|| {
            MediaCacheError::Io(SmolStr::new_static("X media cache file is missing"))
        })?;
        let committed = match commit_file(&temp, &final_path, cancellation).await {
            Ok(path) => path,
            Err(error) => {
                let _ = guard.cleanup().await;
                return Err(error);
            }
        };
        guard.temp_path = None;
        enforce_limits(
            &root,
            &committed,
            self.inner.file_limit,
            self.inner.byte_limit,
            cancellation,
        )
        .await?;
        Ok(committed)
    }

    pub async fn remove(
        &self,
        url: &Url,
        cancellation: &CancellationToken,
    ) -> Result<(), MediaCacheError> {
        let root = self.initialize(cancellation).await?.to_path_buf();
        let path = root.join(cache_key_for_url(url).as_str());
        remove_if_present(&path, cancellation).await
    }
}

struct TempWriteGuard {
    file: Option<File>,
    temp_path: Option<PathBuf>,
}

impl TempWriteGuard {
    async fn cleanup(&mut self) -> Result<(), MediaCacheError> {
        cleanup_temporary_file(self.file.take(), self.temp_path.take()).await
    }
}

impl Drop for TempWriteGuard {
    fn drop(&mut self) {
        drop(self.file.take());
        if let Some(path) = self.temp_path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

#[derive(Clone)]
pub struct XMediaDownloader {
    transport: XMediaTransportHandle,
    cache: XMediaCache,
}

#[derive(Clone, Debug)]
pub struct DecodedMediaAsset {
    pub path: PathBuf,
    pub resource_id: ResourceId,
    pub image: Arc<DecodedImage>,
}

impl XMediaDownloader {
    pub fn new(transport: XMediaTransportHandle, cache: XMediaCache) -> Self {
        Self { transport, cache }
    }

    pub fn cache(&self) -> &XMediaCache {
        &self.cache
    }

    pub fn parse_url(&self, raw: &str) -> Result<Url, XMediaError> {
        if raw.is_empty() || raw.len() > MEDIA_URL_MAX_BYTES {
            return Err(XMediaError::InvalidUrl);
        }
        let parsed = Url::parse(raw).map_err(|_| XMediaError::InvalidUrl)?;
        if !valid_x_media_url(&parsed) {
            return Err(XMediaError::InvalidUrl);
        }
        Ok(parsed)
    }

    pub async fn fetch_bytes(
        &self,
        raw_url: &str,
        bypass_cache: bool,
        cancellation: &CancellationToken,
    ) -> Result<(PathBuf, Bytes), XMediaError> {
        let url = self.parse_url(raw_url)?;
        if !bypass_cache
            && let Some(hit) = self
                .cache
                .lookup_bytes(&url, MEDIA_MAX_BYTES, cancellation)
                .await?
        {
            return Ok(hit);
        }
        if bypass_cache {
            let _ = self.cache.remove(&url, cancellation).await;
        }
        let bytes = self
            .transport
            .fetch(&url, MEDIA_MAX_BYTES, cancellation)
            .await?;
        if bytes.is_empty() {
            return Err(XMediaError::Incomplete);
        }
        if bytes.len() as u64 > MEDIA_MAX_BYTES {
            return Err(XMediaError::TooLarge);
        }
        let path = self
            .cache
            .store_atomic(&url, bytes.as_ref(), cancellation)
            .await?;
        Ok((path, bytes))
    }

    pub async fn fetch_and_decode(
        &self,
        raw_url: &str,
        bypass_cache: bool,
        runtime: &tokio::runtime::Handle,
        cancellation: &CancellationToken,
    ) -> Result<DecodedMediaAsset, XMediaError> {
        let (path, bytes) = self
            .fetch_bytes(raw_url, bypass_cache, cancellation)
            .await?;
        let url = self.parse_url(raw_url)?;
        let decode_task = runtime.spawn_blocking(move || decode_image_bytes(bytes.as_ref()));
        let decoded = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(XMediaError::Cancelled),
            result = decode_task => match result {
                Ok(Ok(image)) => image,
                Ok(Err(error)) => {
                    let _ = self.cache.remove(&url, cancellation).await;
                    return Err(XMediaError::Decode(format_smolstr!("{error}")));
                }
                Err(error) => {
                    return Err(XMediaError::Decode(format_smolstr!("{error}")));
                }
            }
        };
        Ok(DecodedMediaAsset {
            path,
            resource_id: next_media_resource_id(),
            image: Arc::new(decoded),
        })
    }
}

fn touch_mtime(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

async fn remove_if_present(
    path: &Path,
    cancellation: &CancellationToken,
) -> Result<(), MediaCacheError> {
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
        result = tokio::fs::remove_file(path) => result,
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(error)),
    }
}

async fn cleanup_temporary_file(
    file: Option<File>,
    path: Option<PathBuf>,
) -> Result<(), MediaCacheError> {
    let close_error = if let Some(mut file) = file {
        let result = file.shutdown().await.map_err(io_error);
        drop(file);
        result.err()
    } else {
        None
    };
    let remove_error = if let Some(path) = path {
        match tokio::fs::remove_file(path).await {
            Ok(()) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some(io_error(error)),
        }
    } else {
        None
    };
    match remove_error.or(close_error) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

async fn commit_file(
    temp_path: &Path,
    final_path: &Path,
    cancellation: &CancellationToken,
) -> Result<PathBuf, MediaCacheError> {
    let rename = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
        result = tokio::fs::rename(temp_path, final_path) => result,
    };
    match rename {
        Ok(()) => return Ok(final_path.to_path_buf()),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
            ) => {}
        Err(error) => return Err(io_error(error)),
    }
    let metadata = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
        result = tokio::fs::metadata(final_path) => result.map_err(io_error)?,
    };
    if !metadata.is_file() || metadata.len() == 0 {
        if metadata.is_file() {
            remove_if_present(final_path, cancellation).await?;
        }
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
            result = tokio::fs::rename(temp_path, final_path) => result.map_err(io_error)?,
        }
    } else {
        remove_if_present(temp_path, cancellation).await?;
    }
    Ok(final_path.to_path_buf())
}

struct CacheEntry {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

async fn enforce_limits(
    root: &Path,
    keep: &Path,
    file_limit: usize,
    byte_limit: u64,
    cancellation: &CancellationToken,
) -> Result<(), MediaCacheError> {
    let mut entries = Vec::with_capacity(file_limit.min(1_024));
    let mut total_bytes = 0u64;
    let mut directory = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
        result = tokio::fs::read_dir(root) => result.map_err(io_error)?,
    };
    loop {
        let entry = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
            result = directory.next_entry() => result.map_err(io_error)?,
        };
        let Some(entry) = entry else {
            break;
        };
        let path = entry.path();
        if !is_cache_file(&path) {
            continue;
        }
        let metadata = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(MediaCacheError::Cancelled),
            result = entry.metadata() => match result {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error(error)),
            },
        };
        if !metadata.is_file() {
            continue;
        }
        total_bytes = total_bytes.checked_add(metadata.len()).ok_or_else(|| {
            MediaCacheError::Io(SmolStr::new_static("X media cache size overflowed"))
        })?;
        entries.push(CacheEntry {
            path,
            bytes: metadata.len(),
            modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        });
    }
    entries.sort_by(|left, right| {
        let left_keep = left.path == keep;
        let right_keep = right.path == keep;
        left_keep
            .cmp(&right_keep)
            .then_with(|| left.modified.cmp(&right.modified))
            .then_with(|| left.path.cmp(&right.path))
    });
    let mut count = entries.len();
    for entry in entries {
        if count <= file_limit && total_bytes <= byte_limit {
            break;
        }
        if entry.path == keep {
            continue;
        }
        remove_if_present(&entry.path, cancellation).await?;
        count -= 1;
        total_bytes = total_bytes.saturating_sub(entry.bytes);
    }
    Ok(())
}

fn is_cache_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn io_error(error: std::io::Error) -> MediaCacheError {
    MediaCacheError::Io(format_smolstr!("{error}"))
}
