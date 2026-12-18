use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use data_core::download::BoxFuture;
use futures::TryFutureExt;
use http::{HeaderMap, HeaderValue, StatusCode, header::ACCEPT_ENCODING};
use kytrix_model::{error::KytrixError, ports::MediaStore};
use sha2::{Digest, Sha256};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    fs::{self, File, OpenOptions},
    io::AsyncWriteExt,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HostAllowlist, HttpProfile},
    hub::TransportHub,
};
use url::Url;
use uuid::Uuid;

use crate::endpoints::ROUTE_KEY_X_MEDIA;

pub const MAX_MEDIA_URL_BYTES: usize = 2_048;
pub const MAX_MEDIA_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MEDIA_OVERALL_DEADLINE: Duration = Duration::from_secs(15);
pub const DEFAULT_MEDIA_MAX_FILES: usize = 512;
pub const DEFAULT_MEDIA_MAX_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_MEDIA_MAX_REDIRECTS: usize = 4;

pub fn default_x_media_cache_dir() -> PathBuf {
    config::paths::cache_dir().join("kytrix").join("x")
}

pub fn is_allowed_x_media_url(url: &Url) -> bool {
    url.as_str().len() <= MAX_MEDIA_URL_BYTES
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(url.host_str(), Some("pbs.twimg.com" | "video.twimg.com"))
}

#[derive(Clone)]
pub struct XMediaStoreConfig {
    pub overall_deadline: Duration,
    pub max_body_bytes: usize,
    pub max_redirects: usize,
    pub max_cache_files: usize,
    pub max_cache_bytes: u64,
    pub url_allowlist: HostAllowlist,
}

impl Default for XMediaStoreConfig {
    fn default() -> Self {
        Self {
            overall_deadline: DEFAULT_MEDIA_OVERALL_DEADLINE,
            max_body_bytes: MAX_MEDIA_BODY_BYTES,
            max_redirects: DEFAULT_MEDIA_MAX_REDIRECTS,
            max_cache_files: DEFAULT_MEDIA_MAX_FILES,
            max_cache_bytes: DEFAULT_MEDIA_MAX_BYTES,
            url_allowlist: Arc::new(is_allowed_x_media_url),
        }
    }
}

pub struct XMediaStore {
    transport: Arc<TransportHub>,
    cache_dir: PathBuf,
    config: XMediaStoreConfig,
    cache_lock: Mutex<()>,
}

impl XMediaStore {
    pub fn new(transport: Arc<TransportHub>) -> Self {
        Self::with_cache_dir(transport, default_x_media_cache_dir())
    }

    pub fn with_cache_dir(transport: Arc<TransportHub>, cache_dir: PathBuf) -> Self {
        Self::with_config(transport, cache_dir, XMediaStoreConfig::default())
    }

    pub fn with_config(
        transport: Arc<TransportHub>,
        cache_dir: PathBuf,
        config: XMediaStoreConfig,
    ) -> Self {
        Self {
            transport,
            cache_dir,
            config,
            cache_lock: Mutex::new(()),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        self.cache_dir.as_path()
    }

    fn validate_url(&self, raw: &str) -> Result<Url, KytrixError> {
        if raw.len() > MAX_MEDIA_URL_BYTES {
            return Err(KytrixError::InvalidArgument {
                reason: SmolStr::new_static("media url exceeds length limit"),
            });
        }
        let parsed = Url::parse(raw).map_err(|_| KytrixError::InvalidArgument {
            reason: SmolStr::new_static("malformed media url"),
        })?;
        if !(self.config.url_allowlist)(&parsed) {
            return Err(KytrixError::InvalidArgument {
                reason: SmolStr::new_static("disallowed media url"),
            });
        }
        Ok(parsed)
    }

    async fn fetch_inner(
        &self,
        url: &str,
        bypass_cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Bytes, KytrixError> {
        let parsed = self.validate_url(url)?;
        if cancel.is_cancelled() {
            return Err(KytrixError::Cancelled);
        }

        let cache_path = cache_path_for(&self.cache_dir, url);
        if !bypass_cache
            && let Ok(cached) = fs::read(&cache_path).await
            && !cached.is_empty()
        {
            let _ = touch_mtime(&cache_path).await;
            return Ok(Bytes::from(cached));
        }

        let validator = Arc::clone(&self.config.url_allowlist);
        let hop_allow: HostAllowlist =
            Arc::new(move |u: &Url| u.as_str().len() <= MAX_MEDIA_URL_BYTES && validator(u));

        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

        let profile = HttpProfile {
            max_redirects: self.config.max_redirects,
            max_body_bytes: self.config.max_body_bytes,
            ..HttpProfile::media()
        };

        let bytes = tokio::time::timeout(self.config.overall_deadline, async {
            let response = self
                .transport
                .http()
                .get_with_redirects(
                    &ROUTE_KEY_X_MEDIA,
                    parsed,
                    profile,
                    headers,
                    Some(&hop_allow),
                    cancel,
                )
                .await
                .map_err(map_media_transport_error)?;

            check_media_status(response.status)?;
            let expected_len = response.content_length();
            let body = response
                .read_bytes_limited(self.config.max_body_bytes, cancel)
                .await
                .map_err(map_media_transport_error)?;
            validate_media_body(&body, expected_len)?;
            Ok::<Bytes, KytrixError>(body)
        })
        .await
        .map_err(|_| KytrixError::Timeout)??;

        let _ = self.store_cached(&cache_path, &bytes).await;
        Ok(bytes)
    }

    pub(crate) async fn store_cached(&self, target: &Path, data: &[u8]) -> io::Result<()> {
        let _guard = self.cache_lock.lock().await;
        let tmp = self.cache_dir.join(format!("{}.tmp", Uuid::new_v4()));
        let write_result = fs::create_dir_all(&self.cache_dir)
            .and_then(|()| File::create(&tmp))
            .and_then(|mut file| async move {
                let wrote = file.write_all(data).await;
                let synced = file.sync_all().await;
                wrote.and(synced)
            })
            .and_then(|()| fs::rename(&tmp, target))
            .await;
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp).await;
            return Err(err);
        }
        evict_lru_locked(
            &self.cache_dir,
            target,
            self.config.max_cache_files,
            self.config.max_cache_bytes,
        )
        .await
    }
}

impl MediaStore for XMediaStore {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        Box::pin(self.fetch_inner(url, bypass_cache, cancel))
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _guard = self.cache_lock.lock().await;
            let path = cache_path_for(&self.cache_dir, url);
            let _ = fs::remove_file(path).await;
        })
    }
}

pub(crate) fn cache_path_for(cache_dir: &Path, url: &str) -> PathBuf {
    let digest = Sha256::digest(url.as_bytes());
    let hex = const_hex::encode(digest);
    cache_dir.join(hex)
}

pub(crate) async fn touch_mtime(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path).await?;
    file.set_modified(SystemTime::now()).await
}

pub(crate) fn validate_media_body(
    body: &Bytes,
    expected_content_length: Option<u64>,
) -> Result<(), KytrixError> {
    if body.is_empty() {
        return Err(KytrixError::Protocol {
            reason: SmolStr::new_static("empty media response body"),
        });
    }
    if let Some(expected) = expected_content_length
        && expected != body.len() as u64
    {
        return Err(KytrixError::Protocol {
            reason: SmolStr::new_static("media content length mismatch"),
        });
    }
    Ok(())
}

fn check_media_status(status: StatusCode) -> Result<(), KytrixError> {
    if status == StatusCode::OK {
        Ok(())
    } else if status == StatusCode::NOT_FOUND {
        Err(KytrixError::NotFound)
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        Err(KytrixError::RateLimited)
    } else if status.is_server_error() {
        Err(KytrixError::UpstreamUnavailable)
    } else {
        Err(KytrixError::Protocol {
            reason: format_smolstr!("unexpected media status {}", status.as_u16()),
        })
    }
}

pub(crate) fn map_media_transport_error(err: TransportError) -> KytrixError {
    match err {
        TransportError::Cancelled => KytrixError::Cancelled,
        TransportError::Closed => KytrixError::Closed,
        TransportError::ResponseBodyTooLarge { .. } => KytrixError::Protocol {
            reason: SmolStr::new_static("media response body exceeds limit"),
        },
        TransportError::RedirectLimit { .. }
        | TransportError::RedirectMissingLocation
        | TransportError::RedirectMalformedLocation { .. }
        | TransportError::RedirectDisallowedScheme { .. }
        | TransportError::RedirectDowngrade
        | TransportError::RedirectDisallowedHost { .. } => KytrixError::Protocol {
            reason: SmolStr::new_static("invalid media redirect"),
        },
        other if other.is_timeout() => KytrixError::Timeout,
        other => KytrixError::Network {
            reason: SmolStr::new(other.to_string()),
        },
    }
}

struct CacheEntry {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

pub(crate) async fn evict_lru_locked(
    cache_dir: &Path,
    keep_path: &Path,
    max_files: usize,
    max_bytes: u64,
) -> io::Result<()> {
    let mut read_dir = fs::read_dir(cache_dir).await?;
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;

    while let Ok(Some(entry)) = read_dir.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
            continue;
        }
        if let Some(meta) = entry.metadata().await.ok().filter(|m| m.is_file()) {
            let len = meta.len();
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            total_bytes = total_bytes.saturating_add(len);
            entries.push(CacheEntry {
                path,
                len,
                modified,
            });
        }
    }

    let mut total_files = entries.len();
    if total_files <= max_files && total_bytes <= max_bytes {
        return Ok(());
    }

    entries.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    for entry in entries {
        if total_files <= max_files && total_bytes <= max_bytes {
            break;
        }
        if entry.path == keep_path {
            continue;
        }
        let _ = fs::remove_file(&entry.path).await;
        total_files -= 1;
        total_bytes = total_bytes.saturating_sub(entry.len);
    }

    Ok(())
}
