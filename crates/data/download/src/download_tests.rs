use std::{
    collections::BTreeMap,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use data_core::download::{
    DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus, DownloadTask,
    ReleaseFetchError, ReleaseFetcher, ReleaseFormat, ReleaseManifest, ReleasePlatformAsset,
};
use http::{
    HeaderMap, HeaderValue, Request, Response, StatusCode,
    header::{
        ACCEPT, ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED,
        LOCATION, RANGE, RETRY_AFTER,
    },
};
use hyper::{
    body::{Body, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use proptest::prelude::*;
use semver::Version;
use sha2::{Digest, Sha256};
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::{
    fs::OpenOptions,
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    runtime::{Builder, Handle, Runtime},
    sync::{Notify, mpsc},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::HttpProfile,
    hub::{TransportHub, TransportPolicy},
    proxy::router::{ProxyRule, ProxyTable, ResolvedProxy, RouteKey, SystemProxyProvider},
};
use url::Url;

use crate::{
    fetch::{
        TransferProgress, build_request_headers, ensure_parent_dir, execute_download,
        hash_existing_part, map_transport_error, open_partial_for_resume, stream_response_body,
    },
    partial::partial_path,
    provider::{DownloadProvider, compute_mb_per_second},
    range::{ContentRange, extract_validator, parse_content_range},
    release::{DEFAULT_MANIFEST_URL, DEFAULT_RELEASES_PAGE_URL, HttpReleaseFetcher},
};

fn test_runtime() -> Runtime {
    Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn test_hub() -> Arc<TransportHub> {
    Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.0.3"),
    }))
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

fn make_request(url: Url, destination: PathBuf, max_bytes: usize) -> DownloadRequest {
    DownloadRequest {
        id: DownloadId::new_v4(),
        url,
        destination,
        route_key: SmolStr::new_static("download"),
        expected_size: None,
        expected_sha256: None,
        max_bytes,
    }
}

struct StreamBody {
    rx: mpsc::Receiver<Bytes>,
}

impl Body for StreamBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

struct FailingWriter {
    fail_on_write: bool,
}

impl AsyncWrite for FailingWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.fail_on_write {
            Poll::Ready(Err(io::Error::other("injected write failure")))
        } else {
            Poll::Ready(Ok(buf.len()))
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::Error::other("injected flush failure")))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct FailingSystemProxy;

impl SystemProxyProvider for FailingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        Err(TransportError::SystemProxy {
            reason: SmolStr::new_static("proxy unavailable"),
        })
    }

    fn fingerprint(&self) -> u64 {
        1
    }
}

struct FullBytes(Option<Bytes>);

impl Body for FullBytes {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(self.0.take().map(|data| Ok(Frame::data(data))))
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        let len = self.0.as_ref().map_or(0, Bytes::len) as u64;
        hyper::body::SizeHint::with_exact(len)
    }
}

fn full_body(data: impl Into<Bytes>) -> FullBytes {
    FullBytes(Some(data.into()))
}

async fn spawn_http_server<F, Fut, B>(handle: &Handle, handler: F) -> SocketAddr
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Response<B>> + Send + 'static,
    B: Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let conn_handle = handle.clone();
    handle.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            conn_handle.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let handler = Arc::clone(&handler);
                            async move { Ok::<_, hyper::Error>(handler(req).await) }
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

async fn spawn_raw_tcp_server(handle: &Handle, response: Vec<u8>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let conn_handle = handle.clone();
    handle.spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let payload = response.clone();
            conn_handle.spawn(async move {
                let mut scratch = [0u8; 1024];
                let _ = stream.read(&mut scratch).await;
                let _ = stream.write_all(&payload).await;
                let _ = stream.flush().await;
            });
        }
    });
    addr
}

async fn wait_for_task<F>(
    rx: &mut tokio::sync::watch::Receiver<Arc<[DownloadTask]>>,
    id: DownloadId,
    predicate: F,
) -> DownloadTask
where
    F: Fn(&DownloadTask) -> bool,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            {
                let snapshot = rx.borrow_and_update();
                if let Some(task) = snapshot.iter().find(|task| task.id == id)
                    && predicate(task)
                {
                    return task.clone();
                }
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap()
}

#[test]
fn partial_path_appends_suffix_or_rejects_missing_filename() {
    assert_eq!(
        partial_path(Path::new("model.gguf")),
        Some(PathBuf::from("model.gguf.part"))
    );
    assert_eq!(
        partial_path(Path::new("/tmp/downloads/archive.tar.gz")),
        Some(PathBuf::from("/tmp/downloads/archive.tar.gz.part"))
    );
    assert_eq!(
        partial_path(Path::new("/tmp/readme")),
        Some(PathBuf::from("/tmp/readme.part"))
    );
    assert_eq!(partial_path(Path::new("")), None);
    assert_eq!(partial_path(Path::new("/")), None);
    assert_eq!(partial_path(Path::new(".")), None);
    assert_eq!(partial_path(Path::new("..")), None);
}

#[test]
fn content_range_parses_valid_and_rejects_malformed_headers() {
    assert_eq!(
        parse_content_range("bytes 0-9/10"),
        Some(ContentRange {
            start: 0,
            end: 9,
            total: Some(10)
        })
    );
    assert_eq!(
        parse_content_range("  BYTES  5-15/100 "),
        Some(ContentRange {
            start: 5,
            end: 15,
            total: Some(100)
        })
    );
    assert_eq!(
        parse_content_range("bytes 5-9/*"),
        Some(ContentRange {
            start: 5,
            end: 9,
            total: None
        })
    );

    for invalid in [
        "bytes0-9/10",
        "items 0-9/10",
        "bytes 0-9",
        "bytes 0/10",
        "bytes -9/10",
        "bytes 0-/10",
        "bytes 0-9/",
        "bytes +0-9/10",
        "bytes 0-a/10",
        "bytes 0-9/bad",
        "bytes 999999999999999999999999999-9/10",
        "bytes 10-5/20",
        "bytes 0-18446744073709551615/*",
        "bytes 0-9/9",
        "bytes 0-9/5",
    ] {
        assert_eq!(parse_content_range(invalid), None, "input={invalid}");
    }
}

#[test]
fn extract_validator_prefers_strong_etag_and_falls_back_to_last_modified() {
    let mut headers = HeaderMap::new();
    assert_eq!(extract_validator(&headers), None);

    headers.insert(
        LAST_MODIFIED,
        HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
    );
    assert_eq!(
        extract_validator(&headers),
        Some(SmolStr::new_static("Wed, 21 Oct 2015 07:28:00 GMT"))
    );

    headers.insert(ETAG, HeaderValue::from_static("W/\"weak-tag\""));
    assert_eq!(
        extract_validator(&headers),
        Some(SmolStr::new_static("Wed, 21 Oct 2015 07:28:00 GMT"))
    );

    headers.remove(LAST_MODIFIED);
    headers.insert(ETAG, HeaderValue::from_static("w/\"weak-lower\""));
    assert_eq!(extract_validator(&headers), None);

    headers.insert(ETAG, HeaderValue::from_static("   "));
    assert_eq!(extract_validator(&headers), None);

    headers.insert(ETAG, HeaderValue::from_bytes(&[0xFF]).unwrap());
    assert_eq!(extract_validator(&headers), None);

    headers.insert(
        LAST_MODIFIED,
        HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
    );
    headers.insert(ETAG, HeaderValue::from_static("  \"strong-tag\"  "));
    assert_eq!(
        extract_validator(&headers),
        Some(SmolStr::new_static("\"strong-tag\""))
    );
}

#[test]
fn fetch_request_headers_and_transport_error_mapping() {
    let h0 = build_request_headers(0, Some("\"tag\""));
    assert_eq!(h0.get(ACCEPT_ENCODING).unwrap(), "identity");
    assert!(h0.get(RANGE).is_none());
    assert!(h0.get(IF_RANGE).is_none());

    let h1 = build_request_headers(128, None);
    assert_eq!(h1.get(ACCEPT_ENCODING).unwrap(), "identity");
    assert_eq!(h1.get(RANGE).unwrap(), "bytes=128-");
    assert!(h1.get(IF_RANGE).is_none());

    let h2 = build_request_headers(128, Some("\"v1\""));
    assert_eq!(h2.get(RANGE).unwrap(), "bytes=128-");
    assert_eq!(h2.get(IF_RANGE).unwrap(), "\"v1\"");

    let h3 = build_request_headers(128, Some("bad\nval"));
    assert_eq!(h3.get(RANGE).unwrap(), "bytes=128-");
    assert!(h3.get(IF_RANGE).is_none());

    let cases = [
        (
            TransportError::InvalidProxy {
                reason: SmolStr::new_static("x"),
            },
            DownloadFailure::Proxy,
        ),
        (
            TransportError::SystemProxy {
                reason: SmolStr::new_static("x"),
            },
            DownloadFailure::Proxy,
        ),
        (
            TransportError::RedirectLimit { limit: 10 },
            DownloadFailure::Redirect,
        ),
        (
            TransportError::RedirectMissingLocation,
            DownloadFailure::Redirect,
        ),
        (
            TransportError::RedirectMalformedLocation {
                location: SmolStr::new_static("x"),
            },
            DownloadFailure::Redirect,
        ),
        (
            TransportError::RedirectDisallowedScheme {
                scheme: SmolStr::new_static("ftp"),
            },
            DownloadFailure::Redirect,
        ),
        (TransportError::RedirectDowngrade, DownloadFailure::Redirect),
        (
            TransportError::RedirectDisallowedHost {
                host: SmolStr::new_static("x"),
            },
            DownloadFailure::Redirect,
        ),
        (
            TransportError::ResponseBodyTooLarge {
                limit: 10,
                actual: Some(20),
            },
            DownloadFailure::TooLarge,
        ),
        (TransportError::Cancelled, DownloadFailure::Cancelled),
        (TransportError::Closed, DownloadFailure::Cancelled),
        (
            TransportError::ClientBuild {
                reason: SmolStr::new_static("x"),
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::Request {
                reason: SmolStr::new_static("x"),
                is_connect: true,
                is_timeout: false,
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::ResponseRead {
                reason: SmolStr::new_static("x"),
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::InvalidWebSocketScheme {
                scheme: SmolStr::new_static("x"),
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::WebSocketConnect {
                reason: SmolStr::new_static("x"),
                is_timeout: false,
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::WebSocketIo {
                reason: SmolStr::new_static("x"),
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::Probe {
                reason: SmolStr::new_static("x"),
                is_timeout: false,
            },
            DownloadFailure::Network,
        ),
        (
            TransportError::InvalidProbeScheme {
                scheme: SmolStr::new_static("x"),
            },
            DownloadFailure::Network,
        ),
    ];
    for (err, expected) in cases {
        assert_eq!(map_transport_error(err), expected);
    }
}

#[test]
fn fetch_filesystem_and_stream_writer_error_paths() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let dir = TempDir::new().unwrap();
        assert_eq!(ensure_parent_dir(Path::new("relative.bin")).await, Ok(()));

        let blocker = dir.path().join("blocker");
        tokio::fs::write(&blocker, b"x").await.unwrap();
        assert_eq!(
            ensure_parent_dir(&blocker.join("child.bin")).await,
            Err(DownloadFailure::Io)
        );

        let missing = dir.path().join("missing.part");
        let cancel = CancellationToken::new();
        let mut checksum = (Sha256::new(), [0u8; 32]);
        assert_eq!(
            open_partial_for_resume(&missing, 5, Some(&mut checksum), &cancel)
                .await
                .unwrap_err(),
            DownloadFailure::Io
        );
        assert_eq!(
            open_partial_for_resume(&missing, 5, None, &cancel)
                .await
                .unwrap_err(),
            DownloadFailure::Io
        );

        let short_file = dir.path().join("short.part");
        tokio::fs::write(&short_file, b"abc").await.unwrap();
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&short_file)
            .await
            .unwrap();
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let mut hasher = Sha256::new();
        assert_eq!(
            hash_existing_part(&mut file, 3, &mut hasher, &cancelled).await,
            Err(DownloadFailure::Cancelled)
        );
        assert_eq!(
            hash_existing_part(&mut file, 10, &mut hasher, &cancel).await,
            Err(DownloadFailure::SizeMismatch)
        );

        let write_only = dir.path().join("wo.part");
        let mut wo_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&write_only)
            .await
            .unwrap();
        assert_eq!(
            hash_existing_part(&mut wo_file, 1, &mut hasher, &cancel).await,
            Err(DownloadFailure::Io)
        );

        let addr = spawn_http_server(&handle, |_req| async {
            Response::builder()
                .status(StatusCode::OK)
                .body(full_body(Bytes::from_static(b"stream-data")))
                .unwrap()
        })
        .await;
        let hub = test_hub();
        let url = Url::parse(&format!("http://{addr}/data")).unwrap();
        let progress = TransferProgress::new(0, None, None);

        for fail_on_write in [true, false] {
            let mut resp = hub
                .http()
                .get_with_redirects(
                    &RouteKey::new_static("download"),
                    url.clone(),
                    HttpProfile::download(1024),
                    HeaderMap::new(),
                    None,
                    &cancel,
                )
                .await
                .unwrap();
            assert_eq!(
                stream_response_body(
                    &mut resp,
                    &mut FailingWriter { fail_on_write },
                    0,
                    1024,
                    None,
                    &progress,
                    &cancel,
                )
                .await,
                Err(DownloadFailure::Io)
            );
        }
    });
}

#[test]
fn execute_download_fresh_atomic_overwrite_and_empty_body() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let payload = Bytes::from_static(b"0123456789abcdef");
        let payload_ref = payload.clone();
        let addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            let data = payload_ref.clone();
            async move {
                match path.as_str() {
                    "/ok" => Response::builder()
                        .status(StatusCode::OK)
                        .header(ETAG, "\"etag-v1\"")
                        .body(full_body(data))
                        .unwrap(),
                    "/empty" => Response::builder()
                        .status(StatusCode::OK)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                }
            }
        })
        .await;

        let hub = test_hub();
        let dir = TempDir::new().unwrap();
        let cancel = CancellationToken::new();

        let bad_dest_req = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            PathBuf::new(),
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &bad_dest_req,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::InvalidDestination)
        );

        let blocking_file = dir.path().join("not_a_dir");
        tokio::fs::write(&blocking_file, b"x").await.unwrap();
        let req_bad_parent = make_request(
            Url::parse("http://127.0.0.1:1/file.bin").unwrap(),
            blocking_file.join("child.bin"),
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &req_bad_parent,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::Io)
        );

        let dest = dir.path().join("nested").join("payload.bin");
        tokio::fs::create_dir_all(dest.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&dest, b"stale-old-content").await.unwrap();
        let mut ok_req = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dest.clone(),
            1024,
        );
        ok_req.expected_size = Some(payload.len() as u64);
        ok_req.expected_sha256 = Some(sha256_bytes(&payload));
        let ok_prog = TransferProgress::new(0, ok_req.expected_size, None);
        assert_eq!(
            execute_download(&hub, &ok_req, &ok_prog, &cancel).await,
            Ok(())
        );
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), payload.as_ref());
        assert!(!partial_path(&dest).unwrap().exists());
        assert_eq!(
            ok_prog.validator(),
            Some(SmolStr::new_static("\"etag-v1\""))
        );
        assert_eq!(ok_prog.total(), Some(16));
        assert_eq!(ok_prog.downloaded(), 16);

        let empty_dest = dir.path().join("empty.bin");
        let mut empty_req = make_request(
            Url::parse(&format!("http://{addr}/empty")).unwrap(),
            empty_dest.clone(),
            1024,
        );
        empty_req.expected_size = Some(0);
        empty_req.expected_sha256 = Some(sha256_bytes(b""));
        let empty_prog = TransferProgress::new(0, None, None);
        assert_eq!(
            execute_download(&hub, &empty_req, &empty_prog, &cancel).await,
            Ok(())
        );
        assert_eq!(empty_prog.total(), Some(0));
        assert!(tokio::fs::read(&empty_dest).await.unwrap().is_empty());

        let part_is_dir_dest = dir.path().join("part_dir.bin");
        tokio::fs::create_dir(partial_path(&part_is_dir_dest).unwrap())
            .await
            .unwrap();
        let part_dir_req = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            part_is_dir_dest,
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &part_dir_req,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::Io)
        );

        let dest_is_dir = dir.path().join("dest_dir.bin");
        tokio::fs::create_dir(&dest_is_dir).await.unwrap();
        let dest_dir_req = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dest_is_dir,
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &dest_dir_req,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::Io)
        );
    });
}

#[test]
fn execute_download_range_resume_and_non_range_200_fallback() {
    struct SeenRequest {
        path: String,
        accept_encoding: Option<String>,
        range: Option<String>,
        if_range: Option<String>,
    }

    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let seen_headers = Arc::new(Mutex::new(Vec::<SeenRequest>::new()));
        let seen_ref = Arc::clone(&seen_headers);
        let payload = Bytes::from_static(b"0123456789abcdef");
        let payload_ref = payload.clone();

        let addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            seen_ref.lock().push(SeenRequest {
                path: path.clone(),
                accept_encoding: req
                    .headers()
                    .get(ACCEPT_ENCODING)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
                range: req
                    .headers()
                    .get(RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
                if_range: req
                    .headers()
                    .get(IF_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
            });
            let data = payload_ref.clone();
            async move {
                match path.as_str() {
                    "/fallback-200" => Response::builder()
                        .status(StatusCode::OK)
                        .header(ETAG, "\"etag-v2\"")
                        .body(full_body(Bytes::from_static(b"fresh-replacement")))
                        .unwrap(),
                    "/resume-ok" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(ETAG, "\"etag-v1\"")
                        .header(CONTENT_RANGE, "bytes 6-15/16")
                        .body(full_body(data.slice(6..)))
                        .unwrap(),
                    "/resume-star" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 6-15/*")
                        .body(full_body(data.slice(6..)))
                        .unwrap(),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                }
            }
        })
        .await;

        let hub = test_hub();
        let dir = TempDir::new().unwrap();
        let cancel = CancellationToken::new();

        let fallback_dest = dir.path().join("fallback.bin");
        tokio::fs::write(partial_path(&fallback_dest).unwrap(), b"012345")
            .await
            .unwrap();
        let fallback_req = make_request(
            Url::parse(&format!("http://{addr}/fallback-200")).unwrap(),
            fallback_dest.clone(),
            1024,
        );
        let fallback_prog =
            TransferProgress::new(6, None, Some(SmolStr::new_static("\"etag-v1\"")));
        assert_eq!(
            execute_download(&hub, &fallback_req, &fallback_prog, &cancel).await,
            Ok(())
        );
        assert_eq!(
            tokio::fs::read(&fallback_dest).await.unwrap(),
            b"fresh-replacement"
        );
        assert_eq!(
            fallback_prog.validator(),
            Some(SmolStr::new_static("\"etag-v2\""))
        );

        let resume_sha_dest = dir.path().join("resume_sha.bin");
        tokio::fs::write(partial_path(&resume_sha_dest).unwrap(), &payload[..6])
            .await
            .unwrap();
        let mut resume_sha_req = make_request(
            Url::parse(&format!("http://{addr}/resume-ok")).unwrap(),
            resume_sha_dest.clone(),
            1024,
        );
        resume_sha_req.expected_size = Some(16);
        resume_sha_req.expected_sha256 = Some(sha256_bytes(&payload));
        let resume_sha_prog =
            TransferProgress::new(6, Some(16), Some(SmolStr::new_static("\"etag-v1\"")));
        assert_eq!(
            execute_download(&hub, &resume_sha_req, &resume_sha_prog, &cancel).await,
            Ok(())
        );
        assert_eq!(
            tokio::fs::read(&resume_sha_dest).await.unwrap(),
            payload.as_ref()
        );
        assert!(!partial_path(&resume_sha_dest).unwrap().exists());

        let resume_star_dest = dir.path().join("resume_star.bin");
        tokio::fs::write(partial_path(&resume_star_dest).unwrap(), &payload[..6])
            .await
            .unwrap();
        let resume_star_req = make_request(
            Url::parse(&format!("http://{addr}/resume-star")).unwrap(),
            resume_star_dest.clone(),
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &resume_star_req,
                &TransferProgress::new(6, None, None),
                &cancel,
            )
            .await,
            Ok(())
        );
        assert_eq!(
            tokio::fs::read(&resume_star_dest).await.unwrap(),
            payload.as_ref()
        );

        let headers_log = seen_headers.lock();
        assert!(headers_log.iter().any(|seen| {
            seen.path == "/resume-ok"
                && seen.accept_encoding.as_deref() == Some("identity")
                && seen.range.as_deref() == Some("bytes=6-")
                && seen.if_range.as_deref() == Some("\"etag-v1\"")
        }));
    });
}

#[test]
fn execute_download_range_rejection_and_416_truncation_matrix() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let payload = Bytes::from_static(b"0123456789abcdef");
        let payload_ref = payload.clone();

        let addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            let data = payload_ref.clone();
            async move {
                match path.as_str() {
                    "/resume-ok" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 6-15/16")
                        .body(full_body(data.slice(6..)))
                        .unwrap(),
                    "/resume-star" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 6-15/*")
                        .body(full_body(data.slice(6..)))
                        .unwrap(),
                    "/resume-no-cr" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .body(full_body(data.slice(6..)))
                        .unwrap(),
                    "/resume-bad-start" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 4-15/16")
                        .body(full_body(data.slice(4..)))
                        .unwrap(),
                    "/resume-bad-len" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 6-15/16")
                        .body(full_body(Bytes::from_static(b"short")))
                        .unwrap(),
                    "/resume-window" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 6-10/16")
                        .body(full_body(data.slice(6..11)))
                        .unwrap(),
                    "/resume-too-large-total" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 6-15/100")
                        .body(full_body(data.slice(6..)))
                        .unwrap(),
                    "/416" => Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                }
            }
        })
        .await;

        let hub = test_hub();
        let dir = TempDir::new().unwrap();
        let cancel = CancellationToken::new();

        let unsolicited_dest = dir.path().join("unsolicited.bin");
        let unsolicited_req = make_request(
            Url::parse(&format!("http://{addr}/resume-ok")).unwrap(),
            unsolicited_dest.clone(),
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &unsolicited_req,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::RangeRejected)
        );
        assert!(!unsolicited_dest.exists());

        for (endpoint, max_bytes, expected_size, expected_err) in [
            ("/resume-no-cr", 1024, None, DownloadFailure::RangeRejected),
            (
                "/resume-bad-start",
                1024,
                None,
                DownloadFailure::RangeRejected,
            ),
            (
                "/resume-bad-len",
                1024,
                None,
                DownloadFailure::RangeRejected,
            ),
            ("/resume-window", 1024, None, DownloadFailure::RangeRejected),
            (
                "/resume-too-large-total",
                50,
                None,
                DownloadFailure::TooLarge,
            ),
            ("/resume-star", 10, None, DownloadFailure::TooLarge),
            (
                "/resume-star",
                1024,
                Some(20),
                DownloadFailure::SizeMismatch,
            ),
        ] {
            let p_dest = dir.path().join(format!(
                "r_{}_{}.bin",
                endpoint.trim_start_matches('/'),
                max_bytes
            ));
            tokio::fs::write(partial_path(&p_dest).unwrap(), &payload[..6])
                .await
                .unwrap();
            let mut req = make_request(
                Url::parse(&format!("http://{addr}{endpoint}")).unwrap(),
                p_dest.clone(),
                max_bytes,
            );
            req.expected_size = expected_size;
            assert_eq!(
                execute_download(&hub, &req, &TransferProgress::new(6, None, None), &cancel).await,
                Err(expected_err)
            );
            assert!(!p_dest.exists());
        }

        let r416_dest = dir.path().join("r416.bin");
        let r416_part = partial_path(&r416_dest).unwrap();
        tokio::fs::write(&r416_part, b"stale-partial-bytes")
            .await
            .unwrap();
        let r416_req = make_request(
            Url::parse(&format!("http://{addr}/416")).unwrap(),
            r416_dest.clone(),
            1024,
        );
        let r416_prog = TransferProgress::new(19, None, Some(SmolStr::new_static("\"v1\"")));
        assert_eq!(
            execute_download(&hub, &r416_req, &r416_prog, &cancel).await,
            Err(DownloadFailure::RangeRejected)
        );
        assert_eq!(tokio::fs::metadata(&r416_part).await.unwrap().len(), 0);
        assert_eq!(r416_prog.validator(), None);
        assert_eq!(r416_prog.downloaded(), 0);
        assert!(!r416_dest.exists());
    });
}

#[test]
fn execute_download_checksum_size_limit_and_chunked_rollback_matrix() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let payload = Bytes::from_static(b"0123456789abcdef");
        let payload_ref = payload.clone();
        let addr = spawn_http_server(&handle, move |_req: Request<Incoming>| {
            let data = payload_ref.clone();
            async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(ETAG, "\"etag-v1\"")
                    .body(full_body(data))
                    .unwrap()
            }
        })
        .await;

        let chunked_ok_addr = spawn_raw_tcp_server(
            &handle,
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
                .to_vec(),
        )
        .await;

        let hub = test_hub();
        let dir = TempDir::new().unwrap();
        let cancel = CancellationToken::new();

        let mut too_large_expected = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dir.path().join("x.bin"),
            10,
        );
        too_large_expected.expected_size = Some(11);
        assert_eq!(
            execute_download(
                &hub,
                &too_large_expected,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::TooLarge)
        );
        assert!(!too_large_expected.destination.exists());

        let too_large_cl = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dir.path().join("cl_large.bin"),
            8,
        );
        assert_eq!(
            execute_download(
                &hub,
                &too_large_cl,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::TooLarge)
        );
        assert!(!too_large_cl.destination.exists());

        let mut mismatch_cl = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dir.path().join("cl_mismatch.bin"),
            1024,
        );
        mismatch_cl.expected_size = Some(15);
        assert_eq!(
            execute_download(
                &hub,
                &mismatch_cl,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::SizeMismatch)
        );
        assert!(!mismatch_cl.destination.exists());

        let mut bad_sha = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dir.path().join("bad_sha.bin"),
            1024,
        );
        bad_sha.expected_sha256 = Some([0xAA; 32]);
        let bad_sha_prog = TransferProgress::new(0, None, Some(SmolStr::new_static("\"old\"")));
        assert_eq!(
            execute_download(&hub, &bad_sha, &bad_sha_prog, &cancel).await,
            Err(DownloadFailure::ChecksumMismatch)
        );
        assert!(!partial_path(&bad_sha.destination).unwrap().exists());
        assert!(!bad_sha.destination.exists());
        assert_eq!(bad_sha_prog.validator(), None);
        assert_eq!(bad_sha_prog.downloaded(), 0);

        let chunked_dest = dir.path().join("chunked.bin");
        let chunked_req = make_request(
            Url::parse(&format!("http://{chunked_ok_addr}/chunked")).unwrap(),
            chunked_dest.clone(),
            1024,
        );
        let chunked_prog = TransferProgress::new(0, None, None);
        assert_eq!(
            execute_download(&hub, &chunked_req, &chunked_prog, &cancel).await,
            Ok(())
        );
        assert_eq!(chunked_prog.total(), None);
        assert_eq!(tokio::fs::read(&chunked_dest).await.unwrap(), b"hello world");

        let chunked_large = make_request(
            Url::parse(&format!("http://{chunked_ok_addr}/chunked")).unwrap(),
            dir.path().join("chunked_large.bin"),
            8,
        );
        assert_eq!(
            execute_download(
                &hub,
                &chunked_large,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::TooLarge)
        );
        assert!(!chunked_large.destination.exists());

        let mut chunked_size_mismatch = make_request(
            Url::parse(&format!("http://{chunked_ok_addr}/chunked")).unwrap(),
            dir.path().join("chunked_mismatch.bin"),
            1024,
        );
        chunked_size_mismatch.expected_size = Some(99);
        assert_eq!(
            execute_download(
                &hub,
                &chunked_size_mismatch,
                &TransferProgress::new(0, None, None),
                &cancel,
            )
            .await,
            Err(DownloadFailure::SizeMismatch)
        );
        assert!(
            !partial_path(&chunked_size_mismatch.destination)
                .unwrap()
                .exists()
        );
        assert!(!chunked_size_mismatch.destination.exists());

        let trunc_dest = dir.path().join("resume_fail.bin");
        let trunc_part = partial_path(&trunc_dest).unwrap();
        tokio::fs::write(&trunc_part, b"hello").await.unwrap();
        let part_for_srv = trunc_part.clone();
        let trunc_srv_addr = spawn_http_server(&handle, move |_req| {
            let part_for_srv = part_for_srv.clone();
            async move {
                let _ = tokio::fs::write(&part_for_srv, b"").await;
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(CONTENT_RANGE, "bytes 5-9/10")
                    .header(CONTENT_LENGTH, "5")
                    .body(full_body(Bytes::from_static(b"world")))
                    .unwrap()
            }
        })
        .await;
        let mut req_resume = make_request(
            Url::parse(&format!("http://{trunc_srv_addr}/file.bin")).unwrap(),
            trunc_dest.clone(),
            1024,
        );
        req_resume.expected_sha256 = Some(sha256_bytes(b"helloworld"));
        assert_eq!(
            execute_download(
                &hub,
                &req_resume,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Err(DownloadFailure::SizeMismatch)
        );
        assert!(!trunc_dest.exists());
    });
}

#[test]
fn execute_download_redirects_http_statuses_network_proxy_and_mid_cancel() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let payload = Bytes::from_static(b"0123456789abcdef");
        let payload_ref = payload.clone();
        let first_chunk_delivered = Arc::new(Notify::new());
        let delivered_ref = Arc::clone(&first_chunk_delivered);
        let stream_handle = handle.clone();

        let addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            let data = payload_ref.clone();
            let delivered = Arc::clone(&delivered_ref);
            let spawner = stream_handle.clone();
            async move {
                match path.as_str() {
                    "/ok" => {
                        let (tx, rx) = mpsc::channel(2);
                        let _ = tx.send(data).await;
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_LENGTH, "16")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/slow-cancel" => {
                        let (tx, rx) = mpsc::channel(4);
                        spawner.spawn(async move {
                            let _ = tx.send(Bytes::from_static(b"012345")).await;
                            delivered.notify_waiters();
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        });
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_LENGTH, "16")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/304" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::NOT_MODIFIED)
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/404" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/429" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::TOO_MANY_REQUESTS)
                            .header(RETRY_AFTER, "2")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/503" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::SERVICE_UNAVAILABLE)
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/redir-ok" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::FOUND)
                            .header(LOCATION, "/ok")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/redir-loop" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::FOUND)
                            .header(LOCATION, "/redir-loop")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/redir-ftp" => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::FOUND)
                            .header(LOCATION, "ftp://example.com/file")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    _ => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                }
            }
        })
        .await;

        let truncated_addr = spawn_raw_tcp_server(
            &handle,
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello".to_vec(),
        )
        .await;

        let hub = test_hub();
        let dir = TempDir::new().unwrap();
        let cancel = CancellationToken::new();

        let redir_ok_dest = dir.path().join("redir_ok.bin");
        let redir_ok_req = make_request(
            Url::parse(&format!("http://{addr}/redir-ok")).unwrap(),
            redir_ok_dest.clone(),
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &redir_ok_req,
                &TransferProgress::new(0, None, None),
                &cancel
            )
            .await,
            Ok(())
        );
        assert_eq!(
            tokio::fs::read(&redir_ok_dest).await.unwrap(),
            payload.as_ref()
        );

        for (endpoint, expected_err) in [
            ("/redir-loop", DownloadFailure::Redirect),
            ("/redir-ftp", DownloadFailure::Redirect),
            ("/304", DownloadFailure::HttpStatus(304)),
            ("/404", DownloadFailure::HttpStatus(404)),
            ("/429", DownloadFailure::HttpStatus(429)),
            ("/503", DownloadFailure::HttpStatus(503)),
            ("/500", DownloadFailure::HttpStatus(500)),
        ] {
            let dest = dir
                .path()
                .join(format!("e_{}.bin", endpoint.trim_start_matches('/')));
            let req = make_request(
                Url::parse(&format!("http://{addr}{endpoint}")).unwrap(),
                dest.clone(),
                1024,
            );
            assert_eq!(
                execute_download(&hub, &req, &TransferProgress::new(0, None, None), &cancel).await,
                Err(expected_err)
            );
            assert!(!dest.exists());
        }

        let truncated_req = make_request(
            Url::parse(&format!("http://{truncated_addr}/trunc")).unwrap(),
            dir.path().join("trunc.bin"),
            1024,
        );
        assert_eq!(
            execute_download(
                &hub,
                &truncated_req,
                &TransferProgress::new(0, None, None),
                &cancel,
            )
            .await,
            Err(DownloadFailure::Network)
        );

        let cancel_mid = CancellationToken::new();
        let cancel_dest = dir.path().join("mid_cancel.bin");
        let cancel_req = make_request(
            Url::parse(&format!("http://{addr}/slow-cancel")).unwrap(),
            cancel_dest.clone(),
            1024,
        );
        let cancel_prog = Arc::new(TransferProgress::new(0, None, None));
        let prog_watcher = Arc::clone(&cancel_prog);
        let cancel_trigger = cancel_mid.clone();
        let waiter = handle.spawn(async move {
            first_chunk_delivered.notified().await;
            while prog_watcher.downloaded() < 6 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            cancel_trigger.cancel();
        });
        assert_eq!(
            execute_download(&hub, &cancel_req, &cancel_prog, &cancel_mid).await,
            Err(DownloadFailure::Cancelled)
        );
        waiter.await.unwrap();
        assert!(!cancel_dest.exists());
        assert_eq!(
            tokio::fs::read(partial_path(&cancel_dest).unwrap())
                .await
                .unwrap(),
            b"012345"
        );

        let proxy_hub = Arc::new(TransportHub::with_system_proxy(
            TransportPolicy {
                allow_plaintext: true,
                extra_root_certificates: Vec::new(),
                user_agent: SmolStr::new_static("KytrixTest/0.0.3"),
            },
            ProxyTable::default().with_default(ProxyRule::System),
            Arc::new(FailingSystemProxy),
        ));
        let proxy_req = make_request(
            Url::parse(&format!("http://{addr}/ok")).unwrap(),
            dir.path().join("proxy.bin"),
            1024,
        );
        assert_eq!(
            execute_download(
                &proxy_hub,
                &proxy_req,
                &TransferProgress::new(0, None, None),
                &cancel,
            )
            .await,
            Err(DownloadFailure::Proxy)
        );
    });
}

#[test]
fn compute_mb_per_second_handles_zero_negative_and_positive_deltas() {
    assert_eq!(compute_mb_per_second(0, 1024, Duration::ZERO), 0.0);
    assert_eq!(compute_mb_per_second(100, 100, Duration::from_secs(1)), 0.0);
    assert_eq!(compute_mb_per_second(200, 100, Duration::from_secs(1)), 0.0);
    let speed = compute_mb_per_second(0, 1024 * 1024, Duration::from_secs(2));
    assert!((speed - 0.5).abs() < 1e-6);
}

#[test]
fn download_provider_pause_resume_delete_and_retry_matrix() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let full_payload: Bytes = Bytes::from(vec![0x5Au8; 16 * 1024]);
        let expected_sha = sha256_bytes(&full_payload);
        let first_chunk_sent = Arc::new(Notify::new());
        let allow_finish = Arc::new(AtomicBool::new(false));
        let observed_if_range: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let retry_attempt_counter = Arc::new(AtomicUsize::new(0));

        let payload_ref = full_payload.clone();
        let notify_ref = Arc::clone(&first_chunk_sent);
        let allow_ref = Arc::clone(&allow_finish);
        let if_range_ref = Arc::clone(&observed_if_range);
        let retry_counter_ref = Arc::clone(&retry_attempt_counter);
        let stream_handle = handle.clone();

        let addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            let range_hdr = req
                .headers()
                .get(RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let if_range_hdr = req
                .headers()
                .get(IF_RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let data = payload_ref.clone();
            let notify = Arc::clone(&notify_ref);
            let allow = Arc::clone(&allow_ref);
            let if_range_store = Arc::clone(&if_range_ref);
            let retry_counter = Arc::clone(&retry_counter_ref);
            let spawner = stream_handle.clone();

            async move {
                match path.as_str() {
                    "/throttled" => {
                        let (tx, rx) = mpsc::channel(4);
                        if let Some(range) = range_hdr {
                            *if_range_store.lock() = if_range_hdr;
                            let offset: usize = range
                                .strip_prefix("bytes=")
                                .and_then(|s| s.strip_suffix('-'))
                                .unwrap()
                                .parse()
                                .unwrap();
                            let tail = data.slice(offset..);
                            let total = data.len();
                            let end = total - 1;
                            let tail_len = tail.len();
                            spawner.spawn(async move {
                                let _ = tx.send(tail).await;
                            });
                            Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .header(ETAG, "\"throttled-v1\"")
                                .header(CONTENT_RANGE, format!("bytes {offset}-{end}/{total}"))
                                .header(CONTENT_LENGTH, tail_len.to_string())
                                .body(StreamBody { rx })
                                .unwrap()
                        } else {
                            let first = data.slice(..4096);
                            let rest = data.slice(4096..);
                            let total = data.len();
                            spawner.spawn(async move {
                                let _ = tx.send(first).await;
                                notify.notify_waiters();
                                while !allow.load(Ordering::Acquire) {
                                    tokio::time::sleep(Duration::from_millis(10)).await;
                                }
                                let _ = tx.send(rest).await;
                            });
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(ETAG, "\"throttled-v1\"")
                                .header(CONTENT_LENGTH, total.to_string())
                                .body(StreamBody { rx })
                                .unwrap()
                        }
                    }
                    "/hang" => {
                        let (tx, rx) = mpsc::channel(4);
                        let first = data.slice(..2048);
                        spawner.spawn(async move {
                            let _ = tx.send(first).await;
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        });
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_LENGTH, data.len().to_string())
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    "/retry-429-503" => {
                        let attempt = retry_counter.fetch_add(1, Ordering::AcqRel);
                        let (tx, rx) = mpsc::channel(2);
                        match attempt {
                            0 => Response::builder()
                                .status(StatusCode::TOO_MANY_REQUESTS)
                                .header(RETRY_AFTER, "0")
                                .body(StreamBody { rx })
                                .unwrap(),
                            1 => Response::builder()
                                .status(StatusCode::SERVICE_UNAVAILABLE)
                                .body(StreamBody { rx })
                                .unwrap(),
                            _ => {
                                let total = data.len();
                                spawner.spawn(async move {
                                    let _ = tx.send(data).await;
                                });
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header(CONTENT_LENGTH, total.to_string())
                                    .body(StreamBody { rx })
                                    .unwrap()
                            }
                        }
                    }
                    _ => {
                        let (_tx, rx) = mpsc::channel(1);
                        Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                }
            }
        })
        .await;

        let hub = test_hub();
        let default_provider = DownloadProvider::new(handle.clone(), Arc::clone(&hub));
        assert!(default_provider.tasks().is_empty());
        drop(default_provider);

        let provider = DownloadProvider::with_progress_interval(
            handle.clone(),
            Arc::clone(&hub),
            Duration::from_millis(15),
        );
        let mut sub1 = provider.subscribe();
        let mut sub2 = provider.subscribe();
        let dir = TempDir::new().unwrap();

        let invalid_req = make_request(
            Url::parse(&format!("http://{addr}/throttled")).unwrap(),
            PathBuf::new(),
            1024 * 1024,
        );
        assert_eq!(
            provider.enqueue(invalid_req).await,
            Err(DownloadFailure::InvalidDestination)
        );

        let dest1 = dir.path().join("resumable.bin");
        let mut req1 = make_request(
            Url::parse(&format!("http://{addr}/throttled")).unwrap(),
            dest1.clone(),
            1024 * 1024,
        );
        req1.expected_size = Some(full_payload.len() as u64);
        req1.expected_sha256 = Some(expected_sha);
        let id1 = req1.id;

        assert_eq!(provider.enqueue(req1.clone()).await, Ok(()));
        assert_eq!(
            provider.enqueue(req1).await,
            Err(DownloadFailure::DuplicateId)
        );

        first_chunk_sent.notified().await;

        let ticked = wait_for_task(&mut sub1, id1, |task| {
            task.status == DownloadStatus::Downloading && task.downloaded_bytes >= 4096
        })
        .await;
        assert_eq!(ticked.total_bytes, Some(full_payload.len() as u64));

        let ticked2 = wait_for_task(&mut sub2, id1, |task| {
            task.status == DownloadStatus::Downloading && task.downloaded_bytes >= 4096
        })
        .await;
        assert_eq!(ticked2.downloaded_bytes, ticked.downloaded_bytes);

        provider.resume(id1).await;

        let ((), ()) = tokio::join!(provider.pause(id1), provider.pause(id1));
        let paused =
            wait_for_task(&mut sub1, id1, |task| task.status == DownloadStatus::Paused).await;
        assert_eq!(paused.mb_per_second, 0.0);
        assert_eq!(
            tokio::fs::metadata(partial_path(&dest1).unwrap())
                .await
                .unwrap()
                .len(),
            4096
        );

        provider.pause(id1).await;
        provider.pause(DownloadId::new_v4()).await;
        provider.resume(DownloadId::new_v4()).await;
        provider.delete(DownloadId::new_v4()).await;

        provider.resume(id1).await;
        let done1 = wait_for_task(&mut sub1, id1, |task| {
            task.status == DownloadStatus::Completed
        })
        .await;
        assert_eq!(done1.downloaded_bytes, full_payload.len() as u64);
        assert_eq!(
            tokio::fs::read(&dest1).await.unwrap(),
            full_payload.as_ref()
        );
        assert_eq!(
            observed_if_range.lock().as_deref(),
            Some("\"throttled-v1\"")
        );

        provider.delete(id1).await;
        assert!(!dest1.exists());
        assert!(provider.tasks().is_empty());

        let dest2 = dir.path().join("retry_backoff.bin");
        let mut req2 = make_request(
            Url::parse(&format!("http://{addr}/retry-429-503")).unwrap(),
            dest2.clone(),
            1024 * 1024,
        );
        req2.expected_sha256 = Some(expected_sha);
        let id2 = req2.id;
        provider.enqueue(req2).await.unwrap();

        let expected_statuses = [
            DownloadFailure::HttpStatus(429),
            DownloadFailure::HttpStatus(503),
        ];
        for (attempt_idx, failure) in expected_statuses.into_iter().enumerate() {
            let failed = wait_for_task(&mut sub1, id2, |task| {
                task.status == DownloadStatus::Failed(failure)
            })
            .await;
            assert_eq!(failed.mb_per_second, 0.0);
            tokio::time::sleep(Duration::from_millis(5 * (1 << attempt_idx))).await;
            provider.resume(id2).await;
        }
        wait_for_task(&mut sub1, id2, |task| {
            task.status == DownloadStatus::Completed
        })
        .await;
        assert_eq!(
            tokio::fs::read(&dest2).await.unwrap(),
            full_payload.as_ref()
        );

        let dest3 = dir.path().join("active_delete.bin");
        let req3 = make_request(
            Url::parse(&format!("http://{addr}/hang")).unwrap(),
            dest3.clone(),
            1024 * 1024,
        );
        let id3 = req3.id;
        provider.enqueue(req3).await.unwrap();
        wait_for_task(&mut sub1, id3, |task| {
            task.status == DownloadStatus::Downloading && task.downloaded_bytes >= 2048
        })
        .await;
        assert_eq!(provider.tasks().len(), 2);

        let ((), ()) = tokio::join!(provider.delete(id3), provider.pause(id3));
        assert!(!partial_path(&dest3).unwrap().exists());
        assert!(!dest3.exists());
        assert_eq!(provider.tasks().len(), 1);

        let shutdown_hub = test_hub();
        let shutdown_provider = DownloadProvider::with_progress_interval(
            handle.clone(),
            Arc::clone(&shutdown_hub),
            Duration::from_millis(20),
        );
        let mut sub_sd = shutdown_provider.subscribe();
        let req_sd = make_request(
            Url::parse(&format!("http://{addr}/hang")).unwrap(),
            dir.path().join("shutdown.bin"),
            1024 * 1024,
        );
        let id_sd = req_sd.id;
        shutdown_provider.enqueue(req_sd).await.unwrap();
        wait_for_task(&mut sub_sd, id_sd, |task| {
            task.status == DownloadStatus::Downloading && task.downloaded_bytes >= 2048
        })
        .await;
        assert!(shutdown_hub.shutdown(Duration::from_secs(2)).await);
        wait_for_task(&mut sub_sd, id_sd, |task| {
            task.status == DownloadStatus::Failed(DownloadFailure::Cancelled)
        })
        .await;

        allow_finish.store(true, Ordering::Release);
    });
}

#[test]
fn download_provider_drop_and_inner_guard_edges() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let addr = spawn_http_server(&handle, |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            async move {
                match path.as_str() {
                    "/hang" => {
                        let (tx, rx) = mpsc::channel(2);
                        let _ = tx.send(Bytes::from_static(b"partial")).await;
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            drop(tx);
                        });
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_LENGTH, "1024")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                    _ => {
                        let (tx, rx) = mpsc::channel(1);
                        let _ = tx.send(Bytes::from_static(b"done")).await;
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(CONTENT_LENGTH, "4")
                            .body(StreamBody { rx })
                            .unwrap()
                    }
                }
            }
        })
        .await;

        let hub = test_hub();
        let dir = TempDir::new().unwrap();

        let drop_provider = DownloadProvider::with_progress_interval(
            handle.clone(),
            Arc::clone(&hub),
            Duration::from_millis(10),
        );
        let mut drop_rx = drop_provider.subscribe();
        let drop_dest = dir.path().join("dropped.bin");
        let drop_req = make_request(
            Url::parse(&format!("http://{addr}/hang")).unwrap(),
            drop_dest.clone(),
            1024,
        );
        let drop_id = drop_req.id;
        drop_provider.enqueue(drop_req).await.unwrap();
        wait_for_task(&mut drop_rx, drop_id, |task| {
            task.status == DownloadStatus::Downloading && task.downloaded_bytes >= 7
        })
        .await;
        drop(drop_provider);
        wait_for_task(&mut drop_rx, drop_id, |task| {
            task.status == DownloadStatus::Failed(DownloadFailure::Cancelled)
        })
        .await;
        assert!(!drop_dest.exists());

        let provider = DownloadProvider::new(handle.clone(), Arc::clone(&hub));
        let unknown_id = DownloadId::new_v4();
        provider
            .inner()
            .update_progress(unknown_id, 10, Some(20), 1.0);
        provider
            .inner()
            .finish_run(unknown_id, &TransferProgress::new(0, None, None), Ok(()));

        let done_dest = dir.path().join("done.bin");
        let done_req = make_request(
            Url::parse(&format!("http://{addr}/done.bin")).unwrap(),
            done_dest,
            1024,
        );
        let done_id = done_req.id;
        let mut rx = provider.subscribe();
        provider.enqueue(done_req).await.unwrap();
        wait_for_task(&mut rx, done_id, |task| {
            task.status == DownloadStatus::Completed
        })
        .await;
        provider.inner().update_progress(done_id, 2, Some(4), 0.5);
        provider
            .inner()
            .finish_run(done_id, &TransferProgress::new(0, None, None), Ok(()));
    });
}

#[test]
fn release_fetcher_constants_manifest_and_error_matrix() {
    assert_eq!(
        DEFAULT_MANIFEST_URL,
        "https://github.com/kytrix-industries/kytrix/releases/latest/download/latest.json"
    );
    assert_eq!(
        DEFAULT_RELEASES_PAGE_URL,
        "https://github.com/kytrix-industries/kytrix/releases/latest"
    );

    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let seen_accept = Arc::new(Mutex::new(None::<String>));
        let accept_ref = Arc::clone(&seen_accept);

        let addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            if let Some(val) = req.headers().get(ACCEPT).and_then(|v| v.to_str().ok()) {
                *accept_ref.lock() = Some(val.to_owned());
            }
            async move {
                match path.as_str() {
                    "/latest.json" => Response::builder()
                        .status(StatusCode::OK)
                        .body(full_body(Bytes::from_static(
                            br#"{
                                "version": "1.2.0",
                                "notes": { "en": "Release notes", "zh": "Chinese notes" },
                                "pub_date": "2026-01-01T00:00:00Z",
                                "platforms": {
                                    "windows-x86_64": { "url": "https://example.com/setup.exe", "format": "nsis" },
                                    "macos-aarch64": { "url": "https://example.com/app.tar.gz", "format": "app" },
                                    "linux-x86_64": { "url": "https://example.com/app.AppImage", "format": "appimage" }
                                }
                            }"#,
                        )))
                        .unwrap(),
                    "/redir" => Response::builder()
                        .status(StatusCode::FOUND)
                        .header(LOCATION, "/latest.json")
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    "/204" => Response::builder()
                        .status(StatusCode::NO_CONTENT)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    "/429" => Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    "/500" => Response::builder()
                        .status(StatusCode::INTERNAL_SERVER_ERROR)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    "/bad-json" => Response::builder()
                        .status(StatusCode::OK)
                        .body(full_body(Bytes::from_static(b"{not json")))
                        .unwrap(),
                    "/bad-scheme" => Response::builder()
                        .status(StatusCode::OK)
                        .body(full_body(Bytes::from_static(
                            br#"{
                                "version": "2.0.0",
                                "platforms": {
                                    "windows-x86_64": { "url": "ftp://example.com/setup.exe", "format": "nsis" }
                                }
                            }"#,
                        )))
                        .unwrap(),
                    "/too-big" => Response::builder()
                        .status(StatusCode::OK)
                        .body(full_body(Bytes::from(vec![b'a'; 65 * 1024])))
                        .unwrap(),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                }
            }
        })
        .await;

        let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);

        let hub = test_hub();
        let cancel = CancellationToken::new();
        let v1 = Version::parse("1.0.0").unwrap();
        let v1_2 = Version::parse("1.2.0").unwrap();
        let v2 = Version::parse("2.0.0").unwrap();

        let default_fetcher =
            HttpReleaseFetcher::with_default_url(Arc::clone(&hub), RouteKey::new_static("updater"));
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(
            default_fetcher.fetch_latest(&v1, &cancelled).await,
            Err(ReleaseFetchError::Cancelled)
        );

        let fetcher = HttpReleaseFetcher::new(
            Arc::clone(&hub),
            Url::parse(&format!("http://{addr}/redir")).unwrap(),
            RouteKey::new_static("updater"),
            "windows-x86_64",
        );
        let manifest = fetcher.fetch_latest(&v1, &cancel).await.unwrap().unwrap();
        assert_eq!(manifest.version, v1_2);
        assert_eq!(manifest.note_for("zh"), Some("Chinese notes"));
        assert_eq!(manifest.note_for("fr"), Some("Release notes"));
        assert_eq!(
            manifest.asset_for("windows-x86_64").unwrap().format,
            ReleaseFormat::Nsis
        );
        assert_eq!(
            manifest.asset_for("macos-aarch64").unwrap().format,
            ReleaseFormat::App
        );
        assert_eq!(
            manifest.asset_for("linux-x86_64").unwrap().format,
            ReleaseFormat::AppImage
        );
        assert_eq!(seen_accept.lock().as_deref(), Some("application/json"));

        assert_eq!(fetcher.fetch_latest(&v1_2, &cancel).await, Ok(None));
        assert_eq!(fetcher.fetch_latest(&v2, &cancel).await, Ok(None));

        let unsupported = HttpReleaseFetcher::new(
            Arc::clone(&hub),
            Url::parse(&format!("http://{addr}/latest.json")).unwrap(),
            RouteKey::new_static("updater"),
            "freebsd-x86_64",
        );
        assert_eq!(
            unsupported.fetch_latest(&v1, &cancel).await,
            Err(ReleaseFetchError::UnsupportedPlatform {
                platform: SmolStr::new_static("freebsd-x86_64")
            })
        );

        for (endpoint, expected) in [
            ("/204", Ok(None)),
            ("/429", Err(ReleaseFetchError::HttpStatus(429))),
            ("/500", Err(ReleaseFetchError::HttpStatus(500))),
        ] {
            let f = HttpReleaseFetcher::new(
                Arc::clone(&hub),
                Url::parse(&format!("http://{addr}{endpoint}")).unwrap(),
                RouteKey::new_static("updater"),
                "windows-x86_64",
            );
            assert_eq!(f.fetch_latest(&v1, &cancel).await, expected);
        }

        for endpoint in ["/bad-json", "/bad-scheme", "/too-big"] {
            let f = HttpReleaseFetcher::new(
                Arc::clone(&hub),
                Url::parse(&format!("http://{addr}{endpoint}")).unwrap(),
                RouteKey::new_static("updater"),
                "windows-x86_64",
            );
            assert!(matches!(
                f.fetch_latest(&v1, &cancel).await,
                Err(ReleaseFetchError::InvalidManifest { .. })
            ));
        }

        let f_net = HttpReleaseFetcher::new(
            Arc::clone(&hub),
            Url::parse(&format!("http://{closed_addr}/latest.json")).unwrap(),
            RouteKey::new_static("updater"),
            "windows-x86_64",
        );
        assert!(matches!(
            f_net.fetch_latest(&v1, &cancel).await,
            Err(ReleaseFetchError::Transport { .. })
        ));
    });
}

proptest! {
    #[test]
    fn prop_partial_path_preserves_parent_and_appends_part_suffix(
        stem in "[a-zA-Z0-9_-]{1,24}",
        ext in prop::option::of("[a-zA-Z0-9]{1,6}"),
        subdir in prop::option::of("[a-zA-Z0-9_-]{1,12}"),
    ) {
        let filename = match ext {
            Some(ref e) => format!("{stem}.{e}"),
            None => stem,
        };
        let dest = match subdir {
            Some(ref dir) => Path::new(dir).join(&filename),
            None => PathBuf::from(&filename),
        };
        let partial = partial_path(&dest).unwrap();
        prop_assert_ne!(&partial, &dest);
        prop_assert_eq!(partial.parent(), dest.parent());
        let expected_name = format!("{filename}.part");
        prop_assert_eq!(partial.file_name().and_then(|s| s.to_str()), Some(expected_name.as_str()));
    }

    #[test]
    fn prop_content_range_roundtrip_and_invalid_bounds(
        start in 0u64..1_000_000_000u64,
        span in 0u64..1_000_000_000u64,
        extra in 1u64..1_000_000u64,
    ) {
        let end = start + span;
        let total = end + extra;

        let exact = format!("bytes {start}-{end}/{total}");
        prop_assert_eq!(
            parse_content_range(&exact),
            Some(ContentRange { start, end, total: Some(total) })
        );

        let open_total = format!("BYTES {start}-{end}/*");
        prop_assert_eq!(
            parse_content_range(&open_total),
            Some(ContentRange { start, end, total: None })
        );

        let invalid_total = format!("bytes {start}-{end}/{end}");
        prop_assert_eq!(parse_content_range(&invalid_total), None);

        if start > 0 {
            let inverted = format!("bytes {end}-{}/{}", start - 1, total);
            if end > start - 1 {
                prop_assert_eq!(parse_content_range(&inverted), None);
            }
        }
    }

    #[test]
    fn prop_request_headers_range_and_if_range_invariants(
        offset in 0u64..10_000_000u64,
        etag in "[a-zA-Z0-9_-]{1,20}",
        has_validator in any::<bool>(),
    ) {
        let quoted = format!("\"{etag}\"");
        let validator = has_validator.then_some(quoted.as_str());
        let headers = build_request_headers(offset, validator);
        prop_assert_eq!(
            headers.get(ACCEPT_ENCODING).and_then(|v| v.to_str().ok()),
            Some("identity")
        );
        if offset == 0 {
            prop_assert!(headers.get(RANGE).is_none());
            prop_assert!(headers.get(IF_RANGE).is_none());
        } else {
            let expected_range = format!("bytes={offset}-");
            prop_assert_eq!(
                headers.get(RANGE).and_then(|v| v.to_str().ok()),
                Some(expected_range.as_str())
            );
            prop_assert_eq!(
                headers.get(IF_RANGE).and_then(|v| v.to_str().ok()),
                validator
            );
        }
    }

    #[test]
    fn prop_release_manifest_json_roundtrip_and_note_fallback(
        major in 0u64..20,
        minor in 0u64..50,
        patch in 0u64..50,
        en_note in "[a-zA-Z0-9 ]{1,32}",
        ja_note in "[a-zA-Z0-9 ]{1,32}",
        asset_slug in "[a-z0-9-]{3,16}",
    ) {
        let mut notes = BTreeMap::new();
        notes.insert(SmolStr::new_static("en"), en_note.clone());
        notes.insert(SmolStr::new_static("ja"), ja_note.clone());

        let mut platforms = BTreeMap::new();
        platforms.insert(
            SmolStr::new_static("windows-x86_64"),
            ReleasePlatformAsset {
                url: Url::parse(&format!("https://cdn.example.com/{asset_slug}.exe")).unwrap(),
                format: ReleaseFormat::Nsis,
            },
        );
        let manifest = ReleaseManifest {
            version: Version::new(major, minor, patch),
            notes,
            pub_date: Some(SmolStr::new_static("2026-01-01T00:00:00Z")),
            platforms,
        };
        let encoded = serde_json::to_vec(&manifest).unwrap();
        let decoded: ReleaseManifest = serde_json::from_slice(&encoded).unwrap();
        prop_assert_eq!(&decoded, &manifest);
        prop_assert_eq!(decoded.note_for("ja"), Some(ja_note.as_str()));
        prop_assert_eq!(decoded.note_for("de"), Some(en_note.as_str()));
        prop_assert!(decoded.asset_for("windows-x86_64").is_some());
        prop_assert!(decoded.asset_for("linux-aarch64").is_none());
    }

    #[test]
    fn prop_streaming_sha256_split_equivalence(
        data in prop::collection::vec(any::<u8>(), 0..8192),
        split_seed in any::<usize>(),
    ) {
        let split_at = if data.is_empty() { 0 } else { split_seed % (data.len() + 1) };
        let expected = sha256_bytes(&data);

        let mut incremental = Sha256::new();
        incremental.update(&data[..split_at]);
        incremental.update(&data[split_at..]);
        let actual: [u8; 32] = incremental.finalize().into();

        prop_assert_eq!(actual, expected);
    }
}

#[test]
fn execute_download_truncated_206_429_and_corrupt_resume_recovery() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let payload = Bytes::from_static(b"0123456789abcdef");
        let expected_sha = sha256_bytes(&payload);
        let dir = TempDir::new().unwrap();
        let cancel = CancellationToken::new();
        let hub = test_hub();

        let trunc_206_addr = spawn_raw_tcp_server(
            &handle,
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-15/16\r\nContent-Length: 10\r\nETag: \"v1\"\r\n\r\n6789"
                .to_vec(),
        )
        .await;

        let dest = dir.path().join("trunc_206.bin");
        let part = partial_path(&dest).unwrap();
        tokio::fs::write(&part, &payload[..6]).await.unwrap();
        let mut req = make_request(
            Url::parse(&format!("http://{trunc_206_addr}/file.bin")).unwrap(),
            dest.clone(),
            1024,
        );
        req.expected_size = Some(16);
        req.expected_sha256 = Some(expected_sha);
        let prog = TransferProgress::new(6, Some(16), Some(SmolStr::new_static("\"v1\"")));
        assert_eq!(
            execute_download(&hub, &req, &prog, &cancel).await,
            Err(DownloadFailure::Network)
        );
        assert_eq!(tokio::fs::read(&part).await.unwrap(), b"0123456789");
        assert_eq!(prog.downloaded(), 10);

        let corrupt_srv_addr = spawn_http_server(&handle, move |req: Request<Incoming>| {
            let path = req.uri().path().to_owned();
            async move {
                match path.as_str() {
                    "/429-resume" => Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header(RETRY_AFTER, "1")
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                    "/corrupt-tail" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 10-15/16")
                        .body(full_body(Bytes::from_static(b"XXXXXX")))
                        .unwrap(),
                    "/good-tail" => Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(CONTENT_RANGE, "bytes 10-15/16")
                        .body(full_body(Bytes::from_static(b"abcdef")))
                        .unwrap(),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(full_body(Bytes::new()))
                        .unwrap(),
                }
            }
        })
        .await;

        let mut req_429 = make_request(
            Url::parse(&format!("http://{corrupt_srv_addr}/429-resume")).unwrap(),
            dest.clone(),
            1024,
        );
        req_429.expected_size = Some(16);
        req_429.expected_sha256 = Some(expected_sha);
        assert_eq!(
            execute_download(&hub, &req_429, &prog, &cancel).await,
            Err(DownloadFailure::HttpStatus(429))
        );
        assert_eq!(tokio::fs::read(&part).await.unwrap(), b"0123456789");
        assert_eq!(prog.validator(), Some(SmolStr::new_static("\"v1\"")));

        let mut req_good = make_request(
            Url::parse(&format!("http://{corrupt_srv_addr}/good-tail")).unwrap(),
            dest.clone(),
            1024,
        );
        req_good.expected_size = Some(16);
        req_good.expected_sha256 = Some(expected_sha);
        assert_eq!(execute_download(&hub, &req_good, &prog, &cancel).await, Ok(()));
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), payload.as_ref());

        let bad_dest = dir.path().join("corrupt_resume.bin");
        let bad_part = partial_path(&bad_dest).unwrap();
        tokio::fs::write(&bad_part, &payload[..10]).await.unwrap();
        let mut req_bad = make_request(
            Url::parse(&format!("http://{corrupt_srv_addr}/corrupt-tail")).unwrap(),
            bad_dest.clone(),
            1024,
        );
        req_bad.expected_size = Some(16);
        req_bad.expected_sha256 = Some(expected_sha);
        let bad_prog = TransferProgress::new(10, Some(16), Some(SmolStr::new_static("\"v1\"")));
        assert_eq!(
            execute_download(&hub, &req_bad, &bad_prog, &cancel).await,
            Err(DownloadFailure::ChecksumMismatch)
        );
        assert!(!bad_part.exists());
        assert!(!bad_dest.exists());
        assert_eq!(bad_prog.downloaded(), 0);
        assert_eq!(bad_prog.validator(), None);
    });
}
