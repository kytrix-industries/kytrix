use proptest::prelude::*;

use crate::wire::{
    codec::{
        decode_client_frame_with, decode_server_frame_with, encode_client_frame_into,
        encode_server_frame_into,
    },
    schema::{
        AccountIdentity, CalendarDate, CalendarEvent, CalendarImportance, ClientFrame,
        ClientRequest, CryptoEtfSnapshot, DisconnectReason, EconomicCalendarSnapshot, ErrorCode,
        EtfAsset, EtfAssetTable, EtfFlowRow, FearAndGreedPoint, FearAndGreedSnapshot,
        LinkedIdentity, LocalizedLabel, MAX_AMOUNT_STR_LEN, MAX_AUTH_TOKEN_LEN,
        MAX_CALENDAR_EVENTS, MAX_CLIENT_WS_FRAME_BYTES, MAX_DISPLAY_HANDLE_LEN,
        MAX_DISPLAY_NAME_LEN, MAX_ETF_ASSETS, MAX_ETF_ROWS, MAX_ETF_TICKERS, MAX_EVENT_ID_LEN,
        MAX_INDEX_CATEGORIES, MAX_INDEX_DEFINITIONS, MAX_LINKED_IDENTITIES, MAX_NEWS_CHANNEL_LEN,
        MAX_NEWS_CONTENT_LEN, MAX_NEWS_ID_LEN, MAX_NEWS_SNAPSHOT, MAX_NEWS_TITLE_LEN,
        MAX_NONCE_LEN, MAX_SERVER_WS_FRAME_BYTES, MAX_SHIPPING_HEADING_DEG, MAX_SHIPPING_POSITIONS,
        MAX_SHIPPING_REMOVED, MAX_SHIPPING_SHIPS, MAX_SUBSCRIPTION_TOPICS, MAX_TOKEN_SYMBOL_LEN,
        MAX_TOPIC_CODE_LEN, MAX_TX_HASH_LEN, MAX_URL_LEN, MAX_USER_ID_LEN, MAX_WALLET_ADDRESS_LEN,
        MAX_WALLET_SELECTIONS, MAX_X_DESCRIPTION_LEN, MAX_X_MEDIA_DIMENSION, MAX_X_MEDIA_ITEMS,
        MAX_X_MEDIA_PIXELS, MAX_X_POSTS, MAX_X_POSTS_LIMIT, MAX_X_PROFILES, MAX_X_SEARCH_QUERY_LEN,
        MAX_X_SELECTIONS, MAX_X_TEXT_SEGMENTS, MAX_X_USERNAME_LEN, MarketIndexCategory,
        MarketIndexDefinition, MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem,
        NewsKind, NewsSource, OAuthProvider, PentagonPizzaIndexSnapshot, PlanCode, PlanFeatures,
        PushEvent, RejectedTopic, ResponsePayload, ServerFrame, SessionState, ShippingArea,
        ShippingPosition, ShippingShip, ShippingUpdate, Topic, WalletChain, WalletSelection,
        WalletTransfer, WireError, XFeedEvent, XMedia, XPost, XPostContent, XPostReference,
        XPostsBatch, XRepostedPost, XSelection, XSelectionStatus, XTextSegment, XUserProfile,
        validate_server_frame_bounds,
    },
};

fn assert_truncated_prefixes<T>(value: &T)
where
    T: bitcode::Encode + for<'a> bitcode::Decode<'a>,
{
    let mut buf = bitcode::Buffer::new();
    let encoded = buf.encode(value).to_vec();
    for len in 0..encoded.len() {
        let _ = buf.decode::<T>(&encoded[..len]);
    }
}

fn valid_profile() -> XUserProfile {
    XUserProfile {
        x_user_id: 42,
        username: "alice".to_owned(),
        display_name: "Alice".to_owned(),
        avatar_url: "https://example.com/a.png".to_owned(),
        verified: true,
        revision: 1,
        description: "Bio".to_owned(),
        followers_count: 100,
        following_count: 10,
        protected: false,
    }
}

fn valid_post_content() -> XPostContent {
    XPostContent {
        post_id: 9001,
        timestamp_ms: 1_750_000_000_000,
        x_user_id: 42,
        text_segments: vec![XTextSegment {
            text: "Hello".to_owned(),
            url: Some("https://example.com".to_owned()),
        }],
        media: vec![XMedia::Image {
            image_url: "https://example.com/img.jpg".to_owned(),
            width: 800,
            height: 600,
        }],
    }
}

fn valid_news_item() -> NewsItem {
    NewsItem {
        id: "n-1".to_owned(),
        kind: NewsKind::General,
        source: NewsSource::Telegram,
        channel: Some("chan".to_owned()),
        title: Some("Title".to_owned()),
        content: "Body".to_owned(),
        url: Some("https://t.me/chan/1".to_owned()),
        published_at_ms: 1_750_000_000_000,
    }
}

fn valid_session_state() -> SessionState {
    SessionState {
        identity: AccountIdentity {
            user_id: "usr-1".to_owned(),
            display_name: "User".to_owned(),
            plan: PlanCode::Pro,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some("octocat".to_owned()),
            }],
        },
        features: PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: 10,
            ethereum_wallet: 20,
            solana_wallet: 20,
            x_feed: 50,
        },
        next_change_at_ms: Some(1_800_000_000_000),
        revision: 7,
    }
}

#[test]
fn enum_helpers_parse_format_and_display() {
    assert_eq!(WalletChain::ALL.len(), 2);
    for chain in WalletChain::ALL {
        let s = chain.as_str();
        assert_eq!(chain.to_string(), s);
        assert_eq!(WalletChain::parse(s), Some(chain));
        assert_eq!(WalletChain::parse(&format!("  {s}  ")), Some(chain));
    }
    assert_eq!(WalletChain::parse("btc"), None);

    assert_eq!(NewsKind::ALL.len(), 3);
    for kind in NewsKind::ALL {
        let s = kind.as_str();
        assert_eq!(kind.to_string(), s);
        assert_eq!(NewsKind::parse(s), Some(kind));
        assert_eq!(NewsKind::parse(&format!(" {s} ")), Some(kind));
    }
    assert_eq!(NewsKind::parse("sports"), None);
}

#[test]
fn client_and_server_codec_validation_dedup_and_size_checks() {
    let mut buf = bitcode::Buffer::new();

    let empty_subs = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions { topics: vec![] },
    };
    let encoded_empty = encode_client_frame_into(&empty_subs, &mut buf).unwrap();
    assert_eq!(
        decode_client_frame_with(&encoded_empty, &mut buf).unwrap(),
        empty_subs
    );

    let dup_subs = ClientFrame {
        id: 2,
        request: ClientRequest::SetSubscriptions {
            topics: vec![
                Topic::News,
                Topic::MarketIndex("SPX".to_owned()),
                Topic::News,
                Topic::XFeed,
                Topic::MarketIndex("SPX".to_owned()),
            ],
        },
    };
    let encoded_dup = encode_client_frame_into(&dup_subs, &mut buf).unwrap();
    let decoded_dup = decode_client_frame_with(&encoded_dup, &mut buf).unwrap();
    assert_eq!(
        decoded_dup,
        ClientFrame {
            id: 2,
            request: ClientRequest::SetSubscriptions {
                topics: vec![
                    Topic::News,
                    Topic::MarketIndex("SPX".to_owned()),
                    Topic::XFeed,
                ],
            },
        }
    );

    let bad_id = ClientFrame {
        id: 0,
        request: ClientRequest::ListXSelections,
    };
    assert_eq!(bad_id.validate_bounds(), Err(WireError::InvalidField("id")));

    let too_many_topics = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions {
            topics: vec![Topic::News; MAX_SUBSCRIPTION_TOPICS + 1],
        },
    };
    assert_eq!(
        too_many_topics.validate_bounds(),
        Err(WireError::LimitExceeded("topics"))
    );

    let max_frame_topics = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions {
            topics: (0..MAX_SUBSCRIPTION_TOPICS)
                .map(|i| Topic::MarketIndex(format!("{i:064}")))
                .collect(),
        },
    };
    assert!(matches!(
        encode_client_frame_into(&max_frame_topics, &mut buf),
        Err(WireError::FrameTooLarge {
            max: MAX_CLIENT_WS_FRAME_BYTES,
            ..
        })
    ));

    for bad_topic in [
        Topic::MarketIndex(String::new()),
        Topic::MarketIndex(" SPX".to_owned()),
        Topic::MarketIndex("SPX\n".to_owned()),
    ] {
        let frame = ClientFrame {
            id: 1,
            request: ClientRequest::SetSubscriptions {
                topics: vec![bad_topic],
            },
        };
        assert_eq!(
            frame.validate_bounds(),
            Err(WireError::InvalidField("topic"))
        );
    }

    let long_topic = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions {
            topics: vec![Topic::MarketIndex("A".repeat(MAX_TOPIC_CODE_LEN + 1))],
        },
    };
    assert_eq!(
        long_topic.validate_bounds(),
        Err(WireError::LimitExceeded("topic"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::Reauthenticate {
                access_token: String::new(),
                dpop_proof: "p".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("access_token"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::Reauthenticate {
                access_token: "a".repeat(MAX_AUTH_TOKEN_LEN + 1),
                dpop_proof: "p".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("access_token"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::Reauthenticate {
                access_token: "tok".to_owned(),
                dpop_proof: "p\0".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("dpop_proof"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::SearchXUsers {
                query: "   ".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("query"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::SearchXUsers {
                query: "q".repeat(MAX_X_SEARCH_QUERY_LEN + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("query"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: Some(0),
                limit: Some(10),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: Some(i64::MAX as u64 + 1),
                limit: None,
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: None,
                limit: Some(0),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("limit"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: None,
                limit: Some(MAX_X_POSTS_LIMIT + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("limit"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::AddXSelection { x_user_id: 0 },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::RemoveWalletSelection {
                chain: WalletChain::Solana,
                address: "a".repeat(MAX_WALLET_ADDRESS_LEN + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("address"))
    );

    let oversized_client = vec![0u8; MAX_CLIENT_WS_FRAME_BYTES + 1];
    assert_eq!(
        decode_client_frame_with(&oversized_client, &mut buf),
        Err(WireError::FrameTooLarge {
            actual: MAX_CLIENT_WS_FRAME_BYTES + 1,
            max: MAX_CLIENT_WS_FRAME_BYTES,
        })
    );
    assert_eq!(
        decode_client_frame_with(&[0xff, 0xff], &mut buf),
        Err(WireError::DecodeFailed)
    );

    let oversized_server = vec![0u8; MAX_SERVER_WS_FRAME_BYTES + 1];
    assert_eq!(
        decode_server_frame_with(&oversized_server, &mut buf),
        Err(WireError::FrameTooLarge {
            actual: MAX_SERVER_WS_FRAME_BYTES + 1,
            max: MAX_SERVER_WS_FRAME_BYTES,
        })
    );
    assert_eq!(
        decode_server_frame_with(&[0xff, 0xff], &mut buf),
        Err(WireError::DecodeFailed)
    );

    let bad_server_bytes = encode_server_frame_into(
        &ServerFrame::Response {
            id: 0,
            result: Ok(ResponsePayload::Ack),
        },
        &mut buf,
    );
    assert_eq!(
        decode_server_frame_with(&bad_server_bytes, &mut buf),
        Err(WireError::InvalidField("id"))
    );
}

#[test]
fn server_frame_bounds_validate_session_response_and_challenge() {
    let mut s = valid_session_state();
    assert!(validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())).is_ok());

    s.identity.user_id.clear();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::InvalidField("user_id"))
    );

    s = valid_session_state();
    s.identity.user_id = "u".repeat(MAX_USER_ID_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::LimitExceeded("user_id"))
    );

    s = valid_session_state();
    s.identity.display_name = "bad\n".to_owned();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::InvalidField("display_name"))
    );

    s = valid_session_state();
    s.identity.identities = vec![
        LinkedIdentity {
            provider: OAuthProvider::Google,
            display_handle: None,
        };
        MAX_LINKED_IDENTITIES + 1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::LimitExceeded("identities"))
    );

    s = valid_session_state();
    s.identity.identities[0].display_handle = Some("h".repeat(MAX_DISPLAY_HANDLE_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s)),
        Err(WireError::LimitExceeded("display_handle"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 0,
            result: Ok(ResponsePayload::Ack),
        }),
        Err(WireError::InvalidField("id"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 1,
            result: Err(ErrorCode::Internal),
        })
        .is_ok()
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 2,
            result: Ok(ResponsePayload::Ack),
        })
        .is_ok()
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 3,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![Topic::News],
                rejected: vec![RejectedTopic {
                    topic: Topic::XFeed,
                    error: ErrorCode::FeatureNotEntitled,
                }],
            }),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 3,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![Topic::News; MAX_SUBSCRIPTION_TOPICS + 1],
                rejected: vec![],
            }),
        }),
        Err(WireError::LimitExceeded("accepted"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 3,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![],
                rejected: vec![
                    RejectedTopic {
                        topic: Topic::News,
                        error: ErrorCode::QuotaExceeded,
                    };
                    MAX_SUBSCRIPTION_TOPICS + 1
                ],
            }),
        }),
        Err(WireError::LimitExceeded("rejected"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 4,
            result: Ok(ResponsePayload::XUsers(vec![
                valid_profile();
                MAX_X_PROFILES + 1
            ])),
        }),
        Err(WireError::LimitExceeded("profiles"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 5,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![
                    XPost {
                        content: valid_post_content(),
                        reference: None,
                    };
                    MAX_X_POSTS + 1
                ],
                profiles: vec![],
            })),
        }),
        Err(WireError::LimitExceeded("posts"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 5,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![],
                profiles: vec![valid_profile(); MAX_X_PROFILES + 1],
            })),
        }),
        Err(WireError::LimitExceeded("profiles"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 6,
            result: Ok(ResponsePayload::XSelections(vec![XSelection {
                x_user_id: 42,
                status: XSelectionStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 2,
                profile: Some(valid_profile()),
            }])),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 6,
            result: Ok(ResponsePayload::XSelections(vec![
                XSelection {
                    x_user_id: 42,
                    status: XSelectionStatus::Pending,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    profile: None,
                };
                MAX_X_SELECTIONS + 1
            ])),
        }),
        Err(WireError::LimitExceeded("selections"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 7,
            result: Ok(ResponsePayload::WalletSelections(vec![WalletSelection {
                address: "0xabc".to_owned(),
                created_at_ms: 100,
            }])),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 7,
            result: Ok(ResponsePayload::WalletSelections(vec![
                WalletSelection {
                    address: "0xabc".to_owned(),
                    created_at_ms: 100,
                };
                MAX_WALLET_SELECTIONS
                    + 1
            ])),
        }),
        Err(WireError::LimitExceeded("selections"))
    );

    assert!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "abc123!".to_owned(),
            expires_at_ms: 10,
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "abc 123".to_owned(),
            expires_at_ms: 10,
        }),
        Err(WireError::InvalidField("nonce"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "a".repeat(MAX_NONCE_LEN + 1),
            expires_at_ms: 10,
        }),
        Err(WireError::LimitExceeded("nonce"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "abc".to_owned(),
            expires_at_ms: 0,
        }),
        Err(WireError::InvalidField("expires_at_ms"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Disconnected(DisconnectReason::SlowClient))
            .is_ok()
    );
}

#[test]
fn push_event_bounds_cover_all_ten_domains() {
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Snapshot(
            vec![valid_news_item(); MAX_NEWS_SNAPSHOT + 1]
        )))),
        Err(WireError::LimitExceeded("news_items"))
    );
    let mut bad_news = valid_news_item();
    bad_news.id = "a".repeat(MAX_NEWS_ID_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("id"))
    );
    let mut bad_news = valid_news_item();
    bad_news.channel = Some("c".repeat(MAX_NEWS_CHANNEL_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("channel"))
    );
    let mut bad_news = valid_news_item();
    bad_news.title = Some("t".repeat(MAX_NEWS_TITLE_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("title"))
    );
    let mut bad_news = valid_news_item();
    bad_news.content = "x".repeat(MAX_NEWS_CONTENT_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("content"))
    );
    let mut bad_news = valid_news_item();
    bad_news.url = Some("u".repeat(MAX_URL_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("url"))
    );
    let mut bad_news = valid_news_item();
    bad_news.published_at_ms = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::InvalidField("published_at_ms"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![
                    MarketIndexCategory {
                        code: "us".to_owned(),
                        name: LocalizedLabel {
                            en: "US".to_owned(),
                            zh: "美股".to_owned(),
                        },
                    };
                    MAX_INDEX_CATEGORIES + 1
                ],
                indices: vec![],
            }
        ))),
        Err(WireError::LimitExceeded("categories"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![
                    MarketIndexDefinition {
                        code: "SPX".to_owned(),
                        category: "us".to_owned(),
                        name: LocalizedLabel {
                            en: "S&P".to_owned(),
                            zh: "标普".to_owned(),
                        },
                    };
                    MAX_INDEX_DEFINITIONS + 1
                ],
            }
        ))),
        Err(WireError::LimitExceeded("indices"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexQuote(
            MarketIndexQuote {
                code: "SPX".to_owned(),
                last_price: f64::NAN,
                open_price: 1.0,
                high_price: 1.0,
                low_price: 1.0,
                prev_close_price: 1.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("price"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexQuote(
            MarketIndexQuote {
                code: "SPX".to_owned(),
                last_price: 1.0,
                open_price: 1.0,
                high_price: 1.0,
                low_price: 1.0,
                prev_close_price: 1.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![
                    EtfAssetTable {
                        asset: EtfAsset::Btc,
                        tickers: vec![],
                        rows: vec![],
                    };
                    MAX_ETF_ASSETS + 1
                ],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("assets"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Btc,
                    tickers: vec!["IBIT".to_owned(); MAX_ETF_TICKERS + 1],
                    rows: vec![],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("tickers"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Btc,
                    tickers: vec!["IBIT".to_owned()],
                    rows: vec![
                        EtfFlowRow {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            values: vec![Some(1.0)],
                            total: Some(1.0),
                        };
                        MAX_ETF_ROWS + 1
                    ],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("rows"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Eth,
                    tickers: vec!["ETHA".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 13,
                            day: 1,
                        },
                        values: vec![Some(1.0)],
                        total: Some(1.0),
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Sol,
                    tickers: vec!["BSOL".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        values: vec![],
                        total: Some(1.0),
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("values"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Hype,
                    tickers: vec!["BHYP".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        values: vec![Some(f64::INFINITY)],
                        total: None,
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("values"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Hype,
                    tickers: vec!["BHYP".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        values: vec![None],
                        total: Some(f64::NAN),
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("total"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![
                    CalendarEvent {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        seconds_of_day: None,
                        country_code: "US".to_owned(),
                        name: "CPI".to_owned(),
                        importance: CalendarImportance::High,
                        reference: None,
                        actual: None,
                        forecast: None,
                        previous: None,
                    };
                    MAX_CALENDAR_EVENTS + 1
                ],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("events"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![CalendarEvent {
                    date: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    seconds_of_day: Some(86_400),
                    country_code: "US".to_owned(),
                    name: "CPI".to_owned(),
                    importance: CalendarImportance::High,
                    reference: None,
                    actual: None,
                    forecast: None,
                    previous: None,
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("seconds_of_day"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![CalendarEvent {
                    date: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    seconds_of_day: None,
                    country_code: String::new(),
                    name: "CPI".to_owned(),
                    importance: CalendarImportance::High,
                    reference: None,
                    actual: None,
                    forecast: None,
                    previous: None,
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("country_code"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![CalendarEvent {
                    date: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    seconds_of_day: None,
                    country_code: "US".to_owned(),
                    name: String::new(),
                    importance: CalendarImportance::High,
                    reference: None,
                    actual: None,
                    forecast: None,
                    previous: None,
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("name"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                current: 101,
                yesterday: None,
                last_week: None,
                last_month: None,
                last_year: None,
                yearly_high: None,
                yearly_low: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("current"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                current: 50,
                yesterday: Some(FearAndGreedPoint {
                    date: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 18,
                    },
                    score: 101,
                }),
                last_week: None,
                last_month: None,
                last_year: None,
                yearly_high: None,
                yearly_low: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("score"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::PentagonPizzaIndex(
            PentagonPizzaIndexSnapshot {
                defcon_level: 0,
                observed_at_ms: 1,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("defcon_level"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::PentagonPizzaIndex(
            PentagonPizzaIndexSnapshot {
                defcon_level: 6,
                observed_at_ms: 1,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("defcon_level"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::PentagonPizzaIndex(
            PentagonPizzaIndexSnapshot {
                defcon_level: 3,
                observed_at_ms: 0,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("observed_at_ms"))
    );

    let base_shipping = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 10,
        base_seq: 0,
        keyframe: true,
        ships: vec![ShippingShip {
            mmsi: 200_000_001,
            name: "VESSEL".to_owned(),
            ship_type: 70,
            flag: Some("PA".to_owned()),
            destination: None,
            imo: None,
            callsign: None,
            length_m: Some(200),
            width_m: Some(32),
            static_updated_at_ms: 1,
        }],
        positions: vec![ShippingPosition {
            mmsi: 200_000_001,
            lat_microdeg: 26_000_000,
            lon_microdeg: 56_000_000,
            heading: Some(MAX_SHIPPING_HEADING_DEG),
            updated_at_ms: 1,
        }],
        removed: vec![],
        timestamp_ms: 1,
    };
    assert!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(
            base_shipping.clone()
        )))
        .is_ok()
    );

    let mut bad_ship = base_shipping.clone();
    bad_ship.ships = vec![bad_ship.ships[0].clone(); MAX_SHIPPING_SHIPS + 1];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::LimitExceeded("ships"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.positions = vec![bad_ship.positions[0]; MAX_SHIPPING_POSITIONS + 1];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::LimitExceeded("positions"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.removed = vec![1; MAX_SHIPPING_REMOVED + 1];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::LimitExceeded("removed"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.removed = vec![1];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("removed"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.base_seq = 1;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("base_seq"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.keyframe = false;
    bad_ship.base_seq = 10;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("seq"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.positions[0].lat_microdeg = 90_000_001;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("lat_microdeg"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.positions[0].lon_microdeg = -180_000_001;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("lon_microdeg"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.positions[0].heading = Some(MAX_SHIPPING_HEADING_DEG + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("heading"))
    );
    let mut bad_ship = base_shipping.clone();
    bad_ship.keyframe = false;
    bad_ship.seq = 11;
    bad_ship.base_seq = 10;
    bad_ship.removed = vec![0];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("removed"))
    );
    let mut bad_ship = base_shipping;
    bad_ship.ships[0].mmsi = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(bad_ship))),
        Err(WireError::InvalidField("mmsi"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".repeat(MAX_EVENT_ID_LEN + 1),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("event_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "x".repeat(MAX_TX_HASH_LEN + 1),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("tx_hash"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "T".repeat(MAX_TOKEN_SYMBOL_LEN + 1),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("token_symbol"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "9".repeat(MAX_AMOUNT_STR_LEN + 1),
                token_symbol: "USDC".to_owned(),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("amount"))
    );

    let mut bad_profile = valid_profile();
    bad_profile.username = "u".repeat(MAX_X_USERNAME_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_profile
        )))),
        Err(WireError::LimitExceeded("username"))
    );
    let mut bad_profile = valid_profile();
    bad_profile.display_name = "d".repeat(MAX_DISPLAY_NAME_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_profile
        )))),
        Err(WireError::LimitExceeded("display_name"))
    );
    let mut bad_profile = valid_profile();
    bad_profile.description = "d".repeat(MAX_X_DESCRIPTION_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_profile
        )))),
        Err(WireError::LimitExceeded("description"))
    );

    let mut bad_content = valid_post_content();
    bad_content.text_segments = vec![
        XTextSegment {
            text: "a".to_owned(),
            url: None,
        };
        MAX_X_TEXT_SEGMENTS + 1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("text_segments"))
    );

    let mut bad_content = valid_post_content();
    bad_content.media = vec![
        XMedia::Gif {
            animation_url: "https://a.com/1.mp4".to_owned(),
            image_url: "https://a.com/1.jpg".to_owned(),
            width: MAX_X_MEDIA_DIMENSION + 1,
            height: 100,
        };
        1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("media_dimension"))
    );

    let mut bad_content = valid_post_content();
    bad_content.media = vec![XMedia::Video {
        playback_url: "https://a.com/v.mp4".to_owned(),
        thumbnail_url: "https://a.com/t.jpg".to_owned(),
        width: MAX_X_MEDIA_DIMENSION,
        height: MAX_X_MEDIA_DIMENSION,
    }];
    assert!(u64::from(MAX_X_MEDIA_DIMENSION).pow(2) > MAX_X_MEDIA_PIXELS);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("media_pixels"))
    );

    let mut bad_content = valid_post_content();
    bad_content.media = vec![
        XMedia::Image {
            image_url: "https://a.com/1.jpg".to_owned(),
            width: 10,
            height: 10,
        };
        MAX_X_MEDIA_ITEMS + 1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("media"))
    );

    let mut bad_quote = valid_post_content();
    bad_quote.post_id = 0;
    let repost_invalid_quote = ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
        post: XPost {
            content: valid_post_content(),
            reference: Some(XPostReference::Repost(XRepostedPost {
                content: valid_post_content(),
                quote: Some(bad_quote.clone()),
            })),
        },
        profiles: vec![valid_profile()],
    }));
    assert_eq!(
        validate_server_frame_bounds(&repost_invalid_quote),
        Err(WireError::InvalidField("post_id"))
    );
    let direct_invalid_quote = ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
        post: XPost {
            content: valid_post_content(),
            reference: Some(XPostReference::Quote(bad_quote)),
        },
        profiles: vec![],
    }));
    assert_eq!(
        validate_server_frame_bounds(&direct_invalid_quote),
        Err(WireError::InvalidField("post_id"))
    );

    let mut buf = bitcode::Buffer::new();
    let bad_id_bytes = buf
        .encode(&ClientFrame {
            id: 0,
            request: ClientRequest::ListXSelections,
        })
        .to_vec();
    assert_eq!(
        decode_client_frame_with(&bad_id_bytes, &mut buf),
        Err(WireError::InvalidField("id"))
    );
    assert_eq!(
        encode_client_frame_into(
            &ClientFrame {
                id: 0,
                request: ClientRequest::ListXSelections,
            },
            &mut buf
        ),
        Err(WireError::InvalidField("id"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 10,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![Topic::MarketIndex(String::new())],
                rejected: vec![],
            }),
        }),
        Err(WireError::InvalidField("topic"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 10,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![],
                rejected: vec![RejectedTopic {
                    topic: Topic::MarketIndex(String::new()),
                    error: ErrorCode::InvalidInput,
                }],
            }),
        }),
        Err(WireError::InvalidField("topic"))
    );
    let mut bad_p = valid_profile();
    bad_p.x_user_id = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 11,
            result: Ok(ResponsePayload::XUsers(vec![bad_p.clone()])),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    let mut bad_post_c = valid_post_content();
    bad_post_c.timestamp_ms = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 12,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![XPost {
                    content: bad_post_c,
                    reference: None,
                }],
                profiles: vec![],
            })),
        }),
        Err(WireError::InvalidField("timestamp_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 12,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![],
                profiles: vec![bad_p.clone()],
            })),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 13,
            result: Ok(ResponsePayload::XSelections(vec![XSelection {
                x_user_id: 0,
                status: XSelectionStatus::Pending,
                created_at_ms: 1,
                updated_at_ms: 1,
                profile: None,
            }])),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 13,
            result: Ok(ResponsePayload::XSelections(vec![XSelection {
                x_user_id: 42,
                status: XSelectionStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 1,
                profile: Some(bad_p.clone()),
            }])),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 14,
            result: Ok(ResponsePayload::WalletSelections(vec![WalletSelection {
                address: String::new(),
                created_at_ms: 1,
            }])),
        }),
        Err(WireError::InvalidField("address"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Snapshot(
            vec![NewsItem {
                published_at_ms: 0,
                ..valid_news_item()
            }]
        )))),
        Err(WireError::InvalidField("published_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![MarketIndexCategory {
                    code: String::new(),
                    name: LocalizedLabel {
                        en: "a".to_owned(),
                        zh: "a".to_owned(),
                    },
                }],
                indices: vec![],
            }
        ))),
        Err(WireError::InvalidField("code"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![MarketIndexDefinition {
                    code: "SPX".to_owned(),
                    category: String::new(),
                    name: LocalizedLabel {
                        en: "a".to_owned(),
                        zh: "a".to_owned(),
                    },
                }],
            }
        ))),
        Err(WireError::InvalidField("category"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexQuote(
            MarketIndexQuote {
                code: String::new(),
                last_price: 1.0,
                open_price: 1.0,
                high_price: 1.0,
                low_price: 1.0,
                prev_close_price: 1.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("code"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![],
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![],
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![CalendarEvent {
                    date: CalendarDate {
                        year: 2026,
                        month: 0,
                        day: 1,
                    },
                    seconds_of_day: None,
                    country_code: "US".to_owned(),
                    name: "CPI".to_owned(),
                    importance: CalendarImportance::Low,
                    reference: None,
                    actual: None,
                    forecast: None,
                    previous: None,
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                current: 50,
                yesterday: None,
                last_week: None,
                last_month: None,
                last_year: None,
                yearly_high: None,
                yearly_low: None,
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::PentagonPizzaIndex(
            PentagonPizzaIndexSnapshot {
                defcon_level: 3,
                observed_at_ms: 1,
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(
            ShippingUpdate {
                area: ShippingArea::Hormuz,
                epoch: 1,
                seq: 1,
                base_seq: 0,
                keyframe: true,
                ships: vec![],
                positions: vec![],
                removed: vec![],
                timestamp_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::ShippingChokepoints(
            ShippingUpdate {
                area: ShippingArea::Hormuz,
                epoch: 1,
                seq: 1,
                base_seq: 0,
                keyframe: true,
                ships: vec![],
                positions: vec![ShippingPosition {
                    mmsi: 0,
                    lat_microdeg: 0,
                    lon_microdeg: 0,
                    heading: None,
                    updated_at_ms: 1,
                }],
                removed: vec![],
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("mmsi"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: Some("a".repeat(MAX_WALLET_ADDRESS_LEN + 1)),
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("from_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: Some("b".repeat(MAX_WALLET_ADDRESS_LEN + 1)),
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("to_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                timestamp_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );

    let mut bad_avatar = valid_profile();
    bad_avatar.avatar_url = "u".repeat(MAX_URL_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_avatar
        )))),
        Err(WireError::LimitExceeded("avatar_url"))
    );
    let mut bad_seg_url = valid_post_content();
    bad_seg_url.text_segments[0].url = Some("u".repeat(MAX_URL_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_seg_url,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("url"))
    );
    let mut bad_img_url = valid_post_content();
    bad_img_url.media = vec![XMedia::Image {
        image_url: "u".repeat(MAX_URL_LEN + 1),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_img_url,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("image_url"))
    );
    let mut bad_vid_url = valid_post_content();
    bad_vid_url.media = vec![XMedia::Video {
        playback_url: "u".repeat(MAX_URL_LEN + 1),
        thumbnail_url: "https://a.com/t.jpg".to_owned(),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_vid_url,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("playback_url"))
    );
    let mut bad_vid_thumb = valid_post_content();
    bad_vid_thumb.media = vec![XMedia::Video {
        playback_url: "https://a.com/v.mp4".to_owned(),
        thumbnail_url: "u".repeat(MAX_URL_LEN + 1),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_vid_thumb,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("thumbnail_url"))
    );
    let mut bad_gif_anim = valid_post_content();
    bad_gif_anim.media = vec![XMedia::Gif {
        animation_url: "u".repeat(MAX_URL_LEN + 1),
        image_url: "https://a.com/g.jpg".to_owned(),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_gif_anim,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("animation_url"))
    );
    let mut bad_gif_img = valid_post_content();
    bad_gif_img.media = vec![XMedia::Gif {
        animation_url: "https://a.com/g.mp4".to_owned(),
        image_url: "u".repeat(MAX_URL_LEN + 1),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_gif_img,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("image_url"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: valid_post_content(),
                reference: None,
            },
            profiles: vec![valid_profile(); MAX_X_PROFILES + 1],
        }))),
        Err(WireError::LimitExceeded("profiles"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: valid_post_content(),
                reference: None,
            },
            profiles: vec![bad_p],
        }))),
        Err(WireError::InvalidField("x_user_id"))
    );

    assert_truncated_prefixes(&ServerFrame::AuthChallenge {
        nonce: "n1".to_owned(),
        expires_at_ms: 100,
    });
    assert_truncated_prefixes(&PushEvent::PentagonPizzaIndex(PentagonPizzaIndexSnapshot {
        defcon_level: 3,
        observed_at_ms: 10,
        updated_at_ms: 20,
    }));
    assert_truncated_prefixes(&ResponsePayload::SubscriptionsAck {
        accepted: vec![Topic::News],
        rejected: vec![RejectedTopic {
            topic: Topic::XFeed,
            error: ErrorCode::QuotaExceeded,
        }],
    });
    assert_truncated_prefixes(&ClientRequest::Reauthenticate {
        access_token: "at".to_owned(),
        dpop_proof: "dp".to_owned(),
    });
    assert_truncated_prefixes(&valid_session_state());
    assert_truncated_prefixes(&valid_session_state().identity);
    assert_truncated_prefixes(&valid_session_state().identity.identities[0]);
    assert_truncated_prefixes(&valid_session_state().features);
    assert_truncated_prefixes(&CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    });
    assert_truncated_prefixes(&RejectedTopic {
        topic: Topic::MarketIndex("SPX".to_owned()),
        error: ErrorCode::Internal,
    });
    assert_truncated_prefixes(&valid_news_item());
    assert_truncated_prefixes(&NewsEvent::Item(valid_news_item()));
    assert_truncated_prefixes(&LocalizedLabel {
        en: "US".to_owned(),
        zh: "美股".to_owned(),
    });
    assert_truncated_prefixes(&MarketIndexCategory {
        code: "us".to_owned(),
        name: LocalizedLabel {
            en: "US".to_owned(),
            zh: "美股".to_owned(),
        },
    });
    assert_truncated_prefixes(&MarketIndexDefinition {
        code: "SPX".to_owned(),
        category: "us".to_owned(),
        name: LocalizedLabel {
            en: "S&P".to_owned(),
            zh: "标普".to_owned(),
        },
    });
    assert_truncated_prefixes(&MarketIndicesCatalog {
        revision: 1,
        categories: vec![],
        indices: vec![],
    });
    assert_truncated_prefixes(&MarketIndexQuote {
        code: "SPX".to_owned(),
        last_price: 1.0,
        open_price: 1.0,
        high_price: 1.0,
        low_price: 1.0,
        prev_close_price: 1.0,
        change_pct: 0.0,
        is_trading: true,
        timestamp_ms: 1,
    });
    assert_truncated_prefixes(&EtfFlowRow {
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        values: vec![Some(1.0)],
        total: Some(1.0),
    });
    assert_truncated_prefixes(&EtfAssetTable {
        asset: EtfAsset::Btc,
        tickers: vec!["IBIT".to_owned()],
        rows: vec![],
    });
    assert_truncated_prefixes(&CryptoEtfSnapshot {
        assets: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&CalendarEvent {
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        seconds_of_day: Some(10),
        country_code: "US".to_owned(),
        name: "CPI".to_owned(),
        importance: CalendarImportance::High,
        reference: Some("r".to_owned()),
        actual: Some("a".to_owned()),
        forecast: Some("f".to_owned()),
        previous: Some("p".to_owned()),
    });
    assert_truncated_prefixes(&EconomicCalendarSnapshot {
        events: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&FearAndGreedPoint {
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        score: 50,
    });
    assert_truncated_prefixes(&FearAndGreedSnapshot {
        current: 50,
        yesterday: None,
        last_week: None,
        last_month: None,
        last_year: None,
        yearly_high: None,
        yearly_low: None,
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&PentagonPizzaIndexSnapshot {
        defcon_level: 3,
        observed_at_ms: 1,
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&ShippingShip {
        mmsi: 200_000_001,
        name: "SHIP".to_owned(),
        ship_type: 70,
        flag: Some("PA".to_owned()),
        destination: Some("ROT".to_owned()),
        imo: Some(123),
        callsign: Some("CS".to_owned()),
        length_m: Some(100),
        width_m: Some(20),
        static_updated_at_ms: 1,
    });
    assert_truncated_prefixes(&ShippingPosition {
        mmsi: 200_000_001,
        lat_microdeg: 100,
        lon_microdeg: 200,
        heading: Some(90),
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 2,
        base_seq: 1,
        keyframe: false,
        ships: vec![],
        positions: vec![],
        removed: vec![1],
        timestamp_ms: 1,
    });
    assert_truncated_prefixes(&WalletSelection {
        address: "0x1".to_owned(),
        created_at_ms: 1,
    });
    assert_truncated_prefixes(&WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: "e".to_owned(),
        tx_hash: "h".to_owned(),
        from_address: Some("f".to_owned()),
        to_address: Some("t".to_owned()),
        amount: "1".to_owned(),
        token_symbol: "ETH".to_owned(),
        timestamp_ms: 1,
    });
    assert_truncated_prefixes(&valid_profile());
    assert_truncated_prefixes(&XSelection {
        x_user_id: 1,
        status: XSelectionStatus::Active,
        created_at_ms: 1,
        updated_at_ms: 2,
        profile: Some(valid_profile()),
    });
    assert_truncated_prefixes(&XTextSegment {
        text: "hi".to_owned(),
        url: Some("https://a.com".to_owned()),
    });
    assert_truncated_prefixes(&XMedia::Video {
        playback_url: "p".to_owned(),
        thumbnail_url: "t".to_owned(),
        width: 10,
        height: 10,
    });
    assert_truncated_prefixes(&valid_post_content());
    assert_truncated_prefixes(&XRepostedPost {
        content: valid_post_content(),
        quote: Some(valid_post_content()),
    });
    assert_truncated_prefixes(&XPostReference::Quote(valid_post_content()));
    assert_truncated_prefixes(&XPost {
        content: valid_post_content(),
        reference: None,
    });
    assert_truncated_prefixes(&XPostsBatch {
        posts: vec![],
        profiles: vec![],
    });
    assert_truncated_prefixes(&XFeedEvent::Profile(valid_profile()));
    assert!(buf.decode::<PlanCode>(&[]).is_err());
    assert!(buf.decode::<OAuthProvider>(&[]).is_err());
    assert!(buf.decode::<WalletChain>(&[]).is_err());
    assert!(buf.decode::<Topic>(&[]).is_err());
    assert!(buf.decode::<ErrorCode>(&[]).is_err());
    assert!(buf.decode::<DisconnectReason>(&[]).is_err());
    assert!(buf.decode::<NewsKind>(&[]).is_err());
    assert!(buf.decode::<NewsSource>(&[]).is_err());
    assert!(buf.decode::<EtfAsset>(&[]).is_err());
    assert!(buf.decode::<CalendarImportance>(&[]).is_err());
    assert!(buf.decode::<XSelectionStatus>(&[]).is_err());
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_decoders(raw in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut buf = bitcode::Buffer::new();
        let _ = decode_client_frame_with(&raw, &mut buf);
        let _ = decode_server_frame_with(&raw, &mut buf);
    }

    #[test]
    fn valid_add_x_selection_round_trips(id in 1u32..=u32::MAX, x_user_id in 1u64..=(i64::MAX as u64)) {
        let mut buf = bitcode::Buffer::new();
        let frame = ClientFrame {
            id,
            request: ClientRequest::AddXSelection { x_user_id },
        };
        let bytes = encode_client_frame_into(&frame, &mut buf).unwrap();
        let decoded = decode_client_frame_with(&bytes, &mut buf).unwrap();
        prop_assert_eq!(decoded, frame);
    }

    #[test]
    fn shipping_position_bounds_match_contract(
        lat in -90_000_000i32..=90_000_000i32,
        lon in -180_000_000i32..=180_000_000i32,
        heading in prop::option::of(0u16..=MAX_SHIPPING_HEADING_DEG),
    ) {
        let frame = ServerFrame::Push(PushEvent::ShippingChokepoints(ShippingUpdate {
            area: ShippingArea::Hormuz,
            epoch: 1,
            seq: 1,
            base_seq: 0,
            keyframe: true,
            ships: vec![],
            positions: vec![ShippingPosition {
                mmsi: 200_000_001,
                lat_microdeg: lat,
                lon_microdeg: lon,
                heading,
                updated_at_ms: 1_750_000_000_000,
            }],
            removed: vec![],
            timestamp_ms: 1_750_000_000_000,
        }));
        prop_assert!(validate_server_frame_bounds(&frame).is_ok());
    }

    #[test]
    fn fear_and_greed_bounds_match_contract(score in 0u8..=150u8, month in 0u8..=15u8, day in 0u8..=35u8) {
        let frame = ServerFrame::Push(PushEvent::FearAndGreed(FearAndGreedSnapshot {
            current: score,
            yesterday: Some(FearAndGreedPoint {
                date: CalendarDate { year: 2026, month, day },
                score,
            }),
            last_week: None,
            last_month: None,
            last_year: None,
            yearly_high: None,
            yearly_low: None,
            updated_at_ms: 1_750_000_000_000,
        }));
        let valid = score <= 100 && (1..=12).contains(&month) && (1..=31).contains(&day);
        prop_assert_eq!(validate_server_frame_bounds(&frame).is_ok(), valid);
    }
}
