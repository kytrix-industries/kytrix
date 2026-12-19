use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use config::{
    hub::VenuesSnapshot,
    schema::{BinanceSpotHttpOrigin, BinanceSpotWsOrigin, VenueSettings},
    secret::InMemorySecretStore,
};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use futures::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use market_model::{
    error::MarketError,
    instrument::{InstrumentKind, ListingKey, ListingStatus, QuantityKind},
    market::{
        Adjustment, CandleQuery, OrderBookLevel, OrderBookUpdate, PositionSide,
        StatisticsTimeFrame, StatsQuery, TimeFrame, TradeSide,
    },
    venue::{BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{MarketFeedAdapter, PerpStatsAdapter, VenueAdapter, VenueContext, VenueProbeTarget},
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::RwLock;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{broadcast, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    ws::WsMessage,
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::BinanceAdapter,
    dto::{KlineRowDto, RestTickerDto},
    endpoints::{
        BINANCE_ROUTE_KEY, BinanceEndpoints, BinanceScope, CatalogIndex, WsChannelKind,
        binance_interval, depth_request_limit, lowercase_symbol, normalize_cold_start_symbol,
        resolve_http_origin, resolve_listing, resolve_ws_endpoint,
    },
    http::{
        map_http_error, map_transport_error, parse_levels, parse_opt_non_negative,
        parse_req_non_negative, parse_req_positive, sort_levels,
    },
    rest::{map_listing_status, parse_candle_row, parse_ticker},
    ws::{
        DepthAction, DepthSyncEngine, build_ws_command, parse_ws_depth, parse_ws_force_order,
        parse_ws_kline, parse_ws_ticker, parse_ws_trade,
    },
};

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
}

fn perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP)
}

fn spot_btc() -> ListingKey {
    ListingKey::new(spot_route(), "BTC/USDT")
}

fn perp_btc() -> ListingKey {
    ListingKey::new(perp_route(), "BTC/USDT:USDT")
}

fn make_ctx(settings: VenueSettings, reconnect: ReconnectPolicy) -> VenueContext {
    let runtime = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        runtime.clone(),
        Arc::clone(&transport),
        reconnect,
    ));
    let (_, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        settings,
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    VenueContext {
        runtime,
        transport,
        ws_pool,
        venues_config,
        secrets: Arc::new(InMemorySecretStore::new()),
    }
}

fn fast_reconnect() -> ReconnectPolicy {
    ReconnectPolicy {
        initial_delay: Duration::from_millis(15),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(5),
    }
}

async fn spawn_http_server<F>(handler: F) -> SocketAddr
where
    F: Fn(&str, &str) -> (StatusCode, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let handler = Arc::clone(&handler);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().unwrap_or("").to_owned();
                                let (status, body) = handler(&path, &query);
                                Ok::<_, hyper::Error>(
                                    Response::builder()
                                        .status(status)
                                        .header("content-type", "application/json")
                                        .body(body)
                                        .unwrap(),
                                )
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

struct WsServerHarness {
    addr: SocketAddr,
    connections: Arc<AtomicU32>,
    received_commands: Arc<Mutex<Vec<(String, String)>>>,
    outbound: broadcast::Sender<(String, ServerDirective)>,
}

#[derive(Clone)]
enum ServerDirective {
    Text(String),
    Binary(Vec<u8>),
    DropConnection,
}

impl WsServerHarness {
    fn send(&self, path: &str, directive: ServerDirective) {
        let _ = self.outbound.send((path.to_owned(), directive));
    }
}

async fn spawn_ws_server<H>(http_handler: H) -> WsServerHarness
where
    H: Fn(&str, &str) -> (StatusCode, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicU32::new(0));
    let received_commands: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, _) = broadcast::channel::<(String, ServerDirective)>(128);
    let http_handler = Arc::new(http_handler);

    let conns_clone = Arc::clone(&connections);
    let cmds_clone = Arc::clone(&received_commands);
    let tx_clone = tx.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let conns = Arc::clone(&conns_clone);
            let cmds = Arc::clone(&cmds_clone);
            let tx = tx_clone.clone();
            let http_handler = Arc::clone(&http_handler);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let conns = Arc::clone(&conns);
                            let cmds = Arc::clone(&cmds);
                            let tx = tx.clone();
                            let http_handler = Arc::clone(&http_handler);
                            async move {
                                let is_upgrade = req
                                    .headers()
                                    .get("upgrade")
                                    .and_then(|v| v.to_str().ok())
                                    .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
                                if !is_upgrade {
                                    let path = req.uri().path().to_owned();
                                    let query = req.uri().query().unwrap_or("").to_owned();
                                    let (status, body) = http_handler(&path, &query);
                                    return Ok::<_, hyper::Error>(
                                        Response::builder()
                                            .status(status)
                                            .header("content-type", "application/json")
                                            .body(body)
                                            .unwrap(),
                                    );
                                }
                                let path = req.uri().path().to_owned();
                                conns.fetch_add(1, Ordering::SeqCst);
                                let mut rx = tx.subscribe();
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    loop {
                                        tokio::select! {
                                            biased;
                                            directive = rx.recv() => {
                                                match directive {
                                                    Ok((target, ServerDirective::Text(t))) if target == path => {
                                                        if ws.send(Frame::text(Bytes::from(t))).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Ok((target, ServerDirective::Binary(b))) if target == path => {
                                                        if ws.send(Frame::binary(Bytes::from(b))).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Ok((target, ServerDirective::DropConnection)) if target == path => {
                                                        let _ = ws.send(Frame::close(yawc::close::CloseCode::Normal, [])).await;
                                                        break;
                                                    }
                                                    Ok(_) => {}
                                                    Err(_) => break,
                                                }
                                            }
                                            frame = ws.next() => {
                                                let Some(frame) = frame else {
                                                    break;
                                                };
                                                match frame.opcode() {
                                                    OpCode::Text => {
                                                        let payload = String::from_utf8_lossy(frame.payload()).into_owned();
                                                        cmds.lock().unwrap().push((path.clone(), payload));
                                                        let _ = ws.send(Frame::text(Bytes::from_static(br#"{"result":null,"id":1}"#))).await;
                                                    }
                                                    OpCode::Ping => {
                                                        let _ = ws.send(Frame::pong(frame.into_payload())).await;
                                                    }
                                                    OpCode::Close => break,
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                });
                                let (parts, _) = resp.into_parts();
                                Ok::<_, hyper::Error>(Response::from_parts(parts, String::new()))
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    WsServerHarness {
        addr,
        connections,
        received_commands,
        outbound: tx,
    }
}

fn dummy_update(
    first_sequence: u64,
    last_sequence: u64,
    previous_sequence: Option<u64>,
) -> OrderBookUpdate {
    OrderBookUpdate {
        listing: spot_btc(),
        is_snapshot: false,
        first_sequence,
        last_sequence,
        previous_sequence,
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
        bids: Vec::new(),
        asks: Vec::new(),
    }
}

#[tokio::test]
async fn endpoints_origin_routing_and_metadata() {
    let ep = BinanceEndpoints::default();
    assert_eq!(ep.spot_http.as_str(), "https://api.binance.com");
    assert_eq!(ep.perp_http.as_str(), "https://fapi.binance.com");
    assert_eq!(ep.spot_ws.as_str(), "wss://stream.binance.com:9443");
    assert_eq!(ep.perp_ws.as_str(), "wss://fstream.binance.com");
    let ep_copy = ep.clone();
    assert_eq!(
        ep_copy,
        BinanceEndpoints {
            spot_http: SmolStr::new_static("https://api.binance.com"),
            perp_http: SmolStr::new_static("https://fapi.binance.com"),
            spot_ws: SmolStr::new_static("wss://stream.binance.com:9443"),
            perp_ws: SmolStr::new_static("wss://fstream.binance.com"),
        }
    );
    assert_eq!(ep_copy, ep);

    let adapter = BinanceAdapter::default();
    assert_eq!(adapter.venue_id(), VenueId::Binance);
    assert!(adapter.market_feed().is_some());
    assert!(adapter.perp_stats().is_some());
    assert!(adapter.prediction_feed().is_none());
    assert!(adapter.hyperliquid_wallet().is_none());

    let spot_tfs = adapter.supported_timeframes(&spot_route()).unwrap();
    assert_eq!(spot_tfs.len(), 16);
    assert_eq!(spot_tfs[0], TimeFrame::Second1);
    let perp_tfs = adapter.supported_timeframes(&perp_route()).unwrap();
    assert_eq!(perp_tfs.len(), 15);
    assert!(!perp_tfs.contains(&TimeFrame::Second1));

    let bad_venue = VenueRoute::new_static(VenueId::Okx, BINANCE_SPOT);
    let bad_scope = VenueRoute::new_static(VenueId::Binance, "coin-m");
    assert!(matches!(
        adapter.supported_timeframes(&bad_venue),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter.supported_timeframes(&bad_scope),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert_eq!(
        adapter.supported_adjustments(&spot_route()).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(
        adapter.supported_adjustments(&perp_route()).unwrap(),
        vec![Adjustment::None]
    );
    assert!(adapter.supported_adjustments(&bad_scope).is_err());

    assert_eq!(adapter.order_book_depth(&spot_route()).unwrap(), 5000);
    assert_eq!(adapter.order_book_depth(&perp_route()).unwrap(), 1000);
    assert!(adapter.order_book_depth(&bad_venue).is_err());

    for tf in &spot_tfs {
        assert_eq!(
            binance_interval(BinanceScope::Spot, *tf).unwrap(),
            tf.label()
        );
    }
    for tf in &perp_tfs {
        assert_eq!(
            binance_interval(BinanceScope::UsdMPerp, *tf).unwrap(),
            tf.label()
        );
    }
    assert!(matches!(
        binance_interval(BinanceScope::UsdMPerp, TimeFrame::Second1),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        binance_interval(BinanceScope::Spot, TimeFrame::Minute2),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert!(depth_request_limit(BinanceScope::Spot, 0).is_err());
    assert_eq!(depth_request_limit(BinanceScope::Spot, 50).unwrap(), 50);
    assert_eq!(depth_request_limit(BinanceScope::Spot, 9999).unwrap(), 5000);
    assert_eq!(depth_request_limit(BinanceScope::UsdMPerp, 1).unwrap(), 5);
    assert_eq!(depth_request_limit(BinanceScope::UsdMPerp, 15).unwrap(), 20);
    assert_eq!(
        depth_request_limit(BinanceScope::UsdMPerp, 100).unwrap(),
        100
    );
    assert_eq!(
        depth_request_limit(BinanceScope::UsdMPerp, 2500).unwrap(),
        1000
    );

    assert!(BinanceScope::require_perp(&bad_venue, CapabilityId::ForceOrder).is_err());
    assert!(BinanceScope::require_perp(&spot_route(), CapabilityId::ForceOrder).is_err());

    for (origin, expected) in [
        (BinanceSpotHttpOrigin::Api, "https://api.binance.com"),
        (BinanceSpotHttpOrigin::Api1, "https://api1.binance.com"),
        (BinanceSpotHttpOrigin::Api2, "https://api2.binance.com"),
        (BinanceSpotHttpOrigin::Api3, "https://api3.binance.com"),
        (BinanceSpotHttpOrigin::Api4, "https://api4.binance.com"),
    ] {
        let ctx = make_ctx(
            VenueSettings {
                binance_spot_http: origin,
                binance_spot_ws: BinanceSpotWsOrigin::Port443,
                ..VenueSettings::default()
            },
            fast_reconnect(),
        );
        assert_eq!(
            resolve_http_origin(None, &ctx, BinanceScope::Spot).as_str(),
            expected
        );
        assert_eq!(
            resolve_http_origin(None, &ctx, BinanceScope::UsdMPerp).as_str(),
            "https://fapi.binance.com"
        );
        assert_eq!(
            resolve_ws_endpoint(None, &ctx, BinanceScope::Spot, WsChannelKind::Market).unwrap(),
            (
                SmolStr::new_static("spot"),
                SmolStr::new_static("wss://stream.binance.com/ws")
            )
        );
    }

    let ctx_9443 = make_ctx(
        VenueSettings {
            binance_spot_ws: BinanceSpotWsOrigin::Port9443,
            ..VenueSettings::default()
        },
        fast_reconnect(),
    );
    assert_eq!(
        resolve_ws_endpoint(None, &ctx_9443, BinanceScope::Spot, WsChannelKind::Market).unwrap(),
        (
            SmolStr::new_static("spot"),
            SmolStr::new_static("wss://stream.binance.com:9443/ws")
        )
    );
    assert_eq!(
        resolve_ws_endpoint(
            None,
            &ctx_9443,
            BinanceScope::UsdMPerp,
            WsChannelKind::Market
        )
        .unwrap(),
        (
            SmolStr::new_static("usd-m-perp:market"),
            SmolStr::new_static("wss://fstream.binance.com/market/stream")
        )
    );
    assert_eq!(
        resolve_ws_endpoint(
            None,
            &ctx_9443,
            BinanceScope::UsdMPerp,
            WsChannelKind::Depth
        )
        .unwrap(),
        (
            SmolStr::new_static("usd-m-perp:public"),
            SmolStr::new_static("wss://fstream.binance.com/public/stream")
        )
    );

    let bad_ep = BinanceEndpoints {
        spot_http: SmolStr::new_static("not a url"),
        perp_http: SmolStr::new_static("not a url"),
        spot_ws: SmolStr::new_static("not a url"),
        perp_ws: SmolStr::new_static("not a url"),
    };
    assert!(
        resolve_ws_endpoint(
            Some(&bad_ep),
            &ctx_9443,
            BinanceScope::Spot,
            WsChannelKind::Market
        )
        .is_err()
    );
}

#[test]
fn symbol_normalization_and_catalog_index() {
    assert_eq!(
        normalize_cold_start_symbol(BinanceScope::Spot, "btc/usdt")
            .unwrap()
            .as_str(),
        "BTCUSDT"
    );
    assert_eq!(
        normalize_cold_start_symbol(BinanceScope::Spot, "kPEPE/USDT")
            .unwrap()
            .as_str(),
        "KPEPEUSDT"
    );
    assert_eq!(
        normalize_cold_start_symbol(BinanceScope::UsdMPerp, "btc/usdt:usdt")
            .unwrap()
            .as_str(),
        "BTCUSDT"
    );
    assert_eq!(
        normalize_cold_start_symbol(BinanceScope::UsdMPerp, "BTC/USD:BTC")
            .unwrap()
            .as_str(),
        "BTCUSD"
    );
    for bad_spot in [
        "BTCUSDT",
        "/USDT",
        "BTC/",
        "BTC/USDT:USDT",
        "BTC/USDT-261225",
        "A/B/C",
        "BTC /USDT",
        "BTC/US#T",
    ] {
        assert!(normalize_cold_start_symbol(BinanceScope::Spot, bad_spot).is_err());
    }
    for bad_perp in [
        "BTCUSDT",
        "BTC/USDT",
        "/USDT:USDT",
        "BTC/:USDT",
        "BTC/USDT:",
        "BTC/USDT:USDT-261225",
        "BTC/USDT:A:B",
        "BTC/USDT:U S",
    ] {
        assert!(normalize_cold_start_symbol(BinanceScope::UsdMPerp, bad_perp).is_err());
    }

    assert_eq!(lowercase_symbol("BTCUSDT").as_str(), "btcusdt");

    let bad_venue = VenueRoute::new_static(VenueId::Okx, BINANCE_SPOT);
    let catalog = RwLock::new(CatalogIndex::default());
    assert!(resolve_listing(&ListingKey::new(bad_venue, "BTC/USDT"), &catalog).is_err());
    assert!(resolve_listing(&ListingKey::new(spot_route(), ""), &catalog).is_err());
    assert!(resolve_listing(&ListingKey::new(spot_route(), "BTCUSDT"), &catalog).is_err());
    assert!(
        resolve_listing(&spot_btc(), &catalog)
            .is_ok_and(|(s, sym)| s == BinanceScope::Spot && sym == "BTCUSDT")
    );
    assert!(
        resolve_listing(&perp_btc(), &catalog)
            .is_ok_and(|(s, sym)| s == BinanceScope::UsdMPerp && sym == "BTCUSDT")
    );
    {
        let mut idx = catalog.write();
        idx.insert(spot_btc(), "btcusdt");
        idx.insert(perp_btc(), "btcusdt");
        assert_eq!(
            idx.resolve_native(&spot_route(), "btcusdt"),
            Some(spot_btc())
        );
        assert_eq!(
            idx.resolve_native(&perp_route(), "BTCUSDT"),
            Some(perp_btc())
        );
        assert_eq!(idx.resolve_native(&spot_route(), "UNKNOWN"), None);
    }
    assert!(
        resolve_listing(&spot_btc(), &catalog)
            .is_ok_and(|(s, sym)| s == BinanceScope::Spot && sym == "BTCUSDT")
    );
    assert!(
        resolve_listing(&perp_btc(), &catalog)
            .is_ok_and(|(s, sym)| s == BinanceScope::UsdMPerp && sym == "BTCUSDT")
    );
}

#[test]
fn http_and_transport_error_mapping() {
    assert_eq!(
        map_http_error(StatusCode::TOO_MANY_REQUESTS, b""),
        MarketError::RateLimited
    );
    assert_eq!(
        map_http_error(StatusCode::IM_A_TEAPOT, b""),
        MarketError::RateLimited
    );
    assert_eq!(
        map_http_error(
            StatusCode::BAD_REQUEST,
            br#"{"code":-1003,"msg":"Way too much request weight used"}"#
        ),
        MarketError::RateLimited
    );
    assert!(matches!(
        map_http_error(
            StatusCode::BAD_REQUEST,
            br#"{"code":-1001,"msg":"Internal error"}"#
        ),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    assert!(matches!(
        map_http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":-2010,"msg":"server failure"}"#
        ),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    assert!(matches!(
        map_http_error(
            StatusCode::BAD_REQUEST,
            br#"{"code":-1121,"msg":"Invalid symbol."}"#
        ),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        map_http_error(StatusCode::SERVICE_UNAVAILABLE, b"upstream down"),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    assert!(matches!(
        map_http_error(StatusCode::NOT_FOUND, b"not found"),
        MarketError::Protocol { .. }
    ));

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("timed out"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("eof"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));

    assert_eq!(map_listing_status("TRADING"), ListingStatus::Trading);
    assert_eq!(map_listing_status("PRE_TRADING"), ListingStatus::Scheduled);
    assert_eq!(
        map_listing_status("PENDING_TRADING"),
        ListingStatus::Scheduled
    );
    assert_eq!(map_listing_status("DELIVERING"), ListingStatus::Expired);
    assert_eq!(map_listing_status("DELIVERED"), ListingStatus::Expired);
    assert_eq!(map_listing_status("CLOSE"), ListingStatus::Expired);
    assert_eq!(map_listing_status("PRE_SETTLE"), ListingStatus::Settled);
    assert_eq!(map_listing_status("SETTLING"), ListingStatus::Settled);
    assert_eq!(map_listing_status("BREAK"), ListingStatus::Halted);
}

#[test]
fn rest_dto_and_decimal_parsing() {
    assert!(serde_json::from_slice::<KlineRowDto>(b"[]").is_err());
    assert!(serde_json::from_slice::<KlineRowDto>(br#"["bad"]"#).is_err());
    assert!(serde_json::from_slice::<KlineRowDto>(b"[1700000000000]").is_err());
    assert!(serde_json::from_slice::<KlineRowDto>(b"[1700000000000,123]").is_err());
    assert!(
        serde_json::from_slice::<KlineRowDto>(br#"[1700000000000,"1","1","1","1","1","bad"]"#)
            .is_err()
    );
    assert!(
        serde_json::from_slice::<KlineRowDto>(
            br#"[1700000000000,"1","1","1","1","1",1700000059999,123]"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_slice::<KlineRowDto>(
            br#"[1700000000000,"1","1","1","1","1",1700000059999,"10","#
        )
        .is_err()
    );
    assert!(serde_json::from_slice::<KlineRowDto>(b"{}").is_err());

    let short_row: KlineRowDto =
        serde_json::from_slice(br#"[1700000000000,"10","12","9","11","5"]"#).unwrap();
    assert_eq!(short_row.open_time.as_i64(), 1_700_000_000_000);
    assert!(short_row.close_time.is_none());
    assert!(short_row.quote_volume.is_none());

    let exact_boundary_row: KlineRowDto =
        serde_json::from_slice(br#"[1700000000000,"10","12","9","11","5",1700000059999,"55",10]"#)
            .unwrap();
    assert!(
        parse_candle_row(exact_boundary_row, 1_700_000_059_999)
            .unwrap()
            .is_closed
    );
    let open_candle_row: KlineRowDto =
        serde_json::from_slice(br#"[1700000000000,"10","12","9","11","5",1700000059999,"55",10]"#)
            .unwrap();
    assert!(
        !parse_candle_row(open_candle_row, 1_700_000_059_998)
            .unwrap()
            .is_closed
    );

    for bad_kline in [
        br#"[1700000000000,"bad","1","1","1","1"]"#.as_slice(),
        br#"[1700000000000,"1","bad","1","1","1"]"#.as_slice(),
        br#"[1700000000000,"1","1","bad","1","1"]"#.as_slice(),
        br#"[1700000000000,"1","1","1","bad","1"]"#.as_slice(),
        br#"[1700000000000,"1","1","1","1","bad"]"#.as_slice(),
        br#"[1700000000000,"1","1","1","1","1",1700000059999,"bad"]"#.as_slice(),
    ] {
        let row: KlineRowDto = serde_json::from_slice(bad_kline).unwrap();
        assert!(parse_candle_row(row, 1_800_000_000_000).is_err());
    }

    for bad_ticker in [
        r#"{"symbol":"BTCUSDT","openPrice":"bad","lastPrice":"1","volume":"1"}"#,
        r#"{"symbol":"BTCUSDT","openPrice":"1","highPrice":"bad","lastPrice":"1","volume":"1"}"#,
        r#"{"symbol":"BTCUSDT","openPrice":"1","lowPrice":"bad","lastPrice":"1","volume":"1"}"#,
        r#"{"symbol":"BTCUSDT","openPrice":"1","lastPrice":"bad","volume":"1"}"#,
        r#"{"symbol":"BTCUSDT","openPrice":"1","lastPrice":"1","volume":"bad"}"#,
        r#"{"symbol":"BTCUSDT","openPrice":"1","lastPrice":"1","volume":"1","quoteVolume":"bad"}"#,
    ] {
        let dto: RestTickerDto = serde_json::from_str(bad_ticker).unwrap();
        assert!(parse_ticker(spot_btc(), dto).is_err());
    }

    assert!(parse_req_non_negative("1.5", "v").is_ok());
    assert!(parse_req_non_negative("-1", "v").is_err());
    assert!(parse_req_positive("1.5", "p").is_ok());
    assert!(parse_req_positive("0", "p").is_err());
    assert_eq!(parse_opt_non_negative(None, "o").unwrap(), None);
    assert_eq!(
        parse_opt_non_negative(Some("2.5"), "o").unwrap(),
        Some(Decimal::new(25, 1))
    );
    assert!(parse_opt_non_negative(Some("bad"), "o").is_err());

    let raw_levels = vec![
        [SmolStr::new_static("100"), SmolStr::new_static("0")],
        [SmolStr::new_static("101"), SmolStr::new_static("2")],
    ];
    assert_eq!(parse_levels(&raw_levels, true).unwrap().len(), 1);
    assert_eq!(parse_levels(&raw_levels, false).unwrap().len(), 2);
    assert!(
        parse_levels(
            &[[SmolStr::new_static("0"), SmolStr::new_static("1")]],
            true
        )
        .is_err()
    );
    assert!(
        parse_levels(
            &[[SmolStr::new_static("10"), SmolStr::new_static("-1")]],
            true
        )
        .is_err()
    );

    let mut bids = vec![
        OrderBookLevel {
            price: Decimal::new(99, 0),
            quantity: Decimal::ONE,
        },
        OrderBookLevel {
            price: Decimal::new(100, 0),
            quantity: Decimal::ONE,
        },
    ];
    let mut asks = vec![
        OrderBookLevel {
            price: Decimal::new(102, 0),
            quantity: Decimal::ONE,
        },
        OrderBookLevel {
            price: Decimal::new(101, 0),
            quantity: Decimal::ONE,
        },
    ];
    sort_levels(&mut bids, &mut asks);
    assert_eq!(bids[0].price, Decimal::new(100, 0));
    assert_eq!(asks[0].price, Decimal::new(101, 0));

    let cmd = build_ws_command("SUBSCRIBE", "btcusdt@kline_1m", 7);
    assert_eq!(
        cmd,
        WsMessage::Text(SmolStr::new_static(
            r#"{"method":"SUBSCRIBE","params":["btcusdt@kline_1m"],"id":7}"#
        ))
    );
}

#[test]
fn ws_payload_decoding_and_malformed_frames() {
    let valid_kline = r#"{"e":"kline","k":{"s":"BTCUSDT","t":1700000000000,"i":"1m","o":"10","h":"12","l":"9","c":"11","v":"5","q":"55","x":true}}"#;
    let candle = parse_ws_kline(BinanceScope::Spot, valid_kline, "BTCUSDT", "1m").unwrap();
    assert_eq!(candle.close, Decimal::new(11, 0));
    assert_eq!(candle.quote_volume, Decimal::new(55, 0));
    assert!(candle.is_closed);

    let kline_no_q = r#"{"e":"kline","k":{"s":"BTCUSDT","t":1700000000000,"i":"1m","o":"10","h":"12","l":"9","c":"11","v":"5"}}"#;
    let c_no_q = parse_ws_kline(BinanceScope::Spot, kline_no_q, "BTCUSDT", "1m").unwrap();
    assert_eq!(c_no_q.quote_volume, Decimal::ZERO);
    assert!(!c_no_q.is_closed);

    let perp_kline = format!(r#"{{"stream":"btcusdt@kline_1m","data":{valid_kline}}}"#);
    assert!(parse_ws_kline(BinanceScope::UsdMPerp, &perp_kline, "BTCUSDT", "1m").is_some());
    assert!(
        parse_ws_kline(
            BinanceScope::UsdMPerp,
            r#"{"result":null}"#,
            "BTCUSDT",
            "1m"
        )
        .is_none()
    );
    assert!(
        parse_ws_kline(
            BinanceScope::Spot,
            r#"{"e":"other","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"1","h":"1","l":"1","c":"1","v":"1"}}"#,
            "BTCUSDT",
            "1m"
        )
        .is_none()
    );
    assert!(parse_ws_kline(BinanceScope::Spot, valid_kline, "ETHUSDT", "1m").is_none());
    assert!(parse_ws_kline(BinanceScope::Spot, valid_kline, "BTCUSDT", "5m").is_none());
    for bad in [
        r#"{"e":"kline","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"x","h":"1","l":"1","c":"1","v":"1"}}"#,
        r#"{"e":"kline","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"1","h":"x","l":"1","c":"1","v":"1"}}"#,
        r#"{"e":"kline","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"1","h":"1","l":"x","c":"1","v":"1"}}"#,
        r#"{"e":"kline","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"1","h":"1","l":"1","c":"x","v":"1"}}"#,
        r#"{"e":"kline","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"1","h":"1","l":"1","c":"1","v":"x"}}"#,
        r#"{"e":"kline","k":{"s":"BTCUSDT","t":1,"i":"1m","o":"1","h":"1","l":"1","c":"1","v":"1","q":"x"}}"#,
    ] {
        assert!(parse_ws_kline(BinanceScope::Spot, bad, "BTCUSDT", "1m").is_none());
    }

    let valid_trade_sell =
        r#"{"e":"aggTrade","a":10,"s":"BTCUSDT","p":"50000","q":"0.5","T":1700000000000,"m":true}"#;
    let valid_trade_buy = r#"{"e":"aggTrade","a":11,"s":"BTCUSDT","p":"50001","q":"0.2","T":1700000000001,"m":false}"#;
    let t_sell = parse_ws_trade(BinanceScope::Spot, valid_trade_sell, "BTCUSDT").unwrap();
    assert_eq!(t_sell.side, TradeSide::Sell);
    let t_buy = parse_ws_trade(
        BinanceScope::UsdMPerp,
        &format!(r#"{{"stream":"btcusdt@aggTrade","data":{valid_trade_buy}}}"#),
        "BTCUSDT",
    )
    .unwrap();
    assert_eq!(t_buy.side, TradeSide::Buy);
    assert!(parse_ws_trade(BinanceScope::UsdMPerp, r#"{"result":null}"#, "BTCUSDT").is_none());
    assert!(parse_ws_trade(BinanceScope::Spot, r#"{"result":null}"#, "BTCUSDT").is_none());
    assert!(
        parse_ws_trade(
            BinanceScope::Spot,
            r#"{"e":"trade","a":1,"s":"BTCUSDT","p":"1","q":"1","T":1,"m":false}"#,
            "BTCUSDT"
        )
        .is_none()
    );
    assert!(parse_ws_trade(BinanceScope::Spot, valid_trade_sell, "ETHUSDT").is_none());
    assert!(
        parse_ws_trade(
            BinanceScope::Spot,
            r#"{"e":"aggTrade","a":1,"s":"BTCUSDT","p":"0","q":"1","T":1,"m":false}"#,
            "BTCUSDT"
        )
        .is_none()
    );
    assert!(
        parse_ws_trade(
            BinanceScope::Spot,
            r#"{"e":"aggTrade","a":1,"s":"BTCUSDT","p":"1","q":"-1","T":1,"m":false}"#,
            "BTCUSDT"
        )
        .is_none()
    );

    let listing = spot_btc();
    let valid_ticker = r#"{"e":"24hrTicker","E":1700000000005,"s":"BTCUSDT","o":"49000","h":"51000","l":"48000","c":"50000","v":"100","q":"5000000"}"#;
    let tk = parse_ws_ticker(BinanceScope::Spot, valid_ticker, "BTCUSDT", &listing).unwrap();
    assert_eq!(tk.last, Decimal::new(50000, 0));
    assert_eq!(tk.high, Some(Decimal::new(51000, 0)));
    assert_eq!(tk.timestamp.as_i64(), 1_700_000_000_005);

    let min_ticker = r#"{"e":"24hrTicker","s":"BTCUSDT","o":"49000","c":"50000","v":"100"}"#;
    let mtk = parse_ws_ticker(BinanceScope::Spot, min_ticker, "BTCUSDT", &listing).unwrap();
    assert!(mtk.high.is_none());
    assert!(mtk.low.is_none());
    assert!(mtk.quote_volume.is_none());
    assert_eq!(mtk.timestamp, UnixMillis::ZERO);

    let perp_ticker_msg = format!(r#"{{"stream":"btcusdt@ticker","data":{valid_ticker}}}"#);
    assert!(
        parse_ws_ticker(
            BinanceScope::UsdMPerp,
            &perp_ticker_msg,
            "BTCUSDT",
            &listing
        )
        .is_some()
    );
    assert!(
        parse_ws_ticker(
            BinanceScope::UsdMPerp,
            r#"{"result":null}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(
        parse_ws_ticker(
            BinanceScope::Spot,
            r#"{"result":null}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(
        parse_ws_ticker(
            BinanceScope::Spot,
            r#"{"e":"other","s":"BTCUSDT","o":"1","c":"1","v":"1"}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(parse_ws_ticker(BinanceScope::Spot, valid_ticker, "ETHUSDT", &listing).is_none());
    for bad in [
        r#"{"e":"24hrTicker","s":"BTCUSDT","o":"x","c":"1","v":"1"}"#,
        r#"{"e":"24hrTicker","s":"BTCUSDT","o":"1","h":"x","c":"1","v":"1"}"#,
        r#"{"e":"24hrTicker","s":"BTCUSDT","o":"1","l":"x","c":"1","v":"1"}"#,
        r#"{"e":"24hrTicker","s":"BTCUSDT","o":"1","c":"x","v":"1"}"#,
        r#"{"e":"24hrTicker","s":"BTCUSDT","o":"1","c":"1","v":"x"}"#,
        r#"{"e":"24hrTicker","s":"BTCUSDT","o":"1","c":"1","v":"1","q":"x"}"#,
    ] {
        assert!(parse_ws_ticker(BinanceScope::Spot, bad, "BTCUSDT", &listing).is_none());
    }

    let p_route = perp_route();
    let eth_perp = ListingKey::new(p_route.clone(), "ETH/USDT:USDT");
    let mut fo_index = CatalogIndex::default();
    fo_index.insert(perp_btc(), "BTCUSDT");
    fo_index.insert(eth_perp.clone(), "ETHUSDT");
    let fo_sell = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000000000,"o":{"s":"BTCUSDT","S":"SELL","p":"49500","q":"1.2","T":1700000000000}}}"#;
    let fo_buy = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000000000,"o":{"s":"ETHUSDT","S":"BUY","p":"3000","q":"2","T":1700000000001}}}"#;
    let fo_unindexed = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000000000,"o":{"s":"SOLUSDT","S":"BUY","p":"150","q":"3","T":1700000000002}}}"#;
    let parsed_sell = parse_ws_force_order(fo_sell, &p_route, &fo_index).unwrap();
    assert_eq!(parsed_sell.position_side, PositionSide::Long);
    assert_eq!(parsed_sell.listing, perp_btc());
    let parsed_buy = parse_ws_force_order(fo_buy, &p_route, &fo_index).unwrap();
    assert_eq!(parsed_buy.position_side, PositionSide::Short);
    assert_eq!(parsed_buy.listing, eth_perp);
    assert!(parse_ws_force_order(fo_unindexed, &p_route, &fo_index).is_none());
    for bad in [
        r#"{"result":null}"#,
        r#"{"stream":"!forceOrder@arr","data":{"e":"other","o":{"s":"BTCUSDT","S":"SELL","p":"1","q":"1","T":1}}}"#,
        r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","o":{"s":"","S":"SELL","p":"1","q":"1","T":1}}}"#,
        r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","o":{"s":"BTCUSDT","S":"HOLD","p":"1","q":"1","T":1}}}"#,
        r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","o":{"s":"BTCUSDT","S":"SELL","p":"0","q":"1","T":1}}}"#,
        r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","o":{"s":"BTCUSDT","S":"SELL","p":"1","q":"-1","T":1}}}"#,
    ] {
        assert!(parse_ws_force_order(bad, &p_route, &fo_index).is_none());
    }

    let valid_depth = r#"{"e":"depthUpdate","E":1700000000000,"s":"BTCUSDT","U":101,"u":102,"b":[["100","1"],["101","2"]],"a":[["103","1"],["102","0"]]}"#;
    let du = parse_ws_depth(BinanceScope::Spot, valid_depth, "BTCUSDT", &listing).unwrap();
    assert_eq!(du.bids[0].price, Decimal::new(101, 0));
    assert_eq!(du.asks[0].price, Decimal::new(102, 0));
    assert_eq!(du.asks[0].quantity, Decimal::ZERO);
    assert!(
        parse_ws_depth(
            BinanceScope::Spot,
            r#"{"result":null}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(
        parse_ws_depth(
            BinanceScope::Spot,
            r#"{"e":"other","E":1,"s":"BTCUSDT","U":1,"u":2,"b":[],"a":[]}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(parse_ws_depth(BinanceScope::Spot, valid_depth, "ETHUSDT", &listing).is_none());
    assert!(
        parse_ws_depth(
            BinanceScope::Spot,
            r#"{"e":"depthUpdate","E":1,"s":"BTCUSDT","U":1,"u":2,"b":[["0","1"]],"a":[]}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(
        parse_ws_depth(
            BinanceScope::Spot,
            r#"{"e":"depthUpdate","E":1,"s":"BTCUSDT","U":1,"u":2,"b":[["1","-1"]],"a":[]}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
    assert!(
        parse_ws_depth(
            BinanceScope::Spot,
            r#"{"e":"depthUpdate","E":1,"s":"BTCUSDT","U":1,"u":2,"b":[],"a":[["0","1"]]}"#,
            "BTCUSDT",
            &listing
        )
        .is_none()
    );
}

#[test]
fn depth_sync_engine_state_transitions() {
    let mut spot_eng = DepthSyncEngine::new(BinanceScope::Spot, 100);
    assert!(matches!(
        spot_eng.apply(dummy_update(95, 100, None)),
        DepthAction::Ignore
    ));
    assert!(matches!(
        spot_eng.apply(dummy_update(102, 105, None)),
        DepthAction::Resync(_)
    ));
    assert!(matches!(
        spot_eng.apply(dummy_update(100, 102, None)),
        DepthAction::Emit(_)
    ));
    assert!(matches!(
        spot_eng.apply(dummy_update(101, 102, None)),
        DepthAction::Ignore
    ));
    assert!(matches!(
        spot_eng.apply(dummy_update(103, 105, None)),
        DepthAction::Emit(_)
    ));
    assert!(matches!(
        spot_eng.apply(dummy_update(107, 108, None)),
        DepthAction::Resync(_)
    ));

    let mut perp_eng = DepthSyncEngine::new(BinanceScope::UsdMPerp, 200);
    assert!(matches!(
        perp_eng.apply(dummy_update(195, 199, Some(194))),
        DepthAction::Ignore
    ));
    assert!(matches!(
        perp_eng.apply(dummy_update(205, 207, Some(204))),
        DepthAction::Resync(_)
    ));
    assert!(matches!(
        perp_eng.apply(dummy_update(201, 202, Some(200))),
        DepthAction::Emit(_)
    ));
    assert!(matches!(
        perp_eng.apply(dummy_update(201, 202, Some(200))),
        DepthAction::Ignore
    ));
    assert!(matches!(
        perp_eng.apply(dummy_update(203, 204, Some(202))),
        DepthAction::Emit(_)
    ));
    assert!(matches!(
        perp_eng.apply(dummy_update(205, 206, Some(999))),
        DepthAction::Resync(_)
    ));

    let mut perp_bridge = DepthSyncEngine::new(BinanceScope::UsdMPerp, 300);
    assert!(matches!(
        perp_bridge.apply(dummy_update(299, 301, Some(298))),
        DepthAction::Emit(_)
    ));
}

proptest! {
    #[test]
    fn proptest_symbol_normalization_and_catalog_roundtrip(
        base in "[A-Za-z0-9]{1,8}",
        quote in "[A-Za-z0-9]{1,8}",
        settle in "[A-Za-z0-9]{1,8}",
    ) {
        let spot_sym = format!("{base}/{quote}");
        let expected = format!("{}{}", base.to_ascii_uppercase(), quote.to_ascii_uppercase());
        let spot_norm = normalize_cold_start_symbol(BinanceScope::Spot, &spot_sym).unwrap();
        prop_assert_eq!(spot_norm.as_str(), expected.as_str());
        prop_assert!(normalize_cold_start_symbol(BinanceScope::UsdMPerp, &spot_sym).is_err());

        let perp_sym = format!("{base}/{quote}:{settle}");
        let perp_norm = normalize_cold_start_symbol(BinanceScope::UsdMPerp, &perp_sym).unwrap();
        prop_assert_eq!(perp_norm.as_str(), expected.as_str());
        prop_assert!(normalize_cold_start_symbol(BinanceScope::Spot, &perp_sym).is_err());

        let mut idx = CatalogIndex::default();
        let key = ListingKey::new(spot_route(), spot_sym);
        idx.insert(key.clone(), &expected.to_ascii_lowercase());
        prop_assert_eq!(idx.resolve_native(&spot_route(), &expected), Some(key));
    }

    #[test]
    fn proptest_depth_request_limit_tiers(depth in 1u16..=u16::MAX) {
        let spot = depth_request_limit(BinanceScope::Spot, depth).unwrap();
        prop_assert!(spot <= 5000);
        prop_assert_eq!(spot, depth.min(5000));

        let perp = depth_request_limit(BinanceScope::UsdMPerp, depth).unwrap();
        prop_assert!([5, 10, 20, 50, 100, 500, 1000].contains(&perp));
        prop_assert!(perp >= depth.min(1000));
    }

    #[test]
    fn proptest_rest_kline_and_ticker_parsing(
        open_ts in 0i64..=4_000_000_000_000i64,
        close_ts in 0i64..=4_000_000_000_000i64,
        now_ts in 0i64..=4_000_000_000_000i64,
        o_m in 1i64..=1_000_000i64,
        c_m in 1i64..=1_000_000i64,
        v_m in 0i64..=1_000_000i64,
        scale in 0u32..=6u32,
    ) {
        let open_dec = Decimal::from_i128_with_scale(i128::from(o_m), scale);
        let close_dec = Decimal::from_i128_with_scale(i128::from(c_m), scale);
        let vol_dec = Decimal::from_i128_with_scale(i128::from(v_m), scale);
        let json = format!(
            r#"[{open_ts},"{open_dec}","{open_dec}","{close_dec}","{close_dec}","{vol_dec}",{close_ts}]"#
        );
        let row: KlineRowDto = serde_json::from_str(&json).unwrap();
        let candle = parse_candle_row(row, now_ts).unwrap();
        prop_assert_eq!(candle.open_time.as_i64(), open_ts);
        prop_assert_eq!(candle.open, open_dec);
        prop_assert_eq!(candle.close, close_dec);
        prop_assert_eq!(candle.volume, vol_dec);
        prop_assert_eq!(candle.is_closed, close_ts <= now_ts);

        let ticker_json = format!(
            r#"{{"symbol":"BTCUSDT","openPrice":"{open_dec}","lastPrice":"{close_dec}","volume":"{vol_dec}","closeTime":{close_ts}}}"#
        );
        let dto: RestTickerDto = serde_json::from_str(&ticker_json).unwrap();
        let ticker = parse_ticker(spot_btc(), dto).unwrap();
        prop_assert_eq!(ticker.open, open_dec);
        prop_assert_eq!(ticker.last, close_dec);
        prop_assert_eq!(ticker.volume, vol_dec);
        prop_assert_eq!(ticker.timestamp.as_i64(), close_ts);
    }

    #[test]
    fn proptest_order_book_level_sorting_and_zero_drop(
        raw_bids in proptest::collection::vec((1u64..=100_000u64, 0u64..=1_000u64), 0..24),
        raw_asks in proptest::collection::vec((1u64..=100_000u64, 0u64..=1_000u64), 0..24),
    ) {
        let bid_pairs: Vec<[SmolStr; 2]> = raw_bids
            .iter()
            .map(|(p, q)| [SmolStr::new(p.to_string()), SmolStr::new(q.to_string())])
            .collect();
        let ask_pairs: Vec<[SmolStr; 2]> = raw_asks
            .iter()
            .map(|(p, q)| [SmolStr::new(p.to_string()), SmolStr::new(q.to_string())])
            .collect();
        let mut bids_kept = parse_levels(&bid_pairs, false).unwrap();
        let mut asks_kept = parse_levels(&ask_pairs, false).unwrap();
        prop_assert_eq!(bids_kept.len(), raw_bids.len());
        prop_assert_eq!(asks_kept.len(), raw_asks.len());

        let bids_nz = parse_levels(&bid_pairs, true).unwrap();
        let asks_nz = parse_levels(&ask_pairs, true).unwrap();
        prop_assert!(bids_nz.iter().all(|l| !l.quantity.is_zero()));
        prop_assert!(asks_nz.iter().all(|l| !l.quantity.is_zero()));

        sort_levels(&mut bids_kept, &mut asks_kept);
        for pair in bids_kept.windows(2) {
            prop_assert!(pair[0].price >= pair[1].price);
        }
        for pair in asks_kept.windows(2) {
            prop_assert!(pair[0].price <= pair[1].price);
        }
    }

    #[test]
    fn proptest_depth_sync_engine_sequence_invariants(
        snap_seq in 10u64..=10_000u64,
        span1 in 1u64..=20u64,
        span2 in 1u64..=20u64,
        gap in 2u64..=20u64,
    ) {
        let mut spot = DepthSyncEngine::new(BinanceScope::Spot, snap_seq);
        prop_assert!(matches!(
            spot.apply(dummy_update(snap_seq - 5, snap_seq, None)),
            DepthAction::Ignore
        ));
        let u1_end = snap_seq + span1;
        prop_assert!(matches!(
            spot.apply(dummy_update(snap_seq + 1, u1_end, None)),
            DepthAction::Emit(u) if u.last_sequence == u1_end
        ));
        let u2_end = u1_end + span2;
        prop_assert!(matches!(
            spot.apply(dummy_update(u1_end + 1, u2_end, None)),
            DepthAction::Emit(u) if u.last_sequence == u2_end
        ));
        prop_assert!(matches!(
            spot.apply(dummy_update(u2_end + gap, u2_end + gap + 1, None)),
            DepthAction::Resync(_)
        ));

        let mut perp = DepthSyncEngine::new(BinanceScope::UsdMPerp, snap_seq);
        prop_assert!(matches!(
            perp.apply(dummy_update(snap_seq - 5, snap_seq - 1, Some(snap_seq - 6))),
            DepthAction::Ignore
        ));
        prop_assert!(matches!(
            perp.apply(dummy_update(snap_seq + 1, u1_end, Some(snap_seq))),
            DepthAction::Emit(u) if u.last_sequence == u1_end
        ));
        prop_assert!(matches!(
            perp.apply(dummy_update(u1_end + 1, u2_end, Some(u1_end))),
            DepthAction::Emit(u) if u.last_sequence == u2_end
        ));
        prop_assert!(matches!(
            perp.apply(dummy_update(u2_end + 1, u2_end + 2, Some(u2_end + 99))),
            DepthAction::Resync(_)
        ));
    }
}

#[tokio::test]
async fn rest_catalog_and_market_feed_loopback() {
    let fail_mode = Arc::new(AtomicU32::new(0));
    let fail_clone = Arc::clone(&fail_mode);
    let last_query = Arc::new(Mutex::new(String::new()));
    let query_clone = Arc::clone(&last_query);

    let addr = spawn_http_server(move |path, query| {
        *query_clone.lock().unwrap() = format!("{path}?{query}");
        match fail_clone.load(Ordering::SeqCst) {
            1 => return (StatusCode::TOO_MANY_REQUESTS, String::new()),
            2 => return (StatusCode::OK, "not-json".to_owned()),
            3 => {
                return (
                    StatusCode::BAD_REQUEST,
                    r#"{"code":-1121,"msg":"Invalid symbol."}"#.to_owned(),
                );
            }
            4 => {
                return (
                    StatusCode::OK,
                    r#"[[1700000000000,"bad","1","1","1","1"]]"#.to_owned(),
                );
            }
            5 => {
                return (
                    StatusCode::OK,
                    r#"{"lastUpdateId":1,"bids":[["10","1"]],"asks":[["0","1"]]}"#.to_owned(),
                );
            }
            6 => {
                return (
                    StatusCode::OK,
                    r#"[{"id":1,"price":"10","qty":"bad","time":1,"isBuyerMaker":false}]"#
                        .to_owned(),
                );
            }
            7 => {
                return (
                    StatusCode::OK,
                    r#"{"symbol":"BTCUSDT","openPrice":"bad","lastPrice":"1","volume":"1"}"#
                        .to_owned(),
                );
            }
            8 => {
                return (
                    StatusCode::OK,
                    r#"[{"symbol":"BTCUSDT","openPrice":"bad","lastPrice":"1","volume":"1"}]"#
                        .to_owned(),
                );
            }
            9 => {
                return (
                    StatusCode::OK,
                    r#"{"lastUpdateId":1,"bids":[["0","1"]],"asks":[]}"#.to_owned(),
                );
            }
            10 => {
                return (
                    StatusCode::OK,
                    r#"[{"id":1,"price":"bad","qty":"1","time":1,"isBuyerMaker":false}]"#
                        .to_owned(),
                );
            }
            11 => return (StatusCode::SERVICE_UNAVAILABLE, "upstream down".to_owned()),
            _ => {}
        }

        match path {
            "/api/v3/exchangeInfo" => (
                StatusCode::OK,
                r#"{
                    "symbols":[
                        {"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.01"},{"filterType":"LOT_SIZE","stepSize":"0.00001"},{"filterType":"NOTIONAL"}]},
                        {"symbol":"ETHUSDT","status":"PRE_TRADING","baseAsset":"ETH","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]},
                        {"symbol":"OLDUSDT","status":"BREAK","baseAsset":"OLD","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"1"}]},
                        {"symbol":"","status":"TRADING","baseAsset":"X","quoteAsset":"USDT","filters":[]},
                        {"symbol":"NOBASE","status":"TRADING","baseAsset":"","quoteAsset":"USDT","filters":[]},
                        {"symbol":"NOQUOTE","status":"TRADING","baseAsset":"X","quoteAsset":"","filters":[]},
                        {"symbol":"NOFILTER","status":"TRADING","baseAsset":"N","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"}]},
                        {"symbol":"ZEROTICK","status":"TRADING","baseAsset":"Z","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0"},{"filterType":"LOT_SIZE","stepSize":"1"}]}
                    ]
                }"#
                .to_owned(),
            ),
            "/fapi/v1/exchangeInfo" => (
                StatusCode::OK,
                r#"{
                    "symbols":[
                        {"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","marginAsset":"USDT","contractType":"PERPETUAL","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]},
                        {"symbol":"XAUUSDT","status":"SETTLING","baseAsset":"XAU","quoteAsset":"USDT","marginAsset":"USDC","contractType":"TRADIFI_PERPETUAL","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.01"},{"filterType":"LOT_SIZE","stepSize":"0.01"}]},
                        {"symbol":"ETHUSDT","status":"TRADING","baseAsset":"ETH","quoteAsset":"USDT","marginAsset":"","contractType":"PERPETUAL","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.01"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]},
                        {"symbol":"BTCUSDT_260626","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","contractType":"CURRENT_QUARTER","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]},
                        {"symbol":"NOCT","status":"TRADING","baseAsset":"A","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]}
                    ]
                }"#
                .to_owned(),
            ),
            "/api/v3/klines" | "/fapi/v1/klines" => (
                StatusCode::OK,
                r#"[
                    [1700000000000,"50000.0","50500.0","49800.0","50200.0","12.5",1700000059999,"626000.0",42,"6.0","300000.0","0"],
                    [1700000060000,"50200.0","50600.0","50100.0","50400.0","8.0",9999999999999,"403200.0",20,"4.0","201600.0","0"],
                    [1700000120000,"50400.0","50500.0","50300.0","50450.0","3.0"]
                ]"#
                .to_owned(),
            ),
            "/api/v3/depth" | "/fapi/v1/depth" => (
                StatusCode::OK,
                r#"{
                    "lastUpdateId": 420,
                    "E": 1700000000123,
                    "bids": [["49999.0","1.5"],["50000.0","2.0"],["49998.0","0"]],
                    "asks": [["50002.0","3.0"],["50001.0","1.0"]]
                }"#
                .to_owned(),
            ),
            "/api/v3/trades" | "/fapi/v1/trades" => (
                StatusCode::OK,
                r#"[
                    {"id":100,"price":"50000.5","qty":"0.25","time":1700000000000,"isBuyerMaker":false},
                    {"id":101,"price":"50000.0","qty":"0.50","time":1700000000100,"isBuyerMaker":true}
                ]"#
                .to_owned(),
            ),
            "/api/v3/ticker/24hr" | "/fapi/v1/ticker/24hr" => {
                if query.contains("symbol=") {
                    (
                        StatusCode::OK,
                        r#"{"symbol":"BTCUSDT","openPrice":"49000","highPrice":"51000","lowPrice":"48500","lastPrice":"50200","volume":"1234.5","quoteVolume":"61725000","closeTime":1700000009000}"#
                            .to_owned(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        r#"[
                            {"symbol":"BTCUSDT","openPrice":"49000","lastPrice":"50200","volume":"100"},
                            {"symbol":"UNINDEXEDUSDT","openPrice":"10","lastPrice":"11","volume":"10"},
                            {"symbol":"ETHUSDT","openPrice":"2900","highPrice":"3100","lowPrice":"2800","lastPrice":"3050","volume":"500","quoteVolume":"1500000"}
                        ]"#
                        .to_owned(),
                    )
                }
            }
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    })
    .await;

    let base = format!("http://{addr}");
    let adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(&base),
        perp_http: SmolStr::new(&base),
        spot_ws: SmolStr::new(format!("ws://{addr}")),
        perp_ws: SmolStr::new(format!("ws://{addr}")),
    });
    let ctx = make_ctx(VenueSettings::default(), fast_reconnect());
    let cancel = CancellationToken::new();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(catalog.scopes.len(), 2);
    assert_eq!(catalog.listings.len(), 6);
    assert_eq!(catalog.listings[0].kind(), InstrumentKind::Spot);
    assert_eq!(catalog.listings[0].status, ListingStatus::Trading);
    assert_eq!(catalog.listings[0].settle(), None);
    assert_eq!(catalog.listings[0].description, None);
    assert_eq!(catalog.listings[0].key.symbol.as_str(), "BTC/USDT");
    assert_eq!(catalog.listings[0].unified_symbol(), "BTC/USDT");
    assert_eq!(catalog.listings[0].native_symbol.as_str(), "BTCUSDT");
    assert_eq!(catalog.listings[0].quantity_kind, QuantityKind::BaseUnits);
    assert_eq!(catalog.listings[1].status, ListingStatus::Scheduled);
    assert_eq!(catalog.listings[2].status, ListingStatus::Halted);
    assert_eq!(catalog.listings[3].kind(), InstrumentKind::Perpetual);
    assert_eq!(catalog.listings[3].settle(), Some("USDT"));
    assert_eq!(catalog.listings[3].key.symbol.as_str(), "BTC/USDT:USDT");
    assert_eq!(catalog.listings[3].unified_symbol(), "BTC/USDT:USDT");
    assert_eq!(catalog.listings[3].native_symbol.as_str(), "BTCUSDT");
    assert_eq!(catalog.listings[4].status, ListingStatus::Settled);
    assert_eq!(catalog.listings[4].settle(), Some("USDC"));
    assert_eq!(catalog.listings[4].unified_symbol(), "XAU/USDT:USDC");
    assert_eq!(catalog.listings[5].settle(), Some("USDT"));
    assert_eq!(catalog.listings[5].unified_symbol(), "ETH/USDT:USDT");

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &cancelled).await.unwrap_err(),
        MarketError::Cancelled
    );

    let spot_candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_btc(),
                timeframe: TimeFrame::Second1,
                adjustment: Adjustment::None,
                start: Some(UnixMillis::new(1_700_000_000_000).unwrap()),
                end: Some(UnixMillis::new(1_700_000_180_000).unwrap()),
                limit: 2000,
            },
        )
        .await
        .unwrap();
    assert_eq!(spot_candles.len(), 3);
    assert!(spot_candles[0].is_closed);
    assert_eq!(spot_candles[0].quote_volume, Decimal::new(6260000, 1));
    assert!(!spot_candles[1].is_closed);
    assert!(spot_candles[2].is_closed);
    assert_eq!(spot_candles[2].quote_volume, Decimal::ZERO);
    assert!(last_query.lock().unwrap().contains("limit=1000"));
    assert!(
        last_query
            .lock()
            .unwrap()
            .contains("startTime=1700000000000")
    );
    assert!(last_query.lock().unwrap().contains("endTime=1700000180000"));

    let perp_candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: perp_btc(),
                timeframe: TimeFrame::Hour1,
                adjustment: Adjustment::None,
                start: None,
                end: None,
                limit: 2000,
            },
        )
        .await
        .unwrap();
    assert_eq!(perp_candles.len(), 3);
    assert!(last_query.lock().unwrap().contains("/fapi/v1/klines"));
    assert!(last_query.lock().unwrap().contains("limit=1500"));

    let empty_candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_btc(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: None,
                end: None,
                limit: 0,
            },
        )
        .await
        .unwrap();
    assert!(empty_candles.is_empty());

    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_btc(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::Forward,
                    start: None,
                    end: None,
                    limit: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_btc(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: Some(UnixMillis::new(200).unwrap()),
                    end: Some(UnixMillis::new(100).unwrap()),
                    limit: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let spot_book = adapter.order_book(&ctx, spot_btc(), 1).await.unwrap();
    assert_eq!(spot_book.sequence, 420);
    assert_eq!(spot_book.bids.len(), 1);
    assert_eq!(spot_book.bids[0].price, Decimal::new(50000, 0));
    assert_eq!(spot_book.asks[0].price, Decimal::new(50001, 0));

    let perp_book = adapter.order_book(&ctx, perp_btc(), 12).await.unwrap();
    assert_eq!(perp_book.bids.len(), 2);
    assert!(last_query.lock().unwrap().contains("limit=20"));
    assert!(adapter.order_book(&ctx, spot_btc(), 0).await.is_err());

    let spot_trades = adapter.trades(&ctx, spot_btc(), 50).await.unwrap();
    assert_eq!(spot_trades.len(), 2);
    assert_eq!(spot_trades[0].side, TradeSide::Buy);
    assert_eq!(spot_trades[1].side, TradeSide::Sell);
    let perp_trades = adapter.trades(&ctx, perp_btc(), 50).await.unwrap();
    assert_eq!(perp_trades.len(), 2);
    assert!(
        adapter
            .trades(&ctx, spot_btc(), 0)
            .await
            .unwrap()
            .is_empty()
    );

    let single_ticker = adapter.ticker(&ctx, spot_btc()).await.unwrap();
    assert_eq!(single_ticker.last, Decimal::new(50200, 0));
    assert_eq!(single_ticker.timestamp.as_i64(), 1_700_000_009_000);
    let perp_ticker = adapter.ticker(&ctx, perp_btc()).await.unwrap();
    assert_eq!(perp_ticker.listing, perp_btc());

    let all_spot = adapter.all_tickers(&ctx, spot_route()).await.unwrap();
    assert_eq!(all_spot.len(), 2);
    assert_eq!(all_spot[0].listing, spot_btc());
    assert_eq!(
        all_spot[1].listing,
        ListingKey::new(spot_route(), "ETH/USDT")
    );
    assert!(all_spot[0].high.is_none());
    let all_perp = adapter.all_tickers(&ctx, perp_route()).await.unwrap();
    assert_eq!(all_perp.len(), 2);
    assert_eq!(all_perp[0].listing, perp_btc());
    assert_eq!(
        all_perp[1].listing,
        ListingKey::new(perp_route(), "ETH/USDT:USDT")
    );

    fail_mode.store(1, Ordering::SeqCst);
    assert_eq!(
        adapter.ticker(&ctx, spot_btc()).await.unwrap_err(),
        MarketError::RateLimited
    );
    assert_eq!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_btc(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                }
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert_eq!(
        adapter.trades(&ctx, spot_btc(), 5).await.unwrap_err(),
        MarketError::RateLimited
    );
    fail_mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        adapter.ticker(&ctx, spot_btc()).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(3, Ordering::SeqCst);
    assert!(matches!(
        adapter.all_tickers(&ctx, spot_route()).await,
        Err(MarketError::InvalidRequest { .. })
    ));
    fail_mode.store(4, Ordering::SeqCst);
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_btc(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                }
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(5, Ordering::SeqCst);
    assert!(matches!(
        adapter.order_book(&ctx, spot_btc(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(6, Ordering::SeqCst);
    assert!(matches!(
        adapter.trades(&ctx, spot_btc(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(7, Ordering::SeqCst);
    assert!(matches!(
        adapter.ticker(&ctx, spot_btc()).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(8, Ordering::SeqCst);
    assert!(matches!(
        adapter.all_tickers(&ctx, spot_route()).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(9, Ordering::SeqCst);
    assert!(matches!(
        adapter.order_book(&ctx, spot_btc(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(10, Ordering::SeqCst);
    assert!(matches!(
        adapter.trades(&ctx, spot_btc(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    fail_mode.store(11, Ordering::SeqCst);
    assert!(matches!(
        adapter.ticker(&ctx, spot_btc()).await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
}

#[tokio::test]
async fn rest_perp_stats_loopback_and_fault_matrix() {
    let single_mode = Arc::new(AtomicBool::new(false));
    let bad_mode = Arc::new(AtomicU32::new(0));
    let single_clone = Arc::clone(&single_mode);
    let bad_clone = Arc::clone(&bad_mode);

    let addr = spawn_http_server(move |path, _query| {
        let single = single_clone.load(Ordering::SeqCst);
        let bad = bad_clone.load(Ordering::SeqCst);
        if bad == 3 {
            return (StatusCode::TOO_MANY_REQUESTS, String::new());
        }
        match path {
            "/futures/data/openInterestHist" => {
                if bad == 1 {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"sumOpenInterest":"bad"}]"#.to_owned(),
                    )
                } else if bad == 2 {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"sumOpenInterest":"10","sumOpenInterestValue":"bad"}]"#.to_owned(),
                    )
                } else if single {
                    (
                        StatusCode::OK,
                        r#"{"timestamp":1700000000000,"sumOpenInterest":"100.5"}"#.to_owned(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"sumOpenInterest":"100.5","sumOpenInterestValue":"5025000.0"}]"#
                            .to_owned(),
                    )
                }
            }
            "/futures/data/topLongShortAccountRatio"
            | "/futures/data/topLongShortPositionRatio"
            | "/futures/data/globalLongShortAccountRatio" => {
                if bad == 1 {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"longShortRatio":"bad"}]"#.to_owned(),
                    )
                } else if single {
                    (
                        StatusCode::OK,
                        r#"{"timestamp":1700000000000,"longShortRatio":"1.25"}"#.to_owned(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"longShortRatio":"1.50"}]"#.to_owned(),
                    )
                }
            }
            "/futures/data/takerlongshortRatio" => {
                if bad == 1 {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"buyVol":"bad","sellVol":"1"}]"#.to_owned(),
                    )
                } else if bad == 2 {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"buyVol":"1","sellVol":"bad"}]"#.to_owned(),
                    )
                } else if single {
                    (
                        StatusCode::OK,
                        r#"{"timestamp":1700000000000,"buyVol":"40","sellVol":"60"}"#.to_owned(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        r#"[{"timestamp":1700000000000,"buyVol":"75.5","sellVol":"24.5"}]"#
                            .to_owned(),
                    )
                }
            }
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    })
    .await;

    let base = format!("http://{addr}");
    let adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(&base),
        perp_http: SmolStr::new(&base),
        spot_ws: SmolStr::new(format!("ws://{addr}")),
        perp_ws: SmolStr::new(format!("ws://{addr}")),
    });
    let ctx = make_ctx(VenueSettings::default(), fast_reconnect());

    for tf in StatisticsTimeFrame::ALL {
        let q = StatsQuery {
            listing: perp_btc(),
            timeframe: tf,
            limit: 10,
        };
        let oi = adapter.open_interest(&ctx, q).await.unwrap();
        assert_eq!(oi.len(), 1);
        assert_eq!(oi[0].quantity, Decimal::new(1005, 1));
        assert_eq!(oi[0].notional, Some(Decimal::new(50250000, 1)));
    }

    let q_perp = StatsQuery {
        listing: perp_btc(),
        timeframe: StatisticsTimeFrame::Hour1,
        limit: 10,
    };
    assert_eq!(
        adapter
            .top_trader_account_ratio(&ctx, q_perp.clone())
            .await
            .unwrap()[0]
            .ratio,
        Decimal::new(150, 2)
    );
    assert_eq!(
        adapter
            .top_trader_position_ratio(&ctx, q_perp.clone())
            .await
            .unwrap()[0]
            .ratio,
        Decimal::new(150, 2)
    );
    assert_eq!(
        adapter
            .long_short_account_ratio(&ctx, q_perp.clone())
            .await
            .unwrap()[0]
            .ratio,
        Decimal::new(150, 2)
    );
    let tv = adapter.taker_volume(&ctx, q_perp.clone()).await.unwrap();
    assert_eq!(tv[0].buy_volume, Decimal::new(755, 1));
    assert_eq!(tv[0].sell_volume, Decimal::new(245, 1));

    single_mode.store(true, Ordering::SeqCst);
    let oi_one = adapter.open_interest(&ctx, q_perp.clone()).await.unwrap();
    assert!(oi_one[0].notional.is_none());
    assert_eq!(
        adapter
            .long_short_account_ratio(&ctx, q_perp.clone())
            .await
            .unwrap()[0]
            .ratio,
        Decimal::new(125, 2)
    );
    assert_eq!(
        adapter.taker_volume(&ctx, q_perp.clone()).await.unwrap()[0].sell_volume,
        Decimal::new(60, 0)
    );

    let q_zero = StatsQuery {
        listing: perp_btc(),
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 0,
    };
    assert!(
        adapter
            .open_interest(&ctx, q_zero.clone())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        adapter
            .long_short_account_ratio(&ctx, q_zero.clone())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(adapter.taker_volume(&ctx, q_zero).await.unwrap().is_empty());

    let q_spot = StatsQuery {
        listing: spot_btc(),
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 10,
    };
    assert_eq!(
        adapter
            .open_interest(&ctx, q_spot.clone())
            .await
            .unwrap_err(),
        MarketError::UnsupportedCapability {
            route: spot_route(),
            capability: CapabilityId::OpenInterest,
        }
    );
    assert_eq!(
        adapter
            .top_trader_account_ratio(&ctx, q_spot.clone())
            .await
            .unwrap_err(),
        MarketError::UnsupportedCapability {
            route: spot_route(),
            capability: CapabilityId::TopTraderAccountRatio,
        }
    );
    assert_eq!(
        adapter
            .top_trader_position_ratio(&ctx, q_spot.clone())
            .await
            .unwrap_err(),
        MarketError::UnsupportedCapability {
            route: spot_route(),
            capability: CapabilityId::TopTraderPositionRatio,
        }
    );
    assert_eq!(
        adapter
            .long_short_account_ratio(&ctx, q_spot.clone())
            .await
            .unwrap_err(),
        MarketError::UnsupportedCapability {
            route: spot_route(),
            capability: CapabilityId::LongShortAccountRatio,
        }
    );
    assert_eq!(
        adapter.taker_volume(&ctx, q_spot).await.unwrap_err(),
        MarketError::UnsupportedCapability {
            route: spot_route(),
            capability: CapabilityId::TakerVolume,
        }
    );

    bad_mode.store(1, Ordering::SeqCst);
    assert!(matches!(
        adapter.open_interest(&ctx, q_perp.clone()).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter.long_short_account_ratio(&ctx, q_perp.clone()).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter.taker_volume(&ctx, q_perp.clone()).await,
        Err(MarketError::Protocol { .. })
    ));

    bad_mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        adapter.open_interest(&ctx, q_perp.clone()).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter.taker_volume(&ctx, q_perp.clone()).await,
        Err(MarketError::Protocol { .. })
    ));

    bad_mode.store(3, Ordering::SeqCst);
    assert_eq!(
        adapter
            .open_interest(&ctx, q_perp.clone())
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert_eq!(
        adapter
            .long_short_account_ratio(&ctx, q_perp.clone())
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert_eq!(
        adapter.taker_volume(&ctx, q_perp).await.unwrap_err(),
        MarketError::RateLimited
    );
}

#[tokio::test]
async fn ws_market_streams_fault_matrix_and_reconnect() {
    let harness = spawn_ws_server(|path, _| match path {
        "/api/v3/exchangeInfo" => (
            StatusCode::OK,
            r#"{"symbols":[{"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.01"},{"filterType":"LOT_SIZE","stepSize":"0.00001"}]}]}"#
                .to_owned(),
        ),
        "/fapi/v1/exchangeInfo" => (
            StatusCode::OK,
            r#"{"symbols":[{"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","marginAsset":"USDT","contractType":"PERPETUAL","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]}]}"#
                .to_owned(),
        ),
        _ => (StatusCode::NOT_FOUND, String::new()),
    })
    .await;
    let base_http = format!("http://{}", harness.addr);
    let base_ws = format!("ws://{}", harness.addr);
    let adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(&base_http),
        perp_http: SmolStr::new(&base_http),
        spot_ws: SmolStr::new(&base_ws),
        perp_ws: SmolStr::new(&base_ws),
    });
    let ctx = make_ctx(VenueSettings::default(), fast_reconnect());
    let _ = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    assert!(matches!(
        adapter
            .subscribe_candles(&ctx, spot_btc(), TimeFrame::Minute1, Adjustment::Forward)
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .subscribe_candles(&ctx, perp_btc(), TimeFrame::Second1, Adjustment::None)
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter.subscribe_force_orders(&ctx, spot_route()).await,
        Err(MarketError::UnsupportedCapability {
            capability: CapabilityId::ForceOrder,
            ..
        })
    ));

    let mut candle_stream = adapter
        .subscribe_candles(&ctx, spot_btc(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut trade_stream = adapter.subscribe_trades(&ctx, spot_btc()).await.unwrap();
    let mut ticker_stream = adapter.subscribe_ticker(&ctx, spot_btc()).await.unwrap();

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(harness.connections.load(Ordering::SeqCst), 1);

    harness.send("/ws", ServerDirective::Binary(vec![1, 2, 3]));
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"kline","k":{"s":"BTCUSDT","t":1700000000000,"i":"1m","o":"50000","h":"50100","l":"49900","c":"50050","v":"4.2","q":"210210","x":false}}"#
                .to_owned(),
        ),
    );
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"aggTrade","a":99,"s":"BTCUSDT","p":"50050","q":"0.1","T":1700000000500,"m":false}"#
                .to_owned(),
        ),
    );
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"24hrTicker","E":1700000000600,"s":"BTCUSDT","o":"49000","h":"51000","l":"48500","c":"50050","v":"100","q":"5000000"}"#
                .to_owned(),
        ),
    );

    let mut got_candle = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !got_candle {
        if let Ok(Some(StreamEvent::Item(c))) =
            tokio::time::timeout(Duration::from_millis(300), candle_stream.recv()).await
        {
            assert_eq!(c.close, Decimal::new(50050, 0));
            got_candle = true;
        }
    }
    assert!(got_candle);

    let mut got_trade = false;
    while tokio::time::Instant::now() < deadline && !got_trade {
        if let Ok(Some(StreamEvent::Item(t))) =
            tokio::time::timeout(Duration::from_millis(300), trade_stream.recv()).await
        {
            assert_eq!(t.id, 99);
            assert_eq!(t.side, TradeSide::Buy);
            got_trade = true;
        }
    }
    assert!(got_trade);

    let mut got_ticker = false;
    while tokio::time::Instant::now() < deadline && !got_ticker {
        if let Ok(Some(StreamEvent::Item(tk))) =
            tokio::time::timeout(Duration::from_millis(300), ticker_stream.recv()).await
        {
            assert_eq!(tk.last, Decimal::new(50050, 0));
            got_ticker = true;
        }
    }
    assert!(got_ticker);

    harness.send("/ws", ServerDirective::DropConnection);
    let mut saw_gap = false;
    let gap_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < gap_deadline && !saw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(300), candle_stream.recv()).await
        {
            saw_gap = true;
        }
    }
    assert!(saw_gap);

    drop(ticker_stream);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        harness
            .received_commands
            .lock()
            .unwrap()
            .iter()
            .any(|(p, body)| p == "/ws"
                && body.contains("UNSUBSCRIBE")
                && body.contains("btcusdt@ticker"))
    );

    let mut force_stream = adapter
        .subscribe_force_orders(&ctx, perp_route())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    harness.send(
        "/market/stream",
        ServerDirective::Text(
            r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000000900,"o":{"s":"UNINDEXEDUSDT","S":"BUY","p":"100","q":"1.0","T":1700000000900}}}"#
                .to_owned(),
        ),
    );
    harness.send(
        "/market/stream",
        ServerDirective::Text(
            r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000001000,"o":{"s":"BTCUSDT","S":"SELL","p":"49000","q":"2.5","T":1700000001000}}}"#
                .to_owned(),
        ),
    );
    let mut got_force = false;
    let fo_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < fo_deadline && !got_force {
        if let Ok(Some(StreamEvent::Item(fo))) =
            tokio::time::timeout(Duration::from_millis(300), force_stream.recv()).await
        {
            assert_eq!(fo.position_side, PositionSide::Long);
            assert_eq!(fo.listing, perp_btc());
            got_force = true;
        }
    }
    assert!(got_force);

    harness.send("/market/stream", ServerDirective::DropConnection);
    let mut saw_force_gap = false;
    let fg_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < fg_deadline && !saw_force_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(300), force_stream.recv()).await
        {
            saw_force_gap = true;
        }
    }
    assert!(saw_force_gap);

    ctx.ws_pool.close_all();
    let mut saw_closed = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline {
        match tokio::time::timeout(Duration::from_millis(300), trade_stream.recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(_)))) => saw_closed = true,
            Ok(None) => break,
            _ => {}
        }
    }
    assert!(saw_closed);
    drop(candle_stream);
    drop(force_stream);
}

#[tokio::test]
async fn ws_order_book_sync_gap_resync_and_failure_loopback() {
    let spot_snap_seq = Arc::new(AtomicU32::new(100));
    let perp_snap_seq = Arc::new(AtomicU32::new(200));
    let fail_perp_depth = Arc::new(AtomicBool::new(false));

    let s_seq = Arc::clone(&spot_snap_seq);
    let p_seq = Arc::clone(&perp_snap_seq);
    let fail_p = Arc::clone(&fail_perp_depth);

    let harness = spawn_ws_server(move |path, _| match path {
        "/api/v3/depth" => {
            let seq = s_seq.load(Ordering::SeqCst);
            (
                StatusCode::OK,
                format!(
                    r#"{{"lastUpdateId":{seq},"bids":[["50000","2.0"]],"asks":[["50001","1.5"]]}}"#
                ),
            )
        }
        "/fapi/v1/depth" => {
            if fail_p.load(Ordering::SeqCst) {
                return (StatusCode::INTERNAL_SERVER_ERROR, "err".to_owned());
            }
            let seq = p_seq.load(Ordering::SeqCst);
            (
                StatusCode::OK,
                format!(
                    r#"{{"lastUpdateId":{seq},"E":1700000000000,"bids":[["50000","2.0"]],"asks":[["50001","1.5"]]}}"#
                ),
            )
        }
        _ => (StatusCode::NOT_FOUND, String::new()),
    })
    .await;

    let base_http = format!("http://{}", harness.addr);
    let base_ws = format!("ws://{}", harness.addr);
    let adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(&base_http),
        perp_http: SmolStr::new(&base_http),
        spot_ws: SmolStr::new(&base_ws),
        perp_ws: SmolStr::new(&base_ws),
    });
    let ctx = make_ctx(VenueSettings::default(), fast_reconnect());

    assert!(
        adapter
            .subscribe_order_book(&ctx, spot_btc(), 0)
            .await
            .is_err()
    );

    let mut spot_book = adapter
        .subscribe_order_book(&ctx, spot_btc(), 10)
        .await
        .unwrap();
    let mut got_initial = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !got_initial {
        if let Ok(Some(StreamEvent::Item(u))) =
            tokio::time::timeout(Duration::from_millis(300), spot_book.recv()).await
        {
            assert!(u.is_snapshot);
            assert_eq!(u.last_sequence, 100);
            got_initial = true;
        }
    }
    assert!(got_initial);

    harness.send("/ws", ServerDirective::Binary(vec![9]));
    harness.send(
        "/ws",
        ServerDirective::Text(r#"{"result":null,"id":2}"#.to_owned()),
    );
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"depthUpdate","E":1700000000010,"s":"BTCUSDT","U":99,"u":100,"b":[["49999","1"]],"a":[]}"#
                .to_owned(),
        ),
    );
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"depthUpdate","E":1700000000020,"s":"BTCUSDT","U":101,"u":102,"b":[["50000","3.0"]],"a":[]}"#
                .to_owned(),
        ),
    );
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"depthUpdate","E":1700000000030,"s":"BTCUSDT","U":103,"u":104,"b":[],"a":[["50001","0"]]}"#
                .to_owned(),
        ),
    );

    let mut deltas = Vec::new();
    let d_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < d_deadline && deltas.len() < 2 {
        if let Ok(Some(StreamEvent::Item(u))) =
            tokio::time::timeout(Duration::from_millis(300), spot_book.recv()).await
        {
            assert!(!u.is_snapshot);
            deltas.push(u.last_sequence);
        }
    }
    assert_eq!(deltas, vec![102, 104]);

    spot_snap_seq.store(110, Ordering::SeqCst);
    harness.send(
        "/ws",
        ServerDirective::Text(
            r#"{"e":"depthUpdate","E":1700000000040,"s":"BTCUSDT","U":110,"u":112,"b":[["50002","1"]],"a":[]}"#
                .to_owned(),
        ),
    );

    let mut saw_gap = false;
    let mut saw_resync_snap = false;
    let mut saw_replayed = false;
    let r_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < r_deadline && !(saw_gap && saw_resync_snap && saw_replayed)
    {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(300), spot_book.recv()).await
        {
            match ev {
                StreamEvent::GapDetected => saw_gap = true,
                StreamEvent::Item(u) if u.is_snapshot && u.last_sequence == 110 => {
                    saw_resync_snap = true;
                }
                StreamEvent::Item(u) if !u.is_snapshot && u.last_sequence == 112 => {
                    saw_replayed = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_gap);
    assert!(saw_resync_snap);
    assert!(saw_replayed);

    spot_snap_seq.store(120, Ordering::SeqCst);
    harness.send("/ws", ServerDirective::DropConnection);
    let mut saw_reconnect_snap = false;
    let rc_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < rc_deadline && !saw_reconnect_snap {
        if let Ok(Some(StreamEvent::Item(u))) =
            tokio::time::timeout(Duration::from_millis(300), spot_book.recv()).await
            && u.is_snapshot
            && u.last_sequence == 120
        {
            saw_reconnect_snap = true;
        }
    }
    assert!(saw_reconnect_snap);
    drop(spot_book);
    tokio::time::sleep(Duration::from_millis(30)).await;

    fail_perp_depth.store(true, Ordering::SeqCst);
    assert!(
        adapter
            .subscribe_order_book(&ctx, perp_btc(), 10)
            .await
            .is_err()
    );

    fail_perp_depth.store(false, Ordering::SeqCst);
    let mut perp_book = adapter
        .subscribe_order_book(&ctx, perp_btc(), 10)
        .await
        .unwrap();
    let mut got_perp_init = false;
    let p_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < p_deadline && !got_perp_init {
        if let Ok(Some(StreamEvent::Item(u))) =
            tokio::time::timeout(Duration::from_millis(300), perp_book.recv()).await
        {
            assert!(u.is_snapshot);
            assert_eq!(u.last_sequence, 200);
            got_perp_init = true;
        }
    }
    assert!(got_perp_init);

    harness.send(
        "/public/stream",
        ServerDirective::Text(
            r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","E":1700000000100,"s":"BTCUSDT","U":199,"u":201,"pu":198,"b":[["50000","5"]],"a":[]}}"#
                .to_owned(),
        ),
    );
    let mut got_perp_delta = false;
    let pd_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < pd_deadline && !got_perp_delta {
        if let Ok(Some(StreamEvent::Item(u))) =
            tokio::time::timeout(Duration::from_millis(300), perp_book.recv()).await
            && !u.is_snapshot
            && u.last_sequence == 201
        {
            got_perp_delta = true;
        }
    }
    assert!(got_perp_delta);

    perp_snap_seq.store(220, Ordering::SeqCst);
    harness.send(
        "/public/stream",
        ServerDirective::Text(
            r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","E":1700000000200,"s":"BTCUSDT","U":210,"u":212,"pu":209,"b":[["50000","6"]],"a":[]}}"#
                .to_owned(),
        ),
    );
    let mut got_perp_resync = false;
    let pr_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < pr_deadline && !got_perp_resync {
        if let Ok(Some(StreamEvent::Item(u))) =
            tokio::time::timeout(Duration::from_millis(300), perp_book.recv()).await
            && u.is_snapshot
            && u.last_sequence == 220
        {
            got_perp_resync = true;
        }
    }
    assert!(got_perp_resync);

    fail_perp_depth.store(true, Ordering::SeqCst);
    harness.send(
        "/public/stream",
        ServerDirective::Text(
            r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","E":1700000000300,"s":"BTCUSDT","U":250,"u":255,"pu":249,"b":[["50000","7"]],"a":[]}}"#
                .to_owned(),
        ),
    );
    let mut saw_resync_failed = false;
    let rf_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < rf_deadline && !saw_resync_failed {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::ResyncFailed)))) =
            tokio::time::timeout(Duration::from_millis(300), perp_book.recv()).await
        {
            saw_resync_failed = true;
        }
    }
    assert!(saw_resync_failed);

    fail_perp_depth.store(false, Ordering::SeqCst);
    let mut perp_close_book = adapter
        .subscribe_order_book(&ctx, perp_btc(), 10)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    ctx.ws_pool.close_all();
    let mut saw_pool_closed = false;
    let pc_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < pc_deadline {
        match tokio::time::timeout(Duration::from_millis(300), perp_close_book.recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(_)))) => saw_pool_closed = true,
            Ok(None) => break,
            _ => {}
        }
    }
    assert!(saw_pool_closed);
}

#[tokio::test]
async fn endpoint_validation_transport_refusal_and_body_limit_errors() {
    let ctx = make_ctx(VenueSettings::default(), fast_reconnect());
    let cancel = CancellationToken::new();

    let bad_all = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new_static("not a url"),
        perp_http: SmolStr::new_static("not a url"),
        spot_ws: SmolStr::new_static("not a url"),
        perp_ws: SmolStr::new_static("not a url"),
    });
    assert!(bad_all.load_catalog(&ctx, &cancel).await.is_err());

    let bad_perp_only = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new_static("http://127.0.0.1:9"),
        perp_http: SmolStr::new_static("not a url"),
        spot_ws: SmolStr::new_static("ws://127.0.0.1:9"),
        perp_ws: SmolStr::new_static("not a url"),
    });
    assert!(bad_perp_only.load_catalog(&ctx, &cancel).await.is_err());

    let bad_listing = ListingKey::new(spot_route(), "BTCUSDT");
    let bad_perp_listing = ListingKey::new(perp_route(), "BTC/USDT:USDT-261225");
    let bad_route = VenueRoute::new_static(VenueId::Okx, BINANCE_SPOT);

    assert!(
        bad_all
            .candles(
                &ctx,
                CandleQuery {
                    listing: bad_listing.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                }
            )
            .await
            .is_err()
    );
    assert!(
        bad_all
            .candles(
                &ctx,
                CandleQuery {
                    listing: perp_btc(),
                    timeframe: TimeFrame::Second1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                }
            )
            .await
            .is_err()
    );
    assert!(
        bad_all
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_btc(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                }
            )
            .await
            .is_err()
    );
    assert!(
        bad_all
            .order_book(&ctx, bad_listing.clone(), 5)
            .await
            .is_err()
    );
    assert!(bad_all.order_book(&ctx, spot_btc(), 5).await.is_err());
    assert!(bad_all.trades(&ctx, bad_listing.clone(), 5).await.is_err());
    assert!(bad_all.trades(&ctx, spot_btc(), 5).await.is_err());
    assert!(bad_all.ticker(&ctx, bad_listing.clone()).await.is_err());
    assert!(bad_all.ticker(&ctx, spot_btc()).await.is_err());
    assert!(bad_all.all_tickers(&ctx, bad_route).await.is_err());
    assert!(bad_all.all_tickers(&ctx, spot_route()).await.is_err());

    assert!(
        bad_all
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: bad_perp_listing,
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                }
            )
            .await
            .is_err()
    );
    assert!(
        bad_all
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: perp_btc(),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                }
            )
            .await
            .is_err()
    );

    assert!(
        bad_all
            .subscribe_candles(
                &ctx,
                bad_listing.clone(),
                TimeFrame::Minute1,
                Adjustment::None
            )
            .await
            .is_err()
    );
    assert!(
        bad_all
            .subscribe_candles(&ctx, spot_btc(), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        bad_all
            .subscribe_trades(&ctx, bad_listing.clone())
            .await
            .is_err()
    );
    assert!(bad_all.subscribe_trades(&ctx, spot_btc()).await.is_err());
    assert!(
        bad_all
            .subscribe_ticker(&ctx, bad_listing.clone())
            .await
            .is_err()
    );
    assert!(bad_all.subscribe_ticker(&ctx, spot_btc()).await.is_err());
    assert!(
        bad_all
            .subscribe_force_orders(&ctx, perp_route())
            .await
            .is_err()
    );
    assert!(
        bad_all
            .subscribe_order_book(&ctx, bad_listing, 10)
            .await
            .is_err()
    );
    assert!(
        bad_all
            .subscribe_order_book(&ctx, spot_btc(), 10)
            .await
            .is_err()
    );

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unused_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let dead_ws = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(format!("http://{unused_addr}")),
        perp_http: SmolStr::new(format!("http://{unused_addr}")),
        spot_ws: SmolStr::new(format!("ws://{unused_addr}")),
        perp_ws: SmolStr::new(format!("ws://{unused_addr}")),
    });
    assert!(dead_ws.subscribe_trades(&ctx, spot_btc()).await.is_err());

    let big_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let big_addr = big_listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = big_listener.accept().await {
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 40000000\r\n\r\n")
                .await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let big_base = format!("http://{big_addr}");
    let big_adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(&big_base),
        perp_http: SmolStr::new(&big_base),
        spot_ws: SmolStr::new(format!("ws://{big_addr}")),
        perp_ws: SmolStr::new(format!("ws://{big_addr}")),
    });
    assert!(matches!(
        big_adapter.ticker(&ctx, spot_btc()).await,
        Err(MarketError::Network { .. })
    ));
}

#[tokio::test]
async fn disconnect_clears_catalog_and_resets_ws_id_without_blocking() {
    let harness = spawn_ws_server(|path, _| match path {
        "/api/v3/exchangeInfo" => (
            StatusCode::OK,
            r#"{
                "symbols":[
                    {"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.01"},{"filterType":"LOT_SIZE","stepSize":"0.00001"}]}
                ]
            }"#
            .to_owned(),
        ),
        "/fapi/v1/exchangeInfo" => (
            StatusCode::OK,
            r#"{
                "symbols":[
                    {"symbol":"BTCUSDT","status":"TRADING","baseAsset":"BTC","quoteAsset":"USDT","marginAsset":"USDT","contractType":"PERPETUAL","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"},{"filterType":"LOT_SIZE","stepSize":"0.001"}]}
                ]
            }"#
            .to_owned(),
        ),
        "/api/v3/ticker/24hr" => (
            StatusCode::OK,
            r#"[{"symbol":"BTCUSDT","openPrice":"50000","lastPrice":"50500","volume":"10"}]"#
                .to_owned(),
        ),
        _ => (StatusCode::NOT_FOUND, String::new()),
    })
    .await;

    let base_http = format!("http://{}", harness.addr);
    let base_ws = format!("ws://{}", harness.addr);
    let adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_http: SmolStr::new(&base_http),
        perp_http: SmolStr::new(&base_http),
        spot_ws: SmolStr::new(&base_ws),
        perp_ws: SmolStr::new(&base_ws),
    });
    let ctx = make_ctx(VenueSettings::default(), fast_reconnect());
    let cancel = CancellationToken::new();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    let loaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(loaded.listings.len(), 2);
    let tickers = adapter.all_tickers(&ctx, spot_route()).await.unwrap();
    assert_eq!(tickers.len(), 1);
    assert_eq!(tickers[0].listing, spot_btc());

    let trade_stream = adapter.subscribe_trades(&ctx, spot_btc()).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if !harness.received_commands.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let initial_cmds = harness.received_commands.lock().unwrap().clone();
    assert!(initial_cmds.iter().any(|(_, p)| p.contains(r#""id":1"#)));
    drop(trade_stream);
    tokio::time::sleep(Duration::from_millis(20)).await;

    adapter.disconnect();
    adapter.disconnect();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    harness.received_commands.lock().unwrap().clear();
    let trade_stream_after = adapter.subscribe_trades(&ctx, spot_btc()).await.unwrap();
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline2 {
        if !harness.received_commands.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let post_cmds = harness.received_commands.lock().unwrap().clone();
    assert!(post_cmds.iter().any(|(_, p)| p.contains(r#""id":1"#)));
    drop(trade_stream_after);

    let reloaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(reloaded.listings.len(), 2);
    assert_eq!(
        adapter.all_tickers(&ctx, spot_route()).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn probe_target_resolves_configured_and_override_endpoints() {
    let default_adapter = BinanceAdapter::new();
    let ctx_9443 = make_ctx(
        VenueSettings {
            binance_spot_ws: BinanceSpotWsOrigin::Port9443,
            ..VenueSettings::default()
        },
        fast_reconnect(),
    );
    assert_eq!(
        default_adapter.probe_target(&ctx_9443),
        Some(VenueProbeTarget {
            route_key: BINANCE_ROUTE_KEY,
            url: Url::parse("wss://stream.binance.com:9443").unwrap(),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BN"),
        })
    );

    let ctx_443 = make_ctx(
        VenueSettings {
            binance_spot_ws: BinanceSpotWsOrigin::Port443,
            ..VenueSettings::default()
        },
        fast_reconnect(),
    );
    assert_eq!(
        default_adapter.probe_target(&ctx_443),
        Some(VenueProbeTarget {
            route_key: BINANCE_ROUTE_KEY,
            url: Url::parse("wss://stream.binance.com:443").unwrap(),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BN"),
        })
    );

    let override_adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_ws: SmolStr::new_static("ws://127.0.0.1:9001"),
        ..BinanceEndpoints::default()
    });
    assert_eq!(
        override_adapter.probe_target(&ctx_9443),
        Some(VenueProbeTarget {
            route_key: BINANCE_ROUTE_KEY,
            url: Url::parse("ws://127.0.0.1:9001").unwrap(),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BN"),
        })
    );

    let bad_adapter = BinanceAdapter::with_endpoints(BinanceEndpoints {
        spot_ws: SmolStr::new_static("not a url"),
        ..BinanceEndpoints::default()
    });
    assert_eq!(bad_adapter.probe_target(&ctx_9443), None);
}
