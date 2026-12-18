use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use bytes::Bytes;
use kytrix_model::{error::KytrixError, ports::MediaStore};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui::resources::{DecodedImage, ResourceId, decode_image_bytes};

pub const MEDIA_MAX_BYTES: usize = 32 * 1_024 * 1_024;
pub const MEDIA_URL_MAX_BYTES: usize = 2_048;

static NEXT_MEDIA_RESOURCE_ID: AtomicU32 = AtomicU32::new(100_000);

pub fn next_media_resource_id() -> ResourceId {
    ResourceId {
        0: NEXT_MEDIA_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
    }
}

pub fn plausible_media_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > MEDIA_URL_MAX_BYTES
        || url.bytes().any(|byte| byte <= 0x20 || byte == 0x7f)
    {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((host, port)) => {
            if port != "443" {
                return false;
            }
            host
        }
        None => authority,
    };
    matches!(host, "pbs.twimg.com" | "video.twimg.com")
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum XMediaError {
    #[error("the X media URL is invalid")]
    InvalidUrl,
    #[error("the X media response was empty")]
    Empty,
    #[error("the X media response is too large")]
    TooLarge,
    #[error("the X media request was cancelled")]
    Cancelled,
    #[error("the X media store failed: {0}")]
    Store(KytrixError),
    #[error("the X media image could not be decoded: {0}")]
    Decode(SmolStr),
}

#[derive(Clone, Debug)]
pub struct DecodedMediaAsset {
    pub resource_id: ResourceId,
    pub image: Arc<DecodedImage>,
}

pub async fn fetch_and_decode(
    store: &dyn MediaStore,
    raw_url: &str,
    bypass_cache: bool,
    runtime: &Handle,
    cancellation: &CancellationToken,
) -> Result<DecodedMediaAsset, XMediaError> {
    if !plausible_media_url(raw_url) {
        return Err(XMediaError::InvalidUrl);
    }
    let bytes: Bytes = store
        .fetch(raw_url, bypass_cache, cancellation)
        .await
        .map_err(|error| match error {
            KytrixError::Cancelled => XMediaError::Cancelled,
            other => XMediaError::Store(other),
        })?;
    if bytes.is_empty() {
        store.evict(raw_url).await;
        return Err(XMediaError::Empty);
    }
    if bytes.len() > MEDIA_MAX_BYTES {
        store.evict(raw_url).await;
        return Err(XMediaError::TooLarge);
    }
    let decode_task = runtime.spawn_blocking(move || decode_image_bytes(bytes.as_ref()));
    let decoded = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(XMediaError::Cancelled),
        result = decode_task => match result {
            Ok(Ok(image)) => image,
            Ok(Err(error)) => {
                store.evict(raw_url).await;
                return Err(XMediaError::Decode(format_smolstr!("{error}")));
            }
            Err(error) => {
                return Err(XMediaError::Decode(format_smolstr!("{error}")));
            }
        }
    };
    Ok(DecodedMediaAsset {
        resource_id: next_media_resource_id(),
        image: Arc::new(decoded),
    })
}
