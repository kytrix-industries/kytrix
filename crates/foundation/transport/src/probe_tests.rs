use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::Engine;
use bytes::Bytes;
use hyper::{
    Request, Response, StatusCode, body::Incoming, server::conn::http2, service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use smol_str::SmolStr;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    error::TransportError,
    hub::{LifecycleBarrier, TransportHub, TransportPolicy},
    probe::{EndpointProber, ProbeConfig, ProbeProtocol},
    proxy::router::{
        DefaultSystemProxy, ProxyAuth, ProxyEndpoint, ProxyRouter, ProxyRule, ProxyTable,
        ResolvedProxy, RouteKey, Socks5Endpoint, SystemProxyProvider,
    },
};

const TEST_ROOT_CA_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0x56, 0x30, 0x81, 0xFD, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x08, 0x14, 0x76,
    0x24, 0x0F, 0xCC, 0xC5, 0x58, 0x00, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04,
    0x03, 0x02, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x13, 0x4B,
    0x79, 0x74, 0x72, 0x69, 0x78, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x52, 0x6F, 0x6F, 0x74, 0x20,
    0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x34, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30,
    0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x31, 0x32, 0x34, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30,
    0x30, 0x30, 0x30, 0x5A, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13,
    0x13, 0x4B, 0x79, 0x74, 0x72, 0x69, 0x78, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x52, 0x6F, 0x6F,
    0x74, 0x20, 0x43, 0x41, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02,
    0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x87,
    0x2B, 0xDF, 0xAD, 0x86, 0xA6, 0x8F, 0xE8, 0x86, 0x4F, 0xAF, 0xC6, 0x84, 0x75, 0x3A, 0x0D, 0x6F,
    0xDF, 0x51, 0x0E, 0x3E, 0x0E, 0x22, 0xD4, 0x88, 0x40, 0xF8, 0x81, 0x87, 0xA2, 0x05, 0x3E, 0x6E,
    0xDF, 0xC3, 0xDA, 0x14, 0xA9, 0x36, 0x32, 0x32, 0x44, 0x24, 0xB1, 0x54, 0x6F, 0x53, 0x8E, 0xF5,
    0xB1, 0x8F, 0xC0, 0x27, 0x43, 0x66, 0x2F, 0xF2, 0x32, 0x2C, 0x22, 0xD6, 0xBA, 0x3F, 0xD5, 0xA3,
    0x23, 0x30, 0x21, 0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x05, 0x30,
    0x03, 0x01, 0x01, 0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04,
    0x03, 0x02, 0x01, 0x06, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02,
    0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x75, 0x19, 0x3C, 0x9C, 0x20, 0x19, 0x5A, 0x2B, 0xF8,
    0xBF, 0x9F, 0x70, 0x95, 0xB3, 0xB0, 0xC4, 0x29, 0xB3, 0x8B, 0xA0, 0xC4, 0x07, 0xD2, 0xAC, 0xE2,
    0xEF, 0x9A, 0xD1, 0x85, 0x7A, 0x22, 0xED, 0x02, 0x21, 0x00, 0xC6, 0xA6, 0xFC, 0x21, 0x04, 0x4A,
    0xC2, 0x14, 0xD5, 0xD7, 0xE1, 0x95, 0x6C, 0x85, 0x82, 0xA2, 0x6D, 0x36, 0x1F, 0x1E, 0xF7, 0xFD,
    0x85, 0x15, 0x22, 0xF0, 0x11, 0x81, 0x1D, 0x70, 0xAB, 0x3A,
];

const TEST_SERVER_CERT_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0x9C, 0x30, 0x82, 0x01, 0x42, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x08, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D,
    0x04, 0x03, 0x02, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x13,
    0x4B, 0x79, 0x74, 0x72, 0x69, 0x78, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x52, 0x6F, 0x6F, 0x74,
    0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x34, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30,
    0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x31, 0x32, 0x34, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30,
    0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x03,
    0x13, 0x09, 0x6C, 0x6F, 0x63, 0x61, 0x6C, 0x68, 0x6F, 0x73, 0x74, 0x30, 0x59, 0x30, 0x13, 0x06,
    0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03,
    0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x1F, 0x59, 0xDA, 0x69, 0x47, 0x0D, 0xC5, 0x3C, 0x86, 0xDF,
    0x1B, 0xC4, 0x56, 0x5E, 0xE7, 0x1F, 0x94, 0x88, 0x1D, 0xE2, 0x7A, 0x37, 0xAA, 0x99, 0xF3, 0x62,
    0xCB, 0x24, 0x51, 0xEA, 0xE2, 0x61, 0xCD, 0x5B, 0xC4, 0xBC, 0x8F, 0xFB, 0x74, 0xDA, 0x8C, 0xB4,
    0x13, 0x1B, 0x5A, 0xE5, 0x5B, 0x8A, 0x61, 0xE6, 0xCA, 0xAC, 0x2F, 0xF2, 0x72, 0x2B, 0x7A, 0xBB,
    0x8B, 0xAD, 0x91, 0xB3, 0x96, 0x40, 0xA3, 0x72, 0x30, 0x70, 0x30, 0x0C, 0x06, 0x03, 0x55, 0x1D,
    0x13, 0x01, 0x01, 0xFF, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01,
    0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04,
    0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x3B, 0x06,
    0x03, 0x55, 0x1D, 0x11, 0x04, 0x34, 0x30, 0x32, 0x82, 0x09, 0x6C, 0x6F, 0x63, 0x61, 0x6C, 0x68,
    0x6F, 0x73, 0x74, 0x82, 0x0D, 0x61, 0x70, 0x69, 0x2E, 0x6C, 0x6F, 0x63, 0x61, 0x6C, 0x68, 0x6F,
    0x73, 0x74, 0x87, 0x04, 0x7F, 0x00, 0x00, 0x01, 0x87, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86,
    0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x21, 0x00, 0xAD, 0x1A,
    0x5C, 0x8A, 0x84, 0xE1, 0xCC, 0xBE, 0x9D, 0xC1, 0x43, 0x35, 0xC9, 0x06, 0x36, 0x8D, 0xFF, 0x83,
    0xF8, 0x08, 0xD2, 0x51, 0xDA, 0x34, 0x18, 0x07, 0x14, 0xFC, 0x01, 0x22, 0x25, 0xE5, 0x02, 0x20,
    0x46, 0xF3, 0x19, 0xD2, 0xDA, 0x7B, 0x40, 0x3F, 0xFE, 0x5B, 0x7E, 0xF5, 0x36, 0x25, 0x0C, 0x81,
    0xDB, 0x85, 0xD0, 0xA1, 0x54, 0x21, 0xC9, 0x47, 0xD2, 0x97, 0xDF, 0x34, 0x4C, 0xCD, 0x9F, 0xA2,
];

const TEST_SERVER_KEY_PKCS8_DER: &[u8] = &[
    0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02,
    0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x04, 0x6D, 0x30, 0x6B, 0x02,
    0x01, 0x01, 0x04, 0x20, 0xEF, 0x9F, 0x62, 0xC7, 0xE5, 0x88, 0x81, 0xD9, 0x05, 0x4D, 0x62, 0x56,
    0xB4, 0x42, 0xCB, 0xAE, 0xB6, 0x94, 0x6C, 0x68, 0xE9, 0x62, 0x70, 0x52, 0x6D, 0x50, 0xE7, 0x2D,
    0x0A, 0xCE, 0xB0, 0xEC, 0xA1, 0x44, 0x03, 0x42, 0x00, 0x04, 0x1F, 0x59, 0xDA, 0x69, 0x47, 0x0D,
    0xC5, 0x3C, 0x86, 0xDF, 0x1B, 0xC4, 0x56, 0x5E, 0xE7, 0x1F, 0x94, 0x88, 0x1D, 0xE2, 0x7A, 0x37,
    0xAA, 0x99, 0xF3, 0x62, 0xCB, 0x24, 0x51, 0xEA, 0xE2, 0x61, 0xCD, 0x5B, 0xC4, 0xBC, 0x8F, 0xFB,
    0x74, 0xDA, 0x8C, 0xB4, 0x13, 0x1B, 0x5A, 0xE5, 0x5B, 0x8A, 0x61, 0xE6, 0xCA, 0xAC, 0x2F, 0xF2,
    0x72, 0x2B, 0x7A, 0xBB, 0x8B, 0xAD, 0x91, 0xB3, 0x96, 0x40,
];

fn test_tls_policy(allow_plaintext: bool) -> TransportPolicy {
    TransportPolicy {
        allow_plaintext,
        extra_root_certificates: vec![Bytes::from_static(TEST_ROOT_CA_DER)],
        user_agent: SmolStr::new_static("KytrixProbeTest/1.0"),
    }
}

fn make_tls_acceptor(alpn: &[&[u8]]) -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cert = CertificateDer::from(TEST_SERVER_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(TEST_SERVER_KEY_PKCS8_DER.to_vec()));
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    TlsAcceptor::from(Arc::new(cfg))
}

#[derive(Clone, Copy)]
enum H2FaultMode {
    Normal,
    GoawayAfterFirstPing,
    GoawayOnSecondPing,
    StallPing,
    CloseOnHandshake,
    StallTlsHandshake,
}

struct H2ServerStats {
    accepts: AtomicUsize,
    pings: AtomicUsize,
    http_requests: AtomicUsize,
}

async fn spawn_h2_tls_server(
    bind_addr: &str,
    ping_delay: Duration,
    mode: H2FaultMode,
    accepted_notify: Option<Arc<Notify>>,
) -> (SocketAddr, Arc<H2ServerStats>, CancellationToken) {
    let listener = TcpListener::bind(bind_addr).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stats = Arc::new(H2ServerStats {
        accepts: AtomicUsize::new(0),
        pings: AtomicUsize::new(0),
        http_requests: AtomicUsize::new(0),
    });
    let acceptor = make_tls_acceptor(&[b"h2", b"http/1.1"]);
    let cancel = CancellationToken::new();
    let task_stats = Arc::clone(&stats);
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            let tcp = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((stream, _)) => stream,
                    Err(_) => break,
                }
            };
            task_stats.accepts.fetch_add(1, Ordering::AcqRel);
            if let Some(n) = &accepted_notify {
                n.notify_waiters();
            }
            let acc = acceptor.clone();
            let conn_stats = Arc::clone(&task_stats);
            let conn_cancel = task_cancel.clone();
            tokio::spawn(async move {
                if matches!(mode, H2FaultMode::StallTlsHandshake) {
                    conn_cancel.cancelled().await;
                    return;
                }
                let Ok(mut tls) = acc.accept(tcp).await else {
                    return;
                };
                if matches!(mode, H2FaultMode::CloseOnHandshake) {
                    let _ = tls.shutdown().await;
                    return;
                }
                let mut preface = [0u8; 24];
                if tls.read_exact(&mut preface).await.is_err() {
                    return;
                }
                if tls.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.is_err() {
                    return;
                }
                let _ = tls.flush().await;
                let mut local_pings = 0usize;
                loop {
                    let mut hdr = [0u8; 9];
                    let read_res = tokio::select! {
                        _ = conn_cancel.cancelled() => return,
                        r = tls.read_exact(&mut hdr) => r,
                    };
                    if read_res.is_err() {
                        break;
                    }
                    let len =
                        ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
                    let ftype = hdr[3];
                    let flags = hdr[4];
                    let mut payload = vec![0u8; len];
                    if len > 0 && tls.read_exact(&mut payload).await.is_err() {
                        break;
                    }
                    match ftype {
                        0x04 if (flags & 0x01) == 0 => {
                            if tls.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await.is_err() {
                                break;
                            }
                            let _ = tls.flush().await;
                        }
                        0x06 if (flags & 0x01) == 0 && payload.len() == 8 => {
                            local_pings += 1;
                            conn_stats.pings.fetch_add(1, Ordering::AcqRel);
                            let conn_index = conn_stats.accepts.load(Ordering::Acquire);
                            match mode {
                                H2FaultMode::StallPing => {
                                    conn_cancel.cancelled().await;
                                    break;
                                }
                                H2FaultMode::GoawayOnSecondPing
                                    if conn_index == 1 && local_pings >= 2 =>
                                {
                                    let _ = tls
                                        .write_all(&[
                                            0, 0, 8, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                                        ])
                                        .await;
                                    let _ = tls.flush().await;
                                    break;
                                }
                                _ => {}
                            }
                            if !ping_delay.is_zero() {
                                tokio::time::sleep(ping_delay).await;
                            }
                            let mut ack = [0u8; 17];
                            ack[..9].copy_from_slice(&[0, 0, 8, 6, 1, 0, 0, 0, 0]);
                            ack[9..].copy_from_slice(&payload);
                            if tls.write_all(&ack).await.is_err() {
                                break;
                            }
                            let _ = tls.flush().await;
                            if matches!(mode, H2FaultMode::GoawayAfterFirstPing)
                                && conn_index == 1
                                && local_pings == 1
                            {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                                let _ = tls
                                    .write_all(&[0, 0, 8, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
                                    .await;
                                let _ = tls.flush().await;
                                let _ = tls.shutdown().await;
                                break;
                            }
                        }
                        0x01 => {
                            conn_stats.http_requests.fetch_add(1, Ordering::AcqRel);
                        }
                        0x07 => break,
                        _ => {}
                    }
                }
            });
        }
    });

    (addr, stats, cancel)
}

async fn spawn_hyper_h2_tls_server() -> (SocketAddr, Arc<AtomicUsize>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let req_count = Arc::new(AtomicUsize::new(0));
    let acceptor = make_tls_acceptor(&[b"h2"]);
    let cancel = CancellationToken::new();
    let task_reqs = Arc::clone(&req_count);
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            let tcp = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let acc = acceptor.clone();
            let reqs = Arc::clone(&task_reqs);
            tokio::spawn(async move {
                let Ok(tls) = acc.accept(tcp).await else {
                    return;
                };
                let svc = service_fn(move |_req: Request<Incoming>| {
                    reqs.fetch_add(1, Ordering::AcqRel);
                    async move {
                        Ok::<_, hyper::Error>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .body(String::new())
                                .unwrap(),
                        )
                    }
                });
                let _ = http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(tls), svc)
                    .await;
            });
        }
    });

    (addr, req_count, cancel)
}

async fn read_http_request_head<S: AsyncRead + Unpin>(stream: &mut S) -> Option<String> {
    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(&buf).into_owned());
        }
        if buf.len() > 16 * 1024 {
            return None;
        }
    }
}

async fn spawn_h1_server(
    use_tls: bool,
    handler: impl Fn(usize, usize, String) -> H1Reply + Send + Sync + 'static,
) -> (SocketAddr, Arc<AtomicUsize>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let acceptor = use_tls.then(|| make_tls_acceptor(&[b"http/1.1"]));
    let cancel = CancellationToken::new();
    let handler = Arc::new(handler);
    let task_accepts = Arc::clone(&accepts);
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            let tcp = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let conn_idx = task_accepts.fetch_add(1, Ordering::AcqRel) + 1;
            let acc = acceptor.clone();
            let h = Arc::clone(&handler);
            let conn_cancel = task_cancel.clone();
            tokio::spawn(async move {
                if let Some(acc) = acc {
                    let Ok(mut tls) = acc.accept(tcp).await else {
                        return;
                    };
                    serve_h1_stream(&mut tls, conn_idx, &h, &conn_cancel).await;
                } else {
                    let mut plain = tcp;
                    serve_h1_stream(&mut plain, conn_idx, &h, &conn_cancel).await;
                }
            });
        }
    });

    (addr, accepts, cancel)
}

enum H1Reply {
    Raw {
        bytes: Vec<u8>,
        delay: Duration,
        close_after: bool,
    },
    EofImmediately,
    Stall,
}

async fn serve_h1_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    conn_idx: usize,
    handler: &Arc<impl Fn(usize, usize, String) -> H1Reply + Send + Sync + 'static>,
    cancel: &CancellationToken,
) {
    let mut req_idx = 0usize;
    loop {
        let Some(req) = read_http_request_head(stream).await else {
            break;
        };
        req_idx += 1;
        match handler(conn_idx, req_idx, req) {
            H1Reply::Raw {
                bytes,
                delay,
                close_after,
            } => {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if stream.write_all(&bytes).await.is_err() {
                    break;
                }
                let _ = stream.flush().await;
                if close_after {
                    break;
                }
            }
            H1Reply::EofImmediately => break,
            H1Reply::Stall => {
                cancel.cancelled().await;
                break;
            }
        }
    }
}

enum HttpConnectBehavior {
    Relay {
        required_auth: Option<(String, String)>,
        status_line: &'static str,
        extra_headers: &'static str,
        allow_tunnel: bool,
    },
    RawResponse(Vec<u8>),
    EofBeforeHeaders,
}

async fn spawn_http_connect_proxy(
    behavior: HttpConnectBehavior,
) -> (SocketAddr, Arc<MutexCaptured>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(MutexCaptured::default());
    let cancel = CancellationToken::new();
    let behavior = Arc::new(behavior);
    let task_cap = Arc::clone(&captured);
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            let mut client = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let cap = Arc::clone(&task_cap);
            let beh = Arc::clone(&behavior);
            tokio::spawn(async move {
                let Some(head) = read_http_request_head(&mut client).await else {
                    return;
                };
                cap.push_head(head.clone());
                match &*beh {
                    HttpConnectBehavior::EofBeforeHeaders => {}
                    HttpConnectBehavior::RawResponse(bytes) => {
                        let _ = client.write_all(bytes).await;
                        let _ = client.flush().await;
                    }
                    HttpConnectBehavior::Relay {
                        required_auth,
                        status_line,
                        extra_headers,
                        allow_tunnel,
                    } => {
                        if let Some((user, pass)) = required_auth {
                            let expected = base64::engine::general_purpose::STANDARD
                                .encode(format!("{user}:{pass}").as_bytes());
                            let expected_hdr = format!("Proxy-Authorization: Basic {expected}");
                            if !head
                                .lines()
                                .any(|l| l.trim().eq_ignore_ascii_case(&expected_hdr))
                            {
                                let _ = client
                                    .write_all(
                                        b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
                                    )
                                    .await;
                                return;
                            }
                        }
                        if !*allow_tunnel {
                            let resp = format!("{status_line}\r\n{extra_headers}\r\n");
                            let _ = client.write_all(resp.as_bytes()).await;
                            return;
                        }
                        let Some(target) = head
                            .lines()
                            .next()
                            .and_then(|l| l.strip_prefix("CONNECT "))
                            .and_then(|r| r.split_ascii_whitespace().next())
                        else {
                            let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                            return;
                        };
                        let Ok(mut upstream) = TcpStream::connect(target).await else {
                            let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                            return;
                        };
                        let resp = format!("{status_line}\r\n{extra_headers}\r\n");
                        if client.write_all(resp.as_bytes()).await.is_err() {
                            return;
                        }
                        let _ = client.flush().await;
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    }
                }
            });
        }
    });

    (addr, captured, cancel)
}

#[derive(Default)]
struct MutexCaptured {
    heads: parking_lot::Mutex<Vec<String>>,
    socks_atyp: parking_lot::Mutex<Vec<u8>>,
    socks_targets: parking_lot::Mutex<Vec<(String, u16)>>,
}

impl MutexCaptured {
    fn push_head(&self, head: String) {
        self.heads.lock().push(head);
    }

    fn push_socks(&self, atyp: u8, host: String, port: u16) {
        self.socks_atyp.lock().push(atyp);
        self.socks_targets.lock().push((host, port));
    }
}

struct Socks5ServerConfig {
    greeting_version: u8,
    forced_method: Option<u8>,
    required_auth: Option<(String, String)>,
    reply_version: u8,
    reply_code: u8,
    bnd_atyp: u8,
    override_target: Option<SocketAddr>,
}

impl Default for Socks5ServerConfig {
    fn default() -> Self {
        Self {
            greeting_version: 0x05,
            forced_method: None,
            required_auth: None,
            reply_version: 0x05,
            reply_code: 0x00,
            bnd_atyp: 0x01,
            override_target: None,
        }
    }
}

async fn spawn_socks5_proxy(
    cfg: Socks5ServerConfig,
) -> (SocketAddr, Arc<MutexCaptured>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(MutexCaptured::default());
    let cancel = CancellationToken::new();
    let cfg = Arc::new(cfg);
    let task_cap = Arc::clone(&captured);
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            let mut client = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let cap = Arc::clone(&task_cap);
            let scfg = Arc::clone(&cfg);
            tokio::spawn(async move {
                let mut g = [0u8; 2];
                if client.read_exact(&mut g).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; usize::from(g[1])];
                if client.read_exact(&mut methods).await.is_err() {
                    return;
                }
                let chosen = scfg.forced_method.unwrap_or_else(|| {
                    if scfg.required_auth.is_some() {
                        0x02
                    } else {
                        0x00
                    }
                });
                if client
                    .write_all(&[scfg.greeting_version, chosen])
                    .await
                    .is_err()
                {
                    return;
                }
                if scfg.greeting_version != 0x05 || !matches!(chosen, 0x00 | 0x02) {
                    return;
                }
                if chosen == 0x02 {
                    let mut uhdr = [0u8; 2];
                    if client.read_exact(&mut uhdr).await.is_err() {
                        return;
                    }
                    let mut user = vec![0u8; usize::from(uhdr[1])];
                    if client.read_exact(&mut user).await.is_err() {
                        return;
                    }
                    let mut plen = [0u8; 1];
                    if client.read_exact(&mut plen).await.is_err() {
                        return;
                    }
                    let mut pass = vec![0u8; usize::from(plen[0])];
                    if client.read_exact(&mut pass).await.is_err() {
                        return;
                    }
                    let ok = scfg
                        .required_auth
                        .as_ref()
                        .is_some_and(|(eu, ep)| user == eu.as_bytes() && pass == ep.as_bytes());
                    let status = if ok { 0x00 } else { 0x01 };
                    let _ = client.write_all(&[0x01, status]).await;
                    if !ok {
                        return;
                    }
                }

                let mut req_hdr = [0u8; 4];
                if client.read_exact(&mut req_hdr).await.is_err() {
                    return;
                }
                let atyp = req_hdr[3];
                let host = match atyp {
                    0x01 => {
                        let mut ip4 = [0u8; 4];
                        if client.read_exact(&mut ip4).await.is_err() {
                            return;
                        }
                        std::net::Ipv4Addr::from(ip4).to_string()
                    }
                    0x04 => {
                        let mut ip6 = [0u8; 16];
                        if client.read_exact(&mut ip6).await.is_err() {
                            return;
                        }
                        std::net::Ipv6Addr::from(ip6).to_string()
                    }
                    0x03 => {
                        let mut dlen = [0u8; 1];
                        if client.read_exact(&mut dlen).await.is_err() {
                            return;
                        }
                        let mut dom = vec![0u8; usize::from(dlen[0])];
                        if client.read_exact(&mut dom).await.is_err() {
                            return;
                        }
                        String::from_utf8_lossy(&dom).into_owned()
                    }
                    _ => return,
                };
                let mut port_be = [0u8; 2];
                if client.read_exact(&mut port_be).await.is_err() {
                    return;
                }
                let port = u16::from_be_bytes(port_be);
                cap.push_socks(atyp, host.clone(), port);

                if scfg.reply_version != 0x05 || scfg.reply_code != 0x00 {
                    let _ = client
                        .write_all(&[
                            scfg.reply_version,
                            scfg.reply_code,
                            0x00,
                            0x01,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ])
                        .await;
                    return;
                }

                let mut upstream = if let Some(dest) = scfg.override_target {
                    match TcpStream::connect(dest).await {
                        Ok(s) => s,
                        Err(_) => {
                            let _ = client
                                .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                                .await;
                            return;
                        }
                    }
                } else {
                    let connect_host = if host.eq_ignore_ascii_case("api.localhost")
                        || host.eq_ignore_ascii_case("localhost")
                    {
                        "127.0.0.1".to_owned()
                    } else {
                        host
                    };
                    let target_str = if connect_host.contains(':') {
                        format!("[{connect_host}]:{port}")
                    } else {
                        format!("{connect_host}:{port}")
                    };
                    match TcpStream::connect(target_str).await {
                        Ok(s) => s,
                        Err(_) => {
                            let _ = client
                                .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                                .await;
                            return;
                        }
                    }
                };

                let mut reply = vec![0x05, 0x00, 0x00, scfg.bnd_atyp];
                match scfg.bnd_atyp {
                    0x01 => reply.extend_from_slice(&[127, 0, 0, 1, 0x04, 0x38]),
                    0x04 => reply.extend_from_slice(&[0; 18]),
                    0x03 => {
                        reply.push(3);
                        reply.extend_from_slice(b"bnd");
                        reply.extend_from_slice(&[0x04, 0x38]);
                    }
                    _ => reply.extend_from_slice(&[0; 6]),
                }
                if client.write_all(&reply).await.is_err() {
                    return;
                }
                let _ = client.flush().await;
                if scfg.bnd_atyp != 0x01 && scfg.bnd_atyp != 0x03 && scfg.bnd_atyp != 0x04 {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    (addr, captured, cancel)
}

fn new_prober_with_router(
    policy: TransportPolicy,
    table: ProxyTable,
    config: ProbeConfig,
) -> (Arc<EndpointProber>, Arc<ProxyRouter>, Arc<LifecycleBarrier>) {
    let router = Arc::new(ProxyRouter::new(
        table,
        Arc::new(DefaultSystemProxy::default()),
    ));
    let lifecycle = Arc::new(LifecycleBarrier::new());
    let prober = Arc::new(EndpointProber::with_config(
        policy,
        Arc::clone(&router),
        Arc::clone(&lifecycle),
        config,
    ));
    (prober, router, lifecycle)
}

#[tokio::test]
async fn probe_tls_h2_ping_pool_delay_goaway_and_faults() {
    let (h2_addr, stats, c1) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::from_millis(30),
        H2FaultMode::Normal,
        None,
    )
    .await;
    let hub = TransportHub::new(test_tls_policy(false));
    let route = RouteKey::new_static("h2");
    let cancel = CancellationToken::new();
    let url = Url::parse(&format!("wss://localhost:{}/ws", h2_addr.port())).unwrap();

    let s1 = hub.prober().probe(&route, &url, &cancel).await.unwrap();
    assert_eq!(s1.protocol, ProbeProtocol::Http2Ping);
    assert!(s1.rtt_ms >= 25, "expected rtt >= 25ms, got {}", s1.rtt_ms);
    let s2 = hub.prober().probe(&route, &url, &cancel).await.unwrap();
    assert_eq!(s2.protocol, ProbeProtocol::Http2Ping);
    assert!(s2.rtt_ms >= 25);
    assert_eq!(stats.accepts.load(Ordering::Acquire), 1);
    assert_eq!(stats.pings.load(Ordering::Acquire), 2);
    assert_eq!(stats.http_requests.load(Ordering::Acquire), 0);
    assert_eq!(hub.prober().pooled_len(), 1);

    let (hyper_addr, hyper_reqs, c_hyper) = spawn_hyper_h2_tls_server().await;
    let hyper_url = Url::parse(&format!("https://127.0.0.1:{}/", hyper_addr.port())).unwrap();
    let hyper_sample = hub
        .prober()
        .probe(&route, &hyper_url, &cancel)
        .await
        .unwrap();
    assert_eq!(hyper_sample.protocol, ProbeProtocol::Http2Ping);
    assert_eq!(hyper_reqs.load(Ordering::Acquire), 0);

    let (go1_addr, go1_stats, c_go1) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::ZERO,
        H2FaultMode::GoawayAfterFirstPing,
        None,
    )
    .await;
    let go1_url = Url::parse(&format!("wss://127.0.0.1:{}/", go1_addr.port())).unwrap();
    assert_eq!(
        hub.prober()
            .probe(&route, &go1_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http2Ping
    );
    for _ in 0..40 {
        if go1_stats.pings.load(Ordering::Acquire) >= 1 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(
        hub.prober()
            .probe(&route, &go1_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http2Ping
    );
    assert_eq!(go1_stats.accepts.load(Ordering::Acquire), 2);

    let (go2_addr, go2_stats, c_go2) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::ZERO,
        H2FaultMode::GoawayOnSecondPing,
        None,
    )
    .await;
    let go2_url = Url::parse(&format!("wss://127.0.0.1:{}/", go2_addr.port())).unwrap();
    assert_eq!(
        hub.prober()
            .probe(&route, &go2_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http2Ping
    );
    assert_eq!(
        hub.prober()
            .probe(&route, &go2_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http2Ping
    );
    assert_eq!(go2_stats.accepts.load(Ordering::Acquire), 2);

    let fast_cfg = ProbeConfig {
        connect_timeout: Duration::from_millis(60),
        probe_timeout: Duration::from_millis(60),
        idle_ttl: Duration::from_secs(60),
        max_pooled: 8,
    };
    let (fast_prober, _, fast_life) =
        new_prober_with_router(test_tls_policy(false), ProxyTable::default(), fast_cfg);

    let (stall_ping_addr, _, c_sp) =
        spawn_h2_tls_server("127.0.0.1:0", Duration::ZERO, H2FaultMode::StallPing, None).await;
    let stall_ping_url =
        Url::parse(&format!("wss://127.0.0.1:{}/", stall_ping_addr.port())).unwrap();
    let err_ping_timeout = fast_prober
        .probe(&route, &stall_ping_url, &cancel)
        .await
        .unwrap_err();
    assert!(err_ping_timeout.is_timeout());
    assert_eq!(fast_prober.pooled_len(), 0);

    let (hs_close_addr, _, c_hc) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::ZERO,
        H2FaultMode::CloseOnHandshake,
        None,
    )
    .await;
    let hs_close_url = Url::parse(&format!("wss://127.0.0.1:{}/", hs_close_addr.port())).unwrap();
    let err_hs = fast_prober
        .probe(&route, &hs_close_url, &cancel)
        .await
        .unwrap_err();
    assert!(!err_hs.is_timeout());

    let (hs_stall_addr, _, c_hst) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::ZERO,
        H2FaultMode::StallTlsHandshake,
        None,
    )
    .await;
    let hs_stall_url = Url::parse(&format!("wss://127.0.0.1:{}/", hs_stall_addr.port())).unwrap();
    let err_hs_timeout = fast_prober
        .probe(&route, &hs_stall_url, &cancel)
        .await
        .unwrap_err();
    assert!(err_hs_timeout.is_timeout());

    let bad_cert_hub = TransportHub::new(TransportPolicy {
        allow_plaintext: false,
        extra_root_certificates: vec![Bytes::from_static(b"invalid-der")],
        user_agent: SmolStr::new_static("BadCert"),
    });
    assert!(matches!(
        bad_cert_hub.prober().probe(&route, &url, &cancel).await,
        Err(TransportError::ClientBuild { .. })
    ));

    let default_tls_hub = TransportHub::new(TransportPolicy::default());
    assert!(matches!(
        default_tls_hub.prober().probe(&route, &url, &cancel).await,
        Err(TransportError::Probe {
            is_timeout: false,
            ..
        })
    ));

    assert!(fast_life.shutdown_and_wait(Duration::from_secs(1)).await);
    assert!(hub.shutdown(Duration::from_secs(2)).await);
    for tok in [c1, c_hyper, c_go1, c_go2, c_sp, c_hc, c_hst] {
        tok.cancel();
    }
}

#[tokio::test]
async fn probe_h1_keepalive_status_close_trailing_and_errors() {
    let (tls_h1_addr, tls_accepts, c_tls) = spawn_h1_server(true, |_conn, req_idx, req| {
        assert!(req.starts_with("HEAD / HTTP/1.1\r\n"));
        assert!(req.contains("Connection: keep-alive\r\n"));
        if req_idx == 1 {
            H1Reply::Raw {
                bytes: b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
                delay: Duration::from_millis(25),
                close_after: false,
            }
        } else {
            H1Reply::Raw {
                bytes: b"HTTP/1.1 405 Method Not Allowed\r\nConnection: keep-alive\r\n\r\n"
                    .to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            }
        }
    })
    .await;

    let (plain_close_addr, plain_accepts, c_plain) =
        spawn_h1_server(false, |conn, req_idx, _req| match (conn, req_idx) {
            (1, 1) => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: true,
            },
            (2, 1) => H1Reply::Raw {
                bytes: b"HTTP/1.0 200 OK\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: true,
            },
            (3, 1) => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\n\r\nextra".to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            },
            (4, 1) => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            },
            (4, 2) => H1Reply::EofImmediately,
            _ => H1Reply::Raw {
                bytes: b"HTTP/1.1 204 No Content\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            },
        })
        .await;

    let hub = TransportHub::new(test_tls_policy(true));
    let route = RouteKey::new_static("h1");
    let cancel = CancellationToken::new();

    let tls_url = Url::parse(&format!("https://localhost:{}/", tls_h1_addr.port())).unwrap();
    let s1 = hub.prober().probe(&route, &tls_url, &cancel).await.unwrap();
    assert_eq!(s1.protocol, ProbeProtocol::Http1Head);
    assert!(s1.rtt_ms >= 20);
    let s2 = hub.prober().probe(&route, &tls_url, &cancel).await.unwrap();
    assert_eq!(s2.protocol, ProbeProtocol::Http1Head);
    assert_eq!(tls_accepts.load(Ordering::Acquire), 1);

    let plain_url = Url::parse(&format!("ws://127.0.0.1:{}/ws", plain_close_addr.port())).unwrap();
    assert_eq!(
        hub.prober()
            .probe(&route, &plain_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http1Head
    );
    assert_eq!(
        hub.prober()
            .probe(&route, &plain_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http1Head
    );
    assert_eq!(
        hub.prober()
            .probe(&route, &plain_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http1Head
    );
    assert_eq!(
        hub.prober()
            .probe(&route, &plain_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http1Head
    );
    assert_eq!(
        hub.prober()
            .probe(&route, &plain_url, &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http1Head
    );
    assert_eq!(plain_accepts.load(Ordering::Acquire), 5);

    let (bad_proto_addr, _, c_bp) = spawn_h1_server(false, |_, _, _| H1Reply::Raw {
        bytes: b"NOTHTTP 200 OK\r\n\r\n".to_vec(),
        delay: Duration::ZERO,
        close_after: true,
    })
    .await;
    let (bad_code_addr, _, c_bc) = spawn_h1_server(false, |_, _, _| H1Reply::Raw {
        bytes: b"HTTP/1.1 ABC OK\r\n\r\n".to_vec(),
        delay: Duration::ZERO,
        close_after: true,
    })
    .await;
    let (bad_utf8_addr, _, c_bu) = spawn_h1_server(false, |_, _, _| H1Reply::Raw {
        bytes: vec![b'H', b'T', b'T', b'P', 0xFF, b'\r', b'\n', b'\r', b'\n'],
        delay: Duration::ZERO,
        close_after: true,
    })
    .await;
    let (huge_hdr_addr, _, c_hh) = spawn_h1_server(false, |_, _, _| {
        let mut raw = b"HTTP/1.1 200 OK\r\nX-Pad: ".to_vec();
        raw.extend(std::iter::repeat_n(b'a', 17 * 1024));
        raw.extend_from_slice(b"\r\n\r\n");
        H1Reply::Raw {
            bytes: raw,
            delay: Duration::ZERO,
            close_after: true,
        }
    })
    .await;
    let (eof_addr, _, c_eof) = spawn_h1_server(false, |_, _, _| H1Reply::EofImmediately).await;
    let (stall_addr, _, c_st) = spawn_h1_server(false, |_, _, _| H1Reply::Stall).await;

    let fast_cfg = ProbeConfig {
        connect_timeout: Duration::from_millis(60),
        probe_timeout: Duration::from_millis(60),
        idle_ttl: Duration::from_secs(30),
        max_pooled: 8,
    };
    let (fast_prober, _, fast_life) =
        new_prober_with_router(test_tls_policy(true), ProxyTable::default(), fast_cfg);

    for bad_addr in [
        bad_proto_addr,
        bad_code_addr,
        bad_utf8_addr,
        huge_hdr_addr,
        eof_addr,
    ] {
        let u = Url::parse(&format!("http://127.0.0.1:{}/", bad_addr.port())).unwrap();
        let err = fast_prober.probe(&route, &u, &cancel).await.unwrap_err();
        assert!(!err.is_timeout());
    }
    let stall_url = Url::parse(&format!("http://127.0.0.1:{}/", stall_addr.port())).unwrap();
    let timeout_err = fast_prober
        .probe(&route, &stall_url, &cancel)
        .await
        .unwrap_err();
    assert!(timeout_err.is_timeout());

    assert!(fast_life.shutdown_and_wait(Duration::from_secs(1)).await);
    assert!(hub.shutdown(Duration::from_secs(2)).await);
    for tok in [c_tls, c_plain, c_bp, c_bc, c_bu, c_hh, c_eof, c_st] {
        tok.cancel();
    }
}

#[tokio::test]
async fn probe_http_connect_anti_optimistic_200_auth_and_faults() {
    let (up_addr, up_stats, c_up) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::from_millis(35),
        H2FaultMode::Normal,
        None,
    )
    .await;

    let (open_proxy, open_cap, c_open) = spawn_http_connect_proxy(HttpConnectBehavior::Relay {
        required_auth: None,
        status_line: "HTTP/1.1 200 Connection established",
        extra_headers: "Proxy-Agent: test\r\n",
        allow_tunnel: true,
    })
    .await;

    let (auth_proxy, _, c_auth) = spawn_http_connect_proxy(HttpConnectBehavior::Relay {
        required_auth: Some(("alice".to_owned(), "s3cr3t".to_owned())),
        status_line: "HTTP/1.0 200 OK",
        extra_headers: "",
        allow_tunnel: true,
    })
    .await;

    let (reject_proxy, _, c_rej) = spawn_http_connect_proxy(HttpConnectBehavior::Relay {
        required_auth: None,
        status_line: "HTTP/1.1 502 Bad Gateway",
        extra_headers: "",
        allow_tunnel: false,
    })
    .await;

    let (eof_proxy, _, c_eof) =
        spawn_http_connect_proxy(HttpConnectBehavior::EofBeforeHeaders).await;
    let (bad_utf8_proxy, _, c_utf8) =
        spawn_http_connect_proxy(HttpConnectBehavior::RawResponse(vec![
            b'H', 0xFF, b'\r', b'\n', b'\r', b'\n',
        ]))
        .await;
    let (bad_line_proxy, _, c_line) = spawn_http_connect_proxy(HttpConnectBehavior::RawResponse(
        b"GARBAGE 200 OK\r\n\r\n".to_vec(),
    ))
    .await;
    let (bad_code_proxy, _, c_code) = spawn_http_connect_proxy(HttpConnectBehavior::RawResponse(
        b"HTTP/1.1 XYZ OK\r\n\r\n".to_vec(),
    ))
    .await;
    let (huge_proxy, _, c_huge) = spawn_http_connect_proxy(HttpConnectBehavior::RawResponse({
        let mut r = b"HTTP/1.1 200 OK\r\nX-Big: ".to_vec();
        r.extend(std::iter::repeat_n(b'b', 17 * 1024));
        r.extend_from_slice(b"\r\n\r\n");
        r
    }))
    .await;

    let r_open = RouteKey::new_static("http-open");
    let r_auth_ok = RouteKey::new_static("http-auth-ok");
    let r_auth_bad = RouteKey::new_static("http-auth-bad");
    let r_rej = RouteKey::new_static("http-rej");
    let r_eof = RouteKey::new_static("http-eof");
    let r_utf8 = RouteKey::new_static("http-utf8");
    let r_line = RouteKey::new_static("http-line");
    let r_code = RouteKey::new_static("http-code");
    let r_huge = RouteKey::new_static("http-huge");

    let table = ProxyTable::default()
        .with_override(
            r_open.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: open_proxy.port(),
                auth: None,
            }),
        )
        .with_override(
            r_auth_ok.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: auth_proxy.port(),
                auth: Some(ProxyAuth {
                    username: SmolStr::new_static("alice"),
                    password: SmolStr::new_static("s3cr3t"),
                }),
            }),
        )
        .with_override(
            r_auth_bad.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: auth_proxy.port(),
                auth: Some(ProxyAuth {
                    username: SmolStr::new_static("alice"),
                    password: SmolStr::new_static("wrong"),
                }),
            }),
        )
        .with_override(
            r_rej.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: reject_proxy.port(),
                auth: None,
            }),
        )
        .with_override(
            r_eof.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: eof_proxy.port(),
                auth: None,
            }),
        )
        .with_override(
            r_utf8.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: bad_utf8_proxy.port(),
                auth: None,
            }),
        )
        .with_override(
            r_line.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: bad_line_proxy.port(),
                auth: None,
            }),
        )
        .with_override(
            r_code.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: bad_code_proxy.port(),
                auth: None,
            }),
        )
        .with_override(
            r_huge.clone(),
            ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: huge_proxy.port(),
                auth: None,
            }),
        );

    let (prober, _, life) =
        new_prober_with_router(test_tls_policy(false), table, ProbeConfig::default());
    let cancel = CancellationToken::new();
    let url = Url::parse(&format!("wss://127.0.0.1:{}/ws", up_addr.port())).unwrap();

    let s_open = prober.probe(&r_open, &url, &cancel).await.unwrap();
    assert_eq!(s_open.protocol, ProbeProtocol::Http2Ping);
    assert!(
        s_open.rtt_ms >= 30,
        "expected rtt >= 30ms, got {}",
        s_open.rtt_ms
    );
    let s_open_2 = prober.probe(&r_open, &url, &cancel).await.unwrap();
    assert!(s_open_2.rtt_ms >= 30);
    assert_eq!(open_cap.heads.lock().len(), 1);

    let s_auth = prober.probe(&r_auth_ok, &url, &cancel).await.unwrap();
    assert!(s_auth.rtt_ms >= 30);
    assert_eq!(up_stats.accepts.load(Ordering::Acquire), 2);
    assert_eq!(up_stats.http_requests.load(Ordering::Acquire), 0);

    for bad_route in [r_auth_bad, r_rej, r_eof, r_utf8, r_line, r_code, r_huge] {
        let err = prober.probe(&bad_route, &url, &cancel).await.unwrap_err();
        assert!(!err.is_timeout());
    }

    assert!(life.shutdown_and_wait(Duration::from_secs(2)).await);
    for tok in [
        c_up, c_open, c_auth, c_rej, c_eof, c_utf8, c_line, c_code, c_huge,
    ] {
        tok.cancel();
    }
}

#[tokio::test]
async fn probe_socks5_dns_modes_auth_bnd_drain_and_faults() {
    let (up_addr, up_stats, c_up) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::from_millis(35),
        H2FaultMode::Normal,
        None,
    )
    .await;

    let (s5_local, cap_local, c_s5l) = spawn_socks5_proxy(Socks5ServerConfig {
        bnd_atyp: 0x04,
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_remote, cap_remote, c_s5r) = spawn_socks5_proxy(Socks5ServerConfig {
        required_auth: Some(("user".to_owned(), "pass".to_owned())),
        bnd_atyp: 0x03,
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_bad_ver, _, c_bv) = spawn_socks5_proxy(Socks5ServerConfig {
        greeting_version: 0x04,
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_bad_method, _, c_bm) = spawn_socks5_proxy(Socks5ServerConfig {
        forced_method: Some(0xFF),
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_need_auth, _, c_na) = spawn_socks5_proxy(Socks5ServerConfig {
        forced_method: Some(0x02),
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_bad_rep_ver, _, c_rv) = spawn_socks5_proxy(Socks5ServerConfig {
        reply_version: 0x04,
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_rep_err, _, c_re) = spawn_socks5_proxy(Socks5ServerConfig {
        reply_code: 0x04,
        ..Socks5ServerConfig::default()
    })
    .await;
    let (s5_bad_bnd, _, c_bb) = spawn_socks5_proxy(Socks5ServerConfig {
        bnd_atyp: 0x09,
        ..Socks5ServerConfig::default()
    })
    .await;

    let r_local = RouteKey::new_static("s5-local");
    let r_remote_ok = RouteKey::new_static("s5-remote-ok");
    let r_remote_bad_auth = RouteKey::new_static("s5-remote-bad-auth");
    let r_too_long_cred = RouteKey::new_static("s5-long-cred");
    let r_no_cred_on_auth = RouteKey::new_static("s5-no-cred");
    let r_bad_ver = RouteKey::new_static("s5-bad-ver");
    let r_bad_method = RouteKey::new_static("s5-bad-method");
    let r_bad_rep_ver = RouteKey::new_static("s5-bad-rep-ver");
    let r_rep_err = RouteKey::new_static("s5-rep-err");
    let r_bad_bnd = RouteKey::new_static("s5-bad-bnd");

    let table = ProxyTable::default()
        .with_override(
            r_local.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_local.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        )
        .with_override(
            r_remote_ok.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_remote.port(),
                auth: Some(ProxyAuth {
                    username: SmolStr::new_static("user"),
                    password: SmolStr::new_static("pass"),
                }),
                resolve_dns_at_remote: true,
            }),
        )
        .with_override(
            r_remote_bad_auth.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_remote.port(),
                auth: Some(ProxyAuth {
                    username: SmolStr::new_static("user"),
                    password: SmolStr::new_static("nope"),
                }),
                resolve_dns_at_remote: true,
            }),
        )
        .with_override(
            r_too_long_cred.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_remote.port(),
                auth: Some(ProxyAuth {
                    username: SmolStr::new("u".repeat(256)),
                    password: SmolStr::new_static("p"),
                }),
                resolve_dns_at_remote: true,
            }),
        )
        .with_override(
            r_no_cred_on_auth.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_need_auth.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        )
        .with_override(
            r_bad_ver.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_bad_ver.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        )
        .with_override(
            r_bad_method.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_bad_method.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        )
        .with_override(
            r_bad_rep_ver.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_bad_rep_ver.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        )
        .with_override(
            r_rep_err.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_rep_err.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        )
        .with_override(
            r_bad_bnd.clone(),
            ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: s5_bad_bnd.port(),
                auth: None,
                resolve_dns_at_remote: false,
            }),
        );

    let (prober, _, life) =
        new_prober_with_router(test_tls_policy(false), table, ProbeConfig::default());
    let cancel = CancellationToken::new();

    let local_url = Url::parse(&format!("wss://localhost:{}/", up_addr.port())).unwrap();
    let sl = prober.probe(&r_local, &local_url, &cancel).await.unwrap();
    assert_eq!(sl.protocol, ProbeProtocol::Http2Ping);
    assert!(sl.rtt_ms >= 30);
    assert_eq!(*cap_local.socks_atyp.lock(), vec![0x01]);

    let remote_url = Url::parse(&format!("wss://api.localhost:{}/", up_addr.port())).unwrap();
    let sr = prober
        .probe(&r_remote_ok, &remote_url, &cancel)
        .await
        .unwrap();
    assert_eq!(sr.protocol, ProbeProtocol::Http2Ping);
    assert!(sr.rtt_ms >= 30);
    assert_eq!(*cap_remote.socks_atyp.lock(), vec![0x03]);
    assert_eq!(
        *cap_remote.socks_targets.lock(),
        vec![("api.localhost".to_owned(), up_addr.port())]
    );
    assert_eq!(up_stats.http_requests.load(Ordering::Acquire), 0);

    let long_dom_url = Url::parse(&format!("wss://{}.example/", "a".repeat(256))).unwrap();
    assert!(matches!(
        prober.probe(&r_remote_ok, &long_dom_url, &cancel).await,
        Err(TransportError::Probe {
            is_timeout: false,
            ..
        })
    ));
    assert!(matches!(
        prober.probe(&r_too_long_cred, &local_url, &cancel).await,
        Err(TransportError::InvalidProxy { .. })
    ));

    for bad_route in [
        r_remote_bad_auth,
        r_no_cred_on_auth,
        r_bad_ver,
        r_bad_method,
        r_bad_rep_ver,
        r_rep_err,
        r_bad_bnd,
    ] {
        let err = prober
            .probe(&bad_route, &local_url, &cancel)
            .await
            .unwrap_err();
        assert!(!err.is_timeout());
    }

    assert!(life.shutdown_and_wait(Duration::from_secs(2)).await);
    for tok in [c_up, c_s5l, c_s5r, c_bv, c_bm, c_na, c_rv, c_re, c_bb] {
        tok.cancel();
    }
}

#[tokio::test]
async fn probe_ipv6_singleflight_eviction_ttl_and_cancellation() {
    let accepted = Arc::new(Notify::new());
    let (h2_addr, stats, c_h2) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::from_millis(25),
        H2FaultMode::Normal,
        Some(Arc::clone(&accepted)),
    )
    .await;

    let hub = Arc::new(TransportHub::new(test_tls_policy(false)));
    let route = RouteKey::new_static("sf");
    let cancel = CancellationToken::new();
    let url = Url::parse(&format!("wss://127.0.0.1:{}/", h2_addr.port())).unwrap();

    let mut joins = Vec::new();
    for _ in 0..8 {
        let h = Arc::clone(&hub);
        let rk = route.clone();
        let u = url.clone();
        let c = cancel.clone();
        joins.push(tokio::spawn(
            async move { h.prober().probe(&rk, &u, &c).await },
        ));
    }
    for j in joins {
        let sample = j.await.unwrap().unwrap();
        assert_eq!(sample.protocol, ProbeProtocol::Http2Ping);
    }
    assert_eq!(stats.accepts.load(Ordering::Acquire), 1);

    let new_route_proxy = ProxyRule::Http(ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: 1,
        auth: None,
    });
    let outcome = hub
        .router()
        .update_table(ProxyTable::default().with_override(route.clone(), new_route_proxy));
    assert!(outcome.changed);
    assert_eq!(outcome.table_generation, 2);
    hub.evict_stale();
    assert_eq!(hub.prober().pooled_len(), 0);
    hub.router().update_table(ProxyTable::default());
    hub.evict_stale();
    assert!(hub.prober().probe(&route, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 2);

    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert!(matches!(
        hub.prober().probe(&route, &url, &pre_cancel).await,
        Err(TransportError::Cancelled)
    ));
    assert!(matches!(
        hub.prober()
            .probe(&route, &Url::parse("ftp://127.0.0.1/").unwrap(), &cancel)
            .await,
        Err(TransportError::InvalidProbeScheme { .. })
    ));
    assert!(matches!(
        hub.prober()
            .probe(&route, &Url::parse("http://127.0.0.1/").unwrap(), &cancel)
            .await,
        Err(TransportError::InvalidProbeScheme { .. })
    ));

    let err_probe_timeout = TransportError::Probe {
        reason: SmolStr::new_static("t"),
        is_timeout: true,
    };
    let err_probe_other = TransportError::Probe {
        reason: SmolStr::new_static("x"),
        is_timeout: false,
    };
    let err_scheme = TransportError::InvalidProbeScheme {
        scheme: SmolStr::new_static("ftp"),
    };
    assert!(err_probe_timeout.is_timeout());
    assert!(!err_probe_other.is_timeout());
    assert!(!err_scheme.is_timeout());

    let (stall_addr, _, c_stall) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::ZERO,
        H2FaultMode::StallTlsHandshake,
        Some(Arc::clone(&accepted)),
    )
    .await;
    let stall_url = Url::parse(&format!("wss://127.0.0.1:{}/", stall_addr.port())).unwrap();
    let (sf_prober, _, sf_life) = new_prober_with_router(
        test_tls_policy(false),
        ProxyTable::default(),
        ProbeConfig {
            connect_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
            idle_ttl: Duration::from_millis(25),
            max_pooled: 1,
        },
    );

    let notified = accepted.notified();
    let leader_p = Arc::clone(&sf_prober);
    let leader_u = stall_url.clone();
    let leader_r = route.clone();
    let leader_c = CancellationToken::new();
    let leader_task =
        tokio::spawn(async move { leader_p.probe(&leader_r, &leader_u, &leader_c).await });
    notified.await;

    let waiter_p = Arc::clone(&sf_prober);
    let waiter_u = stall_url.clone();
    let waiter_r = route.clone();
    let waiter_c = CancellationToken::new();
    let waiter_task =
        tokio::spawn(async move { waiter_p.probe(&waiter_r, &waiter_u, &waiter_c).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    leader_task.abort();
    let _ = leader_task.await;
    let waiter_res = waiter_task.await.unwrap();
    assert_eq!(waiter_res, Err(TransportError::Cancelled));

    let (h2_b_addr, stats_b, c_b) =
        spawn_h2_tls_server("127.0.0.1:0", Duration::ZERO, H2FaultMode::Normal, None).await;
    let url_b = Url::parse(&format!("wss://127.0.0.1:{}/", h2_b_addr.port())).unwrap();

    assert!(sf_prober.probe(&route, &url, &cancel).await.is_ok());
    assert_eq!(sf_prober.pooled_len(), 1);
    tokio::time::sleep(Duration::from_millis(35)).await;
    assert!(sf_prober.probe(&route, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 4);

    assert!(sf_prober.probe(&route, &url_b, &cancel).await.is_ok());
    assert_eq!(sf_prober.pooled_len(), 1);
    assert!(sf_prober.probe(&route, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 5);
    assert_eq!(stats_b.accepts.load(Ordering::Acquire), 1);

    if let Some((v6_addr, _, c_v6)) = try_spawn_v6_h2_tls_server().await {
        let v6_url = Url::parse(&format!("wss://[::1]:{}/", v6_addr.port())).unwrap();
        let v6_sample = hub.prober().probe(&route, &v6_url, &cancel).await.unwrap();
        assert_eq!(v6_sample.protocol, ProbeProtocol::Http2Ping);

        let (v6_h1_addr, _, c_v6_h1) = try_spawn_v6_h1_plain_server().await.unwrap();
        let v6_h1_url = Url::parse(&format!("http://[::1]:{}/", v6_h1_addr.port())).unwrap();
        let (p_plain, _, l_plain) = new_prober_with_router(
            test_tls_policy(true),
            ProxyTable::default(),
            ProbeConfig::default(),
        );
        assert_eq!(
            p_plain
                .probe(&route, &v6_h1_url, &cancel)
                .await
                .unwrap()
                .protocol,
            ProbeProtocol::Http1Head
        );

        let (s5_v6, cap_v6, c_s5_v6) = spawn_socks5_proxy(Socks5ServerConfig {
            override_target: Some(v6_addr),
            ..Socks5ServerConfig::default()
        })
        .await;
        let (hc_v6, hc_cap_v6, c_hc_v6) = spawn_http_connect_proxy(HttpConnectBehavior::Relay {
            required_auth: None,
            status_line: "HTTP/1.1 200 OK",
            extra_headers: "",
            allow_tunnel: true,
        })
        .await;
        let r_s5_v6 = RouteKey::new_static("s5-v6");
        let r_hc_v6 = RouteKey::new_static("hc-v6");
        let v6_table = ProxyTable::default()
            .with_override(
                r_s5_v6.clone(),
                ProxyRule::Socks5(Socks5Endpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: s5_v6.port(),
                    auth: None,
                    resolve_dns_at_remote: false,
                }),
            )
            .with_override(
                r_hc_v6.clone(),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: hc_v6.port(),
                    auth: None,
                }),
            );
        let (v6_proxy_prober, _, v6_proxy_life) =
            new_prober_with_router(test_tls_policy(false), v6_table, ProbeConfig::default());
        assert!(
            v6_proxy_prober
                .probe(&r_s5_v6, &v6_url, &cancel)
                .await
                .is_ok()
        );
        assert_eq!(*cap_v6.socks_atyp.lock(), vec![0x04]);
        assert!(
            v6_proxy_prober
                .probe(&r_hc_v6, &v6_url, &cancel)
                .await
                .is_ok()
        );
        assert!(hc_cap_v6.heads.lock()[0].contains(&format!("[::1]:{}", v6_addr.port())));

        assert!(l_plain.shutdown_and_wait(Duration::from_secs(1)).await);
        assert!(
            v6_proxy_life
                .shutdown_and_wait(Duration::from_secs(1))
                .await
        );
        for tok in [c_v6, c_v6_h1, c_s5_v6, c_hc_v6] {
            tok.cancel();
        }
    }

    let shut_hub = Arc::new(TransportHub::new(test_tls_policy(false)));
    let shut_clone = Arc::clone(&shut_hub);
    let shut_url = stall_url.clone();
    let shut_route = route.clone();
    let shut_cancel = CancellationToken::new();
    let notified2 = accepted.notified();
    let shut_task = tokio::spawn(async move {
        shut_clone
            .prober()
            .probe(&shut_route, &shut_url, &shut_cancel)
            .await
    });
    notified2.await;
    shut_hub.lifecycle().cancel();
    assert!(matches!(
        shut_task.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        shut_hub.prober().probe(&route, &url, &cancel).await,
        Err(TransportError::Closed)
    ));

    assert!(sf_life.shutdown_and_wait(Duration::from_secs(2)).await);
    assert!(hub.shutdown(Duration::from_secs(2)).await);
    for tok in [c_h2, c_stall, c_b] {
        tok.cancel();
    }
}

#[tokio::test]
async fn probe_cancellation_race_and_tunnel_edge_errors() {
    let accepted = Arc::new(Notify::new());
    let (stall_tls_addr, _, c_st) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::ZERO,
        H2FaultMode::StallTlsHandshake,
        Some(Arc::clone(&accepted)),
    )
    .await;
    let stall_url = Url::parse(&format!("wss://127.0.0.1:{}/", stall_tls_addr.port())).unwrap();
    let route = RouteKey::new_static("edge");
    let cancel = CancellationToken::new();

    let (prober, router, life) = new_prober_with_router(
        test_tls_policy(true),
        ProxyTable::default(),
        ProbeConfig {
            connect_timeout: Duration::from_secs(2),
            probe_timeout: Duration::from_secs(2),
            idle_ttl: Duration::from_secs(30),
            max_pooled: 8,
        },
    );

    let notified = accepted.notified();
    let p_l = Arc::clone(&prober);
    let r_l = route.clone();
    let u_l = stall_url.clone();
    let c_l = CancellationToken::new();
    let c_l_trig = c_l.clone();
    let t_l = tokio::spawn(async move { p_l.probe(&r_l, &u_l, &c_l).await });
    notified.await;

    let p_w = Arc::clone(&prober);
    let r_w = route.clone();
    let u_w = stall_url.clone();
    let c_w = CancellationToken::new();
    let c_w_trig = c_w.clone();
    let t_w = tokio::spawn(async move { p_w.probe(&r_w, &u_w, &c_w).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    c_w_trig.cancel();
    assert!(matches!(t_w.await.unwrap(), Err(TransportError::Cancelled)));

    c_l_trig.cancel();
    assert!(matches!(t_l.await.unwrap(), Err(TransportError::Cancelled)));

    let (h2_st2_addr, _, c_st2) =
        spawn_h2_tls_server("127.0.0.1:0", Duration::ZERO, H2FaultMode::Normal, None).await;
    let h2_st2_url = Url::parse(&format!("wss://127.0.0.1:{}/", h2_st2_addr.port())).unwrap();
    let _ = prober.probe(&route, &h2_st2_url, &cancel).await.unwrap();

    let stall_ping_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_ping_addr = stall_ping_listener.local_addr().unwrap();
    let acceptor = make_tls_acceptor(&[b"h2"]);
    let c_sp2 = CancellationToken::new();
    let c_sp2_task = c_sp2.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = tokio::select! {
            _ = c_sp2_task.cancelled() => Err(std::io::Error::other("done")),
            res = stall_ping_listener.accept() => res,
        } {
            let acc = acceptor.clone();
            let cc = c_sp2_task.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acc.accept(tcp).await else {
                    return;
                };
                let mut pre = [0u8; 24];
                if tls.read_exact(&mut pre).await.is_err() {
                    return;
                }
                let _ = tls.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await;
                let _ = tls.flush().await;
                let mut pings = 0usize;
                loop {
                    let mut hdr = [0u8; 9];
                    if tls.read_exact(&mut hdr).await.is_err() {
                        break;
                    }
                    let len =
                        ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
                    let mut pay = vec![0u8; len];
                    if len > 0 && tls.read_exact(&mut pay).await.is_err() {
                        break;
                    }
                    if hdr[3] == 0x04 && (hdr[4] & 0x01) == 0 {
                        let _ = tls.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await;
                        let _ = tls.flush().await;
                    } else if hdr[3] == 0x06 && (hdr[4] & 0x01) == 0 {
                        pings += 1;
                        if pings == 1 {
                            let mut ack = [0u8; 17];
                            ack[..9].copy_from_slice(&[0, 0, 8, 6, 1, 0, 0, 0, 0]);
                            ack[9..].copy_from_slice(&pay);
                            let _ = tls.write_all(&ack).await;
                            let _ = tls.flush().await;
                        } else {
                            cc.cancelled().await;
                            break;
                        }
                    }
                }
            });
        }
    });
    let sp2_url = Url::parse(&format!("wss://127.0.0.1:{}/", stall_ping_addr.port())).unwrap();
    assert!(prober.probe(&route, &sp2_url, &cancel).await.is_ok());

    let c_h2_1 = CancellationToken::new();
    let c_h2_2 = CancellationToken::new();
    let c_h2_1_t = c_h2_1.clone();
    let c_h2_2_t = c_h2_2.clone();
    let p1 = Arc::clone(&prober);
    let p2 = Arc::clone(&prober);
    let r1 = route.clone();
    let r2 = route.clone();
    let u1 = sp2_url.clone();
    let u2 = sp2_url.clone();
    let h2_t1 = tokio::spawn(async move { p1.probe(&r1, &u1, &c_h2_1).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let h2_t2 = tokio::spawn(async move { p2.probe(&r2, &u2, &c_h2_2).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    c_h2_2_t.cancel();
    assert!(matches!(
        h2_t2.await.unwrap(),
        Err(TransportError::Cancelled)
    ));
    c_h2_1_t.cancel();
    assert!(matches!(
        h2_t1.await.unwrap(),
        Err(TransportError::Cancelled)
    ));

    let (h1_st_addr, _, c_h1_st) = spawn_h1_server(false, |_conn, req_idx, _req| match req_idx {
        1 => H1Reply::Raw {
            bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
            delay: Duration::ZERO,
            close_after: false,
        },
        _ => H1Reply::Stall,
    })
    .await;
    let h1_st_url = Url::parse(&format!("http://127.0.0.1:{}/", h1_st_addr.port())).unwrap();
    assert!(prober.probe(&route, &h1_st_url, &cancel).await.is_ok());
    let c_h1_1 = CancellationToken::new();
    let c_h1_2 = CancellationToken::new();
    let c_h1_1_t = c_h1_1.clone();
    let c_h1_2_t = c_h1_2.clone();
    let ph1 = Arc::clone(&prober);
    let ph2 = Arc::clone(&prober);
    let rh1 = route.clone();
    let rh2 = route.clone();
    let uh1 = h1_st_url.clone();
    let uh2 = h1_st_url.clone();
    let h1_t1 = tokio::spawn(async move { ph1.probe(&rh1, &uh1, &c_h1_1).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let h1_t2 = tokio::spawn(async move { ph2.probe(&rh2, &uh2, &c_h1_2).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    c_h1_2_t.cancel();
    assert!(matches!(
        h1_t2.await.unwrap(),
        Err(TransportError::Cancelled)
    ));
    c_h1_1_t.cancel();
    assert!(matches!(
        h1_t1.await.unwrap(),
        Err(TransportError::Cancelled)
    ));

    let (h1_dead2_addr, _, c_h1_d2) =
        spawn_h1_server(false, |conn, req_idx, _req| match (conn, req_idx) {
            (1, 1) => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            },
            _ => H1Reply::EofImmediately,
        })
        .await;
    let h1_dead2_url = Url::parse(&format!("http://127.0.0.1:{}/", h1_dead2_addr.port())).unwrap();
    assert!(prober.probe(&route, &h1_dead2_url, &cancel).await.is_ok());
    assert!(matches!(
        prober.probe(&route, &h1_dead2_url, &cancel).await,
        Err(TransportError::Probe {
            is_timeout: false,
            ..
        })
    ));

    let (plain_def_addr, _, c_pdef) = spawn_h1_server(false, |_, _, req| {
        assert!(req.contains("Host: localhost\r\n"));
        H1Reply::Raw {
            bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
            delay: Duration::ZERO,
            close_after: false,
        }
    })
    .await;
    let (s5_def_addr, _, c_s5def) = spawn_socks5_proxy(Socks5ServerConfig {
        override_target: Some(plain_def_addr),
        ..Socks5ServerConfig::default()
    })
    .await;
    let r_def = RouteKey::new_static("s5-def80");
    let r_bad_http = RouteKey::new_static("bad-http-proxy");
    let r_bad_s5 = RouteKey::new_static("bad-s5-proxy");
    let r_s5_local_dns = RouteKey::new_static("s5-local-dns");
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);

    let _ = router.update_table(
        ProxyTable::default()
            .with_override(
                r_def.clone(),
                ProxyRule::Socks5(Socks5Endpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: s5_def_addr.port(),
                    auth: None,
                    resolve_dns_at_remote: false,
                }),
            )
            .with_override(
                r_bad_http.clone(),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: closed_port,
                    auth: None,
                }),
            )
            .with_override(
                r_bad_s5.clone(),
                ProxyRule::Socks5(Socks5Endpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: closed_port,
                    auth: None,
                    resolve_dns_at_remote: false,
                }),
            )
            .with_override(
                r_s5_local_dns.clone(),
                ProxyRule::Socks5(Socks5Endpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: s5_def_addr.port(),
                    auth: None,
                    resolve_dns_at_remote: false,
                }),
            ),
    );
    prober.evict_stale(&router);

    assert_eq!(
        prober
            .probe(&r_def, &Url::parse("http://localhost/").unwrap(), &cancel)
            .await
            .unwrap()
            .protocol,
        ProbeProtocol::Http1Head
    );
    assert!(
        prober
            .probe(&r_bad_http, &h2_st2_url, &cancel)
            .await
            .is_err()
    );
    assert!(prober.probe(&r_bad_s5, &h2_st2_url, &cancel).await.is_err());

    let bad_dom_url = Url::parse("https://nonexistent.invalid/").unwrap();
    assert!(prober.probe(&route, &bad_dom_url, &cancel).await.is_err());
    assert!(
        prober
            .probe(&r_s5_local_dns, &bad_dom_url, &cancel)
            .await
            .is_err()
    );

    let eof_s5_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eof_s5_addr = eof_s5_listener.local_addr().unwrap();
    let step_counter = Arc::new(AtomicUsize::new(0));
    let step_clone = Arc::clone(&step_counter);
    let c_es5 = CancellationToken::new();
    let c_es5_t = c_es5.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = tokio::select! {
            _ = c_es5_t.cancelled() => Err(std::io::Error::other("done")),
            res = eof_s5_listener.accept() => res,
        } {
            let mode = step_clone.fetch_add(1, Ordering::AcqRel);
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                let _ = s.read(&mut buf).await;
                match mode {
                    0 => {}
                    1 => {
                        let _ = s.write_all(&[0x05, 0x02]).await;
                        let _ = s.read(&mut buf).await;
                    }
                    2 => {
                        let _ = s.write_all(&[0x05, 0x00]).await;
                        let _ = s.read(&mut buf).await;
                    }
                    3 => {
                        let _ = s.write_all(&[0x05, 0x00]).await;
                        let _ = s.read(&mut buf).await;
                        let _ = s.write_all(&[0x05, 0x00, 0x00, 0x01, 1, 2]).await;
                    }
                    4 => {
                        let _ = s.write_all(&[0x05, 0x00]).await;
                        let _ = s.read(&mut buf).await;
                        let _ = s.write_all(&[0x05, 0x00, 0x00, 0x04, 1, 2]).await;
                    }
                    5 => {
                        let _ = s.write_all(&[0x05, 0x00]).await;
                        let _ = s.read(&mut buf).await;
                        let _ = s.write_all(&[0x05, 0x00, 0x00, 0x03]).await;
                    }
                    _ => {
                        let _ = s.write_all(&[0x05, 0x00]).await;
                        let _ = s.read(&mut buf).await;
                        let _ = s.write_all(&[0x05, 0x00, 0x00, 0x03, 5, b'a']).await;
                    }
                }
            });
        }
    });

    let r_es5 = RouteKey::new_static("es5");
    let _ = router.update_table(ProxyTable::default().with_override(
        r_es5.clone(),
        ProxyRule::Socks5(Socks5Endpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: eof_s5_addr.port(),
            auth: Some(ProxyAuth {
                username: SmolStr::new_static("u"),
                password: SmolStr::new_static("p"),
            }),
            resolve_dns_at_remote: true,
        }),
    ));
    prober.evict_stale(&router);
    for _ in 0..7 {
        assert!(prober.probe(&r_es5, &h2_st2_url, &cancel).await.is_err());
    }

    let (slow_h2_addr, _, c_slow_h2) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::from_millis(50),
        H2FaultMode::Normal,
        Some(Arc::clone(&accepted)),
    )
    .await;
    let slow_h2_url = Url::parse(&format!("wss://127.0.0.1:{}/", slow_h2_addr.port())).unwrap();
    let _ = router.update_table(ProxyTable::default());
    prober.evict_stale(&router);

    let notified_slow = accepted.notified();
    let p_stale = Arc::clone(&prober);
    let r_stale = route.clone();
    let u_stale = slow_h2_url.clone();
    let c_stale = cancel.clone();
    let t_stale = tokio::spawn(async move { p_stale.probe(&r_stale, &u_stale, &c_stale).await });
    notified_slow.await;
    let race_outcome = router.update_table(ProxyTable::default().with_override(
        route.clone(),
        ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: closed_port,
            auth: None,
        }),
    ));
    assert!(race_outcome.changed);
    prober.evict_stale(&router);
    assert!(t_stale.await.unwrap().is_ok());
    assert_eq!(prober.pooled_len(), 0);
    let _ = router.update_table(ProxyTable::default());
    prober.evict_stale(&router);

    let notified_hub = accepted.notified();
    let p_hub_w = Arc::clone(&prober);
    let r_hub_w = route.clone();
    let u_hub_w = stall_url.clone();
    let c_hub_w = CancellationToken::new();
    let t_hub_l = tokio::spawn({
        let p = Arc::clone(&prober);
        let r = route.clone();
        let u = stall_url.clone();
        let c = CancellationToken::new();
        async move { p.probe(&r, &u, &c).await }
    });
    notified_hub.await;
    let t_hub_w = tokio::spawn(async move { p_hub_w.probe(&r_hub_w, &u_hub_w, &c_hub_w).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    life.cancel();
    assert!(matches!(
        t_hub_w.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        t_hub_l.await.unwrap(),
        Err(TransportError::Closed)
    ));

    let (hub_cancel_prober, _, hub_cancel_life) = new_prober_with_router(
        test_tls_policy(true),
        ProxyTable::default(),
        ProbeConfig::default(),
    );
    assert!(
        hub_cancel_prober
            .probe(&route, &sp2_url, &cancel)
            .await
            .is_ok()
    );
    let hc_h2_1 = tokio::spawn({
        let p = Arc::clone(&hub_cancel_prober);
        let r = route.clone();
        let u = sp2_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let hc_h2_2 = tokio::spawn({
        let p = Arc::clone(&hub_cancel_prober);
        let r = route.clone();
        let u = sp2_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    hub_cancel_life.cancel();
    assert!(matches!(
        hc_h2_1.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        hc_h2_2.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(
        hub_cancel_life
            .shutdown_and_wait(Duration::from_secs(1))
            .await
    );

    let (hub_h1_prober, _, hub_h1_life) = new_prober_with_router(
        test_tls_policy(true),
        ProxyTable::default(),
        ProbeConfig::default(),
    );
    assert!(
        hub_h1_prober
            .probe(&route, &h1_st_url, &cancel)
            .await
            .is_ok()
    );
    let hc_h1_1 = tokio::spawn({
        let p = Arc::clone(&hub_h1_prober);
        let r = route.clone();
        let u = h1_st_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    let hc_h1_2 = tokio::spawn({
        let p = Arc::clone(&hub_h1_prober);
        let r = route.clone();
        let u = h1_st_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    hub_h1_life.cancel();
    assert!(matches!(
        hc_h1_1.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        hc_h1_2.await.unwrap(),
        Err(TransportError::Closed)
    ));
    assert!(hub_h1_life.shutdown_and_wait(Duration::from_secs(1)).await);

    let (race_h2_prober, _, race_h2_life) = new_prober_with_router(
        test_tls_policy(true),
        ProxyTable::default(),
        ProbeConfig::default(),
    );
    let race_h2_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let race_h2_addr = race_h2_listener.local_addr().unwrap();
    let race_acc = make_tls_acceptor(&[b"h2"]);
    let c_rh2 = CancellationToken::new();
    let c_rh2_t = c_rh2.clone();
    let race_conn_seq = Arc::new(AtomicUsize::new(0));
    let race_conn_seq_t = Arc::clone(&race_conn_seq);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = tokio::select! {
            _ = c_rh2_t.cancelled() => Err(std::io::Error::other("done")),
            res = race_h2_listener.accept() => res,
        } {
            let acc = race_acc.clone();
            let cidx = race_conn_seq_t.fetch_add(1, Ordering::AcqRel) + 1;
            tokio::spawn(async move {
                let Ok(mut tls) = acc.accept(tcp).await else {
                    return;
                };
                let mut pre = [0u8; 24];
                if tls.read_exact(&mut pre).await.is_err() {
                    return;
                }
                let _ = tls.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await;
                let _ = tls.flush().await;
                let mut pings = 0usize;
                loop {
                    let mut hdr = [0u8; 9];
                    if tls.read_exact(&mut hdr).await.is_err() {
                        break;
                    }
                    let len =
                        ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
                    let mut pay = vec![0u8; len];
                    if len > 0 && tls.read_exact(&mut pay).await.is_err() {
                        break;
                    }
                    if hdr[3] == 0x04 && (hdr[4] & 0x01) == 0 {
                        let _ = tls.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await;
                        let _ = tls.flush().await;
                    } else if hdr[3] == 0x06 && (hdr[4] & 0x01) == 0 {
                        pings += 1;
                        if cidx == 1 && pings >= 2 {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                            let _ = tls
                                .write_all(&[0, 0, 8, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
                                .await;
                            let _ = tls.flush().await;
                            let _ = tls.shutdown().await;
                            break;
                        }
                        let mut ack = [0u8; 17];
                        ack[..9].copy_from_slice(&[0, 0, 8, 6, 1, 0, 0, 0, 0]);
                        ack[9..].copy_from_slice(&pay);
                        let _ = tls.write_all(&ack).await;
                        let _ = tls.flush().await;
                    }
                }
            });
        }
    });
    let rh2_url = Url::parse(&format!("wss://127.0.0.1:{}/", race_h2_addr.port())).unwrap();
    assert!(
        race_h2_prober
            .probe(&route, &rh2_url, &cancel)
            .await
            .is_ok()
    );
    let rh2_t1 = tokio::spawn({
        let p = Arc::clone(&race_h2_prober);
        let r = route.clone();
        let u = rh2_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    let rh2_t2 = tokio::spawn({
        let p = Arc::clone(&race_h2_prober);
        let r = route.clone();
        let u = rh2_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    assert!(rh2_t1.await.unwrap().is_ok());
    assert!(rh2_t2.await.unwrap().is_ok());
    assert!(race_h2_life.shutdown_and_wait(Duration::from_secs(1)).await);
    c_rh2.cancel();

    let (race_h1_addr, _, c_rh1) =
        spawn_h1_server(false, |conn, req_idx, _req| match (conn, req_idx) {
            (1, 1) => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            },
            (1, 2) => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                delay: Duration::from_millis(60),
                close_after: false,
            },
            _ => H1Reply::Raw {
                bytes: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                delay: Duration::ZERO,
                close_after: false,
            },
        })
        .await;
    let (race_h1_prober, _, race_h1_life) = new_prober_with_router(
        test_tls_policy(true),
        ProxyTable::default(),
        ProbeConfig {
            connect_timeout: Duration::from_secs(2),
            probe_timeout: Duration::from_millis(25),
            idle_ttl: Duration::from_secs(30),
            max_pooled: 8,
        },
    );
    let rh1_url = Url::parse(&format!("http://127.0.0.1:{}/", race_h1_addr.port())).unwrap();
    assert!(
        race_h1_prober
            .probe(&route, &rh1_url, &cancel)
            .await
            .is_ok()
    );
    let rh1_t1 = tokio::spawn({
        let p = Arc::clone(&race_h1_prober);
        let r = route.clone();
        let u = rh1_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    let rh1_t2 = tokio::spawn({
        let p = Arc::clone(&race_h1_prober);
        let r = route.clone();
        let u = rh1_url.clone();
        let c = cancel.clone();
        async move { p.probe(&r, &u, &c).await }
    });
    assert!(rh1_t1.await.unwrap().unwrap_err().is_timeout());
    assert!(rh1_t2.await.unwrap().is_ok());
    assert!(race_h1_life.shutdown_and_wait(Duration::from_secs(1)).await);
    c_rh1.cancel();

    assert!(life.shutdown_and_wait(Duration::from_secs(2)).await);
    for tok in [
        c_st, c_st2, c_sp2, c_h1_st, c_h1_d2, c_pdef, c_s5def, c_es5, c_slow_h2,
    ] {
        tok.cancel();
    }
}

async fn try_spawn_v6_h2_tls_server() -> Option<(SocketAddr, Arc<H2ServerStats>, CancellationToken)>
{
    let listener = TcpListener::bind("[::1]:0").await.ok()?;
    drop(listener);
    Some(spawn_h2_tls_server("[::1]:0", Duration::ZERO, H2FaultMode::Normal, None).await)
}

async fn try_spawn_v6_h1_plain_server() -> Option<(SocketAddr, Arc<AtomicUsize>, CancellationToken)>
{
    let listener = TcpListener::bind("[::1]:0").await.ok()?;
    let addr = listener.local_addr().ok()?;
    let accepts = Arc::new(AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    let task_accepts = Arc::clone(&accepts);
    let task_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            let mut tcp = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            task_accepts.fetch_add(1, Ordering::AcqRel);
            tokio::spawn(async move {
                if let Some(req) = read_http_request_head(&mut tcp).await {
                    let expected = format!("Host: [::1]:{}\r\n", addr.port());
                    assert!(req.contains(&expected));
                    let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                }
            });
        }
    });
    Some((addr, accepts, cancel))
}

struct ProbeCountingSystemProxy {
    state: parking_lot::Mutex<Result<ResolvedProxy, TransportError>>,
    fp: AtomicU64,
    resolve_calls: AtomicUsize,
    fingerprint_calls: AtomicUsize,
}

impl ProbeCountingSystemProxy {
    fn new(initial: Result<ResolvedProxy, TransportError>, fp: u64) -> Self {
        Self {
            state: parking_lot::Mutex::new(initial),
            fp: AtomicU64::new(fp),
            resolve_calls: AtomicUsize::new(0),
            fingerprint_calls: AtomicUsize::new(0),
        }
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.resolve_calls.load(Ordering::Acquire),
            self.fingerprint_calls.load(Ordering::Acquire),
        )
    }
}

impl SystemProxyProvider for ProbeCountingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::AcqRel);
        self.state.lock().clone()
    }

    fn fingerprint(&self) -> u64 {
        self.fingerprint_calls.fetch_add(1, Ordering::AcqRel);
        self.fp.load(Ordering::Acquire)
    }
}

#[tokio::test]
async fn probe_per_route_isolation_metadata_update_and_system_flip() {
    let accepted = Arc::new(Notify::new());
    let (h2_addr, stats, c_h2) = spawn_h2_tls_server(
        "127.0.0.1:0",
        Duration::from_millis(35),
        H2FaultMode::Normal,
        Some(Arc::clone(&accepted)),
    )
    .await;
    let url = Url::parse(&format!("wss://127.0.0.1:{}/ws", h2_addr.port())).unwrap();

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    let dead_http = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: closed_port,
        auth: None,
    };

    let k_okx = RouteKey::new_static("venue:okx");
    let k_binance = RouteKey::new_static("venue:binance");
    let k_race = RouteKey::new_static("venue:race");

    let sys = Arc::new(ProbeCountingSystemProxy::new(Ok(ResolvedProxy::Direct), 1));
    let initial = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::System)
        .with_override(k_binance.clone(), ProxyRule::System)
        .with_override(k_race.clone(), ProxyRule::System);
    let router = Arc::new(ProxyRouter::new(
        initial,
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    ));
    let life = Arc::new(LifecycleBarrier::new());
    let prober = Arc::new(EndpointProber::new(
        test_tls_policy(false),
        Arc::clone(&router),
        Arc::clone(&life),
    ));
    let cancel = CancellationToken::new();

    assert!(prober.probe(&k_okx, &url, &cancel).await.is_ok());
    assert!(prober.probe(&k_binance, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 2);
    assert_eq!(prober.pooled_len(), 2);

    let t_meta = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::System)
        .with_override(k_binance.clone(), ProxyRule::Direct)
        .with_override(k_race.clone(), ProxyRule::System);
    assert!(router.update_table(t_meta).changed);
    let counts_before = sys.counts();
    prober.evict_stale(&router);
    assert_eq!(prober.pooled_len(), 2);
    assert_eq!(sys.counts(), counts_before);

    assert!(prober.probe(&k_okx, &url, &cancel).await.is_ok());
    assert!(prober.probe(&k_binance, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 2);

    let t_switch = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::System)
        .with_override(k_binance.clone(), ProxyRule::Http(dead_http.clone()))
        .with_override(k_race.clone(), ProxyRule::System);
    assert!(router.update_table(t_switch).changed);
    let counts_before_evict = sys.counts();
    prober.evict_stale(&router);
    assert_eq!(prober.pooled_len(), 1);
    assert_eq!(sys.counts(), counts_before_evict);

    assert!(prober.probe(&k_okx, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 2);

    *sys.state.lock() = Ok(ResolvedProxy::Http(dead_http.clone()));
    sys.fp.store(2, Ordering::Release);
    assert!(router.refresh_system_proxy());
    prober.evict_stale(&router);
    assert_eq!(prober.pooled_len(), 0);

    let t_okx_direct = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::Direct)
        .with_override(k_binance.clone(), ProxyRule::Http(dead_http.clone()))
        .with_override(k_race.clone(), ProxyRule::System);
    assert!(router.update_table(t_okx_direct).changed);
    prober.evict_stale(&router);
    assert!(prober.probe(&k_okx, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 3);
    assert_eq!(prober.pooled_len(), 1);

    *sys.state.lock() = Ok(ResolvedProxy::Direct);
    sys.fp.store(3, Ordering::Release);
    assert!(router.refresh_system_proxy());
    let before_direct_evict = sys.counts();
    prober.evict_stale(&router);
    assert_eq!(sys.counts(), before_direct_evict);
    assert_eq!(prober.pooled_len(), 1);
    assert!(prober.probe(&k_okx, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 3);

    let notified = accepted.notified();
    let p_race = Arc::clone(&prober);
    let r_race = k_race.clone();
    let u_race = url.clone();
    let c_race = cancel.clone();
    let race_task = tokio::spawn(async move { p_race.probe(&r_race, &u_race, &c_race).await });
    notified.await;

    let t_race_meta = ProxyTable::default()
        .with_override(k_okx.clone(), ProxyRule::Direct)
        .with_override(k_binance.clone(), ProxyRule::Http(dead_http.clone()))
        .with_override(k_race.clone(), ProxyRule::Direct);
    assert!(router.update_table(t_race_meta).changed);
    prober.evict_stale(&router);
    assert!(race_task.await.unwrap().is_ok());
    assert_eq!(prober.pooled_len(), 2);

    *sys.state.lock() = Ok(ResolvedProxy::Http(dead_http));
    sys.fp.store(4, Ordering::Release);
    assert!(!router.refresh_system_proxy());
    prober.evict_stale(&router);
    assert_eq!(prober.pooled_len(), 2);
    assert!(prober.probe(&k_race, &url, &cancel).await.is_ok());
    assert_eq!(stats.accepts.load(Ordering::Acquire), 4);

    let bad_v6_proxy = ProxyRule::Http(ProxyEndpoint {
        host: SmolStr::new_static("[::1]"),
        port: closed_port,
        auth: None,
    });
    let t_v6_bad = ProxyTable::default().with_override(k_binance.clone(), bad_v6_proxy);
    assert!(router.update_table(t_v6_bad).changed);
    prober.evict_stale(&router);
    assert!(prober.probe(&k_binance, &url, &cancel).await.is_err());

    assert!(life.shutdown_and_wait(Duration::from_secs(2)).await);
    c_h2.cancel();
}
