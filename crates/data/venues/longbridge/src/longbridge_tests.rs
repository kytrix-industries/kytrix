use std::{
    collections::HashMap,
    io::Write,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use bytes::{BufMut, Bytes, BytesMut};
use config::{
    InMemorySecretStore, LongbridgeRegion, SecretError, SecretFuture, SecretKey, SecretStore,
    VenueSettings, VenuesSnapshot,
};
use data_core::{Decimal, StreamCloseReason, StreamEvent, StreamState, UnixMillis};
use flate2::{Compression, write::GzEncoder};
use futures::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use http::{Method, Request, Response, StatusCode};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use longbridge_proto::{
    control::{AuthRequest, AuthResponse, Command as ControlCommand, Heartbeat},
    quote::{
        AdjustType, Candlestick, Command as QuoteCommand, Depth, Direction,
        HistoryCandlestickQueryType, MarketTradeDayRequest, MarketTradeDayResponse,
        MultiSecurityRequest, Period, PrePostQuote, PushDepth, PushQuote, PushTrade, RateLimit,
        SecurityCandlestickRequest, SecurityCandlestickResponse, SecurityDepthResponse,
        SecurityHistoryCandlestickRequest, SecurityQuote, SecurityQuoteResponse, SecurityRequest,
        SecurityTradeRequest, SecurityTradeResponse, SubType, Trade, UserQuoteLevelDetail,
        UserQuoteProfileRequest, UserQuoteProfileResponse,
        user_quote_level_detail::{MarketPackageDetail, PackageDetail},
    },
};
use market_model::{
    Adjustment, CandleQuery, CapabilityId, InstrumentKind, LONGBRIDGE_US, ListingKey, MarketError,
    TimeFrame, TradeSide, VenueId, VenueRoute,
};
use market_runtime::{
    MarketFeedAdapter, ReconnectPolicy, VenueAdapter, VenueContext, WsConnectionPool,
};
use parking_lot::Mutex;
use prost::Message;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use smol_str::SmolStr;
use tokio::{net::TcpListener, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{ProxyTable, TransportError, TransportHub, TransportPolicy};
use yawc::frame::{Frame, OpCode};
use zeroize::Zeroizing;

use crate::{
    CandleSynthesizer, DecodedFrame, FLAG_GZIP, FLAG_VERIFY, LONGBRIDGE_SECRET_VENUE,
    LongbridgeAdapter, LongbridgeCredentials, LongbridgeEndpoints, MAX_BODY_BYTES, MarketCalendar,
    PACKET_TYPE_PUSH, PACKET_TYPE_REQUEST, PACKET_TYPE_RESPONSE, SLOT_ACCESS_TOKEN, SLOT_APP_KEY,
    SLOT_APP_SECRET, SymDirEntry, TradeEffect, UsSession, access_token_secret_key,
    adapter::{parse_candlestick, parse_push_quote, parse_security_quote, parse_trade},
    app_key_secret_key, app_secret_secret_key, bucket_open_time_ms,
    candle_synth::{
        adjustment_to_proto, format_ny_offset_query, format_yyyymmdd, parse_yyyymmdd,
        timeframe_to_period,
    },
    classify_us_trade_type, decode_frame, encode_request,
    endpoints::{map_transport_error, normalize_us_listing_symbol, validate_us_route},
    load_credentials, parse_nasdaq_listed, parse_other_listed,
    protocol::{
        VERIFY_TAIL_BYTES, decode_frame_with_limit, encode_request_with_limit, map_proto_error,
    },
    session::{CommandRateLimiter, QuoteSession, UserQuoteProfile, handshake_rpc},
    sign_request,
};

struct FailingSecretStore;

impl SecretStore for FailingSecretStore {
    fn get(&self, _key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        Box::pin(async {
            Err(SecretError::Unavailable {
                reason: SmolStr::new_static("locked"),
            })
        })
    }

    fn set(&self, _key: &SecretKey, _value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn delete(&self, _key: &SecretKey) -> SecretFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn make_creds(prefix: &str) -> LongbridgeCredentials {
    LongbridgeCredentials {
        app_key: Zeroizing::new(format!("{prefix}key")),
        app_secret: Zeroizing::new("test_secret_123".to_owned()),
        access_token: Zeroizing::new("tok_abc_999".to_owned()),
    }
}

async fn populated_secrets(prefix: &str) -> Arc<InMemorySecretStore> {
    let store = Arc::new(InMemorySecretStore::new());
    store
        .set(
            &app_key_secret_key(),
            Zeroizing::new(format!("{prefix}app_key")),
        )
        .await
        .unwrap();
    store
        .set(
            &app_secret_secret_key(),
            Zeroizing::new("secret_key_val".to_owned()),
        )
        .await
        .unwrap();
    store
        .set(
            &access_token_secret_key(),
            Zeroizing::new("access_tok_val".to_owned()),
        )
        .await
        .unwrap();
    store
}

fn build_context(
    secrets: Arc<dyn SecretStore>,
    region: LongbridgeRegion,
) -> (VenueContext, watch::Sender<Arc<VenuesSnapshot>>) {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let (tx, rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: region,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
    }));
    let ctx = VenueContext {
        runtime: rt,
        transport,
        ws_pool,
        venues_config: rx,
        secrets,
    };
    (ctx, tx)
}

fn encode_response_frame(
    flags_extra: u8,
    cmd: u8,
    req_id: u32,
    status: u8,
    raw_body: &[u8],
) -> Bytes {
    let body = if (flags_extra & FLAG_GZIP) != 0 {
        gzip_bytes(raw_body)
    } else {
        raw_body.to_vec()
    };
    let tail = if (flags_extra & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let len = body.len();
    let mut buf = BytesMut::with_capacity(10 + len + tail);
    buf.put_u8(PACKET_TYPE_RESPONSE | flags_extra);
    buf.put_u8(cmd);
    buf.put_u32(req_id);
    buf.put_u8(status);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(&body);
    if tail > 0 {
        buf.extend_from_slice(&[0xAB; VERIFY_TAIL_BYTES]);
    }
    buf.freeze()
}

fn encode_push_frame(flags_extra: u8, cmd: u8, raw_body: &[u8]) -> Bytes {
    let body = if (flags_extra & FLAG_GZIP) != 0 {
        gzip_bytes(raw_body)
    } else {
        raw_body.to_vec()
    };
    let tail = if (flags_extra & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let len = body.len();
    let mut buf = BytesMut::with_capacity(5 + len + tail);
    buf.put_u8(PACKET_TYPE_PUSH | flags_extra);
    buf.put_u8(cmd);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(&body);
    if tail > 0 {
        buf.extend_from_slice(&[0xCD; VERIFY_TAIL_BYTES]);
    }
    buf.freeze()
}

fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn active_us_profile(
    subscribe_limit: i32,
    history_candlestick_limit: i32,
    rate_limit: Vec<RateLimit>,
) -> UserQuoteProfileResponse {
    let mut by_market_code = HashMap::new();
    by_market_code.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: vec![PackageDetail {
                key: "US_BASIC".to_owned(),
                name: "US Basic".to_owned(),
                description: "US real-time".to_owned(),
                start: 1_700_000_000,
                end: 0,
            }],
            warning_msg: String::new(),
        },
    );
    UserQuoteProfileResponse {
        member_id: 42,
        quote_level: "US_LV1".to_owned(),
        subscribe_limit,
        history_candlestick_limit,
        rate_limit,
        quote_level_detail: Some(UserQuoteLevelDetail {
            by_package_key: HashMap::new(),
            by_market_code,
        }),
    }
}

fn us_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US)
}

fn ny_ts(year: i16, month: i8, day: i8, hour: i8, min: i8) -> i64 {
    jiff::civil::Date::new(year, month, day)
        .unwrap()
        .at(hour, min, 0, 0)
        .to_zoned(jiff::tz::TimeZone::get("America/New_York").unwrap())
        .unwrap()
        .timestamp()
        .as_second()
}

#[test]
fn endpoints_and_symbol_normalization() {
    let global = LongbridgeEndpoints::for_region(LongbridgeRegion::Global);
    let china = LongbridgeEndpoints::for_region(LongbridgeRegion::China);
    assert_eq!(global.clone(), global);
    assert_ne!(global, china);
    assert!(!format!("{global:?}").is_empty());
    assert_eq!(
        global.socket_token_url().unwrap().as_str(),
        "https://openapi.longbridge.com/v1/socket/token"
    );
    assert_eq!(
        china.socket_token_url().unwrap().as_str(),
        "https://openapi.longbridge.cn/v1/socket/token"
    );
    assert_eq!(
        global.quote_ws_url().unwrap().as_str(),
        "wss://openapi-quote.longbridge.com/v2?version=1&codec=1&platform=9"
    );
    assert_eq!(
        china.quote_ws_url().unwrap().as_str(),
        "wss://openapi-quote.longbridge.cn/v2?version=1&codec=1&platform=9"
    );

    let bad = LongbridgeEndpoints {
        http_origin: SmolStr::new_static(":::bad"),
        ws_origin: SmolStr::new_static(":::bad"),
        ..global
    };
    assert!(matches!(
        bad.socket_token_url(),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad.quote_ws_url(),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert!(validate_us_route(&us_route(), CapabilityId::Candlesticks).is_ok());
    assert!(matches!(
        validate_us_route(
            &VenueRoute::new_static(VenueId::Binance, LONGBRIDGE_US),
            CapabilityId::Candlesticks
        ),
        Err(MarketError::UnsupportedCapability { .. })
    ));
    assert!(matches!(
        validate_us_route(
            &VenueRoute::new_static(VenueId::Longbridge, "hk"),
            CapabilityId::Candlesticks
        ),
        Err(MarketError::UnsupportedCapability { .. })
    ));

    assert_eq!(normalize_us_listing_symbol("aapl/USD").unwrap(), "AAPL.US");
    assert_eq!(normalize_us_listing_symbol("AAPL/USD").unwrap(), "AAPL.US");
    assert_eq!(
        normalize_us_listing_symbol("brk-b/USD").unwrap(),
        "BRK.B.US"
    );
    assert_eq!(
        normalize_us_listing_symbol("BRK.B/USD").unwrap(),
        "BRK.B.US"
    );
    for bad_sym in [
        "AAPL",
        "AAPL.US",
        "AAPL/usd",
        "AAPL/HKD",
        "AAPL/EUR/USD",
        "AAPL/USD:USD",
        "AAPL/USD-261225",
        "   /USD",
        ".US/USD",
        "BAC$B/USD",
        "A..B/USD",
        "A./USD",
        ".A/USD",
    ] {
        assert!(matches!(
            normalize_us_listing_symbol(bad_sym),
            Err(MarketError::InvalidRequest { .. })
        ));
    }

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
            reason: SmolStr::new_static("io"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
}

#[tokio::test]
async fn credentials_loading_and_dc_region() {
    assert_eq!(LONGBRIDGE_SECRET_VENUE, "longbridge");
    assert_eq!(SLOT_APP_KEY, "app_key");
    assert_eq!(SLOT_APP_SECRET, "app_secret");
    assert_eq!(SLOT_ACCESS_TOKEN, "access_token");
    assert_eq!(
        app_key_secret_key().storage_key(),
        "venue:longbridge:app_key"
    );
    assert_eq!(
        app_secret_secret_key().storage_key(),
        "venue:longbridge:app_secret"
    );
    assert_eq!(
        access_token_secret_key().storage_key(),
        "venue:longbridge:access_token"
    );

    assert_eq!(
        load_credentials(&FailingSecretStore).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    let store = InMemorySecretStore::new();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&app_key_secret_key(), Zeroizing::new("   ".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&app_key_secret_key(), Zeroizing::new("k1".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&app_secret_secret_key(), Zeroizing::new("s1".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&access_token_secret_key(), Zeroizing::new("t1".to_owned()))
        .await
        .unwrap();
    let loaded = load_credentials(&store).await.unwrap();
    assert_eq!(loaded.dc_region(), "ap");
    assert_eq!(loaded.base_headers().get("accept-language").unwrap(), "en");
    assert_eq!(loaded.base_headers().get("x-dc-region").unwrap(), "ap");

    let c_key = LongbridgeCredentials {
        app_key: Zeroizing::new("us_k".to_owned()),
        app_secret: Zeroizing::new("s".to_owned()),
        access_token: Zeroizing::new("t".to_owned()),
    };
    assert_eq!(c_key.dc_region(), "us");
    let c_sec = LongbridgeCredentials {
        app_key: Zeroizing::new("k".to_owned()),
        app_secret: Zeroizing::new("us_s".to_owned()),
        access_token: Zeroizing::new("t".to_owned()),
    };
    assert_eq!(c_sec.dc_region(), "us");
    let c_tok = LongbridgeCredentials {
        app_key: Zeroizing::new("k".to_owned()),
        app_secret: Zeroizing::new("s".to_owned()),
        access_token: Zeroizing::new("us_t".to_owned()),
    };
    assert_eq!(c_tok.dc_region(), "us");
}

#[test]
fn http_request_signing_vectors() {
    let creds = make_creds("us_");
    let ts = 1_700_000_123i64;
    let headers = sign_request(&Method::GET, "/v1/socket/token", "", &[], &creds, ts).unwrap();
    assert_eq!(headers.get("accept-language").unwrap(), "en");
    assert_eq!(headers.get("x-dc-region").unwrap(), "us");
    assert_eq!(headers.get("authorization").unwrap(), "tok_abc_999");
    assert_eq!(headers.get("x-api-key").unwrap(), "us_key");
    assert_eq!(headers.get("x-timestamp").unwrap(), "1700000123");

    let expected_canonical = "GET|/v1/socket/token||authorization:tok_abc_999\nx-api-key:us_key\nx-timestamp:1700000123\n|authorization;x-api-key;x-timestamp|";
    let sha1_hex = const_hex::encode(Sha1::digest(expected_canonical.as_bytes()));
    let mut mac = Hmac::<Sha256>::new_from_slice(b"test_secret_123").unwrap();
    mac.update(format!("HMAC-SHA256|{sha1_hex}").as_bytes());
    let sig_hex = const_hex::encode(mac.finalize().into_bytes());
    assert_eq!(
        headers.get("x-api-signature").unwrap().to_str().unwrap(),
        format!(
            "HMAC-SHA256 SignedHeaders=authorization;x-api-key;x-timestamp, Signature={sig_hex}"
        )
    );

    let body = b"{\"symbol\":\"AAPL.US\"}";
    let post_headers = sign_request(&Method::POST, "/v1/test", "q=1", body, &creds, ts).unwrap();
    let body_sha1 = const_hex::encode(Sha1::digest(body));
    let expected_post_canonical = format!(
        "POST|/v1/test|q=1|authorization:tok_abc_999\nx-api-key:us_key\nx-timestamp:1700000123\n|authorization;x-api-key;x-timestamp|{body_sha1}"
    );
    let post_sha1 = const_hex::encode(Sha1::digest(expected_post_canonical.as_bytes()));
    let mut post_mac = Hmac::<Sha256>::new_from_slice(b"test_secret_123").unwrap();
    post_mac.update(format!("HMAC-SHA256|{post_sha1}").as_bytes());
    let post_sig_hex = const_hex::encode(post_mac.finalize().into_bytes());
    assert_eq!(
        post_headers
            .get("x-api-signature")
            .unwrap()
            .to_str()
            .unwrap(),
        format!(
            "HMAC-SHA256 SignedHeaders=authorization;x-api-key;x-timestamp, Signature={post_sig_hex}"
        )
    );

    let bad_tok = LongbridgeCredentials {
        access_token: Zeroizing::new("bad\rtok".to_owned()),
        ..make_creds("")
    };
    assert_eq!(
        sign_request(&Method::GET, "/v1/socket/token", "", &[], &bad_tok, ts),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    let bad_key = LongbridgeCredentials {
        app_key: Zeroizing::new("bad\nkey".to_owned()),
        ..make_creds("")
    };
    assert_eq!(
        sign_request(&Method::GET, "/v1/socket/token", "", &[], &bad_key, ts),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
}

#[test]
fn binary_wire_protocol_framing() {
    assert_eq!(MAX_BODY_BYTES, 0x00FF_FFFF);
    let req_bytes = encode_request(2, 99, 30_000, b"hello").unwrap();
    let decoded = decode_frame(&req_bytes).unwrap();
    assert_eq!(
        decoded,
        DecodedFrame::Request {
            cmd: 2,
            req_id: 99,
            timeout_ms: 30_000,
            body: Bytes::from_static(b"hello"),
        }
    );
    assert!(!format!("{decoded:?}").is_empty());

    assert!(matches!(
        encode_request_with_limit(2, 1, 1000, b"toolong", 4),
        Err(MarketError::InvalidRequest { .. })
    ));

    let gz_payload = gzip_bytes(b"compressed-body");
    let mut req_gv = BytesMut::new();
    req_gv.put_u8(PACKET_TYPE_REQUEST | FLAG_GZIP | FLAG_VERIFY);
    req_gv.put_u8(4);
    req_gv.put_u32(7);
    req_gv.put_u16(5000);
    req_gv.put_u8(0);
    req_gv.put_u8(0);
    req_gv.put_u8(gz_payload.len() as u8);
    req_gv.extend_from_slice(&gz_payload);
    req_gv.extend_from_slice(&[1u8; VERIFY_TAIL_BYTES]);
    assert_eq!(
        decode_frame(&req_gv).unwrap(),
        DecodedFrame::Request {
            cmd: 4,
            req_id: 7,
            timeout_ms: 5000,
            body: Bytes::from_static(b"compressed-body"),
        }
    );

    let resp_plain = encode_response_frame(0, 11, 5, 0, b"resp");
    assert_eq!(
        decode_frame(&resp_plain).unwrap(),
        DecodedFrame::Response {
            cmd: 11,
            req_id: 5,
            status: 0,
            body: Bytes::from_static(b"resp"),
        }
    );
    let resp_gv = encode_response_frame(FLAG_GZIP | FLAG_VERIFY, 11, 6, 1, b"err");
    assert_eq!(
        decode_frame(&resp_gv).unwrap(),
        DecodedFrame::Response {
            cmd: 11,
            req_id: 6,
            status: 1,
            body: Bytes::from_static(b"err"),
        }
    );

    let push_plain = encode_push_frame(0, 101, b"quote");
    assert_eq!(
        decode_frame(&push_plain).unwrap(),
        DecodedFrame::Push {
            cmd: 101,
            body: Bytes::from_static(b"quote"),
        }
    );
    let push_gv = encode_push_frame(FLAG_GZIP | FLAG_VERIFY, 104, b"trade");
    assert_eq!(
        decode_frame(&push_gv).unwrap(),
        DecodedFrame::Push {
            cmd: 104,
            body: Bytes::from_static(b"trade"),
        }
    );

    assert!(decode_frame(&[]).is_err());
    assert!(decode_frame(&[0x00, 1, 2, 3, 4]).is_err());
    assert!(decode_frame(&[0x04, 1, 2, 3, 4]).is_err());
    assert!(decode_frame(&[PACKET_TYPE_REQUEST, 1, 0]).is_err());
    assert!(
        decode_frame(&[
            PACKET_TYPE_REQUEST | FLAG_VERIFY,
            1,
            0,
            0,
            0,
            1,
            0,
            1,
            0,
            0,
            0
        ])
        .is_err()
    );
    assert!(decode_frame(&[PACKET_TYPE_REQUEST, 1, 0, 0, 0, 1, 0, 1, 0, 0, 5, 1]).is_err());
    assert!(decode_frame(&[PACKET_TYPE_RESPONSE, 1, 0]).is_err());
    assert!(decode_frame(&[PACKET_TYPE_RESPONSE, 1, 0, 0, 0, 1, 0, 0, 0, 5, 1]).is_err());
    assert!(decode_frame(&[PACKET_TYPE_PUSH, 101, 0]).is_err());
    assert!(decode_frame(&[PACKET_TYPE_PUSH, 101, 0, 0, 5, 1]).is_err());

    assert!(decode_frame_with_limit(&push_plain, 2).is_err());
    assert!(decode_frame_with_limit(&push_gv, 2).is_err());

    let bad_gz = [PACKET_TYPE_PUSH | FLAG_GZIP, 101, 0, 0, 3, 0xFF, 0x00, 0xAA];
    assert!(decode_frame(&bad_gz).is_err());
    let bad_gz_req = [
        PACKET_TYPE_REQUEST | FLAG_GZIP,
        2,
        0,
        0,
        0,
        1,
        0,
        10,
        0,
        0,
        3,
        0xFF,
        0x00,
        0xAA,
    ];
    assert!(decode_frame(&bad_gz_req).is_err());
    let bad_gz_resp = [
        PACKET_TYPE_RESPONSE | FLAG_GZIP,
        2,
        0,
        0,
        0,
        1,
        0,
        0,
        0,
        3,
        0xFF,
        0x00,
        0xAA,
    ];
    assert!(decode_frame(&bad_gz_resp).is_err());

    assert_eq!(
        map_proto_error(ControlCommand::CmdAuth as u8, 1, &[]),
        MarketError::CredentialsRequired(VenueId::Longbridge)
    );
    let rl_err = longbridge_proto::Error {
        code: 301606,
        msg: "rate limit".to_owned(),
    };
    assert_eq!(
        map_proto_error(19, 1, &rl_err.encode_to_vec()),
        MarketError::RateLimited
    );
    let srv_err = longbridge_proto::Error {
        code: 301602,
        msg: "server busy".to_owned(),
    };
    assert!(matches!(
        map_proto_error(19, 1, &srv_err.encode_to_vec()),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    let perm_err = longbridge_proto::Error {
        code: 301604,
        msg: "no access".to_owned(),
    };
    assert!(matches!(
        map_proto_error(19, 1, &perm_err.encode_to_vec()),
        MarketError::Protocol { .. }
    ));
    assert!(matches!(
        map_proto_error(19, 7, &[0xFF, 0xFF, 0xFF]),
        MarketError::Protocol { .. }
    ));
}

#[test]
fn symdir_parsing_and_filters() {
    let nasdaq_raw = "\
Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares
AAPL|Apple Inc. - Common Stock|Q|N|N|100|N|N
NONAME||Q|N|N|100|N|N
QQQ|Invesco QQQ Trust|G|N|N|100|Y|N
ZVZZT|Test Stock|G|Y|N|100|N|N
BAD$SYM|Bad Symbol|Q|N|N|100|N|N
SHORT|LINE

File Creation Time: 070220261800|||||||
";
    let nasdaq = parse_nasdaq_listed(nasdaq_raw);
    assert_eq!(
        nasdaq,
        vec![
            SymDirEntry {
                code: SmolStr::new_static("AAPL"),
                name: SmolStr::new_static("Apple Inc. - Common Stock"),
                mic: "XNAS",
            },
            SymDirEntry {
                code: SmolStr::new_static("NONAME"),
                name: SmolStr::new_static(""),
                mic: "XNAS",
            },
        ]
    );
    assert!(!format!("{nasdaq:?}").is_empty());

    let other_raw = "\
ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NASDAQ Symbol
BRK-B|Berkshire Hathaway Inc.|N|BRK.B|N|100|N|BRK-B
AMEX|NYSE American Co|A|AMEX|N|100|N|AMEX
ARCA|NYSE Arca Co|P|ARCA|N|100|N|ARCA
BATS1|Cboe BZX Co|Z|BATS1|N|100|N|BATS1
IEX1|IEX Co|V|IEX1|N|100|N|IEX1
TX1|Texas Stock Co|F|TX1|N|100|N|TX1
UNK|Unknown Exchange|Q|UNK|N|100|N|UNK
SPY|SPDR S&P 500|P|SPY|Y|100|N|SPY
TESTX|Test Other|N|TESTX|N|100|Y|TESTX
BAD$X|Preferred|N|BAD$X|N|100|N|BAD$X
SHORT|ROW

File Creation Time: 070220261800|||||||
";
    let other = parse_other_listed(other_raw);
    assert_eq!(other.len(), 6);
    assert_eq!(other[0].code, "BRK.B");
    assert_eq!(other[0].mic, "XNYS");
    assert_eq!(other[1].mic, "XASE");
    assert_eq!(other[2].mic, "ARCX");
    assert_eq!(other[3].mic, "BATS");
    assert_eq!(other[4].mic, "IEXG");
    assert_eq!(other[5].mic, "TXSE");
}

#[test]
fn us_session_calendar_and_candle_synthesizer() {
    assert!(parse_yyyymmdd("20260703").is_some());
    assert!(parse_yyyymmdd("2026073").is_none());
    assert!(parse_yyyymmdd("2026070a").is_none());
    assert!(parse_yyyymmdd("20260230").is_none());
    assert_eq!(
        format_yyyymmdd(parse_yyyymmdd("20260703").unwrap()),
        "20260703"
    );

    let calendar = MarketCalendar::from_yyyymmdd(&["20260703".to_owned(), "invalid".to_owned()]);
    assert!(!MarketCalendar::default().is_half_day(parse_yyyymmdd("20260703").unwrap()));
    assert!(calendar.is_half_day(parse_yyyymmdd("20260703").unwrap()));
    assert!(!calendar.is_half_day(parse_yyyymmdd("20260702").unwrap()));

    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 1, 30)),
        Some(UsSession::Overnight)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 4, 0)),
        Some(UsSession::Pre)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 9, 30)),
        Some(UsSession::Regular)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 16, 0)),
        Some(UsSession::Post)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 20, 0)),
        Some(UsSession::Overnight)
    );
    assert_eq!(calendar.session_at(i64::MAX), None);

    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 4, 30)),
        Some(UsSession::Pre)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 12, 59)),
        Some(UsSession::Regular)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 13, 0)),
        Some(UsSession::Post)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 16, 59)),
        Some(UsSession::Post)
    );
    assert_eq!(calendar.session_at(ny_ts(2026, 7, 3, 17, 0)), None);
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 20, 0)),
        Some(UsSession::Overnight)
    );

    for code in ["", "A", "B", "D", "E", "F", "K", "S", "X", "1"] {
        assert_eq!(
            classify_us_trade_type(code, UsSession::Regular),
            TradeEffect::PriceAndVolume
        );
    }
    for code in ["C", "G", "H", "V", "W"] {
        assert_eq!(
            classify_us_trade_type(code, UsSession::Regular),
            TradeEffect::VolumeOnly
        );
    }
    assert_eq!(
        classify_us_trade_type("I", UsSession::Pre),
        TradeEffect::PriceAndVolume
    );
    assert_eq!(
        classify_us_trade_type("I", UsSession::Post),
        TradeEffect::PriceAndVolume
    );
    assert_eq!(
        classify_us_trade_type("I", UsSession::Regular),
        TradeEffect::VolumeOnly
    );
    assert_eq!(
        classify_us_trade_type("I", UsSession::Overnight),
        TradeEffect::VolumeOnly
    );
    assert_eq!(
        classify_us_trade_type("M", UsSession::Regular),
        TradeEffect::Ignore
    );
    assert_eq!(
        classify_us_trade_type("P", UsSession::Regular),
        TradeEffect::Ignore
    );
    assert!(!format!("{:?}{:?}", UsSession::Pre, TradeEffect::Ignore).is_empty());

    assert_eq!(
        bucket_open_time_ms(-10, TimeFrame::Minute1, &calendar),
        None
    );
    assert_eq!(
        bucket_open_time_ms(i64::MAX, TimeFrame::Minute1, &calendar),
        None
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 3, 18, 0), TimeFrame::Minute1, &calendar),
        None
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 15), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 30))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 30), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 10, 30))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 5, 25), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 5, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 16, 45), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 16, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 3, 13, 45), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 3, 13, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 21, 15), TimeFrame::Hour4, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 20, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 3, 1, 30), TimeFrame::Hour4, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 3, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 1, 15, 10, 0), TimeFrame::Day1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 1, 15, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 0), TimeFrame::Week1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 6, 29, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 15, 10, 0), TimeFrame::Month1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 1, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 8, 15, 10, 0), TimeFrame::Quarter1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 1, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 8, 15, 10, 0), TimeFrame::Year1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 1, 1, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 0), TimeFrame::Second1, &calendar),
        None
    );

    let tf_pairs = [
        (TimeFrame::Minute1, Period::OneMinute),
        (TimeFrame::Minute2, Period::TwoMinute),
        (TimeFrame::Minute3, Period::ThreeMinute),
        (TimeFrame::Minute5, Period::FiveMinute),
        (TimeFrame::Minute10, Period::TenMinute),
        (TimeFrame::Minute15, Period::FifteenMinute),
        (TimeFrame::Minute20, Period::TwentyMinute),
        (TimeFrame::Minute30, Period::ThirtyMinute),
        (TimeFrame::Minute45, Period::FortyFiveMinute),
        (TimeFrame::Hour1, Period::SixtyMinute),
        (TimeFrame::Hour2, Period::TwoHour),
        (TimeFrame::Hour3, Period::ThreeHour),
        (TimeFrame::Hour4, Period::FourHour),
        (TimeFrame::Day1, Period::Day),
        (TimeFrame::Week1, Period::Week),
        (TimeFrame::Month1, Period::Month),
        (TimeFrame::Quarter1, Period::Quarter),
        (TimeFrame::Year1, Period::Year),
    ];
    let sample_ts = ny_ts(2026, 7, 2, 10, 22);
    for (tf, expected_period) in tf_pairs {
        assert_eq!(timeframe_to_period(tf).unwrap(), expected_period);
        assert!(bucket_open_time_ms(sample_ts, tf, &calendar).is_some());
    }
    assert!(timeframe_to_period(TimeFrame::Second1).is_err());
    assert_eq!(adjustment_to_proto(Adjustment::None), AdjustType::NoAdjust);
    assert_eq!(
        adjustment_to_proto(Adjustment::Forward),
        AdjustType::ForwardAdjust
    );

    let (d1, m1) = format_ny_offset_query(
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 45)).unwrap(),
        TimeFrame::Minute5,
    )
    .unwrap();
    assert_eq!(d1, "20260702");
    assert_eq!(m1, "0945");
    let (d2, m2) = format_ny_offset_query(
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 45)).unwrap(),
        TimeFrame::Day1,
    )
    .unwrap();
    assert_eq!(d2, "20260702");
    assert_eq!(m2, "");
    assert!(format_ny_offset_query(UnixMillis::new(i64::MAX).unwrap(), TimeFrame::Day1).is_err());

    let mut q_synth = CandleSynthesizer::new(TimeFrame::Minute1, calendar.clone());
    assert!(
        q_synth
            .apply_quote(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::ZERO,
                Decimal::ONE,
                Decimal::ZERO
            )
            .is_empty()
    );
    assert!(
        q_synth
            .apply_quote(
                ny_ts(2026, 7, 3, 18, 0),
                Decimal::new(100, 0),
                Decimal::ONE,
                Decimal::ZERO
            )
            .is_empty()
    );
    let q_first = q_synth.apply_quote(
        ny_ts(2026, 7, 2, 9, 30),
        Decimal::new(100, 0),
        Decimal::new(10, 0),
        Decimal::new(-5, 0),
    );
    assert_eq!(q_first.len(), 1);
    assert_eq!(q_first[0].quote_volume, Decimal::ZERO);
    let q_second = q_synth.apply_quote(
        ny_ts(2026, 7, 2, 9, 30) + 15,
        Decimal::new(102, 0),
        Decimal::new(5, 0),
        Decimal::new(510, 0),
    );
    assert_eq!(q_second.len(), 1);
    assert_eq!(q_second[0].high, Decimal::new(102, 0));
    assert_eq!(q_second[0].volume, Decimal::new(15, 0));
    assert_eq!(q_second[0].quote_volume, Decimal::new(510, 0));

    let mut t_synth = CandleSynthesizer::new(TimeFrame::Minute1, calendar.clone());
    assert!(
        t_synth
            .apply_trade(ny_ts(2026, 7, 2, 9, 30), Decimal::ZERO, Decimal::ONE, "")
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::new(-1, 0),
                ""
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 3, 18, 0),
                Decimal::new(100, 0),
                Decimal::ONE,
                ""
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::ONE,
                "M"
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::ONE,
                "C"
            )
            .is_empty()
    );

    let c1 = t_synth.apply_trade(
        ny_ts(2026, 7, 2, 9, 31),
        Decimal::new(150, 0),
        Decimal::new(10, 0),
        "",
    );
    assert_eq!(c1.len(), 1);
    assert!(!c1[0].is_closed);
    assert!(
        t_synth
            .apply_quote(
                ny_ts(2026, 7, 2, 9, 31),
                Decimal::new(155, 0),
                Decimal::ONE,
                Decimal::new(155, 0)
            )
            .is_empty()
    );

    let c_vol_only = t_synth.apply_trade(
        ny_ts(2026, 7, 2, 9, 31) + 10,
        Decimal::new(200, 0),
        Decimal::new(5, 0),
        "I",
    );
    assert_eq!(c_vol_only.len(), 1);
    assert_eq!(c_vol_only[0].high, Decimal::new(150, 0));
    assert_eq!(c_vol_only[0].volume, Decimal::new(15, 0));

    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(149, 0),
                Decimal::ONE,
                ""
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 32),
                Decimal::new(160, 0),
                Decimal::ONE,
                "C"
            )
            .is_empty()
    );

    let rolled = t_synth.apply_trade(
        ny_ts(2026, 7, 2, 9, 32),
        Decimal::new(152, 0),
        Decimal::new(4, 0),
        "A",
    );
    assert_eq!(rolled.len(), 2);
    assert!(rolled[0].is_closed);
    assert_eq!(rolled[0].volume, Decimal::new(15, 0));
    assert!(!rolled[1].is_closed);
    assert_eq!(rolled[1].open, Decimal::new(152, 0));

    let mut bad_tf_synth = CandleSynthesizer::new(TimeFrame::Second1, calendar);
    assert!(
        bad_tf_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::ONE,
                ""
            )
            .is_empty()
    );
}

#[tokio::test]
async fn profile_gate_and_command_rate_limiter() {
    let no_detail = UserQuoteProfileResponse::default();
    assert!(UserQuoteProfile::from_proto(no_detail, 1_700_000_000).is_err());

    let mut empty_us = HashMap::new();
    empty_us.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: Vec::new(),
            warning_msg: "buy us package".to_owned(),
        },
    );
    let err_with_msg = UserQuoteProfile::from_proto(
        UserQuoteProfileResponse {
            quote_level_detail: Some(UserQuoteLevelDetail {
                by_package_key: HashMap::new(),
                by_market_code: empty_us,
            }),
            ..UserQuoteProfileResponse::default()
        },
        1_700_000_000,
    )
    .err()
    .unwrap();
    assert_eq!(
        err_with_msg,
        MarketError::Protocol {
            reason: SmolStr::new_static("buy us package"),
        }
    );

    let mut expired_us = HashMap::new();
    expired_us.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: vec![PackageDetail {
                key: "OLD".to_owned(),
                name: "Old".to_owned(),
                description: String::new(),
                start: 100,
                end: 200,
            }],
            warning_msg: "   ".to_owned(),
        },
    );
    let err_default_msg = UserQuoteProfile::from_proto(
        UserQuoteProfileResponse {
            quote_level_detail: Some(UserQuoteLevelDetail {
                by_package_key: HashMap::new(),
                by_market_code: expired_us,
            }),
            ..UserQuoteProfileResponse::default()
        },
        1_700_000_000,
    )
    .err()
    .unwrap();
    assert_eq!(
        err_default_msg,
        MarketError::Protocol {
            reason: SmolStr::new_static("no active US market quote package"),
        }
    );

    let mut future_us = HashMap::new();
    future_us.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: vec![PackageDetail {
                key: "ACT".to_owned(),
                name: "Active".to_owned(),
                description: String::new(),
                start: 100,
                end: 2_000_000_000,
            }],
            warning_msg: String::new(),
        },
    );
    let ok_profile = UserQuoteProfile::from_proto(
        UserQuoteProfileResponse {
            subscribe_limit: 50,
            history_candlestick_limit: 500,
            rate_limit: vec![
                RateLimit {
                    command: 0,
                    limit: 10,
                    burst: 10,
                },
                RateLimit {
                    command: 19,
                    limit: 0,
                    burst: 5,
                },
                RateLimit {
                    command: 11,
                    limit: 50,
                    burst: 0,
                },
                RateLimit {
                    command: 27,
                    limit: 20,
                    burst: 1,
                },
            ],
            quote_level_detail: Some(UserQuoteLevelDetail {
                by_package_key: HashMap::new(),
                by_market_code: future_us,
            }),
            ..UserQuoteProfileResponse::default()
        },
        1_700_000_000,
    )
    .unwrap();
    assert_eq!(ok_profile.subscribe_limit, 50);
    assert_eq!(ok_profile.history_candlestick_limit, 500);

    let limiter = CommandRateLimiter::from_profile(&[
        RateLimit {
            command: 11,
            limit: 40,
            burst: 1,
        },
        RateLimit {
            command: 14,
            limit: 1,
            burst: 1,
        },
    ]);
    let cancel = CancellationToken::new();
    limiter.acquire(99, &cancel).await.unwrap();
    limiter.acquire(11, &cancel).await.unwrap();
    limiter.acquire(11, &cancel).await.unwrap();

    limiter.acquire(14, &cancel).await.unwrap();
    let cancel_slow = CancellationToken::new();
    let cancel_trigger = cancel_slow.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            cancel_trigger.cancel();
        });
    assert_eq!(
        limiter.acquire(14, &cancel_slow).await,
        Err(MarketError::Cancelled)
    );
}

#[derive(Clone)]
struct MockHttpState {
    token_status: StatusCode,
    token_body: String,
    nasdaq_status: StatusCode,
    nasdaq_body: Vec<u8>,
    other_status: StatusCode,
    other_body: Vec<u8>,
    saw_symdir_auth: bool,
    saw_token_sig: bool,
}

impl Default for MockHttpState {
    fn default() -> Self {
        Self {
            token_status: StatusCode::OK,
            token_body: r#"{"code":0,"data":{"otp":"otp-valid-123","limit":2,"online":0}}"#
                .to_owned(),
            nasdaq_status: StatusCode::OK,
            nasdaq_body: b"Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares\nAAPL|Apple Inc.|Q|N|N|100|N|N\nEMPTY||Q|N|N|100|N|N\nFile Creation Time: 070220261800|||||||\n".to_vec(),
            other_status: StatusCode::OK,
            other_body: b"ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NASDAQ Symbol\nAAPL|Apple Dup|N|AAPL|N|100|N|AAPL\nBRK-B|Berkshire B|N|BRK.B|N|100|N|BRK-B\nFile Creation Time: 070220261800|||||||\n".to_vec(),
            saw_symdir_auth: false,
            saw_token_sig: false,
        }
    }
}

async fn spawn_http_server(state: Arc<Mutex<MockHttpState>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let st = Arc::clone(&state);
                tokio::runtime::Handle::try_current()
                    .unwrap()
                    .spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |req: Request<Incoming>| {
                                    let st = Arc::clone(&st);
                                    async move {
                                        let path = req.uri().path().to_owned();
                                        let has_auth = req.headers().contains_key("authorization");
                                        let has_sig = req.headers().contains_key("x-api-signature");
                                        let (status, body) = {
                                            let mut guard = st.lock();
                                            match path.as_str() {
                                                "/v1/socket/token" => {
                                                    if has_auth && has_sig {
                                                        guard.saw_token_sig = true;
                                                    }
                                                    (
                                                        guard.token_status,
                                                        guard.token_body.as_bytes().to_vec(),
                                                    )
                                                }
                                                "/nasdaqlisted.txt" => {
                                                    if has_auth {
                                                        guard.saw_symdir_auth = true;
                                                    }
                                                    (guard.nasdaq_status, guard.nasdaq_body.clone())
                                                }
                                                "/otherlisted.txt" => {
                                                    if has_auth {
                                                        guard.saw_symdir_auth = true;
                                                    }
                                                    (guard.other_status, guard.other_body.clone())
                                                }
                                                _ => (StatusCode::NOT_FOUND, Vec::new()),
                                            }
                                        };
                                        let resp = Response::builder()
                                            .status(status)
                                            .body(String::from_utf8_lossy(&body).into_owned())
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

async fn spawn_raw_http_server(raw: &'static [u8]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::runtime::Handle::try_current()
                    .unwrap()
                    .spawn(async move {
                        let mut buf = [0u8; 1024];
                        let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                        let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, raw).await;
                        let _ = tokio::io::AsyncWriteExt::flush(&mut stream).await;
                    });
            }
        });
    addr
}

#[tokio::test]
async fn catalog_and_socket_token_http_paths() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;

    let empty_secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (ctx_no_creds, _) = build_context(empty_secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new("ws://127.0.0.1:1/v2"),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(120),
        rpc_timeout: Duration::from_secs(5),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let cancel = CancellationToken::new();

    assert_eq!(
        adapter.load_catalog(&ctx_no_creds, &cancel).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    let secrets = populated_secrets("us_").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert!(!http_state.lock().saw_symdir_auth);
    assert_eq!(catalog.scopes.len(), 1);
    assert_eq!(catalog.listings.len(), 3);
    assert_eq!(catalog.listings[0].kind(), InstrumentKind::Spot);
    assert_eq!(catalog.listings[0].settle(), None);
    assert_eq!(catalog.listings[0].key.symbol, "AAPL/USD");
    assert_eq!(catalog.listings[0].native_symbol, "AAPL.US");
    assert_eq!(catalog.listings[0].unified_symbol(), "AAPL/USD");
    assert_eq!(
        catalog.listings[0].description.as_deref(),
        Some("Apple Inc.")
    );
    assert_eq!(catalog.listings[1].key.symbol, "EMPTY/USD");
    assert_eq!(catalog.listings[1].unified_symbol(), "EMPTY/USD");
    assert_eq!(catalog.listings[1].description, None);
    assert_eq!(catalog.listings[1].native_symbol, "EMPTY.US");
    assert_eq!(catalog.listings[2].key.symbol, "BRK.B/USD");
    assert_eq!(catalog.listings[2].native_symbol, "BRK.B.US");
    assert_eq!(catalog.listings[2].unified_symbol(), "BRK.B/USD");
    assert_eq!(
        catalog.listings[2].description.as_deref(),
        Some("Berkshire B")
    );

    let bad_url_adapter = LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new_static(":::bad"),
        ..endpoints.clone()
    });
    assert!(matches!(
        bad_url_adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::InvalidRequest { .. })
    ));

    http_state.lock().nasdaq_status = StatusCode::INTERNAL_SERVER_ERROR;
    assert!(matches!(
        adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    http_state.lock().nasdaq_status = StatusCode::NOT_FOUND;
    assert!(matches!(
        adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Network {
            retryable: false,
            ..
        })
    ));
    http_state.lock().nasdaq_status = StatusCode::OK;

    let bad_utf8_addr = spawn_raw_http_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n\xFF\xFE\xFD",
    )
    .await;
    let bad_utf8_adapter = LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new(format!("http://{bad_utf8_addr}/nasdaqlisted.txt")),
        ..endpoints.clone()
    });
    assert!(matches!(
        bad_utf8_adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Protocol { .. })
    ));

    let trunc_addr = spawn_raw_http_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc",
    )
    .await;
    let trunc_endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{trunc_addr}")),
        nasdaq_listed_url: SmolStr::new(format!("http://{trunc_addr}/nasdaqlisted.txt")),
        ..endpoints.clone()
    };
    let trunc_adapter = LongbridgeAdapter::with_endpoints(trunc_endpoints.clone());
    assert!(matches!(
        trunc_adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Network { .. })
    ));

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &pre_cancelled).await.err(),
        Some(MarketError::Cancelled)
    );

    let creds = make_creds("us_");
    assert!(matches!(
        crate::auth::fetch_socket_token(
            &ctx,
            &LongbridgeEndpoints {
                http_origin: SmolStr::new_static(":::bad"),
                ..endpoints.clone()
            },
            &creds,
            &cancel,
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    let bad_hdr_creds = LongbridgeCredentials {
        access_token: Zeroizing::new("bad\ntok".to_owned()),
        ..make_creds("us_")
    };
    assert_eq!(
        crate::auth::fetch_socket_token(&ctx, &endpoints, &bad_hdr_creds, &cancel)
            .await
            .err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    assert!(matches!(
        crate::auth::fetch_socket_token(&ctx, &trunc_endpoints, &creds, &cancel).await,
        Err(MarketError::Network { .. })
    ));
    let tok = crate::auth::fetch_socket_token(&ctx, &endpoints, &creds, &cancel)
        .await
        .unwrap();
    assert_eq!(tok.otp.as_str(), "otp-valid-123");
    assert_eq!(tok.limit, 2);
    assert_eq!(tok.online, 0);
    assert!(http_state.lock().saw_token_sig);

    type ErrPred = fn(&MarketError) -> bool;
    let token_cases: &[(StatusCode, &str, ErrPred)] = &[
        (StatusCode::UNAUTHORIZED, "", |e| {
            matches!(e, MarketError::CredentialsRequired(VenueId::Longbridge))
        }),
        (StatusCode::FORBIDDEN, "", |e| {
            matches!(e, MarketError::CredentialsRequired(VenueId::Longbridge))
        }),
        (StatusCode::TOO_MANY_REQUESTS, "", |e| {
            matches!(e, MarketError::RateLimited)
        }),
        (StatusCode::INTERNAL_SERVER_ERROR, "", |e| {
            matches!(
                e,
                MarketError::Network {
                    retryable: true,
                    ..
                }
            )
        }),
        (StatusCode::BAD_REQUEST, "", |e| {
            matches!(
                e,
                MarketError::Network {
                    retryable: false,
                    ..
                }
            )
        }),
        (StatusCode::OK, "not-json", |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (
            StatusCode::OK,
            r#"{"code":1001,"message":"denied"}"#,
            |e| matches!(e, MarketError::Protocol { reason } if reason == "denied"),
        ),
        (StatusCode::OK, r#"{"code":1002,"message":"   "}"#, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (StatusCode::OK, r#"{"code":1003}"#, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (StatusCode::OK, r#"{"code":0}"#, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (
            StatusCode::OK,
            r#"{"code":0,"data":{"otp":"","limit":2,"online":0}}"#,
            |e| matches!(e, MarketError::Protocol { .. }),
        ),
        (
            StatusCode::OK,
            r#"{"code":0,"data":{"otp":"ok","limit":1,"online":1}}"#,
            |e| matches!(e, MarketError::Protocol { .. }),
        ),
    ];
    for &(status, body, pred) in token_cases {
        {
            let mut g = http_state.lock();
            g.token_status = status;
            g.token_body = body.to_owned();
        }
        let err = crate::auth::fetch_socket_token(&ctx, &endpoints, &creds, &cancel)
            .await
            .err()
            .unwrap();
        assert!(pred(&err), "unexpected err for {status} {body}: {err:?}");
    }
    assert_eq!(
        crate::auth::fetch_socket_token(&ctx, &endpoints, &creds, &pre_cancelled)
            .await
            .err(),
        Some(MarketError::Cancelled)
    );
}

#[derive(Clone, Copy)]
enum WsServerMode {
    Normal,
    HandshakeAuthFail,
    HandshakeAuthBadProto,
    HandshakeAuthOverLimit,
    HandshakeProfileError,
    HandshakeProfileEmptyUs,
    HandshakeProfileBadProto,
    HandshakeBadFrame,
    HandshakeClosePush,
    HandshakeDisconnect,
    HandshakeHang,
    ClosePushOnRpc,
    DisconnectOnRpc,
    HangOnRpc,
    ErrorOnRpc,
    SlowRateLimitProfile,
    CorruptRpcResponses,
    CorruptCalendar,
    LimitOneSub,
    ZeroHistoryLimit,
}

struct WsServerLog {
    connect_count: AtomicU32,
    heartbeats: AtomicU32,
    trade_day_calls: AtomicU32,
    subscribes: Mutex<Vec<(Vec<String>, Vec<i32>)>>,
    unsubscribes: Mutex<Vec<(Vec<String>, Vec<i32>)>>,
    last_history_req: Mutex<Option<SecurityHistoryCandlestickRequest>>,
    last_candlestick_req: Mutex<Option<SecurityCandlestickRequest>>,
}

impl Default for WsServerLog {
    fn default() -> Self {
        Self {
            connect_count: AtomicU32::new(0),
            heartbeats: AtomicU32::new(0),
            trade_day_calls: AtomicU32::new(0),
            subscribes: Mutex::new(Vec::new()),
            unsubscribes: Mutex::new(Vec::new()),
            last_history_req: Mutex::new(None),
            last_candlestick_req: Mutex::new(None),
        }
    }
}

async fn spawn_longbridge_ws_server(
    mode: Arc<Mutex<WsServerMode>>,
    log: Arc<WsServerLog>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let mode = Arc::clone(&mode);
                let log = Arc::clone(&log);
                tokio::runtime::Handle::try_current()
                    .unwrap()
                    .spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |mut req: Request<Incoming>| {
                                    let mode = Arc::clone(&mode);
                                    let log = Arc::clone(&log);
                                    async move {
                                        let (resp, fut) =
                                            yawc::WebSocket::upgrade(&mut req).unwrap();
                                        tokio::runtime::Handle::try_current().unwrap().spawn(
                                            async move {
                                                let mut ws = fut.await.unwrap();
                                                log.connect_count.fetch_add(1, Ordering::SeqCst);
                                                drive_mock_ws(&mut ws, mode, log).await;
                                            },
                                        );
                                        Ok::<_, hyper::Error>(resp)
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

async fn drive_mock_ws(
    ws: &mut yawc::HttpWebSocket,
    mode: Arc<Mutex<WsServerMode>>,
    log: Arc<WsServerLog>,
) {
    while let Some(frame) = ws.next().await {
        if frame.opcode() == OpCode::Close {
            break;
        }
        if frame.opcode() != OpCode::Binary {
            continue;
        }
        let Ok(DecodedFrame::Request {
            cmd, req_id, body, ..
        }) = decode_frame(&frame.into_payload())
        else {
            continue;
        };
        let cur_mode = *mode.lock();
        match cmd {
            x if x == ControlCommand::CmdHeartbeat as u8 => {
                let _ = Heartbeat::decode(body);
                log.heartbeats.fetch_add(1, Ordering::SeqCst);
                let ack = encode_response_frame(0, cmd, req_id, 0, &[]);
                let _ = ws.send(Frame::binary(ack)).await;
            }
            x if x == ControlCommand::CmdAuth as u8 => {
                let auth_req = AuthRequest::decode(body).unwrap();
                assert_eq!(auth_req.token, "otp-valid-123");
                assert_eq!(
                    auth_req
                        .metadata
                        .get("need_over_night_quote")
                        .map(String::as_str),
                    Some("true")
                );
                match cur_mode {
                    WsServerMode::HandshakeAuthFail => {
                        let resp = encode_response_frame(0, cmd, req_id, 1, &[]);
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeAuthBadProto => {
                        let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeAuthOverLimit => {
                        let out = AuthResponse {
                            session_id: "s1".to_owned(),
                            expires: 9999,
                            limit: 1,
                            online: 2,
                        };
                        let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeBadFrame => {
                        let _ = ws.send(Frame::binary(Bytes::from_static(&[0xFF]))).await;
                        return;
                    }
                    WsServerMode::HandshakeClosePush => {
                        let push = encode_push_frame(0, ControlCommand::CmdClose as u8, &[]);
                        let _ = ws.send(Frame::binary(push)).await;
                        return;
                    }
                    WsServerMode::HandshakeDisconnect => {
                        let _ = ws
                            .send(Frame::close(yawc::close::CloseCode::Normal, []))
                            .await;
                        return;
                    }
                    WsServerMode::HandshakeHang => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        return;
                    }
                    _ => {
                        let _ = ws.send(Frame::text("welcome")).await;
                        let stray = encode_push_frame(0, QuoteCommand::PushQuoteData as u8, &[]);
                        let _ = ws.send(Frame::binary(stray)).await;
                        let out = AuthResponse {
                            session_id: "sess-1".to_owned(),
                            expires: 2_000_000_000,
                            limit: 2,
                            online: 1,
                        };
                        let resp = encode_response_frame(
                            FLAG_VERIFY,
                            cmd,
                            req_id,
                            0,
                            &out.encode_to_vec(),
                        );
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                }
            }
            x if x == QuoteCommand::QueryUserQuoteProfile as u8 => {
                let _ = UserQuoteProfileRequest::decode(body).unwrap();
                match cur_mode {
                    WsServerMode::HandshakeProfileError => {
                        let err = longbridge_proto::Error {
                            code: 301604,
                            msg: "profile denied".to_owned(),
                        };
                        let resp = encode_response_frame(0, cmd, req_id, 1, &err.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeProfileEmptyUs => {
                        let prof = UserQuoteProfileResponse::default();
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeProfileBadProto => {
                        let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::SlowRateLimitProfile => {
                        let prof = active_us_profile(
                            50,
                            500,
                            vec![RateLimit {
                                command: QuoteCommand::QuerySecurityQuote as i32,
                                limit: 1,
                                burst: 1,
                            }],
                        );
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                    WsServerMode::LimitOneSub => {
                        let prof = active_us_profile(1, 100, Vec::new());
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                    WsServerMode::ZeroHistoryLimit => {
                        let prof = active_us_profile(0, 0, Vec::new());
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                    _ => {
                        let prof = active_us_profile(
                            50,
                            500,
                            vec![RateLimit {
                                command: QuoteCommand::QueryCandlestick as i32,
                                limit: 100,
                                burst: 10,
                            }],
                        );
                        let resp = encode_response_frame(
                            FLAG_GZIP | FLAG_VERIFY,
                            cmd,
                            req_id,
                            0,
                            &prof.encode_to_vec(),
                        );
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                }
            }
            _ => {
                if matches!(cur_mode, WsServerMode::ClosePushOnRpc) {
                    let push = encode_push_frame(0, ControlCommand::CmdClose as u8, &[]);
                    let _ = ws.send(Frame::binary(push)).await;
                    return;
                }
                if matches!(cur_mode, WsServerMode::DisconnectOnRpc) {
                    let _ = ws
                        .send(Frame::close(yawc::close::CloseCode::Normal, []))
                        .await;
                    return;
                }
                if matches!(cur_mode, WsServerMode::HangOnRpc) {
                    continue;
                }
                if matches!(cur_mode, WsServerMode::ErrorOnRpc) {
                    let err = longbridge_proto::Error {
                        code: 301604,
                        msg: "rpc denied".to_owned(),
                    };
                    let resp = encode_response_frame(0, cmd, req_id, 1, &err.encode_to_vec());
                    let _ = ws.send(Frame::binary(resp)).await;
                    continue;
                }
                if matches!(cur_mode, WsServerMode::CorruptRpcResponses) {
                    let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                    let _ = ws.send(Frame::binary(resp)).await;
                    continue;
                }
                handle_data_rpc(ws, cur_mode, &log, cmd, req_id, body).await;
            }
        }
    }
}

async fn handle_data_rpc(
    ws: &mut yawc::HttpWebSocket,
    cur_mode: WsServerMode,
    log: &Arc<WsServerLog>,
    cmd: u8,
    req_id: u32,
    body: Bytes,
) {
    match cmd {
        x if x == QuoteCommand::QueryMarketTradeDay as u8 => {
            let _ = MarketTradeDayRequest::decode(body).unwrap();
            log.trade_day_calls.fetch_add(1, Ordering::SeqCst);
            if matches!(cur_mode, WsServerMode::CorruptCalendar) {
                let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                let _ = ws.send(Frame::binary(resp)).await;
                return;
            }
            let out = MarketTradeDayResponse {
                trade_day: vec!["20260702".to_owned()],
                half_trade_day: vec!["20260703".to_owned()],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryCandlestick as u8 => {
            let req = SecurityCandlestickRequest::decode(body).unwrap();
            if req.symbol == "RATELIMIT.US" {
                let err = longbridge_proto::Error {
                    code: 301606,
                    msg: "too fast".to_owned(),
                };
                let resp = encode_response_frame(0, cmd, req_id, 1, &err.encode_to_vec());
                let _ = ws.send(Frame::binary(resp)).await;
                return;
            }
            *log.last_candlestick_req.lock() = Some(req.clone());
            let t1 = ny_ts(2026, 7, 2, 9, 30);
            let t2 = ny_ts(2026, 7, 2, 9, 31);
            let t3 = ny_ts(2026, 7, 2, 9, 32);
            let out = SecurityCandlestickResponse {
                symbol: req.symbol,
                candlesticks: vec![
                    Candlestick {
                        open: "100.0".to_owned(),
                        high: "102.0".to_owned(),
                        low: "99.5".to_owned(),
                        close: "101.0".to_owned(),
                        volume: 500,
                        turnover: "50500.0".to_owned(),
                        timestamp: t1,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "100.0".to_owned(),
                        high: "102.0".to_owned(),
                        low: "99.5".to_owned(),
                        close: "101.0".to_owned(),
                        volume: 500,
                        turnover: String::new(),
                        timestamp: t1,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "101.0".to_owned(),
                        high: "103.0".to_owned(),
                        low: "100.5".to_owned(),
                        close: "102.5".to_owned(),
                        volume: 300,
                        turnover: String::new(),
                        timestamp: t2,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "102.5".to_owned(),
                        high: "104.0".to_owned(),
                        low: "102.0".to_owned(),
                        close: "103.5".to_owned(),
                        volume: 400,
                        turnover: "41400.0".to_owned(),
                        timestamp: t3,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "bad".to_owned(),
                        high: "104.0".to_owned(),
                        low: "102.0".to_owned(),
                        close: "103.5".to_owned(),
                        volume: 10,
                        turnover: "1000".to_owned(),
                        timestamp: t3 + 60,
                        trade_session: 0,
                    },
                ],
            };
            let resp = encode_response_frame(FLAG_GZIP, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryHistoryCandlestick as u8 => {
            let req = SecurityHistoryCandlestickRequest::decode(body).unwrap();
            *log.last_history_req.lock() = Some(req.clone());
            let t1 = ny_ts(2026, 7, 2, 9, 30);
            let t2 = ny_ts(2026, 7, 2, 9, 35);
            let out = SecurityCandlestickResponse {
                symbol: req.symbol,
                candlesticks: vec![
                    Candlestick {
                        open: "100".to_owned(),
                        high: "101".to_owned(),
                        low: "99".to_owned(),
                        close: "100.5".to_owned(),
                        volume: 100,
                        turnover: "10050".to_owned(),
                        timestamp: t1,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "100.5".to_owned(),
                        high: "102".to_owned(),
                        low: "100".to_owned(),
                        close: "101.5".to_owned(),
                        volume: 200,
                        turnover: "20300".to_owned(),
                        timestamp: t2,
                        trade_session: 0,
                    },
                ],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryDepth as u8 => {
            let req = SecurityRequest::decode(body).unwrap();
            let out = SecurityDepthResponse {
                symbol: req.symbol,
                bid: vec![
                    Depth {
                        position: 1,
                        price: "150.00".to_owned(),
                        volume: 100,
                        order_num: 2,
                    },
                    Depth {
                        position: 2,
                        price: "149.90".to_owned(),
                        volume: 0,
                        order_num: 0,
                    },
                    Depth {
                        position: 3,
                        price: "149.80".to_owned(),
                        volume: 50,
                        order_num: 1,
                    },
                ],
                ask: vec![
                    Depth {
                        position: 1,
                        price: "150.10".to_owned(),
                        volume: 80,
                        order_num: 1,
                    },
                    Depth {
                        position: 2,
                        price: "bad".to_owned(),
                        volume: 10,
                        order_num: 1,
                    },
                ],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryTrade as u8 => {
            let req = SecurityTradeRequest::decode(body).unwrap();
            let ts = ny_ts(2026, 7, 2, 10, 0);
            let out = SecurityTradeResponse {
                symbol: req.symbol,
                trades: vec![
                    Trade {
                        price: "150.25".to_owned(),
                        volume: 20,
                        timestamp: ts,
                        trade_type: String::new(),
                        direction: 2,
                        trade_session: 0,
                    },
                    Trade {
                        price: "150.20".to_owned(),
                        volume: 10,
                        timestamp: ts + 1,
                        trade_type: String::new(),
                        direction: 1,
                        trade_session: 0,
                    },
                    Trade {
                        price: "150.20".to_owned(),
                        volume: 0,
                        timestamp: ts + 2,
                        trade_type: String::new(),
                        direction: 0,
                        trade_session: 0,
                    },
                ],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QuerySecurityQuote as u8 => {
            let req = MultiSecurityRequest::decode(body).unwrap();
            let sym = req.symbol.first().cloned().unwrap_or_default();
            let ts = ny_ts(2026, 7, 2, 10, 0);
            let quotes = match sym.as_str() {
                "MISSING.US" => Vec::new(),
                "BADQUOTE.US" => vec![SecurityQuote {
                    symbol: sym,
                    last_done: "not-a-number".to_owned(),
                    timestamp: ts,
                    ..SecurityQuote::default()
                }],
                "EXT.US" => vec![SecurityQuote {
                    symbol: sym,
                    last_done: "150.00".to_owned(),
                    prev_close: "148.00".to_owned(),
                    open: String::new(),
                    high: "151.00".to_owned(),
                    low: "149.00".to_owned(),
                    timestamp: ts,
                    volume: 1000,
                    turnover: "150000".to_owned(),
                    trade_status: 0,
                    pre_market_quote: Some(PrePostQuote {
                        last_done: "149.50".to_owned(),
                        timestamp: ts - 100,
                        volume: 10,
                        turnover: "1495".to_owned(),
                        high: "149.50".to_owned(),
                        low: "149.00".to_owned(),
                        prev_close: "148.00".to_owned(),
                    }),
                    post_market_quote: Some(PrePostQuote {
                        last_done: "152.00".to_owned(),
                        timestamp: ts + 200,
                        volume: 200,
                        turnover: "30400".to_owned(),
                        high: "152.50".to_owned(),
                        low: "151.00".to_owned(),
                        prev_close: "150.00".to_owned(),
                    }),
                    over_night_quote: Some(PrePostQuote {
                        last_done: "153.00".to_owned(),
                        timestamp: ts + 400,
                        volume: 50,
                        turnover: "7650".to_owned(),
                        high: "153.20".to_owned(),
                        low: "152.00".to_owned(),
                        prev_close: "150.00".to_owned(),
                    }),
                }],
                _ => vec![SecurityQuote {
                    symbol: sym,
                    last_done: "150.50".to_owned(),
                    prev_close: "149.00".to_owned(),
                    open: "150.00".to_owned(),
                    high: "151.00".to_owned(),
                    low: "149.50".to_owned(),
                    timestamp: ts,
                    volume: 5000,
                    turnover: "752500".to_owned(),
                    ..SecurityQuote::default()
                }],
            };
            let out = SecurityQuoteResponse { secu_quote: quotes };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::Subscribe as u8 => {
            let req = longbridge_proto::quote::SubscribeRequest::decode(body).unwrap();
            log.subscribes
                .lock()
                .push((req.symbol.clone(), req.sub_type.clone()));
            let resp = encode_response_frame(0, cmd, req_id, 0, &[]);
            let _ = ws.send(Frame::binary(resp)).await;

            let _ = ws.send(Frame::ping(Bytes::from_static(b"hi"))).await;
            let _ = ws.send(Frame::pong(Bytes::from_static(b"ok"))).await;
            let _ = ws.send(Frame::text("note")).await;
            let _ = ws.send(Frame::binary(Bytes::from_static(&[0xFF]))).await;
            let stray_req = encode_request(1, 777, 1000, &[]).unwrap();
            let _ = ws.send(Frame::binary(stray_req)).await;

            let sym = req.symbol.first().cloned().unwrap_or_default();
            let ts1 = ny_ts(2026, 7, 2, 9, 30);
            let ts2 = ny_ts(2026, 7, 2, 9, 31);
            if req.sub_type.contains(&(SubType::Quote as i32)) {
                let wrong = PushQuote {
                    symbol: "OTHER.US".to_owned(),
                    last_done: "10".to_owned(),
                    timestamp: ts1,
                    ..PushQuote::default()
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        0,
                        QuoteCommand::PushQuoteData as u8,
                        &wrong.encode_to_vec(),
                    )))
                    .await;
                let pq = PushQuote {
                    symbol: sym.clone(),
                    sequence: 11,
                    last_done: "151.00".to_owned(),
                    open: "150.00".to_owned(),
                    high: "151.50".to_owned(),
                    low: "149.80".to_owned(),
                    timestamp: ts1,
                    volume: 1000,
                    turnover: "151000".to_owned(),
                    current_volume: 10,
                    current_turnover: "1510".to_owned(),
                    ..PushQuote::default()
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        FLAG_GZIP | FLAG_VERIFY,
                        QuoteCommand::PushQuoteData as u8,
                        &pq.encode_to_vec(),
                    )))
                    .await;
            }
            if req.sub_type.contains(&(SubType::Trade as i32)) {
                let wrong_t = PushTrade {
                    symbol: "OTHER.US".to_owned(),
                    sequence: 21,
                    trade: vec![],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        0,
                        QuoteCommand::PushTradeData as u8,
                        &wrong_t.encode_to_vec(),
                    )))
                    .await;
                let pt = PushTrade {
                    symbol: sym.clone(),
                    sequence: 22,
                    trade: vec![
                        Trade {
                            price: "bad".to_owned(),
                            volume: 1,
                            timestamp: ts1,
                            trade_type: String::new(),
                            direction: 2,
                            trade_session: 0,
                        },
                        Trade {
                            price: "151.10".to_owned(),
                            volume: 0,
                            timestamp: ts1,
                            trade_type: "M".to_owned(),
                            direction: 2,
                            trade_session: 0,
                        },
                        Trade {
                            price: "151.20".to_owned(),
                            volume: 5,
                            timestamp: ts1 + 10,
                            trade_type: String::new(),
                            direction: 2,
                            trade_session: 0,
                        },
                        Trade {
                            price: "152.00".to_owned(),
                            volume: 8,
                            timestamp: ts2,
                            trade_type: "A".to_owned(),
                            direction: 1,
                            trade_session: 0,
                        },
                    ],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        FLAG_VERIFY,
                        QuoteCommand::PushTradeData as u8,
                        &pt.encode_to_vec(),
                    )))
                    .await;
            }
            if req.sub_type.contains(&(SubType::Depth as i32)) {
                let wrong_d = PushDepth {
                    symbol: "OTHER.US".to_owned(),
                    sequence: 32,
                    bid: vec![],
                    ask: vec![],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        0,
                        QuoteCommand::PushDepthData as u8,
                        &wrong_d.encode_to_vec(),
                    )))
                    .await;
                let pd = PushDepth {
                    symbol: sym,
                    sequence: 33,
                    bid: vec![Depth {
                        position: 1,
                        price: "150.90".to_owned(),
                        volume: 40,
                        order_num: 1,
                    }],
                    ask: vec![Depth {
                        position: 1,
                        price: "151.10".to_owned(),
                        volume: 60,
                        order_num: 2,
                    }],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        FLAG_GZIP,
                        QuoteCommand::PushDepthData as u8,
                        &pd.encode_to_vec(),
                    )))
                    .await;
            }
        }
        x if x == QuoteCommand::Unsubscribe as u8 => {
            let req = longbridge_proto::quote::UnsubscribeRequest::decode(body).unwrap();
            log.unsubscribes.lock().push((req.symbol, req.sub_type));
            let resp = encode_response_frame(0, cmd, req_id, 0, &[]);
            let _ = ws.send(Frame::binary(resp)).await;
        }
        _ => {}
    }
}

async fn next_item<T>(stream: &mut data_core::DataStream<T>) -> T {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.recv())
            .await
            .unwrap()
            .unwrap()
        {
            StreamEvent::Item(item) => return item,
            StreamEvent::Status(_) | StreamEvent::GapDetected => {}
        }
    }
}

#[tokio::test]
async fn end_to_end_adapter_rpc_streams_and_lifecycle() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, venues_tx) = build_context(secrets, LongbridgeRegion::Global);

    let default_adapter = LongbridgeAdapter::default();
    assert_eq!(default_adapter.venue_id(), VenueId::Longbridge);
    assert!(default_adapter.market_feed().is_some());
    assert!(default_adapter.perp_stats().is_none());
    assert!(default_adapter.prediction_feed().is_none());
    assert!(default_adapter.hyperliquid_wallet().is_none());
    assert_eq!(
        default_adapter
            .supported_timeframes(&us_route())
            .unwrap()
            .len(),
        18
    );
    assert_eq!(
        default_adapter.supported_adjustments(&us_route()).unwrap(),
        vec![Adjustment::None, Adjustment::Forward]
    );
    assert_eq!(default_adapter.order_book_depth(&us_route()).unwrap(), 10);
    let wrong_route = VenueRoute::new_static(VenueId::Longbridge, "hk");
    assert!(default_adapter.supported_timeframes(&wrong_route).is_err());
    assert!(default_adapter.supported_adjustments(&wrong_route).is_err());
    assert!(default_adapter.order_book_depth(&wrong_route).is_err());

    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert_eq!(
        default_adapter.load_catalog(&ctx, &pre_cancel).await.err(),
        Some(MarketError::Cancelled)
    );

    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(45),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let key = ListingKey::new(us_route(), "AAPL/USD");

    assert!(matches!(
        adapter.subscribe_force_orders(&ctx, us_route()).await,
        Err(MarketError::UnsupportedCapability {
            capability: CapabilityId::ForceOrder,
            ..
        })
    ));
    assert!(matches!(
        adapter.all_tickers(&ctx, us_route()).await,
        Err(MarketError::UnsupportedCapability {
            capability: CapabilityId::AllTickers,
            ..
        })
    ));

    let latest = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: None,
                end: None,
                limit: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(latest.len(), 2);
    assert_eq!(latest[0].quote_volume, Decimal::ZERO);
    assert_eq!(latest[1].close, Decimal::new(1035, 1));
    assert_eq!(
        ws_log
            .last_candlestick_req
            .lock()
            .as_ref()
            .unwrap()
            .trade_session,
        100
    );

    assert_eq!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: ListingKey::new(us_route(), "RATELIMIT/USD"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::RateLimited)
    );

    let t_end = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 36)).unwrap();
    let hist_back = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Minute5,
                adjustment: Adjustment::Forward,
                start: None,
                end: Some(t_end),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(hist_back.len(), 2);
    let back_req = ws_log.last_history_req.lock().clone().unwrap();
    assert_eq!(
        back_req.query_type,
        HistoryCandlestickQueryType::QueryByOffset as i32
    );
    assert_eq!(back_req.adjust_type, AdjustType::ForwardAdjust as i32);
    let back_off = back_req.offset_request.unwrap();
    assert_eq!(back_off.direction, Direction::Backward as i32);
    assert_eq!(back_off.date, "20260702");
    assert_eq!(back_off.minute, "0936");

    let t_start = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 31)).unwrap();
    let hist_fwd = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Day1,
                adjustment: Adjustment::None,
                start: Some(t_start),
                end: None,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(hist_fwd.len(), 1);
    let fwd_off = ws_log
        .last_history_req
        .lock()
        .clone()
        .unwrap()
        .offset_request
        .unwrap();
    assert_eq!(fwd_off.direction, Direction::Forward as i32);
    assert_eq!(fwd_off.minute, "");

    let book_limited = adapter.order_book(&ctx, key.clone(), 1).await.unwrap();
    assert_eq!(book_limited.listing, key);
    assert_eq!(book_limited.bids.len(), 1);
    assert_eq!(book_limited.asks.len(), 1);
    let book_all = adapter.order_book(&ctx, key.clone(), 0).await.unwrap();
    assert_eq!(book_all.bids.len(), 2);

    let trades = adapter.trades(&ctx, key.clone(), 10).await.unwrap();
    assert_eq!(trades.len(), 2);
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert_eq!(trades[1].side, TradeSide::Sell);

    let ticker_reg = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ticker_reg.listing, key);
    assert_eq!(ticker_reg.last, Decimal::new(15050, 2));
    assert_eq!(ticker_reg.open, Decimal::new(15000, 2));
    let _ = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    let ticker_cached = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ticker_cached.listing, key);
    let ticker_ext = adapter
        .ticker(&ctx, ListingKey::new(us_route(), "EXT/USD"))
        .await
        .unwrap();
    assert_eq!(ticker_ext.last, Decimal::new(15300, 2));
    assert_eq!(ticker_ext.open, Decimal::new(14800, 2));
    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(us_route(), "MISSING/USD"))
            .await,
        Err(MarketError::ListingNotFound(_))
    ));
    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(us_route(), "BADQUOTE/USD"))
            .await,
        Err(MarketError::Protocol { .. })
    ));

    let mut candle_stream = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let c_first = next_item(&mut candle_stream).await;
    assert_eq!(c_first.open, Decimal::new(15100, 2));
    let c_trade = next_item(&mut candle_stream).await;
    assert_eq!(c_trade.close, Decimal::new(15120, 2));
    let c_closed = next_item(&mut candle_stream).await;
    assert!(c_closed.is_closed);
    let c_next = next_item(&mut candle_stream).await;
    assert_eq!(c_next.open, Decimal::new(15200, 2));

    let candle_stream_2 = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute5, Adjustment::Forward)
        .await
        .unwrap();
    assert_eq!(ws_log.trade_day_calls.load(Ordering::SeqCst), 1);

    let mut depth_stream = adapter
        .subscribe_order_book(&ctx, key.clone(), 5)
        .await
        .unwrap();
    let depth_upd = next_item(&mut depth_stream).await;
    assert_eq!(depth_upd.listing, key);
    assert!(depth_upd.is_snapshot);
    assert_eq!(depth_upd.first_sequence, 33);
    assert_eq!(depth_upd.bids.len(), 1);
    assert_eq!(depth_upd.asks.len(), 1);

    let mut trade_stream = adapter
        .subscribe_trades(&ctx, ListingKey::new(us_route(), "MSFT/USD"))
        .await
        .unwrap();
    let tr1 = next_item(&mut trade_stream).await;
    assert_eq!(tr1.side, TradeSide::Buy);
    let tr2 = next_item(&mut trade_stream).await;
    assert_eq!(tr2.side, TradeSide::Sell);

    let nvda_key = ListingKey::new(us_route(), "NVDA/USD");
    let mut ticker_stream = adapter
        .subscribe_ticker(&ctx, nvda_key.clone())
        .await
        .unwrap();
    let tk1 = next_item(&mut ticker_stream).await;
    assert_eq!(tk1.listing, nvda_key);
    assert_eq!(tk1.monotonic_id, Some(11));
    assert_eq!(tk1.last, Decimal::new(15100, 2));

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(ws_log.heartbeats.load(Ordering::SeqCst) >= 1);

    drop(candle_stream);
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(candle_stream_2);
    drop(depth_stream);
    drop(trade_stream);
    drop(ticker_stream);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!ws_log.unsubscribes.lock().is_empty());

    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);

    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: LongbridgeRegion::China,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 2,
    }));
    let _ = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 2);

    let _ = ctx.transport.router().update_table(ProxyTable::default());
    let _ = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 3);

    *ws_mode.lock() = WsServerMode::CorruptRpcResponses;
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter.order_book(&ctx, key.clone(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter.trades(&ctx, key.clone(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter.ticker(&ctx, key.clone()).await,
        Err(MarketError::Protocol { .. })
    ));

    *ws_mode.lock() = WsServerMode::ZeroHistoryLimit;
    let zero_lim_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    assert!(
        zero_lim_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await
            .is_ok()
    );
    let _unlimited_sub = zero_lim_adapter
        .subscribe_ticker(&ctx, key.clone())
        .await
        .unwrap();

    let bad_route_key = ListingKey::new(wrong_route.clone(), "AAPL/USD");
    let bad_sym_key = ListingKey::new(us_route(), "AAPL");
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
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
            .candles(
                &ctx,
                CandleQuery {
                    listing: bad_route_key.clone(),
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
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: bad_sym_key.clone(),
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
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: Some(UnixMillis::new(i64::MAX).unwrap()),
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(&ctx, key.clone(), TimeFrame::Second1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                bad_route_key.clone(),
                TimeFrame::Minute1,
                Adjustment::None
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .order_book(&ctx, bad_route_key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_order_book(&ctx, bad_route_key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        adapter
            .trades(&ctx, bad_route_key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_trades(&ctx, bad_route_key.clone())
            .await
            .is_err()
    );
    assert!(adapter.ticker(&ctx, bad_route_key.clone()).await.is_err());
    assert!(adapter.subscribe_ticker(&ctx, bad_route_key).await.is_err());

    *ws_mode.lock() = WsServerMode::ErrorOnRpc;
    let err_rpc_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    assert!(
        err_rpc_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute5,
                    adjustment: Adjustment::None,
                    start: None,
                    end: Some(t_end),
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .order_book(&ctx, key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .subscribe_order_book(&ctx, key.clone(), 5)
            .await
            .is_err()
    );
    assert!(err_rpc_adapter.trades(&ctx, key.clone(), 5).await.is_err());
    assert!(
        err_rpc_adapter
            .subscribe_trades(&ctx, key.clone())
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .subscribe_ticker(&ctx, key.clone())
            .await
            .is_err()
    );

    let err_sub_candles_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    *ws_mode.lock() = WsServerMode::Normal;
    let _seed_cal = err_sub_candles_adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::ErrorOnRpc;
    assert!(
        err_sub_candles_adapter
            .subscribe_candles(
                &ctx,
                ListingKey::new(us_route(), "GOOG/USD"),
                TimeFrame::Minute1,
                Adjustment::None,
            )
            .await
            .is_err()
    );

    let good_ts = ny_ts(2026, 7, 2, 10, 0);
    assert!(
        parse_candlestick(&Candlestick {
            timestamp: -1,
            ..Candlestick::default()
        })
        .is_none()
    );
    assert!(
        parse_candlestick(&Candlestick {
            timestamp: good_ts,
            open: "10".to_owned(),
            high: "bad".to_owned(),
            low: "9".to_owned(),
            close: "10".to_owned(),
            ..Candlestick::default()
        })
        .is_none()
    );
    assert!(
        parse_candlestick(&Candlestick {
            timestamp: good_ts,
            open: "10".to_owned(),
            high: "11".to_owned(),
            low: "bad".to_owned(),
            close: "10".to_owned(),
            ..Candlestick::default()
        })
        .is_none()
    );
    assert!(
        parse_candlestick(&Candlestick {
            timestamp: good_ts,
            open: "10".to_owned(),
            high: "11".to_owned(),
            low: "9".to_owned(),
            close: "bad".to_owned(),
            ..Candlestick::default()
        })
        .is_none()
    );
    assert!(
        parse_trade(
            &Trade {
                timestamp: -1,
                volume: 1,
                price: "10".to_owned(),
                ..Trade::default()
            },
            1
        )
        .is_none()
    );
    assert!(
        parse_trade(
            &Trade {
                timestamp: good_ts,
                volume: 1,
                price: "bad".to_owned(),
                ..Trade::default()
            },
            1
        )
        .is_none()
    );
    assert!(
        parse_security_quote(
            key.clone(),
            &SecurityQuote {
                timestamp: -1,
                last_done: "10".to_owned(),
                ..SecurityQuote::default()
            }
        )
        .is_none()
    );
    assert!(
        parse_push_quote(
            key.clone(),
            &PushQuote {
                timestamp: -1,
                last_done: "10".to_owned(),
                ..PushQuote::default()
            }
        )
        .is_none()
    );
    assert!(
        parse_push_quote(
            key.clone(),
            &PushQuote {
                timestamp: good_ts,
                last_done: "bad".to_owned(),
                ..PushQuote::default()
            }
        )
        .is_none()
    );

    *ws_mode.lock() = WsServerMode::CorruptCalendar;
    let bad_cal_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    assert!(matches!(
        bad_cal_adapter
            .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
            .await,
        Err(MarketError::Protocol { .. })
    ));

    *ws_mode.lock() = WsServerMode::LimitOneSub;
    let lim_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let _s1 = lim_adapter
        .subscribe_ticker(&ctx, ListingKey::new(us_route(), "AAPL/USD"))
        .await
        .unwrap();
    assert!(matches!(
        lim_adapter
            .subscribe_ticker(&ctx, ListingKey::new(us_route(), "MSFT/USD"))
            .await,
        Err(MarketError::RateLimited)
    ));
}

#[tokio::test]
async fn handshake_and_session_edge_and_failure_cases() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::HandshakeAuthFail));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let base_ep = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(500),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_millis(80),
    };
    let key = ListingKey::new(us_route(), "AAPL/USD");

    type ErrPred = fn(&MarketError) -> bool;
    let handshake_cases: &[(WsServerMode, ErrPred)] = &[
        (WsServerMode::HandshakeAuthFail, |e| {
            matches!(e, MarketError::CredentialsRequired(VenueId::Longbridge))
        }),
        (WsServerMode::HandshakeAuthBadProto, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeAuthOverLimit, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeProfileError, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeProfileEmptyUs, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeProfileBadProto, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeBadFrame, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeClosePush, |e| {
            matches!(e, MarketError::Network { .. })
        }),
        (WsServerMode::HandshakeDisconnect, |e| {
            matches!(e, MarketError::Network { .. })
        }),
        (WsServerMode::HandshakeHang, |e| {
            matches!(e, MarketError::Timeout)
        }),
    ];
    for &(mode, pred) in handshake_cases {
        *ws_mode.lock() = mode;
        let adapter = LongbridgeAdapter::with_endpoints(base_ep.clone());
        let err = adapter.ticker(&ctx, key.clone()).await.err().unwrap();
        assert!(pred(&err), "unexpected handshake err: {err:?}");
    }

    let (ctx_no_secrets, _) = build_context(
        Arc::new(InMemorySecretStore::new()),
        LongbridgeRegion::Global,
    );
    assert_eq!(
        QuoteSession::connect(
            &ctx_no_secrets,
            &base_ep,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    http_state.lock().token_status = StatusCode::UNAUTHORIZED;
    assert_eq!(
        QuoteSession::connect(
            &ctx,
            &base_ep,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    http_state.lock().token_status = StatusCode::OK;
    assert!(matches!(
        QuoteSession::connect(
            &ctx,
            &LongbridgeEndpoints {
                ws_origin: SmolStr::new_static(":::bad"),
                ..base_ep.clone()
            },
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);
    assert!(matches!(
        QuoteSession::connect(
            &ctx,
            &LongbridgeEndpoints {
                ws_origin: SmolStr::new(format!("ws://{dead_addr}/v2")),
                ..base_ep.clone()
            },
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await,
        Err(MarketError::Network { .. })
    ));

    let mut raw_ws = ctx
        .transport
        .ws_pool()
        .connect(
            ctx.transport.router(),
            ctx.transport.lifecycle(),
            &crate::endpoints::longbridge_route_key(),
            base_ep.quote_ws_url().unwrap(),
            http::HeaderMap::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let pre_cancelled_hs = CancellationToken::new();
    pre_cancelled_hs.cancel();
    assert_eq!(
        handshake_rpc(
            &mut raw_ws,
            ControlCommand::CmdAuth as u8,
            1,
            &[],
            Duration::from_secs(1),
            &pre_cancelled_hs,
        )
        .await,
        Err(MarketError::Cancelled)
    );
    raw_ws.close().await;

    *ws_mode.lock() = WsServerMode::SlowRateLimitProfile;
    let sess_rl = QuoteSession::connect(
        &ctx,
        &base_ep,
        1,
        LongbridgeRegion::Global,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let _ = sess_rl
        .rpc(
            QuoteCommand::QuerySecurityQuote as u8,
            &MultiSecurityRequest {
                symbol: vec!["AAPL.US".to_owned()],
            }
            .encode_to_vec(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let rl_cancel = CancellationToken::new();
    let rl_cancel_t = rl_cancel.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            rl_cancel_t.cancel();
        });
    assert_eq!(
        sess_rl
            .rpc(QuoteCommand::QuerySecurityQuote as u8, &[], &rl_cancel)
            .await,
        Err(MarketError::Cancelled)
    );
    let oversized = vec![0u8; MAX_BODY_BYTES + 1];
    assert!(matches!(
        sess_rl
            .rpc(
                QuoteCommand::QueryCandlestick as u8,
                &oversized,
                &CancellationToken::new(),
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    sess_rl.close();

    *ws_mode.lock() = WsServerMode::HandshakeHang;
    let cancel_hs = CancellationToken::new();
    let cancel_hs_trigger = cancel_hs.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel_hs_trigger.cancel();
        });
    assert_eq!(
        QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel_hs)
            .await
            .err(),
        Some(MarketError::Cancelled)
    );

    *ws_mode.lock() = WsServerMode::Normal;
    let cancel = CancellationToken::new();
    let sess_close_push =
        QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel)
            .await
            .unwrap();
    let (mut rx_push, _g_push) = sess_close_push
        .subscribe_push(
            SmolStr::new_static("AAPL.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::ClosePushOnRpc;
    assert!(matches!(
        sess_close_push
            .rpc(QuoteCommand::QuerySecurityQuote as u8, &[], &cancel)
            .await,
        Err(MarketError::Network { .. })
    ));
    tokio::time::sleep(Duration::from_millis(20)).await;
    while rx_push.recv().await.is_some() {}
    assert_eq!(
        sess_close_push
            .rpc(QuoteCommand::QuerySecurityQuote as u8, &[], &cancel)
            .await,
        Err(MarketError::ServiceClosed)
    );
    assert!(matches!(
        sess_close_push
            .subscribe_push(
                SmolStr::new_static("AAPL.US"),
                vec![SubType::Quote as i32],
                vec![QuoteCommand::PushQuoteData as u8],
                &cancel,
            )
            .await,
        Err(MarketError::ServiceClosed)
    ));

    *ws_mode.lock() = WsServerMode::Normal;
    let adapter_disc = LongbridgeAdapter::with_endpoints(base_ep.clone());
    let mut s_candles = adapter_disc
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut s_book = adapter_disc
        .subscribe_order_book(&ctx, key.clone(), 5)
        .await
        .unwrap();
    let mut s_trades = adapter_disc
        .subscribe_trades(&ctx, key.clone())
        .await
        .unwrap();
    let mut s_ticker = adapter_disc
        .subscribe_ticker(&ctx, key.clone())
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::DisconnectOnRpc;
    assert!(matches!(
        adapter_disc.ticker(&ctx, key.clone()).await,
        Err(MarketError::Network { .. })
    ));
    for stream_closed in [
        wait_closed(&mut s_candles).await,
        wait_closed(&mut s_book).await,
        wait_closed(&mut s_trades).await,
        wait_closed(&mut s_ticker).await,
    ] {
        assert_eq!(stream_closed, StreamCloseReason::Disconnected);
    }

    *ws_mode.lock() = WsServerMode::Normal;
    let short_live_ep = LongbridgeEndpoints {
        liveness_timeout: Duration::from_millis(60),
        rpc_timeout: Duration::from_millis(200),
        ..base_ep.clone()
    };
    let sess_live =
        QuoteSession::connect(&ctx, &short_live_ep, 1, LongbridgeRegion::Global, &cancel)
            .await
            .unwrap();
    *ws_mode.lock() = WsServerMode::HangOnRpc;
    assert_eq!(
        sess_live
            .rpc(QuoteCommand::QuerySecurityQuote as u8, &[], &cancel)
            .await,
        Err(MarketError::Timeout)
    );

    *ws_mode.lock() = WsServerMode::Normal;
    let sess_rpc_to = QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::HangOnRpc;
    assert_eq!(
        sess_rpc_to
            .rpc(QuoteCommand::QuerySecurityQuote as u8, &[], &cancel)
            .await,
        Err(MarketError::Timeout)
    );

    let rpc_cancel = CancellationToken::new();
    let rpc_cancel_trigger = rpc_cancel.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            rpc_cancel_trigger.cancel();
        });
    assert_eq!(
        sess_rpc_to
            .rpc(QuoteCommand::QuerySecurityQuote as u8, &[], &rpc_cancel)
            .await,
        Err(MarketError::Cancelled)
    );
    sess_rpc_to.close();

    let (ctx_shut, _) = build_context(populated_secrets("").await, LongbridgeRegion::Global);
    *ws_mode.lock() = WsServerMode::HandshakeHang;
    let hub_lc = Arc::clone(ctx_shut.transport.lifecycle());
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            hub_lc.cancel();
        });
    assert_eq!(
        QuoteSession::connect(
            &ctx_shut,
            &base_ep,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .err(),
        Some(MarketError::Cancelled)
    );
}

async fn wait_closed<T>(stream: &mut data_core::DataStream<T>) -> StreamCloseReason {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.recv())
            .await
            .unwrap()
        {
            Some(StreamEvent::Status(StreamState::Closed(reason))) => return reason,
            Some(_) => {}
            None => panic!("stream ended without closed status"),
        }
    }
}
