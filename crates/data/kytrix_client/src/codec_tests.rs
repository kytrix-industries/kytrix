use data_core::{address::SolanaAddress, time::UnixMillis};
use kytrix_model::{
    domains::{
        CalendarDate, CalendarImportance, EtfAsset, NewsEvent, NewsKind, NewsSource, ShippingArea,
        WalletChain, XFeedEvent, XMedia, XPostReference, XSelectionStatus,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
    session::{OAuthProvider, PlanCode},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::{
    wire::{
        codec::encode_server_frame_into,
        schema::{self as wire, MAX_SERVER_WS_FRAME_BYTES, MAX_X_POSTS_LIMIT},
    },
    ws::{
        codec::{
            DecodedAuthChallenge, DecodedPushEvent, MAX_X_MEDIA_DIMENSION, decode_auth_challenge,
            decode_crypto_etf, decode_economic_calendar, decode_error_code, decode_fear_and_greed,
            decode_market_index_quote, decode_market_indices_catalog, decode_news_event,
            decode_news_item, decode_pentagon_pizza_index, decode_push_event, decode_server_frame,
            decode_session_state, decode_shipping_area, decode_shipping_update, decode_topic,
            decode_topic_error, decode_wallet_selections, decode_wallet_transfer,
            decode_x_feed_event, decode_x_post, decode_x_posts_batch, decode_x_selections,
            decode_x_user_profile, decode_x_user_profiles, encode_shipping_area, encode_topic,
            is_canonical_solana_address, normalize_wallet_address, validate_decimal_uint_bound,
            validate_http_or_https_url, validate_https_url, validate_index_code,
            validate_media_dims, validate_x_posts_limit, validate_x_search_query,
            validate_x_user_id_num,
        },
        protocol::{
            DEFAULT_MAX_PENDING_RPCS, DEFAULT_STREAM_CAPACITY, ExternalRpc, KytrixClientConfig,
            RequestIdGen, RpcFailure, SubscriptionTopic, decode_reauthenticate_response,
            decode_set_subscriptions_response, encode_reauthenticate, encode_set_subscriptions,
        },
    },
};

fn valid_evm() -> String {
    "0x0123456789abcdef0123456789abcdef01234567".to_owned()
}

fn valid_sol() -> String {
    SolanaAddress::from_bytes([7u8; 32]).to_base58().to_string()
}

fn sample_wire_profile(id: u64, username: &str) -> wire::XUserProfile {
    wire::XUserProfile {
        x_user_id: id,
        username: username.to_owned(),
        display_name: "Name".to_owned(),
        avatar_url: "https://pbs.twimg.com/a.jpg".to_owned(),
        verified: true,
        revision: 3,
        description: "desc".to_owned(),
        followers_count: 100,
        following_count: 10,
        protected: false,
    }
}

fn sample_wire_content(post_id: u64, x_user_id: u64) -> wire::XPostContent {
    wire::XPostContent {
        post_id,
        timestamp_ms: 1_700_000_000_000,
        x_user_id,
        text_segments: vec![wire::XTextSegment {
            text: "hi".to_owned(),
            url: Some("https://example.com/a".to_owned()),
        }],
        media: Vec::new(),
    }
}

#[test]
fn protocol_config_ids_and_error_codes() {
    let cfg = KytrixClientConfig::default();
    assert_eq!(cfg.max_pending_rpcs, DEFAULT_MAX_PENDING_RPCS);
    assert_eq!(cfg.stream_capacity, DEFAULT_STREAM_CAPACITY);

    let mut id_gen = RequestIdGen::new();
    assert_eq!(id_gen.next_id(), 1);
    assert_eq!(id_gen.next_id(), 2);
    let mut wrap_gen = RequestIdGen::starting_at(u32::MAX);
    assert_eq!(wrap_gen.next_id(), u32::MAX);
    assert_eq!(wrap_gen.next_id(), 1);

    let all_codes = [
        wire::ErrorCode::Unauthorized,
        wire::ErrorCode::InvalidInput,
        wire::ErrorCode::FeatureNotEntitled,
        wire::ErrorCode::QuotaExceeded,
        wire::ErrorCode::NotFound,
        wire::ErrorCode::Conflict,
        wire::ErrorCode::RateLimited,
        wire::ErrorCode::UpstreamUnavailable,
        wire::ErrorCode::Timeout,
        wire::ErrorCode::Internal,
    ];
    for code in all_codes {
        let failure = decode_error_code(code);
        let _ = failure.clone().into_kytrix_error();
        let _: MutationOutcome<()> = failure.into_mutation_outcome();
        let _ = decode_topic_error(code);
    }

    assert_eq!(
        RpcFailure::Unknown(MutationUnknown::Timeout).into_kytrix_error(),
        KytrixError::Timeout
    );
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Disconnected).into_kytrix_error(),
        KytrixError::Network { .. }
    ));
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Read).into_kytrix_error(),
        KytrixError::Network { .. }
    ));
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Write).into_kytrix_error(),
        KytrixError::Network { .. }
    ));
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Protocol).into_kytrix_error(),
        KytrixError::Protocol { .. }
    ));
    assert_eq!(
        RpcFailure::Unknown(MutationUnknown::RouteChanged).into_kytrix_error(),
        KytrixError::RouteChanged
    );
    assert_eq!(
        RpcFailure::Unknown(MutationUnknown::Authentication).into_kytrix_error(),
        KytrixError::Authentication
    );
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::ServerUnknown).into_kytrix_error(),
        KytrixError::Protocol { .. }
    ));
}

#[test]
fn server_frame_decode_errors_and_auth_challenge() {
    let mut buf = bitcode::Buffer::new();
    let oversized = vec![0u8; MAX_SERVER_WS_FRAME_BYTES + 1];
    assert!(decode_server_frame(&oversized, &mut buf).is_err());
    assert!(decode_server_frame(&[0xFF, 0x00, 0xAA], &mut buf).is_err());

    let bad_field_frame = wire::ServerFrame::Response {
        id: 0,
        result: Ok(wire::ResponsePayload::Ack),
    };
    let bad_field_bytes = encode_server_frame_into(&bad_field_frame, &mut buf);
    assert!(decode_server_frame(&bad_field_bytes, &mut buf).is_err());

    let valid_frame = wire::ServerFrame::AuthChallenge {
        nonce: "nonce-123".to_owned(),
        expires_at_ms: 2_000_000,
    };
    let valid_bytes = encode_server_frame_into(&valid_frame, &mut buf);
    assert_eq!(
        decode_server_frame(&valid_bytes, &mut buf).unwrap(),
        valid_frame
    );

    assert_eq!(
        decode_auth_challenge("nonce-abc".to_owned(), 2_000_000, 1_900).unwrap(),
        DecodedAuthChallenge {
            nonce: SmolStr::new_static("nonce-abc"),
            expires_at_ms: 2_000_000,
        }
    );
    assert!(decode_auth_challenge(String::new(), 2_000_000, 1_900).is_err());
    assert!(decode_auth_challenge("bad space".to_owned(), 2_000_000, 1_900).is_err());
    assert!(decode_auth_challenge("nonce".to_owned(), 1_900_000, 1_900).is_err());
}

#[test]
fn session_state_and_topic_mappings() {
    let ss = wire::SessionState {
        revision: 7,
        identity: wire::AccountIdentity {
            user_id: "11111111-2222-3333-4444-555555555555".to_owned(),
            display_name: "Alice".to_owned(),
            plan: wire::PlanCode::Pro,
            identities: vec![
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Google,
                    display_handle: Some("alice@gmail.com".to_owned()),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::GitHub,
                    display_handle: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Microsoft,
                    display_handle: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Telegram,
                    display_handle: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Discord,
                    display_handle: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::X,
                    display_handle: Some("alice_x".to_owned()),
                },
            ],
        },
        features: wire::PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: 25,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 50,
        },
        next_change_at_ms: Some(1_800_000_000_000),
    };
    let (identity, entitlements) = decode_session_state(ss.clone()).unwrap();
    assert_eq!(identity.plan, PlanCode::Pro);
    assert_eq!(identity.identities.len(), 6);
    assert_eq!(identity.identities[0].provider, OAuthProvider::Google);
    assert_eq!(entitlements.revision, 7);
    assert_eq!(
        entitlements.next_change_at,
        UnixMillis::new(1_800_000_000_000)
    );

    let mut bad_uuid = ss.clone();
    bad_uuid.identity.user_id = "BAD".to_owned();
    assert!(decode_session_state(bad_uuid).is_err());

    let mut bad_name = ss.clone();
    bad_name.identity.display_name = "  \n ".to_owned();
    assert!(decode_session_state(bad_name).is_err());

    let mut bad_handle = ss.clone();
    bad_handle.identity.identities[0].display_handle = Some("bad\x07".to_owned());
    assert!(decode_session_state(bad_handle).is_err());

    let mut neg_next = ss;
    neg_next.next_change_at_ms = Some(-1);
    assert!(decode_session_state(neg_next).is_err());

    let topics = [
        SubscriptionTopic::News,
        SubscriptionTopic::MarketIndicesCatalog,
        SubscriptionTopic::MarketIndex(SmolStr::new_static("SPX")),
        SubscriptionTopic::CryptoEtf,
        SubscriptionTopic::EconomicCalendar,
        SubscriptionTopic::FearAndGreed,
        SubscriptionTopic::PentagonPizzaIndex,
        SubscriptionTopic::ShippingChokepoints(ShippingArea::Hormuz),
        SubscriptionTopic::EthereumWallet,
        SubscriptionTopic::SolanaWallet,
        SubscriptionTopic::XFeed,
    ];
    for topic in topics {
        let encoded = encode_topic(&topic);
        let decoded = decode_topic(encoded).unwrap();
        assert_eq!(decoded, topic);
    }
    assert!(decode_topic(wire::Topic::MarketIndex("bad code".to_owned())).is_err());
    assert_eq!(
        decode_shipping_area(encode_shipping_area(ShippingArea::Hormuz)),
        ShippingArea::Hormuz
    );
}

#[test]
fn domain_push_events_and_validation() {
    let news = wire::PushEvent::News(wire::NewsEvent::Snapshot(vec![wire::NewsItem {
        id: "n1".to_owned(),
        kind: wire::NewsKind::Crypto,
        source: wire::NewsSource::Telegram,
        channel: Some("chan".to_owned()),
        title: Some("Title".to_owned()),
        content: "Body".to_owned(),
        url: Some("https://t.me/chan/1".to_owned()),
        published_at_ms: 1_700_000_000_000,
    }]));
    let DecodedPushEvent::News(NewsEvent::Snapshot(items)) = decode_push_event(news).unwrap()
    else {
        panic!("expected news snapshot");
    };
    assert_eq!(items[0].kind, NewsKind::Crypto);
    assert_eq!(items[0].source, NewsSource::Telegram);

    let single_news = decode_news_event(wire::NewsEvent::Item(wire::NewsItem {
        id: "n2".to_owned(),
        kind: wire::NewsKind::Political,
        source: wire::NewsSource::FinancialJuice,
        channel: None,
        title: None,
        content: "Macro".to_owned(),
        url: None,
        published_at_ms: 1_700_000_001_000,
    }))
    .unwrap();
    assert!(matches!(single_news, NewsEvent::Item(_)));
    assert!(
        decode_news_item(wire::NewsItem {
            id: "n3".to_owned(),
            kind: wire::NewsKind::General,
            source: wire::NewsSource::Telegram,
            channel: None,
            title: None,
            content: "x".to_owned(),
            url: Some("javascript:alert(1)".to_owned()),
            published_at_ms: 1000,
        })
        .is_err()
    );

    let cat = decode_push_event(wire::PushEvent::MarketIndicesCatalog(
        wire::MarketIndicesCatalog {
            revision: 3,
            categories: vec![wire::MarketIndexCategory {
                code: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "US".to_owned(),
                    zh: "美国".to_owned(),
                },
            }],
            indices: vec![wire::MarketIndexDefinition {
                code: "SPX".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "S&P 500".to_owned(),
                    zh: "标普500".to_owned(),
                },
            }],
        },
    ))
    .unwrap();
    assert!(matches!(cat, DecodedPushEvent::MarketIndicesCatalog(_)));
    assert!(
        decode_market_indices_catalog(wire::MarketIndicesCatalog {
            revision: 1,
            categories: Vec::new(),
            indices: vec![wire::MarketIndexDefinition {
                code: "bad code".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "x".to_owned(),
                    zh: "x".to_owned(),
                },
            }],
        })
        .is_err()
    );

    let q = decode_push_event(wire::PushEvent::MarketIndexQuote(wire::MarketIndexQuote {
        code: "SPX".to_owned(),
        last_price: 5123.45,
        open_price: 5100.0,
        high_price: 5130.0,
        low_price: 5090.0,
        prev_close_price: 5095.0,
        change_pct: 0.558,
        is_trading: true,
        timestamp_ms: 1_700_000_000_000,
    }))
    .unwrap();
    assert!(matches!(q, DecodedPushEvent::MarketIndexQuote(_)));
    assert!(
        decode_market_index_quote(wire::MarketIndexQuote {
            code: "SPX".to_owned(),
            last_price: f64::NAN,
            open_price: 1.0,
            high_price: 1.0,
            low_price: 1.0,
            prev_close_price: 1.0,
            change_pct: 0.0,
            is_trading: false,
            timestamp_ms: 1000,
        })
        .is_err()
    );

    let etf = decode_push_event(wire::PushEvent::CryptoEtf(wire::CryptoEtfSnapshot {
        assets: vec![
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned(), "FBTC".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: wire::CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    values: vec![Some(123.45), None],
                    total: Some(123.45),
                }],
            },
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Eth,
                tickers: vec!["ETHA".to_owned()],
                rows: Vec::new(),
            },
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Sol,
                tickers: Vec::new(),
                rows: Vec::new(),
            },
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Hype,
                tickers: Vec::new(),
                rows: Vec::new(),
            },
        ],
        updated_at_ms: 1_700_000_000_000,
    }))
    .unwrap();
    let DecodedPushEvent::CryptoEtf(decoded_etf) = etf else {
        panic!("expected etf");
    };
    assert_eq!(decoded_etf.assets[0].asset, EtfAsset::Btc);
    assert_eq!(
        decoded_etf.assets[0].rows[0].date,
        CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        }
    );
    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: wire::CalendarDate {
                        year: 2026,
                        month: 1,
                        day: 1,
                    },
                    values: vec![],
                    total: None,
                }],
            }],
            updated_at_ms: 1000,
        })
        .is_err()
    );
    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: wire::CalendarDate {
                        year: 2026,
                        month: 1,
                        day: 1,
                    },
                    values: vec![Some(f64::INFINITY)],
                    total: None,
                }],
            }],
            updated_at_ms: 1000,
        })
        .is_err()
    );

    let cal = decode_push_event(wire::PushEvent::EconomicCalendar(
        wire::EconomicCalendarSnapshot {
            events: vec![wire::CalendarEvent {
                date: wire::CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 19,
                },
                seconds_of_day: Some(45_000),
                country_code: "US".to_owned(),
                name: "CPI".to_owned(),
                importance: wire::CalendarImportance::High,
                reference: Some("Nov".to_owned()),
                actual: Some("3.1%".to_owned()),
                forecast: Some("3.0%".to_owned()),
                previous: Some("2.9%".to_owned()),
            }],
            updated_at_ms: 1_700_000_000_000,
        },
    ))
    .unwrap();
    let DecodedPushEvent::EconomicCalendar(cal) = cal else {
        panic!("expected calendar");
    };
    assert_eq!(cal.events[0].importance, CalendarImportance::High);
    assert!(
        decode_economic_calendar(wire::EconomicCalendarSnapshot {
            events: Vec::new(),
            updated_at_ms: -5,
        })
        .is_err()
    );

    let fg = decode_push_event(wire::PushEvent::FearAndGreed(wire::FearAndGreedSnapshot {
        current: 55,
        yesterday: Some(wire::FearAndGreedPoint {
            date: wire::CalendarDate {
                year: 2026,
                month: 12,
                day: 18,
            },
            score: 52,
        }),
        last_week: None,
        last_month: None,
        last_year: None,
        yearly_high: None,
        yearly_low: None,
        updated_at_ms: 1_700_000_000_000,
    }))
    .unwrap();
    assert!(matches!(fg, DecodedPushEvent::FearAndGreed(_)));
    assert!(
        decode_fear_and_greed(wire::FearAndGreedSnapshot {
            current: 0,
            yesterday: None,
            last_week: None,
            last_month: None,
            last_year: None,
            yearly_high: None,
            yearly_low: None,
            updated_at_ms: -1,
        })
        .is_err()
    );

    let pizza = decode_push_event(wire::PushEvent::PentagonPizzaIndex(
        wire::PentagonPizzaIndexSnapshot {
            defcon_level: 3,
            observed_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_001_000,
        },
    ))
    .unwrap();
    assert!(matches!(pizza, DecodedPushEvent::PentagonPizzaIndex(_)));
    assert!(
        decode_pentagon_pizza_index(wire::PentagonPizzaIndexSnapshot {
            defcon_level: 3,
            observed_at_ms: -1,
            updated_at_ms: 1000,
        })
        .is_err()
    );

    let ship = decode_push_event(wire::PushEvent::ShippingChokepoints(wire::ShippingUpdate {
        area: wire::ShippingArea::Hormuz,
        epoch: 1,
        seq: 1,
        base_seq: 0,
        keyframe: true,
        ships: vec![wire::ShippingShip {
            mmsi: 123_456_789,
            name: "EVER".to_owned(),
            ship_type: 70,
            flag: Some("PA".to_owned()),
            destination: Some("DXB".to_owned()),
            imo: Some(9_000_001),
            callsign: Some("CALL".to_owned()),
            length_m: Some(250),
            width_m: Some(32),
            static_updated_at_ms: 1_700_000_000_000,
        }],
        positions: vec![wire::ShippingPosition {
            mmsi: 123_456_789,
            lat_microdeg: 26_500_000,
            lon_microdeg: 56_200_000,
            heading: Some(90),
            updated_at_ms: 1_700_000_000_000,
        }],
        removed: Vec::new(),
        timestamp_ms: 1_700_000_000_000,
    }))
    .unwrap();
    assert!(matches!(ship, DecodedPushEvent::ShippingChokepoints(_)));
    assert!(
        decode_shipping_update(wire::ShippingUpdate {
            area: wire::ShippingArea::Hormuz,
            epoch: 1,
            seq: 1,
            base_seq: 0,
            keyframe: true,
            ships: Vec::new(),
            positions: Vec::new(),
            removed: Vec::new(),
            timestamp_ms: -1,
        })
        .is_err()
    );
}

#[test]
fn wallet_and_x_decoders() {
    let evm = valid_evm();
    let sol = valid_sol();
    let eth_sels = decode_wallet_selections(
        WalletChain::Ethereum,
        vec![
            wire::WalletSelection {
                address: evm.to_uppercase(),
                created_at_ms: 1000,
            },
            wire::WalletSelection {
                address: "0xabcdef0123456789abcdef0123456789abcdef01".to_owned(),
                created_at_ms: 2000,
            },
        ],
    )
    .unwrap();
    assert_eq!(eth_sels.len(), 2);
    assert_eq!(eth_sels[0].created_at_ms, UnixMillis::new(2000).unwrap());

    assert!(
        decode_wallet_selections(
            WalletChain::Solana,
            vec![wire::WalletSelection {
                address: "not-solana".to_owned(),
                created_at_ms: 1000,
            }],
        )
        .is_err()
    );

    let wt = decode_push_event(wire::PushEvent::WalletTransfer(wire::WalletTransfer {
        chain: wire::WalletChain::Solana,
        event_id: "ev-1".to_owned(),
        tx_hash: "sig-1".to_owned(),
        from_address: None,
        to_address: Some(sol.clone()),
        amount: "12.5".to_owned(),
        token_symbol: "SOL".to_owned(),
        timestamp_ms: 1_700_000_000_000,
    }))
    .unwrap();
    assert!(matches!(wt, DecodedPushEvent::WalletTransfer(_)));
    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Ethereum,
            event_id: "ev-bad".to_owned(),
            tx_hash: "0x1".to_owned(),
            from_address: Some("bad-addr".to_owned()),
            to_address: Some(evm),
            amount: "1".to_owned(),
            token_symbol: "ETH".to_owned(),
            timestamp_ms: 1000,
        })
        .is_err()
    );
    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Solana,
            event_id: "ev-bad-amt".to_owned(),
            tx_hash: "sig".to_owned(),
            from_address: Some(sol),
            to_address: None,
            amount: "99999999999999999999999999".to_owned(),
            token_symbol: "SOL".to_owned(),
            timestamp_ms: 1000,
        })
        .is_err()
    );

    let x_post = wire::XPost {
        content: wire::XPostContent {
            post_id: 200,
            timestamp_ms: 1_700_000_000_000,
            x_user_id: 10,
            text_segments: vec![wire::XTextSegment {
                text: "look".to_owned(),
                url: Some("https://example.com".to_owned()),
            }],
            media: vec![
                wire::XMedia::Image {
                    image_url: "https://pbs.twimg.com/img.jpg".to_owned(),
                    width: 800,
                    height: 600,
                },
                wire::XMedia::Video {
                    playback_url: "https://video.twimg.com/v.mp4".to_owned(),
                    thumbnail_url: "https://pbs.twimg.com/thumb.jpg".to_owned(),
                    width: 1280,
                    height: 720,
                },
                wire::XMedia::Gif {
                    animation_url: "https://video.twimg.com/g.mp4".to_owned(),
                    image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
                    width: 0,
                    height: 0,
                },
            ],
        },
        reference: Some(wire::XPostReference::Repost(wire::XRepostedPost {
            content: sample_wire_content(199, 20),
            quote: Some(sample_wire_content(198, 30)),
        })),
    };
    let decoded_post = decode_x_post(x_post).unwrap();
    assert!(matches!(
        decoded_post.reference,
        Some(XPostReference::Repost(_))
    ));
    assert_eq!(decoded_post.content.media.len(), 3);
    assert!(matches!(
        decoded_post.content.media[0],
        XMedia::Image { .. }
    ));

    let quote_post = decode_x_post(wire::XPost {
        content: sample_wire_content(201, 10),
        reference: Some(wire::XPostReference::Quote(sample_wire_content(200, 20))),
    })
    .unwrap();
    assert!(matches!(
        quote_post.reference,
        Some(XPostReference::Quote(_))
    ));

    let batch = decode_x_posts_batch(wire::XPostsBatch {
        posts: vec![wire::XPost {
            content: sample_wire_content(202, 10),
            reference: None,
        }],
        profiles: vec![sample_wire_profile(10, "alice")],
    })
    .unwrap();
    assert_eq!(batch.posts.len(), 1);
    assert_eq!(batch.profiles.len(), 1);

    let x_feed_post = decode_push_event(wire::PushEvent::XFeed(wire::XFeedEvent::Post {
        post: wire::XPost {
            content: sample_wire_content(203, 10),
            reference: None,
        },
        profiles: vec![sample_wire_profile(10, "alice")],
    }))
    .unwrap();
    assert!(matches!(
        x_feed_post,
        DecodedPushEvent::XFeed(XFeedEvent::Post { .. })
    ));
    let x_feed_prof =
        decode_x_feed_event(wire::XFeedEvent::Profile(sample_wire_profile(10, "a"))).unwrap();
    assert!(matches!(x_feed_prof, XFeedEvent::Profile(_)));

    let sels = decode_x_selections(vec![
        wire::XSelection {
            x_user_id: 10,
            status: wire::XSelectionStatus::Pending,
            created_at_ms: 1000,
            updated_at_ms: 2000,
            profile: None,
        },
        wire::XSelection {
            x_user_id: 11,
            status: wire::XSelectionStatus::Paused,
            created_at_ms: 1000,
            updated_at_ms: 2000,
            profile: Some(sample_wire_profile(11, "bob")),
        },
    ])
    .unwrap();
    assert_eq!(sels[0].status, XSelectionStatus::Pending);
    assert_eq!(sels[1].status, XSelectionStatus::Paused);

    let mut bad_prof = sample_wire_profile(10, "alice");
    bad_prof.avatar_url = "ftp://bad".to_owned();
    assert!(decode_x_user_profile(bad_prof).is_err());
    assert!(decode_x_user_profiles(vec![sample_wire_profile(10, "alice")]).is_ok());

    let mut bad_media = sample_wire_content(1, 1);
    bad_media.media.push(wire::XMedia::Image {
        image_url: "http://not-https.example/a.jpg".to_owned(),
        width: 100,
        height: 100,
    });
    assert!(
        decode_x_post(wire::XPost {
            content: bad_media,
            reference: None,
        })
        .is_err()
    );

    let mut bad_seg = sample_wire_content(1, 1);
    bad_seg.text_segments[0].url = Some("javascript:void(0)".to_owned());
    assert!(
        decode_x_post(wire::XPost {
            content: bad_seg,
            reference: None,
        })
        .is_err()
    );
}

#[test]
fn validators_and_rpc_waiter_paths() {
    assert_eq!(validate_index_code("SPX").unwrap(), "SPX");
    assert!(validate_index_code("").is_err());
    assert!(validate_index_code("bad code").is_err());
    assert_eq!(validate_x_search_query("  alice  ").unwrap(), "alice");
    assert!(validate_x_search_query("   ").is_err());
    assert!(validate_x_search_query("bad\nquery").is_err());
    assert_eq!(validate_x_user_id_num(1).unwrap(), 1);
    assert!(validate_x_user_id_num(0).is_err());
    assert!(validate_x_user_id_num(u64::MAX).is_err());
    assert_eq!(validate_x_posts_limit(None).unwrap(), None);
    assert_eq!(
        validate_x_posts_limit(Some(MAX_X_POSTS_LIMIT)).unwrap(),
        Some(MAX_X_POSTS_LIMIT)
    );
    assert!(validate_x_posts_limit(Some(0)).is_err());
    assert!(validate_x_posts_limit(Some(MAX_X_POSTS_LIMIT + 1)).is_err());

    assert!(normalize_wallet_address(WalletChain::Ethereum, &valid_evm()).is_ok());
    assert!(normalize_wallet_address(WalletChain::Ethereum, "0xbad").is_err());
    assert!(normalize_wallet_address(WalletChain::Solana, &valid_sol()).is_ok());
    assert!(normalize_wallet_address(WalletChain::Solana, "bad").is_err());
    assert!(is_canonical_solana_address(&valid_sol()));

    assert!(validate_decimal_uint_bound("0", "10"));
    assert!(validate_decimal_uint_bound("10.00", "10"));
    assert!(!validate_decimal_uint_bound("10.01", "10"));
    assert!(!validate_decimal_uint_bound("01", "10"));
    assert!(!validate_decimal_uint_bound("1.", "10"));
    assert!(!validate_decimal_uint_bound("", "10"));
    assert!(!validate_decimal_uint_bound("100", "10"));

    assert!(validate_media_dims(0, 0));
    assert!(!validate_media_dims(0, 100));
    assert!(!validate_media_dims(MAX_X_MEDIA_DIMENSION + 1, 10));
    assert!(!validate_media_dims(12_000, 12_000));

    assert!(validate_https_url("https://example.com/a"));
    assert!(!validate_https_url("http://example.com/a"));
    assert!(!validate_https_url("https://user@example.com/a"));
    assert!(!validate_https_url("not a url"));
    assert!(validate_http_or_https_url("http://example.com/a"));
    assert!(!validate_http_or_https_url(&format!(
        "https://example.com/{}",
        "a".repeat(2100)
    )));

    let mut buf = bitcode::Buffer::new();
    let subs_bytes = encode_set_subscriptions(1, &[SubscriptionTopic::News], &mut buf).unwrap();
    assert!(!subs_bytes.is_empty());
    let reauth_bytes = encode_reauthenticate(
        2,
        &Zeroizing::new("tok".to_owned()),
        "proof".to_owned(),
        &mut buf,
    )
    .unwrap();
    assert!(!reauth_bytes.is_empty());

    let ack = decode_set_subscriptions_response(Ok(wire::ResponsePayload::SubscriptionsAck {
        accepted: vec![wire::Topic::News],
        rejected: vec![wire::RejectedTopic {
            topic: wire::Topic::XFeed,
            error: wire::ErrorCode::FeatureNotEntitled,
        }],
    }))
    .unwrap();
    assert_eq!(ack.accepted, vec![SubscriptionTopic::News]);
    assert_eq!(ack.rejected.len(), 1);
    assert!(decode_set_subscriptions_response(Err(wire::ErrorCode::Unauthorized)).is_err());
    assert!(decode_set_subscriptions_response(Ok(wire::ResponsePayload::Ack)).is_err());
    assert!(decode_reauthenticate_response(Ok(wire::ResponsePayload::Ack)).is_ok());
    assert!(decode_reauthenticate_response(Err(wire::ErrorCode::Unauthorized)).is_err());
    assert!(
        decode_reauthenticate_response(Ok(wire::ResponsePayload::XSelections(vec![]))).is_err()
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetWalletSelections(WalletChain::Ethereum, tx)
        .fail(RpcFailure::Rejected(KytrixError::Timeout));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::Timeout));

    let (tx, rx) = oneshot::channel();
    let (_, w) =
        ExternalRpc::AddWalletSelection(WalletChain::Ethereum, SmolStr::new(valid_evm()), tx)
            .into_wire_and_waiter(1, &mut buf)
            .unwrap();
    w.resolve(Ok(wire::ResponsePayload::Ack));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    ));

    let (tx, rx) = oneshot::channel();
    let (_, w) =
        ExternalRpc::RemoveWalletSelection(WalletChain::Solana, SmolStr::new(valid_sol()), tx)
            .into_wire_and_waiter(2, &mut buf)
            .unwrap();
    w.resolve(Ok(wire::ResponsePayload::WalletSelections(vec![
        wire::WalletSelection {
            address: "invalid-sol".to_owned(),
            created_at_ms: 1000,
        },
    ])));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    ));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::GetWalletSelections(WalletChain::Solana, tx)
        .into_wire_and_waiter(3, &mut buf)
        .unwrap();
    w.resolve(Ok(wire::ResponsePayload::WalletSelections(vec![
        wire::WalletSelection {
            address: "invalid-sol".to_owned(),
            created_at_ms: 1000,
        },
    ])));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(KytrixError::Protocol { .. })
    ));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::AddXSelection(10, tx)
        .into_wire_and_waiter(4, &mut buf)
        .unwrap();
    w.resolve(Err(wire::ErrorCode::QuotaExceeded));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::QuotaExceeded)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::RemoveXSelection(10, tx).fail(RpcFailure::Unknown(MutationUnknown::ServerUnknown));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Unknown(MutationUnknown::ServerUnknown)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::SearchXUsers(SmolStr::new_static("alice"), tx)
        .fail(RpcFailure::Rejected(KytrixError::RateLimited));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::RateLimited));

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetXSelections(tx).fail(RpcFailure::Rejected(KytrixError::Authentication));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        Err(KytrixError::Authentication)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetXPosts(Some(10), Some(20), tx).fail(RpcFailure::Rejected(KytrixError::Closed));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::Closed));
}

proptest! {
    #[test]
    fn proptest_decimal_bound_and_shipping_roundtrip(
        int_val in 0u64..=10_000_000u64,
        frac in proptest::option::of("[0-9]{1,6}"),
        mmsi in 1u32..999_999_999u32,
        lat in -90_000_000i32..=90_000_000i32,
        lon in -180_000_000i32..=180_000_000i32,
    ) {
        let raw = match &frac {
            Some(f) => format!("{int_val}.{f}"),
            None => int_val.to_string(),
        };
        let is_over = int_val > 5_000_000
            || (int_val == 5_000_000 && frac.as_deref().is_some_and(|f| f.bytes().any(|b| b != b'0')));
        prop_assert_eq!(validate_decimal_uint_bound(&raw, "5000000"), !is_over);

        let update = wire::ShippingUpdate {
            area: wire::ShippingArea::Hormuz,
            epoch: 2,
            seq: 1,
            base_seq: 0,
            keyframe: true,
            ships: vec![],
            positions: vec![wire::ShippingPosition {
                mmsi,
                lat_microdeg: lat,
                lon_microdeg: lon,
                heading: Some(180),
                updated_at_ms: 1_700_000_000_000,
            }],
            removed: vec![],
            timestamp_ms: 1_700_000_000_000,
        };
        let decoded = decode_shipping_update(update).unwrap();
        prop_assert_eq!(decoded.positions[0].lat_microdeg, lat);
        prop_assert_eq!(decoded.positions[0].lon_microdeg, lon);
    }
}
