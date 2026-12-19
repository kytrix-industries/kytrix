use std::{
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use data_core::download::{DownloadFailure, DownloadRequest};
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, IF_RANGE, RANGE},
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    fs::{File, OpenOptions},
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpResponse},
    hub::TransportHub,
    proxy::router::RouteKey,
};

use crate::{
    partial::partial_path,
    range::{extract_validator, parse_content_range},
};

const IO_BUFFER_SIZE: usize = 64 * 1024;
const UNKNOWN_TOTAL: u64 = u64::MAX;

pub(crate) struct TransferProgress {
    downloaded: AtomicU64,
    total: AtomicU64,
    validator: Mutex<Option<SmolStr>>,
}

impl TransferProgress {
    pub(crate) fn new(downloaded: u64, total: Option<u64>, validator: Option<SmolStr>) -> Self {
        Self {
            downloaded: AtomicU64::new(downloaded),
            total: AtomicU64::new(total.unwrap_or(UNKNOWN_TOTAL)),
            validator: Mutex::new(validator),
        }
    }

    pub(crate) fn downloaded(&self) -> u64 {
        self.downloaded.load(Ordering::Acquire)
    }

    pub(crate) fn total(&self) -> Option<u64> {
        let raw = self.total.load(Ordering::Acquire);
        if raw == UNKNOWN_TOTAL {
            None
        } else {
            Some(raw)
        }
    }

    pub(crate) fn validator(&self) -> Option<SmolStr> {
        self.validator.lock().clone()
    }

    pub(crate) fn set_downloaded(&self, bytes: u64) {
        self.downloaded.store(bytes, Ordering::Release);
    }

    pub(crate) fn set_total(&self, total: Option<u64>) {
        self.total
            .store(total.unwrap_or(UNKNOWN_TOTAL), Ordering::Release);
    }

    pub(crate) fn set_validator(&self, validator: Option<SmolStr>) {
        *self.validator.lock() = validator;
    }
}

pub(crate) async fn execute_download(
    transport: &TransportHub,
    request: &DownloadRequest,
    progress: &TransferProgress,
    cancel: &CancellationToken,
) -> Result<(), DownloadFailure> {
    let partial = partial_path(&request.destination).ok_or(DownloadFailure::InvalidDestination)?;
    let max_bytes = request.max_bytes as u64;
    if request.expected_size.is_some_and(|size| size > max_bytes) {
        return Err(DownloadFailure::TooLarge);
    }

    ensure_parent_dir(&request.destination).await?;

    let existing_len = tokio::fs::metadata(&partial)
        .await
        .map(|meta| meta.len())
        .unwrap_or(0);
    progress.set_downloaded(existing_len);

    let prior_validator = progress.validator();
    let headers = build_request_headers(existing_len, prior_validator.as_deref());
    let route_key = RouteKey::new(request.route_key.clone());
    let profile = HttpProfile::download(request.max_bytes);

    let mut response = transport
        .http()
        .get_with_redirects(
            &route_key,
            request.url.clone(),
            profile,
            headers,
            None,
            cancel,
        )
        .await
        .map_err(map_transport_error)?;

    let mut checksum = request
        .expected_sha256
        .map(|expected| (Sha256::new(), expected));

    let (file, start_offset) = match response.status {
        StatusCode::OK => {
            if let Some(content_len) = response.content_length() {
                if content_len > max_bytes {
                    return Err(DownloadFailure::TooLarge);
                }
                if request
                    .expected_size
                    .is_some_and(|expected| content_len != expected)
                {
                    return Err(DownloadFailure::SizeMismatch);
                }
            }
            progress.set_validator(extract_validator(&response.headers));
            progress.set_total(response.content_length().or(request.expected_size));
            progress.set_downloaded(0);
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&partial)
                .await
                .map_err(io_failure)?;
            (file, 0)
        }
        StatusCode::PARTIAL_CONTENT => {
            let final_size = validate_partial_response(
                &response,
                existing_len,
                max_bytes,
                request.expected_size,
            )?;
            if let Some(validator) = extract_validator(&response.headers) {
                progress.set_validator(Some(validator));
            }
            progress.set_total(Some(final_size));
            let file =
                open_partial_for_resume(&partial, existing_len, checksum.as_mut(), cancel).await?;
            (file, existing_len)
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            let _ = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&partial)
                .await;
            progress.set_validator(None);
            progress.set_downloaded(0);
            return Err(DownloadFailure::RangeRejected);
        }
        status => return Err(DownloadFailure::HttpStatus(status.as_u16())),
    };

    let downloaded = {
        let mut writer = BufWriter::with_capacity(IO_BUFFER_SIZE, file);
        stream_response_body(
            &mut response,
            &mut writer,
            start_offset,
            max_bytes,
            checksum.as_mut().map(|(hasher, _)| hasher),
            progress,
            cancel,
        )
        .await?
    };

    if request
        .expected_size
        .is_some_and(|expected| downloaded != expected)
    {
        let _ = tokio::fs::remove_file(&partial).await;
        progress.set_validator(None);
        progress.set_downloaded(0);
        return Err(DownloadFailure::SizeMismatch);
    }

    if let Some((hasher, expected_hash)) = checksum {
        let actual: [u8; 32] = hasher.finalize().into();
        if actual != expected_hash {
            let _ = tokio::fs::remove_file(&partial).await;
            progress.set_validator(None);
            progress.set_downloaded(0);
            return Err(DownloadFailure::ChecksumMismatch);
        }
    }

    tokio::fs::rename(&partial, &request.destination)
        .await
        .map_err(io_failure)
}

pub(crate) async fn ensure_parent_dir(destination: &Path) -> Result<(), DownloadFailure> {
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(io_failure)?;
    }
    Ok(())
}

pub(crate) fn build_request_headers(offset: u64, validator: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    if offset > 0 {
        let range = format_smolstr!("bytes={offset}-");
        headers.extend(
            HeaderValue::from_str(range.as_str())
                .ok()
                .map(|value| (RANGE, value)),
        );
        if let Some(tag) = validator {
            headers.extend(
                HeaderValue::from_str(tag)
                    .ok()
                    .map(|value| (IF_RANGE, value)),
            );
        }
    }
    headers
}

fn validate_partial_response(
    response: &HttpResponse,
    offset: u64,
    max_bytes: u64,
    expected_size: Option<u64>,
) -> Result<u64, DownloadFailure> {
    if offset == 0 {
        return Err(DownloadFailure::RangeRejected);
    }
    let range = response
        .headers
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
        .ok_or(DownloadFailure::RangeRejected)?;
    if range.start != offset {
        return Err(DownloadFailure::RangeRejected);
    }
    let range_len = range.end - range.start + 1;
    if response.content_length() != Some(range_len) {
        return Err(DownloadFailure::RangeRejected);
    }
    let final_size = range.end + 1;
    if let Some(total) = range.total {
        if total > max_bytes {
            return Err(DownloadFailure::TooLarge);
        }
        if total != final_size {
            return Err(DownloadFailure::RangeRejected);
        }
    }
    if final_size > max_bytes {
        return Err(DownloadFailure::TooLarge);
    }
    if expected_size.is_some_and(|expected| final_size != expected) {
        return Err(DownloadFailure::SizeMismatch);
    }
    Ok(final_size)
}

pub(crate) async fn open_partial_for_resume(
    partial: &Path,
    existing_len: u64,
    checksum: Option<&mut (Sha256, [u8; 32])>,
    cancel: &CancellationToken,
) -> Result<File, DownloadFailure> {
    match checksum {
        Some((hasher, _)) => {
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(partial)
                .await
                .map_err(io_failure)?;
            hash_existing_part(&mut file, existing_len, hasher, cancel).await?;
            Ok(file)
        }
        None => OpenOptions::new()
            .write(true)
            .append(true)
            .open(partial)
            .await
            .map_err(io_failure),
    }
}

pub(crate) async fn hash_existing_part(
    file: &mut File,
    expected_len: u64,
    hasher: &mut Sha256,
    cancel: &CancellationToken,
) -> Result<(), DownloadFailure> {
    let mut remaining = expected_len;
    let mut buf = vec![0u8; IO_BUFFER_SIZE];
    while remaining > 0 {
        if cancel.is_cancelled() {
            return Err(DownloadFailure::Cancelled);
        }
        let to_read = (remaining as usize).min(buf.len());
        let read = file.read(&mut buf[..to_read]).await.map_err(io_failure)?;
        if read == 0 {
            return Err(DownloadFailure::SizeMismatch);
        }
        hasher.update(&buf[..read]);
        remaining -= read as u64;
    }
    Ok(())
}

pub(crate) async fn stream_response_body(
    response: &mut HttpResponse,
    writer: &mut (dyn AsyncWrite + Unpin + Send),
    start_offset: u64,
    max_bytes: u64,
    mut hasher: Option<&mut Sha256>,
    progress: &TransferProgress,
    cancel: &CancellationToken,
) -> Result<u64, DownloadFailure> {
    let mut downloaded = start_offset;
    loop {
        match response.next_chunk(cancel).await {
            Ok(Some(chunk)) => {
                let next = downloaded.saturating_add(chunk.len() as u64);
                if next > max_bytes {
                    return Err(DownloadFailure::TooLarge);
                }
                writer.write_all(&chunk).await.map_err(io_failure)?;
                if let Some(digest) = hasher.as_deref_mut() {
                    digest.update(&chunk);
                }
                downloaded = next;
                progress.set_downloaded(downloaded);
            }
            Ok(None) => {
                writer.flush().await.map_err(io_failure)?;
                return Ok(downloaded);
            }
            Err(err) => {
                let _ = writer.flush().await;
                return Err(map_transport_error(err));
            }
        }
    }
}

pub(crate) fn map_transport_error(err: TransportError) -> DownloadFailure {
    match err {
        TransportError::InvalidProxy { .. } | TransportError::SystemProxy { .. } => {
            DownloadFailure::Proxy
        }
        TransportError::RedirectLimit { .. }
        | TransportError::RedirectMissingLocation
        | TransportError::RedirectMalformedLocation { .. }
        | TransportError::RedirectDisallowedScheme { .. }
        | TransportError::RedirectDowngrade
        | TransportError::RedirectDisallowedHost { .. } => DownloadFailure::Redirect,
        TransportError::ResponseBodyTooLarge { .. } => DownloadFailure::TooLarge,
        TransportError::Cancelled | TransportError::Closed => DownloadFailure::Cancelled,
        TransportError::ClientBuild { .. }
        | TransportError::Request { .. }
        | TransportError::ResponseRead { .. }
        | TransportError::InvalidWebSocketScheme { .. }
        | TransportError::WebSocketConnect { .. }
        | TransportError::WebSocketIo { .. }
        | TransportError::Probe { .. }
        | TransportError::InvalidProbeScheme { .. } => DownloadFailure::Network,
    }
}

fn io_failure(_: io::Error) -> DownloadFailure {
    DownloadFailure::Io
}
