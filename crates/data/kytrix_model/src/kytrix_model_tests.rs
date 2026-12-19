use std::{cmp::Ordering, collections::HashSet, future::Future, sync::Arc};

use bytes::Bytes;
use data_core::{
    error::LocalizedError,
    stream::{PushOutcome, StreamEvent, StreamState},
    time::UnixMillis,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;

use crate::{
    domains::{
        CalendarDate, CalendarEvent, CalendarImportance, CryptoEtfSnapshot,
        EconomicCalendarSnapshot, EtfAsset, EtfAssetTable, EtfFlowRow, FearAndGreedPoint,
        FearAndGreedSnapshot, LocalizedLabel, MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexQuote, MarketIndicesCatalog,
        NewsEvent, NewsItem, NewsKind, NewsSource, PentagonPizzaIndexSnapshot, ShippingArea,
        ShippingPosition, ShippingShip, ShippingUpdate, WalletChain, WalletSelection,
        WalletTransfer, XFeedEvent, XMedia, XPost, XPostContent, XPostReference, XPostsBatch,
        XRepostedPost, XSelection, XSelectionStatus, XTextSegment, XUserProfile,
        compare_wallet_selections,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
    memory::{InMemoryKytrixHub, InMemoryKytrixState},
    ports::{KytrixAuthService, KytrixDataSource, MediaStore},
    session::{
        AccountIdentity, AuthSessionState, LinkedIdentity, LoginFlowStarted, OAuthProvider,
        PlanCode, PlanFeatures, SessionEntitlements,
    },
};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

#[test]
fn kytrix_error_and_mutation_outcome_contracts() {
    let errors = [
        (KytrixError::NotSignedIn, "error.kytrix.authentication"),
        (KytrixError::Authentication, "error.kytrix.authentication"),
        (
            KytrixError::EntitlementRequired,
            "error.kytrix.entitlement_required",
        ),
        (KytrixError::RateLimited, "error.kytrix.rate_limit"),
        (KytrixError::QuotaExceeded, "error.kytrix.quota_exceeded"),
        (
            KytrixError::ProtectedAccount,
            "error.kytrix.protected_account",
        ),
        (KytrixError::NotFound, "error.kytrix.not_found"),
        (
            KytrixError::InvalidArgument {
                reason: SmolStr::new_static("bad"),
            },
            "error.kytrix.invalid_argument",
        ),
        (
            KytrixError::UpstreamUnavailable,
            "error.kytrix.upstream_unavailable",
        ),
        (KytrixError::Timeout, "error.kytrix.timeout"),
        (
            KytrixError::Network {
                reason: SmolStr::new_static("net"),
            },
            "error.kytrix.connect",
        ),
        (
            KytrixError::Protocol {
                reason: SmolStr::new_static("proto"),
            },
            "error.kytrix.protocol",
        ),
        (KytrixError::AccountChanged, "error.kytrix.account_changed"),
        (KytrixError::RouteChanged, "error.kytrix.route_changed"),
        (KytrixError::Cancelled, "error.kytrix.closed"),
        (KytrixError::Closed, "error.kytrix.closed"),
    ];
    for (err, expected_key) in &errors {
        assert!(!err.to_string().is_empty());
        assert_eq!(err.i18n_key(), *expected_key);
    }

    let unknowns = [
        (MutationUnknown::Timeout, "error.kytrix.timeout"),
        (MutationUnknown::Disconnected, "error.kytrix.disconnected"),
        (MutationUnknown::Read, "error.kytrix.read"),
        (MutationUnknown::Write, "error.kytrix.write"),
        (MutationUnknown::Protocol, "error.kytrix.protocol"),
        (MutationUnknown::RouteChanged, "error.kytrix.route_changed"),
        (
            MutationUnknown::Authentication,
            "error.kytrix.authentication",
        ),
        (
            MutationUnknown::ServerUnknown,
            "error.kytrix.mutation_unknown",
        ),
    ];
    for (u, expected_key) in unknowns {
        assert_eq!(u.i18n_key(), expected_key);
    }

    assert_eq!(
        MutationOutcome::Confirmed(42u32),
        MutationOutcome::Confirmed(42u32)
    );
    assert_eq!(
        MutationOutcome::<u32>::Rejected(KytrixError::NotFound),
        MutationOutcome::Rejected(KytrixError::NotFound)
    );
    assert_eq!(
        MutationOutcome::<u32>::Unknown(MutationUnknown::Timeout),
        MutationOutcome::Unknown(MutationUnknown::Timeout)
    );
}

#[test]
fn session_identity_and_entitlement_state_machines() {
    assert_eq!(PlanCode::default(), PlanCode::Free);
    let mut plan_set = HashSet::new();
    for plan in [PlanCode::Free, PlanCode::Plus, PlanCode::Pro] {
        assert!(!plan.as_str().is_empty());
        let json = serde_json::to_string(&plan).unwrap();
        assert_eq!(json.trim_matches('"'), plan.as_str());
        assert_eq!(serde_json::from_str::<PlanCode>(&json).unwrap(), plan);
        assert!(plan_set.insert(plan));
    }
    assert_eq!(plan_set.len(), 3);

    let mut provider_set = HashSet::new();
    for provider in OAuthProvider::ALL {
        assert!(!provider.as_str().is_empty());
        let json = serde_json::to_string(&provider).unwrap();
        assert_eq!(json.trim_matches('"'), provider.as_str());
        assert_eq!(
            serde_json::from_str::<OAuthProvider>(&json).unwrap(),
            provider
        );
        assert!(provider_set.insert(provider));
    }
    assert_eq!(provider_set.len(), 6);

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("u1"),
        display_name: SmolStr::new_static("Alice"),
        plan: PlanCode::Pro,
        identities: vec![
            LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("alice@example.com")),
            },
            LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: None,
            },
        ],
    };
    let id_json = serde_json::to_string(&identity).unwrap();
    assert_eq!(
        serde_json::from_str::<AccountIdentity>(&id_json).unwrap(),
        identity
    );

    let default_features = PlanFeatures::default();
    assert!(!default_features.news);
    assert!(!default_features.crypto_etf);
    assert!(!default_features.economic_calendar);
    assert!(!default_features.fear_and_greed);
    assert!(!default_features.pentagon_pizza_index);
    assert!(!default_features.shipping_chokepoints);
    assert_eq!(default_features.market_indices, 0);
    assert_eq!(default_features.ethereum_wallet, 0);
    assert_eq!(default_features.solana_wallet, 0);
    assert_eq!(default_features.x_feed, 0);

    let ent = SessionEntitlements {
        revision: 2,
        plan: PlanCode::Plus,
        features: PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            pentagon_pizza_index: false,
            shipping_chokepoints: true,
            market_indices: 10,
            ethereum_wallet: 5,
            solana_wallet: 5,
            x_feed: 25,
        },
        next_change_at: Some(UnixMillis::new(1_700_000_000_000).unwrap()),
    };
    assert_eq!(ent.features.x_feed, 25);
    assert_eq!(SessionEntitlements::default().revision, 0);

    let states = [
        AuthSessionState::SignedOut,
        AuthSessionState::SignedIn(identity),
        AuthSessionState::RefreshOutcomeUnknown,
        AuthSessionState::Invalidated,
    ];
    assert_ne!(states[0], states[1]);
    assert_ne!(states[2], states[3]);

    let started = LoginFlowStarted {
        authorize_url: SmolStr::new_static("https://account.kytrix.xyz/login"),
    };
    assert_eq!(
        started.authorize_url.as_str(),
        "https://account.kytrix.xyz/login"
    );
}

proptest! {
    #[test]
    fn compare_wallet_selections_total_order_laws(
        t1 in 0i64..1_000_000,
        t2 in 0i64..1_000_000,
        t3 in 0i64..1_000_000,
        a1 in "[a-z0-9]{1,8}",
        a2 in "[a-z0-9]{1,8}",
        a3 in "[a-z0-9]{1,8}",
    ) {
        let w1 = WalletSelection {
            address: SmolStr::new(a1),
            created_at_ms: UnixMillis::new(t1).unwrap(),
        };
        let w2 = WalletSelection {
            address: SmolStr::new(a2),
            created_at_ms: UnixMillis::new(t2).unwrap(),
        };
        let w3 = WalletSelection {
            address: SmolStr::new(a3),
            created_at_ms: UnixMillis::new(t3).unwrap(),
        };

        prop_assert_eq!(compare_wallet_selections(&w1, &w1), Ordering::Equal);
        let o12 = compare_wallet_selections(&w1, &w2);
        let o21 = compare_wallet_selections(&w2, &w1);
        prop_assert_eq!(o12, o21.reverse());

        if o12 == Ordering::Less && compare_wallet_selections(&w2, &w3) == Ordering::Less {
            prop_assert_eq!(compare_wallet_selections(&w1, &w3), Ordering::Less);
        }

        if t1 > t2 {
            prop_assert_eq!(o12, Ordering::Less);
        } else if t1 < t2 {
            prop_assert_eq!(o12, Ordering::Greater);
        } else {
            prop_assert_eq!(o12, w1.address.cmp(&w2.address));
        }
    }
}

#[test]
fn domain_models_news_indices_etf_calendar_and_shipping() {
    assert_eq!(MAX_X_SEARCH_PROFILES, 10);
    assert_eq!(MAX_X_SELECTIONS, 5_000);

    let mut nk_set = HashSet::new();
    for nk in [NewsKind::General, NewsKind::Crypto, NewsKind::Political] {
        let json = serde_json::to_string(&nk).unwrap();
        assert_eq!(serde_json::from_str::<NewsKind>(&json).unwrap(), nk);
        assert!(nk_set.insert(nk));
    }
    assert_eq!(nk_set.len(), 3);

    let mut ns_set = HashSet::new();
    for ns in [NewsSource::Telegram, NewsSource::FinancialJuice] {
        let json = serde_json::to_string(&ns).unwrap();
        assert_eq!(serde_json::from_str::<NewsSource>(&json).unwrap(), ns);
        assert!(ns_set.insert(ns));
    }
    assert_eq!(ns_set.len(), 2);

    let news = NewsItem {
        id: SmolStr::new_static("tg:1"),
        kind: NewsKind::Crypto,
        source: NewsSource::Telegram,
        channel: Some(SmolStr::new_static("theblockbeats")),
        title: Some(SmolStr::new_static("T")),
        content: SmolStr::new_static("C"),
        url: Some(SmolStr::new_static("https://t.me/theblockbeats/1")),
        published_at_ms: UnixMillis::ZERO,
    };
    assert_ne!(
        NewsEvent::Snapshot(vec![news.clone()]),
        NewsEvent::Item(news)
    );

    let label = LocalizedLabel {
        en: SmolStr::new_static("US"),
        zh: SmolStr::new_static("美国"),
    };
    assert_eq!(
        serde_json::from_str::<LocalizedLabel>(&serde_json::to_string(&label).unwrap()).unwrap(),
        label
    );

    let cat = MarketIndexCategory {
        code: SmolStr::new_static("us"),
        name: label.clone(),
    };
    let def = MarketIndexDefinition {
        code: SmolStr::new_static("SPX"),
        category: SmolStr::new_static("us"),
        name: label,
    };
    let catalog = MarketIndicesCatalog {
        revision: 1,
        categories: vec![cat],
        indices: vec![def],
    };
    assert!(MarketIndicesCatalog::default().indices.is_empty());
    assert_eq!(catalog.indices.len(), 1);

    let quote = MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: 5000.25,
        open_price: 4990.0,
        high_price: 5010.5,
        low_price: 4980.0,
        prev_close_price: 4995.0,
        change_pct: 0.1051,
        is_trading: true,
        timestamp_ms: UnixMillis::ZERO,
    };
    assert!(quote.is_trading);

    let date = CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };
    let asset_set: HashSet<EtfAsset> =
        [EtfAsset::Btc, EtfAsset::Eth, EtfAsset::Sol, EtfAsset::Hype]
            .into_iter()
            .collect();
    assert_eq!(asset_set.len(), 4);

    let etf = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: EtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![EtfFlowRow {
                date,
                values: vec![Some(123.45)],
                total: Some(123.45),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(CryptoEtfSnapshot::default().assets.is_empty());
    assert_eq!(etf.assets.len(), 1);

    let imp_set: HashSet<CalendarImportance> = [
        CalendarImportance::Unspecified,
        CalendarImportance::Low,
        CalendarImportance::Medium,
        CalendarImportance::High,
    ]
    .into_iter()
    .collect();
    assert_eq!(imp_set.len(), 4);

    let cal_ev = CalendarEvent {
        date,
        seconds_of_day: Some(3600),
        country_code: SmolStr::new_static("US"),
        name: SmolStr::new_static("CPI"),
        importance: CalendarImportance::High,
        reference: Some(SmolStr::new_static("Nov")),
        actual: Some(SmolStr::new_static("2.7%")),
        forecast: Some(SmolStr::new_static("2.6%")),
        previous: Some(SmolStr::new_static("2.5%")),
    };
    let cal = EconomicCalendarSnapshot {
        events: vec![cal_ev],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(EconomicCalendarSnapshot::default().events.is_empty());
    assert_eq!(cal.events.len(), 1);

    let fg = FearAndGreedSnapshot {
        current: 70,
        yesterday: Some(FearAndGreedPoint { date, score: 65 }),
        last_week: None,
        last_month: None,
        last_year: None,
        yearly_high: None,
        yearly_low: None,
        updated_at_ms: UnixMillis::ZERO,
    };
    assert_eq!(FearAndGreedSnapshot::default().current, 0);
    assert_eq!(fg.current, 70);

    let pizza = PentagonPizzaIndexSnapshot::default();
    assert_eq!(pizza.defcon_level, 0);

    let ship = ShippingShip {
        mmsi: 1,
        name: SmolStr::new_static("SHIP"),
        ship_type: 70,
        flag: Some(SmolStr::new_static("PA")),
        destination: Some(SmolStr::new_static("PORT")),
        imo: Some(2),
        callsign: Some(SmolStr::new_static("CS")),
        length_m: Some(200),
        width_m: Some(32),
        static_updated_at_ms: UnixMillis::ZERO,
    };
    let pos = ShippingPosition {
        mmsi: 1,
        lat_microdeg: 26_000_000,
        lon_microdeg: 56_000_000,
        heading: Some(90),
        updated_at_ms: UnixMillis::ZERO,
    };
    let update = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 1,
        base_seq: 0,
        keyframe: true,
        ships: vec![ship],
        positions: vec![pos],
        removed: Vec::new(),
        timestamp_ms: UnixMillis::ZERO,
    };
    assert_eq!(update.area, ShippingArea::Hormuz);
}

#[test]
fn wallet_ordering_and_x_curated_feed_models() {
    let wc_set: HashSet<WalletChain> = [WalletChain::Ethereum, WalletChain::Solana]
        .into_iter()
        .collect();
    assert_eq!(wc_set.len(), 2);

    let ws1 = WalletSelection {
        address: SmolStr::new_static("0xa"),
        created_at_ms: UnixMillis::new(10).unwrap(),
    };
    let ws2 = WalletSelection {
        address: SmolStr::new_static("0xb"),
        created_at_ms: UnixMillis::new(10).unwrap(),
    };
    let ws3 = WalletSelection {
        address: SmolStr::new_static("0xc"),
        created_at_ms: UnixMillis::new(20).unwrap(),
    };
    assert_eq!(compare_wallet_selections(&ws1, &ws2), Ordering::Less);
    assert_eq!(compare_wallet_selections(&ws3, &ws1), Ordering::Less);

    let transfer = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("ev1"),
        tx_hash: SmolStr::new_static("0xdeadbeef"),
        from_address: Some(SmolStr::new_static("0xa")),
        to_address: Some(SmolStr::new_static("0xb")),
        amount: SmolStr::new_static("1.5"),
        token_symbol: SmolStr::new_static("ETH"),
        timestamp_ms: UnixMillis::ZERO,
    };
    assert_eq!(transfer.token_symbol, "ETH");

    let x_statuses: HashSet<XSelectionStatus> = [
        XSelectionStatus::Pending,
        XSelectionStatus::Active,
        XSelectionStatus::Paused,
    ]
    .into_iter()
    .collect();
    assert_eq!(x_statuses.len(), 3);

    let profile = XUserProfile {
        x_user_id: 1,
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice"),
        avatar_url: SmolStr::new_static(""),
        verified: true,
        revision: 1,
        description: SmolStr::new_static("bio"),
        followers_count: 10,
        following_count: 5,
        protected: false,
    };
    let xsel = XSelection {
        x_user_id: 1,
        status: XSelectionStatus::Active,
        created_at_ms: UnixMillis::ZERO,
        updated_at_ms: UnixMillis::ZERO,
        profile: Some(profile.clone()),
    };
    assert_eq!(xsel.x_user_id, 1);

    let seg = XTextSegment {
        text: SmolStr::new_static("hi"),
        url: None,
    };
    let media = vec![
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/a.jpg"),
            width: 100,
            height: 100,
        },
        XMedia::Video {
            playback_url: SmolStr::new_static("https://video.twimg.com/a.mp4"),
            thumbnail_url: SmolStr::new_static("https://pbs.twimg.com/b.jpg"),
            width: 100,
            height: 100,
        },
        XMedia::Gif {
            animation_url: SmolStr::new_static("https://video.twimg.com/c.mp4"),
            image_url: SmolStr::new_static("https://pbs.twimg.com/c.jpg"),
            width: 100,
            height: 100,
        },
    ];
    let inner_content = XPostContent {
        post_id: 2,
        timestamp_ms: UnixMillis::ZERO,
        x_user_id: 1,
        text_segments: vec![seg],
        media,
    };
    let post_repost = XPost {
        content: XPostContent {
            post_id: 3,
            timestamp_ms: UnixMillis::ZERO,
            x_user_id: 1,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: inner_content.clone(),
            quote: Some(inner_content.clone()),
        })),
    };
    let post_quote = XPost {
        content: XPostContent {
            post_id: 4,
            timestamp_ms: UnixMillis::ZERO,
            x_user_id: 1,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        reference: Some(XPostReference::Quote(inner_content)),
    };
    let batch = XPostsBatch {
        posts: vec![post_repost.clone(), post_quote],
        profiles: vec![profile.clone()],
    };
    assert!(XPostsBatch::default().posts.is_empty());
    assert_eq!(batch.posts.len(), 2);
    assert_ne!(
        XFeedEvent::Profile(profile.clone()),
        XFeedEvent::Post {
            post: post_repost,
            profiles: vec![profile],
        }
    );
}

#[test]
fn in_memory_kytrix_hub_auth_and_entitlements() {
    let hub = InMemoryKytrixHub::default();
    assert_eq!(hub.session_state(), AuthSessionState::SignedOut);
    assert_eq!(
        KytrixAuthService::account_portal_url(&hub),
        "https://account.kytrix.xyz"
    );
    assert_eq!(
        KytrixDataSource::account_portal_url(&hub),
        "https://account.kytrix.xyz"
    );

    let mut session_rx = hub.subscribe_session();
    assert_eq!(*session_rx.borrow(), AuthSessionState::SignedOut);
    let mut ent_rx = hub.subscribe_entitlements();
    assert_eq!(*ent_rx.borrow(), None);

    let (started, completion) = block_on(hub.start_browser_login()).unwrap();
    assert_eq!(
        started.authorize_url.as_str(),
        "https://account.kytrix.xyz/login"
    );
    let identity = block_on(completion).unwrap();
    assert_eq!(identity.plan, PlanCode::Pro);
    assert_eq!(identity.identities[0].provider, OAuthProvider::Google);
    assert_eq!(
        hub.session_state(),
        AuthSessionState::SignedIn(identity.clone())
    );
    assert!(block_on(session_rx.changed()).is_ok());
    assert_eq!(*session_rx.borrow(), AuthSessionState::SignedIn(identity));

    hub.cancel_pending_login();
    assert_eq!(
        block_on(hub.restore_session()).unwrap(),
        hub.session_state()
    );
    assert_eq!(
        block_on(hub.dashboard_handoff_url()).unwrap().as_str(),
        "https://account.kytrix.xyz/account#test"
    );

    block_on(hub.sign_out()).unwrap();
    assert_eq!(hub.session_state(), AuthSessionState::SignedOut);
    assert!(block_on(session_rx.changed()).is_ok());
    assert_eq!(*session_rx.borrow(), AuthSessionState::SignedOut);

    hub.set_session(AuthSessionState::RefreshOutcomeUnknown);
    assert_eq!(hub.session_state(), AuthSessionState::RefreshOutcomeUnknown);
    assert_eq!(
        block_on(hub.restore_session()).unwrap(),
        AuthSessionState::RefreshOutcomeUnknown
    );

    let ent = SessionEntitlements {
        revision: 3,
        plan: PlanCode::Plus,
        features: PlanFeatures {
            x_feed: 25,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    };
    hub.set_entitlements(Some(ent.clone()));
    assert!(block_on(ent_rx.changed()).is_ok());
    assert_eq!(*ent_rx.borrow(), Some(ent));

    hub.set_entitlements(None);
    assert!(block_on(ent_rx.changed()).is_ok());
    assert_eq!(*ent_rx.borrow(), None);
}

#[test]
fn in_memory_kytrix_hub_data_streams_mutations_and_media() {
    let hub = InMemoryKytrixHub::new();

    {
        let mut st = hub.state.write();
        st.etf = Ok(Some(CryptoEtfSnapshot {
            assets: Vec::new(),
            updated_at_ms: UnixMillis::new(100).unwrap(),
        }));
        st.market_indices_catalog = Ok(Some(MarketIndicesCatalog {
            revision: 7,
            categories: Vec::new(),
            indices: Vec::new(),
        }));
        st.calendar = Ok(Some(EconomicCalendarSnapshot {
            events: Vec::new(),
            updated_at_ms: UnixMillis::new(200).unwrap(),
        }));
        st.fear_and_greed = Ok(Some(FearAndGreedSnapshot {
            current: 55,
            ..FearAndGreedSnapshot::default()
        }));
        st.pizza = Ok(Some(PentagonPizzaIndexSnapshot {
            defcon_level: 3,
            observed_at_ms: UnixMillis::new(300).unwrap(),
            updated_at_ms: UnixMillis::new(400).unwrap(),
        }));
    }

    let mut etf_stream = block_on(hub.subscribe_crypto_etf()).unwrap();
    let mut cat_stream = block_on(hub.subscribe_market_indices_catalog()).unwrap();
    let mut cal_stream = block_on(hub.subscribe_economic_calendar()).unwrap();
    let mut fg_stream = block_on(hub.subscribe_fear_and_greed()).unwrap();
    let mut pizza_stream = block_on(hub.subscribe_pentagon_pizza_index()).unwrap();

    assert_eq!(
        block_on(etf_stream.recv()),
        Some(StreamEvent::Item(CryptoEtfSnapshot {
            assets: Vec::new(),
            updated_at_ms: UnixMillis::new(100).unwrap(),
        }))
    );
    assert_eq!(
        block_on(cat_stream.recv()),
        Some(StreamEvent::Item(MarketIndicesCatalog {
            revision: 7,
            categories: Vec::new(),
            indices: Vec::new(),
        }))
    );
    assert_eq!(
        block_on(cal_stream.recv()),
        Some(StreamEvent::Item(EconomicCalendarSnapshot {
            events: Vec::new(),
            updated_at_ms: UnixMillis::new(200).unwrap(),
        }))
    );
    assert_eq!(
        block_on(fg_stream.recv()),
        Some(StreamEvent::Item(FearAndGreedSnapshot {
            current: 55,
            ..FearAndGreedSnapshot::default()
        }))
    );
    assert_eq!(
        block_on(pizza_stream.recv()),
        Some(StreamEvent::Item(PentagonPizzaIndexSnapshot {
            defcon_level: 3,
            observed_at_ms: UnixMillis::new(300).unwrap(),
            updated_at_ms: UnixMillis::new(400).unwrap(),
        }))
    );

    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.search_x_users(SmolStr::new_static("alice"))),
        Ok(Vec::new())
    );
    assert_eq!(block_on(hub.x_selections()), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.fetch_x_posts(None, None)),
        Ok(XPostsBatch::default())
    );

    let eth_added =
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("0xabc")));
    assert!(matches!(eth_added, MutationOutcome::Confirmed(ref v) if v.len() == 1));
    let eth_dup =
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("0xabc")));
    assert!(matches!(eth_dup, MutationOutcome::Confirmed(ref v) if v.len() == 1));
    let sol_added =
        block_on(hub.add_wallet_selection(WalletChain::Solana, SmolStr::new_static("So111")));
    assert!(matches!(sol_added, MutationOutcome::Confirmed(ref v) if v.len() == 1));

    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("0xabc"))),
        MutationOutcome::Confirmed(Vec::new())
    );
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Solana, SmolStr::new_static("So111"))),
        MutationOutcome::Confirmed(Vec::new())
    );

    let x_added = block_on(hub.add_x_selection(42));
    match x_added {
        MutationOutcome::Confirmed(list) => {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].x_user_id, 42);
            assert_eq!(list[0].status, XSelectionStatus::Pending);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    let x_dup = block_on(hub.add_x_selection(42));
    assert!(matches!(x_dup, MutationOutcome::Confirmed(ref list) if list.len() == 1));
    assert_eq!(block_on(hub.x_selections()).unwrap().len(), 1);
    assert_eq!(
        block_on(hub.remove_x_selection(42)),
        MutationOutcome::Confirmed(Vec::new())
    );
    assert!(block_on(hub.x_selections()).unwrap().is_empty());

    {
        let mut st = hub.state.write();
        st.x_posts = Ok(XPostsBatch {
            posts: vec![
                XPost {
                    content: XPostContent {
                        post_id: 10,
                        timestamp_ms: UnixMillis::ZERO,
                        x_user_id: 1,
                        text_segments: Vec::new(),
                        media: Vec::new(),
                    },
                    reference: None,
                },
                XPost {
                    content: XPostContent {
                        post_id: 11,
                        timestamp_ms: UnixMillis::ZERO,
                        x_user_id: 2,
                        text_segments: Vec::new(),
                        media: Vec::new(),
                    },
                    reference: None,
                },
                XPost {
                    content: XPostContent {
                        post_id: 12,
                        timestamp_ms: UnixMillis::ZERO,
                        x_user_id: 1,
                        text_segments: Vec::new(),
                        media: Vec::new(),
                    },
                    reference: None,
                },
            ],
            profiles: Vec::new(),
        });
    }
    let filtered = block_on(hub.fetch_x_posts(Some(1), Some(1))).unwrap();
    assert_eq!(filtered.posts.len(), 1);
    assert_eq!(filtered.posts[0].content.post_id, 10);

    {
        let mut st = hub.state.write();
        st.etf = Err(KytrixError::UpstreamUnavailable);
        st.market_indices_catalog = Err(KytrixError::QuotaExceeded);
        st.calendar = Err(KytrixError::Timeout);
        st.fear_and_greed = Err(KytrixError::RateLimited);
        st.pizza = Err(KytrixError::EntitlementRequired);
        st.eth_selections = Err(KytrixError::NotSignedIn);
        st.sol_selections = Err(KytrixError::NotSignedIn);
        st.x_selections = Err(KytrixError::NotSignedIn);
        st.x_search = Err(KytrixError::ProtectedAccount);
        st.x_posts = Err(KytrixError::QuotaExceeded);
        st.media.insert(
            SmolStr::new_static("https://cdn.example.com/a.png"),
            Bytes::from_static(b"png-bytes"),
        );
    }

    assert_eq!(
        block_on(hub.subscribe_crypto_etf()).err(),
        Some(KytrixError::UpstreamUnavailable)
    );
    assert_eq!(
        block_on(hub.subscribe_market_indices_catalog()).err(),
        Some(KytrixError::QuotaExceeded)
    );
    assert_eq!(
        block_on(hub.subscribe_economic_calendar()).err(),
        Some(KytrixError::Timeout)
    );
    assert_eq!(
        block_on(hub.subscribe_fear_and_greed()).err(),
        Some(KytrixError::RateLimited)
    );
    assert_eq!(
        block_on(hub.subscribe_pentagon_pizza_index()).err(),
        Some(KytrixError::EntitlementRequired)
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum)),
        Err(KytrixError::NotSignedIn)
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana)),
        Err(KytrixError::NotSignedIn)
    );
    assert!(matches!(
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("0x1"))),
        MutationOutcome::Confirmed(_)
    ));
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Solana, SmolStr::new_static("s1"))),
        MutationOutcome::Confirmed(Vec::new())
    );
    assert_eq!(block_on(hub.x_selections()), Err(KytrixError::NotSignedIn));
    assert!(matches!(
        block_on(hub.add_x_selection(99)),
        MutationOutcome::Confirmed(_)
    ));
    assert_eq!(
        block_on(hub.remove_x_selection(99)),
        MutationOutcome::Confirmed(Vec::new())
    );
    assert_eq!(
        block_on(hub.search_x_users(SmolStr::new_static("bob"))),
        Err(KytrixError::ProtectedAccount)
    );
    assert_eq!(
        block_on(hub.fetch_x_posts(None, None)),
        Err(KytrixError::QuotaExceeded)
    );

    let mut news_stream = block_on(hub.subscribe_news()).unwrap();
    let mut index_stream =
        block_on(hub.subscribe_market_indices(vec![SmolStr::new_static("SPX")])).unwrap();
    let mut ship_stream =
        block_on(hub.subscribe_shipping_chokepoint(ShippingArea::Hormuz)).unwrap();
    let mut eth_stream = block_on(hub.subscribe_wallet_transfers(WalletChain::Ethereum)).unwrap();
    let mut sol_stream = block_on(hub.subscribe_wallet_transfers(WalletChain::Solana)).unwrap();
    let mut x_stream = block_on(hub.subscribe_x()).unwrap();

    let news_event = NewsEvent::Item(NewsItem {
        id: SmolStr::new_static("n1"),
        kind: NewsKind::General,
        source: NewsSource::FinancialJuice,
        channel: None,
        title: None,
        content: SmolStr::new_static("headline"),
        url: None,
        published_at_ms: UnixMillis::ZERO,
    });
    let index_quote = MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: 5000.0,
        open_price: 5000.0,
        high_price: 5000.0,
        low_price: 5000.0,
        prev_close_price: 5000.0,
        change_pct: 0.0,
        is_trading: true,
        timestamp_ms: UnixMillis::ZERO,
    };
    let ship_update = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 1,
        base_seq: 0,
        keyframe: true,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp_ms: UnixMillis::ZERO,
    };
    let eth_transfer = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("e1"),
        tx_hash: SmolStr::new_static("0xdeadbeef"),
        from_address: Some(SmolStr::new_static("0x1")),
        to_address: Some(SmolStr::new_static("0x2")),
        amount: SmolStr::new_static("1"),
        token_symbol: SmolStr::new_static("ETH"),
        timestamp_ms: UnixMillis::ZERO,
    };
    let sol_transfer = WalletTransfer {
        chain: WalletChain::Solana,
        event_id: SmolStr::new_static("s1"),
        tx_hash: SmolStr::new_static("5sig"),
        from_address: None,
        to_address: Some(SmolStr::new_static("So2")),
        amount: SmolStr::new_static("2"),
        token_symbol: SmolStr::new_static("SOL"),
        timestamp_ms: UnixMillis::ZERO,
    };
    let x_event = XFeedEvent::Post {
        post: XPost {
            content: XPostContent {
                post_id: 1,
                timestamp_ms: UnixMillis::ZERO,
                x_user_id: 1,
                text_segments: Vec::new(),
                media: Vec::new(),
            },
            reference: None,
        },
        profiles: Vec::new(),
    };

    {
        let st = hub.state.read();
        st.news_producers[0].try_push(news_event.clone());
        st.index_producers[0].try_push(index_quote.clone());
        st.shipping_producers[0].try_push(ship_update.clone());
        st.eth_producers[0].try_push(eth_transfer.clone());
        st.sol_producers[0].try_push(sol_transfer.clone());
        st.x_producers[0].try_push(x_event.clone());
    }

    assert_eq!(
        block_on(news_stream.recv()),
        Some(StreamEvent::Item(news_event))
    );
    assert_eq!(
        block_on(index_stream.recv()),
        Some(StreamEvent::Item(index_quote))
    );
    assert_eq!(
        block_on(ship_stream.recv()),
        Some(StreamEvent::Item(ship_update))
    );
    assert_eq!(
        block_on(eth_stream.recv()),
        Some(StreamEvent::Item(eth_transfer))
    );
    assert_eq!(
        block_on(sol_stream.recv()),
        Some(StreamEvent::Item(sol_transfer))
    );
    assert_eq!(block_on(x_stream.recv()), Some(StreamEvent::Item(x_event)));

    let cancel = CancellationToken::new();
    let media_url = "https://cdn.example.com/a.png";
    assert_eq!(
        block_on(hub.fetch(media_url, false, &cancel)),
        Ok(Bytes::from_static(b"png-bytes"))
    );
    assert_eq!(
        block_on(hub.fetch("https://cdn.example.com/missing.png", true, &cancel)),
        Err(KytrixError::NotFound)
    );
    block_on(hub.evict(media_url));
    assert_eq!(
        block_on(hub.fetch(media_url, false, &cancel)),
        Err(KytrixError::NotFound)
    );
    let _ = InMemoryKytrixState::default();
}

#[test]
fn in_memory_kytrix_hub_concurrent_readers_writers_and_stream_backpressure() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let mut session_rx = hub.subscribe_session();
        let mut ent_rx = hub.subscribe_entitlements();

        let w_hub = Arc::clone(&hub);
        let writer = tokio::spawn(async move {
            for idx in 0..30u64 {
                let addr = SmolStr::new(format!("0x{idx:040x}"));
                assert!(matches!(
                    w_hub
                        .add_wallet_selection(WalletChain::Ethereum, addr.clone())
                        .await,
                    MutationOutcome::Confirmed(_)
                ));
                if idx.is_multiple_of(2) {
                    w_hub.set_session(AuthSessionState::SignedIn(AccountIdentity {
                        user_id: SmolStr::new(format!("user-{idx}")),
                        display_name: SmolStr::new(format!("User {idx}")),
                        plan: PlanCode::Pro,
                        identities: Vec::new(),
                    }));
                } else {
                    w_hub.set_session(AuthSessionState::SignedOut);
                }
                w_hub.set_entitlements(Some(SessionEntitlements {
                    revision: idx,
                    plan: PlanCode::Pro,
                    features: PlanFeatures::default(),
                    next_change_at: None,
                }));
                let _ = w_hub
                    .remove_wallet_selection(WalletChain::Ethereum, addr)
                    .await;
                tokio::task::yield_now().await;
            }
        });

        let mut readers = Vec::new();
        for _ in 0..4 {
            let r_hub = Arc::clone(&hub);
            readers.push(tokio::spawn(async move {
                for _ in 0..50 {
                    let _ = r_hub.session_state();
                    let _ = r_hub.wallet_selections(WalletChain::Ethereum).await;
                    tokio::task::yield_now().await;
                }
            }));
        }

        writer.await.unwrap();
        for r in readers {
            r.await.unwrap();
        }
        let _ = session_rx.borrow_and_update();
        assert!(ent_rx.borrow_and_update().as_ref().unwrap().revision >= 29);
        assert!(
            hub.wallet_selections(WalletChain::Ethereum)
                .await
                .unwrap()
                .is_empty()
        );

        let mut news_stream = hub.subscribe_news().await.unwrap();
        let dropped_stream = hub.subscribe_news().await.unwrap();
        drop(dropped_stream);

        {
            let st = hub.state.read();
            let sample_news = NewsEvent::Item(NewsItem {
                id: SmolStr::new_static("sample"),
                kind: NewsKind::Crypto,
                source: NewsSource::Telegram,
                channel: None,
                title: None,
                content: SmolStr::new_static("x"),
                url: None,
                published_at_ms: UnixMillis::ZERO,
            });
            assert!(st.news_producers[1].is_closed());
            assert_eq!(
                st.news_producers[1].try_push(sample_news),
                PushOutcome::Closed
            );

            for i in 0..64i64 {
                let item = NewsEvent::Item(NewsItem {
                    id: SmolStr::new(format!("id-{i}")),
                    kind: NewsKind::General,
                    source: NewsSource::FinancialJuice,
                    channel: None,
                    title: None,
                    content: SmolStr::new(format!("n-{i}")),
                    url: None,
                    published_at_ms: UnixMillis::new(i).unwrap(),
                });
                assert_eq!(st.news_producers[0].try_push(item), PushOutcome::Delivered);
            }
            let overflow_item = NewsEvent::Item(NewsItem {
                id: SmolStr::new_static("overflow"),
                kind: NewsKind::Political,
                source: NewsSource::Telegram,
                channel: None,
                title: None,
                content: SmolStr::new_static("overflow"),
                url: None,
                published_at_ms: UnixMillis::new(64).unwrap(),
            });
            assert_eq!(
                st.news_producers[0].try_push(overflow_item),
                PushOutcome::BackpressureGap
            );
        }

        assert_eq!(news_stream.state(), StreamState::Resyncing);
        assert_eq!(news_stream.recv().await, Some(StreamEvent::GapDetected));
        for i in 0..64i64 {
            match news_stream.recv().await {
                Some(StreamEvent::Item(NewsEvent::Item(item))) => {
                    assert_eq!(item.published_at_ms.as_i64(), i);
                }
                other => panic!("expected news item {i}, got {other:?}"),
            }
        }
    });
}
