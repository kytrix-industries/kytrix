use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use config::secret::{InMemorySecretStore, SecretStore};
use data_core::{
    address::SolanaAddress,
    download::BoxFuture,
    stream::{StreamCloseReason, StreamEvent, StreamState},
    ws_metrics::{WsConnectionState, WsMetricKind},
};
use http::StatusCode;
use kytrix_model::{
    domains::{ShippingArea, WalletChain, XStreamEvent},
    error::{KytrixError, MutationOutcome},
    ports::{KytrixAuthService, KytrixDataSource},
    session::PlanCode,
};
use kytrix_proto as proto;
use proptest::prelude::*;
use prost::Message as _;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    runtime::{Handle, Runtime},
    sync::{Notify, mpsc},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::{
        ProxyEndpoint, ProxyRule, ProxyTable, ResolvedProxy, ResolvedRoute, RouteKey,
        SystemProxyProvider,
    },
    ws::WsMessage,
};
use url::Url;

use crate::{
    auth::{dpop::random_b64url_32, service::AuthClient},
    endpoints::ROUTE_KEY_KYTRIX,
    fake_server_tests::{FakeHttpReply, FakeKytrixServer, WsAction, default_ws_action},
    ws::{
        client::KytrixClient,
        protocol::{DEFAULT_PING_INTERVAL, DEFAULT_PONG_TIMEOUT, KytrixClientConfig},
        session::{WsSocket, compute_reconnect_delay},
    },
};

fn test_rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build ws test runtime")
    })
}

fn test_handle() -> Handle {
    test_rt().handle().clone()
}

fn plaintext_transport() -> Arc<TransportHub> {
    Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixWsTest/0.1"),
    }))
}

async fn sign_in(auth: &AuthClient) {
    let (started, completion) = auth.start_browser_login().await.expect("start login");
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
    let port = Url::parse(&redirect_uri).unwrap().port().unwrap();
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
    let mut buf = Vec::new();
    let _ = conn.read_to_end(&mut buf).await;
    let _ = completion.await.expect("complete login");
}

async fn next_item<T>(stream: &mut data_core::stream::DataStream<T>) -> T {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.recv())
            .await
            .expect("stream recv timeout")
        {
            Some(StreamEvent::Item(item)) => return item,
            Some(StreamEvent::Status(_) | StreamEvent::GapDetected) => continue,
            None => panic!("stream closed before item"),
        }
    }
}

async fn wait_for_close_reason<T>(
    stream: &mut data_core::stream::DataStream<T>,
) -> StreamCloseReason {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.recv())
            .await
            .expect("close wait timeout")
        {
            Some(StreamEvent::Status(StreamState::Closed(reason))) => return reason,
            Some(_) => continue,
            None => panic!("stream ended without closed status"),
        }
    }
}

#[test]
fn ping_interval_and_reconnect_backoff_helpers() {
    let cfg = KytrixClientConfig::default();
    assert_eq!(cfg.ping_interval, DEFAULT_PING_INTERVAL);
    assert_eq!(cfg.pong_timeout, DEFAULT_PONG_TIMEOUT);
    assert_eq!(DEFAULT_PING_INTERVAL, Duration::from_secs(15));
    assert_eq!(DEFAULT_PONG_TIMEOUT, Duration::from_secs(10));

    assert_eq!(compute_reconnect_delay(&cfg, 1), Duration::from_millis(250));
    assert_eq!(compute_reconnect_delay(&cfg, 2), Duration::from_millis(500));
    assert_eq!(
        compute_reconnect_delay(&cfg, 3),
        Duration::from_millis(1000)
    );
    assert_eq!(compute_reconnect_delay(&cfg, 10), Duration::from_secs(8));
}

proptest! {
    #[test]
    fn prop_reconnect_delay_monotonic_and_bounded(
        base_ms in 1u64..1_000u64,
        max_ms in 1_000u64..60_000u64,
        attempt in 1u32..32u32,
    ) {
        let cfg = KytrixClientConfig {
            reconnect_base: Duration::from_millis(base_ms),
            reconnect_max: Duration::from_millis(max_ms),
            ..KytrixClientConfig::default()
        };
        let d1 = compute_reconnect_delay(&cfg, attempt);
        let d2 = compute_reconnect_delay(&cfg, attempt + 1);
        prop_assert!(d1 >= Duration::from_millis(base_ms));
        prop_assert!(d1 <= Duration::from_millis(max_ms));
        prop_assert!(d2 >= d1);
        prop_assert!(d2 <= Duration::from_millis(max_ms));
    }
}

#[test]
fn ws_client_all_domains_rpcs_subscriptions_and_idle_grace() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        server.state().lock().ws_send_session_state_on_connect = Some(proto::SessionState {
            entitlement_revision: 1,
            entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Pro as i32,
            entitlement_values: Default::default(),
            entitlement_features: Vec::new(),
            next_change_at: None,
        });

        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let default_client = KytrixClient::new(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
        );
        default_client.shutdown();

        let cfg = KytrixClientConfig {
            idle_grace: Duration::from_millis(120),
            operation_timeout: Duration::from_secs(2),
            ping_interval: Duration::from_secs(60),
            pong_timeout: Duration::from_secs(2),
            reconnect_base: Duration::from_millis(30),
            reconnect_max: Duration::from_millis(120),
            auth_retry_delay: Duration::from_millis(40),
            auth_grace_period: Duration::from_millis(200),
            max_pending_rpcs: 8,
            stream_capacity: 16,
        };
        let client = KytrixClient::with_config(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            cfg,
        );
        assert_eq!(client.account_portal_url(), server.http_base_url().as_str());
        let mut ent_rx = client.subscribe_entitlements();
        let ws_metrics_rx = client.subscribe_ws_metrics();

        let etf = client.fetch_cryptocurrency_etf().await.expect("etf");
        assert!(etf.btc.contains_key("2026-01-01"));
        assert_eq!(server.ws_connection_count(), 1);
        assert_eq!(
            ws_metrics_rx.borrow().as_ref().map(|m| m.state),
            Some(WsConnectionState::Connected)
        );

        ent_rx.changed().await.unwrap();
        assert_eq!(ent_rx.borrow().as_ref().unwrap().plan, PlanCode::Pro);

        let indices = client.fetch_financial_indices().await.expect("indices");
        assert_eq!(indices.indices.len(), 1);
        let cal = client.fetch_financial_calendar().await.expect("calendar");
        assert_eq!(cal.events.len(), 1);
        let fng = client.fetch_fear_and_greed().await.expect("fng");
        assert_eq!(fng.current, 65);
        let pizza = client.fetch_pentagon_pizza().await.expect("pizza");
        assert_eq!(pizza.defcon_level, 3);

        let eth_sels = client
            .wallet_selections(WalletChain::Ethereum)
            .await
            .expect("eth sels");
        assert_eq!(eth_sels.selections.len(), 1);
        let sol_sels = client
            .wallet_selections(WalletChain::Solana)
            .await
            .expect("sol sels");
        assert_eq!(sol_sels.selections.len(), 1);

        assert!(matches!(
            client
                .add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("bad"))
                .await,
            MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            client
                .remove_wallet_selection(WalletChain::Solana, SmolStr::new_static("bad"))
                .await,
            MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
        ));
        let eth_addr = SmolStr::new_static("0x0123456789ABCDEF0123456789abcdef01234567");
        assert!(matches!(
            client
                .add_wallet_selection(WalletChain::Ethereum, eth_addr.clone())
                .await,
            MutationOutcome::Confirmed(_)
        ));
        assert_eq!(
            client
                .remove_wallet_selection(WalletChain::Ethereum, eth_addr)
                .await,
            MutationOutcome::Confirmed(())
        );
        let sol_addr = SolanaAddress::from_bytes([7u8; 32]).to_base58();
        assert!(matches!(
            client
                .add_wallet_selection(WalletChain::Solana, sol_addr.clone())
                .await,
            MutationOutcome::Confirmed(_)
        ));
        assert_eq!(
            client
                .remove_wallet_selection(WalletChain::Solana, sol_addr.clone())
                .await,
            MutationOutcome::Confirmed(())
        );

        assert!(matches!(
            client.search_x_users(SmolStr::new_static("  ")).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert_eq!(
            client
                .search_x_users(SmolStr::new_static("alice"))
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(client.x_selections().await.unwrap().selections.len(), 1);
        assert!(matches!(
            client
                .add_x_selection(SmolStr::new_static("bad-name"))
                .await,
            MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            client.add_x_selection(SmolStr::new_static("alice")).await,
            MutationOutcome::Confirmed(_)
        ));
        assert!(matches!(
            client.remove_x_selection(SmolStr::new_static("abc")).await,
            MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
        ));
        assert_eq!(
            client.remove_x_selection(SmolStr::new_static("1001")).await,
            MutationOutcome::Confirmed(())
        );
        assert_eq!(client.fetch_x_posts().await.unwrap().posts.len(), 1);

        assert_eq!(server.ws_connection_count(), 1);

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(ws_metrics_rx.borrow().is_none());
        let _ = client
            .fetch_pentagon_pizza()
            .await
            .expect("reconnect after idle");
        assert_eq!(server.ws_connection_count(), 2);

        assert!(matches!(
            client.subscribe_financial_indices(Vec::new()).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            client
                .subscribe_financial_indices(vec![SmolStr::new_static("bad code")])
                .await,
            Err(KytrixError::InvalidArgument { .. })
        ));

        let mut news_stream = client.subscribe_news().await.expect("sub news");
        let mut fi_stream = client
            .subscribe_financial_indices(vec![
                SmolStr::new_static("SPX"),
                SmolStr::new_static("SPX"),
            ])
            .await
            .expect("sub fi");
        let mut ship_stream = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .expect("sub ship");
        let mut eth_stream = client
            .subscribe_wallet_transfers(WalletChain::Ethereum)
            .await
            .expect("sub eth");
        let mut sol_stream = client
            .subscribe_wallet_transfers(WalletChain::Solana)
            .await
            .expect("sub sol");
        let mut x_stream = client.subscribe_x().await.expect("sub x");

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::News(proto::types::v1::News {
                    kind: proto::types::v1::NewsKind::Crypto as i32,
                    title: Some("T".to_owned()),
                    content: "Breaking".to_owned(),
                    timestamp: 1000,
                })),
            })),
        });
        assert_eq!(
            next_item(&mut news_stream).await.content.as_str(),
            "Breaking"
        );

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::FinancialIndex(
                    proto::types::v1::FinancialIndex {
                        code: "SPX".to_owned(),
                        last_price: 550_000,
                        open_price: 540_000,
                        high_price: 555_000,
                        low_price: 539_000,
                        close_price: 545_000,
                        is_trading: true,
                        timestamp: 2000,
                    },
                )),
            })),
        });
        assert_eq!(next_item(&mut fi_stream).await.last_cents, 550_000);

        let mut fi_late = client
            .subscribe_financial_indices(vec![SmolStr::new_static("SPX")])
            .await
            .expect("late sub fi");
        assert_eq!(next_item(&mut fi_late).await.last_cents, 550_000);
        drop(fi_late);

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::GlobalShippingChokepointEvent(
                    proto::types::v1::GlobalShippingChokepointEvent {
                        area: 1,
                        epoch: 1,
                        sequence: 1,
                        base: 0,
                        keyframe: true,
                        ships: vec![proto::types::v1::GlobalShippingChokepointShip {
                            mmsi: 200,
                            name: "B".to_owned(),
                            ..Default::default()
                        }],
                        positions: vec![proto::types::v1::GlobalShippingChokepointPosition {
                            mmsi: 200,
                            latitude: 26_000_000,
                            longitude: 56_000_000,
                            ..Default::default()
                        }],
                        removed: Vec::new(),
                        timestamp: 3000,
                    },
                )),
            })),
        });
        assert_eq!(next_item(&mut ship_stream).await.sequence, 1);

        let mut ship_late = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .expect("late sub ship");
        let synth = next_item(&mut ship_late).await;
        assert!(synth.keyframe);
        assert_eq!(synth.ships[0].mmsi, 200);

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::GlobalShippingChokepointEvent(
                    proto::types::v1::GlobalShippingChokepointEvent {
                        area: 1,
                        epoch: 1,
                        sequence: 5,
                        base: 4,
                        keyframe: false,
                        ships: Vec::new(),
                        positions: Vec::new(),
                        removed: Vec::new(),
                        timestamp: 4000,
                    },
                )),
            })),
        });
        assert_eq!(
            wait_for_close_reason(&mut ship_stream).await,
            StreamCloseReason::ResyncFailed
        );
        assert_eq!(
            wait_for_close_reason(&mut ship_late).await,
            StreamCloseReason::ResyncFailed
        );

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::EthereumWalletEvent(
                    proto::types::v1::EthereumWalletEvent {
                        event_id: "e1".to_owned(),
                        from_address: "0x0123456789abcdef0123456789abcdef01234567".to_owned(),
                        to_address: "0xabcdef0123456789abcdef0123456789abcdef01".to_owned(),
                        amount: "1.5".to_owned(),
                        token_symbol: "ETH".to_owned(),
                        timestamp: 1_700_000_000,
                    },
                )),
            })),
        });
        assert_eq!(next_item(&mut eth_stream).await.event_id.as_str(), "e1");

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::SolanaWalletEvent(
                    proto::types::v1::SolanaWalletEvent {
                        event_id: "s1".to_owned(),
                        from_address: sol_addr.to_string(),
                        to_address: sol_addr.to_string(),
                        amount: "100".to_owned(),
                        token_symbol: "SOL".to_owned(),
                        timestamp: 1_700_000_000,
                    },
                )),
            })),
        });
        assert_eq!(next_item(&mut sol_stream).await.event_id.as_str(), "s1");

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::XPost(proto::types::v1::XPost {
                    post_id: "55".to_owned(),
                    timestamp: 1_700_000_000,
                    text_segments: Vec::new(),
                    reference: None,
                    x_user_id: "1001".to_owned(),
                    media: Vec::new(),
                })),
            })),
        });
        assert!(matches!(
            next_item(&mut x_stream).await,
            XStreamEvent::Post(_)
        ));

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::XUserProfile(
                    proto::types::v1::XUserProfile {
                        x_user_id: "1001".to_owned(),
                        username: "alice".to_owned(),
                        ..Default::default()
                    },
                )),
            })),
        });
        assert!(matches!(
            next_item(&mut x_stream).await,
            XStreamEvent::Profile(_)
        ));

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Response(proto::Response {
                id: 99_999,
                response: Some(proto::response::Response::ReauthenticateResponse(
                    proto::ReauthenticateResponse {},
                )),
            })),
        });

        drop(news_stream);
        drop(fi_stream);
        drop(eth_stream);
        drop(sol_stream);
        drop(x_stream);
        tokio::time::sleep(Duration::from_millis(50)).await;
        client.shutdown();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(ws_metrics_rx.borrow().is_none());
        assert_eq!(
            client.fetch_pentagon_pizza().await,
            Err(KytrixError::Closed)
        );
        assert_eq!(
            client.remove_x_selection(SmolStr::new_static("1001")).await,
            MutationOutcome::Rejected(KytrixError::Closed)
        );
        assert!(matches!(
            client.subscribe_news().await,
            Err(KytrixError::Closed)
        ));
        assert!(matches!(
            client
                .subscribe_financial_indices(vec![SmolStr::new_static("SPX")])
                .await,
            Err(KytrixError::Closed)
        ));
        assert!(matches!(
            client
                .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
                .await,
            Err(KytrixError::Closed)
        ));
        assert!(matches!(
            client
                .subscribe_wallet_transfers(WalletChain::Ethereum)
                .await,
            Err(KytrixError::Closed)
        ));
    });
}

#[test]
fn ws_client_heartbeat_reconnect_auth_challenge_and_invalidations() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let clock_val = Arc::new(AtomicI64::new(1_700_000_000));
        let clock = {
            let c = Arc::clone(&clock_val);
            Arc::new(move || c.load(Ordering::SeqCst))
        };
        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(
            AuthClient::new(
                server.endpoints(),
                Arc::clone(&transport),
                secrets,
                test_handle(),
            )
            .with_clock(clock.clone()),
        );
        sign_in(&auth).await;

        let cfg = KytrixClientConfig {
            idle_grace: Duration::from_secs(30),
            operation_timeout: Duration::from_millis(120),
            ping_interval: Duration::from_millis(40),
            pong_timeout: Duration::from_millis(80),
            reconnect_base: Duration::from_millis(30),
            reconnect_max: Duration::from_millis(90),
            auth_retry_delay: Duration::from_millis(40),
            auth_grace_period: Duration::from_millis(120),
            max_pending_rpcs: 1,
            stream_capacity: 8,
        };
        let client = KytrixClient::with_config_and_clock(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            cfg,
            clock.clone(),
        );
        let ws_metrics_rx = client.subscribe_ws_metrics();

        let mut news = client.subscribe_news().await.expect("sub news");
        server.push_ping(Bytes::from_static(b"srvping"));
        tokio::time::sleep(Duration::from_millis(90)).await;

        server.set_ws_auto_echo_pong(false);
        server.state().lock().ws_reject_connect_count = 1;
        let mut saw_reconnecting = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(StreamEvent::Status(StreamState::Reconnecting { .. }))) =
                tokio::time::timeout(Duration::from_millis(500), news.recv()).await
            {
                saw_reconnecting = true;
                break;
            }
        }
        assert!(saw_reconnecting);
        assert_eq!(
            ws_metrics_rx.borrow().as_ref().map(|m| m.state),
            Some(WsConnectionState::Reconnecting)
        );

        server.set_ws_auto_echo_pong(true);
        let mut saw_live = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(StreamEvent::Status(StreamState::Live))) =
                tokio::time::timeout(Duration::from_millis(500), news.recv()).await
            {
                saw_live = true;
                break;
            }
        }
        assert!(saw_live);

        server.push_text("unexpected-text-frame");
        let mut saw_reconnect_after_text = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(StreamEvent::Status(StreamState::Live))) =
                tokio::time::timeout(Duration::from_millis(500), news.recv()).await
            {
                saw_reconnect_after_text = true;
                break;
            }
        }
        assert!(saw_reconnect_after_text);

        server.push_raw_binary(Bytes::from_static(&[0xff, 0xff, 0xff]));
        let mut saw_reconnect_after_bad_proto = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(StreamEvent::Status(StreamState::Live))) =
                tokio::time::timeout(Duration::from_millis(500), news.recv()).await
            {
                saw_reconnect_after_bad_proto = true;
                break;
            }
        }
        assert!(saw_reconnect_after_bad_proto);

        let reauth_attempts = Arc::new(AtomicUsize::new(0));
        {
            let attempts = Arc::clone(&reauth_attempts);
            server.state().lock().ws_handler = Some(Arc::new(move |req| {
                if matches!(
                    req.request,
                    Some(proto::request::Request::ReauthenticateRequest(_))
                ) {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        return WsAction::Reply(proto::response::Response::Error(
                            proto::ErrorResponse {
                                code: proto::ErrorCode::AuthenticationUnavailable as i32,
                            },
                        ));
                    }
                }
                default_ws_action(req)
            }));
        }
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-retry-ok".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 2,
                },
            )),
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while reauth_attempts.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(reauth_attempts.load(Ordering::SeqCst) >= 2);
        server.state().lock().ws_handler = None;

        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::GetPentagonPizzaIndexRequest(_))
            ) {
                WsAction::Ignore
            } else {
                default_ws_action(req)
            }
        }));
        let c1 = client.clone();
        let c2 = client.clone();
        let t1 = test_handle().spawn(async move { c1.fetch_pentagon_pizza().await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            c2.fetch_pentagon_pizza().await,
            Err(KytrixError::RateLimited)
        );
        assert!(matches!(
            c2.subscribe_x().await,
            Err(KytrixError::RateLimited)
        ));
        assert_eq!(t1.await.unwrap(), Err(KytrixError::Timeout));
        server.state().lock().ws_handler = None;

        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::SetSubscriptionsRequest(_))
            ) {
                WsAction::Reply(proto::response::Response::SetSubscriptionsResponse(
                    proto::SetSubscriptionsResponse { topics: Vec::new() },
                ))
            } else {
                default_ws_action(req)
            }
        }));
        assert!(matches!(
            client.subscribe_x().await,
            Err(KytrixError::Protocol { .. })
        ));
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::SetSubscriptionsRequest(_))
            ) {
                WsAction::Reply(proto::response::Response::Error(proto::ErrorResponse {
                    code: proto::ErrorCode::EntitlementRequired as i32,
                }))
            } else {
                default_ws_action(req)
            }
        }));
        assert_eq!(
            client.subscribe_x().await.err(),
            Some(KytrixError::EntitlementRequired)
        );
        server.state().lock().ws_handler = None;

        transport
            .router()
            .update_table(ProxyTable::default().with_override(
                ROUTE_KEY_KYTRIX,
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 9999,
                    auth: None,
                }),
            ));
        assert_eq!(
            wait_for_close_reason(&mut news).await,
            StreamCloseReason::RouteChanged
        );
        transport.router().update_table(ProxyTable::default());

        let mut news2 = client.subscribe_news().await.expect("resub news2");
        server.state().lock().default_user_id =
            SmolStr::new_static("22222222-2222-3333-4444-555555555555");
        sign_in(&auth).await;
        assert_eq!(
            wait_for_close_reason(&mut news2).await,
            StreamCloseReason::Authentication
        );

        let mut news3 = client.subscribe_news().await.expect("resub news3");
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::ReauthenticateRequest(_))
            ) {
                WsAction::Ignore
            } else {
                default_ws_action(req)
            }
        }));
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-will-expire".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 1,
                },
            )),
        });
        assert_eq!(
            wait_for_close_reason(&mut news3).await,
            StreamCloseReason::Authentication
        );
        server.state().lock().ws_handler = None;

        let mut news4 = client.subscribe_news().await.expect("resub news4");
        clock_val.fetch_add(1000, Ordering::SeqCst);
        server
            .state()
            .lock()
            .token_responses
            .push_back(FakeHttpReply::status_body(
                StatusCode::TOO_MANY_REQUESTS,
                Bytes::new(),
            ));
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-token-retry".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 2,
                },
            )),
        });
        tokio::time::sleep(Duration::from_millis(120)).await;

        auth.sign_out().await.unwrap();
        assert_eq!(
            wait_for_close_reason(&mut news4).await,
            StreamCloseReason::Authentication
        );
        assert_eq!(
            client.fetch_pentagon_pizza().await,
            Err(KytrixError::NotSignedIn)
        );
        assert!(matches!(
            client.subscribe_news().await,
            Err(KytrixError::NotSignedIn)
        ));

        sign_in(&auth).await;
        let mut news5 = client.subscribe_news().await.expect("sub news5");
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::SetSubscriptionsRequest(_))
            ) {
                WsAction::Reply(proto::response::Response::Error(proto::ErrorResponse {
                    code: proto::ErrorCode::EntitlementRequired as i32,
                }))
            } else {
                default_ws_action(req)
            }
        }));
        server.close_ws_connections();
        assert_eq!(
            wait_for_close_reason(&mut news5).await,
            StreamCloseReason::EntitlementRequired
        );
        server.state().lock().ws_handler = None;

        let mut news6 = client.subscribe_news().await.expect("sub news6");
        let _ = tokio::time::timeout(Duration::from_millis(200), news6.recv()).await;
        let conns_before = server.ws_connection_count();
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::SetSubscriptionsRequest(_))
            ) {
                WsAction::Reply(proto::response::Response::Error(proto::ErrorResponse {
                    code: proto::ErrorCode::Protocol as i32,
                }))
            } else {
                default_ws_action(req)
            }
        }));
        server.close_ws_connections();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while server.ws_connection_count() < conns_before + 2
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(server.ws_connection_count() >= conns_before + 2);
        server.state().lock().ws_handler = None;

        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::SetSubscriptionsRequest(_))
            ) {
                WsAction::Ignore
            } else {
                default_ws_action(req)
            }
        }));
        tokio::time::sleep(Duration::from_millis(200)).await;
        server.state().lock().ws_handler = None;

        client.shutdown();
        assert_eq!(
            wait_for_close_reason(&mut news6).await,
            StreamCloseReason::ServiceClosed
        );
        assert!(ws_metrics_rx.borrow().is_none());
    });
}

struct FailingSystemProxy;

impl SystemProxyProvider for FailingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        Err(TransportError::SystemProxy {
            reason: SmolStr::new_static("boom"),
        })
    }

    fn fingerprint(&self) -> u64 {
        1
    }
}

#[test]
fn ws_client_edge_cases_all_streams_reauth_and_proxy_errors() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let clock_val = Arc::new(AtomicI64::new(1_700_000_000));
        let clock = {
            let c = Arc::clone(&clock_val);
            Arc::new(move || c.load(Ordering::SeqCst))
        };
        let transport = Arc::new(TransportHub::with_system_proxy(
            TransportPolicy {
                allow_plaintext: true,
                extra_root_certificates: Vec::new(),
                user_agent: SmolStr::new_static("KytrixEdgeTest/0.1"),
            },
            ProxyTable::default(),
            Arc::new(FailingSystemProxy),
        ));
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(
            AuthClient::new(
                server.endpoints(),
                Arc::clone(&transport),
                secrets,
                test_handle(),
            )
            .with_clock(clock.clone()),
        );
        sign_in(&auth).await;

        let cfg = KytrixClientConfig {
            idle_grace: Duration::from_secs(30),
            operation_timeout: Duration::from_millis(120),
            ping_interval: Duration::from_secs(30),
            pong_timeout: Duration::from_secs(2),
            reconnect_base: Duration::from_millis(40),
            reconnect_max: Duration::from_millis(80),
            auth_retry_delay: Duration::from_millis(20),
            auth_grace_period: Duration::from_millis(30),
            max_pending_rpcs: 8,
            stream_capacity: 8,
        };

        let drop_client = KytrixClient::with_config_and_clock(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            cfg.clone(),
            clock.clone(),
        );
        let _ = drop_client.fetch_pentagon_pizza().await.unwrap();
        drop(drop_client);
        tokio::time::sleep(Duration::from_millis(40)).await;

        let client = KytrixClient::with_config_and_clock(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            cfg,
            clock.clone(),
        );

        transport.router().update_table(
            ProxyTable::default()
                .with_override(RouteKey::new_static("service:other"), ProxyRule::Direct),
        );
        tokio::time::sleep(Duration::from_millis(20)).await;

        let _ = client.fetch_pentagon_pizza().await.unwrap();
        server.close_ws_connections();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut s_news = client.subscribe_news().await.unwrap();
        let mut s_fi = client
            .subscribe_financial_indices(vec![SmolStr::new_static("SPX")])
            .await
            .unwrap();
        let mut s_ship = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .unwrap();
        let mut s_eth = client
            .subscribe_wallet_transfers(WalletChain::Ethereum)
            .await
            .unwrap();
        let mut s_sol = client
            .subscribe_wallet_transfers(WalletChain::Solana)
            .await
            .unwrap();
        let mut s_x = client.subscribe_x().await.unwrap();

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::FinancialIndex(
                    proto::types::v1::FinancialIndex {
                        code: "NDX".to_owned(),
                        last_price: 100,
                        open_price: 100,
                        high_price: 100,
                        low_price: 100,
                        close_price: 100,
                        is_trading: true,
                        timestamp: 1000,
                    },
                )),
            })),
        });
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::GlobalShippingChokepointEvent(
                    proto::types::v1::GlobalShippingChokepointEvent {
                        area: 1,
                        epoch: 1,
                        sequence: 1,
                        base: 0,
                        keyframe: true,
                        ships: Vec::new(),
                        positions: Vec::new(),
                        removed: Vec::new(),
                        timestamp: 1000,
                    },
                )),
            })),
        });
        let _ = next_item(&mut s_ship).await;
        server.push_pong(Bytes::from_static(b"unsolicited"));
        tokio::time::sleep(Duration::from_millis(30)).await;

        drop(s_ship);
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut s_ship = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_millis(100), s_news.recv()).await;
        let _ = tokio::time::timeout(Duration::from_millis(100), s_ship.recv()).await;

        transport
            .router()
            .update_table(ProxyTable::default().with_override(
                RouteKey::new_static("service:other"),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1234,
                    auth: None,
                }),
            ));
        tokio::time::sleep(Duration::from_millis(30)).await;

        server.close_ws_connections();
        let mut saw_recon_ship = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(StreamEvent::Status(StreamState::Reconnecting { .. }))) =
                tokio::time::timeout(Duration::from_millis(400), s_ship.recv()).await
            {
                saw_recon_ship = true;
                break;
            }
        }
        assert!(saw_recon_ship);
        let mut saw_live_all = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(StreamEvent::Status(StreamState::Live))) =
                tokio::time::timeout(Duration::from_millis(400), s_ship.recv()).await
            {
                saw_live_all = true;
                break;
            }
        }
        assert!(saw_live_all);

        transport
            .router()
            .update_table(ProxyTable::default().with_override(ROUTE_KEY_KYTRIX, ProxyRule::System));
        assert_eq!(
            wait_for_close_reason(&mut s_news).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(
            wait_for_close_reason(&mut s_fi).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(
            wait_for_close_reason(&mut s_ship).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(
            wait_for_close_reason(&mut s_eth).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(
            wait_for_close_reason(&mut s_sol).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(
            wait_for_close_reason(&mut s_x).await,
            StreamCloseReason::RouteChanged
        );
        transport.router().update_table(ProxyTable::default());

        let s1 = client.subscribe_news().await.unwrap();
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(
                    proto::request::Request::GetPentagonPizzaIndexRequest(_)
                        | proto::request::Request::SetSubscriptionsRequest(_)
                )
            ) {
                WsAction::Ignore
            } else {
                default_ws_action(req)
            }
        }));
        let c_rpc = client.clone();
        let c_sub = client.clone();
        let f_rpc = test_handle().spawn(async move { c_rpc.fetch_pentagon_pizza().await });
        let f_sub = test_handle().spawn(async move { c_sub.subscribe_x().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        server.close_ws_connections();
        assert!(f_rpc.await.unwrap().is_err());
        assert!(f_sub.await.unwrap().is_err());

        server.state().lock().ws_handler = None;
        let s_sub_to = client.subscribe_news().await.unwrap();
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::SetSubscriptionsRequest(_))
            ) {
                WsAction::Ignore
            } else {
                default_ws_action(req)
            }
        }));
        assert!(matches!(
            client.subscribe_x().await,
            Err(KytrixError::Timeout)
        ));
        drop(s_sub_to);
        drop(s1);
        server.state().lock().ws_handler = None;
        tokio::time::sleep(Duration::from_millis(30)).await;

        let s_cancel_disc = client.subscribe_news().await.unwrap();
        server.state().lock().ws_reject_connect_count = 10;
        server.close_ws_connections();
        tokio::time::sleep(Duration::from_millis(40)).await;
        drop(s_cancel_disc);
        tokio::time::sleep(Duration::from_millis(60)).await;
        server.state().lock().ws_reject_connect_count = 0;

        let mut s_reauth_perm = client.subscribe_news().await.unwrap();
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::GlobalShippingChokepointEvent(
                    proto::types::v1::GlobalShippingChokepointEvent {
                        area: 1,
                        epoch: 1,
                        sequence: 1,
                        base: 0,
                        keyframe: true,
                        ships: Vec::new(),
                        positions: Vec::new(),
                        removed: Vec::new(),
                        timestamp: 1000,
                    },
                )),
            })),
        });
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::GlobalShippingChokepointEvent(
                    proto::types::v1::GlobalShippingChokepointEvent {
                        area: 1,
                        epoch: 2,
                        sequence: 9,
                        base: 8,
                        keyframe: false,
                        ships: Vec::new(),
                        positions: Vec::new(),
                        removed: Vec::new(),
                        timestamp: 2000,
                    },
                )),
            })),
        });
        tokio::time::sleep(Duration::from_millis(30)).await;

        clock_val.fetch_add(1000, Ordering::SeqCst);
        server
            .state()
            .lock()
            .token_responses
            .push_back(FakeHttpReply::status_body(
                StatusCode::UNAUTHORIZED,
                Bytes::new(),
            ));
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-401-fail".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 5,
                },
            )),
        });
        assert_eq!(
            wait_for_close_reason(&mut s_reauth_perm).await,
            StreamCloseReason::Authentication
        );

        let s_reauth_superseded = client.subscribe_news().await.unwrap();
        let req_id_slot = Arc::new(AtomicUsize::new(0));
        let req_id_slot_2 = Arc::new(AtomicUsize::new(0));
        {
            let slot = Arc::clone(&req_id_slot);
            let slot2 = Arc::clone(&req_id_slot_2);
            server.state().lock().ws_handler = Some(Arc::new(move |req| {
                if matches!(
                    req.request,
                    Some(proto::request::Request::ReauthenticateRequest(_))
                ) {
                    if slot
                        .compare_exchange(0, req.id as usize, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        return WsAction::Ignore;
                    }
                    if slot2
                        .compare_exchange(0, req.id as usize, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        return WsAction::Ignore;
                    }
                }
                default_ws_action(req)
            }));
        }
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-old".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 5,
                },
            )),
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while req_id_slot.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let old_id = req_id_slot.load(Ordering::SeqCst) as u32;
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-old-err".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 5,
                },
            )),
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while req_id_slot_2.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let old_id_2 = req_id_slot_2.load(Ordering::SeqCst) as u32;
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-new".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 5,
                },
            )),
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Response(proto::Response {
                id: old_id,
                response: Some(proto::response::Response::ReauthenticateResponse(
                    proto::ReauthenticateResponse {},
                )),
            })),
        });
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Response(proto::Response {
                id: old_id_2,
                response: Some(proto::response::Response::Error(proto::ErrorResponse {
                    code: proto::ErrorCode::AuthenticationUnavailable as i32,
                })),
            })),
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        server.state().lock().ws_handler = None;
        drop(s_reauth_superseded);
        tokio::time::sleep(Duration::from_millis(30)).await;

        let weak_drop_client = KytrixClient::with_config_and_clock(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                idle_grace: Duration::from_secs(30),
                operation_timeout: Duration::from_secs(2),
                ..KytrixClientConfig::default()
            },
            clock.clone(),
        );
        let weak_sub = weak_drop_client.subscribe_news().await.unwrap();
        clock_val.fetch_add(1000, Ordering::SeqCst);
        server
            .state()
            .lock()
            .token_responses
            .push_back(FakeHttpReply {
                status: StatusCode::TOO_MANY_REQUESTS,
                headers: Vec::new(),
                body: Bytes::new(),
                delay: Duration::from_millis(80),
            });
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-after-drop".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 5,
                },
            )),
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        drop(weak_drop_client);
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(weak_sub);
        tokio::time::sleep(Duration::from_millis(100)).await;

        let s_reauth_stale = client.subscribe_news().await.unwrap();
        clock_val.fetch_add(1000, Ordering::SeqCst);
        server
            .state()
            .lock()
            .token_responses
            .push_back(FakeHttpReply {
                status: StatusCode::TOO_MANY_REQUESTS,
                headers: Vec::new(),
                body: Bytes::new(),
                delay: Duration::from_millis(80),
            });
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-stale-1".to_owned(),
                    expires_at: clock_val.load(Ordering::SeqCst) + 5,
                },
            )),
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        server.close_ws_connections();
        tokio::time::sleep(Duration::from_millis(120)).await;
        drop(s_reauth_stale);

        let mut s_reauth_deadline = client.subscribe_news().await.unwrap();
        server.state().lock().ws_handler = Some(Arc::new(|req| {
            if matches!(
                req.request,
                Some(proto::request::Request::ReauthenticateRequest(_))
            ) {
                WsAction::Reply(proto::response::Response::Error(proto::ErrorResponse {
                    code: proto::ErrorCode::AuthenticationUnavailable as i32,
                }))
            } else {
                default_ws_action(req)
            }
        }));
        let now_s = clock_val.load(Ordering::SeqCst);
        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::AuthChallenge(
                proto::AuthChallenge {
                    nonce: "nonce-deadline-err".to_owned(),
                    expires_at: now_s + 1,
                },
            )),
        });
        assert_eq!(
            wait_for_close_reason(&mut s_reauth_deadline).await,
            StreamCloseReason::Authentication
        );
        server.state().lock().ws_handler = None;

        let mut s_recon_auth = client.subscribe_news().await.unwrap();
        clock_val.fetch_add(1000, Ordering::SeqCst);
        server
            .state()
            .lock()
            .token_responses
            .push_back(FakeHttpReply::status_body(
                StatusCode::BAD_REQUEST,
                Bytes::from_static(br#"{"error":"invalid_grant"}"#),
            ));
        server.close_ws_connections();
        assert_eq!(
            wait_for_close_reason(&mut s_recon_auth).await,
            StreamCloseReason::Authentication
        );

        let ws_metrics_rx = client.subscribe_ws_metrics();
        assert_eq!(
            client.fetch_pentagon_pizza().await,
            Err(KytrixError::Authentication)
        );
        sign_in(&auth).await;
        let pizza = client.fetch_pentagon_pizza().await.unwrap();
        assert_eq!(pizza.defcon_level, 3);
        assert_eq!(
            ws_metrics_rx.borrow().as_ref().map(|m| m.state),
            Some(WsConnectionState::Connected)
        );
        client.shutdown();
    });
}

#[derive(Clone, Copy)]
enum FaultMode {
    Write,
    Read,
    Ping,
}

struct FaultyWsSocket {
    mode: FaultMode,
}

impl WsSocket for FaultyWsSocket {
    fn resolved_route(&self) -> ResolvedRoute {
        ResolvedRoute {
            proxy: ResolvedProxy::Direct,
            rule_is_system: false,
            route_generation: 1,
            system_generation: 1,
            os_fingerprint: 0,
        }
    }

    fn send_binary<'a>(
        &'a mut self,
        _data: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        let mode = self.mode;
        Box::pin(async move {
            match mode {
                FaultMode::Write => Err(TransportError::WebSocketIo {
                    reason: SmolStr::new_static("injected write failure"),
                }),
                FaultMode::Read | FaultMode::Ping => Ok(()),
            }
        })
    }

    fn send_ping<'a>(
        &'a mut self,
        _payload: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        let mode = self.mode;
        Box::pin(async move {
            match mode {
                FaultMode::Ping => Err(TransportError::WebSocketIo {
                    reason: SmolStr::new_static("injected ping write failure"),
                }),
                FaultMode::Write | FaultMode::Read => Ok(()),
            }
        })
    }

    fn recv<'a>(
        &'a mut self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>> {
        let mode = self.mode;
        Box::pin(async move {
            match mode {
                FaultMode::Read => Err(TransportError::WebSocketIo {
                    reason: SmolStr::new_static("injected read failure"),
                }),
                FaultMode::Write | FaultMode::Ping => std::future::pending().await,
            }
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

#[test]
fn ws_client_injected_socket_write_read_and_ping_errors() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let clock = Arc::new(|| 1_700_000_000i64);

        let write_client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig::default(),
            clock.clone(),
            Arc::new(|_, _, _| {
                Box::pin(async {
                    Ok(Box::new(FaultyWsSocket {
                        mode: FaultMode::Write,
                    }) as Box<dyn WsSocket>)
                })
            }),
        );
        assert!(matches!(
            write_client.fetch_pentagon_pizza().await,
            Err(KytrixError::Network { .. })
        ));
        write_client.shutdown();

        let read_client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig::default(),
            clock.clone(),
            Arc::new(|_, _, _| {
                Box::pin(async {
                    Ok(Box::new(FaultyWsSocket {
                        mode: FaultMode::Read,
                    }) as Box<dyn WsSocket>)
                })
            }),
        );
        assert!(matches!(
            read_client.fetch_pentagon_pizza().await,
            Err(KytrixError::Network { .. })
        ));
        read_client.shutdown();

        let ping_client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                ping_interval: Duration::from_millis(20),
                pong_timeout: Duration::from_secs(2),
                operation_timeout: Duration::from_secs(2),
                ..KytrixClientConfig::default()
            },
            clock,
            Arc::new(|_, _, _| {
                Box::pin(async {
                    Ok(Box::new(FaultyWsSocket {
                        mode: FaultMode::Ping,
                    }) as Box<dyn WsSocket>)
                })
            }),
        );
        assert!(matches!(
            ping_client.fetch_pentagon_pizza().await,
            Err(KytrixError::Network { .. })
        ));
        ping_client.shutdown();
    });
}

struct ProbeTestWsSocket {
    incoming_tx: mpsc::UnboundedSender<WsMessage>,
    incoming_rx: mpsc::UnboundedReceiver<WsMessage>,
    ping_tx: mpsc::UnboundedSender<Bytes>,
}

impl WsSocket for ProbeTestWsSocket {
    fn resolved_route(&self) -> ResolvedRoute {
        ResolvedRoute {
            proxy: ResolvedProxy::Direct,
            rule_is_system: false,
            route_generation: 1,
            system_generation: 1,
            os_fingerprint: 0,
        }
    }

    fn send_binary<'a>(
        &'a mut self,
        data: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        let incoming_tx = self.incoming_tx.clone();
        Box::pin(async move {
            if let Ok(req) = proto::Request::decode(data.as_ref()) {
                let id = req.id;
                if let WsAction::Reply(payload) = default_ws_action(req) {
                    let msg = proto::ServerMessage {
                        message: Some(proto::server_message::Message::Response(proto::Response {
                            id,
                            response: Some(payload),
                        })),
                    };
                    let _ = incoming_tx.send(WsMessage::Binary(Bytes::from(msg.encode_to_vec())));
                }
            }
            Ok(())
        })
    }

    fn send_ping<'a>(
        &'a mut self,
        payload: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        let _ = self.ping_tx.send(payload);
        Box::pin(async { Ok(()) })
    }

    fn recv<'a>(
        &'a mut self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>> {
        Box::pin(async move { Ok(self.incoming_rx.recv().await) })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

type ProbeConnHandle = (
    mpsc::UnboundedSender<WsMessage>,
    mpsc::UnboundedReceiver<Bytes>,
);

fn probe_test_connector() -> (
    crate::ws::session::WsConnectFn,
    mpsc::UnboundedReceiver<ProbeConnHandle>,
) {
    let (conn_tx, conn_rx) = mpsc::unbounded_channel();
    let connector: crate::ws::session::WsConnectFn = Arc::new(move |_, _, _| {
        let conn_tx = conn_tx.clone();
        Box::pin(async move {
            let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
            let (ping_tx, ping_rx) = mpsc::unbounded_channel();
            let _ = conn_tx.send((incoming_tx.clone(), ping_rx));
            Ok(Box::new(ProbeTestWsSocket {
                incoming_tx,
                incoming_rx,
                ping_tx,
            }) as Box<dyn WsSocket>)
        })
    });
    (connector, conn_rx)
}

#[test]
fn ws_client_t0_rtt_and_mismatched_pong_rejection() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let (connector, mut conn_rx) = probe_test_connector();
        let client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                ping_interval: Duration::from_secs(60),
                pong_timeout: Duration::from_secs(5),
                ..KytrixClientConfig::default()
            },
            Arc::new(|| 1_700_000_000i64),
            connector,
        );
        let mut ws_metrics_rx = client.subscribe_ws_metrics();

        let pizza = client.fetch_pentagon_pizza().await.expect("pizza");
        assert_eq!(pizza.defcon_level, 3);

        let (tx, mut ping_rx) = tokio::time::timeout(Duration::from_secs(1), conn_rx.recv())
            .await
            .expect("conn timeout")
            .expect("conn handle");
        let token = tokio::time::timeout(Duration::from_secs(1), ping_rx.recv())
            .await
            .expect("t0 ping timeout")
            .expect("t0 ping");
        assert_eq!(token.len(), 8);

        let initial_metric = ws_metrics_rx.borrow().clone().expect("connected metric");
        assert_eq!(initial_metric.kind, WsMetricKind::ActiveStream);
        assert_eq!(initial_metric.state, WsConnectionState::Connected);
        assert_eq!(initial_metric.rtt_ms, None);

        let mut bad_token = token.to_vec();
        bad_token[7] ^= 0xff;
        let _ = tx.send(WsMessage::Pong(Bytes::from(bad_token)));
        let _ = tx.send(WsMessage::Pong(Bytes::from_static(b"short")));
        let _ = tx.send(WsMessage::Pong(Bytes::from_static(b"unsolict")));
        let _ = tx.send(WsMessage::Ping(Bytes::from_static(b"srv")));

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(ws_metrics_rx.borrow().as_ref().and_then(|m| m.rtt_ms), None);

        let _ = tx.send(WsMessage::Pong(token));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while ws_metrics_rx
            .borrow()
            .as_ref()
            .and_then(|m| m.rtt_ms)
            .is_none()
        {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::timeout(remaining, ws_metrics_rx.changed())
                .await
                .expect("rtt update timeout")
                .expect("metrics channel");
        }
        let updated = ws_metrics_rx.borrow().clone().expect("updated metric");
        assert_eq!(updated.kind, WsMetricKind::ActiveStream);
        assert_eq!(updated.state, WsConnectionState::Connected);
        assert!(updated.rtt_ms.is_some_and(|ms| ms >= 15));

        client.shutdown();
    });
}

#[test]
fn ws_client_strict_rfc6455_liveness_reconnects_with_active_binary_stream() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let (connector, mut conn_rx) = probe_test_connector();
        let client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                ping_interval: Duration::from_secs(60),
                pong_timeout: Duration::from_millis(80),
                reconnect_base: Duration::from_millis(20),
                reconnect_max: Duration::from_millis(40),
                ..KytrixClientConfig::default()
            },
            Arc::new(|| 1_700_000_000i64),
            connector,
        );
        let mut ws_metrics_rx = client.subscribe_ws_metrics();

        let mut news = client.subscribe_news().await.expect("sub news");
        let (tx1, mut ping_rx1) = tokio::time::timeout(Duration::from_secs(1), conn_rx.recv())
            .await
            .expect("conn1 timeout")
            .expect("conn1");
        let _ping1 = tokio::time::timeout(Duration::from_secs(1), ping_rx1.recv())
            .await
            .expect("ping1 timeout")
            .expect("ping1");

        let news_msg = proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::News(proto::types::v1::News {
                    kind: proto::types::v1::NewsKind::Crypto as i32,
                    title: None,
                    content: "keep-streaming".to_owned(),
                    timestamp: 1000,
                })),
            })),
        };
        let news_bytes = Bytes::from(news_msg.encode_to_vec());

        let mut reconnected = None;
        for _ in 0..12 {
            let _ = tx1.send(WsMessage::Binary(news_bytes.clone()));
            if let Ok(Some(conn2)) =
                tokio::time::timeout(Duration::from_millis(20), conn_rx.recv()).await
            {
                reconnected = Some(conn2);
                break;
            }
        }
        let (tx2, mut ping_rx2) = match reconnected {
            Some(c) => c,
            None => tokio::time::timeout(Duration::from_secs(1), conn_rx.recv())
                .await
                .expect("reconnect timeout")
                .expect("conn2"),
        };
        assert_eq!(
            next_item(&mut news).await.content.as_str(),
            "keep-streaming"
        );

        let ping2 = tokio::time::timeout(Duration::from_secs(1), ping_rx2.recv())
            .await
            .expect("ping2 timeout")
            .expect("ping2");
        tokio::time::sleep(Duration::from_millis(5)).await;
        let _ = tx2.send(WsMessage::Pong(ping2));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(m) = ws_metrics_rx.borrow().as_ref()
                && m.state == WsConnectionState::Connected
                && m.rtt_ms.is_some()
                && m.kind == WsMetricKind::ActiveStream
            {
                break;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::timeout(remaining, ws_metrics_rx.changed())
                .await
                .expect("conn2 metrics timeout")
                .expect("metrics channel");
        }

        client.shutdown();
    });
}

#[test]
fn ws_client_five_sample_median_filtering() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let (connector, mut conn_rx) = probe_test_connector();
        let client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                ping_interval: Duration::from_millis(30),
                pong_timeout: Duration::from_secs(2),
                ..KytrixClientConfig::default()
            },
            Arc::new(|| 1_700_000_000i64),
            connector,
        );
        let ws_metrics_rx = client.subscribe_ws_metrics();

        let _news = client.subscribe_news().await.expect("sub news");
        let (tx, mut ping_rx) = tokio::time::timeout(Duration::from_secs(1), conn_rx.recv())
            .await
            .expect("conn timeout")
            .expect("conn");

        let delays_ms = [10u64, 20, 220, 30, 40];
        for delay_ms in delays_ms {
            let token = tokio::time::timeout(Duration::from_secs(1), ping_rx.recv())
                .await
                .expect("ping timeout")
                .expect("ping");
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let _ = tx.send(WsMessage::Pong(token));
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(m) = ws_metrics_rx.borrow().as_ref()
                && let Some(rtt) = m.rtt_ms
                && rtt >= 25
            {
                assert!(rtt < 100, "median must reject 220ms spike, got {rtt}");
                assert_eq!(m.kind, WsMetricKind::ActiveStream);
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                let last = ws_metrics_rx.borrow().clone();
                panic!("median rtt did not converge as expected: {last:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        client.shutdown();
    });
}

struct CountingSystemProxy {
    resolve_calls: AtomicUsize,
    fingerprint: std::sync::atomic::AtomicU64,
}

impl CountingSystemProxy {
    fn new(fingerprint: u64) -> Self {
        Self {
            resolve_calls: AtomicUsize::new(0),
            fingerprint: std::sync::atomic::AtomicU64::new(fingerprint),
        }
    }

    fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::SeqCst)
    }

    fn set_fingerprint(&self, value: u64) {
        self.fingerprint.store(value, Ordering::SeqCst);
    }
}

impl SystemProxyProvider for CountingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        self.fingerprint.load(Ordering::SeqCst)
    }
}

#[test]
fn ws_client_proxy_isolation_system_route_zero_extra_os_lookups() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let system_provider = Arc::new(CountingSystemProxy::new(1));
        let initial_table = ProxyTable::default().with_default(ProxyRule::System);
        let transport = Arc::new(TransportHub::with_system_proxy(
            TransportPolicy {
                allow_plaintext: true,
                extra_root_certificates: Vec::new(),
                user_agent: SmolStr::new_static("KytrixIsolationTest/0.1"),
            },
            initial_table.clone(),
            Arc::clone(&system_provider) as Arc<dyn SystemProxyProvider>,
        ));
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let client = KytrixClient::new(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
        );
        let mut news_stream = client.subscribe_news().await.expect("sub news");
        assert_eq!(server.ws_connection_count(), 1);

        let resolve_calls_after_connect = system_provider.resolve_calls();
        assert!(resolve_calls_after_connect >= 1);

        transport.router().update_table(
            initial_table
                .clone()
                .with_override(RouteKey::new_static("venue:binance"), ProxyRule::Direct),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = client
            .fetch_pentagon_pizza()
            .await
            .expect("unrelated route switch to Direct keeps connection alive");
        assert_eq!(system_provider.resolve_calls(), resolve_calls_after_connect);
        assert_eq!(server.ws_connection_count(), 1);

        transport
            .router()
            .update_table(initial_table.clone().with_override(
                RouteKey::new_static("venue:binance"),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 9998,
                    auth: None,
                }),
            ));
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = client
            .fetch_pentagon_pizza()
            .await
            .expect("unrelated route switch to Http keeps connection alive");
        assert_eq!(system_provider.resolve_calls(), resolve_calls_after_connect);
        assert_eq!(server.ws_connection_count(), 1);

        server.push_server_message(proto::ServerMessage {
            message: Some(proto::server_message::Message::Event(proto::Event {
                event: Some(proto::event::Event::News(proto::types::v1::News {
                    kind: proto::types::v1::NewsKind::Crypto as i32,
                    title: None,
                    content: "isolated-live".to_owned(),
                    timestamp: 1001,
                })),
            })),
        });
        assert_eq!(
            next_item(&mut news_stream).await.content.as_str(),
            "isolated-live"
        );

        system_provider.set_fingerprint(2);
        assert!(transport.router().refresh_system_proxy());
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = client
            .fetch_pentagon_pizza()
            .await
            .expect("System MetadataUpdated with identical proxy keeps connection alive");
        let resolve_calls_after_os_refresh = system_provider.resolve_calls();
        assert!(resolve_calls_after_os_refresh > resolve_calls_after_connect);
        assert_eq!(server.ws_connection_count(), 1);

        transport.router().update_table(
            initial_table
                .clone()
                .with_override(RouteKey::new_static("venue:binance"), ProxyRule::Direct)
                .with_override(ROUTE_KEY_KYTRIX, ProxyRule::Direct),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = client
            .fetch_pentagon_pizza()
            .await
            .expect("MetadataUpdated from System->Direct keeps connection alive");
        assert_eq!(
            system_provider.resolve_calls(),
            resolve_calls_after_os_refresh
        );
        assert_eq!(server.ws_connection_count(), 1);

        system_provider.set_fingerprint(3);
        assert!(transport.router().refresh_system_proxy());
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = client
            .fetch_pentagon_pizza()
            .await
            .expect("Direct override ignores OS proxy refresh");
        assert_eq!(
            system_provider.resolve_calls(),
            resolve_calls_after_os_refresh
        );
        assert_eq!(server.ws_connection_count(), 1);

        transport
            .router()
            .update_table(initial_table.clone().with_override(
                ROUTE_KEY_KYTRIX,
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 9999,
                    auth: None,
                }),
            ));
        assert_eq!(
            wait_for_close_reason(&mut news_stream).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(server.ws_connection_count(), 1);

        transport.router().update_table(initial_table);
        tokio::time::sleep(Duration::from_millis(30)).await;

        client.shutdown();
    });
}

struct TrackingWsSocket {
    route: ResolvedRoute,
    closed: Arc<AtomicBool>,
    incoming_rx: mpsc::UnboundedReceiver<WsMessage>,
}

impl WsSocket for TrackingWsSocket {
    fn resolved_route(&self) -> ResolvedRoute {
        self.route.clone()
    }

    fn send_binary<'a>(
        &'a mut self,
        data: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        let _ = data;
        Box::pin(async { Ok(()) })
    }

    fn send_ping<'a>(
        &'a mut self,
        _payload: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async { Ok(()) })
    }

    fn recv<'a>(
        &'a mut self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>> {
        Box::pin(async move { Ok(self.incoming_rx.recv().await) })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        let closed = Arc::clone(&self.closed);
        Box::pin(async move {
            closed.store(true, Ordering::SeqCst);
        })
    }
}

struct AutoReplyTrackingWsSocket {
    route: ResolvedRoute,
    closed: Arc<AtomicBool>,
    incoming_tx: mpsc::UnboundedSender<WsMessage>,
    incoming_rx: mpsc::UnboundedReceiver<WsMessage>,
}

impl WsSocket for AutoReplyTrackingWsSocket {
    fn resolved_route(&self) -> ResolvedRoute {
        self.route.clone()
    }

    fn send_binary<'a>(
        &'a mut self,
        data: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        let incoming_tx = self.incoming_tx.clone();
        Box::pin(async move {
            if let Ok(req) = proto::Request::decode(data.as_ref()) {
                let id = req.id;
                if let WsAction::Reply(payload) = default_ws_action(req) {
                    let msg = proto::ServerMessage {
                        message: Some(proto::server_message::Message::Response(proto::Response {
                            id,
                            response: Some(payload),
                        })),
                    };
                    let _ = incoming_tx.send(WsMessage::Binary(Bytes::from(msg.encode_to_vec())));
                }
            }
            Ok(())
        })
    }

    fn send_ping<'a>(
        &'a mut self,
        _payload: Bytes,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async { Ok(()) })
    }

    fn recv<'a>(
        &'a mut self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>> {
        Box::pin(async move { Ok(self.incoming_rx.recv().await) })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        let closed = Arc::clone(&self.closed);
        Box::pin(async move {
            closed.store(true, Ordering::SeqCst);
        })
    }
}

#[test]
fn ws_client_inflight_dial_abort_and_post_dial_route_race() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let system_provider = Arc::new(CountingSystemProxy::new(1));
        let initial_table = ProxyTable::default().with_default(ProxyRule::System);
        let transport = Arc::new(TransportHub::with_system_proxy(
            TransportPolicy {
                allow_plaintext: true,
                extra_root_certificates: Vec::new(),
                user_agent: SmolStr::new_static("KytrixDialRaceTest/0.1"),
            },
            initial_table.clone(),
            Arc::clone(&system_provider) as Arc<dyn SystemProxyProvider>,
        ));
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let attempt = Arc::new(AtomicUsize::new(0));
        let dial_started = Arc::new(Notify::new());
        let dial_aborted = Arc::new(AtomicBool::new(false));
        let dial_aborted_notify = Arc::new(Notify::new());
        let (first_tx_slot, mut first_tx_rx) =
            mpsc::unbounded_channel::<mpsc::UnboundedSender<WsMessage>>();

        let connector: crate::ws::session::WsConnectFn = {
            let transport = Arc::clone(&transport);
            let attempt = Arc::clone(&attempt);
            let dial_started = Arc::clone(&dial_started);
            let dial_aborted = Arc::clone(&dial_aborted);
            let dial_aborted_notify = Arc::clone(&dial_aborted_notify);
            Arc::new(move |url, _headers, cancel| {
                let transport = Arc::clone(&transport);
                let attempt = Arc::clone(&attempt);
                let dial_started = Arc::clone(&dial_started);
                let dial_aborted = Arc::clone(&dial_aborted);
                let dial_aborted_notify = Arc::clone(&dial_aborted_notify);
                let first_tx_slot = first_tx_slot.clone();
                Box::pin(async move {
                    let n = attempt.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let route = transport
                            .router()
                            .resolve(&ROUTE_KEY_KYTRIX, &url)
                            .expect("initial route");
                        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
                        let _ = first_tx_slot.send(incoming_tx.clone());
                        Ok(Box::new(AutoReplyTrackingWsSocket {
                            route,
                            closed: Arc::new(AtomicBool::new(false)),
                            incoming_tx,
                            incoming_rx,
                        }) as Box<dyn WsSocket>)
                    } else {
                        struct DialAbortGuard {
                            cancel: CancellationToken,
                            aborted: Arc<AtomicBool>,
                            notify: Arc<Notify>,
                        }

                        impl Drop for DialAbortGuard {
                            fn drop(&mut self) {
                                if self.cancel.is_cancelled() {
                                    self.aborted.store(true, Ordering::SeqCst);
                                    self.notify.notify_one();
                                }
                            }
                        }

                        let _guard = DialAbortGuard {
                            cancel: cancel.clone(),
                            aborted: Arc::clone(&dial_aborted),
                            notify: Arc::clone(&dial_aborted_notify),
                        };
                        dial_started.notify_one();
                        cancel.cancelled().await;
                        Err(TransportError::Cancelled)
                    }
                })
            })
        };

        let client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                ping_interval: Duration::from_secs(60),
                pong_timeout: Duration::from_secs(5),
                reconnect_base: Duration::from_millis(20),
                reconnect_max: Duration::from_millis(40),
                ..KytrixClientConfig::default()
            },
            Arc::new(|| 1_700_000_000i64),
            connector,
        );

        let mut news = client.subscribe_news().await.expect("initial sub news");
        let first_tx = tokio::time::timeout(Duration::from_secs(1), first_tx_rx.recv())
            .await
            .expect("first tx timeout")
            .expect("first tx");

        let _ = first_tx.send(WsMessage::Close);
        tokio::time::timeout(Duration::from_secs(2), dial_started.notified())
            .await
            .expect("stalled dial started");
        assert!(!dial_aborted.load(Ordering::SeqCst));

        let resolve_calls_before_unrelated = system_provider.resolve_calls();
        transport.router().update_table(
            initial_table
                .clone()
                .with_override(RouteKey::new_static("venue:binance"), ProxyRule::Direct),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!dial_aborted.load(Ordering::SeqCst));
        assert_eq!(
            system_provider.resolve_calls(),
            resolve_calls_before_unrelated
        );

        transport.router().update_table(
            initial_table
                .clone()
                .with_override(RouteKey::new_static("venue:binance"), ProxyRule::Direct)
                .with_override(ROUTE_KEY_KYTRIX, ProxyRule::Direct),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!dial_aborted.load(Ordering::SeqCst));

        transport
            .router()
            .update_table(initial_table.clone().with_override(
                ROUTE_KEY_KYTRIX,
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 9999,
                    auth: None,
                }),
            ));
        tokio::time::timeout(Duration::from_secs(2), dial_aborted_notify.notified())
            .await
            .expect("stalled dial aborted on ROUTE_KEY_KYTRIX change");
        assert!(dial_aborted.load(Ordering::SeqCst));
        assert_eq!(
            wait_for_close_reason(&mut news).await,
            StreamCloseReason::RouteChanged
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(attempt.load(Ordering::SeqCst), 2);
        client.shutdown();

        transport.router().update_table(initial_table.clone());
        let meta_closed = Arc::new(AtomicBool::new(false));
        let stale_closed = Arc::new(AtomicBool::new(false));
        let race_stage = Arc::new(AtomicUsize::new(0));
        let race_connector: crate::ws::session::WsConnectFn = {
            let transport = Arc::clone(&transport);
            let initial_table = initial_table.clone();
            let meta_closed = Arc::clone(&meta_closed);
            let stale_closed = Arc::clone(&stale_closed);
            let race_stage = Arc::clone(&race_stage);
            Arc::new(move |url, _headers, _cancel| {
                let transport = Arc::clone(&transport);
                let initial_table = initial_table.clone();
                let meta_closed = Arc::clone(&meta_closed);
                let stale_closed = Arc::clone(&stale_closed);
                let race_stage = Arc::clone(&race_stage);
                Box::pin(async move {
                    let stage = race_stage.fetch_add(1, Ordering::SeqCst);
                    let route = transport
                        .router()
                        .resolve(&ROUTE_KEY_KYTRIX, &url)
                        .expect("pre-commit route");
                    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
                    if stage == 0 {
                        transport.router().update_table(
                            initial_table
                                .clone()
                                .with_override(ROUTE_KEY_KYTRIX, ProxyRule::Direct),
                        );
                        Ok(Box::new(AutoReplyTrackingWsSocket {
                            route,
                            closed: meta_closed,
                            incoming_tx,
                            incoming_rx,
                        }) as Box<dyn WsSocket>)
                    } else {
                        transport
                            .router()
                            .update_table(initial_table.clone().with_override(
                                ROUTE_KEY_KYTRIX,
                                ProxyRule::Http(ProxyEndpoint {
                                    host: SmolStr::new_static("127.0.0.1"),
                                    port: 9997,
                                    auth: None,
                                }),
                            ));
                        Ok(Box::new(TrackingWsSocket {
                            route,
                            closed: stale_closed,
                            incoming_rx,
                        }) as Box<dyn WsSocket>)
                    }
                })
            })
        };

        let meta_client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig::default(),
            Arc::new(|| 1_700_000_000i64),
            Arc::clone(&race_connector),
        );
        let meta_stream = meta_client
            .subscribe_news()
            .await
            .expect("post-dial MetadataUpdated commits socket");
        assert!(!meta_closed.load(Ordering::SeqCst));
        drop(meta_stream);
        meta_client.shutdown();

        transport.router().update_table(initial_table.clone());
        let stale_client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig::default(),
            Arc::new(|| 1_700_000_000i64),
            race_connector,
        );
        let err = match stale_client.subscribe_news().await {
            Ok(_) => panic!("post-dial route change must reject stale socket"),
            Err(err) => err,
        };
        assert_eq!(err, KytrixError::RouteChanged);
        assert!(stale_closed.load(Ordering::SeqCst));
        stale_client.shutdown();

        let failing_transport = Arc::new(TransportHub::with_system_proxy(
            TransportPolicy {
                allow_plaintext: true,
                extra_root_certificates: Vec::new(),
                user_agent: SmolStr::new_static("KytrixFailingRouteTest/0.1"),
            },
            ProxyTable::default().with_default(ProxyRule::System),
            Arc::new(FailingSystemProxy),
        ));
        let failing_client = KytrixClient::with_connector(
            Arc::clone(&auth),
            Arc::clone(&failing_transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig::default(),
            Arc::new(|| 1_700_000_000i64),
            Arc::new(|_, _, _| {
                Box::pin(async { unreachable!("pre-dial resolve failure skips connector") })
            }),
        );
        assert!(matches!(
            failing_client.fetch_pentagon_pizza().await,
            Err(KytrixError::Network { .. })
        ));
        failing_client.shutdown();
    });
}
