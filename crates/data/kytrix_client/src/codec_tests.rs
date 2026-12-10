use ahash::AHashSet;
use data_core::{SolanaAddress, UnixMillis};
use kytrix_model::{
    CalendarImportance, EntitlementValue, KytrixError, MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS,
    MutationOutcome, MutationUnknown, NewsKind, PlanCode, ShippingArea, WalletChain, XMedia,
    XPostReference, XSelectionStatus,
};
use kytrix_proto as proto;
use prost::Message as _;
use smol_str::SmolStr;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::ws::{
    codec::{
        DecodedAuthChallenge, DecodedEvent, DecodedServerMessage, MAX_WALLET_SELECTIONS,
        MAX_X_MEDIA_ITEMS, MAX_X_POST_PROFILES, MAX_X_POSTS, MAX_X_TEXT_SEGMENTS,
        decode_auth_challenge, decode_cryptocurrency_etf, decode_error_code,
        decode_eth_wallet_event, decode_eth_wallet_selection, decode_eth_wallet_selections,
        decode_event, decode_fear_and_greed, decode_financial_calendar,
        decode_financial_index_tick, decode_financial_indices, decode_news, decode_pentagon_pizza,
        decode_server_message, decode_session_state, decode_shipping_area, decode_shipping_event,
        decode_sol_wallet_event, decode_sol_wallet_selection, decode_sol_wallet_selections,
        decode_topic, decode_x_post, decode_x_posts, decode_x_search_users, decode_x_selection,
        decode_x_selections, decode_x_user_profile, encode_shipping_area, encode_topic,
        is_canonical_solana_address, normalize_wallet_address, validate_decimal_uint_bound,
        validate_https_url, validate_index_code, validate_media_dims, validate_x_search_query,
        validate_x_user_id, validate_x_username,
    },
    protocol::{
        ExternalRpc, KytrixClientConfig, RequestIdGen, RpcFailure, SubscriptionTopic,
        decode_reauthenticate_response, decode_set_subscriptions_response, encode_reauthenticate,
        encode_set_subscriptions,
    },
};

fn valid_evm() -> String {
    "0x0123456789abcdef0123456789abcdef01234567".to_owned()
}

fn valid_evm_2() -> String {
    "0xabcdef0123456789abcdef0123456789abcdef01".to_owned()
}

fn valid_sol() -> String {
    SolanaAddress::from_bytes([7u8; 32]).to_base58().to_string()
}

fn valid_sol_2() -> String {
    SolanaAddress::from_bytes([9u8; 32]).to_base58().to_string()
}

fn sample_x_profile(id: &str, username: &str) -> proto::types::v1::XUserProfile {
    proto::types::v1::XUserProfile {
        x_user_id: id.to_owned(),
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

fn sample_x_post(post_id: &str, user_id: &str) -> proto::types::v1::XPost {
    proto::types::v1::XPost {
        post_id: post_id.to_owned(),
        timestamp: 1_700_000_000,
        text_segments: vec![proto::types::v1::XPostTextSegment {
            text: "hi".to_owned(),
            url: Some("https://example.com/a".to_owned()),
        }],
        reference: None,
        x_user_id: user_id.to_owned(),
        media: Vec::new(),
    }
}

#[test]
fn protocol_config_ids_errors_and_waiters() {
    let cfg = KytrixClientConfig::default();
    assert_eq!(cfg.clone(), cfg);
    assert!(!format!("{cfg:?}").is_empty());

    let mut id_gen = RequestIdGen::new();
    assert_eq!(id_gen.next_id(), 1);
    assert_eq!(id_gen.next_id(), 2);
    let mut wrap_gen = RequestIdGen::starting_at(u32::MAX);
    assert_eq!(wrap_gen.next_id(), u32::MAX);
    assert_eq!(wrap_gen.next_id(), 1);

    let all_error_codes = [
        (proto::ErrorCode::Unspecified as i32, false),
        (proto::ErrorCode::RateLimit as i32, false),
        (proto::ErrorCode::EntitlementRequired as i32, false),
        (
            proto::ErrorCode::FinancialIndexTopicLimitExceeded as i32,
            false,
        ),
        (proto::ErrorCode::InvalidTopic as i32, false),
        (proto::ErrorCode::AuthenticationUnavailable as i32, false),
        (proto::ErrorCode::InvalidRequest as i32, false),
        (proto::ErrorCode::NotReady as i32, false),
        (proto::ErrorCode::InvalidArgument as i32, false),
        (proto::ErrorCode::NotFound as i32, false),
        (proto::ErrorCode::QuotaExceeded as i32, false),
        (proto::ErrorCode::ProtectedAccount as i32, false),
        (proto::ErrorCode::UpstreamUnavailable as i32, false),
        (proto::ErrorCode::Timeout as i32, false),
        (proto::ErrorCode::MutationUnknown as i32, true),
        (proto::ErrorCode::Protocol as i32, false),
        (999, false),
    ];
    for (raw, is_unknown) in all_error_codes {
        let failure = decode_error_code(raw);
        assert_eq!(matches!(failure, RpcFailure::Unknown(_)), is_unknown);
        assert_eq!(failure.clone(), failure);
        assert!(!format!("{failure:?}").is_empty());
        let _ = failure.clone().into_kytrix_error();
        let _ = failure.into_mutation_outcome::<()>();
    }

    for unknown in [
        MutationUnknown::Timeout,
        MutationUnknown::Disconnected,
        MutationUnknown::Read,
        MutationUnknown::Write,
        MutationUnknown::Protocol,
        MutationUnknown::RouteChanged,
        MutationUnknown::Authentication,
        MutationUnknown::ServerUnknown,
    ] {
        let f = RpcFailure::Unknown(unknown);
        let _ = f.clone().into_kytrix_error();
        assert_eq!(
            f.into_mutation_outcome::<()>(),
            MutationOutcome::Unknown(unknown)
        );
    }

    let topics = vec![
        SubscriptionTopic::News,
        SubscriptionTopic::FinancialIndex(SmolStr::new_static("SPX")),
        SubscriptionTopic::X,
        SubscriptionTopic::EthereumWallet,
        SubscriptionTopic::GlobalShippingChokepoint(ShippingArea::Hormuz),
        SubscriptionTopic::SolanaWallet,
    ];
    let mut set = AHashSet::new();
    for t in &topics {
        set.insert(t.clone());
        assert!(!format!("{t:?}").is_empty());
        let proto_t = encode_topic(t);
        assert_eq!(decode_topic(proto_t).expect("roundtrip topic"), *t);
    }
    assert_eq!(set.len(), topics.len());
    let mut sorted = topics.clone();
    sorted.sort();
    assert_eq!(sorted.len(), topics.len());

    assert!(decode_topic(proto::Topic { topic: None }).is_err());
    assert!(
        decode_topic(proto::Topic {
            topic: Some(proto::topic::Topic::FinancialIndex(
                proto::FinancialIndexTopic {
                    code: String::new(),
                },
            )),
        })
        .is_err()
    );
    assert!(
        decode_topic(proto::Topic {
            topic: Some(proto::topic::Topic::GlobalShippingChokepoint(
                proto::GlobalShippingChokepointTopic { area: 0 },
            )),
        })
        .is_err()
    );

    let sub_bytes = encode_set_subscriptions(7, &topics);
    let req = proto::Request::decode(sub_bytes.as_ref()).expect("decode set_sub");
    assert_eq!(req.id, 7);

    let reauth_bytes =
        encode_reauthenticate(8, &Zeroizing::new("tok".to_owned()), "proof".to_owned());
    let req2 = proto::Request::decode(reauth_bytes.as_ref()).expect("decode reauth");
    assert_eq!(req2.id, 8);

    assert_eq!(
        decode_set_subscriptions_response(proto::response::Response::SetSubscriptionsResponse(
            proto::SetSubscriptionsResponse {
                topics: topics.iter().map(encode_topic).collect(),
            }
        ))
        .expect("ok"),
        topics
    );
    assert!(
        decode_set_subscriptions_response(proto::response::Response::SetSubscriptionsResponse(
            proto::SetSubscriptionsResponse {
                topics: vec![proto::Topic { topic: None }],
            }
        ))
        .is_err()
    );
    assert!(
        decode_set_subscriptions_response(proto::response::Response::Error(proto::ErrorResponse {
            code: proto::ErrorCode::EntitlementRequired as i32,
        }))
        .is_err()
    );
    assert!(
        decode_set_subscriptions_response(proto::response::Response::ReauthenticateResponse(
            proto::ReauthenticateResponse {}
        ))
        .is_err()
    );

    assert!(
        decode_reauthenticate_response(proto::response::Response::ReauthenticateResponse(
            proto::ReauthenticateResponse {}
        ))
        .is_ok()
    );
    assert!(
        decode_reauthenticate_response(proto::response::Response::Error(proto::ErrorResponse {
            code: proto::ErrorCode::AuthenticationUnavailable as i32,
        }))
        .is_err()
    );
    assert!(
        decode_reauthenticate_response(proto::response::Response::RemoveXUserSelectionResponse(
            proto::RemoveXUserSelectionResponse {}
        ))
        .is_err()
    );

    let (tx, rx) = oneshot::channel();
    let (_, waiter) = ExternalRpc::GetCryptocurrencyEtf(tx).into_wire_and_waiter(1);
    waiter.resolve(proto::response::Response::RemoveXUserSelectionResponse(
        proto::RemoveXUserSelectionResponse {},
    ));
    assert!(matches!(
        rx.blocking_recv().expect("recv"),
        Err(KytrixError::Protocol { .. })
    ));

    let (tx, rx) = oneshot::channel();
    let (_, waiter) = ExternalRpc::GetCryptocurrencyEtf(tx).into_wire_and_waiter(2);
    waiter.resolve(proto::response::Response::Error(proto::ErrorResponse {
        code: proto::ErrorCode::RateLimit as i32,
    }));
    assert_eq!(
        rx.blocking_recv().expect("recv"),
        Err(KytrixError::RateLimited)
    );

    let (tx, rx) = oneshot::channel();
    let (_, waiter) =
        ExternalRpc::AddWalletSelection(WalletChain::Ethereum, SmolStr::new(valid_evm()), tx)
            .into_wire_and_waiter(3);
    waiter.resolve(
        proto::response::Response::AddEthereumWalletSelectionResponse(
            proto::AddEthereumWalletSelectionResponse { selection: None },
        ),
    );
    assert_eq!(
        rx.blocking_recv().expect("recv"),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    );

    let (tx, rx) = oneshot::channel();
    let (_, waiter) =
        ExternalRpc::AddWalletSelection(WalletChain::Solana, SmolStr::new(valid_sol()), tx)
            .into_wire_and_waiter(4);
    waiter.resolve(proto::response::Response::AddSolanaWalletSelectionResponse(
        proto::AddSolanaWalletSelectionResponse { selection: None },
    ));
    assert_eq!(
        rx.blocking_recv().expect("recv"),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    );

    let (tx, rx) = oneshot::channel();
    let (_, waiter) =
        ExternalRpc::AddXSelection(SmolStr::new_static("alice"), tx).into_wire_and_waiter(5);
    waiter.resolve(proto::response::Response::AddXUserSelectionResponse(
        proto::AddXUserSelectionResponse { selection: None },
    ));
    assert_eq!(
        rx.blocking_recv().expect("recv"),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    );

    let fail = RpcFailure::Rejected(KytrixError::Closed);
    let (t1, r1) = oneshot::channel();
    ExternalRpc::GetCryptocurrencyEtf(t1).fail(fail.clone());
    assert_eq!(r1.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t2, r2) = oneshot::channel();
    ExternalRpc::GetFinancialIndices(t2).fail(fail.clone());
    assert_eq!(r2.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t3, r3) = oneshot::channel();
    ExternalRpc::GetFinancialCalendar(t3).fail(fail.clone());
    assert_eq!(r3.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t4, r4) = oneshot::channel();
    ExternalRpc::GetFearAndGreed(t4).fail(fail.clone());
    assert_eq!(r4.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t5, r5) = oneshot::channel();
    ExternalRpc::GetPentagonPizza(t5).fail(fail.clone());
    assert_eq!(r5.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t6, r6) = oneshot::channel();
    ExternalRpc::GetWalletSelections(WalletChain::Ethereum, t6).fail(fail.clone());
    assert_eq!(r6.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t7, r7) = oneshot::channel();
    ExternalRpc::AddWalletSelection(WalletChain::Ethereum, SmolStr::new(valid_evm()), t7)
        .fail(fail.clone());
    assert_eq!(
        r7.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::Closed)
    );
    let (t8, r8) = oneshot::channel();
    ExternalRpc::RemoveWalletSelection(WalletChain::Solana, SmolStr::new(valid_sol()), t8)
        .fail(fail.clone());
    assert_eq!(
        r8.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::Closed)
    );
    let (t9, r9) = oneshot::channel();
    ExternalRpc::SearchXUsers(SmolStr::new_static("q"), t9).fail(fail.clone());
    assert_eq!(r9.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t10, r10) = oneshot::channel();
    ExternalRpc::GetXSelections(t10).fail(fail.clone());
    assert_eq!(r10.blocking_recv().unwrap(), Err(KytrixError::Closed));
    let (t11, r11) = oneshot::channel();
    ExternalRpc::AddXSelection(SmolStr::new_static("alice"), t11).fail(fail.clone());
    assert_eq!(
        r11.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::Closed)
    );
    let (t12, r12) = oneshot::channel();
    ExternalRpc::RemoveXSelection(SmolStr::new_static("123"), t12).fail(fail.clone());
    assert_eq!(
        r12.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::Closed)
    );
    let (t13, r13) = oneshot::channel();
    ExternalRpc::GetXPosts(t13).fail(fail);
    assert_eq!(r13.blocking_recv().unwrap(), Err(KytrixError::Closed));
}

#[test]
fn decode_server_messages_and_control_frames() {
    assert!(decode_server_message(&[0xff, 0xff, 0xff], 100).is_err());

    let empty = proto::ServerMessage { message: None }.encode_to_vec();
    assert!(decode_server_message(&empty, 100).is_err());

    let zero_id = proto::ServerMessage {
        message: Some(proto::server_message::Message::Response(proto::Response {
            id: 0,
            response: Some(proto::response::Response::ReauthenticateResponse(
                proto::ReauthenticateResponse {},
            )),
        })),
    }
    .encode_to_vec();
    assert!(decode_server_message(&zero_id, 100).is_err());

    let empty_resp = proto::ServerMessage {
        message: Some(proto::server_message::Message::Response(proto::Response {
            id: 1,
            response: None,
        })),
    }
    .encode_to_vec();
    assert!(decode_server_message(&empty_resp, 100).is_err());

    let ok_resp = proto::ServerMessage {
        message: Some(proto::server_message::Message::Response(proto::Response {
            id: 42,
            response: Some(proto::response::Response::ReauthenticateResponse(
                proto::ReauthenticateResponse {},
            )),
        })),
    }
    .encode_to_vec();
    assert!(matches!(
        decode_server_message(&ok_resp, 100),
        Ok(DecodedServerMessage::Response { id: 42, .. })
    ));

    let ch = proto::AuthChallenge {
        nonce: "valid_nonce-123".to_owned(),
        expires_at: 200,
    };
    let decoded_ch = decode_auth_challenge(ch.clone(), 100).expect("valid challenge");
    assert_eq!(decoded_ch.clone(), decoded_ch);
    assert!(!format!("{decoded_ch:?}").is_empty());
    assert_eq!(
        decoded_ch,
        DecodedAuthChallenge {
            nonce: SmolStr::new_static("valid_nonce-123"),
            expires_at: 200,
        }
    );

    let ch_bytes = proto::ServerMessage {
        message: Some(proto::server_message::Message::AuthChallenge(ch)),
    }
    .encode_to_vec();
    assert!(matches!(
        decode_server_message(&ch_bytes, 100),
        Ok(DecodedServerMessage::AuthChallenge(_))
    ));

    assert!(
        decode_auth_challenge(
            proto::AuthChallenge {
                nonce: String::new(),
                expires_at: 200,
            },
            100
        )
        .is_err()
    );
    assert!(
        decode_auth_challenge(
            proto::AuthChallenge {
                nonce: "a".repeat(201),
                expires_at: 200,
            },
            100
        )
        .is_err()
    );
    assert!(
        decode_auth_challenge(
            proto::AuthChallenge {
                nonce: "bad space".to_owned(),
                expires_at: 200,
            },
            100
        )
        .is_err()
    );
    assert!(
        decode_auth_challenge(
            proto::AuthChallenge {
                nonce: "ok".to_owned(),
                expires_at: 100,
            },
            100
        )
        .is_err()
    );

    let ss_proto = proto::SessionState {
        entitlement_revision: 5,
        entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Pro as i32,
        entitlement_values: [
            (
                "news".to_owned(),
                proto::types::v1::EntitlementFeatureValue {
                    value: Some(proto::types::v1::entitlement_feature_value::Value::Enabled(
                        true,
                    )),
                },
            ),
            (
                "x".to_owned(),
                proto::types::v1::EntitlementFeatureValue {
                    value: Some(proto::types::v1::entitlement_feature_value::Value::Limit(
                        10,
                    )),
                },
            ),
        ]
        .into_iter()
        .collect(),
        entitlement_features: vec![
            proto::types::v1::EntitlementFeature {
                key: "news".to_owned(),
                display_name_zh: "新闻".to_owned(),
                display_name_en: "News".to_owned(),
                description: "Real-time news".to_owned(),
                value_type: proto::types::v1::EntitlementFeatureValueType::Bool as i32,
                unit: String::new(),
                min_value: 0,
                max_value: 1,
                sort_order: 1,
            },
            proto::types::v1::EntitlementFeature {
                key: "x".to_owned(),
                display_name_zh: "X".to_owned(),
                display_name_en: "X".to_owned(),
                description: "X accounts".to_owned(),
                value_type: proto::types::v1::EntitlementFeatureValueType::Limit as i32,
                unit: "accounts".to_owned(),
                min_value: 0,
                max_value: 100,
                sort_order: 2,
            },
        ],
        next_change_at: Some(1_700_000_000),
    };
    let ss_bytes = proto::ServerMessage {
        message: Some(proto::server_message::Message::SessionState(
            ss_proto.clone(),
        )),
    }
    .encode_to_vec();
    let Ok(DecodedServerMessage::SessionState(ent)) = decode_server_message(&ss_bytes, 100) else {
        panic!("expected session state");
    };
    assert_eq!(ent.plan, PlanCode::Pro);
    assert_eq!(
        ent.values.get("news"),
        Some(&EntitlementValue::Enabled(true))
    );
    assert_eq!(ent.values.get("x"), Some(&EntitlementValue::Limit(10)));
    assert_eq!(ent.next_change_at, UnixMillis::from_secs(1_700_000_000));

    let free_ss = proto::SessionState {
        entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Free as i32,
        next_change_at: None,
        ..Default::default()
    };
    assert_eq!(decode_session_state(free_ss).unwrap().plan, PlanCode::Free);
    let plus_ss = proto::SessionState {
        entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Plus as i32,
        ..Default::default()
    };
    assert_eq!(decode_session_state(plus_ss).unwrap().plan, PlanCode::Plus);
    assert!(decode_session_state(proto::SessionState::default()).is_err());
    assert!(
        decode_session_state(proto::SessionState {
            entitlement_plan_code: 99,
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        decode_session_state(proto::SessionState {
            entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Free as i32,
            entitlement_values: [(
                String::new(),
                proto::types::v1::EntitlementFeatureValue {
                    value: Some(proto::types::v1::entitlement_feature_value::Value::Enabled(
                        true,
                    )),
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        decode_session_state(proto::SessionState {
            entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Free as i32,
            entitlement_values: [(
                "news".to_owned(),
                proto::types::v1::EntitlementFeatureValue { value: None },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        decode_session_state(proto::SessionState {
            entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Free as i32,
            entitlement_features: vec![proto::types::v1::EntitlementFeature {
                key: String::new(),
                value_type: proto::types::v1::EntitlementFeatureValueType::Bool as i32,
                ..Default::default()
            }],
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        decode_session_state(proto::SessionState {
            entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Free as i32,
            entitlement_features: vec![proto::types::v1::EntitlementFeature {
                key: "k".to_owned(),
                value_type: 0,
                ..Default::default()
            }],
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        decode_session_state(proto::SessionState {
            entitlement_plan_code: proto::types::v1::EntitlementPlanCode::Free as i32,
            next_change_at: Some(-1),
            ..Default::default()
        })
        .is_err()
    );
}

#[test]
fn decode_domains_1_to_7_validation_and_roundtrips() {
    assert!(decode_event(proto::Event { event: None }).is_err());

    let news_ok = proto::types::v1::News {
        kind: proto::types::v1::NewsKind::General as i32,
        title: Some("Headline".to_owned()),
        content: "Body".to_owned(),
        timestamp: 1000,
    };
    let ev = decode_event(proto::Event {
        event: Some(proto::event::Event::News(news_ok)),
    })
    .unwrap();
    assert_eq!(ev.clone(), ev);
    assert!(!format!("{ev:?}").is_empty());
    assert_eq!(
        decode_news(proto::types::v1::News {
            kind: proto::types::v1::NewsKind::Crypto as i32,
            title: None,
            content: "c".to_owned(),
            timestamp: 0,
        })
        .unwrap()
        .kind,
        NewsKind::Crypto
    );
    assert_eq!(
        decode_news(proto::types::v1::News {
            kind: proto::types::v1::NewsKind::Political as i32,
            title: None,
            content: "p".to_owned(),
            timestamp: 0,
        })
        .unwrap()
        .kind,
        NewsKind::Political
    );
    assert!(
        decode_news(proto::types::v1::News {
            kind: 0,
            title: None,
            content: "x".to_owned(),
            timestamp: 0,
        })
        .is_err()
    );
    assert!(
        decode_news(proto::types::v1::News {
            kind: 1,
            title: None,
            content: String::new(),
            timestamp: 0,
        })
        .is_err()
    );
    assert!(
        decode_news(proto::types::v1::News {
            kind: 1,
            title: None,
            content: "x".to_owned(),
            timestamp: -5,
        })
        .is_err()
    );

    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse { indices: None }).is_err()
    );
    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse {
            indices: Some(proto::types::v1::FinancialIndices {
                categories: vec![proto::types::v1::FinancialIndexCategory {
                    code: String::new(),
                    name: None,
                }],
                indices: Vec::new(),
            }),
        })
        .is_err()
    );
    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse {
            indices: Some(proto::types::v1::FinancialIndices {
                categories: vec![proto::types::v1::FinancialIndexCategory {
                    code: "us".to_owned(),
                    name: None,
                }],
                indices: Vec::new(),
            }),
        })
        .is_err()
    );
    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse {
            indices: Some(proto::types::v1::FinancialIndices {
                categories: Vec::new(),
                indices: vec![proto::types::v1::FinancialIndexDefinition {
                    code: String::new(),
                    category: "us".to_owned(),
                    name: None,
                    request_code: "SPX".to_owned(),
                }],
            }),
        })
        .is_err()
    );
    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse {
            indices: Some(proto::types::v1::FinancialIndices {
                categories: Vec::new(),
                indices: vec![proto::types::v1::FinancialIndexDefinition {
                    code: "SPX".to_owned(),
                    category: String::new(),
                    name: None,
                    request_code: "SPX".to_owned(),
                }],
            }),
        })
        .is_err()
    );
    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse {
            indices: Some(proto::types::v1::FinancialIndices {
                categories: Vec::new(),
                indices: vec![proto::types::v1::FinancialIndexDefinition {
                    code: "SPX".to_owned(),
                    category: "us".to_owned(),
                    name: None,
                    request_code: String::new(),
                }],
            }),
        })
        .is_err()
    );
    assert!(
        decode_financial_indices(proto::GetFinancialIndicesResponse {
            indices: Some(proto::types::v1::FinancialIndices {
                categories: Vec::new(),
                indices: vec![proto::types::v1::FinancialIndexDefinition {
                    code: "SPX".to_owned(),
                    category: "us".to_owned(),
                    name: None,
                    request_code: "SPX".to_owned(),
                }],
            }),
        })
        .is_err()
    );

    let tick_ok = proto::types::v1::FinancialIndex {
        code: "SPX".to_owned(),
        last_price: 500_000,
        open_price: 499_000,
        high_price: 501_000,
        low_price: 498_000,
        close_price: 499_500,
        is_trading: true,
        timestamp: 1000,
    };
    let ev_fi = decode_event(proto::Event {
        event: Some(proto::event::Event::FinancialIndex(tick_ok.clone())),
    })
    .unwrap();
    assert!(matches!(ev_fi, DecodedEvent::FinancialIndex(_)));
    assert!(
        decode_financial_index_tick(proto::types::v1::FinancialIndex {
            code: "bad code".to_owned(),
            ..tick_ok.clone()
        })
        .is_err()
    );
    assert!(
        decode_financial_index_tick(proto::types::v1::FinancialIndex {
            timestamp: -1,
            ..tick_ok
        })
        .is_err()
    );
    assert!(validate_index_code(&"A".repeat(65)).is_err());

    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: None,
        })
        .is_err()
    );
    let etf_ok = proto::types::v1::CryptocurrencyEtf {
        btc: [(
            "2026-01-01".to_owned(),
            proto::types::v1::cryptocurrency_etf::Btc::default(),
        )]
        .into_iter()
        .collect(),
        eth: [(
            "2026-01-01".to_owned(),
            proto::types::v1::cryptocurrency_etf::Eth::default(),
        )]
        .into_iter()
        .collect(),
        sol: [(
            "2026-01-01".to_owned(),
            proto::types::v1::cryptocurrency_etf::Sol::default(),
        )]
        .into_iter()
        .collect(),
        hype: [(
            "2026-01-01".to_owned(),
            proto::types::v1::cryptocurrency_etf::Hype::default(),
        )]
        .into_iter()
        .collect(),
        timestamp: 100,
    };
    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: Some(etf_ok.clone()),
        })
        .is_ok()
    );
    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: Some(proto::types::v1::CryptocurrencyEtf {
                timestamp: -1,
                ..Default::default()
            }),
        })
        .is_err()
    );
    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: Some(proto::types::v1::CryptocurrencyEtf {
                btc: [(String::new(), Default::default())].into_iter().collect(),
                ..Default::default()
            }),
        })
        .is_err()
    );
    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: Some(proto::types::v1::CryptocurrencyEtf {
                eth: [(String::new(), Default::default())].into_iter().collect(),
                ..Default::default()
            }),
        })
        .is_err()
    );
    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: Some(proto::types::v1::CryptocurrencyEtf {
                sol: [(String::new(), Default::default())].into_iter().collect(),
                ..Default::default()
            }),
        })
        .is_err()
    );
    assert!(
        decode_cryptocurrency_etf(proto::GetCryptocurrencyEtfResponse {
            cryptocurrency_etf: Some(proto::types::v1::CryptocurrencyEtf {
                hype: [(String::new(), Default::default())].into_iter().collect(),
                ..Default::default()
            }),
        })
        .is_err()
    );

    assert!(
        decode_financial_calendar(proto::GetFinancialCalendarResponse {
            financial_calendar: None,
        })
        .is_err()
    );
    assert!(
        decode_financial_calendar(proto::GetFinancialCalendarResponse {
            financial_calendar: Some(proto::types::v1::FinancialCalendar {
                events: Vec::new(),
                timestamp: -1,
            }),
        })
        .is_err()
    );
    let cal_ok = decode_financial_calendar(proto::GetFinancialCalendarResponse {
        financial_calendar: Some(proto::types::v1::FinancialCalendar {
            events: vec![
                proto::types::v1::FinancialCalendarEvent {
                    year: 2026,
                    month: 1,
                    day: 1,
                    seconds_of_day: None,
                    country_code: "US".to_owned(),
                    name: "A".to_owned(),
                    importance: 0,
                    reference: None,
                },
                proto::types::v1::FinancialCalendarEvent {
                    year: 2026,
                    month: 1,
                    day: 2,
                    seconds_of_day: Some(100),
                    country_code: "US".to_owned(),
                    name: "B".to_owned(),
                    importance: 1,
                    reference: Some("r".to_owned()),
                },
                proto::types::v1::FinancialCalendarEvent {
                    year: 2026,
                    month: 1,
                    day: 3,
                    seconds_of_day: Some(86_399),
                    country_code: "US".to_owned(),
                    name: "C".to_owned(),
                    importance: 2,
                    reference: None,
                },
                proto::types::v1::FinancialCalendarEvent {
                    year: 2026,
                    month: 1,
                    day: 4,
                    seconds_of_day: None,
                    country_code: "US".to_owned(),
                    name: "D".to_owned(),
                    importance: 3,
                    reference: None,
                },
            ],
            timestamp: 100,
        }),
    })
    .unwrap();
    assert_eq!(cal_ok.events[0].importance, CalendarImportance::Unspecified);
    assert_eq!(cal_ok.events[1].importance, CalendarImportance::Low);
    assert_eq!(cal_ok.events[2].importance, CalendarImportance::Medium);
    assert_eq!(cal_ok.events[3].importance, CalendarImportance::High);

    for bad_ev in [
        proto::types::v1::FinancialCalendarEvent {
            year: 0,
            month: 1,
            day: 1,
            seconds_of_day: None,
            country_code: "US".to_owned(),
            name: "A".to_owned(),
            importance: 1,
            reference: None,
        },
        proto::types::v1::FinancialCalendarEvent {
            year: 2026,
            month: 13,
            day: 1,
            seconds_of_day: None,
            country_code: "US".to_owned(),
            name: "A".to_owned(),
            importance: 1,
            reference: None,
        },
        proto::types::v1::FinancialCalendarEvent {
            year: 2026,
            month: 1,
            day: 32,
            seconds_of_day: None,
            country_code: "US".to_owned(),
            name: "A".to_owned(),
            importance: 1,
            reference: None,
        },
        proto::types::v1::FinancialCalendarEvent {
            year: 2026,
            month: 1,
            day: 1,
            seconds_of_day: Some(86_400),
            country_code: "US".to_owned(),
            name: "A".to_owned(),
            importance: 1,
            reference: None,
        },
        proto::types::v1::FinancialCalendarEvent {
            year: 2026,
            month: 1,
            day: 1,
            seconds_of_day: None,
            country_code: String::new(),
            name: "A".to_owned(),
            importance: 1,
            reference: None,
        },
        proto::types::v1::FinancialCalendarEvent {
            year: 2026,
            month: 1,
            day: 1,
            seconds_of_day: None,
            country_code: "US".to_owned(),
            name: String::new(),
            importance: 1,
            reference: None,
        },
        proto::types::v1::FinancialCalendarEvent {
            year: 2026,
            month: 1,
            day: 1,
            seconds_of_day: None,
            country_code: "US".to_owned(),
            name: "A".to_owned(),
            importance: 99,
            reference: None,
        },
    ] {
        assert!(
            decode_financial_calendar(proto::GetFinancialCalendarResponse {
                financial_calendar: Some(proto::types::v1::FinancialCalendar {
                    events: vec![bad_ev],
                    timestamp: 0,
                }),
            })
            .is_err()
        );
    }

    assert!(
        decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
            coin_market_cap_fear_and_greed_index: None,
        })
        .is_err()
    );
    assert!(
        decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
            coin_market_cap_fear_and_greed_index: Some(
                proto::types::v1::CoinMarketCapFearAndGreedIndex {
                    current: 101,
                    ..Default::default()
                },
            ),
        })
        .is_err()
    );
    assert!(
        decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
            coin_market_cap_fear_and_greed_index: Some(
                proto::types::v1::CoinMarketCapFearAndGreedIndex {
                    current: 50,
                    timestamp: -1,
                    ..Default::default()
                },
            ),
        })
        .is_err()
    );
    for bad_fng in [
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            last_month: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            last_year: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            yearly_high: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            yearly_low: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
    ] {
        assert!(
            decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
                coin_market_cap_fear_and_greed_index: Some(bad_fng),
            })
            .is_err()
        );
    }
    assert!(
        decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
            coin_market_cap_fear_and_greed_index: Some(
                proto::types::v1::CoinMarketCapFearAndGreedIndex {
                    current: 50,
                    yesterday: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: String::new(),
                        score: 50,
                    }),
                    ..Default::default()
                },
            ),
        })
        .is_err()
    );
    assert!(
        decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
            coin_market_cap_fear_and_greed_index: Some(
                proto::types::v1::CoinMarketCapFearAndGreedIndex {
                    current: 50,
                    last_week: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2026-01-01".to_owned(),
                        score: 101,
                    }),
                    ..Default::default()
                },
            ),
        })
        .is_err()
    );
    for bad_fng in [
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            last_month: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            last_year: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            yearly_high: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
        proto::types::v1::CoinMarketCapFearAndGreedIndex {
            current: 50,
            yearly_low: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                date: String::new(),
                score: 50,
            }),
            ..Default::default()
        },
    ] {
        assert!(
            decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
                coin_market_cap_fear_and_greed_index: Some(bad_fng),
            })
            .is_err()
        );
    }
    assert!(
        decode_fear_and_greed(proto::GetCoinMarketCapFearAndGreedIndexResponse {
            coin_market_cap_fear_and_greed_index: Some(
                proto::types::v1::CoinMarketCapFearAndGreedIndex {
                    current: 50,
                    yesterday: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2026-01-01".to_owned(),
                        score: 40,
                    }),
                    last_week: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2025-12-25".to_owned(),
                        score: 45,
                    }),
                    last_month: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2025-12-01".to_owned(),
                        score: 55,
                    }),
                    last_year: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2025-01-01".to_owned(),
                        score: 60,
                    }),
                    yearly_high: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2025-06-01".to_owned(),
                        score: 90,
                    }),
                    yearly_low: Some(proto::types::v1::CoinMarketCapFearAndGreedIndexPoint {
                        date: "2025-03-01".to_owned(),
                        score: 10,
                    }),
                    timestamp: 1000,
                },
            ),
        })
        .is_ok()
    );

    assert!(
        decode_pentagon_pizza(proto::GetPentagonPizzaIndexResponse {
            pentagon_pizza_index: None,
        })
        .is_err()
    );
    assert!(
        decode_pentagon_pizza(proto::GetPentagonPizzaIndexResponse {
            pentagon_pizza_index: Some(proto::types::v1::PentagonPizzaIndex {
                defcon_level: 3,
                observed_at: -1,
                timestamp: 0,
            }),
        })
        .is_err()
    );
    assert!(
        decode_pentagon_pizza(proto::GetPentagonPizzaIndexResponse {
            pentagon_pizza_index: Some(proto::types::v1::PentagonPizzaIndex {
                defcon_level: 3,
                observed_at: 0,
                timestamp: -1,
            }),
        })
        .is_err()
    );

    assert_eq!(encode_shipping_area(ShippingArea::Hormuz), 1);
    assert_eq!(decode_shipping_area(1).unwrap(), ShippingArea::Hormuz);
    assert!(decode_shipping_area(0).is_err());
    assert!(decode_shipping_area(99).is_err());

    let ship_ok = proto::types::v1::GlobalShippingChokepointShip {
        mmsi: 123,
        imo: 456,
        call_sign: "CS".to_owned(),
        name: "Vessel".to_owned(),
        destination: "Port".to_owned(),
        ship_type: 70,
        flag_mid: 200,
        draught: 100,
        dim_to_bow: 10,
        dim_to_stern: 20,
        dim_to_port: 5,
        dim_to_starboard: 5,
        eta_month: 1,
        eta_day: 2,
        eta_hour: 3,
        eta_minute: 4,
        static_updated_at: 0,
    };
    let pos_ok = proto::types::v1::GlobalShippingChokepointPosition {
        mmsi: 123,
        latitude: 26_500_000,
        longitude: 56_200_000,
        sog: 100,
        cog: 900,
        heading: 90,
        nav_status: 0,
        last_update: 1000,
    };
    let ship_ev = proto::types::v1::GlobalShippingChokepointEvent {
        area: 1,
        epoch: 1,
        sequence: 1,
        base: 0,
        keyframe: true,
        ships: vec![ship_ok.clone()],
        positions: vec![pos_ok],
        removed: vec![999],
        timestamp: 1000,
    };
    assert!(matches!(
        decode_event(proto::Event {
            event: Some(proto::event::Event::GlobalShippingChokepointEvent(
                ship_ev.clone(),
            )),
        }),
        Ok(DecodedEvent::Shipping(_))
    ));
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            area: 0,
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            timestamp: -1,
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            ships: vec![proto::types::v1::GlobalShippingChokepointShip {
                mmsi: 0,
                ..ship_ok.clone()
            }],
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            ships: vec![proto::types::v1::GlobalShippingChokepointShip {
                static_updated_at: -1,
                ..ship_ok
            }],
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            positions: vec![proto::types::v1::GlobalShippingChokepointPosition {
                mmsi: 0,
                ..pos_ok
            }],
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            positions: vec![proto::types::v1::GlobalShippingChokepointPosition {
                latitude: 90_000_001,
                ..pos_ok
            }],
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            positions: vec![proto::types::v1::GlobalShippingChokepointPosition {
                longitude: -180_000_001,
                ..pos_ok
            }],
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            positions: vec![proto::types::v1::GlobalShippingChokepointPosition {
                last_update: -1,
                ..pos_ok
            }],
            ..ship_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_shipping_event(proto::types::v1::GlobalShippingChokepointEvent {
            removed: vec![0],
            ..ship_ev
        })
        .is_err()
    );
}

#[test]
fn decode_domains_8_9_10_wallets_and_x() {
    assert_eq!(
        normalize_wallet_address(
            WalletChain::Ethereum,
            " 0X0123456789ABCDEF0123456789abcdef01234567 "
        )
        .unwrap()
        .as_str(),
        valid_evm()
    );
    assert!(normalize_wallet_address(WalletChain::Ethereum, "bad").is_err());
    assert_eq!(
        normalize_wallet_address(WalletChain::Solana, &format!(" {} ", valid_sol()))
            .unwrap()
            .as_str(),
        valid_sol()
    );
    assert!(normalize_wallet_address(WalletChain::Solana, "bad").is_err());
    assert!(is_canonical_solana_address(&valid_sol()));
    assert!(!is_canonical_solana_address("1111"));

    assert!(validate_decimal_uint_bound("0", "100"));
    assert!(validate_decimal_uint_bound("100", "200"));
    assert!(validate_decimal_uint_bound("100", "100"));
    assert!(validate_decimal_uint_bound("100.00", "100"));
    assert!(validate_decimal_uint_bound("99.999", "100"));
    assert!(!validate_decimal_uint_bound("", "100"));
    assert!(!validate_decimal_uint_bound(&"1".repeat(129), "100"));
    assert!(!validate_decimal_uint_bound("-1", "100"));
    assert!(!validate_decimal_uint_bound("01", "100"));
    assert!(!validate_decimal_uint_bound("1.", "100"));
    assert!(!validate_decimal_uint_bound(".5", "100"));
    assert!(!validate_decimal_uint_bound("1.a", "100"));
    assert!(!validate_decimal_uint_bound("101", "100"));
    assert!(!validate_decimal_uint_bound("1000", "100"));
    assert!(!validate_decimal_uint_bound("100.01", "100"));

    let eth_page = decode_eth_wallet_selections(proto::GetEthereumWalletSelectionsResponse {
        selections: vec![
            proto::types::v1::EthereumWalletSelection {
                address: valid_evm_2(),
                created_at: 100,
            },
            proto::types::v1::EthereumWalletSelection {
                address: valid_evm(),
                created_at: 200,
            },
        ],
        ethereum_wallet_monitor_address_limit: 50,
    })
    .unwrap();
    assert_eq!(eth_page.selections[0].address.as_str(), valid_evm());
    assert_eq!(eth_page.selections[1].address.as_str(), valid_evm_2());

    assert!(
        decode_eth_wallet_selections(proto::GetEthereumWalletSelectionsResponse {
            selections: vec![
                proto::types::v1::EthereumWalletSelection {
                    address: valid_evm(),
                    created_at: 1,
                };
                MAX_WALLET_SELECTIONS + 1
            ],
            ethereum_wallet_monitor_address_limit: 50,
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_selections(proto::GetEthereumWalletSelectionsResponse {
            selections: vec![proto::types::v1::EthereumWalletSelection {
                address: "bad".to_owned(),
                created_at: 1,
            }],
            ethereum_wallet_monitor_address_limit: 50,
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_selection(proto::AddEthereumWalletSelectionResponse { selection: None })
            .is_err()
    );
    assert!(
        decode_eth_wallet_selection(proto::AddEthereumWalletSelectionResponse {
            selection: Some(proto::types::v1::EthereumWalletSelection {
                address: "0x0123456789ABCDEF0123456789abcdef01234567".to_owned(),
                created_at: 1,
            }),
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_selection(proto::AddEthereumWalletSelectionResponse {
            selection: Some(proto::types::v1::EthereumWalletSelection {
                address: valid_evm(),
                created_at: -1,
            }),
        })
        .is_err()
    );

    let eth_ev = proto::types::v1::EthereumWalletEvent {
        event_id: "ev1".to_owned(),
        from_address: valid_evm(),
        to_address: valid_evm_2(),
        amount: "123.45".to_owned(),
        token_symbol: "ETH".to_owned(),
        timestamp: 1_700_000_000,
    };
    let DecodedEvent::WalletTransfer(wt) = decode_event(proto::Event {
        event: Some(proto::event::Event::EthereumWalletEvent(eth_ev.clone())),
    })
    .unwrap() else {
        panic!("expected wallet transfer");
    };
    assert_eq!(wt.timestamp, UnixMillis::from_secs(1_700_000_000).unwrap());

    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            event_id: String::new(),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            event_id: "x".repeat(513),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            token_symbol: String::new(),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            token_symbol: "T".repeat(65),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            from_address: "bad".to_owned(),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            to_address: "bad".to_owned(),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            amount:
                "999999999999999999999999999999999999999999999999999999999999999999999999999999"
                    .to_owned(),
            ..eth_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_eth_wallet_event(proto::types::v1::EthereumWalletEvent {
            timestamp: -1,
            ..eth_ev
        })
        .is_err()
    );

    let sol_page = decode_sol_wallet_selections(proto::GetSolanaWalletSelectionsResponse {
        selections: vec![
            proto::types::v1::SolanaWalletSelection {
                address: valid_sol_2(),
                created_at: 100,
            },
            proto::types::v1::SolanaWalletSelection {
                address: valid_sol(),
                created_at: 200,
            },
        ],
        solana_wallet_monitor_address_limit: 50,
    })
    .unwrap();
    assert_eq!(sol_page.selections[0].address.as_str(), valid_sol());
    assert!(
        decode_sol_wallet_selections(proto::GetSolanaWalletSelectionsResponse {
            selections: vec![
                proto::types::v1::SolanaWalletSelection {
                    address: valid_sol(),
                    created_at: 1,
                };
                MAX_WALLET_SELECTIONS + 1
            ],
            solana_wallet_monitor_address_limit: 50,
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_selections(proto::GetSolanaWalletSelectionsResponse {
            selections: vec![proto::types::v1::SolanaWalletSelection {
                address: "bad".to_owned(),
                created_at: 1,
            }],
            solana_wallet_monitor_address_limit: 50,
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_selection(proto::AddSolanaWalletSelectionResponse { selection: None })
            .is_err()
    );
    assert!(
        decode_sol_wallet_selection(proto::AddSolanaWalletSelectionResponse {
            selection: Some(proto::types::v1::SolanaWalletSelection {
                address: "bad".to_owned(),
                created_at: 1,
            }),
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_selection(proto::AddSolanaWalletSelectionResponse {
            selection: Some(proto::types::v1::SolanaWalletSelection {
                address: valid_sol(),
                created_at: -1,
            }),
        })
        .is_err()
    );

    let sol_ev = proto::types::v1::SolanaWalletEvent {
        event_id: "sev1".to_owned(),
        from_address: valid_sol(),
        to_address: valid_sol_2(),
        amount: "18446744073709551615".to_owned(),
        token_symbol: "SOL".to_owned(),
        timestamp: 1_700_000_000,
    };
    let DecodedEvent::WalletTransfer(swt) = decode_event(proto::Event {
        event: Some(proto::event::Event::SolanaWalletEvent(sol_ev.clone())),
    })
    .unwrap() else {
        panic!("expected sol wallet transfer");
    };
    assert_eq!(swt.chain, WalletChain::Solana);
    assert_eq!(swt.timestamp, UnixMillis::from_secs(1_700_000_000).unwrap());

    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            event_id: String::new(),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            event_id: "x".repeat(513),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            token_symbol: String::new(),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            token_symbol: "S".repeat(65),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            from_address: "bad".to_owned(),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            to_address: "bad".to_owned(),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            amount: "18446744073709551616".to_owned(),
            ..sol_ev.clone()
        })
        .is_err()
    );
    assert!(
        decode_sol_wallet_event(proto::types::v1::SolanaWalletEvent {
            timestamp: -1,
            ..sol_ev
        })
        .is_err()
    );

    assert_eq!(
        validate_x_search_query("  alice  ").unwrap().as_str(),
        "alice"
    );
    assert!(validate_x_search_query("   ").is_err());
    assert!(validate_x_search_query(&"a".repeat(101)).is_err());

    assert_eq!(
        validate_x_username("  Alice_01 ").unwrap().as_str(),
        "Alice_01"
    );
    assert!(validate_x_username("").is_err());
    assert!(validate_x_username("a".repeat(16).as_str()).is_err());
    assert!(validate_x_username("bad-name").is_err());

    assert_eq!(validate_x_user_id(" 12345 ").unwrap().as_str(), "12345");
    assert!(validate_x_user_id("").is_err());
    assert!(validate_x_user_id(&"1".repeat(33)).is_err());
    assert!(validate_x_user_id("12a").is_err());

    assert!(validate_media_dims(0, 0));
    assert!(validate_media_dims(1920, 1080));
    assert!(!validate_media_dims(0, 10));
    assert!(!validate_media_dims(10, 0));
    assert!(!validate_media_dims(16_385, 1));
    assert!(!validate_media_dims(1, 16_385));
    assert!(!validate_media_dims(16_000, 16_000));

    assert!(validate_https_url("https://pbs.twimg.com/a.jpg"));
    assert!(!validate_https_url("http://pbs.twimg.com/a.jpg"));
    assert!(!validate_https_url("https://user@pbs.twimg.com/a.jpg"));
    assert!(!validate_https_url("https://:pass@pbs.twimg.com/a.jpg"));
    assert!(!validate_https_url("not a url"));
    assert!(!validate_https_url(&format!(
        "https://pbs.twimg.com/{}",
        "a".repeat(2040)
    )));

    assert!(
        decode_x_user_profile(proto::types::v1::XUserProfile {
            x_user_id: "bad".to_owned(),
            ..sample_x_profile("1", "a")
        })
        .is_err()
    );
    assert!(
        decode_x_user_profile(proto::types::v1::XUserProfile {
            username: "bad-name".to_owned(),
            ..sample_x_profile("1", "a")
        })
        .is_err()
    );
    assert!(
        decode_x_user_profile(proto::types::v1::XUserProfile {
            avatar_url: "http://insecure.example/a.jpg".to_owned(),
            ..sample_x_profile("1", "a")
        })
        .is_err()
    );
    assert!(matches!(
        decode_event(proto::Event {
            event: Some(proto::event::Event::XUserProfile(sample_x_profile(
                "1", "a"
            ))),
        }),
        Ok(DecodedEvent::XUserProfile(_))
    ));

    assert!(
        decode_x_search_users(proto::SearchXUserResponse {
            profiles: vec![sample_x_profile("1", "a"); MAX_X_SEARCH_PROFILES + 1],
        })
        .is_err()
    );
    assert!(
        decode_x_search_users(proto::SearchXUserResponse {
            profiles: vec![proto::types::v1::XUserProfile {
                x_user_id: "bad".to_owned(),
                ..sample_x_profile("1", "a")
            }],
        })
        .is_err()
    );

    let x_sels = decode_x_selections(proto::GetXUserSelectionsResponse {
        selections: vec![
            proto::types::v1::XUserSelection {
                x_user_id: "1".to_owned(),
                selection_status: proto::types::v1::XUserSelectionStatus::Pending as i32,
                created_at: 10,
                updated_at: 20,
                profile: None,
            },
            proto::types::v1::XUserSelection {
                x_user_id: "2".to_owned(),
                selection_status: proto::types::v1::XUserSelectionStatus::Paused as i32,
                created_at: 10,
                updated_at: 20,
                profile: None,
            },
            proto::types::v1::XUserSelection {
                x_user_id: "3".to_owned(),
                selection_status: proto::types::v1::XUserSelectionStatus::Active as i32,
                created_at: 10,
                updated_at: 20,
                profile: Some(sample_x_profile("3", "three")),
            },
        ],
        x_account_limit: 10,
    })
    .unwrap();
    assert_eq!(x_sels.selections[0].status, XSelectionStatus::Pending);
    assert_eq!(x_sels.selections[1].status, XSelectionStatus::Paused);
    assert_eq!(x_sels.selections[2].status, XSelectionStatus::Active);

    assert!(
        decode_x_selections(proto::GetXUserSelectionsResponse {
            selections: vec![
                proto::types::v1::XUserSelection {
                    x_user_id: "1".to_owned(),
                    selection_status: 1,
                    created_at: 0,
                    updated_at: 0,
                    profile: None,
                };
                MAX_X_SELECTIONS + 1
            ],
            x_account_limit: 10,
        })
        .is_err()
    );
    assert!(
        decode_x_selections(proto::GetXUserSelectionsResponse {
            selections: vec![proto::types::v1::XUserSelection {
                x_user_id: "bad".to_owned(),
                selection_status: 1,
                created_at: 0,
                updated_at: 0,
                profile: None,
            }],
            x_account_limit: 10,
        })
        .is_err()
    );
    assert!(decode_x_selection(proto::AddXUserSelectionResponse { selection: None }).is_err());
    for bad_sel in [
        proto::types::v1::XUserSelection {
            x_user_id: "bad".to_owned(),
            selection_status: 1,
            created_at: 0,
            updated_at: 0,
            profile: None,
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 0,
            created_at: 0,
            updated_at: 0,
            profile: None,
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 1,
            created_at: -1,
            updated_at: 0,
            profile: None,
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 1,
            created_at: 0,
            updated_at: -1,
            profile: None,
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 2,
            created_at: 0,
            updated_at: 0,
            profile: None,
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 2,
            created_at: 0,
            updated_at: 0,
            profile: Some(sample_x_profile("2", "other")),
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 1,
            created_at: 0,
            updated_at: 0,
            profile: Some(sample_x_profile("1", "one")),
        },
        proto::types::v1::XUserSelection {
            x_user_id: "1".to_owned(),
            selection_status: 2,
            created_at: 0,
            updated_at: 0,
            profile: Some(proto::types::v1::XUserProfile {
                x_user_id: "bad".to_owned(),
                ..sample_x_profile("1", "one")
            }),
        },
    ] {
        assert!(
            decode_x_selection(proto::AddXUserSelectionResponse {
                selection: Some(bad_sel),
            })
            .is_err()
        );
    }

    let depth2 = proto::types::v1::XPost {
        reference: Some(proto::types::v1::x_post::Reference::Repost(Box::new(
            proto::types::v1::XPost {
                reference: Some(proto::types::v1::x_post::Reference::Quote(Box::new(
                    sample_x_post("p3", "3"),
                ))),
                ..sample_x_post("p2", "2")
            },
        ))),
        media: vec![
            proto::types::v1::XPostMedia {
                content: Some(proto::types::v1::x_post_media::Content::Image(
                    proto::types::v1::x_post_media::Image {
                        image_url: "https://pbs.twimg.com/img.jpg".to_owned(),
                        width: 100,
                        height: 100,
                    },
                )),
            },
            proto::types::v1::XPostMedia {
                content: Some(proto::types::v1::x_post_media::Content::Video(
                    proto::types::v1::x_post_media::Video {
                        playback_url: "https://video.twimg.com/v.mp4".to_owned(),
                        thumbnail_url: "https://pbs.twimg.com/t.jpg".to_owned(),
                        width: 0,
                        height: 0,
                    },
                )),
            },
            proto::types::v1::XPostMedia {
                content: Some(proto::types::v1::x_post_media::Content::Gif(
                    proto::types::v1::x_post_media::Gif {
                        animation_url: "https://video.twimg.com/g.mp4".to_owned(),
                        image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
                        width: 200,
                        height: 200,
                    },
                )),
            },
        ],
        ..sample_x_post("p1", "1")
    };
    let decoded_depth2 = decode_x_post(depth2.clone(), 0).unwrap();
    assert!(matches!(
        decoded_depth2.reference,
        Some(XPostReference::Repost(_))
    ));
    assert!(matches!(decoded_depth2.media[0], XMedia::Image { .. }));
    assert!(matches!(decoded_depth2.media[1], XMedia::Video { .. }));
    assert!(matches!(decoded_depth2.media[2], XMedia::Gif { .. }));

    let DecodedEvent::XPost(ev_post) = decode_event(proto::Event {
        event: Some(proto::event::Event::XPost(depth2.clone())),
    })
    .unwrap() else {
        panic!("expected xpost");
    };
    assert_eq!(ev_post.post_id.as_str(), "p1");

    let batch_ok = decode_x_posts(proto::GetXPostsResponse {
        posts: Some(proto::types::v1::XPosts {
            posts: vec![depth2.clone()],
            profiles: vec![
                sample_x_profile("1", "u1"),
                sample_x_profile("2", "u2"),
                sample_x_profile("3", "u3"),
            ],
        }),
    })
    .unwrap();
    assert_eq!(batch_ok.posts.len(), 1);
    assert_eq!(batch_ok.profiles.len(), 3);

    let depth3 = proto::types::v1::XPost {
        reference: Some(proto::types::v1::x_post::Reference::Quote(Box::new(depth2))),
        ..sample_x_post("p0", "0")
    };
    assert!(decode_x_post(depth3, 0).is_err());

    assert!(
        decode_x_post(
            proto::types::v1::XPost {
                post_id: String::new(),
                ..sample_x_post("p1", "1")
            },
            0
        )
        .is_err()
    );
    assert!(
        decode_x_post(
            proto::types::v1::XPost {
                post_id: "x".repeat(65),
                ..sample_x_post("p1", "1")
            },
            0
        )
        .is_err()
    );
    assert!(
        decode_x_post(
            proto::types::v1::XPost {
                x_user_id: "bad".to_owned(),
                ..sample_x_post("p1", "1")
            },
            0
        )
        .is_err()
    );
    assert!(
        decode_x_post(
            proto::types::v1::XPost {
                timestamp: -1,
                ..sample_x_post("p1", "1")
            },
            0
        )
        .is_err()
    );
    assert!(
        decode_x_post(
            proto::types::v1::XPost {
                text_segments: vec![
                    proto::types::v1::XPostTextSegment {
                        text: "a".to_owned(),
                        url: None,
                    };
                    MAX_X_TEXT_SEGMENTS + 1
                ],
                ..sample_x_post("p1", "1")
            },
            0
        )
        .is_err()
    );
    for bad_seg_url in [
        "ftp://example.com/a".to_owned(),
        "not a url".to_owned(),
        format!("https://example.com/{}", "a".repeat(2040)),
        "https://user@example.com/a".to_owned(),
        "https://:pass@example.com/a".to_owned(),
    ] {
        assert!(
            decode_x_post(
                proto::types::v1::XPost {
                    text_segments: vec![proto::types::v1::XPostTextSegment {
                        text: "a".to_owned(),
                        url: Some(bad_seg_url),
                    }],
                    ..sample_x_post("p1", "1")
                },
                0
            )
            .is_err()
        );
    }
    assert!(
        decode_x_post(
            proto::types::v1::XPost {
                media: vec![proto::types::v1::XPostMedia { content: None }; MAX_X_MEDIA_ITEMS + 1],
                ..sample_x_post("p1", "1")
            },
            0
        )
        .is_err()
    );
    for bad_media in [
        proto::types::v1::XPostMedia { content: None },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Image(
                proto::types::v1::x_post_media::Image {
                    image_url: "http://bad".to_owned(),
                    width: 10,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Image(
                proto::types::v1::x_post_media::Image {
                    image_url: "https://pbs.twimg.com/a.jpg".to_owned(),
                    width: 0,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Video(
                proto::types::v1::x_post_media::Video {
                    playback_url: "http://bad".to_owned(),
                    thumbnail_url: "https://pbs.twimg.com/t.jpg".to_owned(),
                    width: 10,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Video(
                proto::types::v1::x_post_media::Video {
                    playback_url: "https://video.twimg.com/v.mp4".to_owned(),
                    thumbnail_url: "http://bad".to_owned(),
                    width: 10,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Video(
                proto::types::v1::x_post_media::Video {
                    playback_url: "https://video.twimg.com/v.mp4".to_owned(),
                    thumbnail_url: "https://pbs.twimg.com/t.jpg".to_owned(),
                    width: 0,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Gif(
                proto::types::v1::x_post_media::Gif {
                    animation_url: "http://bad".to_owned(),
                    image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
                    width: 10,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Gif(
                proto::types::v1::x_post_media::Gif {
                    animation_url: "https://video.twimg.com/g.mp4".to_owned(),
                    image_url: "http://bad".to_owned(),
                    width: 10,
                    height: 10,
                },
            )),
        },
        proto::types::v1::XPostMedia {
            content: Some(proto::types::v1::x_post_media::Content::Gif(
                proto::types::v1::x_post_media::Gif {
                    animation_url: "https://video.twimg.com/g.mp4".to_owned(),
                    image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
                    width: 0,
                    height: 10,
                },
            )),
        },
    ] {
        assert!(
            decode_x_post(
                proto::types::v1::XPost {
                    media: vec![bad_media],
                    ..sample_x_post("p1", "1")
                },
                0
            )
            .is_err()
        );
    }

    assert!(decode_x_posts(proto::GetXPostsResponse { posts: None }).is_err());
    assert!(
        decode_x_posts(proto::GetXPostsResponse {
            posts: Some(proto::types::v1::XPosts {
                posts: vec![sample_x_post("p", "1"); MAX_X_POSTS + 1],
                profiles: Vec::new(),
            }),
        })
        .is_err()
    );
    assert!(
        decode_x_posts(proto::GetXPostsResponse {
            posts: Some(proto::types::v1::XPosts {
                posts: Vec::new(),
                profiles: vec![sample_x_profile("1", "a"); MAX_X_POST_PROFILES + 1],
            }),
        })
        .is_err()
    );
    assert!(
        decode_x_posts(proto::GetXPostsResponse {
            posts: Some(proto::types::v1::XPosts {
                posts: vec![proto::types::v1::XPost {
                    post_id: String::new(),
                    ..sample_x_post("p", "1")
                }],
                profiles: Vec::new(),
            }),
        })
        .is_err()
    );
    assert!(
        decode_x_posts(proto::GetXPostsResponse {
            posts: Some(proto::types::v1::XPosts {
                posts: vec![sample_x_post("p1", "1")],
                profiles: vec![proto::types::v1::XUserProfile {
                    x_user_id: "bad".to_owned(),
                    ..sample_x_profile("1", "a")
                }],
            }),
        })
        .is_err()
    );
    assert!(
        decode_x_posts(proto::GetXPostsResponse {
            posts: Some(proto::types::v1::XPosts {
                posts: vec![sample_x_post("p1", "1")],
                profiles: vec![sample_x_profile("1", "a"), sample_x_profile("1", "a")],
            }),
        })
        .is_err()
    );
    assert!(
        decode_x_posts(proto::GetXPostsResponse {
            posts: Some(proto::types::v1::XPosts {
                posts: vec![sample_x_post("p1", "1")],
                profiles: vec![sample_x_profile("2", "b")],
            }),
        })
        .is_err()
    );
}
