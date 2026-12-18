use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashSet},
    future::Future,
    sync::Arc,
};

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
        BtcEtfRow, CalendarEvent, CalendarImportance, CryptocurrencyEtf, EthEtfRow,
        FearAndGreedIndex, FearAndGreedPoint, FinancialCalendar, FinancialIndexCategory,
        FinancialIndexDefinition, FinancialIndexTick, FinancialIndicesCatalog, HypeEtfRow,
        LocalizedLabel, MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS, NewsItem, NewsKind,
        PentagonPizzaIndex, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
        SolEtfRow, WalletChain, WalletSelection, WalletSelectionsPage, WalletTransfer, XMedia,
        XPost, XPostReference, XPostsBatch, XSelection, XSelectionStatus, XSelectionsPage,
        XStreamEvent, XTextSegment, XUserProfile, compare_wallet_selections,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
    memory::{InMemoryKytrixHub, InMemoryKytrixState},
    ports::{KytrixAuthService, KytrixDataSource, MediaStore},
    session::{
        AccountIdentity, AuthSessionState, EntitlementFeature, EntitlementValue, LoginFlowStarted,
        PlanCode, SessionEntitlements, WalletKind,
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
        (
            KytrixError::TopicLimitExceeded,
            "error.kytrix.financial_index_topic_limit",
        ),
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

    let mut wk_set = HashSet::new();
    for wk in [WalletKind::Ethereum, WalletKind::Solana] {
        let json = serde_json::to_string(&wk).unwrap();
        assert_eq!(serde_json::from_str::<WalletKind>(&json).unwrap(), wk);
        assert!(wk_set.insert(wk));
    }
    assert_eq!(wk_set.len(), 2);

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("u1"),
        wallet_kind: WalletKind::Ethereum,
        wallet_address: SmolStr::new_static("0x1"),
        plan: PlanCode::Pro,
    };
    let id_json = serde_json::to_string(&identity).unwrap();
    assert_eq!(
        serde_json::from_str::<AccountIdentity>(&id_json).unwrap(),
        identity
    );

    let feature = EntitlementFeature {
        key: SmolStr::new_static("x"),
        display_name_en: SmolStr::new_static("X"),
        display_name_zh: SmolStr::new_static("X"),
        description: SmolStr::new_static("desc"),
        unit: SmolStr::new_static("accounts"),
        min_value: 0,
        max_value: 100,
        sort_order: 1,
    };
    assert_eq!(feature.max_value, 100);

    let mut ent = SessionEntitlements::default();
    assert_eq!(ent.limit_for("missing"), None);
    assert_eq!(ent.x_account_limit(), None);

    ent.values
        .insert(SmolStr::new_static("eth"), EntitlementValue::Limit(5));
    ent.values
        .insert(SmolStr::new_static("flag"), EntitlementValue::Enabled(true));
    assert_eq!(ent.limit_for("eth"), Some(5));
    assert_eq!(ent.limit_for("flag"), Some(0));

    ent.values
        .insert(SmolStr::new_static("x"), EntitlementValue::Limit(12));
    assert_eq!(ent.x_account_limit(), Some(12));
    ent.values
        .insert(SmolStr::new_static("x"), EntitlementValue::Enabled(false));
    assert_eq!(ent.x_account_limit(), Some(0));
    ent.values
        .insert(SmolStr::new_static("x"), EntitlementValue::Enabled(true));
    assert_eq!(ent.x_account_limit(), None);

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
    fn entitlement_limit_and_x_account_invariants(limit in 0u32..100_000, enabled in any::<bool>()) {
        let mut ent = SessionEntitlements::default();
        ent.values.insert(SmolStr::new_static("custom"), EntitlementValue::Limit(limit));
        ent.values.insert(SmolStr::new_static("toggle"), EntitlementValue::Enabled(enabled));
        prop_assert_eq!(ent.limit_for("custom"), Some(limit));
        prop_assert_eq!(ent.limit_for("toggle"), Some(0));
        prop_assert_eq!(ent.limit_for("absent"), None);

        ent.values.insert(SmolStr::new_static("x"), EntitlementValue::Limit(limit));
        prop_assert_eq!(ent.x_account_limit(), Some(limit));

        ent.values.insert(SmolStr::new_static("x"), EntitlementValue::Enabled(enabled));
        let expected_x = if enabled { None } else { Some(0) };
        prop_assert_eq!(ent.x_account_limit(), expected_x);
    }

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
            created_at: UnixMillis::new(t1).unwrap(),
        };
        let w2 = WalletSelection {
            address: SmolStr::new(a2),
            created_at: UnixMillis::new(t2).unwrap(),
        };
        let w3 = WalletSelection {
            address: SmolStr::new(a3),
            created_at: UnixMillis::new(t3).unwrap(),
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

    let news = NewsItem {
        kind: NewsKind::Crypto,
        title: Some(SmolStr::new_static("T")),
        content: SmolStr::new_static("C"),
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(news.kind, NewsKind::Crypto);

    let label = LocalizedLabel {
        en: SmolStr::new_static("US"),
        zh: SmolStr::new_static("美国"),
    };
    assert_eq!(
        serde_json::from_str::<LocalizedLabel>(&serde_json::to_string(&label).unwrap()).unwrap(),
        label
    );

    let cat = FinancialIndexCategory {
        code: SmolStr::new_static("us"),
        name: label.clone(),
    };
    let def = FinancialIndexDefinition {
        code: SmolStr::new_static("SPX"),
        category: SmolStr::new_static("us"),
        name: label,
        request_code: SmolStr::new_static("spx"),
    };
    let catalog = FinancialIndicesCatalog {
        categories: vec![cat],
        indices: vec![def],
    };
    assert!(FinancialIndicesCatalog::default().indices.is_empty());
    assert_eq!(catalog.indices.len(), 1);

    let tick = FinancialIndexTick {
        code: SmolStr::new_static("SPX"),
        last_cents: 500_000,
        open_cents: 499_000,
        high_cents: 501_000,
        low_cents: 498_000,
        close_cents: 499_500,
        is_trading: true,
        timestamp: UnixMillis::ZERO,
    };
    assert!(tick.is_trading);

    let etf = CryptocurrencyEtf {
        btc: BTreeMap::from([(SmolStr::new_static("2026-01-01"), BtcEtfRow::default())]),
        eth: BTreeMap::from([(SmolStr::new_static("2026-01-01"), EthEtfRow::default())]),
        sol: BTreeMap::from([(SmolStr::new_static("2026-01-01"), SolEtfRow::default())]),
        hype: BTreeMap::from([(SmolStr::new_static("2026-01-01"), HypeEtfRow::default())]),
        timestamp: UnixMillis::ZERO,
    };
    assert!(CryptocurrencyEtf::default().btc.is_empty());
    assert_eq!(etf.btc.len(), 1);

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
        year: 2026,
        month: 12,
        day: 9,
        seconds_of_day: Some(3600),
        country_code: SmolStr::new_static("US"),
        name: SmolStr::new_static("CPI"),
        importance: CalendarImportance::High,
        reference: Some(SmolStr::new_static("Nov")),
    };
    let cal = FinancialCalendar {
        events: vec![cal_ev],
        timestamp: UnixMillis::ZERO,
    };
    assert!(FinancialCalendar::default().events.is_empty());
    assert_eq!(cal.events.len(), 1);

    let fg = FearAndGreedIndex {
        current: 70,
        yesterday: Some(FearAndGreedPoint {
            date: SmolStr::new_static("2026-12-09"),
            score: 65,
        }),
        last_week: None,
        last_month: None,
        last_year: None,
        yearly_high: None,
        yearly_low: None,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(FearAndGreedIndex::default().current, 0);
    assert_eq!(fg.current, 70);

    let pizza = PentagonPizzaIndex::default();
    assert_eq!(pizza.defcon_level, 0);

    let ship = ShippingShip {
        mmsi: 1,
        imo: 2,
        call_sign: SmolStr::new_static("CS"),
        name: SmolStr::new_static("SHIP"),
        destination: SmolStr::new_static("PORT"),
        ship_type: 70,
        flag_mid: 100,
        draught: 100,
        dim_to_bow: 10,
        dim_to_stern: 10,
        dim_to_port: 5,
        dim_to_starboard: 5,
        eta_month: 1,
        eta_day: 2,
        eta_hour: 3,
        eta_minute: 4,
        static_updated_at: UnixMillis::ZERO,
    };
    let pos = ShippingPosition {
        mmsi: 1,
        latitude_microdeg: 26_000_000,
        longitude_microdeg: 56_000_000,
        sog: 100,
        cog: 900,
        heading: 90,
        nav_status: 0,
        last_update: UnixMillis::ZERO,
    };
    let update = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 1,
        base: 0,
        keyframe: true,
        ships: vec![ship],
        positions: vec![pos],
        removed: Vec::new(),
        timestamp: UnixMillis::ZERO,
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
        created_at: UnixMillis::new(10).unwrap(),
    };
    let ws2 = WalletSelection {
        address: SmolStr::new_static("0xb"),
        created_at: UnixMillis::new(10).unwrap(),
    };
    let ws3 = WalletSelection {
        address: SmolStr::new_static("0xc"),
        created_at: UnixMillis::new(20).unwrap(),
    };
    assert_eq!(compare_wallet_selections(&ws1, &ws2), Ordering::Less);
    assert_eq!(compare_wallet_selections(&ws3, &ws1), Ordering::Less);

    let wsp = WalletSelectionsPage {
        selections: vec![ws1],
        limit: 10,
    };
    assert_eq!(WalletSelectionsPage::default().limit, 0);
    assert_eq!(wsp.selections.len(), 1);

    let transfer = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("ev1"),
        from_address: SmolStr::new_static("0xa"),
        to_address: SmolStr::new_static("0xb"),
        amount: SmolStr::new_static("1.5"),
        token_symbol: SmolStr::new_static("ETH"),
        timestamp: UnixMillis::ZERO,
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
        x_user_id: SmolStr::new_static("1"),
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
        x_user_id: SmolStr::new_static("1"),
        status: XSelectionStatus::Active,
        created_at: UnixMillis::ZERO,
        updated_at: UnixMillis::ZERO,
        profile: Some(profile.clone()),
    };
    let xsp = XSelectionsPage {
        selections: vec![xsel],
        limit: 10,
    };
    assert_eq!(XSelectionsPage::default().limit, 0);
    assert_eq!(xsp.selections.len(), 1);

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
    let inner_post = XPost {
        post_id: SmolStr::new_static("2"),
        timestamp: UnixMillis::ZERO,
        x_user_id: SmolStr::new_static("1"),
        text_segments: vec![seg],
        media,
        reference: None,
    };
    let post_repost = XPost {
        post_id: SmolStr::new_static("3"),
        timestamp: UnixMillis::ZERO,
        x_user_id: SmolStr::new_static("1"),
        text_segments: Vec::new(),
        media: Vec::new(),
        reference: Some(XPostReference::Repost(Box::new(inner_post.clone()))),
    };
    let post_quote = XPost {
        post_id: SmolStr::new_static("4"),
        timestamp: UnixMillis::ZERO,
        x_user_id: SmolStr::new_static("1"),
        text_segments: Vec::new(),
        media: Vec::new(),
        reference: Some(XPostReference::Quote(Box::new(inner_post))),
    };
    let batch = XPostsBatch {
        posts: vec![post_repost.clone(), post_quote],
        profiles: vec![profile.clone()],
    };
    assert!(XPostsBatch::default().posts.is_empty());
    assert_eq!(batch.posts.len(), 2);
    assert_ne!(
        XStreamEvent::Profile(profile),
        XStreamEvent::Post(post_repost)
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
    assert_eq!(identity.wallet_kind, WalletKind::Ethereum);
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
        "https://account.kytrix.xyz/dashboard#test"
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
        values: BTreeMap::from([(SmolStr::new_static("x"), EntitlementValue::Limit(25))]),
        catalog: Vec::new(),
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
fn in_memory_kytrix_hub_data_fetches_streams_mutations_and_media() {
    let hub = InMemoryKytrixHub::new();

    assert_eq!(
        block_on(hub.fetch_cryptocurrency_etf()),
        Ok(CryptocurrencyEtf::default())
    );
    assert_eq!(
        block_on(hub.fetch_financial_indices()),
        Ok(FinancialIndicesCatalog::default())
    );
    assert_eq!(
        block_on(hub.fetch_financial_calendar()),
        Ok(FinancialCalendar::default())
    );
    assert_eq!(
        block_on(hub.fetch_fear_and_greed()),
        Ok(FearAndGreedIndex::default())
    );
    assert_eq!(
        block_on(hub.fetch_pentagon_pizza()),
        Ok(PentagonPizzaIndex::default())
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum)),
        Ok(WalletSelectionsPage::default())
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana)),
        Ok(WalletSelectionsPage::default())
    );
    assert_eq!(
        block_on(hub.search_x_users(SmolStr::new_static("alice"))),
        Ok(Vec::new())
    );
    assert_eq!(block_on(hub.x_selections()), Ok(XSelectionsPage::default()));
    assert_eq!(block_on(hub.fetch_x_posts()), Ok(XPostsBatch::default()));

    let eth_added =
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("0xabc")));
    assert!(matches!(eth_added, MutationOutcome::Confirmed(_)));
    let sol_added =
        block_on(hub.add_wallet_selection(WalletChain::Solana, SmolStr::new_static("So111")));
    assert!(matches!(sol_added, MutationOutcome::Confirmed(_)));
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum))
            .unwrap()
            .selections
            .len(),
        1
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana))
            .unwrap()
            .selections
            .len(),
        1
    );
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("0xabc"),)),
        MutationOutcome::Confirmed(())
    );
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Solana, SmolStr::new_static("So111"),)),
        MutationOutcome::Confirmed(())
    );
    assert!(
        block_on(hub.wallet_selections(WalletChain::Ethereum))
            .unwrap()
            .selections
            .is_empty()
    );
    assert!(
        block_on(hub.wallet_selections(WalletChain::Solana))
            .unwrap()
            .selections
            .is_empty()
    );

    let x_added = block_on(hub.add_x_selection(SmolStr::new_static("satoshi")));
    match x_added {
        MutationOutcome::Confirmed(sel) => {
            assert_eq!(sel.x_user_id, "satoshi");
            assert_eq!(sel.status, XSelectionStatus::Pending);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert_eq!(block_on(hub.x_selections()).unwrap().selections.len(), 1);
    assert_eq!(
        block_on(hub.remove_x_selection(SmolStr::new_static("satoshi"))),
        MutationOutcome::Confirmed(())
    );
    assert!(block_on(hub.x_selections()).unwrap().selections.is_empty());

    {
        let mut st = hub.state.write();
        st.etf = Err(KytrixError::UpstreamUnavailable);
        st.indices = Err(KytrixError::TopicLimitExceeded);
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
        block_on(hub.fetch_cryptocurrency_etf()),
        Err(KytrixError::UpstreamUnavailable)
    );
    assert_eq!(
        block_on(hub.fetch_financial_indices()),
        Err(KytrixError::TopicLimitExceeded)
    );
    assert_eq!(
        block_on(hub.fetch_financial_calendar()),
        Err(KytrixError::Timeout)
    );
    assert_eq!(
        block_on(hub.fetch_fear_and_greed()),
        Err(KytrixError::RateLimited)
    );
    assert_eq!(
        block_on(hub.fetch_pentagon_pizza()),
        Err(KytrixError::EntitlementRequired)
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
        MutationOutcome::Confirmed(())
    );
    assert_eq!(block_on(hub.x_selections()), Err(KytrixError::NotSignedIn));
    assert!(matches!(
        block_on(hub.add_x_selection(SmolStr::new_static("bob"))),
        MutationOutcome::Confirmed(_)
    ));
    assert_eq!(
        block_on(hub.remove_x_selection(SmolStr::new_static("bob"))),
        MutationOutcome::Confirmed(())
    );
    assert_eq!(
        block_on(hub.search_x_users(SmolStr::new_static("bob"))),
        Err(KytrixError::ProtectedAccount)
    );
    assert_eq!(
        block_on(hub.fetch_x_posts()),
        Err(KytrixError::QuotaExceeded)
    );

    let mut news_stream = block_on(hub.subscribe_news()).unwrap();
    let mut index_stream =
        block_on(hub.subscribe_financial_indices(vec![SmolStr::new_static("SPX")])).unwrap();
    let mut ship_stream =
        block_on(hub.subscribe_shipping_chokepoint(ShippingArea::Hormuz)).unwrap();
    let mut eth_stream = block_on(hub.subscribe_wallet_transfers(WalletChain::Ethereum)).unwrap();
    let mut sol_stream = block_on(hub.subscribe_wallet_transfers(WalletChain::Solana)).unwrap();
    let mut x_stream = block_on(hub.subscribe_x()).unwrap();

    let news_item = NewsItem {
        kind: NewsKind::General,
        title: None,
        content: SmolStr::new_static("headline"),
        timestamp: UnixMillis::ZERO,
    };
    let index_tick = FinancialIndexTick {
        code: SmolStr::new_static("SPX"),
        last_cents: 500_000,
        open_cents: 500_000,
        high_cents: 500_000,
        low_cents: 500_000,
        close_cents: 500_000,
        is_trading: true,
        timestamp: UnixMillis::ZERO,
    };
    let ship_update = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 1,
        base: 0,
        keyframe: true,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp: UnixMillis::ZERO,
    };
    let eth_transfer = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("e1"),
        from_address: SmolStr::new_static("0x1"),
        to_address: SmolStr::new_static("0x2"),
        amount: SmolStr::new_static("1"),
        token_symbol: SmolStr::new_static("ETH"),
        timestamp: UnixMillis::ZERO,
    };
    let sol_transfer = WalletTransfer {
        chain: WalletChain::Solana,
        event_id: SmolStr::new_static("s1"),
        from_address: SmolStr::new_static("So1"),
        to_address: SmolStr::new_static("So2"),
        amount: SmolStr::new_static("2"),
        token_symbol: SmolStr::new_static("SOL"),
        timestamp: UnixMillis::ZERO,
    };
    let x_event = XStreamEvent::Post(XPost {
        post_id: SmolStr::new_static("p1"),
        timestamp: UnixMillis::ZERO,
        x_user_id: SmolStr::new_static("u1"),
        text_segments: Vec::new(),
        media: Vec::new(),
        reference: None,
    });

    {
        let st = hub.state.read();
        st.news_producers[0].try_push(news_item.clone());
        st.index_producers[0].try_push(index_tick.clone());
        st.shipping_producers[0].try_push(ship_update.clone());
        st.eth_producers[0].try_push(eth_transfer.clone());
        st.sol_producers[0].try_push(sol_transfer.clone());
        st.x_producers[0].try_push(x_event.clone());
    }

    assert_eq!(
        block_on(news_stream.recv()),
        Some(StreamEvent::Item(news_item))
    );
    assert_eq!(
        block_on(index_stream.recv()),
        Some(StreamEvent::Item(index_tick))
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
                if idx % 2 == 0 {
                    w_hub.set_session(AuthSessionState::SignedIn(AccountIdentity {
                        user_id: SmolStr::new(format!("user-{idx}")),
                        wallet_kind: WalletKind::Ethereum,
                        wallet_address: addr.clone(),
                        plan: PlanCode::Pro,
                    }));
                } else {
                    w_hub.set_session(AuthSessionState::SignedOut);
                }
                w_hub.set_entitlements(Some(SessionEntitlements {
                    revision: idx,
                    plan: PlanCode::Pro,
                    values: BTreeMap::new(),
                    catalog: Vec::new(),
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
                .selections
                .is_empty()
        );

        let mut news_stream = hub.subscribe_news().await.unwrap();
        let dropped_stream = hub.subscribe_news().await.unwrap();
        drop(dropped_stream);

        {
            let st = hub.state.read();
            let sample_news = NewsItem {
                kind: NewsKind::Crypto,
                title: None,
                content: SmolStr::new_static("x"),
                timestamp: UnixMillis::ZERO,
            };
            assert!(st.news_producers[1].is_closed());
            assert_eq!(
                st.news_producers[1].try_push(sample_news),
                PushOutcome::Closed
            );

            for i in 0..64i64 {
                let item = NewsItem {
                    kind: NewsKind::General,
                    title: None,
                    content: SmolStr::new(format!("n-{i}")),
                    timestamp: UnixMillis::new(i).unwrap(),
                };
                assert_eq!(st.news_producers[0].try_push(item), PushOutcome::Delivered);
            }
            let overflow_item = NewsItem {
                kind: NewsKind::Political,
                title: None,
                content: SmolStr::new_static("overflow"),
                timestamp: UnixMillis::new(64).unwrap(),
            };
            assert_eq!(
                st.news_producers[0].try_push(overflow_item),
                PushOutcome::BackpressureGap
            );
        }

        assert_eq!(news_stream.state(), StreamState::Resyncing);
        assert_eq!(news_stream.recv().await, Some(StreamEvent::GapDetected));
        for i in 0..64i64 {
            match news_stream.recv().await {
                Some(StreamEvent::Item(item)) => assert_eq!(item.timestamp.as_i64(), i),
                other => panic!("expected news item {i}, got {other:?}"),
            }
        }
    });
}
