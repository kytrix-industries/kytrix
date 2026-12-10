use std::collections::{BTreeMap, HashSet};

use data_core::{LocalizedError, UnixMillis};
use smol_str::SmolStr;

use crate::{
    AccountIdentity, AuthSessionState, BtcEtfRow, CalendarEvent, CalendarImportance,
    CryptocurrencyEtf, EntitlementFeature, EntitlementValue, EthEtfRow, FearAndGreedIndex,
    FearAndGreedPoint, FinancialCalendar, FinancialIndexCategory, FinancialIndexDefinition,
    FinancialIndexTick, FinancialIndicesCatalog, HypeEtfRow, KytrixError, LocalizedLabel,
    LoginFlowStarted, MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS, MutationOutcome, MutationUnknown,
    NewsItem, NewsKind, PentagonPizzaIndex, PlanCode, SessionEntitlements, ShippingArea,
    ShippingPosition, ShippingShip, ShippingUpdate, SolEtfRow, WalletChain, WalletKind,
    WalletSelection, WalletSelectionsPage, WalletTransfer, XMedia, XPost, XPostReference,
    XPostsBatch, XSelection, XSelectionStatus, XSelectionsPage, XStreamEvent, XTextSegment,
    XUserProfile, compare_wallet_selections,
};

fn clone_val<T: Clone>(v: &T) -> T {
    v.clone()
}

#[test]
fn kytrix_errors_and_session_entitlements() {
    let errors = [
        KytrixError::NotSignedIn,
        KytrixError::Authentication,
        KytrixError::EntitlementRequired,
        KytrixError::RateLimited,
        KytrixError::TopicLimitExceeded,
        KytrixError::QuotaExceeded,
        KytrixError::ProtectedAccount,
        KytrixError::NotFound,
        KytrixError::InvalidArgument {
            reason: SmolStr::new_static("bad"),
        },
        KytrixError::UpstreamUnavailable,
        KytrixError::Timeout,
        KytrixError::Network {
            reason: SmolStr::new_static("net"),
        },
        KytrixError::Protocol {
            reason: SmolStr::new_static("proto"),
        },
        KytrixError::AccountChanged,
        KytrixError::RouteChanged,
        KytrixError::Cancelled,
        KytrixError::Closed,
    ];
    for e in &errors {
        assert!(!e.to_string().is_empty());
        assert!(!e.i18n_key().is_empty());
        assert_eq!(e, &e.clone());
        assert!(!format!("{e:?}").is_empty());
    }

    let unknowns = [
        MutationUnknown::Timeout,
        MutationUnknown::Disconnected,
        MutationUnknown::Read,
        MutationUnknown::Write,
        MutationUnknown::Protocol,
        MutationUnknown::RouteChanged,
        MutationUnknown::Authentication,
        MutationUnknown::ServerUnknown,
    ];
    for u in unknowns {
        assert!(!u.i18n_key().is_empty());
        assert_eq!(clone_val(&u), u);
        assert!(!format!("{u:?}").is_empty());
    }

    let outcomes = [
        MutationOutcome::Confirmed(1u32),
        MutationOutcome::Rejected(KytrixError::NotFound),
        MutationOutcome::Unknown(MutationUnknown::Timeout),
    ];
    for o in &outcomes {
        assert_eq!(o.clone(), *o);
        assert!(!format!("{o:?}").is_empty());
    }

    assert_eq!(PlanCode::default(), PlanCode::Free);
    let mut plan_set = HashSet::new();
    for p in [PlanCode::Free, PlanCode::Plus, PlanCode::Pro] {
        assert!(!p.as_str().is_empty());
        let j = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<PlanCode>(&j).unwrap(), p);
        plan_set.insert(clone_val(&p));
        assert!(!format!("{p:?}").is_empty());
    }
    assert_eq!(plan_set.len(), 3);

    let mut wk_set = HashSet::new();
    for wk in [WalletKind::Ethereum, WalletKind::Solana] {
        let j = serde_json::to_string(&wk).unwrap();
        assert_eq!(serde_json::from_str::<WalletKind>(&j).unwrap(), wk);
        wk_set.insert(clone_val(&wk));
        assert!(!format!("{wk:?}").is_empty());
    }
    assert_eq!(wk_set.len(), 2);

    let id = AccountIdentity {
        user_id: SmolStr::new_static("u1"),
        wallet_kind: WalletKind::Ethereum,
        wallet_address: SmolStr::new_static("0x1"),
        plan: PlanCode::Pro,
    };
    let ij = serde_json::to_string(&id).unwrap();
    assert_eq!(serde_json::from_str::<AccountIdentity>(&ij).unwrap(), id);
    assert_eq!(id.clone(), id);
    assert!(!format!("{id:?}").is_empty());

    let feat = EntitlementFeature {
        key: SmolStr::new_static("x"),
        display_name_en: SmolStr::new_static("X"),
        display_name_zh: SmolStr::new_static("X"),
        description: SmolStr::new_static("desc"),
        unit: SmolStr::new_static("accounts"),
        min_value: 0,
        max_value: 100,
        sort_order: 1,
    };
    assert_eq!(feat.clone(), feat);
    assert!(!format!("{feat:?}").is_empty());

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

    let ev_clone = clone_val(&EntitlementValue::Enabled(true));
    assert_eq!(ev_clone, EntitlementValue::Enabled(true));
    assert!(!format!("{ev_clone:?}{ent:?}").is_empty());
    assert_eq!(ent.clone(), ent);

    let auth_states = [
        AuthSessionState::SignedOut,
        AuthSessionState::SignedIn(id),
        AuthSessionState::RefreshOutcomeUnknown,
        AuthSessionState::Invalidated,
    ];
    for s in &auth_states {
        assert_eq!(s.clone(), *s);
        assert!(!format!("{s:?}").is_empty());
    }
    let started = LoginFlowStarted {
        authorize_url: SmolStr::new_static("https://account.kytrix.xyz/login"),
    };
    assert_eq!(started.clone(), started);
    assert!(!format!("{started:?}").is_empty());
}

#[test]
fn all_ten_kytrix_domain_models() {
    assert_eq!(MAX_X_SEARCH_PROFILES, 10);
    assert_eq!(MAX_X_SELECTIONS, 5_000);

    let mut nk_set = HashSet::new();
    for nk in [NewsKind::General, NewsKind::Crypto, NewsKind::Political] {
        let j = serde_json::to_string(&nk).unwrap();
        assert_eq!(serde_json::from_str::<NewsKind>(&j).unwrap(), nk);
        nk_set.insert(clone_val(&nk));
        assert!(!format!("{nk:?}").is_empty());
    }
    assert_eq!(nk_set.len(), 3);

    let news = NewsItem {
        kind: NewsKind::Crypto,
        title: Some(SmolStr::new_static("T")),
        content: SmolStr::new_static("C"),
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(news.clone(), news);
    assert!(!format!("{news:?}").is_empty());

    let label = LocalizedLabel {
        en: SmolStr::new_static("US"),
        zh: SmolStr::new_static("美国"),
    };
    let lj = serde_json::to_string(&label).unwrap();
    assert_eq!(serde_json::from_str::<LocalizedLabel>(&lj).unwrap(), label);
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
        categories: vec![cat.clone()],
        indices: vec![def.clone()],
    };
    assert_eq!(FinancialIndicesCatalog::default().indices.len(), 0);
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
    assert_eq!(catalog.clone(), catalog);
    assert_eq!(tick.clone(), tick);
    assert!(!format!("{cat:?}{def:?}{catalog:?}{tick:?}").is_empty());

    let etf = CryptocurrencyEtf {
        btc: BTreeMap::from([(SmolStr::new_static("2026-01-01"), BtcEtfRow::default())]),
        eth: BTreeMap::from([(SmolStr::new_static("2026-01-01"), EthEtfRow::default())]),
        sol: BTreeMap::from([(SmolStr::new_static("2026-01-01"), SolEtfRow::default())]),
        hype: BTreeMap::from([(SmolStr::new_static("2026-01-01"), HypeEtfRow::default())]),
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(CryptocurrencyEtf::default().btc.len(), 0);
    assert_eq!(etf.clone(), etf);
    assert!(!format!("{etf:?}").is_empty());

    let mut imp_set = HashSet::new();
    for imp in [
        CalendarImportance::Unspecified,
        CalendarImportance::Low,
        CalendarImportance::Medium,
        CalendarImportance::High,
    ] {
        imp_set.insert(clone_val(&imp));
        assert!(!format!("{imp:?}").is_empty());
    }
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
        events: vec![cal_ev.clone()],
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(FinancialCalendar::default().events.len(), 0);
    assert_eq!(cal.clone(), cal);
    assert!(!format!("{cal_ev:?}{cal:?}").is_empty());

    let fg_pt = FearAndGreedPoint {
        date: SmolStr::new_static("2026-12-09"),
        score: 65,
    };
    let fg = FearAndGreedIndex {
        current: 70,
        yesterday: Some(fg_pt.clone()),
        last_week: None,
        last_month: None,
        last_year: None,
        yearly_high: None,
        yearly_low: None,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(FearAndGreedIndex::default().current, 0);
    assert_eq!(fg.clone(), fg);
    assert!(!format!("{fg_pt:?}{fg:?}").is_empty());

    let pizza = PentagonPizzaIndex::default();
    assert_eq!(clone_val(&pizza), pizza);
    assert!(!format!("{pizza:?}").is_empty());

    let mut area_set = HashSet::new();
    area_set.insert(clone_val(&ShippingArea::Hormuz));
    assert_eq!(
        ShippingArea::Hormuz.cmp(&ShippingArea::Hormuz),
        std::cmp::Ordering::Equal
    );
    assert_eq!(
        ShippingArea::Hormuz.partial_cmp(&ShippingArea::Hormuz),
        Some(std::cmp::Ordering::Equal)
    );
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
    let su = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 1,
        base: 0,
        keyframe: true,
        ships: vec![ship.clone()],
        positions: vec![clone_val(&pos)],
        removed: Vec::new(),
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(su.clone(), su);
    assert!(!format!("{ship:?}{pos:?}{su:?}").is_empty());

    let mut wc_set = HashSet::new();
    for wc in [WalletChain::Ethereum, WalletChain::Solana] {
        wc_set.insert(clone_val(&wc));
        assert!(!format!("{wc:?}").is_empty());
    }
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
    assert_eq!(
        compare_wallet_selections(&ws1, &ws2),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        compare_wallet_selections(&ws3, &ws1),
        std::cmp::Ordering::Less
    );

    let wsp = WalletSelectionsPage {
        selections: vec![ws1.clone()],
        limit: 10,
    };
    assert_eq!(WalletSelectionsPage::default().limit, 0);
    let wt = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("ev1"),
        from_address: SmolStr::new_static("0xa"),
        to_address: SmolStr::new_static("0xb"),
        amount: SmolStr::new_static("1.5"),
        token_symbol: SmolStr::new_static("ETH"),
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(wsp.clone(), wsp);
    assert_eq!(wt.clone(), wt);
    assert!(!format!("{ws1:?}{wsp:?}{wt:?}").is_empty());

    let mut xst_set = HashSet::new();
    for xs in [
        XSelectionStatus::Pending,
        XSelectionStatus::Active,
        XSelectionStatus::Paused,
    ] {
        xst_set.insert(clone_val(&xs));
        assert!(!format!("{xs:?}").is_empty());
    }
    assert_eq!(xst_set.len(), 3);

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
        selections: vec![xsel.clone()],
        limit: 10,
    };
    assert_eq!(XSelectionsPage::default().limit, 0);
    let seg = XTextSegment {
        text: SmolStr::new_static("hi"),
        url: None,
    };
    let media = [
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
        text_segments: vec![seg.clone()],
        media: media.to_vec(),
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
        posts: vec![post_repost.clone(), post_quote.clone()],
        profiles: vec![profile.clone()],
    };
    assert_eq!(XPostsBatch::default().posts.len(), 0);
    let se1 = XStreamEvent::Profile(profile.clone());
    let se2 = XStreamEvent::Post(post_repost);
    assert_eq!(xsp.clone(), xsp);
    assert_eq!(batch.clone(), batch);
    assert_eq!(se1.clone(), se1);
    assert_eq!(se2.clone(), se2);
    assert!(
        !format!("{profile:?}{xsel:?}{xsp:?}{seg:?}{media:?}{post_quote:?}{batch:?}{se1:?}{se2:?}")
            .is_empty()
    );
}
