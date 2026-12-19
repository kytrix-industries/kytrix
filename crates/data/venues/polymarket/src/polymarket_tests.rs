use std::{
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use bytes::{Bytes, BytesMut};
use config::{hub::VenuesSnapshot, schema::VenueSettings, secret::InMemorySecretStore};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
    time::UnixMillis,
};
use futures::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use market_model::{
    error::{MarketError, VenueLoadState},
    market::OrderBookLevel,
    ports::{MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventRef, PredictionEventsQuery, PredictionLegRef, PredictionMarketRef,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange,
    },
    venue::{CapabilityId, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget},
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::RouteKey,
    ws::WsMessage,
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::{
        DEFAULT_CLOB_HTTP_ORIGIN, DEFAULT_CLOB_WS_URL, DEFAULT_GAMMA_HTTP_ORIGIN,
        PolymarketAdapter, PolymarketEndpoints, validate_predict_route,
    },
    categories::{all_categories, classify_tags, other_category, resolve_category_filter},
    clob::{ClobBookLevelDto, history_window, parse_snapshot_levels},
    gamma::GammaTagDto,
    http_client::{
        WireId, WireNumber, WireTimestamp, build_url, f64_to_decimal, map_http_status,
        map_transport_error, parse_iso_timestamp,
    },
    ws::{
        AssetRefTracker, WsStreamSink, attach_ws_session, decode_order_book_updates,
        decode_series_updates, drive_ws_bridge, encode_subscribe, encode_unsubscribe,
        midpoint_probability, parse_ws_events,
    },
};

fn poly_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT)
}

fn event_ref(id: &str) -> PredictionEventRef {
    PredictionEventRef {
        route: poly_route(),
        event_id: SmolStr::new(id),
    }
}

fn leg_ref(event_id: &str, market_id: &str, leg_id: &str) -> PredictionLegRef {
    PredictionLegRef {
        market: PredictionMarketRef {
            event: event_ref(event_id),
            market_id: SmolStr::new(market_id),
        },
        leg_id: SmolStr::new(leg_id),
    }
}

fn make_ctx(reconnect: ReconnectPolicy) -> (VenueContext, Arc<TransportHub>) {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        reconnect,
    ));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let secrets = Arc::new(InMemorySecretStore::default());
    let ctx = VenueContext {
        runtime: rt,
        transport: Arc::clone(&transport),
        ws_pool,
        venues_config,
        secrets,
    };
    (ctx, transport)
}

async fn read_body_bytes(mut body: Incoming) -> Bytes {
    let mut out = BytesMut::new();
    while let Some(Ok(frame)) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        if let Ok(data) = frame.into_data() {
            out.extend_from_slice(&data);
        }
    }
    out.freeze()
}

type HttpHandler = Arc<dyn Fn(String, Option<String>, Bytes) -> (StatusCode, String) + Send + Sync>;

async fn spawn_http_server(handler: HttpHandler) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let h = Arc::clone(&h);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().map(str::to_owned);
                                let body = read_body_bytes(req.into_body()).await;
                                let (status, resp_body) = h(path, query, body);
                                let resp =
                                    Response::builder().status(status).body(resp_body).unwrap();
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
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let mut scratch = [0u8; 512];
                let _ = stream.read(&mut scratch).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"short\":1}")
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

struct WsServerState {
    received_texts: Mutex<Vec<String>>,
    connections: AtomicU32,
    drop_after_script: u32,
    scripts_per_conn: Vec<Vec<String>>,
}

async fn spawn_ws_server(state: Arc<WsServerState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let st = Arc::clone(&state);
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let st = Arc::clone(&st);
                            async move {
                                if req.method() == http::Method::HEAD
                                    || !req.headers().contains_key(http::header::SEC_WEBSOCKET_KEY)
                                {
                                    return Ok::<_, hyper::Error>(
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .body(String::new())
                                            .unwrap(),
                                    );
                                }
                                let conn_idx = st.connections.fetch_add(1, Ordering::SeqCst);
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                let rt_ws = tokio::runtime::Handle::try_current().unwrap();
                                rt_ws.spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let mut sent_script = false;
                                    while let Some(frame) = ws.next().await {
                                        match frame.opcode() {
                                            OpCode::Text => {
                                                let text = String::from_utf8_lossy(frame.payload())
                                                    .into_owned();
                                                st.received_texts.lock().push(text.clone());
                                                if text == "PING" {
                                                    let _ = ws
                                                        .send(Frame::text(Bytes::from_static(
                                                            b"PONG",
                                                        )))
                                                        .await;
                                                    continue;
                                                }
                                                if !sent_script
                                                    && let Some(script) =
                                                        st.scripts_per_conn.get(conn_idx as usize)
                                                {
                                                    sent_script = true;
                                                    for payload in script {
                                                        let _ = ws
                                                            .send(Frame::text(Bytes::from(
                                                                payload.clone(),
                                                            )))
                                                            .await;
                                                    }
                                                    if conn_idx < st.drop_after_script {
                                                        let _ = ws
                                                            .send(Frame::close(
                                                                yawc::close::CloseCode::Normal,
                                                                [],
                                                            ))
                                                            .await;
                                                        while let Some(next) = ws.next().await {
                                                            if next.opcode() == OpCode::Close {
                                                                break;
                                                            }
                                                        }
                                                        break;
                                                    }
                                                }
                                            }
                                            OpCode::Close => break,
                                            _ => {}
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp.map(|_| String::new()))
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    addr
}

#[test]
fn endpoints_adapter_capabilities_and_categories() {
    let defaults = PolymarketEndpoints::default();
    assert_eq!(defaults.gamma_http.as_str(), DEFAULT_GAMMA_HTTP_ORIGIN);
    assert_eq!(defaults.clob_http.as_str(), DEFAULT_CLOB_HTTP_ORIGIN);
    assert_eq!(defaults.clob_ws.as_str(), DEFAULT_CLOB_WS_URL);

    let adapter = PolymarketAdapter::default();
    assert_eq!(adapter.endpoints(), &defaults);
    assert_eq!(adapter.venue_id(), VenueId::Polymarket);
    assert!(adapter.market_feed().is_none());
    assert!(adapter.perp_stats().is_none());
    assert!(adapter.prediction_feed().is_some());
    assert!(adapter.hyperliquid_wallet().is_none());

    let hb = adapter.keepalive_spec();
    assert_eq!(hb.interval, Duration::from_secs(10));
    assert!(hb.send_while_active);
    assert_eq!(hb.payload, WsMessage::Text(SmolStr::new_static("PING")));

    let route = poly_route();
    assert!(validate_predict_route(&route).is_ok());
    assert!(matches!(
        validate_predict_route(&VenueRoute::new_static(
            VenueId::Binance,
            POLYMARKET_PREDICT
        )),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        validate_predict_route(&VenueRoute::new_static(VenueId::Polymarket, "spot")),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert_eq!(
        adapter.supported_timeframes(&route),
        Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability: CapabilityId::Candlesticks,
        })
    );
    assert_eq!(
        adapter.supported_adjustments(&route),
        Err(MarketError::UnsupportedCapability {
            route: route.clone(),
            capability: CapabilityId::Candlesticks,
        })
    );
    assert_eq!(
        adapter.order_book_depth(&route),
        Err(MarketError::UnsupportedCapability {
            route,
            capability: CapabilityId::OrderBook,
        })
    );

    let cats = all_categories();
    assert_eq!(cats.len(), 8);
    assert_eq!(cats[0].key.as_str(), "politics");
    assert_eq!(cats[7].key.as_str(), "world");
    assert_eq!(other_category().key.as_str(), "other");

    assert!(resolve_category_filter(None).unwrap().is_none());
    assert!(resolve_category_filter(Some("  ")).unwrap().is_none());
    assert!(resolve_category_filter(Some("ALL")).unwrap().is_none());
    let crypto = resolve_category_filter(Some("Crypto")).unwrap().unwrap();
    assert_eq!(crypto.tag_id, "21");
    let econ = resolve_category_filter(Some("100328")).unwrap().unwrap();
    assert_eq!(econ.key, "economy");
    assert!(matches!(
        resolve_category_filter(Some("nonexistent")),
        Err(MarketError::InvalidRequest { .. })
    ));

    let tag_by_str_id: GammaTagDto = serde_json::from_str(r#"{"id":"2","slug":"x"}"#).unwrap();
    assert_eq!(classify_tags(&[tag_by_str_id]).key.as_str(), "politics");
    let tag_by_int_id: GammaTagDto = serde_json::from_str(r#"{"id":1401}"#).unwrap();
    assert_eq!(classify_tags(&[tag_by_int_id]).key.as_str(), "tech");
    let tag_by_slug: GammaTagDto =
        serde_json::from_str(r#"{"id":"999999","slug":"Culture"}"#).unwrap();
    assert_eq!(classify_tags(&[tag_by_slug]).key.as_str(), "culture");
    let tag_unknown: GammaTagDto = serde_json::from_str(r#"{"id":"999","slug":"misc"}"#).unwrap();
    assert_eq!(classify_tags(&[tag_unknown]).key.as_str(), "other");
    assert_eq!(classify_tags(&[]).key.as_str(), "other");
}

#[tokio::test]
async fn probe_target_resolves_valid_and_rejects_invalid_ws_url() {
    let (ctx, _transport) = make_ctx(ReconnectPolicy::default());
    let adapter = PolymarketAdapter::default();
    assert_eq!(
        adapter.probe_target(&ctx),
        Some(VenueProbeTarget {
            route_key: RouteKey::new_static("venue:polymarket"),
            url: Url::parse(DEFAULT_CLOB_WS_URL).unwrap(),
            label: SmolStr::new_static("Polymarket"),
            short_label: SmolStr::new_static("PM"),
        })
    );

    let custom_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static(DEFAULT_GAMMA_HTTP_ORIGIN),
        clob_http: SmolStr::new_static(DEFAULT_CLOB_HTTP_ORIGIN),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:9002/ws/market"),
    });
    assert_eq!(
        custom_adapter.probe_target(&ctx).unwrap().url.as_str(),
        "ws://127.0.0.1:9002/ws/market"
    );

    let bad_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static(DEFAULT_GAMMA_HTTP_ORIGIN),
        clob_http: SmolStr::new_static(DEFAULT_CLOB_HTTP_ORIGIN),
        clob_ws: SmolStr::new_static("://bad-ws-url"),
    });
    assert!(bad_adapter.probe_target(&ctx).is_none());
}

#[test]
fn wire_primitives_url_builder_and_error_mapping() {
    let wn_str: WireNumber = serde_json::from_str(r#""0.54""#).unwrap();
    assert_eq!(wn_str.to_decimal(), Some(Decimal::new(54, 2)));
    let wn_num: WireNumber = serde_json::from_str(r#"0.25"#).unwrap();
    assert_eq!(wn_num.to_decimal(), Some(Decimal::new(25, 2)));
    assert_eq!(f64_to_decimal(f64::NAN), None);
    assert_eq!(f64_to_decimal(f64::INFINITY), None);
    assert_eq!(f64_to_decimal(1e40), None);

    let wt_str: WireTimestamp = serde_json::from_str(r#""1713398400000""#).unwrap();
    assert_eq!(wt_str.to_unix_millis(), UnixMillis::new(1_713_398_400_000));
    let wt_int: WireTimestamp = serde_json::from_str(r#"1713398400000"#).unwrap();
    assert_eq!(wt_int.to_unix_millis(), UnixMillis::new(1_713_398_400_000));
    let wt_bad: WireTimestamp = serde_json::from_str(r#""not-a-ts""#).unwrap();
    assert_eq!(wt_bad.to_unix_millis(), None);
    let wt_neg: WireTimestamp = serde_json::from_str(r#"-1"#).unwrap();
    assert_eq!(wt_neg.to_unix_millis(), None);

    let wid_str: WireId = serde_json::from_str(r#""ev-1""#).unwrap();
    assert_eq!(wid_str.to_smol_str().as_str(), "ev-1");
    let wid_int: WireId = serde_json::from_str(r#"42"#).unwrap();
    assert_eq!(wid_int.to_smol_str().as_str(), "42");

    assert!(parse_iso_timestamp("2026-12-31T23:59:59Z").is_some());
    assert!(parse_iso_timestamp("2026-12-31").is_some());
    assert!(parse_iso_timestamp("").is_none());
    assert!(parse_iso_timestamp("not-a-date").is_none());
    assert!(parse_iso_timestamp("1960-01-01T00:00:00Z").is_none());

    let url = build_url(
        "https://gamma-api.polymarket.com/",
        &["events", "a/b"],
        &[("q", "btc 100k")],
    )
    .unwrap();
    assert_eq!(
        url.as_str(),
        "https://gamma-api.polymarket.com/events/a%2Fb?q=btc+100k"
    );
    assert!(matches!(
        build_url("://invalid", &["events"], &[]),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        build_url("data:text/plain,abc", &["events"], &[]),
        Err(MarketError::InvalidRequest { .. })
    ));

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
            reason: SmolStr::new_static("t"),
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

    assert_eq!(
        map_http_status(StatusCode::TOO_MANY_REQUESTS, false),
        MarketError::RateLimited
    );
    assert_eq!(
        map_http_status(StatusCode::NOT_FOUND, true),
        MarketError::NoOrderBook
    );
    assert!(matches!(
        map_http_status(StatusCode::NOT_FOUND, false),
        MarketError::InvalidRequest { .. }
    ));
    assert_eq!(
        map_http_status(StatusCode::REQUEST_TIMEOUT, false),
        MarketError::Timeout
    );
    assert_eq!(
        map_http_status(StatusCode::GATEWAY_TIMEOUT, false),
        MarketError::Timeout
    );
    assert!(matches!(
        map_http_status(StatusCode::INTERNAL_SERVER_ERROR, false),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    assert!(matches!(
        map_http_status(StatusCode::BAD_REQUEST, false),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        map_http_status(StatusCode::FOUND, false),
        MarketError::Protocol { .. }
    ));

    let now = 1_750_000_000i64;
    let w1h = history_window(PredictionRange::Hour1, now);
    assert_eq!(w1h.fidelity, 1);
    assert_eq!(w1h.interval, None);
    assert_eq!(w1h.start_ts, Some(now - 3_600));
    assert_eq!(w1h.end_ts, Some(now));

    let w6h = history_window(PredictionRange::Hour6, now);
    assert_eq!(w6h.fidelity, 5);
    assert_eq!(w6h.start_ts, Some(now - 21_600));

    let w1d = history_window(PredictionRange::Day1, now);
    assert_eq!(w1d.fidelity, 10);
    assert_eq!(w1d.start_ts, Some(now - 86_400));

    let w1w = history_window(PredictionRange::Week1, now);
    assert_eq!(w1w.fidelity, 60);
    assert_eq!(w1w.start_ts, Some(now - 604_800));

    let w1m = history_window(PredictionRange::Month1, now);
    assert_eq!(w1m.fidelity, 60);
    assert_eq!(w1m.interval, Some("1m"));
    assert_eq!(w1m.start_ts, None);
    assert_eq!(w1m.end_ts, None);

    let wall = history_window(PredictionRange::All, now);
    assert_eq!(wall.fidelity, 720);
    assert_eq!(wall.interval, Some("max"));
    assert_eq!(wall.start_ts, None);
    assert_eq!(wall.end_ts, None);
}

#[test]
fn ws_decoders_and_ref_tracker_cover_all_event_variants() {
    let sub = encode_subscribe(&[SmolStr::new_static("t1"), SmolStr::new_static("t2")]);
    assert_eq!(
        sub,
        WsMessage::Text(SmolStr::new_static(
            r#"{"assets_ids":["t1","t2"],"type":"market","operation":"subscribe","custom_feature_enabled":true}"#
        ))
    );
    let unsub = encode_unsubscribe(&[SmolStr::new_static("t1")]);
    assert_eq!(
        unsub,
        WsMessage::Text(SmolStr::new_static(
            r#"{"assets_ids":["t1"],"operation":"unsubscribe"}"#
        ))
    );

    assert!(parse_ws_events("PONG").is_empty());
    assert!(parse_ws_events("   ").is_empty());
    assert!(parse_ws_events("{invalid").is_empty());
    assert!(parse_ws_events("[invalid").is_empty());
    assert_eq!(parse_ws_events(r#"{"event_type":"book"}"#).len(), 1);
    assert_eq!(
        parse_ws_events(r#"[{"event_type":"book"},{"event_type":"last_trade_price"}]"#).len(),
        2
    );

    assert_eq!(
        midpoint_probability(Some(Decimal::new(40, 2)), Some(Decimal::new(60, 2))),
        Some(Decimal::new(50, 2))
    );
    assert_eq!(
        midpoint_probability(Some(Decimal::new(40, 2)), None),
        Some(Decimal::new(40, 2))
    );
    assert_eq!(
        midpoint_probability(None, Some(Decimal::new(60, 2))),
        Some(Decimal::new(60, 2))
    );
    assert_eq!(midpoint_probability(None, None), None);

    let tracker = AssetRefTracker::default();
    let a = SmolStr::new_static("a");
    let b = SmolStr::new_static("b");
    let c = SmolStr::new_static("c");
    let epoch_1 = tracker.acquire(&[a.clone(), b.clone()]);
    let epoch_2 = tracker.acquire(std::slice::from_ref(&a));
    assert_eq!(epoch_1, epoch_2);
    assert!(
        tracker
            .release(epoch_1, std::slice::from_ref(&a))
            .is_empty()
    );
    assert_eq!(
        tracker.release(epoch_1, &[a.clone(), b.clone(), c]),
        vec![a.clone(), b]
    );
    let epoch_3 = tracker.acquire(std::slice::from_ref(&a));
    tracker.clear();
    assert!(
        tracker
            .release(epoch_3, std::slice::from_ref(&a))
            .is_empty()
    );
    let epoch_4 = tracker.acquire(std::slice::from_ref(&a));
    assert_ne!(epoch_4, epoch_3);
    assert_eq!(tracker.release(epoch_4, std::slice::from_ref(&a)), vec![a]);

    let book_batch = r#"[
        {"event_type":"book","asset_id":"tok1","timestamp":"1713398400000","bids":[{"price":"0.45","size":"10"},{"price":"0.49","size":"20"},{"price":"0.41","size":"0"},{"price":"-0.1","size":"5"}],"asks":[{"price":"0.55","size":"15"},{"price":"0.51","size":"25"}],"last_trade_price":"0.50"},
        {"event_type":"book","asset_id":"tok1","timestamp":"1713398400500","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"other","timestamp":"1713398400000","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"tok1","bids":[],"asks":[]},
        {"event_type":"price_change","timestamp":"1713398401000","price_changes":[
            {"asset_id":"other","price":"0.5","size":"1","side":"BUY"},
            {"asset_id":"tok1","price":"bad","size":"1","side":"BUY"},
            {"asset_id":"tok1","price":"0.5","size":"-2","side":"BUY"},
            {"asset_id":"tok1","price":"0.5","size":"1","side":"UNKNOWN"},
            {"asset_id":"tok1","price":"0.48","size":"0","side":"BUY"},
            {"asset_id":"tok1","price":"0.52","size":"30","side":"SELL"}
        ]},
        {"event_type":"price_change","timestamp":"1713398401500","price_changes":[{"asset_id":"other","price":"0.5","size":"1","side":"BUY"}]},
        {"event_type":"tick_size_change","asset_id":"other","timestamp":"1713398402000","new_tick_size":"0.001"},
        {"event_type":"tick_size_change","asset_id":"tok1","timestamp":"1713398402000","new_tick_size":"0"},
        {"event_type":"tick_size_change","asset_id":"tok1","timestamp":"1713398402000","new_tick_size":"0.001"},
        {"event_type":"last_trade_price","asset_id":"other","timestamp":"1713398403000","price":"0.53"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398403000","price":"-0.1"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398403000","price":"0.53"},
        {"event_type":"best_bid_ask","asset_id":"tok1","timestamp":"1713398404000","best_bid":"0.49","best_ask":"0.51"}
    ]"#;
    let book_updates = decode_order_book_updates(book_batch, "tok1");
    assert_eq!(book_updates.len(), 6);
    assert_eq!(
        book_updates[0],
        PredictionOrderBookUpdate::Replace {
            bids: vec![
                OrderBookLevel {
                    price: Decimal::new(49, 2),
                    quantity: Decimal::new(20, 0),
                },
                OrderBookLevel {
                    price: Decimal::new(45, 2),
                    quantity: Decimal::new(10, 0),
                },
            ],
            asks: vec![
                OrderBookLevel {
                    price: Decimal::new(51, 2),
                    quantity: Decimal::new(25, 0),
                },
                OrderBookLevel {
                    price: Decimal::new(55, 2),
                    quantity: Decimal::new(15, 0),
                },
            ],
            timestamp: UnixMillis::new(1_713_398_400_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[1],
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(50, 2),
            timestamp: UnixMillis::new(1_713_398_400_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[2],
        PredictionOrderBookUpdate::Replace {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::new(1_713_398_400_500).unwrap(),
        }
    );
    assert_eq!(
        book_updates[3],
        PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel {
                price: Decimal::new(48, 2),
                quantity: Decimal::ZERO,
            }],
            asks: vec![OrderBookLevel {
                price: Decimal::new(52, 2),
                quantity: Decimal::new(30, 0),
            }],
            timestamp: UnixMillis::new(1_713_398_401_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[4],
        PredictionOrderBookUpdate::TickSize {
            tick_size: Decimal::new(1, 3),
            timestamp: UnixMillis::new(1_713_398_402_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[5],
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(53, 2),
            timestamp: UnixMillis::new(1_713_398_403_000).unwrap(),
        }
    );

    let legs = vec![leg_ref("e1", "m1", "tok1"), leg_ref("e1", "m1", "tok2")];
    let mut leg_index = AHashMap::with_capacity(2);
    leg_index.insert(SmolStr::new_static("tok1"), 0);
    leg_index.insert(SmolStr::new_static("tok2"), 1);

    assert!(decode_series_updates("PONG", &legs, &leg_index).is_empty());

    let series_batch = r#"[
        {"event_type":"best_bid_ask","asset_id":"tok1","best_bid":"0.40","best_ask":"0.60"},
        {"event_type":"best_bid_ask","asset_id":"unknown","timestamp":"1713398400000","best_bid":"0.40","best_ask":"0.60"},
        {"event_type":"best_bid_ask","asset_id":"tok1","timestamp":"1713398400000"},
        {"event_type":"best_bid_ask","asset_id":"tok1","timestamp":"1713398400000","best_bid":"0.40","best_ask":"0.60"},
        {"event_type":"price_change","timestamp":"1713398401000","price_changes":[
            {"asset_id":"unknown","best_bid":"0.30","best_ask":"0.50"},
            {"asset_id":"tok2"},
            {"asset_id":"tok2","best_bid":"0.20","best_ask":"0.40"}
        ]},
        {"event_type":"last_trade_price","asset_id":"unknown","timestamp":"1713398402000","price":"0.55"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398402000","price":"bad"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398402000","price":"0.55"},
        {"event_type":"book","asset_id":"unknown","timestamp":"1713398403000","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"tok2","timestamp":"1713398403000","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"tok2","timestamp":"1713398403000","bids":[],"asks":[],"last_trade_price":"0.35"},
        {"event_type":"book","asset_id":"tok1","timestamp":"1713398404000","bids":[{"price":"0.56","size":"10"}],"asks":[{"price":"0.60","size":"10"}]},
        {"event_type":"tick_size_change","asset_id":"tok1","timestamp":"1713398405000","new_tick_size":"0.01"}
    ]"#;
    let series = decode_series_updates(series_batch, &legs, &leg_index);
    assert_eq!(series.len(), 2);
    assert_eq!(series[0].leg, legs[0]);
    assert_eq!(
        series[0].points,
        vec![
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_400_000).unwrap(),
                probability: Decimal::new(50, 2),
            },
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_402_000).unwrap(),
                probability: Decimal::new(55, 2),
            },
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_404_000).unwrap(),
                probability: Decimal::new(58, 2),
            },
        ]
    );
    assert_eq!(series[1].leg, legs[1]);
    assert_eq!(
        series[1].points,
        vec![
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_401_000).unwrap(),
                probability: Decimal::new(30, 2),
            },
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_403_000).unwrap(),
                probability: Decimal::new(35, 2),
            },
        ]
    );
}

#[tokio::test]
async fn ws_bridge_direct_lifecycle_and_edge_cases() {
    let rt = tokio::runtime::Handle::try_current().unwrap();

    let leg = leg_ref("e1", "m1", "tok1");
    let mut leg_index = AHashMap::with_capacity(1);
    leg_index.insert(SmolStr::new_static("tok1"), 0);

    let (raw_tx, raw_rx) = data_stream_channel(8);
    let (out_tx, mut out_rx) = data_stream_channel(8);
    let handle = rt.spawn(drive_ws_bridge(
        raw_rx,
        WsStreamSink::Series {
            legs: vec![leg.clone()],
            leg_index: leg_index.clone(),
            producer: out_tx,
        },
    ));

    raw_tx.set_state(StreamState::Live);
    assert_eq!(
        out_rx.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static("PONG")));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398400000","price":"0.55"}"#,
    )));
    assert!(matches!(out_rx.recv().await, Some(StreamEvent::Item(v)) if v.len() == 1));

    raw_tx.mark_gap();
    assert_eq!(out_rx.recv().await, Some(StreamEvent::GapDetected));

    raw_tx.close(StreamCloseReason::Protocol);
    assert_eq!(
        out_rx.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Protocol
        )))
    );
    handle.await.unwrap();

    let (raw_tx2, raw_rx2) = data_stream_channel(8);
    let (out_tx2, mut out_rx2) = data_stream_channel(8);
    let handle2 = rt.spawn(drive_ws_bridge(
        raw_rx2,
        WsStreamSink::OrderBook {
            target_asset: SmolStr::new_static("tok1"),
            producer: out_tx2,
        },
    ));
    raw_tx2.set_state(StreamState::Live);
    assert_eq!(
        out_rx2.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );
    let _ = raw_tx2.try_push(WsMessage::Text(SmolStr::new_static("PONG")));
    let _ = raw_tx2.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398400000","price":"0.55"}"#,
    )));
    assert!(matches!(out_rx2.recv().await, Some(StreamEvent::Item(v)) if v.len() == 1));
    raw_tx2.mark_gap();
    assert_eq!(out_rx2.recv().await, Some(StreamEvent::GapDetected));
    drop(raw_tx2);
    assert_eq!(
        out_rx2.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Disconnected
        )))
    );
    handle2.await.unwrap();

    let (raw_tx3, raw_rx3) = data_stream_channel(8);
    let (out_tx3, out_rx3) = data_stream_channel(8);
    let handle3 = rt.spawn(drive_ws_bridge(
        raw_rx3,
        WsStreamSink::Series {
            legs: vec![leg],
            leg_index,
            producer: out_tx3,
        },
    ));
    out_rx3.cancel();
    handle3.await.unwrap();
    drop(raw_tx3);
}

#[tokio::test]
async fn load_catalog_and_gamma_events_search_and_detail_loopback() {
    let seen_requests = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let seen_clone = Arc::clone(&seen_requests);
    let handler: HttpHandler = Arc::new(move |path, query, _body| {
        seen_clone.lock().push((path.clone(), query.clone()));
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/events/keyset" if q.contains("parent_event_id=ev-parent") => {
                if q.contains("after_cursor=child-p2") {
                    (
                        StatusCode::OK,
                        r#"{"events":[{"id":"child-2","title":"Child Event 2","markets":[{"id":"m-child-2","question":"Q child 2","version":"v2","positionIds":["pos-c2-a","pos-c2-b"],"outcomes":["Alpha",""]}]}],"next_cursor":"child-p2"}"#.to_owned(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        r#"{"events":[{"id":"child-1","slug":"child-slug-1","markets":[
                            {"id":"m-v1","question":"Duplicate","version":"v1","clobTokenIds":"[\"dup\"]","outcomes":"[\"Yes\"]"},
                            {"id":"m-child-1","groupItemTitle":"Child Opt 1","version":"v1","clobTokenIds":["tok-c1-yes","tok-c1-no"],"outcomes":["Yes","No"],"active":true,"closed":false}
                        ]}],"next_cursor":"child-p2"}"#.to_owned(),
                    )
                }
            }
            "/events/keyset" if q.contains("parent_event_id=ev-child-err") => {
                (StatusCode::INTERNAL_SERVER_ERROR, String::new())
            }
            "/events/keyset" if q.contains("parent_event_id=ev-child-bad-tokens") => (
                StatusCode::OK,
                r#"{"events":[{"id":"child-bad","title":"Child Bad","markets":[{"id":"m-cb","version":"v1","clobTokenIds":"[broken"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("parent_event_id=ev-no-children") => (
                StatusCode::OK,
                r#"{"events":[],"next_cursor":"unused-on-empty"}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=err429") => {
                (StatusCode::TOO_MANY_REQUESTS, String::new())
            }
            "/events/keyset" if q.contains("after_cursor=badjson") => {
                (StatusCode::OK, "{not-json".to_owned())
            }
            "/events/keyset" if q.contains("after_cursor=badoutcomes") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-bad","title":"Bad","markets":[{"id":"m1","outcomes":"[broken"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=badprices") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-bad","title":"Bad","markets":[{"id":"m1","outcomes":"[\"Yes\"]","outcomePrices":"[broken"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=multibadoutcomes") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-mb","title":"MultiBad","markets":[{"id":"m1","outcomes":"[broken"},{"id":"m2","outcomes":"[\"Yes\"]"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=multibadprices") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-mbp","title":"MultiBadP","markets":[{"id":"m1","outcomes":"[\"Yes\"]","outcomePrices":"[broken"},{"id":"m2","outcomes":"[\"Yes\"]"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=allclosed") => (
                StatusCode::OK,
                r#"{"events":[
                    {"id":"","title":"Blank Id"},
                    {"id":"e-closed","markets":[
                        {"id":"m1","question":"Q1","closed":true,"active":true,"outcomes":["Alpha","Beta"],"outcomePrices":[0.3,0.7]},
                        {"id":"m2","closed":true,"active":false,"outcomes":"","outcomePrices":""},
                        {"id":"m3","question":"NoPrices","closed":true,"active":false,"outcomes":["Yes"]}
                    ]},
                    {"id":"e-v3-only","slug":"v3-only","markets":[{"id":"m3","version":"v3"}]}
                ],"next_cursor":"   "}"#.to_owned(),
            ),
            "/events/keyset" => (
                StatusCode::OK,
                r#"{"events":[
                    {"id":"ev-1","title":"BTC > 100k","volume":"12345.67","liquidity":5000.5,"endDate":"2026-12-31T00:00:00Z","tags":[{"id":"21","slug":"crypto"}],"markets":[
                        {"id":"m-1","question":"BTC > 100k?","version":null,"outcomes":"[\"Yes\",\"No\"]","outcomePrices":"[\"0.62\",\"0.38\"]","clobTokenIds":"[\"t-yes\",\"t-no\"]"}
                    ]},
                    {"id":"ev-2","slug":"election-2028","volume24hr":987.5,"endDate":"2028-11-05","tags":[{"id":"999","slug":"politics"}],"markets":[
                        {"id":"m-a","groupItemTitle":"Candidate A","version":"v1","active":true,"closed":false,"outcomes":["Yes","No"],"outcomePrices":["0.35","0.65"]},
                        {"id":"m-b","groupItemTitle":"Candidate B","version":"v2","active":true,"closed":false,"outcomes":["Yes","No"],"outcomePrices":["0.55","0.45"]},
                        {"id":"m-c","groupItemTitle":"Closed C","version":"v1","active":true,"closed":true,"outcomes":["Yes","No"],"outcomePrices":["0.99","0.01"]},
                        {"id":"m-d","groupItemTitle":"Skip V3","version":"v3","active":true,"closed":false}
                    ]}
                ],"next_cursor":"cursor-2"}"#.to_owned(),
            ),
            "/public-search" if q.contains("q=searcherr") => {
                (StatusCode::INTERNAL_SERVER_ERROR, String::new())
            }
            "/public-search" if q.contains("page=2") => (
                StatusCode::OK,
                r#"{"events":[{"id":"ev-s2","title":"Search Page 2","tags":[],"markets":[]}],"pagination":{"hasMore":false}}"#.to_owned(),
            ),
            "/public-search" => (
                StatusCode::OK,
                r#"{"events":[{"id":"ev-s1","title":"Search Match","tags":[{"id":"120"}],"markets":[{"id":"ms1","outcomes":["Yes","No"],"outcomePrices":["0.7","0.3"]}]}],"pagination":{"hasMore":true}}"#.to_owned(),
            ),
            "/events/ev-parent" => (
                StatusCode::OK,
                r#"{"id":"ev-parent","title":"Parent Event","markets":[
                    {"id":"m-v1","groupItemTitle":"V1 Market","version":"v1","clobTokenIds":"[\"tok-yes\",\"tok-no\",\" \"]","outcomes":"[\"Yes\",\"No\"]","active":true,"closed":false},
                    {"id":"m-v2","question":"V2 Market","version":"v2","positionIds":"[\"pos-1\",\"pos-2\"]","outcomes":"[\"Team A\",\"Team B\"]","active":false,"closed":false},
                    {"id":"m-v3","question":"Unsupported","version":"v3","clobTokenIds":"[\"x\"]"},
                    {"id":"m-notok","question":"No tokens","version":""},
                    {"id":"m-blanktok","question":"Blank tokens","version":null,"clobTokenIds":["  "]},
                    {"id":"","question":"Blank id","version":"v1","clobTokenIds":["t"]}
                ]}"#.to_owned(),
            ),
            "/events/ev-child-err" | "/events/ev-child-bad-tokens" | "/events/ev-no-children" => (
                StatusCode::OK,
                r#"{"id":"ev-no-children","markets":[]}"#.to_owned(),
            ),
            "/events/ev-bad-tokens" => (
                StatusCode::OK,
                r#"{"id":"ev-bad-tokens","title":"Bad","markets":[{"id":"m1","version":"v1","clobTokenIds":"[broken"}]}"#.to_owned(),
            ),
            "/events/ev-bad-outcomes" => (
                StatusCode::OK,
                r#"{"id":"ev-bad-outcomes","title":"BadO","markets":[{"id":"m1","version":"v1","clobTokenIds":["tok1"],"outcomes":"[broken"}]}"#.to_owned(),
            ),
            "/events/ev-missing" => (StatusCode::NOT_FOUND, String::new()),
            _ => (StatusCode::BAD_REQUEST, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, transport) = make_ctx(ReconnectPolicy::default());

    let cancel = CancellationToken::new();
    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(catalog.scopes.len(), 1);
    assert_eq!(catalog.scopes[0].route, poly_route());
    assert!(!catalog.scopes[0].has_catalog);
    assert!(catalog.listings.is_empty());

    cancel.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &cancel).await.unwrap_err(),
        MarketError::Cancelled
    );

    let page1 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: Some(SmolStr::new_static("crypto")),
                search: None,
                cursor: Some(SmolStr::new_static("c0")),
                page_size: 0,
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.categories.len(), 8);
    assert_eq!(page1.next_cursor, Some(SmolStr::new_static("cursor-2")));
    assert_eq!(page1.events.len(), 2);
    assert_eq!(page1.events[0].title.as_str(), "BTC > 100k");
    assert_eq!(page1.events[0].category.key.as_str(), "crypto");
    assert_eq!(page1.events[0].volume, Some(Decimal::new(1234567, 2)));
    assert_eq!(page1.events[0].liquidity, Some(Decimal::new(50005, 1)));
    assert!(page1.events[0].end_time.is_some());
    assert_eq!(page1.events[0].options.len(), 2);
    assert_eq!(
        page1.events[0].options[0].probability,
        Some(Decimal::new(62, 2))
    );

    assert_eq!(page1.events[1].title.as_str(), "election-2028");
    assert_eq!(page1.events[1].category.key.as_str(), "politics");
    assert_eq!(page1.events[1].volume, Some(Decimal::new(9875, 1)));
    assert_eq!(page1.events[1].options.len(), 2);
    assert_eq!(page1.events[1].options[0].label.as_str(), "Candidate B");
    assert_eq!(page1.events[1].options[1].label.as_str(), "Candidate A");

    let page_closed = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                cursor: Some(SmolStr::new_static("allclosed")),
                page_size: 500,
            },
        )
        .await
        .unwrap();
    assert_eq!(page_closed.next_cursor, None);
    assert_eq!(page_closed.events.len(), 2);
    assert_eq!(page_closed.events[0].title.as_str(), "e-closed");
    assert_eq!(page_closed.events[0].options.len(), 3);
    assert_eq!(page_closed.events[0].options[0].label.as_str(), "Q1");
    assert_eq!(page_closed.events[0].options[1].label.as_str(), "m2");
    assert_eq!(page_closed.events[0].options[2].label.as_str(), "NoPrices");
    assert!(page_closed.events[1].options.is_empty());

    let search1 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: Some(SmolStr::new_static("finance")),
                search: Some(SmolStr::new_static("bitcoin")),
                cursor: None,
                page_size: 25,
            },
        )
        .await
        .unwrap();
    assert_eq!(search1.events.len(), 1);
    assert_eq!(search1.next_cursor, Some(SmolStr::new_static("2")));

    let search2 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: Some(SmolStr::new_static("bitcoin")),
                cursor: Some(SmolStr::new_static("2")),
                page_size: 25,
            },
        )
        .await
        .unwrap();
    assert_eq!(search2.events.len(), 1);
    assert_eq!(search2.next_cursor, None);

    let detail = adapter
        .prediction_event(&ctx, event_ref("ev-parent"))
        .await
        .unwrap();
    assert_eq!(detail.title.as_str(), "Parent Event");
    assert_eq!(detail.markets.len(), 4);
    assert!(detail.markets[0].headline);
    assert!(detail.markets[0].open);
    assert_eq!(detail.markets[0].legs.len(), 2);
    assert_eq!(
        detail.markets[0]
            .default_leg
            .as_ref()
            .unwrap()
            .leg_id
            .as_str(),
        "tok-yes"
    );
    assert!(detail.markets[1].headline);
    assert!(!detail.markets[1].open);
    assert_eq!(
        detail.markets[1]
            .default_leg
            .as_ref()
            .unwrap()
            .leg_id
            .as_str(),
        "pos-1"
    );
    assert!(!detail.markets[2].headline);
    assert_eq!(detail.markets[2].group_key.as_str(), "child-1");
    assert_eq!(detail.markets[2].group_label.as_str(), "child-slug-1");
    assert!(!detail.markets[3].headline);
    assert_eq!(detail.markets[3].legs[1].label.as_str(), "Outcome 2");

    let empty_detail = adapter
        .prediction_event(&ctx, event_ref("ev-no-children"))
        .await
        .unwrap();
    assert!(empty_detail.markets.is_empty());

    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Binance,
                    category: None,
                    search: None,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: Some(SmolStr::new_static("bad-cat")),
                    search: None,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: Some(SmolStr::new_static("btc")),
                    cursor: Some(SmolStr::new_static("0")),
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert_eq!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    cursor: Some(SmolStr::new_static("err429")),
                    page_size: 10,
                }
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    for bad_cursor in [
        "badjson",
        "badoutcomes",
        "badprices",
        "multibadoutcomes",
        "multibadprices",
    ] {
        assert!(matches!(
            adapter
                .prediction_events(
                    &ctx,
                    PredictionEventsQuery {
                        venue: VenueId::Polymarket,
                        category: None,
                        search: None,
                        cursor: Some(SmolStr::new(bad_cursor)),
                        page_size: 10,
                    }
                )
                .await,
            Err(MarketError::Protocol { .. })
        ));
    }
    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: Some(SmolStr::new_static("searcherr")),
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    assert!(matches!(
        adapter
            .prediction_event(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Okx, "spot"),
                    event_id: SmolStr::new_static("ev-parent"),
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter.prediction_event(&ctx, event_ref("   ")).await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("ev-missing"))
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    for bad_ev in ["ev-bad-tokens", "ev-bad-outcomes", "ev-child-bad-tokens"] {
        assert!(matches!(
            adapter.prediction_event(&ctx, event_ref(bad_ev)).await,
            Err(MarketError::Protocol { .. })
        ));
    }
    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("ev-child-err"))
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    let bad_url_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static("://bad"),
        clob_http: SmolStr::new_static("://bad"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        bad_url_adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_url_adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: Some(SmolStr::new_static("btc")),
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_url_adapter
            .prediction_event(&ctx, event_ref("ev-1"))
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let trunc_addr = spawn_truncated_http_server().await;
    let trunc_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{trunc_addr}"),
        clob_http: format_smolstr!("http://{trunc_addr}"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        trunc_adapter
            .prediction_event(&ctx, event_ref("ev-1"))
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    transport.lifecycle().cancel();
    assert_eq!(
        adapter
            .prediction_event(&ctx, event_ref("ev-parent"))
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );

    let reqs = seen_requests.lock();
    assert!(
        reqs.iter()
            .any(|(p, q)| p == "/events/keyset" && q.as_deref().unwrap_or("").contains("limit=20"))
    );
    assert!(
        reqs.iter()
            .any(|(p, q)| p == "/events/keyset" && q.as_deref().unwrap_or("").contains("limit=100"))
    );
    assert!(
        reqs.iter().any(|(p, q)| p == "/public-search"
            && q.as_deref().unwrap_or("").contains("events_tag=finance"))
    );
}

#[tokio::test]
async fn clob_batch_history_and_order_book_loopback() {
    let batch_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let batch_clone = Arc::clone(&batch_bodies);
    let handler: HttpHandler = Arc::new(move |path, query, body| {
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/batch-prices-history" => {
                let text = String::from_utf8_lossy(&body).into_owned();
                batch_clone.lock().push(text.clone());
                if text.contains("err-tok") {
                    return (StatusCode::TOO_MANY_REQUESTS, String::new());
                }
                let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
                let markets = parsed["markets"].as_array().unwrap();
                let mut map = serde_json::Map::new();
                for (i, m) in markets.iter().enumerate() {
                    let id = m.as_str().unwrap();
                    if id == "tok-missing" {
                        continue;
                    }
                    let pts = serde_json::json!([
                        {"t": 1700000120 + i as i64, "p": 0.65},
                        {"t": 1700000060 + i as i64, "p": 0.55},
                        {"t": -10, "p": 0.5},
                        {"t": 1700000180, "p": -0.2}
                    ]);
                    map.insert(id.to_owned(), pts);
                }
                let resp = serde_json::json!({ "history": map });
                (StatusCode::OK, resp.to_string())
            }
            "/book" if q == "token_id=tok-ok" => (
                StatusCode::OK,
                r#"{"timestamp":"1713398400000","bids":[{"price":"0.45","size":"10"},{"price":"0.50","size":"20"},{"price":"0.40","size":"0"}],"asks":[{"price":"0.55","size":"15"},{"price":"0.52","size":"25"}],"tick_size":"0.001","last_trade_price":"0.51"}"#.to_owned(),
            ),
            "/book" if q == "token_id=tok-defaults" => (
                StatusCode::OK,
                r#"{"timestamp":1713398400000,"bids":[],"asks":[]}"#.to_owned(),
            ),
            "/book" if q == "token_id=tok-404" => (
                StatusCode::NOT_FOUND,
                r#"{"error":"No orderbook exists for the requested token id"}"#.to_owned(),
            ),
            "/book" if q == "token_id=tok-no-ts" => {
                (StatusCode::OK, r#"{"bids":[],"asks":[]}"#.to_owned())
            }
            "/book" if q == "token_id=tok-bad-tick" => (
                StatusCode::OK,
                r#"{"timestamp":"1713398400000","tick_size":"0","bids":[],"asks":[]}"#.to_owned(),
            ),
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, _transport) = make_ctx(ReconnectPolicy::default());

    let empty = adapter
        .prediction_series(&ctx, event_ref("e1"), Vec::new(), PredictionRange::Day1)
        .await
        .unwrap();
    assert!(empty.is_empty());

    let mut legs = Vec::new();
    for i in 0..22 {
        legs.push(leg_ref("e1", "m1", &format!("tok-{i}")));
    }
    legs.push(leg_ref("e1", "m1", "tok-0"));
    legs.push(leg_ref("e1", "m1", "tok-missing"));

    let series = adapter
        .prediction_series(&ctx, event_ref("e1"), legs, PredictionRange::Day1)
        .await
        .unwrap();
    assert_eq!(series.len(), 24);
    assert_eq!(series[0].points.len(), 2);
    assert!(series[0].points[0].timestamp < series[0].points[1].timestamp);
    assert_eq!(series[0].points[0].probability, Decimal::new(55, 2));
    assert_eq!(series[22].points, series[0].points);
    assert!(series[23].points.is_empty());

    {
        let bodies = batch_bodies.lock();
        assert_eq!(bodies.len(), 2);
        let b0: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        let b1: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(b0["markets"].as_array().unwrap().len(), 20);
        assert_eq!(b1["markets"].as_array().unwrap().len(), 3);
        assert_eq!(b0["fidelity"], 10);
        assert!(b0.get("interval").is_none());
        assert!(b0.get("start_ts").is_some());
        assert!(b0.get("end_ts").is_some());
    }

    let _all = adapter
        .prediction_series(
            &ctx,
            event_ref("e1"),
            vec![leg_ref("e1", "m1", "tok-0")],
            PredictionRange::All,
        )
        .await
        .unwrap();
    {
        let bodies = batch_bodies.lock();
        let last: serde_json::Value = serde_json::from_str(bodies.last().unwrap()).unwrap();
        assert_eq!(last["fidelity"], 720);
        assert_eq!(last["interval"], "max");
        assert!(last.get("start_ts").is_none());
    }

    assert_eq!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![leg_ref("e1", "m1", "err-tok")],
                PredictionRange::Hour1,
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert!(matches!(
        adapter
            .prediction_series(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Binance, "spot"),
                    event_id: SmolStr::new_static("e1"),
                },
                vec![leg_ref("e1", "m1", "tok-0")],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![PredictionLegRef {
                    market: PredictionMarketRef {
                        event: PredictionEventRef {
                            route: VenueRoute::new_static(VenueId::Binance, "spot"),
                            event_id: SmolStr::new_static("e1"),
                        },
                        market_id: SmolStr::new_static("m1"),
                    },
                    leg_id: SmolStr::new_static("tok-0"),
                }],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![leg_ref("e1", "m1", "  ")],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let book = adapter
        .prediction_order_book(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-ok"),
        )
        .await
        .unwrap();
    assert_eq!(book.tick_size, Decimal::new(1, 3));
    assert_eq!(book.last_trade_price, Some(Decimal::new(51, 2)));
    assert_eq!(book.bids.len(), 2);
    assert_eq!(book.bids[0].price, Decimal::new(50, 2));
    assert_eq!(book.asks.len(), 2);
    assert_eq!(book.asks[0].price, Decimal::new(52, 2));

    let book_def = adapter
        .prediction_order_book(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-defaults"),
        )
        .await
        .unwrap();
    assert_eq!(book_def.tick_size, Decimal::new(1, 2));
    assert_eq!(book_def.last_trade_price, None);

    assert_eq!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-404"),
            )
            .await
            .unwrap_err(),
        MarketError::NoOrderBook
    );
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-no-ts"),
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-bad-tick"),
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Okx, "spot"),
                    event_id: SmolStr::new_static("e1"),
                },
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                PredictionLegRef {
                    market: PredictionMarketRef {
                        event: PredictionEventRef {
                            route: VenueRoute::new_static(VenueId::Okx, "spot"),
                            event_id: SmolStr::new_static("e1"),
                        },
                        market_id: SmolStr::new_static("m1"),
                    },
                    leg_id: SmolStr::new_static("tok-ok"),
                },
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(&ctx, event_ref("e1"), Vec::new(), leg_ref("e1", "m1", " "))
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let bad_clob = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static("://bad"),
        clob_http: SmolStr::new_static("://bad"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        bad_clob
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![leg_ref("e1", "m1", "tok-0")],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_clob
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
}

#[tokio::test]
async fn ws_loopback_heartbeat_multiplex_reconnect_gap_and_hub_integration() {
    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 1,
        scripts_per_conn: vec![
            vec![
                r#"{"event_type":"book","asset_id":"tok-a","timestamp":"1713398400000","bids":[{"price":"0.48","size":"10"}],"asks":[{"price":"0.52","size":"12"}],"last_trade_price":"0.50"}"#.to_owned(),
                r#"{"event_type":"best_bid_ask","asset_id":"tok-b","timestamp":"1713398401000","best_bid":"0.20","best_ask":"0.30"}"#.to_owned(),
            ],
            vec![
                r#"{"event_type":"last_trade_price","asset_id":"tok-a","timestamp":"1713398405000","price":"0.61"}"#.to_owned(),
            ],
        ],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;

    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(
        PolymarketAdapter::with_endpoints(PolymarketEndpoints {
            gamma_http: format_smolstr!("http://{http_addr}"),
            clob_http: format_smolstr!("http://{http_addr}"),
            clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
        })
        .with_heartbeat_interval(Duration::from_millis(35)),
    );

    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![adapter],
        ReconnectPolicy {
            initial_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(40),
            max_attempts: Some(5),
        },
    );

    hub.load(VenueId::Polymarket).await.unwrap();
    assert_eq!(hub.venue_state(VenueId::Polymarket), VenueLoadState::Loaded);
    let page = hub
        .prediction_events(PredictionEventsQuery {
            venue: VenueId::Polymarket,
            category: None,
            search: None,
            cursor: None,
            page_size: 10,
        })
        .await
        .unwrap();
    assert!(page.events.is_empty());

    let leg_a = leg_ref("ev-1", "m-1", "tok-a");
    let leg_b = leg_ref("ev-1", "m-1", "tok-b");
    let mut series_stream = hub
        .subscribe_prediction_series(event_ref("ev-1"), vec![leg_a.clone(), leg_a.clone(), leg_b])
        .await
        .unwrap();
    let mut book_stream = hub
        .subscribe_prediction_order_book(event_ref("ev-1"), Vec::new(), leg_a.clone())
        .await
        .unwrap();

    let mut saw_series_initial = false;
    let mut saw_series_gap = false;
    let mut saw_series_after_reconnect = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline
        && !(saw_series_initial && saw_series_gap && saw_series_after_reconnect)
    {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(400), series_stream.recv()).await
        {
            match ev {
                StreamEvent::GapDetected => saw_series_gap = true,
                StreamEvent::Item(batch) => {
                    for s in batch {
                        if s.leg == leg_a
                            && s.points
                                .iter()
                                .any(|p| p.probability == Decimal::new(50, 2))
                        {
                            saw_series_initial = true;
                        }
                        if s.leg == leg_a
                            && s.points
                                .iter()
                                .any(|p| p.probability == Decimal::new(61, 2))
                        {
                            saw_series_after_reconnect = true;
                        }
                    }
                }
                StreamEvent::Status(_) => {}
            }
        }
    }
    assert!(saw_series_initial);
    assert!(saw_series_gap);
    assert!(saw_series_after_reconnect);

    let mut saw_book_update = false;
    let book_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < book_deadline && !saw_book_update {
        if let Ok(Some(StreamEvent::Item(updates))) =
            tokio::time::timeout(Duration::from_millis(300), book_stream.recv()).await
            && updates
                .iter()
                .any(|u| matches!(u, PredictionOrderBookUpdate::LastTrade { .. }))
        {
            saw_book_update = true;
        }
    }
    assert!(saw_book_update);

    let ping_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < ping_deadline {
        if ws_state.received_texts.lock().iter().any(|m| m == "PING") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ws_state.received_texts.lock().iter().any(|m| m == "PING"));

    drop(book_stream);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    drop(series_stream);
    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    assert!(matches!(
        hub.subscribe_prediction_series(event_ref("ev-1"), Vec::new())
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_series(
            PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                event_id: SmolStr::new_static("ev-1"),
            },
            vec![leg_a.clone()],
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_series(
            event_ref("ev-1"),
            vec![PredictionLegRef {
                market: PredictionMarketRef {
                    event: PredictionEventRef {
                        route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                        event_id: SmolStr::new_static("ev-1"),
                    },
                    market_id: SmolStr::new_static("m-1"),
                },
                leg_id: SmolStr::new_static("tok-a"),
            }],
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_series(event_ref("ev-1"), vec![leg_ref("ev-1", "m-1", " ")])
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_order_book(
            PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                event_id: SmolStr::new_static("ev-1"),
            },
            Vec::new(),
            leg_a.clone(),
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_order_book(
            event_ref("ev-1"),
            Vec::new(),
            PredictionLegRef {
                market: PredictionMarketRef {
                    event: PredictionEventRef {
                        route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                        event_id: SmolStr::new_static("ev-1"),
                    },
                    market_id: SmolStr::new_static("m-1"),
                },
                leg_id: SmolStr::new_static("tok-a"),
            },
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_order_book(
            event_ref("ev-1"),
            Vec::new(),
            leg_ref("ev-1", "m-1", ""),
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let no_recon_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 1,
        scripts_per_conn: vec![vec![
            r#"{"event_type":"last_trade_price","asset_id":"tok-z","timestamp":"1713398400000","price":"0.42"}"#.to_owned(),
        ]],
    });
    let no_recon_addr = spawn_ws_server(no_recon_state).await;
    let (ctx_no_recon, _tr_no_recon) = make_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(5),
        max_attempts: Some(0),
    });
    let adapter_no_recon = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{no_recon_addr}/ws/market"),
    });
    let mut closed_stream = adapter_no_recon
        .subscribe_prediction_order_book(
            &ctx_no_recon,
            event_ref("ev-z"),
            Vec::new(),
            leg_ref("ev-z", "m-z", "tok-z"),
        )
        .await
        .unwrap();
    let mut saw_disconnected = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline && !saw_disconnected {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Disconnected)))) =
            tokio::time::timeout(Duration::from_millis(300), closed_stream.recv()).await
        {
            saw_disconnected = true;
        }
    }
    assert!(saw_disconnected);

    let bad_ws_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        clob_ws: SmolStr::new_static("://bad-ws"),
    });
    assert!(matches!(
        bad_ws_adapter
            .subscribe_prediction_series(&ctx_no_recon, event_ref("e"), vec![leg_a.clone()])
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_ws_adapter
            .subscribe_prediction_order_book(&ctx_no_recon, event_ref("e"), Vec::new(), leg_a)
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let closed_session = ctx_no_recon
        .ws_pool
        .get_or_connect(
            market_runtime::ws_pool::WsConnKey {
                venue: VenueId::Polymarket,
                scope: SmolStr::new_static(POLYMARKET_PREDICT),
                url: format_smolstr!("ws://{ws_addr}/ws/market"),
            },
            transport::proxy::router::RouteKey::new_static("venue:polymarket"),
            http::HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    closed_session.close();
    let (closed_prod, _closed_rx) = data_stream_channel(4);
    assert_eq!(
        attach_ws_session(
            &ctx_no_recon.runtime,
            closed_session,
            Arc::new(AssetRefTracker::default()),
            vec![SmolStr::new_static("tok-x")],
            WsStreamSink::OrderBook {
                target_asset: SmolStr::new_static("tok-x"),
                producer: closed_prod,
            },
        ),
        Err(MarketError::ServiceClosed)
    );
}

#[tokio::test]
async fn adapter_and_hub_disconnect_resets_tracker_closes_ws_and_allows_reconnect() {
    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![
            vec![
                r#"{"event_type":"last_trade_price","asset_id":"tok-d","timestamp":"1713398400000","price":"0.45"}"#.to_owned(),
            ],
            vec![
                r#"{"event_type":"last_trade_price","asset_id":"tok-d","timestamp":"1713398401000","price":"0.55"}"#.to_owned(),
            ],
        ],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
    }));
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![Arc::clone(&adapter) as Arc<dyn VenueAdapter>],
        ReconnectPolicy::default(),
    );
    let metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Polymarket).await.unwrap();
    let leg_d = leg_ref("ev-d", "m-d", "tok-d");
    let mut stream_1 = hub
        .subscribe_prediction_order_book(event_ref("ev-d"), Vec::new(), leg_d.clone())
        .await
        .unwrap();

    let mut saw_first = false;
    let deadline_1 = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_1 && !saw_first {
        if let Ok(Some(StreamEvent::Item(updates))) =
            tokio::time::timeout(Duration::from_millis(200), stream_1.recv()).await
            && updates
                .iter()
                .any(|u| matches!(u, PredictionOrderBookUpdate::LastTrade { .. }))
        {
            saw_first = true;
        }
    }
    assert!(saw_first);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == "polymarket:predict")
    );

    hub.disconnect(VenueId::Polymarket).await;
    assert!(!hub.is_loaded(VenueId::Polymarket));
    assert_eq!(
        hub.venue_state(VenueId::Polymarket),
        VenueLoadState::Unloaded
    );
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == "polymarket:predict")
    );
    assert!(matches!(
        hub.prediction_events(PredictionEventsQuery {
            venue: VenueId::Polymarket,
            category: None,
            search: None,
            cursor: None,
            page_size: 10,
        })
        .await,
        Err(MarketError::VenueNotLoaded(VenueId::Polymarket))
    ));

    let mut saw_closed = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline && !saw_closed {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(_))) | None) =
            tokio::time::timeout(Duration::from_millis(200), stream_1.recv()).await
        {
            saw_closed = true;
        }
    }
    assert!(saw_closed);

    hub.load(VenueId::Polymarket).await.unwrap();
    let mut stream_2 = hub
        .subscribe_prediction_order_book(event_ref("ev-d"), Vec::new(), leg_d)
        .await
        .unwrap();
    let mut saw_second = false;
    let deadline_2 = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_2 && !saw_second {
        if let Ok(Some(StreamEvent::Item(updates))) =
            tokio::time::timeout(Duration::from_millis(200), stream_2.recv()).await
            && updates.iter().any(|u| {
                matches!(
                    u,
                    PredictionOrderBookUpdate::LastTrade { price, .. }
                        if *price == Decimal::new(55, 2)
                )
            })
        {
            saw_second = true;
        }
    }
    assert!(saw_second);
    assert!(ws_state.connections.load(Ordering::SeqCst) >= 2);
}

proptest! {
    #[test]
    fn prop_midpoint_probability_invariants(
        bid_bps in 0i64..=10_000i64,
        ask_bps in 0i64..=10_000i64,
    ) {
        let bid = Decimal::new(bid_bps, 4);
        let ask = Decimal::new(ask_bps, 4);

        let mid = midpoint_probability(Some(bid), Some(ask)).unwrap();
        let sym = midpoint_probability(Some(ask), Some(bid)).unwrap();
        prop_assert_eq!(mid, sym);
        prop_assert!(mid >= bid.min(ask) && mid <= bid.max(ask));
        prop_assert!(mid >= Decimal::ZERO && mid <= Decimal::ONE);

        prop_assert_eq!(midpoint_probability(Some(bid), None), Some(bid));
        prop_assert_eq!(midpoint_probability(None, Some(ask)), Some(ask));
        prop_assert_eq!(midpoint_probability(None, None), None);
    }

    #[test]
    fn prop_snapshot_levels_sorting_and_filtering_invariants(
        raw in prop::collection::vec((-100i64..=10_000i64, -100i64..=10_000i64), 0..24),
    ) {
        let dtos: Vec<ClobBookLevelDto> = raw
            .iter()
            .map(|&(p, s)| ClobBookLevelDto {
                price: WireNumber::Str(SmolStr::new(Decimal::new(p, 4).to_string())),
                size: WireNumber::Str(SmolStr::new(Decimal::new(s, 2).to_string())),
            })
            .collect();

        let bids = parse_snapshot_levels(&dtos, true);
        let asks = parse_snapshot_levels(&dtos, false);
        let expected_count = raw.iter().filter(|&&(p, s)| p >= 0 && s > 0).count();

        prop_assert_eq!(bids.len(), expected_count);
        prop_assert_eq!(asks.len(), expected_count);

        for pair in bids.windows(2) {
            prop_assert!(pair[0].price >= pair[1].price);
        }
        for pair in asks.windows(2) {
            prop_assert!(pair[0].price <= pair[1].price);
        }
        for lvl in bids.iter().chain(asks.iter()) {
            prop_assert!(lvl.price >= Decimal::ZERO);
            prop_assert!(lvl.quantity > Decimal::ZERO);
        }
    }

    #[test]
    fn prop_ws_decoder_tick_probability_and_wire_invariants(
        tick_bps in -100i64..=10_000i64,
        price_bps in -100i64..=10_000i64,
        size_cents in -100i64..=10_000i64,
        ts in 0i64..=4_000_000_000_000i64,
        arbitrary in ".*",
    ) {
        let _ = decode_order_book_updates(&arbitrary, "tok1");
        let _ = parse_ws_events(&arbitrary);

        let tick = Decimal::new(tick_bps, 4);
        let tick_payload = format!(
            r#"{{"event_type":"tick_size_change","asset_id":"tok1","timestamp":"{ts}","new_tick_size":"{tick}"}}"#
        );
        let tick_updates = decode_order_book_updates(&tick_payload, "tok1");
        if tick > Decimal::ZERO {
            prop_assert_eq!(tick_updates.len(), 1);
        } else {
            prop_assert!(tick_updates.is_empty());
        }

        let price = Decimal::new(price_bps, 4);
        let size = Decimal::new(size_cents, 2);
        let delta_payload = format!(
            r#"{{"event_type":"price_change","timestamp":{ts},"price_changes":[{{"asset_id":"tok1","price":"{price}","size":"{size}","side":"BUY"}}]}}"#
        );
        let delta_updates = decode_order_book_updates(&delta_payload, "tok1");
        if !price.is_sign_negative() && !size.is_sign_negative() {
            prop_assert_eq!(delta_updates.len(), 1);
        } else {
            prop_assert!(delta_updates.is_empty());
        }

        let ts_wire: WireTimestamp = serde_json::from_str(&ts.to_string()).unwrap();
        prop_assert_eq!(ts_wire.to_unix_millis(), UnixMillis::new(ts));
    }
}

#[tokio::test]
async fn asset_ref_tracker_rapid_disconnect_reconnect_epoch_isolation() {
    let tracker = Arc::new(AssetRefTracker::default());
    let tok_a = SmolStr::new_static("tok-a");
    let tok_b = SmolStr::new_static("tok-b");

    let e0 = tracker.acquire(&[tok_a.clone(), tok_b.clone()]);
    assert_eq!(e0, 0);
    tracker.clear();
    let e1 = tracker.acquire(std::slice::from_ref(&tok_a));
    assert_eq!(e1, 1);

    assert!(
        tracker
            .release(e0, &[tok_a.clone(), tok_b.clone()])
            .is_empty()
    );

    assert_eq!(
        tracker.release(e1, std::slice::from_ref(&tok_a)),
        vec![tok_a.clone()]
    );

    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![vec![]; 6],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
    }));
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![adapter],
        ReconnectPolicy::default(),
    );

    let leg_a = leg_ref("ev-epoch", "m-epoch", "tok-epoch-a");
    let leg_b = leg_ref("ev-epoch", "m-epoch", "tok-epoch-b");
    let mut old_streams = Vec::new();
    for _ in 0..4 {
        hub.load(VenueId::Polymarket).await.unwrap();
        let s = hub
            .subscribe_prediction_order_book(event_ref("ev-epoch"), Vec::new(), leg_a.clone())
            .await
            .unwrap();
        old_streams.push(s);
        hub.disconnect(VenueId::Polymarket).await;
    }

    hub.load(VenueId::Polymarket).await.unwrap();
    let live_series = hub
        .subscribe_prediction_series(event_ref("ev-epoch"), vec![leg_a.clone(), leg_b])
        .await
        .unwrap();
    let live_book = hub
        .subscribe_prediction_order_book(event_ref("ev-epoch"), Vec::new(), leg_a)
        .await
        .unwrap();

    drop(old_streams);
    tokio::time::sleep(Duration::from_millis(60)).await;
    ws_state.received_texts.lock().clear();

    drop(live_book);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    drop(live_series);
    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains("tok-epoch-a"))
    );

    hub.disconnect(VenueId::Polymarket).await;
    transport.lifecycle().cancel();
}
