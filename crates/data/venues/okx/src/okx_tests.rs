use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use config::{
    hub::VenuesSnapshot,
    schema::{OkxRegion, VenueSettings},
    secret::InMemorySecretStore,
};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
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
        Adjustment, CandleQuery, PositionSide, StatisticsTimeFrame, StatsQuery, TimeFrame,
        TradeSide,
    },
    ports::{CatalogReader, VenueDirectory},
    venue::{CapabilityId, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute, venue_descriptor},
};
use market_runtime::{
    adapter::{MarketFeedAdapter, PerpStatsAdapter, VenueAdapter, VenueContext, VenueProbeTarget},
    hub::MarketHub,
    ws_pool::{KeepaliveSpec, ReconnectPolicy, WsConnectionPool},
};
use parking_lot::RwLock;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::{Mutex, mpsc, watch},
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
    adapter::OkxAdapter,
    dto::{
        OkxInstrumentDto, OkxLiquidationDetailDto, OkxLiquidationDto, OkxRestBookDto, OkxTickerDto,
        OkxTradeDto, OkxWsBookDto,
    },
    endpoints::{
        CatalogIndex, OKX_EU_HTTP, OKX_EU_WS, OKX_GLOBAL_HTTP, OKX_GLOBAL_WS,
        OKX_ORDER_BOOK_MAX_DEPTH, OKX_ROUTE_KEY, OKX_US_AU_HTTP, OKX_US_AU_WS, OkxEndpoints,
        OkxScope, okx_bar, okx_heartbeat, okx_stats_period, parse_scope, require_swap_scope,
        resolve_listing_inst_id, resolve_swap_inst_id, scope_capabilities, validate_adjustment,
        validate_depth,
    },
    http::{
        decode_okx_envelope, fetch_okx_body, map_okx_code, map_transport_error, validate_okx_http,
    },
    parse::{
        parse_book_levels, parse_candle, parse_instrument, parse_liquidation,
        parse_open_interest_row, parse_ratio_row, parse_rest_book, parse_taker_volume_row,
        parse_ticker, parse_trade, parse_ws_book,
    },
    ws::{
        BookPumpConfig, BookStep, OkxBookTracker, OkxTextAction, OkxWsFilter, OkxWsTarget,
        classify_ws_text, connect_ws, drive_book_stream, drive_text_stream, subscribe_session,
    },
};

fn test_context(
    region: OkxRegion,
) -> (
    VenueContext,
    watch::Sender<Arc<VenuesSnapshot>>,
    Arc<TransportHub>,
) {
    let runtime = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        runtime.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(50),
            max_attempts: Some(3),
        },
    ));
    let settings = VenueSettings {
        okx_region: region,
        ..VenueSettings::default()
    };
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings,
        generation: 1,
        longbridge_credentials_generation: 1,
    }));
    let ctx = VenueContext {
        runtime,
        transport: Arc::clone(&transport),
        ws_pool,
        venues_config: venues_rx,
        secrets: Arc::new(InMemorySecretStore::new()),
    };
    (ctx, venues_tx, transport)
}

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Okx, OKX_SPOT)
}

fn swap_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Okx, OKX_SWAP)
}

fn spot_listing(sym: &str) -> ListingKey {
    ListingKey::new(spot_route(), sym)
}

fn swap_listing(sym: &str) -> ListingKey {
    ListingKey::new(swap_route(), sym)
}

fn s(val: &str) -> SmolStr {
    SmolStr::new(val)
}

fn d(val: &str) -> Decimal {
    Decimal::from_str_exact(val).unwrap()
}

fn base_spot_instrument() -> OkxInstrumentDto {
    OkxInstrumentDto {
        inst_id: s("BTC-USDT"),
        base_ccy: s("BTC"),
        quote_ccy: s("USDT"),
        settle_ccy: s(""),
        tick_sz: s("0.1"),
        lot_sz: s("0.0001"),
        ct_val: s(""),
        ct_mult: s(""),
        ct_type: s(""),
        uly: s(""),
        inst_family: s(""),
        state: s("live"),
    }
}

fn base_swap_instrument() -> OkxInstrumentDto {
    OkxInstrumentDto {
        inst_id: s("BTC-USDT-SWAP"),
        base_ccy: s(""),
        quote_ccy: s(""),
        settle_ccy: s("USDT"),
        tick_sz: s("0.1"),
        lot_sz: s("0.01"),
        ct_val: s("0.01"),
        ct_mult: s("1"),
        ct_type: s("linear"),
        uly: s("BTC-USDT"),
        inst_family: s("BTC-USDT"),
        state: s("live"),
    }
}

async fn spawn_okx_http_server(
    captured_queries: Arc<Mutex<Vec<String>>>,
    history_mode: Arc<AtomicUsize>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let queries = Arc::clone(&captured_queries);
            let mode = Arc::clone(&history_mode);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let queries = Arc::clone(&queries);
                            let mode = Arc::clone(&mode);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().unwrap_or("").to_owned();
                                if req.method() != http::Method::HEAD {
                                    queries.lock().await.push(format!("{path}?{query}"));
                                }

                                let (status, body) = match path.as_str() {
                                    "/api/v5/public/instruments" if query.contains("instType=SPOT") => (
                                        StatusCode::OK,
                                        r#"{"code":"0","msg":"","data":[
                                            {"instId":"BTC-USDT","baseCcy":"BTC","quoteCcy":"USDT","settleCcy":"","tickSz":"0.1","lotSz":"0.0001","state":"live"},
                                            {"instId":"DEAD-USDT","baseCcy":"DEAD","quoteCcy":"USDT","tickSz":"0.1","lotSz":"0.0001","state":"suspend"}
                                        ]}"#,
                                    ),
                                    "/api/v5/public/instruments" if query.contains("instType=SWAP") => (
                                        StatusCode::OK,
                                        r#"{"code":"0","msg":"","data":[
                                            {"instId":"BTC-USDT-SWAP","settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","ctVal":"0.01","ctMult":"1","ctType":"linear","uly":"BTC-USDT","instFamily":"BTC-USDT","state":"live"},
                                            {"instId":"BTC-USD-SWAP","settleCcy":"BTC","tickSz":"0.1","lotSz":"1","ctVal":"100","ctMult":"1","ctType":"inverse","uly":"BTC-USD","instFamily":"","state":"live"},
                                            {"instId":"BAD-SWAP","settleCcy":"USDT","tickSz":"0.1","lotSz":"1","ctVal":"1","ctMult":"2","ctType":"linear","uly":"BAD-USDT","instFamily":"BAD-USDT","state":"live"}
                                        ]}"#,
                                    ),
                                    "/api/v5/market/candles" => {
                                        if query.contains("instId=ERR-USDT") {
                                            (StatusCode::TOO_MANY_REQUESTS, r#"{"code":"50011","msg":"rate"}"#)
                                        } else if query.contains("instId=BADROW-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["bad","1","1","1","1","1","1","","1"]]}"#)
                                        } else if mode.load(Ordering::SeqCst) == 1 {
                                            (StatusCode::OK, r#"{"code":"0","data":[]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000060000","102","105","101","104","20","2040","","0"],
                                                    ["1700000000000","100","103","99","102","10","1010","1015","1"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/history-candles" => {
                                        if query.contains("instId=HISTERR-USDT") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "down")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1600000060000","51","52","50","51.5","5","255","","1"],
                                                    ["1600000000000","50","51","49","50.5","4","200","202","1"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/books" => {
                                        if query.contains("instId=EMPTY-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[]}"#)
                                        } else if query.contains("instId=ERR-USDT") {
                                            (StatusCode::BAD_GATEWAY, "bad gw")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[{
                                                    "seqId":9001,
                                                    "ts":"1700000000000",
                                                    "bids":[["100.5","2.5","0","3"]],
                                                    "asks":[["100.6","1.5","0","2"]]
                                                }]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/trades" => {
                                        if query.contains("instId=ERR-USDT") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[{"tradeId":"x","ts":"1700000000000","px":"1","sz":"1","side":"buy"}]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    {"tradeId":"202","ts":"1700000002000","px":"101.2","sz":"0.5","side":"sell"},
                                                    {"tradeId":"201","ts":"1700000001000","px":"101.0","sz":"1.2","side":"buy"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/ticker" => {
                                        if query.contains("instId=MISSING-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[]}"#)
                                        } else if query.contains("instId=ERR-USDT") {
                                            (StatusCode::BAD_GATEWAY, "err")
                                        } else if query.contains("instId=BTC-USDT-SWAP") {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[{
                                                    "instId":"BTC-USDT-SWAP","ts":"1700000000000",
                                                    "open24h":"50000","high24h":"52000","low24h":"49000",
                                                    "last":"51000","vol24h":"1000","volCcy24h":"10"
                                                }]}"#,
                                            )
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[{
                                                    "instId":"BTC-USDT","ts":"1700000000000",
                                                    "open24h":"50000","high24h":"","low24h":"",
                                                    "last":"51000","vol24h":"25","volCcy24h":"1275000"
                                                }]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/tickers" => {
                                        if mode.load(Ordering::SeqCst) == 2 {
                                            (StatusCode::SERVICE_UNAVAILABLE, "down")
                                        } else if query.contains("instType=SWAP") {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    {"instId":"BTC-USDT-SWAP","ts":"1700000000000","open24h":"100","high24h":"110","low24h":"90","last":"105","vol24h":"500","volCcy24h":"5"},
                                                    {"instId":"UNINDEXED-USDT-SWAP","ts":"1700000000000","open24h":"100","last":"105","vol24h":"500","volCcy24h":"5"},
                                                    {"instId":"BROKEN-SWAP","ts":"bad","open24h":"100","last":"105","vol24h":"500","volCcy24h":"5"}
                                                ]}"#,
                                            )
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    {"instId":"BTC-USDT","ts":"1700000000000","open24h":"100","high24h":"110","low24h":"90","last":"105","vol24h":"20","volCcy24h":"2100"},
                                                    {"instId":"UNINDEXED-USDT","ts":"1700000000000","open24h":"100","last":"105","vol24h":"20","volCcy24h":"2100"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/rubik/stat/contracts/open-interest-history" => {
                                        if query.contains("instId=ERR-USDT-SWAP") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT-SWAP") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["bad","1","2","3"]]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000600000","200","2.5","125000"],
                                                    ["1700000300000","180","2.0",""]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract-top-trader"
                                    | "/api/v5/rubik/stat/contracts/long-short-position-ratio-contract-top-trader"
                                    | "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract" => {
                                        if query.contains("instId=ERR-USDT-SWAP") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT-SWAP") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["1700000300000","bad"]]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000600000","1.45"],
                                                    ["1700000300000","1.25"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/rubik/stat/taker-volume-contract" => {
                                        if query.contains("instId=ERR-USDT-SWAP") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT-SWAP") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["1700000300000","bad","1"]]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000600000","120.5","250.25"],
                                                    ["1700000300000","90.0","110.0"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    _ => (StatusCode::NOT_FOUND, "not found"),
                                };

                                let resp = Response::builder()
                                    .status(status)
                                    .body(body.to_owned())
                                    .unwrap();
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

async fn spawn_truncated_http_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut req_buf = [0u8; 512];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut req_buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n{\"code\":\"0\"")
                .await;
            let _ = socket.shutdown().await;
        }
    });
    addr
}

type WsClients = Arc<Mutex<Vec<(String, mpsc::UnboundedSender<Frame>)>>>;

async fn spawn_okx_ws_server(
    received_frames: Arc<Mutex<Vec<(String, String)>>>,
) -> (SocketAddr, mpsc::UnboundedSender<(String, Frame)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<(String, Frame)>();
    let clients: WsClients = Arc::new(Mutex::new(Vec::new()));
    let clients_for_fanout = Arc::clone(&clients);

    tokio::spawn(async move {
        while let Some((target_path, frame)) = push_rx.recv().await {
            let mut guard = clients_for_fanout.lock().await;
            guard.retain(|(path, tx)| {
                if *path == target_path {
                    tx.send(frame.clone()).is_ok()
                } else {
                    !tx.is_closed()
                }
            });
        }
    });

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&received_frames);
            let clients = Arc::clone(&clients);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let rec = Arc::clone(&rec);
                            let clients = Arc::clone(&clients);
                            async move {
                                let path = req.uri().path().to_owned();
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Frame>();
                                    clients.lock().await.push((path.clone(), out_tx));
                                    loop {
                                        tokio::select! {
                                            Some(out_frame) = out_rx.recv() => {
                                                if ws.send(out_frame).await.is_err() {
                                                    break;
                                                }
                                            }
                                            incoming = ws.next() => {
                                                let Some(frame) = incoming else {
                                                    break;
                                                };
                                                match frame.opcode() {
                                                    OpCode::Text => {
                                                        let text = String::from_utf8_lossy(frame.payload()).into_owned();
                                                        rec.lock().await.push((path.clone(), text.clone()));
                                                        if text == "ping" {
                                                            let _ = ws.send(Frame::text("pong")).await;
                                                        }
                                                    }
                                                    OpCode::Close => break,
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    (addr, push_tx)
}

async fn wait_for_frame(
    frames: &Arc<Mutex<Vec<(String, String)>>>,
    path: &str,
    needle: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Some(found) = frames
            .lock()
            .await
            .iter()
            .find(|(p, msg)| p == path && msg.contains(needle))
            .map(|(_, msg)| msg.clone())
        {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for ws frame on {path} containing {needle}");
}

async fn next_item<T>(stream: &mut data_core::stream::DataStream<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), stream.recv()).await
            && let StreamEvent::Item(item) = ev
        {
            return item;
        }
    }
    panic!("timed out waiting for stream item");
}

#[tokio::test]
async fn endpoints_regions_routes_timeframes_and_validators() {
    let global = OkxEndpoints::for_region(OkxRegion::Global);
    assert_eq!(global.http_origin, OKX_GLOBAL_HTTP);
    assert_eq!(global.ws_origin, OKX_GLOBAL_WS);
    assert_eq!(global.ws_public_url(), "wss://ws.okx.com/ws/v5/public");
    assert_eq!(global.ws_business_url(), "wss://ws.okx.com/ws/v5/business");

    let us_au = OkxEndpoints::for_region(OkxRegion::UnitedStatesAustralia);
    assert_eq!(us_au.http_origin, OKX_US_AU_HTTP);
    assert_eq!(us_au.ws_origin, OKX_US_AU_WS);

    let eu = OkxEndpoints::for_region(OkxRegion::Europe);
    assert_eq!(eu.http_origin, OKX_EU_HTTP);
    assert_eq!(eu.ws_origin, OKX_EU_WS);

    let custom = OkxEndpoints::new("http://127.0.0.1:8080/", "ws://127.0.0.1:8080/");
    let custom_copy = custom.clone();
    assert_eq!(
        custom_copy,
        OkxEndpoints::new("http://127.0.0.1:8080/", "ws://127.0.0.1:8080/")
    );
    assert_ne!(custom_copy, global);
    assert_eq!(
        custom.http_url("/api/v5/test", &[]).unwrap().as_str(),
        "http://127.0.0.1:8080/api/v5/test"
    );
    assert_eq!(
        custom
            .http_url("/api/v5/test", &[("a", "1"), ("b", "2")])
            .unwrap()
            .as_str(),
        "http://127.0.0.1:8080/api/v5/test?a=1&b=2"
    );
    assert_eq!(custom.ws_public_url(), "ws://127.0.0.1:8080/ws/v5/public");
    assert_eq!(
        custom.ws_business_url(),
        "ws://127.0.0.1:8080/ws/v5/business"
    );

    let bad = OkxEndpoints::new("://bad-url", "://bad-ws");
    assert!(matches!(
        bad.http_url("/x", &[]),
        Err(MarketError::InvalidRequest { .. })
    ));

    let (ctx, venues_tx, _transport) = test_context(OkxRegion::Global);
    let default_adapter = OkxAdapter::default();
    assert_eq!(default_adapter.venue_id(), VenueId::Okx);
    assert!(default_adapter.market_feed().is_some());
    assert!(default_adapter.perp_stats().is_some());
    assert!(default_adapter.prediction_feed().is_none());
    assert!(default_adapter.hyperliquid_wallet().is_none());
    assert_eq!(default_adapter.resolve_endpoints(&ctx), global);

    for (region, expected) in [
        (OkxRegion::UnitedStatesAustralia, us_au),
        (OkxRegion::Europe, eu),
        (OkxRegion::Global, global),
    ] {
        venues_tx
            .send(Arc::new(VenuesSnapshot {
                settings: VenueSettings {
                    okx_region: region,
                    ..VenueSettings::default()
                },
                generation: 2,
                longbridge_credentials_generation: 1,
            }))
            .unwrap();
        assert_eq!(default_adapter.resolve_endpoints(&ctx), expected);
    }

    let injected = OkxAdapter::with_endpoints(custom.clone());
    assert_eq!(injected.resolve_endpoints(&ctx), custom);

    let desc = venue_descriptor(VenueId::Okx);
    assert_eq!(desc.scopes[0].scope, OKX_SPOT);
    assert_eq!(desc.scopes[1].scope, OKX_SWAP);
    assert_eq!(
        scope_capabilities(OkxScope::Spot),
        desc.scopes[0].capabilities
    );
    assert_eq!(
        scope_capabilities(OkxScope::Swap),
        desc.scopes[1].capabilities
    );

    let spot = spot_route();
    let swap = swap_route();
    let wrong_venue = VenueRoute::new_static(VenueId::Binance, OKX_SPOT);
    let wrong_scope = VenueRoute::new_static(VenueId::Okx, "margin");

    assert!(parse_scope(&spot).is_ok());
    assert!(parse_scope(&swap).is_ok());
    assert!(matches!(
        parse_scope(&wrong_venue),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        parse_scope(&wrong_scope),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert!(require_swap_scope(&swap, CapabilityId::ForceOrder).is_ok());
    assert_eq!(
        require_swap_scope(&spot, CapabilityId::ForceOrder),
        Err(MarketError::UnsupportedCapability {
            route: spot.clone(),
            capability: CapabilityId::ForceOrder,
        })
    );
    assert!(require_swap_scope(&wrong_venue, CapabilityId::ForceOrder).is_err());

    assert_eq!(
        default_adapter.supported_timeframes(&spot).unwrap().len(),
        16
    );
    assert_eq!(
        default_adapter.supported_timeframes(&swap).unwrap().len(),
        16
    );
    assert!(default_adapter.supported_timeframes(&wrong_scope).is_err());

    assert_eq!(
        default_adapter.supported_adjustments(&spot).unwrap(),
        vec![Adjustment::None]
    );
    assert!(default_adapter.supported_adjustments(&wrong_venue).is_err());

    assert_eq!(
        default_adapter.order_book_depth(&spot).unwrap(),
        OKX_ORDER_BOOK_MAX_DEPTH
    );
    assert!(default_adapter.order_book_depth(&wrong_scope).is_err());

    assert!(validate_adjustment(Adjustment::None).is_ok());
    assert!(validate_adjustment(Adjustment::Forward).is_err());

    assert!(validate_depth(0).is_err());
    assert_eq!(validate_depth(5).unwrap(), 5);
    assert_eq!(validate_depth(999).unwrap(), 400);

    let expected_bars = [
        (TimeFrame::Minute1, "1m"),
        (TimeFrame::Minute3, "3m"),
        (TimeFrame::Minute5, "5m"),
        (TimeFrame::Minute15, "15m"),
        (TimeFrame::Minute30, "30m"),
        (TimeFrame::Hour1, "1H"),
        (TimeFrame::Hour2, "2H"),
        (TimeFrame::Hour4, "4H"),
        (TimeFrame::Hour6, "6H"),
        (TimeFrame::Hour12, "12H"),
        (TimeFrame::Day1, "1D"),
        (TimeFrame::Day2, "2D"),
        (TimeFrame::Day3, "3D"),
        (TimeFrame::Week1, "1W"),
        (TimeFrame::Month1, "1M"),
        (TimeFrame::Month3, "3M"),
    ];
    for (tf, bar) in expected_bars {
        assert_eq!(okx_bar(tf).unwrap(), bar);
    }
    assert!(okx_bar(TimeFrame::Second1).is_err());
    assert!(okx_bar(TimeFrame::Hour8).is_err());
    assert!(okx_bar(TimeFrame::Quarter1).is_err());

    let expected_periods = [
        (StatisticsTimeFrame::Minute5, "5m"),
        (StatisticsTimeFrame::Minute15, "15m"),
        (StatisticsTimeFrame::Minute30, "30m"),
        (StatisticsTimeFrame::Hour1, "1H"),
        (StatisticsTimeFrame::Hour2, "2H"),
        (StatisticsTimeFrame::Hour4, "4H"),
        (StatisticsTimeFrame::Hour6, "6H"),
        (StatisticsTimeFrame::Hour12, "12H"),
        (StatisticsTimeFrame::Day1, "1D"),
    ];
    for (tf, period) in expected_periods {
        assert_eq!(okx_stats_period(tf), period);
    }

    let hb: KeepaliveSpec = okx_heartbeat();
    assert_eq!(hb.interval, Duration::from_secs(20));
    assert!(!hb.send_while_active);
    assert_eq!(hb.payload, WsMessage::Text(SmolStr::new_static("ping")));
}

#[test]
fn symbol_resolution_and_catalog_index() {
    let spot = spot_route();
    let swap = swap_route();
    let wrong_venue = VenueRoute::new_static(VenueId::Binance, OKX_SPOT);

    let empty_catalog = RwLock::new(CatalogIndex::default());
    assert!(
        resolve_listing_inst_id(&empty_catalog, &spot_listing("BTC/USDT"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Spot) && id == "BTC-USDT")
    );
    assert!(
        resolve_listing_inst_id(&empty_catalog, &swap_listing("BTC/USDT:USDT"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Swap) && id == "BTC-USDT-SWAP")
    );
    assert!(
        resolve_listing_inst_id(&empty_catalog, &swap_listing("BTC/USD:BTC"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Swap) && id == "BTC-USD-SWAP")
    );
    for bad_spot in [
        "   ",
        "BTC-USDT",
        "/USDT",
        "BTC/",
        "BTC/USDT:USDT",
        "A/B/C",
        "BTC /USDT",
    ] {
        assert!(resolve_listing_inst_id(&empty_catalog, &spot_listing(bad_spot)).is_err());
    }
    for bad_swap in [
        "",
        "BTC-USDT-SWAP",
        "BTC/USDT",
        "/USDT:USDT",
        "BTC/:USDT",
        "BTC/USDT:",
        "BTC/USDT:USDT-261225",
        "BTC/USDT:A:B",
    ] {
        assert!(resolve_listing_inst_id(&empty_catalog, &swap_listing(bad_swap)).is_err());
    }
    assert!(
        resolve_listing_inst_id(&empty_catalog, &ListingKey::new(wrong_venue, "BTC/USDT")).is_err()
    );

    assert_eq!(
        resolve_swap_inst_id(
            &empty_catalog,
            &swap_listing("BTC/USDT:USDT"),
            CapabilityId::OpenInterest
        )
        .unwrap(),
        "BTC-USDT-SWAP"
    );
    assert!(
        resolve_swap_inst_id(
            &empty_catalog,
            &spot_listing("BTC/USDT"),
            CapabilityId::OpenInterest
        )
        .is_err()
    );
    assert!(
        resolve_swap_inst_id(
            &empty_catalog,
            &swap_listing(""),
            CapabilityId::OpenInterest
        )
        .is_err()
    );

    let spot_info = parse_instrument(OkxScope::Spot, &spot, base_spot_instrument()).unwrap();
    let swap_info = parse_instrument(OkxScope::Swap, &swap, base_swap_instrument()).unwrap();
    let populated_catalog = RwLock::new(CatalogIndex::from_listings(&[spot_info, swap_info]));
    assert_eq!(
        populated_catalog.read().resolve_listing(&spot, "BTC-USDT"),
        Some(spot_listing("BTC/USDT"))
    );
    assert_eq!(
        populated_catalog
            .read()
            .resolve_listing(&swap, "BTC-USDT-SWAP"),
        Some(swap_listing("BTC/USDT:USDT"))
    );
    assert_eq!(
        populated_catalog.read().resolve_listing(&spot, "UNKNOWN"),
        None
    );
    assert!(
        resolve_listing_inst_id(&populated_catalog, &spot_listing("BTC/USDT"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Spot) && id == "BTC-USDT")
    );
    assert_eq!(
        resolve_swap_inst_id(
            &populated_catalog,
            &swap_listing("BTC/USDT:USDT"),
            CapabilityId::OpenInterest
        )
        .unwrap(),
        "BTC-USDT-SWAP"
    );
}

#[test]
fn http_envelope_and_error_mapping() {
    assert_eq!(
        validate_okx_http(StatusCode::TOO_MANY_REQUESTS, b""),
        Err(MarketError::RateLimited)
    );
    assert_eq!(
        validate_okx_http(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":"50011","msg":"limit"}"#,
        ),
        Err(MarketError::RateLimited)
    );
    assert!(matches!(
        validate_okx_http(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":"50001","msg":"busy"}"#,
        ),
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        validate_okx_http(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":"0","msg":""}"#,
        ),
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        validate_okx_http(StatusCode::SERVICE_UNAVAILABLE, b"upstream down"),
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        validate_okx_http(StatusCode::BAD_REQUEST, b"bad req"),
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        validate_okx_http(StatusCode::OK, b"not json"),
        Err(MarketError::Protocol { .. })
    ));
    assert_eq!(
        validate_okx_http(StatusCode::OK, br#"{"code":"50011","msg":"rate"}"#),
        Err(MarketError::RateLimited)
    );
    assert!(validate_okx_http(StatusCode::OK, br#"{"code":"0","data":["ok"]}"#).is_ok());
    assert!(matches!(
        decode_okx_envelope::<SmolStr>(br#"{"code":"0","data":"not-array"}"#),
        Err(MarketError::Protocol { .. })
    ));
    assert_eq!(
        decode_okx_envelope::<SmolStr>(br#"{"code":"0","data":["ok"]}"#).unwrap(),
        vec![s("ok")]
    );
    for retryable_code in ["50001", "50004", "50005", "50013", "50026"] {
        assert!(matches!(
            map_okx_code(retryable_code, "temporary"),
            MarketError::Network {
                retryable: true,
                ..
            }
        ));
    }
    assert_eq!(
        map_okx_code("51000", ""),
        MarketError::Protocol {
            reason: SmolStr::new_static("okx error 51000"),
        }
    );
    assert_eq!(
        map_okx_code("51000", "bad param"),
        MarketError::Protocol {
            reason: SmolStr::new_static("okx error 51000: bad param"),
        }
    );

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Closed),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: s("to"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead { reason: s("eof") }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
}

#[test]
fn parsing_all_domain_types_and_malformed_inputs() {
    let spot = spot_route();
    let swap = swap_route();

    let live_spot = parse_instrument(OkxScope::Spot, &spot, base_spot_instrument()).unwrap();
    assert_eq!(live_spot.kind(), InstrumentKind::Spot);
    assert_eq!(live_spot.status, ListingStatus::Trading);
    assert_eq!(live_spot.settle(), None);
    assert_eq!(live_spot.description, None);
    assert_eq!(live_spot.key.symbol, "BTC/USDT");
    assert_eq!(live_spot.unified_symbol(), "BTC/USDT");
    assert_eq!(live_spot.native_symbol, "BTC-USDT");
    assert_eq!(live_spot.quantity_kind, QuantityKind::BaseUnits);
    assert_eq!(live_spot.contract_size, None);

    let mut bad = base_spot_instrument();
    bad.state = s("suspend");
    assert!(parse_instrument(OkxScope::Spot, &spot, bad).is_none());

    let mut bad = base_spot_instrument();
    bad.inst_id = s("");
    assert!(parse_instrument(OkxScope::Spot, &spot, bad).is_none());

    let mut bad = base_spot_instrument();
    bad.tick_sz = s("0");
    assert!(parse_instrument(OkxScope::Spot, &spot, bad).is_none());

    let mut bad = base_spot_instrument();
    bad.lot_sz = s("-1");
    assert!(parse_instrument(OkxScope::Spot, &spot, bad).is_none());

    let mut bad = base_spot_instrument();
    bad.base_ccy = s("");
    assert!(parse_instrument(OkxScope::Spot, &spot, bad).is_none());

    let mut bad = base_spot_instrument();
    bad.quote_ccy = s("");
    assert!(parse_instrument(OkxScope::Spot, &spot, bad).is_none());

    let live_swap = parse_instrument(OkxScope::Swap, &swap, base_swap_instrument()).unwrap();
    assert_eq!(live_swap.kind(), InstrumentKind::Perpetual);
    assert_eq!(live_swap.settle(), Some("USDT"));
    assert_eq!(live_swap.description, None);
    assert_eq!(live_swap.key.symbol, "BTC/USDT:USDT");
    assert_eq!(live_swap.unified_symbol(), "BTC/USDT:USDT");
    assert_eq!(live_swap.native_symbol, "BTC-USDT-SWAP");
    assert_eq!(live_swap.contract_size, Some(d("0.01")));
    assert_eq!(live_swap.quantity_kind, QuantityKind::Contracts);

    let mut inv_swap = base_swap_instrument();
    inv_swap.inst_id = s("BTC-USD-SWAP");
    inv_swap.settle_ccy = s("BTC");
    inv_swap.ct_type = s("inverse");
    inv_swap.inst_family = s("");
    inv_swap.uly = s("BTC-USD");
    let inv_parsed = parse_instrument(OkxScope::Swap, &swap, inv_swap).unwrap();
    assert_eq!(inv_parsed.base(), "BTC");
    assert_eq!(inv_parsed.quote(), "USD");
    assert_eq!(inv_parsed.settle(), Some("BTC"));
    assert_eq!(inv_parsed.key.symbol, "BTC/USD:BTC");
    assert_eq!(inv_parsed.unified_symbol(), "BTC/USD:BTC");

    let mut bad = base_swap_instrument();
    bad.ct_type = s("quanto");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let mut bad = base_swap_instrument();
    bad.ct_mult = s("2");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let mut bad = base_swap_instrument();
    bad.settle_ccy = s("");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let mut bad = base_swap_instrument();
    bad.ct_val = s("0");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let mut bad = base_swap_instrument();
    bad.inst_family = s("BTCUSDT");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let mut bad = base_swap_instrument();
    bad.inst_family = s("-USDT");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let mut bad = base_swap_instrument();
    bad.inst_family = s("BTC-");
    assert!(parse_instrument(OkxScope::Swap, &swap, bad).is_none());

    let c1 = parse_candle(&[
        s("1700000000000"),
        s("100"),
        s("105"),
        s("99"),
        s("102"),
        s("12.5"),
        s("1250"),
        s("1260"),
        s("1"),
    ])
    .unwrap();
    assert_eq!(c1.quote_volume, d("1260"));
    assert!(c1.is_closed);

    let c2 = parse_candle(&[
        s("1700000060000"),
        s("102"),
        s("104"),
        s("101"),
        s("103"),
        s("5"),
        s("515"),
        s(""),
        s("0"),
    ])
    .unwrap();
    assert_eq!(c2.quote_volume, d("515"));
    assert!(!c2.is_closed);

    for bad_row in [
        [
            s("-5"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s(""),
            s("1"),
        ],
        [
            s("1700000000000"),
            s("0"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s(""),
            s("1"),
        ],
        [
            s("1700000000000"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("-1"),
            s("1"),
            s(""),
            s("1"),
        ],
        [
            s("1700000000000"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("-5"),
            s("1"),
        ],
        [
            s("1700000000000"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("-1"),
            s(""),
            s("1"),
        ],
        [
            s("1700000000000"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s("1"),
            s(""),
            s("2"),
        ],
    ] {
        assert!(parse_candle(&bad_row).is_err());
    }

    assert_eq!(
        parse_book_levels(&[[s("100"), s("0"), s("0"), s("0")]])
            .unwrap()
            .len(),
        1
    );
    assert!(parse_book_levels(&[[s("0"), s("1"), s("0"), s("1")]]).is_err());
    assert!(parse_book_levels(&[[s("100"), s("-1"), s("0"), s("1")]]).is_err());

    let rest_book = OkxRestBookDto {
        seq_id: 10,
        ts: s("1700000000000"),
        bids: vec![[s("100"), s("2"), s("0"), s("1")]],
        asks: vec![[s("101"), s("3"), s("0"), s("1")]],
    };
    assert_eq!(
        parse_rest_book(spot_listing("BTC/USDT"), &rest_book)
            .unwrap()
            .sequence,
        10
    );
    assert!(
        parse_rest_book(
            spot_listing("BTC/USDT"),
            &OkxRestBookDto {
                seq_id: 1,
                ts: s("bad"),
                bids: Vec::new(),
                asks: Vec::new(),
            }
        )
        .is_err()
    );
    assert!(
        parse_rest_book(
            spot_listing("BTC/USDT"),
            &OkxRestBookDto {
                seq_id: 1,
                ts: s("1000"),
                bids: vec![[s("bad"), s("1"), s("0"), s("1")]],
                asks: Vec::new(),
            }
        )
        .is_err()
    );
    assert!(
        parse_rest_book(
            spot_listing("BTC/USDT"),
            &OkxRestBookDto {
                seq_id: 1,
                ts: s("1000"),
                bids: Vec::new(),
                asks: vec![[s("bad"), s("1"), s("0"), s("1")]],
            }
        )
        .is_err()
    );

    let ws_book = OkxWsBookDto {
        seq_id: 11,
        prev_seq_id: Some(-1),
        ts: s("1700000000000"),
        bids: vec![[s("100"), s("1"), s("0"), s("1")]],
        asks: vec![[s("101"), s("1"), s("0"), s("1")]],
    };
    let parsed_ws_book = parse_ws_book(spot_listing("BTC/USDT"), true, &ws_book).unwrap();
    assert_eq!(parsed_ws_book.previous_sequence, None);
    assert!(
        parse_ws_book(
            spot_listing("BTC/USDT"),
            false,
            &OkxWsBookDto {
                seq_id: 1,
                prev_seq_id: Some(0),
                ts: s("bad"),
                bids: Vec::new(),
                asks: Vec::new(),
            }
        )
        .is_err()
    );
    assert!(
        parse_ws_book(
            spot_listing("BTC/USDT"),
            false,
            &OkxWsBookDto {
                seq_id: 1,
                prev_seq_id: Some(0),
                ts: s("1000"),
                bids: vec![[s("bad"), s("1"), s("0"), s("1")]],
                asks: Vec::new(),
            }
        )
        .is_err()
    );
    assert!(
        parse_ws_book(
            spot_listing("BTC/USDT"),
            false,
            &OkxWsBookDto {
                seq_id: 1,
                prev_seq_id: Some(0),
                ts: s("1000"),
                bids: Vec::new(),
                asks: vec![[s("bad"), s("1"), s("0"), s("1")]],
            }
        )
        .is_err()
    );

    let t_buy = parse_trade(&OkxTradeDto {
        trade_id: s("1"),
        ts: s("1700000000000"),
        px: s("100"),
        sz: s("0.5"),
        side: s("buy"),
    })
    .unwrap();
    assert_eq!(t_buy.side, TradeSide::Buy);
    let t_sell = parse_trade(&OkxTradeDto {
        trade_id: s("2"),
        ts: s("1700000001000"),
        px: s("100"),
        sz: s("0.5"),
        side: s("sell"),
    })
    .unwrap();
    assert_eq!(t_sell.side, TradeSide::Sell);
    for bad_trade in [
        OkxTradeDto {
            trade_id: s("abc"),
            ts: s("1000"),
            px: s("1"),
            sz: s("1"),
            side: s("buy"),
        },
        OkxTradeDto {
            trade_id: s("1"),
            ts: s("bad"),
            px: s("1"),
            sz: s("1"),
            side: s("buy"),
        },
        OkxTradeDto {
            trade_id: s("1"),
            ts: s("1000"),
            px: s("1"),
            sz: s("1"),
            side: s("other"),
        },
        OkxTradeDto {
            trade_id: s("1"),
            ts: s("1000"),
            px: s("0"),
            sz: s("1"),
            side: s("buy"),
        },
        OkxTradeDto {
            trade_id: s("1"),
            ts: s("1000"),
            px: s("1"),
            sz: s("0"),
            side: s("buy"),
        },
    ] {
        assert!(parse_trade(&bad_trade).is_err());
    }

    let make_ticker = || OkxTickerDto {
        inst_id: s("BTC-USDT"),
        ts: s("1700000000000"),
        open_24h: s("100"),
        high_24h: s("110"),
        low_24h: s("90"),
        last: s("105"),
        vol_24h: s("50"),
        vol_ccy_24h: s("5250"),
    };
    let tk_spot = parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), make_ticker()).unwrap();
    assert_eq!(tk_spot.listing, spot_listing("BTC/USDT"));
    assert_eq!(tk_spot.quote_volume, Some(d("5250")));
    let tk_swap =
        parse_ticker(OkxScope::Swap, swap_listing("BTC/USDT:USDT"), make_ticker()).unwrap();
    assert_eq!(tk_swap.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(tk_swap.quote_volume, Some(d("551250")));

    let mut tk_bad = make_ticker();
    tk_bad.inst_id = s("");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.ts = s("bad");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.open_24h = s("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.high_24h = s("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.low_24h = s("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.last = s("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.vol_24h = s("-1");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.vol_ccy_24h = s("-1");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), tk_bad).is_err());

    let swap_key = swap_listing("BTC/USDT:USDT");
    assert!(
        parse_liquidation(
            &swap_key,
            &OkxLiquidationDto {
                inst_id: s(""),
                details: Vec::new(),
            }
        )
        .is_empty()
    );
    let liqs = parse_liquidation(
        &swap_key,
        &OkxLiquidationDto {
            inst_id: s("BTC-USDT-SWAP"),
            details: vec![
                OkxLiquidationDetailDto {
                    pos_side: s("long"),
                    side: s(""),
                    bk_px: s("50000"),
                    sz: s("2"),
                    ts: s("1700000000000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("short"),
                    side: s(""),
                    bk_px: s("51000"),
                    sz: s("3"),
                    ts: s("1700000001000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("net"),
                    side: s("sell"),
                    bk_px: s("50500"),
                    sz: s("1"),
                    ts: s("1700000002000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("net"),
                    side: s("buy"),
                    bk_px: s("50600"),
                    sz: s("1"),
                    ts: s("1700000003000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("unknown"),
                    side: s(""),
                    bk_px: s("50000"),
                    sz: s("1"),
                    ts: s("1700000004000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("long"),
                    side: s(""),
                    bk_px: s("0"),
                    sz: s("1"),
                    ts: s("1700000004000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("long"),
                    side: s(""),
                    bk_px: s("50000"),
                    sz: s("0"),
                    ts: s("1700000004000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: s("long"),
                    side: s(""),
                    bk_px: s("50000"),
                    sz: s("1"),
                    ts: s("bad"),
                },
            ],
        },
    );
    assert_eq!(liqs.len(), 4);
    assert_eq!(liqs[0].listing, swap_key);
    assert_eq!(liqs[0].position_side, PositionSide::Long);
    assert_eq!(liqs[1].position_side, PositionSide::Short);
    assert_eq!(liqs[2].position_side, PositionSide::Long);
    assert_eq!(liqs[3].position_side, PositionSide::Short);

    let oi =
        parse_open_interest_row(&[s("1700000000000"), s("100"), s("1.5"), s("75000")]).unwrap();
    assert_eq!(oi.quantity, d("1.5"));
    assert_eq!(oi.notional, Some(d("75000")));
    let oi_no_usd =
        parse_open_interest_row(&[s("1700000000000"), s("100"), s("1.5"), s("")]).unwrap();
    assert_eq!(oi_no_usd.notional, None);
    assert!(parse_open_interest_row(&[s("bad"), s("1"), s("1"), s("1")]).is_err());
    assert!(parse_open_interest_row(&[s("1000"), s("1"), s("-1"), s("1")]).is_err());
    assert!(parse_open_interest_row(&[s("1000"), s("1"), s("1"), s("-1")]).is_err());

    assert_eq!(
        parse_ratio_row(&[s("1700000000000"), s("1.23")])
            .unwrap()
            .ratio,
        d("1.23")
    );
    assert!(parse_ratio_row(&[s("bad"), s("1")]).is_err());
    assert!(parse_ratio_row(&[s("1000"), s("-1")]).is_err());

    let tv = parse_taker_volume_row(&[s("1700000000000"), s("33.5"), s("77.25")]).unwrap();
    assert_eq!(tv.sell_volume, d("33.5"));
    assert_eq!(tv.buy_volume, d("77.25"));
    assert!(parse_taker_volume_row(&[s("bad"), s("1"), s("2")]).is_err());
    assert!(parse_taker_volume_row(&[s("1000"), s("-1"), s("2")]).is_err());
    assert!(parse_taker_volume_row(&[s("1000"), s("1"), s("-2")]).is_err());
}

proptest! {
    #[test]
    fn proptest_symbol_resolution_and_catalog_roundtrip(
        base in "[A-Z0-9]{1,8}",
        quote in "[A-Z0-9]{1,8}",
        settle in "[A-Z0-9]{1,8}",
        tick_m in 1i64..=100i64,
        lot_m in 1i64..=100i64,
    ) {
        let catalog = RwLock::new(CatalogIndex::default());
        let spot_key = spot_listing(&format!("{base}/{quote}"));
        let (_, spot_id) = resolve_listing_inst_id(&catalog, &spot_key).unwrap();
        let expected_spot = format!("{base}-{quote}");
        prop_assert_eq!(spot_id.as_str(), expected_spot.as_str());

        let swap_key = swap_listing(&format!("{base}/{quote}:{settle}"));
        let (_, swap_id) = resolve_listing_inst_id(&catalog, &swap_key).unwrap();
        let expected_swap = format!("{base}-{quote}-SWAP");
        prop_assert_eq!(swap_id.as_str(), expected_swap.as_str());

        let tick = Decimal::from_i128_with_scale(i128::from(tick_m), 2);
        let lot = Decimal::from_i128_with_scale(i128::from(lot_m), 3);
        let info = parse_instrument(
            OkxScope::Spot,
            &spot_route(),
            OkxInstrumentDto {
                inst_id: spot_id.clone(),
                base_ccy: SmolStr::new(&base),
                quote_ccy: SmolStr::new(&quote),
                settle_ccy: s(""),
                tick_sz: SmolStr::new(tick.to_string()),
                lot_sz: SmolStr::new(lot.to_string()),
                ct_val: s(""),
                ct_mult: s(""),
                ct_type: s(""),
                uly: s(""),
                inst_family: s(""),
                state: s("live"),
            },
        ).unwrap();
        let populated = RwLock::new(CatalogIndex::from_listings(&[info]));
        prop_assert_eq!(populated.read().resolve_listing(&spot_route(), &spot_id), Some(spot_key));
    }

    #[test]
    fn proptest_endpoints_and_depth_invariants(
        depth in 1u16..=u16::MAX,
        seg in "[a-z0-9]{1,8}",
        val in "[A-Za-z0-9]{1,8}",
    ) {
        prop_assert_eq!(validate_depth(depth).unwrap(), depth.min(OKX_ORDER_BOOK_MAX_DEPTH));
        let ep = OkxEndpoints::new("https://openapi.okx.com/", "wss://ws.okx.com/");
        let path = format!("/api/v5/{seg}");
        let query = format!("k={val}");
        let url = ep.http_url(&path, &[("k", &val)]).unwrap();
        prop_assert_eq!(url.path(), path.as_str());
        prop_assert_eq!(url.query(), Some(query.as_str()));
    }

    #[test]
    fn proptest_candle_and_ticker_parsing(
        ts in 0i64..=4_000_000_000_000i64,
        px_m in 1i64..=1_000_000i64,
        vol_m in 0i64..=1_000_000i64,
        qvol_m in 0i64..=1_000_000i64,
        scale in 0u32..=4u32,
        confirmed in any::<bool>(),
    ) {
        let px = Decimal::from_i128_with_scale(i128::from(px_m), scale);
        let vol = Decimal::from_i128_with_scale(i128::from(vol_m), scale);
        let qvol = Decimal::from_i128_with_scale(i128::from(qvol_m), scale);
        let confirm_flag = if confirmed { "1" } else { "0" };
        let row = [
            SmolStr::new(ts.to_string()),
            SmolStr::new(px.to_string()),
            SmolStr::new(px.to_string()),
            SmolStr::new(px.to_string()),
            SmolStr::new(px.to_string()),
            SmolStr::new(vol.to_string()),
            SmolStr::new(qvol.to_string()),
            s(""),
            SmolStr::new(confirm_flag),
        ];
        let candle = parse_candle(&row).unwrap();
        prop_assert_eq!(candle.open_time.as_i64(), ts);
        prop_assert_eq!(candle.close, px);
        prop_assert_eq!(candle.quote_volume, qvol);
        prop_assert_eq!(candle.is_closed, confirmed);

        let dto = OkxTickerDto {
            inst_id: s("BTC-USDT"),
            ts: SmolStr::new(ts.to_string()),
            open_24h: SmolStr::new(px.to_string()),
            high_24h: s(""),
            low_24h: s(""),
            last: SmolStr::new(px.to_string()),
            vol_24h: SmolStr::new(vol.to_string()),
            vol_ccy_24h: SmolStr::new(qvol.to_string()),
        };
        let spot_tk = parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), OkxTickerDto {
            inst_id: dto.inst_id.clone(),
            ts: dto.ts.clone(),
            open_24h: dto.open_24h.clone(),
            high_24h: dto.high_24h.clone(),
            low_24h: dto.low_24h.clone(),
            last: dto.last.clone(),
            vol_24h: dto.vol_24h.clone(),
            vol_ccy_24h: dto.vol_ccy_24h.clone(),
        }).unwrap();
        prop_assert_eq!(spot_tk.quote_volume, Some(qvol));

        let swap_tk = parse_ticker(OkxScope::Swap, swap_listing("BTC/USDT:USDT"), dto).unwrap();
        prop_assert_eq!(swap_tk.quote_volume, px.checked_mul(qvol));
    }

    #[test]
    fn proptest_book_tracker_sequence_invariants(
        snap_seq in 10u64..=10_000u64,
        delta1 in 1u64..=20u64,
        gap in 2u64..=20u64,
    ) {
        let key = spot_listing("BTC/USDT");
        let mut tracker = OkxBookTracker::new(false);
        let pre_snap = tracker.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: snap_seq,
                prev_seq_id: Some(snap_seq as i64 - 1),
                ts: s("1000"),
                bids: Vec::new(),
                asks: Vec::new(),
            },
        );
        prop_assert!(matches!(pre_snap, BookStep::Ignore));

        let snap_step = tracker.apply(
            &key,
            Some("snapshot"),
            &OkxWsBookDto {
                seq_id: snap_seq,
                prev_seq_id: Some(-1),
                ts: s("1000"),
                bids: vec![[s("100"), s("1"), s("0"), s("1")]],
                asks: Vec::new(),
            },
        );
        prop_assert!(matches!(snap_step, BookStep::Emit(u) if u.is_snapshot && u.last_sequence == snap_seq));

        let noop_step = tracker.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: snap_seq,
                prev_seq_id: Some(snap_seq as i64),
                ts: s("1001"),
                bids: Vec::new(),
                asks: Vec::new(),
            },
        );
        prop_assert!(matches!(noop_step, BookStep::Ignore));

        let next_seq = snap_seq + delta1;
        let emit_step = tracker.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: next_seq,
                prev_seq_id: Some(snap_seq as i64),
                ts: s("1002"),
                bids: vec![[s("100"), s("2"), s("0"), s("1")]],
                asks: Vec::new(),
            },
        );
        prop_assert!(matches!(emit_step, BookStep::Emit(u) if !u.is_snapshot && u.last_sequence == next_seq));

        let gap_step = tracker.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: next_seq + gap,
                prev_seq_id: Some((next_seq + gap - 1) as i64),
                ts: s("1003"),
                bids: Vec::new(),
                asks: Vec::new(),
            },
        );
        prop_assert!(matches!(gap_step, BookStep::ResyncGap));
    }
}

#[tokio::test]
async fn ws_classification_book_tracker_and_pump_edge_cases() {
    let inst_filter = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let type_filter = OkxWsFilter::InstType {
        channel: s("liquidation-orders"),
        inst_type: "SWAP",
    };

    assert!(matches!(
        classify_ws_text("pong", "1", &inst_filter),
        OkxTextAction::Ignore
    ));
    assert!(matches!(
        classify_ws_text("not-json", "1", &inst_filter),
        OkxTextAction::Ignore
    ));
    assert!(matches!(
        classify_ws_text(r#"{"event":"subscribe","id":"1"}"#, "1", &inst_filter),
        OkxTextAction::Ignore
    ));
    assert!(matches!(
        classify_ws_text(
            r#"{"event":"error","id":"2","code":"60012"}"#,
            "1",
            &inst_filter
        ),
        OkxTextAction::Ignore
    ));
    assert!(matches!(
        classify_ws_text(
            r#"{"event":"error","id":"1","code":"60012"}"#,
            "1",
            &inst_filter
        ),
        OkxTextAction::ProtocolError
    ));
    assert!(matches!(
        classify_ws_text(
            r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[]}"#,
            "1",
            &inst_filter,
        ),
        OkxTextAction::Payload
    ));
    assert!(matches!(
        classify_ws_text(
            r#"{"arg":{"channel":"trades","instId":"ETH-USDT"},"data":[]}"#,
            "1",
            &inst_filter,
        ),
        OkxTextAction::Ignore
    ));
    assert!(matches!(
        classify_ws_text(r#"{"data":[]}"#, "1", &inst_filter),
        OkxTextAction::Ignore
    ));
    assert!(matches!(
        classify_ws_text(
            r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[]}"#,
            "1",
            &type_filter,
        ),
        OkxTextAction::Payload
    ));
    assert!(matches!(
        classify_ws_text(
            r#"{"arg":{"channel":"liquidation-orders","instType":"FUTURES"},"data":[]}"#,
            "1",
            &type_filter,
        ),
        OkxTextAction::Ignore
    ));

    let key = spot_listing("BTC/USDT");
    let mut b5 = OkxBookTracker::new(true);
    assert!(matches!(
        b5.apply(
            &key,
            None,
            &OkxWsBookDto {
                seq_id: 1,
                prev_seq_id: None,
                ts: s("bad"),
                bids: Vec::new(),
                asks: Vec::new(),
            }
        ),
        BookStep::Ignore
    ));
    assert!(matches!(
        b5.apply(
            &key,
            None,
            &OkxWsBookDto {
                seq_id: 5,
                prev_seq_id: None,
                ts: s("1000"),
                bids: vec![[s("100"), s("1"), s("0"), s("1")]],
                asks: Vec::new(),
            }
        ),
        BookStep::Emit(u) if u.is_snapshot && u.last_sequence == 5
    ));

    let mut books = OkxBookTracker::new(false);
    assert!(matches!(
        books.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: 9,
                prev_seq_id: Some(8),
                ts: s("1000"),
                bids: Vec::new(),
                asks: Vec::new(),
            }
        ),
        BookStep::Ignore
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some("snapshot"),
            &OkxWsBookDto {
                seq_id: 10,
                prev_seq_id: Some(-1),
                ts: s("1000"),
                bids: vec![[s("100"), s("1"), s("0"), s("1")]],
                asks: Vec::new(),
            }
        ),
        BookStep::Emit(u) if u.is_snapshot
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: 10,
                prev_seq_id: Some(10),
                ts: s("1001"),
                bids: Vec::new(),
                asks: Vec::new(),
            }
        ),
        BookStep::Ignore
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: 11,
                prev_seq_id: Some(10),
                ts: s("1002"),
                bids: vec![[s("100"), s("2"), s("0"), s("1")]],
                asks: Vec::new(),
            }
        ),
        BookStep::Emit(u) if !u.is_snapshot && u.previous_sequence == Some(10)
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some("update"),
            &OkxWsBookDto {
                seq_id: 15,
                prev_seq_id: Some(14),
                ts: s("1003"),
                bids: Vec::new(),
                asks: Vec::new(),
            }
        ),
        BookStep::ResyncGap
    ));
    books.reset();

    fn test_item_parser(_: &str) -> Vec<u32> {
        vec![42]
    }
    let parser: fn(&str) -> Vec<u32> = test_item_parser;

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, mut out_rx) = data_stream_channel::<u32>(16);
    let f1 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h1 = tokio::spawn(drive_text_stream(raw_rx, out_tx, s("7"), f1, parser));
    raw_tx.set_state(StreamState::Live);
    let mut saw_live = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_live {
        if let Ok(Some(StreamEvent::Status(StreamState::Live))) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_live = true;
        }
    }
    assert!(saw_live);
    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(s("pong")));
    let _ = raw_tx.try_push(WsMessage::Text(s(
        r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[]}"#,
    )));
    assert_eq!(next_item(&mut out_rx).await, 42);
    raw_tx.mark_gap();
    let mut saw_text_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_text_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_text_gap = true;
        }
    }
    assert!(saw_text_gap);
    drop(raw_tx);
    h1.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Disconnected)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel::<u32>(16);
    let f2 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h2 = tokio::spawn(drive_text_stream(raw_rx, out_tx, s("8"), f2, parser));
    raw_tx.close(StreamCloseReason::Cancelled);
    h2.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Cancelled)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel::<u32>(16);
    let f3 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h3 = tokio::spawn(drive_text_stream(raw_rx, out_tx, s("9"), f3, parser));
    let _ = raw_tx.try_push(WsMessage::Text(s(r#"{"event":"error","id":"9"}"#)));
    h3.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Protocol)
    );

    let (raw_tx_cancel, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel::<u32>(16);
    let f4 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h4 = tokio::spawn(drive_text_stream(raw_rx, out_tx, s("13"), f4, parser));
    drop(out_rx);
    h4.await.unwrap();
    drop(raw_tx_cancel);

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, mut out_rx) = data_stream_channel(16);
    let bf1 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let hb1 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            sub_id: s("10"),
            listing: key.clone(),
            filter: bf1,
            tracker: OkxBookTracker::new(false),
            unsub_msg: WsMessage::Text(s("unsub")),
            resub_msg: WsMessage::Text(s("sub")),
        },
    ));
    raw_tx.set_state(StreamState::Live);
    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"b")));
    let _ = raw_tx.try_push(WsMessage::Text(s("pong")));
    let _ = raw_tx.try_push(WsMessage::Text(s(
        r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"data":"bad"}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(s(
        r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":10,"prevSeqId":-1,"ts":"1000","bids":[],"asks":[]}]}"#,
    )));
    assert_eq!(next_item(&mut out_rx).await.last_sequence, 10);
    let _ = raw_tx.try_push(WsMessage::Text(s(
        r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":15,"prevSeqId":14,"ts":"1001","bids":[],"asks":[]}]}"#,
    )));
    let mut saw_resync_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_resync_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_resync_gap = true;
        }
    }
    assert!(saw_resync_gap);
    raw_tx.mark_gap();
    let mut saw_raw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_raw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_raw_gap = true;
        }
    }
    assert!(saw_raw_gap);
    drop(raw_tx);
    hb1.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Disconnected)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel(16);
    let bf2 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let hb2 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            sub_id: s("11"),
            listing: key.clone(),
            filter: bf2,
            tracker: OkxBookTracker::new(false),
            unsub_msg: WsMessage::Text(s("u")),
            resub_msg: WsMessage::Text(s("s")),
        },
    ));
    raw_tx.close(StreamCloseReason::Cancelled);
    hb2.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Cancelled)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel(16);
    let bf3 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let hb3 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            sub_id: s("12"),
            listing: key,
            filter: bf3,
            tracker: OkxBookTracker::new(false),
            unsub_msg: WsMessage::Text(s("u")),
            resub_msg: WsMessage::Text(s("s")),
        },
    ));
    let _ = raw_tx.try_push(WsMessage::Text(s(r#"{"event":"error","id":"12"}"#)));
    hb3.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Protocol)
    );
}

#[tokio::test]
async fn rest_end_to_end_and_fault_matrix_loopback() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(AtomicUsize::new(0));
    let addr = spawn_okx_http_server(Arc::clone(&queries), Arc::clone(&mode)).await;
    let endpoints = OkxEndpoints::new(format!("http://{addr}"), format!("ws://{addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints);
    let (ctx, _tx, transport) = test_context(OkxRegion::Global);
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
    assert_eq!(catalog.listings.len(), 3);
    assert_eq!(catalog.listings[0].key.symbol, "BTC/USDT");
    assert_eq!(catalog.listings[0].unified_symbol(), "BTC/USDT");
    assert_eq!(catalog.listings[0].native_symbol, "BTC-USDT");
    assert_eq!(catalog.listings[0].description, None);
    assert_eq!(catalog.listings[1].key.symbol, "BTC/USDT:USDT");
    assert_eq!(catalog.listings[1].unified_symbol(), "BTC/USDT:USDT");
    assert_eq!(catalog.listings[1].native_symbol, "BTC-USDT-SWAP");
    assert_eq!(catalog.listings[2].key.symbol, "BTC/USD:BTC");
    assert_eq!(catalog.listings[2].unified_symbol(), "BTC/USD:BTC");
    assert_eq!(catalog.listings[2].native_symbol, "BTC-USD-SWAP");

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &cancelled).await.unwrap_err(),
        MarketError::Cancelled
    );

    let trunc_addr = spawn_truncated_http_server().await;
    let trunc_url = url::Url::parse(&format!("http://{trunc_addr}/trunc")).unwrap();
    assert!(matches!(
        fetch_okx_body(&ctx, trunc_url, &cancel).await,
        Err(MarketError::Network { .. })
    ));

    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("://bad", "://bad"));
    assert!(bad_adapter.load_catalog(&ctx, &cancel).await.is_err());

    let hub = MarketHub::new(
        ctx.runtime.clone(),
        Arc::clone(&transport),
        ctx.venues_config.clone(),
        Arc::clone(&ctx.secrets),
        vec![Arc::new(OkxAdapter::with_endpoints(OkxEndpoints::new(
            format!("http://{addr}"),
            format!("ws://{addr}"),
        )))],
        ReconnectPolicy::default(),
    );
    hub.load(VenueId::Okx).await.unwrap();
    assert_eq!(hub.snapshot().listings().len(), 3);

    let candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_listing("BTC/USDT"),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: UnixMillis::new(1_700_000_000_000),
                end: UnixMillis::new(1_700_000_060_000),
                limit: 500,
            },
        )
        .await
        .unwrap();
    assert_eq!(candles.len(), 2);
    assert_eq!(candles[0].open_time.as_i64(), 1_700_000_000_000);
    assert_eq!(candles[1].open_time.as_i64(), 1_700_000_060_000);
    let last_q = queries.lock().await.last().unwrap().clone();
    assert!(last_q.contains("before=1699999999999"));
    assert!(last_q.contains("after=1700000060001"));
    assert!(last_q.contains("limit=300"));

    mode.store(1, Ordering::SeqCst);
    let hist = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_listing("BTC/USDT"),
                timeframe: TimeFrame::Hour1,
                adjustment: Adjustment::None,
                start: None,
                end: UnixMillis::new(1_600_000_060_000),
                limit: 200,
            },
        )
        .await
        .unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].open_time.as_i64(), 1_600_000_000_000);
    let hist_q = queries.lock().await.last().unwrap().clone();
    assert!(hist_q.starts_with("/api/v5/market/history-candles?"));
    assert!(hist_q.contains("limit=100"));

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("HISTERR/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: UnixMillis::new(1_600_000_060_000),
                    limit: 10,
                },
            )
            .await
            .is_err()
    );
    mode.store(0, Ordering::SeqCst);

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC-USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::Forward,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Second1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: UnixMillis::new(2000),
                    end: UnixMillis::new(1000),
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert_eq!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("ERR/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BADROW/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );

    let book = adapter
        .order_book(&ctx, spot_listing("BTC/USDT"), 500)
        .await
        .unwrap();
    assert_eq!(book.listing, spot_listing("BTC/USDT"));
    assert_eq!(book.sequence, 9001);
    assert_eq!(book.bids[0].price, d("100.5"));
    assert_eq!(book.asks[0].price, d("100.6"));
    assert_eq!(
        adapter
            .order_book(&ctx, spot_listing("EMPTY/USDT"), 10)
            .await
            .unwrap_err(),
        MarketError::NoOrderBook
    );
    assert!(
        adapter
            .order_book(&ctx, spot_listing("ERR/USDT"), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .order_book(&ctx, spot_listing(""), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .order_book(&ctx, spot_listing("BTC/USDT"), 0)
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .order_book(&ctx, spot_listing("BTC/USDT"), 10)
            .await
            .is_err()
    );

    let trades = adapter
        .trades(&ctx, spot_listing("BTC/USDT"), 100)
        .await
        .unwrap();
    assert_eq!(trades.len(), 2);
    assert_eq!(trades[0].id, 201);
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert_eq!(trades[1].id, 202);
    assert_eq!(trades[1].side, TradeSide::Sell);
    assert!(
        adapter
            .trades(&ctx, spot_listing("BTC/USDT"), 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(adapter.trades(&ctx, spot_listing(""), 10).await.is_err());
    assert!(
        adapter
            .trades(&ctx, spot_listing("ERR/USDT"), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .trades(&ctx, spot_listing("BADROW/USDT"), 10)
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .trades(&ctx, spot_listing("BTC/USDT"), 10)
            .await
            .is_err()
    );

    let t_spot = adapter
        .ticker(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    assert_eq!(t_spot.listing, spot_listing("BTC/USDT"));
    assert_eq!(t_spot.high, None);
    assert_eq!(t_spot.quote_volume, Some(d("1275000")));
    let t_swap = adapter
        .ticker(&ctx, swap_listing("BTC/USDT:USDT"))
        .await
        .unwrap();
    assert_eq!(t_swap.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(t_swap.quote_volume, Some(d("510000")));
    assert_eq!(
        adapter
            .ticker(&ctx, spot_listing("MISSING/USDT"))
            .await
            .unwrap_err(),
        MarketError::ListingNotFound(spot_listing("MISSING/USDT"))
    );
    assert!(adapter.ticker(&ctx, spot_listing("")).await.is_err());
    assert!(
        adapter
            .ticker(&ctx, spot_listing("ERR/USDT"))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .ticker(&ctx, spot_listing("BTC/USDT"))
            .await
            .is_err()
    );

    let all_spot = adapter.all_tickers(&ctx, spot_route()).await.unwrap();
    assert_eq!(all_spot.len(), 1);
    assert_eq!(all_spot[0].listing, spot_listing("BTC/USDT"));
    let all_swap = adapter.all_tickers(&ctx, swap_route()).await.unwrap();
    assert_eq!(all_swap.len(), 1);
    assert_eq!(all_swap[0].listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(all_swap[0].quote_volume, Some(d("525")));
    assert!(
        adapter
            .all_tickers(&ctx, VenueRoute::new_static(VenueId::Binance, OKX_SPOT))
            .await
            .is_err()
    );
    assert!(bad_adapter.all_tickers(&ctx, spot_route()).await.is_err());
    mode.store(2, Ordering::SeqCst);
    assert!(adapter.all_tickers(&ctx, spot_route()).await.is_err());
    mode.store(0, Ordering::SeqCst);

    let oi = adapter
        .open_interest(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Minute5,
                limit: 20,
            },
        )
        .await
        .unwrap();
    assert_eq!(oi.len(), 2);
    assert_eq!(oi[0].timestamp.as_i64(), 1_700_000_300_000);
    assert_eq!(oi[0].notional, None);
    assert_eq!(oi[1].quantity, d("2.5"));
    assert_eq!(oi[1].notional, Some(d("125000")));
    assert!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::UnsupportedCapability {
            capability: CapabilityId::OpenInterest,
            ..
        })
    ));
    assert!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("ERR/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BADROW/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );

    let r1 = adapter
        .top_trader_account_ratio(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Hour1,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(r1.len(), 2);
    assert_eq!(r1[0].ratio, d("1.25"));
    assert_eq!(r1[1].ratio, d("1.45"));

    let r2 = adapter
        .top_trader_position_ratio(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Hour4,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(r2.len(), 2);

    let r3 = adapter
        .long_short_account_ratio(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Day1,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(r3.len(), 2);

    assert!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::UnsupportedCapability {
            capability: CapabilityId::LongShortAccountRatio,
            ..
        })
    ));
    assert!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("ERR/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BADROW/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );

    let tv = adapter
        .taker_volume(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Minute15,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(tv.len(), 2);
    assert_eq!(tv[0].sell_volume, d("90.0"));
    assert_eq!(tv[0].buy_volume, d("110.0"));
    assert_eq!(tv[1].sell_volume, d("120.5"));
    assert_eq!(tv[1].buy_volume, d("250.25"));
    let tv_q = queries.lock().await.last().unwrap().clone();
    assert!(tv_q.contains("unit=0"));

    assert!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::UnsupportedCapability {
            capability: CapabilityId::TakerVolume,
            ..
        })
    ));
    assert!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("ERR/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BADROW/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ws_end_to_end_fault_matrix_and_resync_loopback() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(AtomicUsize::new(0));
    let http_addr = spawn_okx_http_server(queries, mode).await;
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (addr, push_tx) = spawn_okx_ws_server(Arc::clone(&frames)).await;
    let endpoints = OkxEndpoints::new(format!("http://{http_addr}"), format!("ws://{addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints.clone());
    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("://bad", "://bad"));
    let (ctx, _tx, _transport) = test_context(OkxRegion::Global);
    let _ = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    assert!(
        adapter
            .subscribe_candles(&ctx, spot_listing(""), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                spot_listing("BTC/USDT"),
                TimeFrame::Minute1,
                Adjustment::Forward
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                spot_listing("BTC/USDT"),
                TimeFrame::Second1,
                Adjustment::None
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_candles(
                &ctx,
                spot_listing("BTC/USDT"),
                TimeFrame::Minute1,
                Adjustment::None
            )
            .await
            .is_err()
    );

    let mut candle_stream = adapter
        .subscribe_candles(
            &ctx,
            spot_listing("BTC/USDT"),
            TimeFrame::Minute1,
            Adjustment::None,
        )
        .await
        .unwrap();
    let sub_frame = wait_for_frame(&frames, "/ws/v5/business", "candle1m").await;
    assert!(sub_frame.contains(r#""op":"subscribe""#));

    push_tx
        .send((
            "/ws/v5/business".to_owned(),
            Frame::text(r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/business".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT"},"data":[["1700000000000","100","105","99","103","10","1010","1020","1"]]}"#,
            ),
        ))
        .unwrap();
    let candle = next_item(&mut candle_stream).await;
    assert_eq!(candle.close, d("103"));
    assert_eq!(candle.quote_volume, d("1020"));
    assert!(candle.is_closed);
    drop(candle_stream);
    wait_for_frame(&frames, "/ws/v5/business", r#""op":"unsubscribe""#).await;

    assert!(
        adapter
            .subscribe_order_book(&ctx, spot_listing(""), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 0)
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 10)
            .await
            .is_err()
    );

    let mut book5_stream = adapter
        .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 5)
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"books5""#).await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books5","instId":"BTC-USDT"},"data":[{"seqId":50,"ts":"1700000000000","bids":[["100","1","0","1"]],"asks":[["101","2","0","1"]]}]}"#,
            ),
        ))
        .unwrap();
    let b5_upd = next_item(&mut book5_stream).await;
    assert_eq!(b5_upd.listing, spot_listing("BTC/USDT"));
    assert!(b5_upd.is_snapshot);
    assert_eq!(b5_upd.last_sequence, 50);
    drop(book5_stream);

    let mut book_stream = adapter
        .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 50)
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"books""#).await;

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":99,"prevSeqId":98,"ts":"1700000000000","bids":[],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":100,"prevSeqId":-1,"ts":"1700000000000","bids":[["100","5","0","1"]],"asks":[["101","4","0","1"]]}]}"#,
            ),
        ))
        .unwrap();
    let snap = next_item(&mut book_stream).await;
    assert_eq!(snap.listing, spot_listing("BTC/USDT"));
    assert!(snap.is_snapshot);
    assert_eq!(snap.last_sequence, 100);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":101,"prevSeqId":100,"ts":"1700000001000","bids":[["100","6","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    let delta = next_item(&mut book_stream).await;
    assert!(!delta.is_snapshot);
    assert_eq!(delta.previous_sequence, Some(100));
    assert_eq!(delta.last_sequence, 101);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":105,"prevSeqId":104,"ts":"1700000002000","bids":[],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    let mut saw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !saw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), book_stream.recv()).await
        {
            saw_gap = true;
        }
    }
    assert!(saw_gap);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":200,"prevSeqId":-1,"ts":"1700000003000","bids":[["100","7","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    let resynced = next_item(&mut book_stream).await;
    assert!(resynced.is_snapshot);
    assert_eq!(resynced.last_sequence, 200);
    drop(book_stream);

    assert!(
        adapter
            .subscribe_trades(&ctx, spot_listing(""))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
            .await
            .is_err()
    );
    let mut trade_stream = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[{"tradeId":"77","ts":"1700000000000","px":"100.5","sz":"0.25","side":"buy"}]}"#,
            ),
        ))
        .unwrap();
    let trade = next_item(&mut trade_stream).await;
    assert_eq!(trade.id, 77);
    assert_eq!(trade.side, TradeSide::Buy);
    drop(trade_stream);

    assert!(
        adapter
            .subscribe_ticker(&ctx, spot_listing(""))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_ticker(&ctx, swap_listing("BTC/USDT:USDT"))
            .await
            .is_err()
    );
    let mut ticker_stream = adapter
        .subscribe_ticker(&ctx, swap_listing("BTC/USDT:USDT"))
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"tickers""#).await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(r#"{"arg":{"channel":"tickers","instId":"BTC-USDT-SWAP"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"tickers","instId":"BTC-USDT-SWAP"},"data":[{"instId":"OTHER-USDT-SWAP","ts":"1700000000000","open24h":"100","last":"102","vol24h":"500","volCcy24h":"5"},{"instId":"BTC-USDT-SWAP","ts":"1700000000000","open24h":"100","high24h":"110","low24h":"95","last":"102","vol24h":"500","volCcy24h":"5"}]}"#,
            ),
        ))
        .unwrap();
    let ticker = next_item(&mut ticker_stream).await;
    assert_eq!(ticker.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(ticker.quote_volume, Some(d("510")));
    drop(ticker_stream);

    assert_eq!(
        adapter
            .subscribe_force_orders(&ctx, spot_route())
            .await
            .err()
            .unwrap(),
        MarketError::UnsupportedCapability {
            route: spot_route(),
            capability: CapabilityId::ForceOrder,
        }
    );
    assert!(
        bad_adapter
            .subscribe_force_orders(&ctx, swap_route())
            .await
            .is_err()
    );
    let mut liq_stream = adapter
        .subscribe_force_orders(&ctx, swap_route())
        .await
        .unwrap();
    wait_for_frame(
        &frames,
        "/ws/v5/public",
        r#""channel":"liquidation-orders""#,
    )
    .await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":"bad"}"#,
            ),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[{"instId":"UNINDEXED-USDT-SWAP","details":[{"posSide":"long","bkPx":"10","sz":"1","ts":"1700000000000"}]},{"instId":"BTC-USDT-SWAP","details":[{"posSide":"short","bkPx":"65000","sz":"4","ts":"1700000000000"}]}]}"#,
            ),
        ))
        .unwrap();
    let liq = next_item(&mut liq_stream).await;
    assert_eq!(liq.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(liq.position_side, PositionSide::Short);
    assert_eq!(liq.price, d("65000"));
    drop(liq_stream);
    wait_for_frame(
        &frames,
        "/ws/v5/public",
        r#""op":"unsubscribe","args":[{"channel":"liquidation-orders""#,
    )
    .await;

    let mut err_stream = adapter
        .subscribe_trades(&ctx, spot_listing("ETH/USDT"))
        .await
        .unwrap();
    let sub_req = wait_for_frame(&frames, "/ws/v5/public", "ETH-USDT").await;
    let parsed_req: serde_json::Value = serde_json::from_str(&sub_req).unwrap();
    let latest_id = parsed_req["id"].as_str().unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(format!(
                r#"{{"event":"error","id":"{latest_id}","code":"60012","msg":"invalid"}}"#
            )),
        ))
        .unwrap();
    let mut saw_proto_close = false;
    let err_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < err_deadline {
        match tokio::time::timeout(Duration::from_millis(200), err_stream.recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Protocol)))) => {
                saw_proto_close = true;
            }
            Ok(None) => break,
            _ => {}
        }
    }
    assert!(saw_proto_close);

    let session = connect_ws(&ctx, &endpoints, OkxWsTarget::Public)
        .await
        .unwrap();
    session.close();
    assert_eq!(
        subscribe_session(
            session,
            &s("99"),
            &OkxWsFilter::Instrument {
                channel: s("trades"),
                inst_id: s("BTC-USDT"),
            },
        )
        .err()
        .unwrap(),
        MarketError::ServiceClosed
    );
}

#[tokio::test]
async fn disconnect_clears_catalog_and_resets_sub_id() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(AtomicUsize::new(0));
    let http_addr = spawn_okx_http_server(Arc::clone(&queries), Arc::clone(&mode)).await;
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (ws_addr, _push_tx) = spawn_okx_ws_server(Arc::clone(&frames)).await;
    let endpoints = OkxEndpoints::new(format!("http://{http_addr}"), format!("ws://{ws_addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints);
    let (ctx, _, _) = test_context(OkxRegion::Global);
    let cancel = CancellationToken::new();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    let loaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert!(!loaded.listings.is_empty());
    let spot_tickers = adapter.all_tickers(&ctx, spot_route()).await.unwrap();
    assert_eq!(spot_tickers.len(), 1);
    assert_eq!(spot_tickers[0].listing, spot_listing("BTC/USDT"));

    let sub1 = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    let frame1 = wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    assert!(frame1.contains(r#""id":"1""#));
    drop(sub1);
    wait_for_frame(&frames, "/ws/v5/public", r#""op":"unsubscribe""#).await;

    adapter.disconnect();
    adapter.disconnect();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    frames.lock().await.clear();
    let sub_after = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    let frame_after = wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    assert!(frame_after.contains(r#""id":"1""#));
    drop(sub_after);

    let reloaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert!(!reloaded.listings.is_empty());
    assert_eq!(
        adapter.all_tickers(&ctx, spot_route()).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn probe_target_tracks_region_and_endpoint_override() {
    let default_adapter = OkxAdapter::new();
    let (ctx, venues_tx, _) = test_context(OkxRegion::Global);
    assert_eq!(
        default_adapter.probe_target(&ctx),
        Some(VenueProbeTarget {
            route_key: OKX_ROUTE_KEY,
            url: Url::parse("wss://ws.okx.com/ws/v5/public").unwrap(),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
        })
    );

    for (region, expected_url) in [
        (
            OkxRegion::UnitedStatesAustralia,
            "wss://wsus.okx.com/ws/v5/public",
        ),
        (OkxRegion::Europe, "wss://wseea.okx.com/ws/v5/public"),
        (OkxRegion::Global, "wss://ws.okx.com/ws/v5/public"),
    ] {
        venues_tx
            .send(Arc::new(VenuesSnapshot {
                settings: VenueSettings {
                    okx_region: region,
                    ..VenueSettings::default()
                },
                generation: 2,
                longbridge_credentials_generation: 1,
            }))
            .unwrap();
        assert_eq!(
            default_adapter.probe_target(&ctx),
            Some(VenueProbeTarget {
                route_key: OKX_ROUTE_KEY,
                url: Url::parse(expected_url).unwrap(),
                label: SmolStr::new_static("OKX"),
                short_label: SmolStr::new_static("OKX"),
            })
        );
    }

    let override_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new(
        "http://127.0.0.1:8080",
        "ws://127.0.0.1:8080",
    ));
    assert_eq!(
        override_adapter.probe_target(&ctx),
        Some(VenueProbeTarget {
            route_key: OKX_ROUTE_KEY,
            url: Url::parse("ws://127.0.0.1:8080/ws/v5/public").unwrap(),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
        })
    );

    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("http://127.0.0.1", "://bad"));
    assert_eq!(bad_adapter.probe_target(&ctx), None);
}
