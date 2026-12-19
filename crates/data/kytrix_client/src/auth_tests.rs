use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicI64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use config::{
    error::SecretError,
    secret::{InMemorySecretStore, SecretFuture, SecretKey, SecretStore},
};
use http::StatusCode;
use kytrix_model::{
    error::KytrixError,
    ports::KytrixAuthService,
    session::{AccountIdentity, AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode},
};
use p256::{
    Sec1Point,
    ecdsa::{Signature, VerifyingKey, signature::Verifier},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::{Handle, Runtime},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
};
use url::Url;
use zeroize::Zeroizing;

use crate::{
    auth::{
        dpop::{
            DpopKey, PkceChallenge, constant_time_eq, is_canonical_b64url_32, random_b64url_32,
            unix_now_secs,
        },
        loopback::{
            LoopbackCallbackServer, MAX_CALLBACK_REQUEST_BYTES, format_callback_response,
            parse_callback_request, read_http_request,
        },
        service::{
            AuthClient, is_replay_safe_transport_error, is_valid_handoff_code,
            is_valid_lowercase_uuid, map_non_ok_status, map_transport_error,
        },
    },
    endpoints::KytrixEndpoints,
    fake_server_tests::{FakeHttpReply, FakeKytrixServer},
};

fn test_rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build test runtime")
    })
}

fn test_handle() -> Handle {
    test_rt().handle().clone()
}

fn plaintext_transport() -> Arc<TransportHub> {
    Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixTest/0.1"),
    }))
}

struct ScriptedSecretStore {
    inner: InMemorySecretStore,
    fail_get: AtomicUsize,
    fail_set_at: parking_lot::Mutex<Vec<usize>>,
    set_calls: AtomicUsize,
    fail_delete: AtomicUsize,
}

impl ScriptedSecretStore {
    fn new() -> Self {
        Self {
            inner: InMemorySecretStore::new(),
            fail_get: AtomicUsize::new(0),
            fail_set_at: parking_lot::Mutex::new(Vec::new()),
            set_calls: AtomicUsize::new(0),
            fail_delete: AtomicUsize::new(0),
        }
    }
}

impl SecretStore for ScriptedSecretStore {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        if self.fail_get.load(Ordering::SeqCst) > 0 {
            self.fail_get.fetch_sub(1, Ordering::SeqCst);
            return Box::pin(async {
                Err(SecretError::Unavailable {
                    reason: SmolStr::new_static("injected get failure"),
                })
            });
        }
        self.inner.get(key)
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        let call_num = self.set_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_set_at.lock().contains(&call_num) {
            return Box::pin(async {
                Err(SecretError::Io {
                    reason: SmolStr::new_static("injected set failure"),
                })
            });
        }
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        if self.fail_delete.load(Ordering::SeqCst) > 0 {
            self.fail_delete.fetch_sub(1, Ordering::SeqCst);
            return Box::pin(async {
                Err(SecretError::Io {
                    reason: SmolStr::new_static("injected delete failure"),
                })
            });
        }
        self.inner.delete(key)
    }
}

async fn complete_browser_login(
    auth: &AuthClient,
) -> Result<kytrix_model::session::AccountIdentity, KytrixError> {
    let (started, completion) = auth.start_browser_login().await?;
    let parsed = Url::parse(started.authorize_url.as_str()).unwrap();
    let mut redirect_uri = String::new();
    let mut state = String::new();
    for (k, v) in parsed.query_pairs() {
        if k == "redirect_uri" {
            redirect_uri = v.into_owned();
        } else if k == "state" {
            state = v.into_owned();
        }
    }
    let redir = Url::parse(&redirect_uri).unwrap();
    let port = redir.port().unwrap();
    let code = random_b64url_32();
    let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    conn.write_all(
        format!(
            "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut resp = Vec::new();
    let _ = conn.read_to_end(&mut resp).await;
    completion.await
}

#[test]
fn dpop_key_pkce_and_jws_verification() {
    let key = DpopKey::generate();
    let exported = key.export_scalar_b64();
    let imported = DpopKey::from_scalar_b64(exported.as_str()).expect("import scalar");
    assert_eq!(key, imported);
    assert_eq!(key.jwk_x(), imported.jwk_x());
    assert_eq!(key.jwk_y(), imported.jwk_y());
    assert_eq!(key.thumbprint(), imported.thumbprint());
    let dbg = format!("{key:?}");
    assert!(dbg.contains(key.thumbprint()));
    assert!(!dbg.contains(exported.as_str()));

    let expected_canonical = format!(
        r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#,
        key.jwk_x(),
        key.jwk_y()
    );
    let expected_jkt = URL_SAFE_NO_PAD.encode(Sha256::digest(expected_canonical.as_bytes()));
    assert_eq!(key.thumbprint(), expected_jkt);

    assert!(DpopKey::from_scalar_b64("short").is_err());
    assert!(DpopKey::from_scalar_b64(&"!".repeat(43)).is_err());
    let zero_scalar = URL_SAFE_NO_PAD.encode([0u8; 32]);
    assert!(DpopKey::from_scalar_b64(&zero_scalar).is_err());

    let proof = key.sign_proof(
        "POST",
        "https://api.kytrix.xyz/v1/account/dashboard-handoff",
        Some("my-access-token"),
        Some("nonce-xyz"),
        1_700_000_000,
    );
    let parts: Vec<&str> = proof.split('.').collect();
    assert_eq!(parts.len(), 3);
    let header_json: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header_json["typ"], "dpop+jwt");
    assert_eq!(header_json["alg"], "ES256");
    assert_eq!(header_json["jwk"]["kty"], "EC");
    assert_eq!(header_json["jwk"]["crv"], "P-256");
    assert_eq!(header_json["jwk"]["x"], key.jwk_x());
    assert_eq!(header_json["jwk"]["y"], key.jwk_y());

    let claims_json: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims_json["htm"], "POST");
    assert_eq!(
        claims_json["htu"],
        "https://api.kytrix.xyz/v1/account/dashboard-handoff"
    );
    assert_eq!(claims_json["iat"], 1_700_000_000);
    let expected_ath = URL_SAFE_NO_PAD.encode(Sha256::digest(b"my-access-token"));
    assert_eq!(claims_json["ath"], expected_ath);
    assert_eq!(claims_json["nonce"], "nonce-xyz");
    assert!(is_canonical_b64url_32(claims_json["jti"].as_str().unwrap()));

    let x_bytes: [u8; 32] = URL_SAFE_NO_PAD
        .decode(key.jwk_x())
        .unwrap()
        .try_into()
        .unwrap();
    let y_bytes: [u8; 32] = URL_SAFE_NO_PAD
        .decode(key.jwk_y())
        .unwrap()
        .try_into()
        .unwrap();
    let sec1 = Sec1Point::from_affine_coordinates(&x_bytes.into(), &y_bytes.into(), false);
    let vk = VerifyingKey::from_sec1_bytes(sec1.as_bytes()).unwrap();
    let sig_bytes: [u8; 64] = URL_SAFE_NO_PAD
        .decode(parts[2])
        .unwrap()
        .try_into()
        .unwrap();
    let sig = Signature::from_bytes(&sig_bytes.into()).unwrap();
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    vk.verify(signing_input.as_bytes(), &sig)
        .expect("valid ES256 signature");

    let proof_no_opt = key.sign_proof("GET", "http://api.localhost/", None, None, 100);
    let c2: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(proof_no_opt.split('.').nth(1).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(c2.get("ath").is_none());
    assert!(c2.get("nonce").is_none());

    let pkce = PkceChallenge::generate();
    assert!(is_canonical_b64url_32(pkce.code_verifier.as_str()));
    assert!(is_canonical_b64url_32(pkce.state.as_str()));
    assert_eq!(
        pkce.code_challenge.as_str(),
        URL_SAFE_NO_PAD.encode(Sha256::digest(pkce.code_verifier.as_bytes()))
    );
    let pkce_dbg = format!("{pkce:?}");
    assert!(pkce_dbg.contains("<redacted>"));
    assert!(!pkce_dbg.contains(pkce.code_verifier.as_str()));

    assert!(!is_canonical_b64url_32("short"));
    assert!(!is_canonical_b64url_32(&"!".repeat(43)));
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd"));
    assert!(!constant_time_eq(b"ab", b"abc"));
    assert!(unix_now_secs() > 0);
}

#[test]
fn loopback_parser_and_response_security_headers() {
    let code = random_b64url_32();
    let state = random_b64url_32();
    let other = random_b64url_32();
    let host = "127.0.0.1:45678";

    let valid_req = format!(
        "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 0\r\nX-Extra: ok\r\n\r\n"
    );
    assert_eq!(
        parse_callback_request(valid_req.as_bytes(), host, &state)
            .unwrap()
            .as_str(),
        code
    );

    let invalid_cases = vec![
        "GET\r\n\r\n".to_owned(),
        "GET /oauth/callback\r\n\r\n".to_owned(),
        format!("GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}"),
        format!(
            "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\nextra"
        ),
        format!("POST /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback?code={code}&state={state} HTTP/1.0\r\nHost: {host}\r\n\r\n"),
        format!(
            "GET /oauth/callback?code={code}&state={state} HTTP/1.1 extra\r\nHost: {host}\r\n\r\n"
        ),
        format!("GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nBadHeaderLine\r\n\r\n"),
        format!("GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: evil.com\r\n\r\n"),
        format!(
            "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\n\r\n"
        ),
        format!("GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\n\r\n"),
        format!(
            "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\nTransfer-Encoding: chunked\r\n\r\n"
        ),
        format!(
            "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 5\r\n\r\n"
        ),
        format!(
            "GET /oauth/callback?code={code}&state={state}#frag HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!("GET /wrong?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!(
            "GET /oauth/callback?code={code}&code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!(
            "GET /oauth/callback?code={code}&state={state}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!(
            "GET /oauth/callback?code={code}&state={state}&extra=1 HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!("GET /oauth/callback?code={code}&badpair HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback?code={code} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback?state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback?code=short&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback?code={code}&state=short HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback?code={code}&state={other} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
    ];
    for req in invalid_cases {
        assert!(parse_callback_request(req.as_bytes(), host, &state).is_none());
    }
    assert!(parse_callback_request(b"\xff\xfe\r\n\r\n", host, &state).is_none());

    let ok_resp = String::from_utf8(format_callback_response(true).to_vec()).unwrap();
    assert!(ok_resp.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(ok_resp.contains("Cache-Control: no-store\r\n"));
    assert!(
        ok_resp
            .contains("Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n")
    );
    assert!(ok_resp.contains("Referrer-Policy: no-referrer\r\n"));
    assert!(ok_resp.contains("X-Content-Type-Options: nosniff\r\n"));

    let err_resp = String::from_utf8(format_callback_response(false).to_vec()).unwrap();
    assert!(err_resp.starts_with("HTTP/1.1 400 Bad Request\r\n"));
}

#[test]
fn loopback_server_timeouts_concurrency_and_errors() {
    let code = random_b64url_32();
    let state = random_b64url_32();

    test_rt().block_on(async {
        assert!(
            LoopbackCallbackServer::bind_addr("invalid-host-addr:0", test_handle())
                .await
                .is_err()
        );

        struct ErrReader;
        impl tokio::io::AsyncRead for ErrReader {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                _buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Err(std::io::Error::other("reset")))
            }
        }
        let mut err_reader = ErrReader;
        assert!(
            read_http_request(
                &mut err_reader,
                Duration::from_millis(50),
                &CancellationToken::new(),
            )
            .await
            .is_none()
        );
        let pre_cancel = CancellationToken::new();
        pre_cancel.cancel();
        assert!(
            read_http_request(&mut err_reader, Duration::from_millis(50), &pre_cancel)
                .await
                .is_none()
        );

        let limited_server = LoopbackCallbackServer::bind(test_handle())
            .await
            .expect("bind limited")
            .with_timeouts(Duration::from_millis(200), Duration::from_millis(120))
            .with_max_concurrent_conns(1);
        let limited_port = limited_server.port();
        let limited_task = test_handle().spawn(
            limited_server.wait_for_callback(SmolStr::new(&state), CancellationToken::new()),
        );
        let _hold1 = TcpStream::connect(("127.0.0.1", limited_port)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut overflow_conn = TcpStream::connect(("127.0.0.1", limited_port))
            .await
            .unwrap();
        let mut overflow_buf = Vec::new();
        let _ = overflow_conn.read_to_end(&mut overflow_buf).await;
        assert_eq!(limited_task.await.unwrap(), Err(KytrixError::Timeout));

        let server = LoopbackCallbackServer::bind(test_handle())
            .await
            .expect("bind")
            .with_timeouts(Duration::from_secs(5), Duration::from_millis(80));
        let port = server.port();
        assert_eq!(
            server.redirect_uri().as_str(),
            format!("http://127.0.0.1:{port}/oauth/callback")
        );
        let cancel = CancellationToken::new();
        let expected_state = SmolStr::new(&state);
        let wait_task = test_handle().spawn(server.wait_for_callback(expected_state, cancel));

        let mut slow_conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let eof_conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        drop(eof_conn);

        let mut huge_conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let huge = vec![b'A'; MAX_CALLBACK_REQUEST_BYTES + 64];
        let _ = huge_conn.write_all(&huge).await;
        let mut resp_buf = Vec::new();
        let _ = huge_conn.read_to_end(&mut resp_buf).await;
        assert!(String::from_utf8_lossy(&resp_buf).contains("400 Bad Request"));

        let mut bad_conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        bad_conn
            .write_all(format!("GET /bad HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut bad_resp = Vec::new();
        let _ = bad_conn.read_to_end(&mut bad_resp).await;
        assert!(String::from_utf8_lossy(&bad_resp).contains("400 Bad Request"));

        let mut good_conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        good_conn
            .write_all(
                format!(
                    "GET /oauth/callback?code={code}&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut good_resp = Vec::new();
        let _ = good_conn.read_to_end(&mut good_resp).await;
        assert!(String::from_utf8_lossy(&good_resp).contains("200 OK"));

        let got = wait_task.await.unwrap().expect("callback code");
        assert_eq!(got.as_str(), code);
        let _ = slow_conn.shutdown().await;

        let server_to = LoopbackCallbackServer::bind(test_handle())
            .await
            .unwrap()
            .with_timeouts(Duration::from_millis(40), Duration::from_millis(20));
        assert_eq!(
            server_to
                .wait_for_callback(SmolStr::new(&state), CancellationToken::new())
                .await,
            Err(KytrixError::Timeout)
        );

        let server_cancel = LoopbackCallbackServer::bind(test_handle()).await.unwrap();
        let tok = CancellationToken::new();
        tok.cancel();
        assert_eq!(
            server_cancel
                .wait_for_callback(SmolStr::new(&state), tok)
                .await,
            Err(KytrixError::Cancelled)
        );

        let server_read_to = LoopbackCallbackServer::bind(test_handle())
            .await
            .unwrap()
            .with_timeouts(Duration::from_millis(250), Duration::from_millis(30));
        let port2 = server_read_to.port();
        let task2 = test_handle().spawn(
            server_read_to.wait_for_callback(SmolStr::new(&state), CancellationToken::new()),
        );
        let mut idle_sock = TcpStream::connect(("127.0.0.1", port2)).await.unwrap();
        let mut idle_resp = Vec::new();
        let _ = idle_sock.read_to_end(&mut idle_resp).await;
        assert!(String::from_utf8_lossy(&idle_resp).contains("400 Bad Request"));
        assert_eq!(task2.await.unwrap(), Err(KytrixError::Timeout));
    });
}

#[test]
fn auth_helpers_and_status_mapping() {
    assert!(is_valid_lowercase_uuid(
        "11111111-2222-3333-4444-555555555555"
    ));
    assert!(!is_valid_lowercase_uuid(
        "11111111-2222-3333-4444-55555555555A"
    ));
    assert!(!is_valid_lowercase_uuid("short"));
    assert!(!is_valid_lowercase_uuid(
        "zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz"
    ));

    assert!(is_valid_handoff_code(&"a".repeat(43)));
    assert!(!is_valid_handoff_code("short"));
    assert!(!is_valid_handoff_code(&"!".repeat(43)));

    assert!(is_replay_safe_transport_error(&TransportError::Closed));
    assert!(is_replay_safe_transport_error(
        &TransportError::InvalidProxy {
            reason: SmolStr::new_static("p"),
        }
    ));
    assert!(!is_replay_safe_transport_error(&TransportError::Cancelled));

    assert_eq!(
        map_non_ok_status(StatusCode::UNAUTHORIZED),
        KytrixError::Authentication
    );
    assert_eq!(
        map_non_ok_status(StatusCode::FORBIDDEN),
        KytrixError::Authentication
    );
    assert_eq!(
        map_non_ok_status(StatusCode::TOO_MANY_REQUESTS),
        KytrixError::RateLimited
    );
    assert_eq!(
        map_non_ok_status(StatusCode::INTERNAL_SERVER_ERROR),
        KytrixError::UpstreamUnavailable
    );
    assert!(matches!(
        map_non_ok_status(StatusCode::BAD_REQUEST),
        KytrixError::Protocol { .. }
    ));

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        KytrixError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Closed),
        KytrixError::Closed
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("to"),
            is_connect: false,
            is_timeout: true,
        }),
        KytrixError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("io"),
        }),
        KytrixError::Network { .. }
    ));
}

#[test]
fn auth_client_login_singleflight_refresh_handoff_and_signout() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let secrets = Arc::new(ScriptedSecretStore::new());
        let transport = plaintext_transport();
        let clock_val = Arc::new(AtomicI64::new(1_700_000_000));
        let clock = {
            let c = Arc::clone(&clock_val);
            Arc::new(move || c.load(Ordering::SeqCst))
        };

        let auth = AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            test_handle(),
        )
        .with_clock(clock.clone())
        .with_loopback_timeouts(Duration::from_secs(5), Duration::from_secs(1));

        assert_eq!(auth.account_portal_url(), server.http_base_url().as_str());
        assert_eq!(auth.endpoints(), &server.endpoints());
        assert_eq!(auth.session_state(), AuthSessionState::SignedOut);
        assert_eq!(auth.current_user_id(), None);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::NotSignedIn));
        assert_eq!(auth.dashboard_handoff_url().await, Err(KytrixError::NotSignedIn));
        auth.sign_out().await.expect("sign out while signed out");
        let sub_rx = auth.subscribe_session();
        assert_eq!(*sub_rx.borrow(), AuthSessionState::SignedOut);

        let identity = complete_browser_login(&auth).await.expect("login succeeds");
        assert_eq!(identity.user_id.as_str(), "11111111-2222-3333-4444-555555555555");
        assert_eq!(identity.plan, PlanCode::Pro);
        assert_eq!(auth.session_state(), AuthSessionState::SignedIn(identity.clone()));
        assert_eq!(auth.current_user_id(), Some(identity.user_id.clone()));

        {
            let st = server.state().lock();
            let req = st.token_requests.last().expect("recorded token request");
            assert!(req.dpop.is_some());
            let body_str = std::str::from_utf8(&req.body).unwrap();
            assert!(body_str.contains("grant_type=authorization_code"));
            assert!(body_str.contains("code_verifier="));
        }

        let (tok1, key1) = auth.access_token(30).await.expect("cached access token");
        assert_eq!(tok1.as_str(), "access_tok_1");

        let handoff = auth.dashboard_handoff_url().await.expect("handoff url");
        assert!(handoff.as_str().contains("/account#ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef0123456789_"));
        {
            let st = server.state().lock();
            let req = st.handoff_requests.last().expect("recorded handoff request");
            assert_eq!(req.authorization.as_deref(), Some("DPoP access_tok_1"));
            assert!(req.dpop.is_some());
        }

        let live_identity = AccountIdentity {
            user_id: identity.user_id.clone(),
            display_name: SmolStr::new_static("Updated Display"),
            plan: PlanCode::Plus,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some(SmolStr::new_static("octocat")),
            }],
        };
        auth.apply_live_identity(live_identity.clone());
        assert_eq!(
            auth.session_state(),
            AuthSessionState::SignedIn(live_identity.clone())
        );
        auth.apply_live_identity(live_identity.clone());
        auth.apply_live_identity(AccountIdentity {
            user_id: SmolStr::new_static("99999999-2222-3333-4444-555555555555"),
            display_name: SmolStr::new_static("Other User"),
            plan: PlanCode::Free,
            identities: Vec::new(),
        });
        assert_eq!(auth.session_state(), AuthSessionState::SignedIn(live_identity));

        server.state().lock().handoff_responses.push_back(FakeHttpReply::status_body(
            StatusCode::UNAUTHORIZED,
            Bytes::new(),
        ));
        assert_eq!(auth.dashboard_handoff_url().await, Err(KytrixError::Authentication));

        server
            .state()
            .lock()
            .handoff_responses
            .push_back(FakeHttpReply::ok_json(b"not json".as_slice()));
        assert!(matches!(
            auth.dashboard_handoff_url().await,
            Err(KytrixError::Protocol { .. })
        ));

        server
            .state()
            .lock()
            .handoff_responses
            .push_back(FakeHttpReply::ok_json(br#"{"code":"bad"}"#.as_slice()));
        assert!(matches!(
            auth.dashboard_handoff_url().await,
            Err(KytrixError::Protocol { .. })
        ));

        clock_val.store(1_700_000_580, Ordering::SeqCst);
        let token_reqs_before = server.state().lock().token_requests.len();
        server.state().lock().token_responses.push_back(FakeHttpReply {
            status: StatusCode::OK,
            headers: vec![(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("application/json"),
            )],
            body: Bytes::from_static(
                br#"{"access_token":"access_tok_2","token_type":"DPoP","expires_in":600,"refresh_token":"refresh_tok_2","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"pro","kytrix_identities":[{"provider":"github","display_handle":"tester"}]}"#,
            ),
            delay: Duration::from_millis(60),
        });
        let auth_c1 = auth.clone();
        let auth_c2 = auth.clone();
        let r1 = test_handle().spawn(async move { auth_c1.access_token(30).await });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let r2 = test_handle().spawn(async move { auth_c2.access_token(30).await });
        let (tok2, key2) = r1.await.unwrap().expect("rotated access token");
        let (tok2_dup, _) = r2.await.unwrap().expect("deduplicated refresh");
        assert_eq!(tok2.as_str(), "access_tok_2");
        assert_eq!(tok2_dup.as_str(), "access_tok_2");
        assert_eq!(key1, key2);
        assert_eq!(server.state().lock().token_requests.len(), token_reqs_before + 1);

        let (tok2_cached, _) = auth.access_token(30).await.expect("cached after rotation");
        assert_eq!(tok2_cached.as_str(), "access_tok_2");

        server.state().lock().default_display_name = SmolStr::new_static("UpdatedTester");
        clock_val.store(1_700_001_500, Ordering::SeqCst);
        let (tok3, _) = auth.access_token(30).await.expect("rotated token");
        assert_eq!(tok3.as_str(), "access_tok_2");

        let auth2 = AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            test_handle(),
        )
        .with_clock(clock.clone());
        let restored = auth2.restore_session().await.expect("restore active");
        assert!(matches!(restored, AuthSessionState::SignedIn(_)));

        auth.sign_out().await.expect("sign out");
        assert_eq!(auth.session_state(), AuthSessionState::SignedOut);
        assert!(!server.state().lock().revoke_requests.is_empty());

        assert_eq!(
            auth.restore_session().await.expect("restore empty"),
            AuthSessionState::SignedOut
        );
    });
}

#[test]
fn auth_client_restore_replay_barrier_and_error_recovery() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let clock_val = Arc::new(AtomicI64::new(1_700_000_000));
        let clock = {
            let c = Arc::clone(&clock_val);
            Arc::new(move || c.load(Ordering::SeqCst))
        };

        let secrets = Arc::new(ScriptedSecretStore::new());
        let auth = AuthClient::new(
            server.endpoints(),
            plaintext_transport(),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            test_handle(),
        )
        .with_clock(clock.clone());

        secrets.fail_get.store(1, Ordering::SeqCst);
        assert_eq!(auth.restore_session().await, Err(KytrixError::Authentication));

        secrets
            .set(
                &SecretKey::KytrixOAuth,
                Zeroizing::new(r#"{"state":"refresh_outcome_unknown"}"#.to_owned()),
            )
            .await
            .unwrap();
        assert_eq!(
            auth.restore_session().await.unwrap(),
            AuthSessionState::RefreshOutcomeUnknown
        );
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));

        secrets
            .set(
                &SecretKey::KytrixOAuth,
                Zeroizing::new(r#"{"state":"invalidated"}"#.to_owned()),
            )
            .await
            .unwrap();
        assert_eq!(
            auth.restore_session().await.unwrap(),
            AuthSessionState::Invalidated
        );

        secrets
            .set(&SecretKey::KytrixOAuth, Zeroizing::new("not json".to_owned()))
            .await
            .unwrap();
        assert_eq!(
            auth.restore_session().await.unwrap(),
            AuthSessionState::Invalidated
        );

        secrets
            .set(&SecretKey::KytrixOAuth, Zeroizing::new("x".repeat(2600)))
            .await
            .unwrap();
        assert_eq!(
            auth.restore_session().await.unwrap(),
            AuthSessionState::Invalidated
        );

        secrets
            .set(
                &SecretKey::KytrixOAuth,
                Zeroizing::new(
                    r#"{"state":"active","user_id":"BAD","refresh_token":"","private_key":"bad"}"#
                        .to_owned(),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            auth.restore_session().await.unwrap(),
            AuthSessionState::Invalidated
        );

        let _ = complete_browser_login(&auth).await.unwrap();

        server.state().lock().token_responses.push_back(FakeHttpReply::status_body(
            StatusCode::TOO_MANY_REQUESTS,
            Bytes::from_static(br#"{"error":{"code":"RATE_LIMITED","message":"slow down"}}"#),
        ));
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::RateLimited));
        assert!(matches!(auth.session_state(), AuthSessionState::SignedIn(_)));

        for err_code in ["INVALID_GRANT", "TOKEN_REUSE_DETECTED", "USER_DISABLED"] {
            let _ = complete_browser_login(&auth).await.unwrap();
            server.state().lock().token_responses.push_back(FakeHttpReply::status_body(
                StatusCode::UNAUTHORIZED,
                Bytes::from(format!(
                    r#"{{"error":{{"code":"{err_code}","message":"revoked"}}}}"#
                )),
            ));
            clock_val.fetch_add(1000, Ordering::SeqCst);
            assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
            assert_eq!(auth.session_state(), AuthSessionState::Invalidated);
        }

        let _ = complete_browser_login(&auth).await.unwrap();
        server.state().lock().handoff_responses.push_back(FakeHttpReply::status_body(
            StatusCode::FORBIDDEN,
            Bytes::from_static(br#"{"error":{"code":"USER_DISABLED","message":"disabled"}}"#),
        ));
        assert_eq!(auth.dashboard_handoff_url().await, Err(KytrixError::Authentication));
        assert_eq!(auth.session_state(), AuthSessionState::Invalidated);

        let _ = complete_browser_login(&auth).await.unwrap();
        auth.invalidate_session().await;
        assert_eq!(auth.session_state(), AuthSessionState::Invalidated);

        let _ = complete_browser_login(&auth).await.unwrap();
        server.state().lock().token_responses.push_back(FakeHttpReply::status_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            Bytes::new(),
        ));
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
        assert_eq!(auth.session_state(), AuthSessionState::RefreshOutcomeUnknown);

        let _ = complete_browser_login(&auth).await.unwrap();
        server
            .state()
            .lock()
            .token_responses
            .push_back(FakeHttpReply::ok_json(b"bad json".as_slice()));
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
        assert_eq!(auth.session_state(), AuthSessionState::RefreshOutcomeUnknown);

        let _ = complete_browser_login(&auth).await.unwrap();
        server.state().lock().token_responses.push_back(FakeHttpReply::ok_json(
            br#"{"access_token":"a","token_type":"DPoP","expires_in":600,"refresh_token":"r","scope":"realtime","kytrix_user_id":"99999999-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}"#
                .as_slice(),
        ));
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
        assert_eq!(auth.session_state(), AuthSessionState::RefreshOutcomeUnknown);

        let _ = complete_browser_login(&auth).await.unwrap();
        let next_call = secrets.set_calls.load(Ordering::SeqCst) + 2;
        secrets.fail_set_at.lock().push(next_call);
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
        assert_eq!(auth.session_state(), AuthSessionState::Invalidated);

        let _ = complete_browser_login(&auth).await.unwrap();
        server.state().lock().token_responses.push_back(FakeHttpReply::status_body(
            StatusCode::TOO_MANY_REQUESTS,
            Bytes::new(),
        ));
        let restore_call = secrets.set_calls.load(Ordering::SeqCst) + 2;
        secrets.fail_set_at.lock().push(restore_call);
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
        assert_eq!(auth.session_state(), AuthSessionState::RefreshOutcomeUnknown);

        let _ = complete_browser_login(&auth).await.unwrap();
        let pre_fail = secrets.set_calls.load(Ordering::SeqCst) + 1;
        secrets.fail_set_at.lock().push(pre_fail);
        clock_val.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(auth.access_token(30).await, Err(KytrixError::Authentication));
        assert!(matches!(auth.session_state(), AuthSessionState::SignedIn(_)));

        let oversized_rt = "r".repeat(2600);
        server.state().lock().token_responses.push_back(FakeHttpReply::ok_json(
            format!(
                r#"{{"access_token":"a","token_type":"DPoP","expires_in":600,"refresh_token":"{oversized_rt}","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}}"#
            )
            .into_bytes(),
        ));
        assert_eq!(complete_browser_login(&auth).await, Err(KytrixError::Authentication));

        for bad_login_reply in [
            FakeHttpReply::status_body(
                StatusCode::BAD_REQUEST,
                Bytes::from_static(br#"{"error":{"code":"INVALID_GRANT","message":"bad code"}}"#),
            ),
            FakeHttpReply::status_body(
                StatusCode::TOO_MANY_REQUESTS,
                Bytes::from_static(br#"{"error":{"code":"RATE_LIMITED","message":"slow down"}}"#),
            ),
            FakeHttpReply::ok_json(b"bad json".as_slice()),
            FakeHttpReply::ok_json(
                br#"{"access_token":"bad space","token_type":"DPoP","expires_in":600,"refresh_token":"r","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}"#
                    .as_slice(),
            ),
            FakeHttpReply::ok_json(
                br#"{"access_token":"a","token_type":"Bearer","expires_in":600,"refresh_token":"r","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}"#
                    .as_slice(),
            ),
            FakeHttpReply::ok_json(
                br#"{"access_token":"a","token_type":"DPoP","expires_in":0,"refresh_token":"r","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}"#
                    .as_slice(),
            ),
            FakeHttpReply::ok_json(
                br#"{"access_token":"a","token_type":"DPoP","expires_in":600,"refresh_token":"r","scope":"other","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}"#
                    .as_slice(),
            ),
            FakeHttpReply::ok_json(
                br#"{"access_token":"a","token_type":"DPoP","expires_in":600,"refresh_token":"r","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"   ","kytrix_plan_code":"free","kytrix_identities":[]}"#
                    .as_slice(),
            ),
            FakeHttpReply::ok_json(
                br#"{"access_token":"a","token_type":"DPoP","expires_in":600,"refresh_token":"r","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[{"provider":"github","display_handle":"bad\nhandle"}]}"#
                    .as_slice(),
            ),
        ] {
            server.state().lock().token_responses.push_back(bad_login_reply);
            assert!(complete_browser_login(&auth).await.is_err());
        }

        let (_s1, c1) = auth.start_browser_login().await.unwrap();
        let (_s2, c2) = auth.start_browser_login().await.unwrap();
        assert_eq!(c1.await, Err(KytrixError::Cancelled));
        let auth_dyn: &dyn KytrixAuthService = &auth;
        auth_dyn.cancel_pending_login();
        assert_eq!(c2.await, Err(KytrixError::Cancelled));
        let _ = auth_dyn.restore_session().await;

        secrets.fail_delete.store(1, Ordering::SeqCst);
        assert_eq!(auth.sign_out().await, Err(KytrixError::Authentication));

        let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = dead_listener.local_addr().unwrap();
        drop(dead_listener);
        let dead_ep = KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{dead_addr}")).unwrap(),
            api_origin: Url::parse(&format!("http://{dead_addr}/")).unwrap(),
            ws_url: Url::parse(&format!("ws://{dead_addr}/ws")).unwrap(),
        };
        let key = DpopKey::generate();
        let mem_sec = Arc::new(ScriptedSecretStore::new());
        mem_sec
            .set(
                &SecretKey::KytrixOAuth,
                Zeroizing::new(format!(
                    r#"{{"state":"active","user_id":"11111111-2222-3333-4444-555555555555","refresh_token":"rt1","private_key":"{}"}}"#,
                    key.export_scalar_b64().as_str()
                )),
            )
            .await
            .unwrap();
        let dead_auth = AuthClient::new(
            dead_ep.clone(),
            plaintext_transport(),
            Arc::clone(&mem_sec) as Arc<dyn SecretStore>,
            test_handle(),
        );
        assert!(matches!(
            dead_auth.restore_session().await,
            Err(KytrixError::Network { .. })
        ));
        let restored_raw = mem_sec.get(&SecretKey::KytrixOAuth).await.unwrap().unwrap();
        assert!(restored_raw.contains(r#""state":"active""#));

        let restore_fail = mem_sec.set_calls.load(Ordering::SeqCst) + 2;
        mem_sec.fail_set_at.lock().push(restore_fail);
        assert_eq!(dead_auth.access_token(30).await, Err(KytrixError::Authentication));
        assert_eq!(dead_auth.session_state(), AuthSessionState::RefreshOutcomeUnknown);

        let closed_hub = plaintext_transport();
        let _ = complete_browser_login(&auth).await.unwrap();
        let raw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let raw_addr = raw_listener.local_addr().unwrap();
        test_handle().spawn(async move {
            for _ in 0..2 {
                if let Ok((mut s, _)) = raw_listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50000\r\n\r\nshort")
                        .await;
                }
            }
        });
        let raw_ep = KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{raw_addr}")).unwrap(),
            api_origin: Url::parse(&format!("http://{raw_addr}/")).unwrap(),
            ws_url: Url::parse(&format!("ws://{raw_addr}/ws")).unwrap(),
        };
        let raw_sec = Arc::new(InMemorySecretStore::new());
        raw_sec
            .set(
                &SecretKey::KytrixOAuth,
                Zeroizing::new(format!(
                    r#"{{"state":"active","user_id":"11111111-2222-3333-4444-555555555555","refresh_token":"rt1","private_key":"{}"}}"#,
                    key.export_scalar_b64().as_str()
                )),
            )
            .await
            .unwrap();
        let raw_auth = AuthClient::new(
            raw_ep,
            Arc::clone(&closed_hub),
            raw_sec as Arc<dyn SecretStore>,
            test_handle(),
        );
        assert_eq!(raw_auth.restore_session().await, Err(KytrixError::Authentication));
        assert_eq!(raw_auth.session_state(), AuthSessionState::RefreshOutcomeUnknown);

        assert!(
            AuthClient::new(
                server.endpoints(),
                plaintext_transport(),
                Arc::new(InMemorySecretStore::new()) as Arc<dyn SecretStore>,
                test_handle(),
            )
            .with_bind_addr("invalid-host-addr:0")
            .start_browser_login()
            .await
            .is_err()
        );

        let dead_login_auth = AuthClient::new(
            dead_ep.clone(),
            plaintext_transport(),
            Arc::new(InMemorySecretStore::new()) as Arc<dyn SecretStore>,
            test_handle(),
        );
        assert!(matches!(
            complete_browser_login(&dead_login_auth).await,
            Err(KytrixError::Network { .. })
        ));

        let trunc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let trunc_addr = trunc_listener.local_addr().unwrap();
        test_handle().spawn(async move {
            for _ in 0..2 {
                if let Ok((mut s, _)) = trunc_listener.accept().await {
                    let mut buf = [0u8; 2048];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50000\r\n\r\nhi")
                        .await;
                }
            }
        });
        let trunc_ep = KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{trunc_addr}")).unwrap(),
            api_origin: Url::parse(&format!("http://{trunc_addr}/")).unwrap(),
            ws_url: Url::parse(&format!("ws://{trunc_addr}/ws")).unwrap(),
        };
        let trunc_login_auth = AuthClient::new(
            trunc_ep.clone(),
            plaintext_transport(),
            Arc::new(InMemorySecretStore::new()) as Arc<dyn SecretStore>,
            test_handle(),
        );
        assert!(matches!(
            complete_browser_login(&trunc_login_auth).await,
            Err(KytrixError::Network { .. })
        ));

        let dead_handoff_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_handoff_addr = dead_handoff_listener.local_addr().unwrap();
        let valid_tok_body = r#"{"access_token":"tok_h","token_type":"DPoP","expires_in":600,"refresh_token":"rt_h","scope":"realtime","kytrix_user_id":"11111111-2222-3333-4444-555555555555","kytrix_display_name":"Tester","kytrix_plan_code":"free","kytrix_identities":[]}"#;
        let dead_handoff_task = test_handle().spawn(async move {
            if let Ok((mut s, _)) = dead_handoff_listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    valid_tok_body.len(),
                    valid_tok_body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        let dead_handoff_ep = KytrixEndpoints {
            account_origin: server.endpoints().account_origin,
            api_origin: Url::parse(&format!("http://{dead_handoff_addr}/")).unwrap(),
            ws_url: server.endpoints().ws_url,
        };
        let dead_handoff_auth = AuthClient::new(
            dead_handoff_ep,
            plaintext_transport(),
            Arc::new(InMemorySecretStore::new()) as Arc<dyn SecretStore>,
            test_handle(),
        );
        let _ = complete_browser_login(&dead_handoff_auth).await.unwrap();
        let _ = dead_handoff_task.await;
        assert!(matches!(
            dead_handoff_auth.dashboard_handoff_url().await,
            Err(KytrixError::Network { .. })
        ));

        let trunc_handoff_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let trunc_handoff_addr = trunc_handoff_listener.local_addr().unwrap();
        test_handle().spawn(async move {
            if let Ok((mut s, _)) = trunc_handoff_listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    valid_tok_body.len(),
                    valid_tok_body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
            if let Ok((mut s, _)) = trunc_handoff_listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50000\r\n\r\nhi")
                    .await;
            }
        });
        let trunc_handoff_ep = KytrixEndpoints {
            account_origin: server.endpoints().account_origin,
            api_origin: Url::parse(&format!("http://{trunc_handoff_addr}/")).unwrap(),
            ws_url: server.endpoints().ws_url,
        };
        let trunc_handoff_auth = AuthClient::new(
            trunc_handoff_ep,
            plaintext_transport(),
            Arc::new(InMemorySecretStore::new()) as Arc<dyn SecretStore>,
            test_handle(),
        );
        let _ = complete_browser_login(&trunc_handoff_auth).await.unwrap();
        assert!(matches!(
            trunc_handoff_auth.dashboard_handoff_url().await,
            Err(KytrixError::Network { .. })
        ));

        let abort_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let abort_addr = abort_listener.local_addr().unwrap();
        test_handle().spawn(async move {
            if let Ok((mut s, _)) = abort_listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
            }
        });
        let abort_ep = KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{abort_addr}")).unwrap(),
            api_origin: Url::parse(&format!("http://{abort_addr}/")).unwrap(),
            ws_url: Url::parse(&format!("ws://{abort_addr}/ws")).unwrap(),
        };
        let abort_sec = Arc::new(InMemorySecretStore::new());
        abort_sec
            .set(
                &SecretKey::KytrixOAuth,
                Zeroizing::new(format!(
                    r#"{{"state":"active","user_id":"11111111-2222-3333-4444-555555555555","refresh_token":"rt1","private_key":"{}"}}"#,
                    key.export_scalar_b64().as_str()
                )),
            )
            .await
            .unwrap();
        let abort_auth = AuthClient::new(
            abort_ep,
            closed_hub,
            abort_sec as Arc<dyn SecretStore>,
            test_handle(),
        );
        assert_eq!(abort_auth.restore_session().await, Err(KytrixError::Authentication));
        assert_eq!(
            abort_auth.session_state(),
            AuthSessionState::RefreshOutcomeUnknown
        );
    });
}

#[test]
fn dpop_and_callback_parser_boundary_inputs() {
    let curve_overflow = URL_SAFE_NO_PAD.encode([0xFFu8; 32]);
    assert_eq!(
        DpopKey::from_scalar_b64(&curve_overflow),
        Err(KytrixError::Authentication)
    );

    let key = DpopKey::generate();
    let non_canonical_b64 = format!("{}B", "A".repeat(42));
    assert!(!is_canonical_b64url_32(&non_canonical_b64));
    assert_eq!(
        DpopKey::from_scalar_b64(&non_canonical_b64),
        Err(KytrixError::Authentication)
    );

    for ts in [0i64, i64::MIN, i64::MAX] {
        let proof = key.sign_proof("GET", "https://api.kytrix.xyz/ws", Some(""), None, ts);
        let parts: Vec<&str> = proof.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["iat"], ts);
        let expected_empty_ath = URL_SAFE_NO_PAD.encode(Sha256::digest(b""));
        assert_eq!(claims["ath"], expected_empty_ath);
    }

    let state = random_b64url_32();
    let code = random_b64url_32();
    let host = "127.0.0.1:45678";
    let padded_code = format!("{}=", &code[..42]);
    for req in [
        format!(
            "GET /oauth/callback?code={non_canonical_b64}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!(
            "GET /oauth/callback?code={padded_code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!("GET /oauth/callback? HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET /oauth/callback/?code={code}&state={state} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
    ] {
        assert!(parse_callback_request(req.as_bytes(), host, &state).is_none());
    }
}
