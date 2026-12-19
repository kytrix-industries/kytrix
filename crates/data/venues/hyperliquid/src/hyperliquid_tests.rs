use std::{
    io::Write,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use config::{hub::VenuesSnapshot, schema::VenueSettings, secret::InMemorySecretStore};
use data_core::{
    address::EvmAddress,
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use flate2::{Compression, write::DeflateEncoder};
use futures::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode, header::RETRY_AFTER};
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidOrderKind, HyperliquidTransferDirection,
        HyperliquidWalletUpdate,
    },
    instrument::{InstrumentKind, ListingKey, ListingStatus, QuantityKind},
    market::{Adjustment, CandleQuery, PositionSide, TimeFrame, TradeSide},
    prediction::{
        PredictionEventRef, PredictionEventsQuery, PredictionLegRef, PredictionMarketRef,
        PredictionOrderBookUpdate, PredictionRange,
    },
    venue::{CapabilityId, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, MarketFeedAdapter, PredictionAdapter, VenueAdapter, VenueContext,
        VenueProbeTarget,
    },
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::RouteKey,
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::HyperliquidAdapter,
    catalog::{
        CatalogIndex, derive_outcome_category, normalize_perp_coin, parse_compact_utc,
        parse_kv_description, resolve_outcome_title, resolve_side_label, substitute_template,
    },
    client::{map_transport_error, register_ws_sub},
    config::{
        DEFAULT_HTTP_URL, DEFAULT_WS_URL, HYPERLIQUID_MAX_ORDER_BOOK_DEPTH,
        HYPERLIQUID_OUTCOME_CORE, HyperliquidEndpoints, RateLimitConfig,
        is_valid_outcome_venue_name, is_valid_perp_dex_name, parse_route, timeframe_step_ms,
        timeframe_to_hl,
    },
    rate_limit::RateLimiter,
    wallet::parse_fill_direction,
    wire::{InfoTypeReq, WireDecimal, WireTradeSide, decode_fast_asset_ctxs, decode_ws_channel},
};

fn build_venue_ctx(reconnect: ReconnectPolicy) -> VenueContext {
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
        settings: VenueSettings::default(),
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

fn fast_rate_limit() -> RateLimitConfig {
    RateLimitConfig {
        capacity: 100_000,
        refill_interval: Duration::from_secs(1),
        max_retries: 2,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(20),
    }
}

fn deflate_b64(json: &str) -> String {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(json.as_bytes()).unwrap();
    let compressed = enc.finish().unwrap();
    STANDARD.encode(&compressed)
}

async fn read_incoming_body(mut body: Incoming) -> Bytes {
    let mut buf = BytesMut::new();
    while let Some(frame_res) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
    {
        if let Ok(frame) = frame_res
            && let Ok(data) = frame.into_data()
        {
            buf.extend_from_slice(&data);
        }
    }
    buf.freeze()
}

async fn spawn_http_server<F>(handler: F) -> SocketAddr
where
    F: Fn(serde_json::Value) -> (StatusCode, Option<&'static str>, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            let inner_rt = tokio::runtime::Handle::try_current().unwrap();
            inner_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let h = Arc::clone(&h);
                            async move {
                                let bytes = read_incoming_body(req.into_body()).await;
                                let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                                    .unwrap_or(serde_json::Value::Null);
                                let (status, retry_after, body) = h(parsed);
                                let mut builder = Response::builder().status(status);
                                if let Some(ra) = retry_after {
                                    builder = builder.header(RETRY_AFTER, ra);
                                }
                                Ok::<_, hyper::Error>(builder.body(body).unwrap())
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

enum MockWsCmd {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

struct MockWsServer {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<String>>>,
    tx: mpsc::UnboundedSender<MockWsCmd>,
}

async fn spawn_mock_ws_server() -> MockWsServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::unbounded_channel::<MockWsCmd>();
    let rx = Arc::new(tokio::sync::Mutex::new(rx));
    let recv_clone = Arc::clone(&received);
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let recv_inner = Arc::clone(&recv_clone);
            let rx_inner = Arc::clone(&rx);
            let inner_rt = tokio::runtime::Handle::try_current().unwrap();
            inner_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let recv_inner = Arc::clone(&recv_inner);
                            let rx_inner = Arc::clone(&rx_inner);
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                let ws_rt = tokio::runtime::Handle::try_current().unwrap();
                                ws_rt.spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let mut cmd_rx = rx_inner.lock().await;
                                    loop {
                                        tokio::select! {
                                            biased;
                                            cmd = cmd_rx.recv() => {
                                                match cmd {
                                                    Some(MockWsCmd::Text(t)) => {
                                                        if ws.send(Frame::text(t)).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Some(MockWsCmd::Binary(b)) => {
                                                        if ws.send(Frame::binary(b)).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Some(MockWsCmd::Close) | None => {
                                                        let _ = ws.send(Frame::close(yawc::close::CloseCode::Normal, [])).await;
                                                        break;
                                                    }
                                                }
                                            }
                                            frame = ws.next() => {
                                                match frame {
                                                    Some(f) if f.opcode() == OpCode::Text => {
                                                        let text = String::from_utf8_lossy(f.payload()).into_owned();
                                                        recv_inner.lock().push(text.clone());
                                                        if text.contains(r#""ping""#) {
                                                            let _ = ws.send(Frame::text(r#"{"channel":"pong"}"#)).await;
                                                        }
                                                    }
                                                    Some(f) if f.opcode() == OpCode::Close => break,
                                                    None => break,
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
    MockWsServer { addr, received, tx }
}

async fn next_item<T>(stream: &mut data_core::stream::DataStream<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), stream.recv()).await
            && let StreamEvent::Item(item) = ev
        {
            return item;
        }
    }
    panic!("timed out waiting for stream item");
}

fn mock_catalog_response(req: &serde_json::Value) -> Option<String> {
    let kind = req.get("type")?.as_str()?;
    let dex = req.get("dex").and_then(|v| v.as_str());
    match (kind, dex) {
        ("meta", None) => Some(
            serde_json::json!({
                "universe": [
                    { "name": "BTC", "szDecimals": 5, "isDelisted": false },
                    { "name": "kPEPE", "szDecimals": 0, "isDelisted": false },
                    { "name": "OLD", "szDecimals": 2, "isDelisted": true }
                ]
            })
            .to_string(),
        ),
        ("meta", Some("xyz")) => Some(
            serde_json::json!({
                "universe": [
                    { "name": "xyz:NVDA", "szDecimals": 2, "isDelisted": false },
                    { "name": "TSLA", "szDecimals": 3, "isDelisted": false }
                ]
            })
            .to_string(),
        ),
        ("spotMeta", _) => Some(
            serde_json::json!({
                "tokens": [
                    { "name": "USDC", "szDecimals": 8, "index": 0 },
                    { "name": "PURR", "szDecimals": 0, "index": 1 },
                    { "name": "HYPE", "szDecimals": 2, "index": 150 }
                ],
                "universe": [
                    { "tokens": [1, 0], "name": "PURR/USDC", "index": 0 },
                    { "tokens": [150, 0], "name": "@107", "index": 107 },
                    { "tokens": [150, 0], "name": "@108", "index": 108 },
                    { "tokens": [999, 0], "name": "@999", "index": 999 },
                    { "tokens": [1, 998], "name": "@998", "index": 998 }
                ]
            })
            .to_string(),
        ),
        ("perpDexs", _) => Some(
            serde_json::json!([
                null,
                { "name": "xyz" },
                { "name": "xyz" },
                { "name": "BAD!" },
                { "name": "a" },
                { "name": "toolong" }
            ])
            .to_string(),
        ),
        ("outcomeMeta", _) => Some(
            serde_json::json!({
                "outcomes": [
                    {
                        "outcome": 30011,
                        "name": "Recurring",
                        "description": "class:priceBinary|underlying:BTC|expiry:20261110-0600|targetPrice:74456",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "quoteToken": "USDC"
                    },
                    {
                        "outcome": 27037,
                        "name": "template:1",
                        "description": "competition:NBA|participantA:Pistons|participantB:Wizards|resolutionDeadline:20261117-0000|shortNameA:DET|shortNameB:WAS",
                        "sideSpecs": [
                            { "name": "template:{shortNameA}" },
                            { "name": "template:{shortNameB}" }
                        ],
                        "quoteToken": "USDC",
                        "venue": "out"
                    },
                    {
                        "outcome": 29102,
                        "name": "Team A Wins",
                        "description": "venueNote:group",
                        "sideSpecs": [],
                        "venue": "out"
                    },
                    {
                        "outcome": 29103,
                        "name": "Team B Wins",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "venue": "out"
                    },
                    {
                        "outcome": 29101,
                        "name": "Draw",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "venue": "out"
                    },
                    {
                        "outcome": 40001,
                        "name": "Plain Market",
                        "description": "tag:misc",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    },
                    {
                        "outcome": 40002,
                        "name": "Plain Market",
                        "description": "tag:dup",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    },
                    {
                        "outcome": 50001,
                        "name": "No Fallback Child",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    }
                ],
                "questions": [
                    {
                        "question": 620,
                        "name": "template:unknownTpl",
                        "description": "competition:UEFA|expiry:20261120-1830",
                        "fallbackOutcome": 29101,
                        "namedOutcomes": [29102, 29103, 99999],
                        "settledNamedOutcomes": [29103]
                    },
                    {
                        "question": 621,
                        "name": "Simple Question",
                        "description": "resolutionDeadline:20261201-1200",
                        "fallbackOutcome": null,
                        "namedOutcomes": [50001],
                        "settledNamedOutcomes": []
                    }
                ]
            })
            .to_string(),
        ),
        ("outcomeTemplates", _) => Some(
            serde_json::json!({
                "templates": [
                    { "id": 1, "name": "{participantA} vs {participantB}" }
                ]
            })
            .to_string(),
        ),
        _ => None,
    }
}

#[test]
fn config_and_route_capabilities() {
    let ep = HyperliquidEndpoints::default();
    assert_eq!(ep.info_url.as_str(), DEFAULT_HTTP_URL);
    assert_eq!(ep.ws_url.as_str(), DEFAULT_WS_URL);
    assert_eq!(ep.heartbeat_interval, Duration::from_secs(20));

    let rl = RateLimitConfig::default();
    assert_eq!(rl.capacity, 1_000);
    assert_eq!(rl.refill_interval, Duration::from_secs(60));
    assert_eq!(rl.max_retries, 3);
    assert_eq!(rl.base_retry_delay, Duration::from_millis(250));
    assert_eq!(rl.max_retry_delay, Duration::from_secs(30));

    let adapter = HyperliquidAdapter::default();
    assert_eq!(adapter.venue_id(), VenueId::Hyperliquid);
    assert!(adapter.market_feed().is_some());
    assert!(adapter.perp_stats().is_none());
    assert!(adapter.prediction_feed().is_some());
    assert!(adapter.hyperliquid_wallet().is_some());

    let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let core_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_dex = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let outcome_core = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_venue = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out");
    let bad_venue = VenueRoute::new_static(VenueId::Binance, "spot");
    let bad_scope = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/INVALID");

    assert_eq!(adapter.supported_timeframes(&core_perp).unwrap().len(), 14);
    assert_eq!(
        adapter.supported_adjustments(&core_spot).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(
        adapter.order_book_depth(&perp_dex).unwrap(),
        HYPERLIQUID_MAX_ORDER_BOOK_DEPTH
    );
    assert!(adapter.supported_timeframes(&outcome_core).is_ok());
    assert!(adapter.supported_timeframes(&outcome_venue).is_ok());
    assert!(adapter.supported_timeframes(&bad_venue).is_err());
    assert!(adapter.supported_adjustments(&bad_scope).is_err());
    assert!(adapter.order_book_depth(&bad_scope).is_err());

    assert!(is_valid_perp_dex_name("xy"));
    assert!(is_valid_perp_dex_name("abcd"));
    assert!(!is_valid_perp_dex_name("a"));
    assert!(!is_valid_perp_dex_name("abcde"));
    assert!(!is_valid_perp_dex_name("AB"));
    assert!(is_valid_outcome_venue_name("out_1-a"));
    assert!(!is_valid_outcome_venue_name(""));
    assert!(!is_valid_outcome_venue_name("bad/name"));
    assert!(parse_route(&bad_venue).is_err());
    assert!(parse_route(&bad_scope).is_err());

    for tf in [
        TimeFrame::Minute1,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute15,
        TimeFrame::Minute30,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour4,
        TimeFrame::Hour8,
        TimeFrame::Hour12,
        TimeFrame::Day1,
        TimeFrame::Day3,
        TimeFrame::Week1,
        TimeFrame::Month1,
    ] {
        assert!(timeframe_to_hl(tf).is_ok());
        assert!(timeframe_step_ms(tf) > 0);
    }
    assert!(timeframe_to_hl(TimeFrame::Second1).is_err());
}

#[test]
fn cold_catalog_index_resolution_and_outcome_helpers() {
    let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let core_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_dex = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let outcome_core = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_venue = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out");
    let bad_venue = VenueRoute::new_static(VenueId::Binance, "spot");

    let empty_index = CatalogIndex::default();
    assert!(
        empty_index
            .resolve_listing_for_coin("#300110", std::slice::from_ref(&core_perp))
            .is_none()
    );
    assert!(
        empty_index
            .resolve_listing_for_coin("@107", std::slice::from_ref(&core_spot))
            .is_none()
    );
    assert_eq!(
        empty_index.resolve_listing_for_coin("kPEPE", std::slice::from_ref(&core_perp)),
        Some(ListingKey::new(core_perp.clone(), "kPEPE/USDC:USDC"))
    );
    assert_eq!(
        empty_index.resolve_listing_for_coin("xyz:NVDA", std::slice::from_ref(&perp_dex)),
        Some(ListingKey::new(perp_dex.clone(), "NVDA/USDC:USDC"))
    );
    assert_eq!(
        empty_index.resolve_listing_for_coin("PURR/USDC", std::slice::from_ref(&core_spot)),
        Some(ListingKey::new(core_spot.clone(), "PURR/USDC"))
    );
    assert_eq!(
        empty_index
            .resolve_wire_coin(&ListingKey::new(core_perp.clone(), "kPEPE/USDC:USDC"))
            .unwrap()
            .as_str(),
        "kPEPE"
    );
    assert_eq!(
        empty_index
            .resolve_wire_coin(&ListingKey::new(perp_dex, "NVDA/USDC:USDC"))
            .unwrap()
            .as_str(),
        "xyz:NVDA"
    );
    assert_eq!(
        empty_index
            .resolve_wire_coin(&ListingKey::new(core_spot.clone(), "PURR/USDC"))
            .unwrap()
            .as_str(),
        "PURR/USDC"
    );
    for bad_cold_key in [
        ListingKey::new(core_perp.clone(), "BTC"),
        ListingKey::new(core_perp.clone(), "BTC/USDT:USDT"),
        ListingKey::new(core_perp.clone(), "/USDC:USDC"),
        ListingKey::new(core_perp, "BTC /USDC:USDC"),
        ListingKey::new(core_spot.clone(), "HYPE/USDC#108"),
        ListingKey::new(core_spot.clone(), "PURR"),
        ListingKey::new(core_spot, "PURR/"),
        ListingKey::new(outcome_core, "BTC > 74456 (Yes)"),
        ListingKey::new(outcome_venue, "Team A Wins (Yes)"),
        ListingKey::new(bad_venue, "BTC/USDT"),
    ] {
        assert!(matches!(
            empty_index.resolve_wire_coin(&bad_cold_key),
            Err(MarketError::ListingNotFound(_))
        ));
    }

    assert_eq!(
        normalize_perp_coin("xyz:NVDA", Some("xyz")),
        (SmolStr::new_static("NVDA"), SmolStr::new_static("xyz:NVDA"))
    );
    assert_eq!(
        normalize_perp_coin("TSLA", Some("xyz")),
        (SmolStr::new_static("TSLA"), SmolStr::new_static("xyz:TSLA"))
    );
    assert_eq!(
        normalize_perp_coin("BTC", None),
        (SmolStr::new_static("BTC"), SmolStr::new_static("BTC"))
    );

    let kv = parse_kv_description("a:1|bad|empty:|b:hello");
    assert_eq!(kv.get("a"), Some(&"1"));
    assert_eq!(kv.get("b"), Some(&"hello"));
    assert_eq!(
        substitute_template("{a}-{missing}-{unclosed", &kv).as_str(),
        "1-{missing}-{unclosed"
    );
    let mut tpls = ahash::AHashMap::new();
    tpls.insert(SmolStr::new_static("1"), SmolStr::new_static("T {a}"));
    assert_eq!(
        resolve_outcome_title("template:1", &kv, &tpls).as_str(),
        "T 1"
    );
    assert_eq!(
        resolve_outcome_title("template:nope", &kv, &tpls).as_str(),
        "nope"
    );
    let kv_rec_only = parse_kv_description("underlying:ETH");
    assert_eq!(
        resolve_outcome_title("Recurring", &kv_rec_only, &tpls).as_str(),
        "ETH"
    );
    assert_eq!(resolve_side_label("template:{b}", &kv).as_str(), "hello");
    assert_eq!(resolve_side_label("Yes", &kv).as_str(), "Yes");

    let empty_kv = parse_kv_description("");
    assert_eq!(
        derive_outcome_category(&empty_kv, Some("ven")).key.as_str(),
        "ven"
    );
    assert_eq!(
        derive_outcome_category(&empty_kv, None).key.as_str(),
        "other"
    );

    assert_eq!(parse_compact_utc("19700101-0000"), Some(UnixMillis::ZERO));
    assert!(parse_compact_utc("20261110-0600").is_some());
    assert!(parse_compact_utc("20260201-0000").is_some());
    for bad_ts in [
        "short",
        "abcd0101-0000",
        "2026aa01-0000",
        "202601aa-0000",
        "20260101-aa00",
        "20260101-00aa",
        "20261301-0000",
        "20260132-0000",
        "20260101-2400",
        "20260101-0060",
    ] {
        assert!(parse_compact_utc(bad_ts).is_none());
    }
}

#[test]
fn wire_dto_parsing_and_malformed_payload_defense() {
    assert_eq!(
        serde_json::from_str::<WireDecimal>(r#""12.34""#).unwrap().0,
        Decimal::new(1234, 2)
    );
    assert!(serde_json::from_str::<WireDecimal>(r#""not-a-dec""#).is_err());
    assert!(serde_json::from_str::<WireDecimal>("123").is_err());
    assert_eq!(
        serde_json::from_str::<WireTradeSide>(r#""B""#)
            .unwrap()
            .into_trade_side(),
        TradeSide::Buy
    );
    assert_eq!(
        serde_json::from_str::<WireTradeSide>(r#""A""#)
            .unwrap()
            .into_trade_side(),
        TradeSide::Sell
    );
    assert!(serde_json::from_str::<WireTradeSide>(r#""X""#).is_err());

    let dirs = [
        ("Open Long", HyperliquidFillDirection::OpenLong),
        ("Close Long", HyperliquidFillDirection::CloseLong),
        ("Open Short", HyperliquidFillDirection::OpenShort),
        ("Close Short", HyperliquidFillDirection::CloseShort),
        ("Long > Short", HyperliquidFillDirection::LongToShort),
        ("Short > Long", HyperliquidFillDirection::ShortToLong),
        (
            "Liquidated Cross Long",
            HyperliquidFillDirection::LiquidatedCrossLong,
        ),
        (
            "Liquidated Cross Short",
            HyperliquidFillDirection::LiquidatedCrossShort,
        ),
        (
            "Liquidated Isolated Long",
            HyperliquidFillDirection::LiquidatedIsolatedLong,
        ),
        (
            "Liquidated Isolated Short",
            HyperliquidFillDirection::LiquidatedIsolatedShort,
        ),
        (
            "Partial Borrow Liquidation",
            HyperliquidFillDirection::PartialBorrowLiquidation,
        ),
        (
            "Backstop Borrow Liquidation",
            HyperliquidFillDirection::BackstopBorrowLiquidation,
        ),
        (
            "Auto-Deleveraging",
            HyperliquidFillDirection::AutoDeleveraging,
        ),
        ("Settlement", HyperliquidFillDirection::Settlement),
        ("Net Child Vaults", HyperliquidFillDirection::NetChildVaults),
        ("Buy", HyperliquidFillDirection::Buy),
        ("Sell", HyperliquidFillDirection::Sell),
        (
            "Spot Dust Conversion",
            HyperliquidFillDirection::SpotDustConversion,
        ),
    ];
    for (raw, expected) in dirs {
        assert_eq!(parse_fill_direction(raw), Some(expected));
    }
    assert_eq!(parse_fill_direction("Unknown"), None);

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("to"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("io"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));

    assert!(decode_ws_channel::<u64>("not-json", &["x"]).is_none());
    assert!(decode_ws_channel::<u64>(r#"{"channel":"pong"}"#, &["x"]).is_none());
    assert!(decode_ws_channel::<u64>(r#"{"channel":"x","data":"bad"}"#, &["x"]).is_none());
    assert_eq!(
        decode_ws_channel::<u64>(r#"{"channel":"x","data":7}"#, &["x"]),
        Some(7)
    );

    assert!(decode_fast_asset_ctxs("!!!not-base64!!!", 1024).is_err());
    assert!(decode_fast_asset_ctxs(&STANDARD.encode(b"not-deflate"), 1024).is_err());
    let oversized = deflate_b64(&"a".repeat(2048));
    assert!(decode_fast_asset_ctxs(&oversized, 64).is_err());
    let bad_json = deflate_b64("not-json");
    assert!(decode_fast_asset_ctxs(&bad_json, 1024).is_err());
}

#[tokio::test]
async fn probe_target_resolves_valid_and_rejects_invalid_ws_url() {
    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::default();
    let target = adapter.probe_target(&ctx).unwrap();
    assert_eq!(
        target,
        VenueProbeTarget {
            route_key: RouteKey::new_static("venue:hyperliquid"),
            url: Url::parse(DEFAULT_WS_URL).unwrap(),
            label: SmolStr::new_static("Hyperliquid"),
            short_label: SmolStr::new_static("HL"),
        }
    );

    let custom_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static(DEFAULT_HTTP_URL),
            ws_url: SmolStr::new_static("ws://127.0.0.1:9001/ws"),
            heartbeat_interval: Duration::from_secs(15),
        },
        fast_rate_limit(),
    );
    let custom_target = custom_adapter.probe_target(&ctx).unwrap();
    assert_eq!(custom_target.url.as_str(), "ws://127.0.0.1:9001/ws");

    let bad_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static(DEFAULT_HTTP_URL),
            ws_url: SmolStr::new_static("://not-a-valid-url"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    assert!(bad_adapter.probe_target(&ctx).is_none());
}

#[tokio::test]
async fn rate_limiter_refill_cancel_and_http_retries() {
    let limiter = RateLimiter::new(RateLimitConfig {
        capacity: 4,
        refill_interval: Duration::from_millis(40),
        max_retries: 2,
        base_retry_delay: Duration::from_millis(10),
        max_retry_delay: Duration::from_millis(50),
    });
    assert_eq!(
        limiter.retry_delay(0, Some("10")),
        Duration::from_millis(50)
    );
    assert!(limiter.retry_delay(0, Some("invalid")) >= Duration::from_millis(10));
    assert!(limiter.retry_delay(1, None) >= Duration::from_millis(20));

    let cancel = CancellationToken::new();
    limiter.acquire(4, &cancel).await.unwrap();
    limiter.acquire(2, &cancel).await.unwrap();

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        limiter.acquire(2, &pre_cancelled).await,
        Err(MarketError::Cancelled)
    );

    let slow_limiter = RateLimiter::new(RateLimitConfig {
        capacity: 2,
        refill_interval: Duration::from_secs(60),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(10),
        max_retry_delay: Duration::from_millis(50),
    });
    let mid_cancel = CancellationToken::new();
    slow_limiter.acquire(2, &mid_cancel).await.unwrap();
    let trigger = mid_cancel.clone();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        trigger.cancel();
    });
    assert_eq!(
        slow_limiter.acquire(2, &mid_cancel).await,
        Err(MarketError::Cancelled)
    );

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let bad_url_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static(":::bad-url"),
            ..HyperliquidEndpoints::default()
        },
        fast_rate_limit(),
    );
    assert!(matches!(
        bad_url_adapter
            .load_catalog(&ctx, &CancellationToken::new())
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));

    let attempts = Arc::new(AtomicU32::new(0));
    let attempts_srv = Arc::clone(&attempts);
    let addr = spawn_http_server(move |req| {
        let n = attempts_srv.fetch_add(1, Ordering::SeqCst) + 1;
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "spotMeta" => {
                if n == 1 {
                    (StatusCode::TOO_MANY_REQUESTS, Some("0"), String::new())
                } else {
                    (
                        StatusCode::OK,
                        None,
                        serde_json::json!({ "tokens": [], "universe": [] }).to_string(),
                    )
                }
            }
            "meta" => (StatusCode::TOO_MANY_REQUESTS, None, String::new()),
            "perpDexs" => (StatusCode::INTERNAL_SERVER_ERROR, None, String::new()),
            "l2Book" => (StatusCode::BAD_REQUEST, None, String::new()),
            "recentTrades" => (StatusCode::OK, None, "not-json".to_owned()),
            _ => (StatusCode::OK, None, "[]".to_owned()),
        }
    })
    .await;

    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        RateLimitConfig {
            capacity: 1000,
            refill_interval: Duration::from_secs(1),
            max_retries: 1,
            base_retry_delay: Duration::from_millis(5),
            max_retry_delay: Duration::from_millis(20),
        },
    );

    assert_eq!(
        adapter
            .load_catalog(&ctx, &pre_cancelled)
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let pairs = adapter.spot_pairs(&ctx, spot_route.clone()).await.unwrap();
    assert!(pairs.is_empty());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    let cancel_retry = CancellationToken::new();
    let slow_retry_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        RateLimitConfig {
            capacity: 1000,
            refill_interval: Duration::from_secs(1),
            max_retries: 3,
            base_retry_delay: Duration::from_secs(10),
            max_retry_delay: Duration::from_secs(10),
        },
    );
    let c2 = cancel_retry.clone();
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel();
    });
    assert_eq!(
        slow_retry_adapter
            .load_catalog(&ctx, &cancel_retry)
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );

    assert_eq!(
        adapter
            .load_catalog(&ctx, &CancellationToken::new())
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );

    let err_500 = adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoTypeReq { kind: "perpDexs" },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err_500,
        MarketError::Network {
            retryable: true,
            ..
        }
    ));

    let err_400 = adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoTypeReq { kind: "l2Book" },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err_400, MarketError::Protocol { .. }));

    let err_json = adapter
        .client()
        .post_info::<_, Vec<serde_json::Value>>(
            &ctx,
            &InfoTypeReq {
                kind: "recentTrades",
            },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err_json, MarketError::Protocol { .. }));

    let raw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let raw_addr = raw_listener.local_addr().unwrap();
    rt.spawn(async move {
        if let Ok((mut stream, _)) = raw_listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n")
                .await;
        }
    });
    let big_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{raw_addr}/info")),
            ..HyperliquidEndpoints::default()
        },
        fast_rate_limit(),
    );
    let err_too_large = big_adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoTypeReq { kind: "allMids" },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err_too_large, MarketError::Network { .. }));

    let dead_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static("http://127.0.0.1:1/info"),
            ws_url: SmolStr::new_static("ws://:::bad"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    assert!(matches!(
        dead_adapter
            .load_catalog(&ctx, &CancellationToken::new())
            .await
            .unwrap_err(),
        MarketError::Network { .. }
    ));
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    assert!(
        dead_adapter
            .subscribe_fast_contexts(&ctx, vec![perp_route])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn catalog_stage_and_endpoint_error_propagation() {
    let fail_stage = Arc::new(Mutex::new(SmolStr::new_static("")));
    let fail_srv = Arc::clone(&fail_stage);
    let addr = spawn_http_server(move |req| {
        let target = fail_srv.lock().clone();
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let has_dex = req.get("dex").and_then(|v| v.as_str()).is_some();
        let stage_key = if kind == "meta" && has_dex {
            "meta_dex"
        } else {
            kind
        };
        if target.as_str() == stage_key || target.as_str() == "ALL" {
            return (StatusCode::INTERNAL_SERVER_ERROR, None, String::new());
        }
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://:::bad"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    for stage in [
        "spotMeta",
        "perpDexs",
        "outcomeMeta",
        "outcomeTemplates",
        "meta_dex",
    ] {
        *fail_stage.lock() = SmolStr::new_static(stage);
        assert!(
            adapter
                .load_catalog(&ctx, &CancellationToken::new())
                .await
                .is_err()
        );
    }

    *fail_stage.lock() = SmolStr::new_static("");
    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let perp_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == perp_route)
        .expect("core perp listing");
    assert_eq!(perp_listing.settle(), Some("USDC"));
    assert_eq!(perp_listing.description, None);
    assert_eq!(
        perp_listing.unified_symbol(),
        format!("{}/USDC:USDC", perp_listing.base())
    );
    let spot_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == spot_route)
        .expect("core spot listing");
    assert_eq!(spot_listing.settle(), None);
    assert_eq!(spot_listing.description, None);
    assert_eq!(
        spot_listing.unified_symbol(),
        format!("{}/{}", spot_listing.base(), spot_listing.quote())
    );
    let dex_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == dex_route)
        .expect("dex perp listing");
    assert_eq!(dex_listing.settle(), Some("USDC"));
    assert_eq!(
        dex_listing.unified_symbol(),
        format!("{}/USDC:USDC", dex_listing.base())
    );
    let out_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == out_route)
        .expect("outcome listing");
    assert_eq!(out_listing.settle(), None);
    assert_eq!(out_listing.unified_symbol(), out_listing.key.symbol);

    let bad_route = VenueRoute::new_static(VenueId::Binance, "spot");
    let btc = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");
    let unknown = ListingKey::new(perp_route.clone(), "UNKNOWN");
    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();

    let bad_event = PredictionEventRef {
        route: bad_route.clone(),
        event_id: SmolStr::new_static("o:30011"),
    };
    let ok_event = PredictionEventRef {
        route: out_route.clone(),
        event_id: SmolStr::new_static("o:30011"),
    };
    let ok_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ok_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    let bad_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ok_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("bad"),
    };

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Second1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(&ctx, btc.clone(), TimeFrame::Second1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(&ctx, unknown.clone(), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(adapter.order_book(&ctx, unknown.clone(), 5).await.is_err());
    assert!(
        adapter
            .subscribe_order_book(&ctx, unknown.clone(), 5)
            .await
            .is_err()
    );
    assert!(adapter.trades(&ctx, unknown.clone(), 5).await.is_err());
    assert!(
        adapter
            .subscribe_trades(&ctx, unknown.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_ticker(&ctx, unknown.clone())
            .await
            .is_err()
    );
    assert!(adapter.all_tickers(&ctx, bad_route.clone()).await.is_err());
    assert!(
        adapter
            .ticker(&ctx, ListingKey::new(bad_route.clone(), "BTC"))
            .await
            .is_err()
    );

    assert!(
        adapter
            .prediction_event(&ctx, bad_event.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_series(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                PredictionRange::Day1
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(&ctx, bad_event.clone(), vec![ok_leg.clone()])
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(&ctx, ok_event.clone(), vec![bad_leg.clone()])
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone()
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(
                &ctx,
                ok_event.clone(),
                vec![bad_leg.clone()],
                bad_leg.clone()
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_order_book(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_order_book(
                &ctx,
                ok_event.clone(),
                vec![bad_leg.clone()],
                bad_leg.clone(),
            )
            .await
            .is_err()
    );

    assert!(
        adapter
            .spot_state(&ctx, bad_route.clone(), user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .perpetual_state(&ctx, bad_route.clone(), user)
            .await
            .is_err()
    );
    assert!(adapter.spot_pairs(&ctx, bad_route.clone()).await.is_err());
    assert!(
        adapter
            .open_orders(&ctx, bad_route.clone(), user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .historical_orders(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills(&ctx, vec![bad_route.clone()], user, false)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![bad_route.clone()],
                user,
                UnixMillis::ZERO,
                UnixMillis::ZERO,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_ledger(&ctx, vec![bad_route.clone()], user, UnixMillis::ZERO)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_user_fills(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_user_ledger(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_fast_contexts(&ctx, vec![bad_route.clone()])
            .await
            .is_err()
    );

    for stage in ["outcomeMeta", "outcomeTemplates", "spotMetaAndAssetCtxs"] {
        *fail_stage.lock() = SmolStr::new_static(stage);
        assert!(
            adapter
                .prediction_events(
                    &ctx,
                    PredictionEventsQuery {
                        venue: VenueId::Hyperliquid,
                        category: None,
                        search: None,
                        cursor: None,
                        page_size: 5,
                    },
                )
                .await
                .is_err()
        );
    }
    for stage in ["outcomeMeta", "outcomeTemplates"] {
        *fail_stage.lock() = SmolStr::new_static(stage);
        assert!(
            adapter
                .prediction_event(&ctx, ok_event.clone())
                .await
                .is_err()
        );
    }

    *fail_stage.lock() = SmolStr::new_static("ALL");
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(adapter.order_book(&ctx, btc.clone(), 5).await.is_err());
    assert!(adapter.trades(&ctx, btc.clone(), 5).await.is_err());
    assert!(adapter.all_tickers(&ctx, perp_route.clone()).await.is_err());
    assert!(adapter.all_tickers(&ctx, dex_route.clone()).await.is_err());
    assert!(adapter.all_tickers(&ctx, spot_route.clone()).await.is_err());
    assert!(adapter.all_tickers(&ctx, out_route.clone()).await.is_err());
    assert!(
        adapter
            .prediction_series(
                &ctx,
                ok_event.clone(),
                vec![ok_leg.clone()],
                PredictionRange::Day1
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(&ctx, ok_event.clone(), vec![ok_leg.clone()], ok_leg.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .spot_state(&ctx, spot_route.clone(), user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .perpetual_state(&ctx, perp_route.clone(), user)
            .await
            .is_err()
    );
    assert!(adapter.spot_pairs(&ctx, spot_route.clone()).await.is_err());
    assert!(
        adapter
            .open_orders(&ctx, perp_route.clone(), user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .historical_orders(&ctx, vec![perp_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills(&ctx, vec![perp_route.clone()], user, false)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::ZERO,
                UnixMillis::new(1000).unwrap(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_ledger(&ctx, vec![perp_route.clone()], user, UnixMillis::ZERO)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn catalog_market_feed_and_prediction_rest_end_to_end() {
    let addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        let body = match kind {
            "candleSnapshot" => {
                let coin = req["req"]["coin"].as_str().unwrap_or("");
                if coin == "#300110" {
                    serde_json::json!([
                        { "t": 1_700_000_060_000i64, "T": 1_700_000_119_999i64, "s": "#300110", "i": "1m", "o": "0.60", "h": "0.65", "l": "0.59", "c": "0.62", "v": "100" },
                        { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "#300110", "i": "1m", "o": "0.55", "h": "0.60", "l": "0.54", "c": "0.60", "v": "50" }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        { "t": 1_700_000_120_000i64, "T": 1_700_000_179_999i64, "s": coin, "i": "1m", "o": "102", "h": "103", "l": "101", "c": "102.5", "v": "3" },
                        { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": coin, "i": "1m", "o": "100", "h": "101", "l": "99", "c": "100.5", "v": "1" },
                        { "t": 1_700_000_060_000i64, "T": 1_700_000_119_999i64, "s": coin, "i": "1m", "o": "100.5", "h": "102", "l": "100", "c": "102", "v": "2" }
                    ])
                    .to_string()
                }
            }
            "l2Book" => {
                let coin = req["coin"].as_str().unwrap_or("");
                serde_json::json!({
                    "coin": coin,
                    "time": 1_700_000_500_000i64,
                    "levels": [
                        [
                            { "px": "99.5", "sz": "10.0", "n": 2 },
                            { "px": "99.0", "sz": "20.0", "n": 3 }
                        ],
                        [
                            { "px": "100.5", "sz": "5.0", "n": 1 },
                            { "px": "101.0", "sz": "8.0", "n": 4 }
                        ]
                    ]
                })
                .to_string()
            }
            "recentTrades" => {
                let coin = req["coin"].as_str().unwrap_or("");
                serde_json::json!([
                    { "coin": coin, "side": "B", "px": "100.2", "sz": "1.5", "time": 1_700_000_600_000i64, "tid": 101 },
                    { "coin": coin, "side": "A", "px": "100.1", "sz": "2.0", "time": 1_700_000_601_000i64, "tid": 102 }
                ])
                .to_string()
            }
            "metaAndAssetCtxs" if dex == Some("xyz") => serde_json::json!([
                {
                    "universe": [
                        { "name": "xyz:NVDA", "szDecimals": 2 },
                        { "name": "TSLA", "szDecimals": 3 }
                    ]
                },
                [
                    { "prevDayPx": "140.0", "markPx": "145.0", "midPx": "145.1", "oraclePx": "144.9", "dayBaseVlm": "500", "dayNtlVlm": "72500" },
                    { "prevDayPx": "250.0", "markPx": "255.0", "dayBaseVlm": "100", "dayNtlVlm": "25500" }
                ]
            ])
            .to_string(),
            "metaAndAssetCtxs" => serde_json::json!([
                {
                    "universe": [
                        { "name": "BTC", "szDecimals": 5 }
                    ]
                },
                [
                    { "prevDayPx": "65000.0", "markPx": "68000.5", "midPx": "68001.0", "oraclePx": "68000.0", "dayBaseVlm": "1200", "dayNtlVlm": "81600000" }
                ]
            ])
            .to_string(),
            "spotMetaAndAssetCtxs" => serde_json::json!([
                {
                    "tokens": [
                        { "name": "USDC", "szDecimals": 8, "index": 0 },
                        { "name": "PURR", "szDecimals": 0, "index": 1 },
                        { "name": "HYPE", "szDecimals": 2, "index": 150 }
                    ],
                    "universe": [
                        { "tokens": [1, 0], "name": "PURR/USDC", "index": 0 },
                        { "tokens": [150, 0], "name": "@107", "index": 107 },
                        { "tokens": [150, 0], "name": "@108", "index": 108 },
                        { "tokens": [999, 0], "name": "@999", "index": 999 }
                    ]
                },
                [
                    { "prevDayPx": "0.1", "markPx": "0.2" },
                    { "coin": "PURR/USDC", "prevDayPx": "0.10", "markPx": "0.12", "midPx": "0.121", "dayBaseVlm": "1000", "dayNtlVlm": "120" },
                    { "coin": "@107", "prevDayPx": "20.0", "markPx": "22.0", "dayBaseVlm": "500", "dayNtlVlm": "11000" },
                    { "coin": "@108", "prevDayPx": "20.0", "markPx": "22.1", "dayBaseVlm": "100", "dayNtlVlm": "2210" },
                    { "coin": "@999", "prevDayPx": "1.0", "markPx": "1.1" },
                    { "coin": "#300110", "prevDayPx": "0.50", "markPx": "0.61", "midPx": "0.62", "dayBaseVlm": "100", "dayNtlVlm": "6200" },
                    { "coin": "#300111", "prevDayPx": "0.50", "markPx": "0.39", "dayBaseVlm": "100", "dayNtlVlm": "3800" },
                    { "coin": "#291020", "prevDayPx": "0.40", "markPx": "0.45", "dayNtlVlm": "1500" }
                ]
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(loaded.scopes.len(), 5);
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_SPOT
            && l.key.symbol.as_str() == "HYPE/USDC"
            && l.kind() == InstrumentKind::Spot
            && l.description.is_none()
            && l.unified_symbol() == "HYPE/USDC"
            && l.price_decimals() == 6
            && l.qty_decimals() == 2
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_SPOT
            && l.key.symbol.as_str() == "HYPE/USDC#108"
            && l.unified_symbol() == "HYPE/USDC#108"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_PERP
            && l.key.symbol.as_str() == "BTC/USDC:USDC"
            && l.native_symbol.as_str() == "BTC"
            && l.price_decimals() == 1
            && l.qty_decimals() == 5
            && l.status == ListingStatus::Trading
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_PERP
            && l.key.symbol.as_str() == "kPEPE/USDC:USDC"
            && l.native_symbol.as_str() == "kPEPE"
            && l.base() == "kPEPE"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_PERP
            && l.key.symbol.as_str() == "OLD/USDC:USDC"
            && l.status == ListingStatus::Expired
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == "perp-dex/xyz"
            && l.key.symbol.as_str() == "NVDA/USDC:USDC"
            && l.native_symbol.as_str() == "xyz:NVDA"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == "outcome-venue/out"
            && l.key.symbol.as_str() == "Pistons vs Wizards (DET)"
            && l.base() == "DET"
            && l.native_symbol.as_str() == "#270370"
            && l.kind() == InstrumentKind::Outcome
            && l.quantity_kind == QuantityKind::OutcomeShares
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_OUTCOME_CORE
            && l.key.symbol.as_str() == "BTC > 74456 (Yes)"
            && l.native_symbol.as_str() == "#300110"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_OUTCOME_CORE
            && l.key.symbol.as_str() == "Plain Market (Yes)#40002"
            && l.native_symbol.as_str() == "#400020"
    }));

    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        "BTC/USDC:USDC",
    );
    let hype = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        "HYPE/USDC",
    );
    let nvda = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz"),
        "NVDA/USDC:USDC",
    );
    let unknown = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        "UNKNOWN",
    );

    let candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: hype.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: None,
                end: UnixMillis::new(1_700_000_200_000),
                limit: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(candles.len(), 2);
    assert_eq!(
        candles[0].open_time,
        UnixMillis::new(1_700_000_060_000).unwrap()
    );
    assert_eq!(
        candles[1].open_time,
        UnixMillis::new(1_700_000_120_000).unwrap()
    );

    let candles_explicit = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: btc.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: UnixMillis::new(1_700_000_000_000),
                end: UnixMillis::new(1_700_000_200_000),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(candles_explicit.len(), 3);

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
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
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::Forward,
                    start: None,
                    end: None,
                    limit: 10,
                },
            )
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: UnixMillis::new(2000),
                    end: UnixMillis::new(1000),
                    limit: 10,
                },
            )
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: unknown.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 10,
                },
            )
            .await
            .unwrap_err(),
        MarketError::ListingNotFound(_)
    ));

    let ob = adapter.order_book(&ctx, nvda.clone(), 1).await.unwrap();
    assert_eq!(ob.bids.len(), 1);
    assert_eq!(ob.asks.len(), 1);
    assert_eq!(ob.bids[0].price, Decimal::new(995, 1));

    let trades = adapter.trades(&ctx, btc.clone(), 1).await.unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert!(
        adapter
            .trades(&ctx, btc.clone(), 0)
            .await
            .unwrap()
            .is_empty()
    );

    let fo_err = adapter
        .subscribe_force_orders(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(
        fo_err,
        MarketError::UnsupportedCapability {
            capability: CapabilityId::ForceOrder,
            ..
        }
    ));

    let t_btc = adapter.ticker(&ctx, btc.clone()).await.unwrap();
    assert_eq!(t_btc.last, Decimal::new(680010, 1));
    assert_eq!(t_btc.index_price, Some(Decimal::new(680000, 1)));
    assert!(matches!(
        adapter.ticker(&ctx, unknown.clone()).await.unwrap_err(),
        MarketError::ListingNotFound(_)
    ));

    let dex_tickers = adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz"),
        )
        .await
        .unwrap();
    assert_eq!(dex_tickers.len(), 2);
    assert_eq!(dex_tickers[0].listing, nvda);

    let spot_tickers = adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        )
        .await
        .unwrap();
    assert!(spot_tickers.iter().any(|t| t.listing == hype));

    let fresh_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    let fresh_spot_tickers = fresh_adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        )
        .await
        .unwrap();
    assert!(fresh_spot_tickers.iter().any(|t| t.listing == hype));
    assert!(
        fresh_spot_tickers
            .iter()
            .any(|t| t.listing.symbol.as_str() == "HYPE/USDC#108")
    );
    assert!(
        !fresh_spot_tickers
            .iter()
            .any(|t| t.listing.symbol.as_str() == "@999")
    );

    let out_tickers = adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
        )
        .await
        .unwrap();
    assert_eq!(out_tickers.len(), 2);

    let page1 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                cursor: None,
                page_size: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.events.len(), 2);
    assert_eq!(page1.next_cursor, Some(SmolStr::new_static("2")));
    assert!(page1.categories.len() >= 2);

    let page2 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                cursor: page1.next_cursor.clone(),
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page2.events.len(), 4);
    assert!(page2.next_cursor.is_none());

    let page_oob = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: Some(SmolStr::new_static("crypto")),
                search: Some(SmolStr::new_static("yes")),
                cursor: Some(SmolStr::new_static("99")),
                page_size: 5,
            },
        )
        .await
        .unwrap();
    assert!(page_oob.events.is_empty());

    assert!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    cursor: None,
                    page_size: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Hyperliquid,
                    category: None,
                    search: None,
                    cursor: Some(SmolStr::new_static("bad")),
                    page_size: 5,
                },
            )
            .await
            .is_err()
    );

    let q_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out"),
        event_id: SmolStr::new_static("q:620"),
    };
    let q_detail = adapter.prediction_event(&ctx, q_ref).await.unwrap();
    assert_eq!(q_detail.markets.len(), 3);
    assert!(q_detail.markets[0].open);
    assert!(!q_detail.markets[1].open);

    let q2_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
        event_id: SmolStr::new_static("q:621"),
    };
    let q2_detail = adapter.prediction_event(&ctx, q2_ref).await.unwrap();
    assert_eq!(q2_detail.markets.len(), 1);

    let o_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
        event_id: SmolStr::new_static("o:30011"),
    };
    let o_detail = adapter.prediction_event(&ctx, o_ref.clone()).await.unwrap();
    assert_eq!(o_detail.markets.len(), 1);
    assert_eq!(o_detail.markets[0].legs[0].leg.leg_id.as_str(), "300110");

    for bad_id in ["q:bad", "q:9999", "o:bad", "o:9999", "x:1"] {
        assert!(
            adapter
                .prediction_event(
                    &ctx,
                    PredictionEventRef {
                        route: o_ref.route.clone(),
                        event_id: SmolStr::new(bad_id),
                    },
                )
                .await
                .is_err()
        );
    }

    let leg_ref = o_detail.markets[0].legs[0].leg.clone();
    for range in PredictionRange::ALL {
        let series = adapter
            .prediction_series(&ctx, o_ref.clone(), vec![leg_ref.clone()], range)
            .await
            .unwrap();
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].points.len(), 2);
        assert_eq!(series[0].points[0].probability, Decimal::new(60, 2));
    }

    let bad_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: o_ref.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("not-a-num"),
    };
    assert!(
        adapter
            .prediction_series(&ctx, o_ref.clone(), vec![bad_leg], PredictionRange::Day1)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(&ctx, o_ref.clone(), Vec::new())
            .await
            .is_err()
    );

    let pred_ob = adapter
        .prediction_order_book(&ctx, o_ref, vec![leg_ref.clone()], leg_ref)
        .await
        .unwrap();
    assert_eq!(pred_ob.tick_size, Decimal::new(1, 4));
    assert_eq!(pred_ob.bids.len(), 2);
}

#[tokio::test]
async fn cold_start_spot_collision_disambiguation_matches_loaded_catalog() {
    let addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let body = match kind {
            "meta" => serde_json::json!({ "universe": [] }).to_string(),
            "perpDexs" => serde_json::json!([null]).to_string(),
            "outcomeMeta" => serde_json::json!({ "outcomes": [], "questions": [] }).to_string(),
            "outcomeTemplates" => serde_json::json!({ "templates": [] }).to_string(),
            "spotMeta" => serde_json::json!({
                "tokens": [
                    { "name": "USDC", "szDecimals": 8, "index": 0 },
                    { "name": "HYPE", "szDecimals": 2, "index": 150 }
                ],
                "universe": [
                    { "tokens": [150, 0], "name": "@107", "index": 107 },
                    { "tokens": [150, 0], "name": "HYPE/USDC", "index": 108 }
                ]
            })
            .to_string(),
            "spotMetaAndAssetCtxs" => serde_json::json!([
                {
                    "tokens": [
                        { "name": "USDC", "szDecimals": 8, "index": 0 },
                        { "name": "HYPE", "szDecimals": 2, "index": 150 }
                    ],
                    "universe": [
                        { "tokens": [150, 0], "name": "@107", "index": 107 },
                        { "tokens": [150, 0], "name": "HYPE/USDC", "index": 108 }
                    ]
                },
                [
                    { "coin": "@107", "prevDayPx": "20.0", "markPx": "22.0", "midPx": "22.0" },
                    { "coin": "HYPE/USDC", "prevDayPx": "20.0", "markPx": "23.0", "midPx": "23.0" }
                ]
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let cold_tickers = adapter.all_tickers(&ctx, spot_route.clone()).await.unwrap();
    let cold_symbols: Vec<&str> = cold_tickers
        .iter()
        .map(|t| t.listing.symbol.as_str())
        .collect();
    assert_eq!(cold_symbols, vec!["HYPE/USDC", "HYPE/USDC#108"]);

    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    let loaded_symbols: Vec<&str> = loaded
        .listings
        .iter()
        .filter(|l| l.key.route == spot_route)
        .map(|l| l.key.symbol.as_str())
        .collect();
    assert_eq!(loaded_symbols, vec!["HYPE/USDC", "HYPE/USDC#108"]);
}

#[tokio::test]
async fn wallet_rest_endpoints_and_funding_since_open() {
    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();
    let other = "0x2222222222222222222222222222222222222222";
    let user_hex = user.to_hex();
    let user_hex_srv = user_hex.clone();

    let addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        let body = match kind {
            "spotClearinghouseState" => serde_json::json!({
                "balances": [
                    { "coin": "USDC", "total": "1250.50", "hold": "50.25" },
                    { "coin": "HYPE", "total": "10.0", "hold": "0.0" }
                ]
            })
            .to_string(),
            "clearinghouseState" if dex == Some("xyz") => serde_json::json!({
                "assetPositions": [
                    {
                        "position": {
                            "coin": "xyz:NVDA",
                            "szi": "-5.0",
                            "entryPx": "150.0",
                            "positionValue": "725.0",
                            "unrealizedPnl": "25.0",
                            "liquidationPx": "190.0",
                            "marginUsed": "100.0"
                        }
                    }
                ]
            })
            .to_string(),
            "clearinghouseState" => serde_json::json!({
                "assetPositions": [
                    {
                        "position": {
                            "coin": "BTC",
                            "szi": "0.5",
                            "entryPx": "60000.0",
                            "positionValue": "34000.0",
                            "unrealizedPnl": "4000.0",
                            "liquidationPx": "50000.0",
                            "marginUsed": "3400.0",
                            "cumFunding": {
                                "allTime": "123.45",
                                "sinceOpen": "-14.7525",
                                "sinceChange": "-2.0"
                            }
                        }
                    },
                    {
                        "position": {
                            "coin": "ETH",
                            "szi": "0.0",
                            "unrealizedPnl": "0.0"
                        }
                    },
                    {
                        "position": {
                            "coin": "xyz:NVDA",
                            "szi": "2.0",
                            "unrealizedPnl": "1.0"
                        }
                    }
                ]
            })
            .to_string(),
            "frontendOpenOrders" if dex == Some("xyz") => serde_json::json!([
                { "coin": "xyz:NVDA", "side": "B", "limitPx": "140.0", "sz": "1.0", "oid": 10, "timestamp": 1_700_000_000_000i64, "orderType": "Market", "reduceOnly": false },
                { "coin": "xyz:NVDA", "side": "A", "limitPx": "160.0", "sz": "1.0", "oid": 11, "timestamp": 1_700_000_001_000i64, "orderType": "Stop Market", "triggerPx": "159.0", "reduceOnly": true },
                { "coin": "xyz:NVDA", "side": "A", "limitPx": "161.0", "sz": "1.0", "oid": 12, "timestamp": 1_700_000_002_000i64, "orderType": "Stop Limit", "triggerPx": "160.5", "reduceOnly": false },
                { "coin": "xyz:NVDA", "side": "B", "limitPx": "130.0", "sz": "1.0", "oid": 13, "timestamp": 1_700_000_003_000i64, "orderType": "Take Profit Market", "triggerPx": "131.0", "reduceOnly": true },
                { "coin": "xyz:NVDA", "side": "B", "limitPx": "129.0", "sz": "1.0", "oid": 14, "timestamp": 1_700_000_004_000i64, "orderType": "Take Profit Limit", "triggerPx": "129.5", "reduceOnly": false }
            ])
            .to_string(),
            "frontendOpenOrders" => {
                if req["user"].as_str() == Some(other) {
                    serde_json::json!([
                        { "coin": "BTC", "side": "B", "limitPx": "60000", "sz": "1", "oid": 99, "timestamp": 1_700_000_000_000i64, "orderType": "Stop Market" }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        { "coin": "BTC", "side": "B", "limitPx": "65000.0", "sz": "0.25", "oid": 1, "timestamp": 1_700_000_000_000i64, "orderType": "Limit", "reduceOnly": false },
                        { "coin": "@107", "side": "A", "limitPx": "25.0", "sz": "10.0", "oid": 2, "timestamp": 1_700_000_000_500i64, "reduceOnly": false }
                    ])
                    .to_string()
                }
            }
            "historicalOrders" => {
                if req["user"].as_str() == Some(other) {
                    serde_json::json!([
                        {
                            "order": { "coin": "BTC", "side": "B", "limitPx": "66000.0", "sz": "0.5", "oid": 59, "timestamp": 1_700_000_000_000i64, "orderType": "Stop Limit" },
                            "status": "canceled",
                            "statusTimestamp": 1_700_000_010_000i64
                        }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        {
                            "order": { "coin": "BTC", "side": "B", "limitPx": "66000.0", "sz": "0.0", "origSz": "0.5", "oid": 50, "timestamp": 1_700_000_000_000i64, "orderType": "Limit", "reduceOnly": false },
                            "status": "filled",
                            "statusTimestamp": 1_700_000_010_000i64
                        },
                        {
                            "order": { "coin": "@107", "side": "A", "limitPx": "24.0", "sz": "5.0", "oid": 51, "timestamp": 1_700_000_000_000i64, "orderType": "Limit", "reduceOnly": false },
                            "status": "canceled",
                            "statusTimestamp": 1_700_000_020_000i64
                        }
                    ])
                    .to_string()
                }
            }
            "userFills" | "userFillsByTime" => serde_json::json!([
                {
                    "coin": "BTC", "px": "67000.0", "sz": "0.1", "side": "B", "time": 1_700_000_100_000i64,
                    "startPosition": "0.0", "dir": "Open Long", "closedPnl": "0.0", "fee": "1.5", "feeToken": "USDC", "tid": 500
                },
                {
                    "coin": "xyz:NVDA", "px": "145.0", "sz": "1.0", "side": "A", "time": 1_700_000_200_000i64,
                    "startPosition": "1.0", "dir": "Liquidated Cross Long", "closedPnl": "-50.0", "fee": "0.2", "feeToken": "USDC", "tid": 501,
                    "liquidation": { "liquidatedUser": user_hex_srv.as_str(), "markPx": "145.0", "method": "market" }
                },
                {
                    "coin": "#300110", "px": "0.60", "sz": "10.0", "side": "B", "time": 1_700_000_300_000i64,
                    "startPosition": "0.0", "dir": "Buy", "closedPnl": "0.0", "fee": "0.01", "feeToken": "USDC", "tid": 502
                },
                {
                    "coin": "@107", "px": "22.0", "sz": "2.0", "side": "B", "time": 1_700_000_400_000i64,
                    "startPosition": "0.0", "dir": "Buy", "closedPnl": "0.0", "fee": "0.05", "feeToken": "USDC", "tid": 503
                }
            ])
            .to_string(),
            "userNonFundingLedgerUpdates" => serde_json::json!([
                { "time": 1_700_000_001_000i64, "hash": "0x1", "delta": { "type": "deposit", "usdc": "1000.0" } },
                { "time": 1_700_000_002_000i64, "hash": "0x2", "delta": { "type": "withdraw", "usdc": "200.0" } },
                { "time": 1_700_000_003_000i64, "hash": "0x3", "delta": { "type": "spotTransfer", "token": "HYPE", "amount": "5.0", "usdcValue": "110.0", "user": other, "destination": user_hex_srv.as_str() } },
                { "time": 1_700_000_004_000i64, "hash": "0x4", "delta": { "type": "send", "coin": "PURR", "amount": "50.0", "usdcValue": "6.0", "user": user_hex_srv.as_str(), "destination": other } },
                { "time": 1_700_000_005_000i64, "hash": "0x5", "delta": { "type": "accountClassTransfer", "usdc": "300.0", "toPerp": true } },
                { "time": 1_700_000_006_000i64, "hash": "0x6", "delta": { "type": "accountClassTransfer", "usdc": "150.0", "toPerp": false } },
                { "time": 1_700_000_007_000i64, "hash": "0x7", "delta": { "type": "vaultWithdraw", "netWithdrawnUsd": "400.0" } },
                { "time": 1_700_000_008_000i64, "hash": "0x8", "delta": { "type": "vaultWithdraw", "requestedUsd": "410.0" } },
                { "time": 1_700_000_009_000i64, "hash": "0x9", "delta": { "type": "liquidation" } }
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);

    let uncached_fills = adapter
        .user_fills(
            &ctx,
            vec![
                perp_route.clone(),
                dex_route.clone(),
                spot_route.clone(),
                out_route.clone(),
            ],
            user,
            false,
        )
        .await
        .unwrap();
    assert_eq!(uncached_fills.len(), 2);
    assert_eq!(uncached_fills[0].listing.symbol.as_str(), "BTC/USDC:USDC");
    assert_eq!(uncached_fills[1].listing.symbol.as_str(), "NVDA/USDC:USDC");

    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let spot_st = adapter
        .spot_state(&ctx, spot_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(spot_st.balances.len(), 2);
    assert_eq!(spot_st.balances[0].total, Decimal::new(125050, 2));
    assert!(
        adapter
            .spot_state(&ctx, perp_route.clone(), user)
            .await
            .is_err()
    );

    let perp_st = adapter
        .perpetual_state(&ctx, perp_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(perp_st.positions.len(), 1);
    assert_eq!(perp_st.positions[0].side, PositionSide::Long);
    assert_eq!(perp_st.positions[0].size, Decimal::new(5, 1));
    assert_eq!(
        perp_st.positions[0].mark_price,
        Some(Decimal::new(68000, 0))
    );
    assert_eq!(
        perp_st.positions[0].funding_since_open,
        Decimal::new(-147525, 4)
    );

    let dex_st = adapter
        .perpetual_state(&ctx, dex_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(dex_st.positions.len(), 1);
    assert_eq!(dex_st.positions[0].side, PositionSide::Short);
    assert_eq!(dex_st.positions[0].size, Decimal::new(50, 1));
    assert_eq!(dex_st.positions[0].funding_since_open, Decimal::ZERO);
    assert!(
        adapter
            .perpetual_state(&ctx, spot_route.clone(), user)
            .await
            .is_err()
    );

    let pairs = adapter.spot_pairs(&ctx, spot_route.clone()).await.unwrap();
    assert_eq!(pairs.len(), 3);
    assert!(adapter.spot_pairs(&ctx, perp_route.clone()).await.is_err());

    let core_orders = adapter
        .open_orders(&ctx, perp_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(core_orders.len(), 1);
    assert_eq!(core_orders[0].kind, HyperliquidOrderKind::Limit);

    let dex_orders = adapter
        .open_orders(&ctx, dex_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(dex_orders.len(), 5);
    assert_eq!(dex_orders[0].kind, HyperliquidOrderKind::Market);
    assert!(matches!(
        dex_orders[1].kind,
        HyperliquidOrderKind::StopMarket { .. }
    ));
    assert!(matches!(
        dex_orders[2].kind,
        HyperliquidOrderKind::StopLimit { .. }
    ));
    assert!(matches!(
        dex_orders[3].kind,
        HyperliquidOrderKind::TakeProfitMarket { .. }
    ));
    assert!(matches!(
        dex_orders[4].kind,
        HyperliquidOrderKind::TakeProfitLimit { .. }
    ));

    let other_addr = EvmAddress::parse(other).unwrap();
    assert!(
        adapter
            .open_orders(&ctx, perp_route.clone(), other_addr)
            .await
            .is_err()
    );
    assert!(
        adapter
            .historical_orders(&ctx, vec![perp_route.clone()], other_addr)
            .await
            .is_err()
    );

    let hist = adapter
        .historical_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].status.as_str(), "filled");
    assert_eq!(hist[0].quantity, Decimal::new(5, 1));
    assert!(
        adapter
            .historical_orders(&ctx, Vec::new(), user)
            .await
            .is_err()
    );

    let fills = adapter
        .user_fills(&ctx, vec![perp_route.clone(), dex_route], user, true)
        .await
        .unwrap();
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[0].listing.symbol.as_str(), "BTC/USDC:USDC");
    assert_eq!(fills[1].listing.symbol.as_str(), "NVDA/USDC:USDC");
    assert!(!fills[0].liquidation);
    assert_eq!(fills[0].direction, Some(HyperliquidFillDirection::OpenLong));
    assert!(fills[1].liquidation);
    assert_eq!(
        fills[1].direction,
        Some(HyperliquidFillDirection::LiquidatedCrossLong)
    );

    let out_fills = adapter
        .user_fills(&ctx, vec![out_route], user, false)
        .await
        .unwrap();
    assert_eq!(out_fills.len(), 1);
    assert_eq!(out_fills[0].listing.symbol.as_str(), "BTC > 74456 (Yes)");

    let fills_win = adapter
        .user_fills_by_time(
            &ctx,
            vec![spot_route],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            UnixMillis::new(1_700_001_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fills_win.len(), 1);
    assert_eq!(fills_win[0].listing.symbol.as_str(), "HYPE/USDC");

    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(2000).unwrap(),
                UnixMillis::new(1000).unwrap(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(0).unwrap(),
                UnixMillis::new(7 * 3_600_000).unwrap(),
            )
            .await
            .is_err()
    );

    let ledger = adapter
        .user_ledger(&ctx, vec![perp_route], user, UnixMillis::ZERO)
        .await
        .unwrap();
    assert_eq!(ledger.len(), 9);
    assert_eq!(
        ledger[0].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(ledger[0].asset.as_deref(), Some("USDC"));
    assert_eq!(
        ledger[1].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(
        ledger[2].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(ledger[2].asset.as_deref(), Some("HYPE"));
    assert_eq!(
        ledger[3].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(ledger[3].asset.as_deref(), Some("PURR"));
    assert_eq!(
        ledger[4].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(
        ledger[5].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(ledger[6].amount, Some(Decimal::new(4000, 1)));
    assert_eq!(ledger[7].amount, Some(Decimal::new(4100, 1)));
    assert_eq!(ledger[8].transfer_direction, None);
    assert!(ledger[8].asset.is_none());
}

#[tokio::test]
async fn websocket_streams_heartbeat_fast_ctxs_tristate_and_gap_clear() {
    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;

    let ctx = build_venue_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(15),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(4),
    });
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_millis(40),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let btc = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");
    let hype = ListingKey::new(spot_route.clone(), "HYPE/USDC");
    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let other_user = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    assert!(
        adapter
            .subscribe_candles(&ctx, btc.clone(), TimeFrame::Minute1, Adjustment::Forward)
            .await
            .is_err()
    );

    let mut candle_s = adapter
        .subscribe_candles(&ctx, btc.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut ob_s = adapter
        .subscribe_order_book(&ctx, btc.clone(), 5)
        .await
        .unwrap();
    let mut trade_s = adapter.subscribe_trades(&ctx, btc.clone()).await.unwrap();
    let mut ticker_s = adapter.subscribe_ticker(&ctx, hype.clone()).await.unwrap();

    let pred_event = PredictionEventRef {
        route: out_route,
        event_id: SmolStr::new_static("o:30011"),
    };
    let pred_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: pred_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    let mut pred_series_s = adapter
        .subscribe_prediction_series(&ctx, pred_event.clone(), vec![pred_leg.clone()])
        .await
        .unwrap();
    let mut pred_ob_s = adapter
        .subscribe_prediction_order_book(&ctx, pred_event, vec![pred_leg.clone()], pred_leg)
        .await
        .unwrap();
    let mut fills_s = adapter
        .subscribe_user_fills(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    let mut ledger_s = adapter
        .subscribe_user_ledger(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    let mut fast_s = adapter
        .subscribe_fast_contexts(
            &ctx,
            vec![perp_route.clone(), spot_route.clone(), dex_route.clone()],
        )
        .await
        .unwrap();
    let fast_s_drop = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route, spot_route, dex_route])
        .await
        .unwrap();
    drop(fast_s_drop);

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        ws.received
            .lock()
            .iter()
            .any(|msg| msg.contains(r#""method":"ping""#))
    );

    let _ = ws.tx.send(MockWsCmd::Binary(vec![1, 2, 3]));
    let _ = ws
        .tx
        .send(MockWsCmd::Text(r#"{"channel":"pong"}"#.to_owned()));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "candle",
            "data": { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "ETH", "i": "1m", "o": "1", "h": "1", "l": "1", "c": "1", "v": "1" }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "candle",
            "data": { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "BTC", "i": "1m", "o": "68000", "h": "68100", "l": "67900", "c": "68050", "v": "12.5" }
        })
        .to_string(),
    ));
    let c = next_item(&mut candle_s).await;
    assert_eq!(c.close, Decimal::new(68050, 0));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "l2Book",
            "data": { "coin": "ETH", "time": 1_700_000_000_000i64, "levels": [[], []] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "l2Book",
            "data": {
                "coin": "BTC",
                "time": 1_700_000_000_123i64,
                "levels": [
                    [{ "px": "68000.0", "sz": "2.0" }],
                    [{ "px": "68001.0", "sz": "3.0" }]
                ]
            }
        })
        .to_string(),
    ));
    let ob = next_item(&mut ob_s).await;
    assert!(ob.is_snapshot);
    assert_eq!(ob.bids[0].price, Decimal::new(680000, 1));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "trades",
            "data": [
                { "coin": "ETH", "side": "B", "px": "1", "sz": "1", "time": 1_700_000_000_000i64, "tid": 1 },
                { "coin": "BTC", "side": "A", "px": "68002.5", "sz": "0.5", "time": 1_700_000_000_200i64, "tid": 42 }
            ]
        })
        .to_string(),
    ));
    let tr = next_item(&mut trade_s).await;
    assert_eq!(tr.id, 42);
    assert_eq!(tr.side, TradeSide::Sell);

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "activeAssetCtx",
            "data": {
                "coin": "OTHER",
                "ctx": { "prevDayPx": "1.0", "markPx": "1.0" }
            }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "activeSpotAssetCtx",
            "data": {
                "coin": "@107",
                "ctx": { "prevDayPx": "20.0", "markPx": "23.5", "midPx": "23.6", "dayBaseVlm": "500", "dayNtlVlm": "11750" }
            }
        })
        .to_string(),
    ));
    let tk = next_item(&mut ticker_s).await;
    assert_eq!(tk.listing, hype);
    assert_eq!(tk.last, Decimal::new(236, 1));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allMids",
            "data": { "mids": { "BTC": "68000", "#300110": "not-dec" } }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allMids",
            "data": { "mids": { "BTC": "68000", "#300110": "0.735" } }
        })
        .to_string(),
    ));
    let ps = next_item(&mut pred_series_s).await;
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].points[0].probability, Decimal::new(735, 3));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "l2Book",
            "data": {
                "coin": "#300110",
                "time": 1_700_000_000_500i64,
                "levels": [
                    [{ "px": "0.73", "sz": "50" }],
                    [{ "px": "0.74", "sz": "40" }]
                ]
            }
        })
        .to_string(),
    ));
    let pob = next_item(&mut pred_ob_s).await;
    assert!(matches!(pob[0], PredictionOrderBookUpdate::Replace { .. }));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFills",
            "data": { "isSnapshot": false, "user": other_user, "fills": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFills",
            "data": {
                "isSnapshot": false,
                "user": user.to_hex().as_str(),
                "fills": [
                    { "coin": "@107", "px": "22", "sz": "1", "side": "B", "time": 1_700_000_000_900i64, "startPosition": "0", "dir": "Buy", "closedPnl": "0", "fee": "0", "feeToken": "USDC", "tid": 76 }
                ]
            }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFills",
            "data": {
                "isSnapshot": true,
                "user": user.to_hex().as_str(),
                "fills": [
                    { "coin": "BTC", "px": "68000", "sz": "0.2", "side": "B", "time": 1_700_000_001_000i64, "startPosition": "0", "dir": "Open Long", "closedPnl": "0", "fee": "1", "feeToken": "USDC", "tid": 77 }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut fills_s).await {
        HyperliquidWalletUpdate::UserFills { is_snapshot, fills } => {
            assert!(is_snapshot);
            assert_eq!(fills.len(), 1);
            assert_eq!(fills[0].tid, 77);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userNonFundingLedgerUpdates",
            "data": { "isSnapshot": false, "user": other_user, "nonFundingLedgerUpdates": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userNonFundingLedgerUpdates",
            "data": { "isSnapshot": false, "user": user.to_hex().as_str(), "nonFundingLedgerUpdates": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userNonFundingLedgerUpdates",
            "data": {
                "isSnapshot": false,
                "user": user.to_hex().as_str(),
                "nonFundingLedgerUpdates": [
                    { "time": 1_700_000_002_000i64, "hash": "0xabc", "delta": { "type": "deposit", "usdc": "500.0" } }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut ledger_s).await {
        HyperliquidWalletUpdate::UserLedger {
            is_snapshot,
            events,
        } => {
            assert!(!is_snapshot);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].amount, Some(Decimal::new(5000, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": "!!!bad-base64!!!" }).to_string(),
    ));

    let unmatched_b64 = deflate_b64(r##"{"#300110":{"markPx":"bad"}}"##);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": unmatched_b64 }).to_string(),
    ));

    let snap_b64 = deflate_b64(
        r#"{"BTC":{"markPx":"68000.0","midPx":"68001.5"},"@107":{"markPx":"22.5","midPx":"22.6"},"xyz:NVDA":{"markPx":"145.0","midPx":"145.2"}}"#,
    );
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": snap_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 3);
            let btc_ctx = contexts.iter().find(|c| c.listing == btc).unwrap();
            assert_eq!(btc_ctx.mark_price, Some(Decimal::new(680000, 1)));
            assert_eq!(btc_ctx.mid_price, Some(Decimal::new(680015, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let delta1_b64 = deflate_b64(r#"{"BTC":{"markPx":"68100.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": delta1_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(681000, 1)));
            assert_eq!(contexts[0].mid_price, Some(Decimal::new(680015, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let delta2_b64 = deflate_b64(r#"{"BTC":{"midPx":null}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": delta2_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(681000, 1)));
            assert_eq!(contexts[0].mid_price, None);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Close);
    let mut saw_gap = false;
    let gap_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < gap_deadline && !saw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(500), fast_s.recv()).await
        {
            saw_gap = true;
        }
    }
    assert!(saw_gap);

    let after_gap_b64 = deflate_b64(r#"{"BTC":{"midPx":"69000.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": after_gap_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, None);
            assert_eq!(contexts[0].mid_price, Some(Decimal::new(690000, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let session = adapter.client().ws_session(&ctx).await.unwrap();
    drop(candle_s);
    drop(ob_s);
    drop(trade_s);
    drop(ticker_s);
    drop(pred_series_s);
    drop(pred_ob_s);
    drop(fills_s);
    drop(ledger_s);
    tokio::time::sleep(Duration::from_millis(20)).await;

    ctx.ws_pool.close_all();
    assert!(register_ws_sub(&session, "{}".to_owned(), "{}".to_owned()).is_err());

    let mut saw_closed = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline && !saw_closed {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Cancelled)))) =
            tokio::time::timeout(Duration::from_millis(300), fast_s.recv()).await
        {
            saw_closed = true;
        }
    }
    assert!(saw_closed);
}

#[tokio::test]
async fn disconnect_clears_catalog_caches_and_allows_reload() {
    let addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_listing = ListingKey::new(out_route, "BTC > 74456 (Yes)");

    assert!(
        adapter
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_none()
    );
    assert!(matches!(
        adapter.resolve_wire_coin(&outcome_listing),
        Err(MarketError::ListingNotFound(_))
    ));

    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!loaded.listings.is_empty());
    assert!(
        adapter
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_some()
    );
    assert_eq!(
        adapter
            .resolve_wire_coin(&outcome_listing)
            .unwrap()
            .as_str(),
        "#300110"
    );

    adapter.disconnect();
    adapter.disconnect();

    assert!(
        adapter
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_none()
    );
    assert!(matches!(
        adapter.resolve_wire_coin(&outcome_listing),
        Err(MarketError::ListingNotFound(_))
    ));

    let reloaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!reloaded.listings.is_empty());
    assert!(
        adapter
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_some()
    );
    assert_eq!(
        adapter
            .resolve_wire_coin(&outcome_listing)
            .unwrap()
            .as_str(),
        "#300110"
    );
}

proptest! {
    #[test]
    fn prop_wire_decimal_and_compact_utc_invariants(
        mantissa in -10_000_000_000i64..=10_000_000_000i64,
        scale in 0u32..=8u32,
        year in 1970i64..=2100i64,
        month in 1u32..=12u32,
        day in 1u32..=28u32,
        hour in 0u32..=23u32,
        minute in 0u32..=59u32,
    ) {
        let dec = Decimal::new(mantissa, scale);
        let json = format!("\"{dec}\"");
        let parsed: WireDecimal = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(parsed.0, dec);

        let compact = format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}");
        let ts = parse_compact_utc(&compact);
        prop_assert!(ts.is_some());
        prop_assert!(ts.unwrap().as_i64() >= 0);
    }

    #[test]
    fn prop_cold_catalog_roundtrip_invariants(
        base in "[A-Z]{2,8}",
        quote in "[A-Z]{2,6}",
        dex in "[a-z]{2,4}",
    ) {
        let index = CatalogIndex::default();
        let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
        let dex_route = VenueRoute::new(VenueId::Hyperliquid, SmolStr::new(format!("perp-dex/{dex}")));

        let perp_listing = index.resolve_listing_for_coin(&base, std::slice::from_ref(&perp_route)).unwrap();
        let perp_wire = index.resolve_wire_coin(&perp_listing).unwrap();
        prop_assert_eq!(perp_wire.as_str(), base.as_str());

        let dex_coin = format!("{dex}:{base}");
        let dex_listing = index.resolve_listing_for_coin(&dex_coin, std::slice::from_ref(&dex_route)).unwrap();
        let dex_wire = index.resolve_wire_coin(&dex_listing).unwrap();
        prop_assert_eq!(dex_wire.as_str(), dex_coin.as_str());

        let spot_coin = format!("{base}/{quote}");
        let spot_listing = index.resolve_listing_for_coin(&spot_coin, std::slice::from_ref(&spot_route)).unwrap();
        let spot_wire = index.resolve_wire_coin(&spot_listing).unwrap();
        prop_assert_eq!(spot_wire.as_str(), spot_coin.as_str());
    }

    #[test]
    fn prop_template_substitution_and_rate_limiter_invariants(
        key in "[a-z]{1,6}",
        val in "[A-Za-z0-9 ]{1,12}",
        attempt in 0u32..32u32,
        retry_after_secs in 0u64..120u64,
        arbitrary in ".*",
    ) {
        let desc = format!("{key}:{val}");
        let kv = parse_kv_description(&desc);
        let rendered = substitute_template(&format!("{{{key}}}"), &kv);
        let expected = if val.trim().is_empty() {
            format!("{{{key}}}")
        } else {
            val.trim().to_owned()
        };
        prop_assert_eq!(rendered.as_str(), expected.as_str());
        let _ = parse_compact_utc(&arbitrary);

        let max_delay = Duration::from_secs(30);
        let limiter = RateLimiter::new(RateLimitConfig {
            capacity: 100,
            refill_interval: Duration::from_secs(1),
            max_retries: 3,
            base_retry_delay: Duration::from_millis(25),
            max_retry_delay: max_delay,
        });
        let backoff = limiter.retry_delay(attempt, None);
        prop_assert!(backoff <= max_delay);
        let header = retry_after_secs.to_string();
        let header_delay = limiter.retry_delay(attempt, Some(&header));
        prop_assert_eq!(header_delay, Duration::from_secs(retry_after_secs).min(max_delay));
    }
}
