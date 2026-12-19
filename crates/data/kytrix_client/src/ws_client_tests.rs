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
use kytrix_model::{
    domains::{NewsEvent, ShippingArea, WalletChain, XFeedEvent},
    error::{KytrixError, MutationOutcome},
    ports::{KytrixAuthService, KytrixDataSource},
    session::{AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode},
};
use proptest::prelude::*;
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
    fake_server_tests::{FakeKytrixServer, WsAction, default_ws_action},
    wire::{
        codec::{decode_client_frame_with, encode_server_frame_into},
        schema::{self as wire, WS_SUBPROTOCOL_V1},
    },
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

fn sample_session_state(
    user_id: &str,
    display_name: &str,
    plan: wire::PlanCode,
) -> wire::SessionState {
    wire::SessionState {
        revision: 2,
        identity: wire::AccountIdentity {
            user_id: user_id.to_owned(),
            display_name: display_name.to_owned(),
            plan,
            identities: vec![wire::LinkedIdentity {
                provider: wire::OAuthProvider::Google,
                display_handle: Some("alice@gmail.com".to_owned()),
            }],
        },
        features: wire::PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: 10,
            ethereum_wallet: 5,
            solana_wallet: 5,
            x_feed: 10,
        },
        next_change_at_ms: Some(1_800_000_000_000),
    }
}

fn sample_x_profile(id: u64, username: &str) -> wire::XUserProfile {
    wire::XUserProfile {
        x_user_id: id,
        username: username.to_owned(),
        display_name: "Alice".to_owned(),
        avatar_url: "https://pbs.twimg.com/a.jpg".to_owned(),
        verified: true,
        revision: 1,
        description: "bio".to_owned(),
        followers_count: 10,
        following_count: 5,
        protected: false,
    }
}

#[test]
fn ping_interval_and_reconnect_backoff_helpers() {
    let cfg = KytrixClientConfig::default();
    assert_eq!(cfg.ping_interval, DEFAULT_PING_INTERVAL);
    assert_eq!(cfg.pong_timeout, DEFAULT_PONG_TIMEOUT);
    assert_eq!(compute_reconnect_delay(&cfg, 1), cfg.reconnect_base);
    assert_eq!(compute_reconnect_delay(&cfg, 2), cfg.reconnect_base * 2);
    assert_eq!(compute_reconnect_delay(&cfg, 100), cfg.reconnect_max);
}

proptest! {
    #[test]
    fn proptest_reconnect_backoff_is_bounded(attempt in 0u32..500u32) {
        let cfg = KytrixClientConfig::default();
        let delay = compute_reconnect_delay(&cfg, attempt);
        prop_assert!(delay >= cfg.reconnect_base);
        prop_assert!(delay <= cfg.reconnect_max);
    }
}

#[test]
fn ws_client_all_domains_rpcs_subscriptions_and_idle_grace() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        server.state().lock().ws_send_session_state_on_connect = Some(sample_session_state(
            "11111111-2222-3333-4444-555555555555",
            "Alice Live",
            wire::PlanCode::Pro,
        ));

        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        let client = KytrixClient::with_config(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                idle_grace: Duration::from_millis(80),
                ..KytrixClientConfig::default()
            },
        );
        assert_eq!(client.account_portal_url(), server.http_base_url().as_str());
        assert_eq!(client.x_selections().await, Err(KytrixError::NotSignedIn));

        sign_in(&auth).await;
        let mut ent_rx = client.subscribe_entitlements();

        let eth_sels = client
            .wallet_selections(WalletChain::Ethereum)
            .await
            .expect("eth selections");
        assert_eq!(eth_sels.len(), 1);
        assert_eq!(
            server
                .state()
                .lock()
                .ws_subprotocols
                .last()
                .cloned()
                .flatten()
                .as_deref(),
            Some(WS_SUBPROTOCOL_V1)
        );

        tokio::time::timeout(Duration::from_secs(2), ent_rx.changed())
            .await
            .expect("entitlements update")
            .unwrap();
        let ent = ent_rx.borrow().clone().expect("entitlements populated");
        assert_eq!(ent.plan, PlanCode::Pro);
        assert!(ent.features.crypto_etf);
        if let AuthSessionState::SignedIn(id) = auth.session_state() {
            assert_eq!(id.display_name.as_str(), "Alice Live");
            assert_eq!(
                id.identities,
                vec![LinkedIdentity {
                    provider: OAuthProvider::Google,
                    display_handle: Some(SmolStr::new_static("alice@gmail.com")),
                }]
            );
        } else {
            panic!("expected signed in state");
        }

        let sol_addr = SolanaAddress::from_bytes([7u8; 32]).to_base58();
        assert_eq!(
            client
                .wallet_selections(WalletChain::Solana)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(matches!(
            client
                .add_wallet_selection(
                    WalletChain::Ethereum,
                    SmolStr::new_static("0x0123456789ABCDEF0123456789abcdef01234567"),
                )
                .await,
            MutationOutcome::Confirmed(_)
        ));
        assert!(matches!(
            client
                .remove_wallet_selection(WalletChain::Solana, sol_addr.clone())
                .await,
            MutationOutcome::Confirmed(_)
        ));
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

        assert_eq!(
            client
                .search_x_users(SmolStr::new_static("alice"))
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(matches!(
            client.search_x_users(SmolStr::new_static("   ")).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert_eq!(client.x_selections().await.unwrap().len(), 1);
        assert!(matches!(
            client.add_x_selection(1001).await,
            MutationOutcome::Confirmed(_)
        ));
        assert!(matches!(
            client.remove_x_selection(1001).await,
            MutationOutcome::Confirmed(_)
        ));
        assert!(matches!(
            client.add_x_selection(0).await,
            MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            client.remove_x_selection(0).await,
            MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
        ));
        assert_eq!(
            client
                .fetch_x_posts(Some(1001), Some(10))
                .await
                .unwrap()
                .posts
                .len(),
            1
        );
        assert!(matches!(
            client.fetch_x_posts(Some(0), None).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            client.fetch_x_posts(None, Some(0)).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            client.subscribe_market_indices(Vec::new()).await,
            Err(KytrixError::InvalidArgument { .. })
        ));

        let mut etf_stream = client.subscribe_crypto_etf().await.expect("sub etf");
        let mut cat_stream = client
            .subscribe_market_indices_catalog()
            .await
            .expect("sub catalog");
        let mut cal_stream = client.subscribe_economic_calendar().await.expect("sub cal");
        let mut fg_stream = client.subscribe_fear_and_greed().await.expect("sub fg");
        let mut pizza_stream = client
            .subscribe_pentagon_pizza_index()
            .await
            .expect("sub pizza");
        let mut news_stream = client.subscribe_news().await.expect("sub news");
        let mut idx_stream = client
            .subscribe_market_indices(vec![SmolStr::new_static("SPX"), SmolStr::new_static("SPX")])
            .await
            .expect("sub idx");
        let mut ship_stream = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .expect("sub ship");
        let mut eth_tx_stream = client
            .subscribe_wallet_transfers(WalletChain::Ethereum)
            .await
            .expect("sub eth tx");
        let mut sol_tx_stream = client
            .subscribe_wallet_transfers(WalletChain::Solana)
            .await
            .expect("sub sol tx");
        let mut x_stream = client.subscribe_x().await.expect("sub x");

        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::CryptoEtf(
            wire::CryptoEtfSnapshot {
                assets: vec![],
                updated_at_ms: 1_700_000_000_000,
            },
        )));
        server.push_server_frame(wire::ServerFrame::Push(
            wire::PushEvent::MarketIndicesCatalog(wire::MarketIndicesCatalog {
                revision: 5,
                categories: vec![],
                indices: vec![],
            }),
        ));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::EconomicCalendar(
            wire::EconomicCalendarSnapshot {
                events: vec![],
                updated_at_ms: 1_700_000_000_000,
            },
        )));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::FearAndGreed(
            wire::FearAndGreedSnapshot {
                current: 62,
                yesterday: None,
                last_week: None,
                last_month: None,
                last_year: None,
                yearly_high: None,
                yearly_low: None,
                updated_at_ms: 1_700_000_000_000,
            },
        )));
        server.push_server_frame(wire::ServerFrame::Push(
            wire::PushEvent::PentagonPizzaIndex(wire::PentagonPizzaIndexSnapshot {
                defcon_level: 3,
                observed_at_ms: 1_700_000_000_000,
                updated_at_ms: 1_700_000_001_000,
            }),
        ));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::News(
            wire::NewsEvent::Item(wire::NewsItem {
                id: "n-1".to_owned(),
                kind: wire::NewsKind::Crypto,
                source: wire::NewsSource::Telegram,
                channel: None,
                title: None,
                content: "news-1".to_owned(),
                url: None,
                published_at_ms: 1_700_000_000_000,
            }),
        )));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::MarketIndexQuote(
            wire::MarketIndexQuote {
                code: "SPX".to_owned(),
                last_price: 5100.25,
                open_price: 5090.0,
                high_price: 5110.0,
                low_price: 5080.0,
                prev_close_price: 5085.0,
                change_pct: 0.3,
                is_trading: true,
                timestamp_ms: 1_700_000_000_000,
            },
        )));
        server.push_server_frame(wire::ServerFrame::Push(
            wire::PushEvent::ShippingChokepoints(wire::ShippingUpdate {
                area: wire::ShippingArea::Hormuz,
                epoch: 1,
                seq: 1,
                base_seq: 0,
                keyframe: true,
                ships: vec![],
                positions: vec![wire::ShippingPosition {
                    mmsi: 123,
                    lat_microdeg: 26_000_000,
                    lon_microdeg: 56_000_000,
                    heading: Some(90),
                    updated_at_ms: 1_700_000_000_000,
                }],
                removed: vec![],
                timestamp_ms: 1_700_000_000_000,
            }),
        ));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::WalletTransfer(
            wire::WalletTransfer {
                chain: wire::WalletChain::Ethereum,
                event_id: "e1".to_owned(),
                tx_hash: "0xhash".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1.5".to_owned(),
                token_symbol: "ETH".to_owned(),
                timestamp_ms: 1_700_000_000_000,
            },
        )));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::WalletTransfer(
            wire::WalletTransfer {
                chain: wire::WalletChain::Solana,
                event_id: "s1".to_owned(),
                tx_hash: "sig1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "2".to_owned(),
                token_symbol: "SOL".to_owned(),
                timestamp_ms: 1_700_000_000_000,
            },
        )));
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::XFeed(
            wire::XFeedEvent::Profile(sample_x_profile(1001, "alice")),
        )));

        assert_eq!(
            next_item(&mut etf_stream).await.updated_at_ms.as_i64(),
            1_700_000_000_000
        );
        assert_eq!(next_item(&mut cat_stream).await.revision, 5);
        assert_eq!(
            next_item(&mut cal_stream).await.updated_at_ms.as_i64(),
            1_700_000_000_000
        );
        assert_eq!(next_item(&mut fg_stream).await.current, 62);
        assert_eq!(next_item(&mut pizza_stream).await.defcon_level, 3);
        assert!(matches!(
            next_item(&mut news_stream).await,
            NewsEvent::Item(_)
        ));
        assert_eq!(next_item(&mut idx_stream).await.code.as_str(), "SPX");
        assert_eq!(next_item(&mut ship_stream).await.seq, 1);
        assert_eq!(
            next_item(&mut eth_tx_stream).await.token_symbol.as_str(),
            "ETH"
        );
        assert_eq!(
            next_item(&mut sol_tx_stream).await.token_symbol.as_str(),
            "SOL"
        );
        assert!(matches!(
            next_item(&mut x_stream).await,
            XFeedEvent::Profile(_)
        ));

        let mut etf_replay = client.subscribe_crypto_etf().await.expect("etf replay");
        let mut cat_replay = client
            .subscribe_market_indices_catalog()
            .await
            .expect("cat replay");
        let mut cal_replay = client
            .subscribe_economic_calendar()
            .await
            .expect("cal replay");
        let mut fg_replay = client.subscribe_fear_and_greed().await.expect("fg replay");
        let mut pizza_replay = client
            .subscribe_pentagon_pizza_index()
            .await
            .expect("pizza replay");
        let mut news_replay = client.subscribe_news().await.expect("news replay");
        let mut idx_replay = client
            .subscribe_market_indices(vec![SmolStr::new_static("SPX")])
            .await
            .expect("idx replay");
        let mut ship_replay = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .expect("ship replay");
        assert_eq!(
            next_item(&mut etf_replay).await.updated_at_ms.as_i64(),
            1_700_000_000_000
        );
        assert_eq!(next_item(&mut cat_replay).await.revision, 5);
        assert_eq!(
            next_item(&mut cal_replay).await.updated_at_ms.as_i64(),
            1_700_000_000_000
        );
        assert_eq!(next_item(&mut fg_replay).await.current, 62);
        assert_eq!(next_item(&mut pizza_replay).await.defcon_level, 3);
        let NewsEvent::Snapshot(replayed_news) = next_item(&mut news_replay).await else {
            panic!("expected replayed news snapshot");
        };
        assert_eq!(replayed_news.len(), 1);
        assert_eq!(next_item(&mut idx_replay).await.code.as_str(), "SPX");
        assert!(next_item(&mut ship_replay).await.keyframe);

        drop((
            etf_stream,
            etf_replay,
            cat_stream,
            cat_replay,
            cal_stream,
            cal_replay,
            fg_stream,
            fg_replay,
            pizza_stream,
            pizza_replay,
            news_stream,
            news_replay,
            idx_stream,
            idx_replay,
            ship_stream,
            ship_replay,
            eth_tx_stream,
            sol_tx_stream,
            x_stream,
        ));
        tokio::time::sleep(Duration::from_millis(160)).await;
        let _ = client
            .x_selections()
            .await
            .expect("reconnect after idle grace");
        assert!(server.ws_connection_count() >= 2);
        client.shutdown();
    });
}

#[test]
fn ws_client_partial_subscriptions_ack_and_disconnect_reasons() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        server.state().lock().ws_handler = Some(Arc::new(|req| match req.request {
            wire::ClientRequest::SetSubscriptions { topics } => {
                let mut accepted = Vec::new();
                let mut rejected = Vec::new();
                for t in topics {
                    match &t {
                        wire::Topic::XFeed => rejected.push(wire::RejectedTopic {
                            topic: t,
                            error: wire::ErrorCode::FeatureNotEntitled,
                        }),
                        wire::Topic::MarketIndex(code) if code == "NDX" => {
                            rejected.push(wire::RejectedTopic {
                                topic: t,
                                error: wire::ErrorCode::QuotaExceeded,
                            });
                        }
                        _ => accepted.push(t),
                    }
                }
                WsAction::Reply(Ok(wire::ResponsePayload::SubscriptionsAck {
                    accepted,
                    rejected,
                }))
            }
            _ => default_ws_action(req),
        }));

        let transport = plaintext_transport();
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let auth = Arc::new(AuthClient::new(
            server.endpoints(),
            Arc::clone(&transport),
            secrets,
            test_handle(),
        ));
        sign_in(&auth).await;

        let client = KytrixClient::with_config(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                reconnect_base: Duration::from_millis(20),
                reconnect_max: Duration::from_millis(40),
                ..KytrixClientConfig::default()
            },
        );

        let mut news = client.subscribe_news().await.expect("news accepted");
        assert_eq!(
            client.subscribe_x().await.err(),
            Some(KytrixError::EntitlementRequired)
        );
        assert_eq!(
            client
                .subscribe_market_indices(vec![SmolStr::new_static("NDX")])
                .await
                .err(),
            Some(KytrixError::QuotaExceeded)
        );
        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::News(
            wire::NewsEvent::Item(wire::NewsItem {
                id: "n-live".to_owned(),
                kind: wire::NewsKind::General,
                source: wire::NewsSource::Telegram,
                channel: None,
                title: None,
                content: "still-live".to_owned(),
                url: None,
                published_at_ms: 1_700_000_000_000,
            }),
        )));
        let NewsEvent::Item(item) = next_item(&mut news).await else {
            panic!("expected live news item");
        };
        assert_eq!(item.id.as_str(), "n-live");

        for recoverable in [
            wire::DisconnectReason::TokenExpired,
            wire::DisconnectReason::SlowClient,
            wire::DisconnectReason::ServerShutdown,
            wire::DisconnectReason::ProtocolError,
        ] {
            let conns_before = server.ws_connection_count();
            server.push_server_frame(wire::ServerFrame::Disconnected(recoverable));
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while server.ws_connection_count() <= conns_before {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(matches!(
                auth.session_state(),
                AuthSessionState::SignedIn(_)
            ));
        }

        for fatal in [
            wire::DisconnectReason::DeviceReplaced,
            wire::DisconnectReason::RefreshTokenReuse,
            wire::DisconnectReason::UserRevoked,
            wire::DisconnectReason::UserDisabled,
        ] {
            let conns_before = server.ws_connection_count();
            server.push_server_frame(wire::ServerFrame::Disconnected(fatal));
            assert_eq!(
                wait_for_close_reason(&mut news).await,
                StreamCloseReason::Authentication
            );
            assert_eq!(auth.session_state(), AuthSessionState::Invalidated);
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert_eq!(server.ws_connection_count(), conns_before);

            sign_in(&auth).await;
            news = client.subscribe_news().await.expect("resub news");
        }

        let mut etf_sync = client.subscribe_crypto_etf().await.expect("etf sync");
        let mut cat_sync = client
            .subscribe_market_indices_catalog()
            .await
            .expect("cat sync");
        let mut cal_sync = client
            .subscribe_economic_calendar()
            .await
            .expect("cal sync");
        let mut fg_sync = client.subscribe_fear_and_greed().await.expect("fg sync");
        let mut pizza_sync = client
            .subscribe_pentagon_pizza_index()
            .await
            .expect("pizza sync");
        let mut idx_sync = client
            .subscribe_market_indices(vec![SmolStr::new_static("SPX")])
            .await
            .expect("idx sync");
        let mut ship_sync = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .expect("ship sync");
        let mut eth_sync = client
            .subscribe_wallet_transfers(WalletChain::Ethereum)
            .await
            .expect("eth sync");
        let mut sol_sync = client
            .subscribe_wallet_transfers(WalletChain::Solana)
            .await
            .expect("sol sync");

        server.state().lock().ws_handler = None;
        let conns_before = server.ws_connection_count();
        server.close_ws_connections();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while server.ws_connection_count() <= conns_before {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        server.state().lock().ws_handler = Some(Arc::new(|req| match req.request {
            wire::ClientRequest::SetSubscriptions { topics } => {
                let mut accepted = Vec::new();
                let mut rejected = Vec::new();
                for t in topics {
                    match &t {
                        wire::Topic::News => accepted.push(t),
                        wire::Topic::EthereumWallet => rejected.push(wire::RejectedTopic {
                            topic: t,
                            error: wire::ErrorCode::Unauthorized,
                        }),
                        wire::Topic::SolanaWallet => rejected.push(wire::RejectedTopic {
                            topic: t,
                            error: wire::ErrorCode::Internal,
                        }),
                        _ => rejected.push(wire::RejectedTopic {
                            topic: t,
                            error: wire::ErrorCode::FeatureNotEntitled,
                        }),
                    }
                }
                WsAction::Reply(Ok(wire::ResponsePayload::SubscriptionsAck {
                    accepted,
                    rejected,
                }))
            }
            _ => default_ws_action(req),
        }));
        server.close_ws_connections();
        assert_eq!(
            wait_for_close_reason(&mut etf_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut cat_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut cal_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut fg_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut pizza_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut idx_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut ship_sync).await,
            StreamCloseReason::EntitlementRequired
        );
        assert_eq!(
            wait_for_close_reason(&mut eth_sync).await,
            StreamCloseReason::Authentication
        );
        assert_eq!(
            wait_for_close_reason(&mut sol_sync).await,
            StreamCloseReason::Protocol
        );

        server.state().lock().ws_handler = Some(Arc::new(|req| match req.request {
            wire::ClientRequest::SetSubscriptions { .. } => {
                WsAction::Reply(Ok(wire::ResponsePayload::SubscriptionsAck {
                    accepted: Vec::new(),
                    rejected: Vec::new(),
                }))
            }
            _ => default_ws_action(req),
        }));
        assert!(matches!(
            client.subscribe_x().await.err(),
            Some(KytrixError::Protocol { .. })
        ));

        let mut x_sync = {
            server.state().lock().ws_handler = None;
            client.subscribe_x().await.expect("x sync")
        };
        server.state().lock().ws_handler = Some(Arc::new(|req| match req.request {
            wire::ClientRequest::SetSubscriptions { .. } => {
                WsAction::Reply(Err(wire::ErrorCode::FeatureNotEntitled))
            }
            _ => default_ws_action(req),
        }));
        server.close_ws_connections();
        assert_eq!(
            wait_for_close_reason(&mut x_sync).await,
            StreamCloseReason::EntitlementRequired
        );

        client.shutdown();
    });
}

#[test]
fn ws_client_heartbeat_reconnect_auth_challenge_and_invalidations() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let clock_val = Arc::new(AtomicI64::new(1_700_000_000));
        let clock: crate::auth::service::ClockFn = {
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
            .with_clock(Arc::clone(&clock)),
        );
        sign_in(&auth).await;

        let reauth_attempts = Arc::new(AtomicUsize::new(0));
        server.state().lock().ws_handler = Some({
            let attempts = Arc::clone(&reauth_attempts);
            Arc::new(move |req| match &req.request {
                wire::ClientRequest::Reauthenticate { .. } => {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        WsAction::Reply(Err(wire::ErrorCode::Internal))
                    } else {
                        WsAction::Reply(Ok(wire::ResponsePayload::Ack))
                    }
                }
                _ => default_ws_action(req),
            })
        });

        let client = KytrixClient::with_config_and_clock(
            Arc::clone(&auth),
            Arc::clone(&transport),
            server.endpoints(),
            test_handle(),
            KytrixClientConfig {
                ping_interval: Duration::from_secs(60),
                pong_timeout: Duration::from_secs(5),
                auth_retry_delay: Duration::from_millis(25),
                auth_grace_period: Duration::from_millis(40),
                reconnect_base: Duration::from_millis(25),
                reconnect_max: Duration::from_millis(50),
                operation_timeout: Duration::from_millis(120),
                max_pending_rpcs: 2,
                ..KytrixClientConfig::default()
            },
            Arc::clone(&clock),
        );

        let mut ship = client
            .subscribe_shipping_chokepoint(ShippingArea::Hormuz)
            .await
            .expect("sub ship");

        clock_val.store(1_700_000_540, Ordering::SeqCst);
        let token_reqs_before = server.state().lock().token_requests.len();
        server.push_server_frame(wire::ServerFrame::AuthChallenge {
            nonce: "challenge-nonce-1".to_owned(),
            expires_at_ms: 1_700_000_560_000,
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while reauth_attempts.load(Ordering::SeqCst) < 2 {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(server.state().lock().token_requests.len() > token_reqs_before);

        server.push_server_frame(wire::ServerFrame::Push(
            wire::PushEvent::ShippingChokepoints(wire::ShippingUpdate {
                area: wire::ShippingArea::Hormuz,
                epoch: 1,
                seq: 1,
                base_seq: 0,
                keyframe: true,
                ships: vec![],
                positions: vec![],
                removed: vec![],
                timestamp_ms: 1_700_000_000_000,
            }),
        ));
        assert_eq!(next_item(&mut ship).await.seq, 1);

        server.push_server_frame(wire::ServerFrame::Push(
            wire::PushEvent::ShippingChokepoints(wire::ShippingUpdate {
                area: wire::ShippingArea::Hormuz,
                epoch: 1,
                seq: 1,
                base_seq: 0,
                keyframe: false,
                ships: vec![],
                positions: vec![],
                removed: vec![],
                timestamp_ms: 1_700_000_001_000,
            }),
        ));
        assert_eq!(
            wait_for_close_reason(&mut ship).await,
            StreamCloseReason::ResyncFailed
        );

        let mut news = client.subscribe_news().await.expect("sub news before text");
        let conns_before_text = server.ws_connection_count();
        server.push_text("invalid text frame".to_owned());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while server.ws_connection_count() <= conns_before_text {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let conns_before_bad_bin = server.ws_connection_count();
        server.push_raw_binary(Bytes::from_static(b"invalid bitcode bytes"));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while server.ws_connection_count() <= conns_before_bad_bin {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = client
            .x_selections()
            .await
            .expect("reconnected after bad frame");

        server.state().lock().ws_handler = Some(Arc::new(|req| match req.request {
            wire::ClientRequest::Reauthenticate { .. } => {
                WsAction::Reply(Err(wire::ErrorCode::Unauthorized))
            }
            _ => default_ws_action(req),
        }));
        server.push_server_frame(wire::ServerFrame::AuthChallenge {
            nonce: "expire-nonce".to_owned(),
            expires_at_ms: 1_700_000_540_010,
        });
        assert_eq!(
            wait_for_close_reason(&mut news).await,
            StreamCloseReason::Authentication
        );

        server.state().lock().ws_handler = None;
        let mut news2 = client.subscribe_news().await.expect("resub news2");
        auth.sign_out().await.unwrap();
        assert_eq!(
            wait_for_close_reason(&mut news2).await,
            StreamCloseReason::Authentication
        );

        sign_in(&auth).await;
        server.state().lock().ws_handler = Some(Arc::new(|_| WsAction::Ignore));
        let (r1, r2, r3) = tokio::join!(
            client.x_selections(),
            client.x_selections(),
            client.x_selections(),
        );
        let results = [r1, r2, r3];
        assert!(
            results
                .iter()
                .any(|r| matches!(r, Err(KytrixError::RateLimited)))
        );
        assert!(
            results
                .iter()
                .any(|r| matches!(r, Err(KytrixError::Timeout)))
        );

        server.state().lock().ws_handler = None;
        let mut news3 = client.subscribe_news().await.expect("news3");
        for bad_frame in [
            wire::ServerFrame::Push(wire::PushEvent::News(wire::NewsEvent::Item(
                wire::NewsItem {
                    id: "bad-url".to_owned(),
                    kind: wire::NewsKind::General,
                    source: wire::NewsSource::Telegram,
                    channel: None,
                    title: None,
                    content: "bad".to_owned(),
                    url: Some("javascript:alert(1)".to_owned()),
                    published_at_ms: 1_700_000_000_000,
                },
            ))),
            wire::ServerFrame::SessionState(sample_session_state(
                "BAD-UUID",
                "Alice",
                wire::PlanCode::Pro,
            )),
            wire::ServerFrame::AuthChallenge {
                nonce: "bad".to_owned(),
                expires_at_ms: 1_000,
            },
        ] {
            let conns_before = server.ws_connection_count();
            server.push_server_frame(bad_frame);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while server.ws_connection_count() <= conns_before {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        server.state().lock().default_user_id =
            SmolStr::new_static("99999999-2222-3333-4444-555555555555");
        sign_in(&auth).await;
        assert_eq!(
            wait_for_close_reason(&mut news3).await,
            StreamCloseReason::Authentication
        );

        server.state().lock().default_user_id =
            SmolStr::new_static("11111111-2222-3333-4444-555555555555");
        sign_in(&auth).await;
        let mut news4 = client.subscribe_news().await.expect("news4");
        server.state().lock().ws_reject_connect_count = 1;
        server.close_ws_connections();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::News(
                wire::NewsEvent::Item(wire::NewsItem {
                    id: "after-reject".to_owned(),
                    kind: wire::NewsKind::General,
                    source: wire::NewsSource::Telegram,
                    channel: None,
                    title: None,
                    content: "ok".to_owned(),
                    url: None,
                    published_at_ms: 1_700_000_000_000,
                }),
            )));
            if let Ok(Some(StreamEvent::Item(_))) =
                tokio::time::timeout(Duration::from_millis(40), news4.recv()).await
            {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
        }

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
            write_client.x_selections().await,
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
            read_client.x_selections().await,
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
            ping_client.x_selections().await,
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
            let mut buf = bitcode::Buffer::new();
            if let Ok(req) = decode_client_frame_with(data.as_ref(), &mut buf) {
                let id = req.id;
                if let WsAction::Reply(result) = default_ws_action(req) {
                    let bytes = encode_server_frame_into(
                        &wire::ServerFrame::Response { id, result },
                        &mut buf,
                    );
                    let _ = incoming_tx.send(WsMessage::Binary(bytes));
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
                pong_timeout: Duration::from_secs(2),
                ..KytrixClientConfig::default()
            },
            Arc::new(|| 1_700_000_000i64),
            connector,
        );
        let mut ws_metrics_rx = client.subscribe_ws_metrics();

        let selections = client.x_selections().await.expect("x selections");
        assert_eq!(selections.len(), 1);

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

        tokio::time::sleep(Duration::from_millis(20)).await;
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

        let mut buf = bitcode::Buffer::new();
        let news_bytes = encode_server_frame_into(
            &wire::ServerFrame::Push(wire::PushEvent::News(wire::NewsEvent::Item(
                wire::NewsItem {
                    id: "keep-id".to_owned(),
                    kind: wire::NewsKind::Crypto,
                    source: wire::NewsSource::Telegram,
                    channel: None,
                    title: None,
                    content: "keep-streaming".to_owned(),
                    url: None,
                    published_at_ms: 1_700_000_000_000,
                },
            ))),
            &mut buf,
        );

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
        let NewsEvent::Item(item) = next_item(&mut news).await else {
            panic!("expected news item");
        };
        assert_eq!(item.content.as_str(), "keep-streaming");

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
            .x_selections()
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
            .x_selections()
            .await
            .expect("unrelated route switch to Http keeps connection alive");
        assert_eq!(system_provider.resolve_calls(), resolve_calls_after_connect);
        assert_eq!(server.ws_connection_count(), 1);

        server.push_server_frame(wire::ServerFrame::Push(wire::PushEvent::News(
            wire::NewsEvent::Item(wire::NewsItem {
                id: "iso-1".to_owned(),
                kind: wire::NewsKind::Crypto,
                source: wire::NewsSource::Telegram,
                channel: None,
                title: None,
                content: "isolated-live".to_owned(),
                url: None,
                published_at_ms: 1_700_000_001_000,
            }),
        )));
        let NewsEvent::Item(item) = next_item(&mut news_stream).await else {
            panic!("expected news item");
        };
        assert_eq!(item.content.as_str(), "isolated-live");

        system_provider.set_fingerprint(2);
        assert!(transport.router().refresh_system_proxy());
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = client
            .x_selections()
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
            .x_selections()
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
            .x_selections()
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
            let mut buf = bitcode::Buffer::new();
            if let Ok(req) = decode_client_frame_with(data.as_ref(), &mut buf) {
                let id = req.id;
                if let WsAction::Reply(result) = default_ws_action(req) {
                    let bytes = encode_server_frame_into(
                        &wire::ServerFrame::Response { id, result },
                        &mut buf,
                    );
                    let _ = incoming_tx.send(WsMessage::Binary(bytes));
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

struct FailingSystemProxy;

impl SystemProxyProvider for FailingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        Err(TransportError::SystemProxy {
            reason: SmolStr::new_static("simulated system proxy lookup failure"),
        })
    }

    fn fingerprint(&self) -> u64 {
        1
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
            failing_client.x_selections().await,
            Err(KytrixError::Network { .. })
        ));
        failing_client.shutdown();
    });
}
