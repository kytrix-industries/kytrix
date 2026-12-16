use std::collections::HashSet;

use data_core::{Decimal, EvmAddress, LocalizedError, UnixMillis};
use smol_str::SmolStr;

use crate::{
    Adjustment, BINANCE_SPOT, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogSnapshot,
    ContractDate, ForceOrder, Instrument, InstrumentKind, InstrumentSelection, ListingInfo,
    ListingKey, ListingStatus, LongShortRatioPoint, MarketError, MarketTrade, OpenInterestPoint,
    OptionKind, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, PositionSide,
    PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
    PredictionEventsPage, PredictionEventsQuery, PredictionLeg, PredictionLegRef, PredictionMarket,
    PredictionMarketRef, PredictionOptionSummary, PredictionOrderBook, PredictionOrderBookUpdate,
    PredictionPricePoint, PredictionRange, PredictionSeries, QuantityKind, ScopeDescriptor,
    StatisticsTimeFrame, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, TradeSide, VenueId,
    VenueLoadState, VenueRoute, VenueScope,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidOrderKind,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTransferDirection,
        HyperliquidUserFill, HyperliquidWalletUpdate,
    },
    supported_venues, venue_descriptor, venue_requires_credentials, venues_supporting,
};

fn clone_val<T: Clone>(v: &T) -> T {
    v.clone()
}

#[test]
fn venue_metadata_and_capabilities() {
    assert_eq!(supported_venues().len(), 5);
    let mut seen = HashSet::new();
    for v in VenueId::ALL {
        assert!(!v.as_str().is_empty());
        assert!(v.display_name_key().starts_with("venue."));
        let desc = venue_descriptor(v);
        assert_eq!(desc.id, v);
        assert!(!desc.scopes.is_empty());
        assert_eq!(
            venue_requires_credentials(v),
            matches!(v, VenueId::Longbridge)
        );
        let j = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<VenueId>(&j).unwrap(), v);
        seen.insert(clone_val(&v));
        assert!(!format!("{desc:?}").is_empty());
        assert_eq!(clone_val(&desc), desc);
        assert_eq!(clone_val(&desc.scopes[0]), desc.scopes[0]);
        assert!(!format!("{:?}", desc.scopes[0]).is_empty());
    }
    assert_eq!(seen.len(), 5);
    assert!(VenueId::Binance < VenueId::Polymarket);
    assert_eq!(
        VenueId::Binance.cmp(&VenueId::Okx),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        VenueId::Binance.partial_cmp(&VenueId::Okx),
        Some(std::cmp::Ordering::Less)
    );

    let all_caps = [
        CapabilityId::Candlesticks,
        CapabilityId::OrderBook,
        CapabilityId::MarketTrade,
        CapabilityId::ForceOrder,
        CapabilityId::Tickers,
        CapabilityId::AllTickers,
        CapabilityId::OpenInterest,
        CapabilityId::TopTraderAccountRatio,
        CapabilityId::TopTraderPositionRatio,
        CapabilityId::LongShortAccountRatio,
        CapabilityId::TakerVolume,
        CapabilityId::PredictionEvents,
        CapabilityId::PredictionOrderBook,
        CapabilityId::Wallet,
    ];
    let mut cap_set = CapabilitySet::default();
    assert!(cap_set.is_empty());
    let mut cap_hash = HashSet::new();
    for c in all_caps {
        assert!(!venues_supporting(c).is_empty());
        let bit = CapabilitySet::bit(c);
        cap_set = cap_set.union(bit).with(c);
        assert!(cap_set.contains(c));
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<CapabilityId>(&j).unwrap(), c);
        cap_hash.insert(clone_val(&c));
        assert!(!format!("{c:?}").is_empty());
    }
    assert_eq!(cap_hash.len(), 14);
    assert!(CapabilityId::Candlesticks < CapabilityId::Wallet);
    assert_eq!(
        CapabilityId::Candlesticks.cmp(&CapabilityId::OrderBook),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        CapabilityId::Candlesticks.partial_cmp(&CapabilityId::OrderBook),
        Some(std::cmp::Ordering::Less)
    );
    let mut cs_hash = HashSet::new();
    cs_hash.insert(clone_val(&cap_set));
    assert!(!format!("{cap_set:?}").is_empty());

    let s1 = VenueScope::new("spot");
    let s2 = VenueScope::new_static(BINANCE_SPOT);
    assert_eq!(s1, s2);
    assert_eq!(s1.as_str(), "spot");
    assert_eq!(s1.cmp(&s2), std::cmp::Ordering::Equal);
    assert_eq!(s1.partial_cmp(&s2), Some(std::cmp::Ordering::Equal));
    let mut sc_set = HashSet::new();
    sc_set.insert(s1.clone());
    let sj = serde_json::to_string(&s1).unwrap();
    assert_eq!(serde_json::from_str::<VenueScope>(&sj).unwrap(), s1);

    let r1 = VenueRoute::new(VenueId::Binance, "spot");
    let r2 = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    assert_eq!(r1, r2);
    assert_eq!(r1.cmp(&r2), std::cmp::Ordering::Equal);
    assert_eq!(r1.partial_cmp(&r2), Some(std::cmp::Ordering::Equal));
    let mut r_set = HashSet::new();
    r_set.insert(r1.clone());
    let rj = serde_json::to_string(&r1).unwrap();
    assert_eq!(serde_json::from_str::<VenueRoute>(&rj).unwrap(), r1);

    let sd = ScopeDescriptor {
        route: r1,
        capabilities: cap_set,
        has_catalog: true,
    };
    assert_eq!(sd.clone(), sd);
    assert!(!format!("{sd:?}").is_empty());
}

#[test]
fn instruments_catalog_and_market_types() {
    for k in [
        InstrumentKind::Spot,
        InstrumentKind::Perpetual,
        InstrumentKind::Future,
        InstrumentKind::Option,
        InstrumentKind::Outcome,
    ] {
        assert_eq!(
            k.is_derivative(),
            matches!(
                k,
                InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option
            )
        );
        let j = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<InstrumentKind>(&j).unwrap(), k);
        let mut set = HashSet::new();
        set.insert(clone_val(&k));
        assert!(!format!("{k:?}").is_empty());
    }
    assert!(InstrumentKind::Spot < InstrumentKind::Outcome);
    assert_eq!(
        InstrumentKind::Spot.cmp(&InstrumentKind::Perpetual),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        InstrumentKind::Spot.partial_cmp(&InstrumentKind::Perpetual),
        Some(std::cmp::Ordering::Less)
    );

    for st in [
        ListingStatus::Trading,
        ListingStatus::Scheduled,
        ListingStatus::Halted,
        ListingStatus::Expired,
        ListingStatus::Settled,
    ] {
        assert_eq!(
            st.is_terminal(),
            matches!(st, ListingStatus::Expired | ListingStatus::Settled)
        );
        let j = serde_json::to_string(&st).unwrap();
        assert_eq!(serde_json::from_str::<ListingStatus>(&j).unwrap(), st);
        let mut set = HashSet::new();
        set.insert(clone_val(&st));
        assert!(!format!("{st:?}").is_empty());
    }

    for qk in [
        QuantityKind::BaseUnits,
        QuantityKind::QuoteNotional,
        QuantityKind::Contracts,
        QuantityKind::OutcomeShares,
    ] {
        let j = serde_json::to_string(&qk).unwrap();
        assert_eq!(serde_json::from_str::<QuantityKind>(&j).unwrap(), qk);
        let mut set = HashSet::new();
        set.insert(clone_val(&qk));
        assert!(!format!("{qk:?}").is_empty());
    }

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let spot = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let key = spot.listing_key(route.clone());
    assert_eq!(key.symbol, "BTC/USDT");
    assert_eq!(key.cmp(&key), std::cmp::Ordering::Equal);
    assert_eq!(key.partial_cmp(&key), Some(std::cmp::Ordering::Equal));
    let kj = serde_json::to_string(&key).unwrap();
    assert_eq!(serde_json::from_str::<ListingKey>(&kj).unwrap(), key);

    let sel = InstrumentSelection::new(key.clone());
    let sj = serde_json::to_string(&sel).unwrap();
    assert_eq!(
        serde_json::from_str::<InstrumentSelection>(&sj).unwrap(),
        sel
    );
    let mut sel_set = HashSet::new();
    sel_set.insert(sel.clone());
    assert!(!format!("{sel:?}").is_empty());

    let info = ListingInfo {
        key: key.clone(),
        instrument: spot,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("BTCUSDT"),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
    };
    assert_eq!(info.kind(), InstrumentKind::Spot);
    assert_eq!(info.base(), "BTC");
    assert_eq!(info.quote(), "USDT");
    assert_eq!(info.settle(), None);
    assert_eq!(info.unified_symbol(), info.key.symbol);
    assert_eq!(info.price_decimals(), 2);
    assert_eq!(info.qty_decimals(), 4);
    assert_eq!(info.clone(), info);
    assert!(!format!("{info:?}").is_empty());

    let empty_cat = CatalogSnapshot::default();
    assert_eq!(empty_cat.generation(), 0);
    assert!(!empty_cat.is_route_loaded(&route));
    let missing_key = ListingKey::new(route.clone(), "ETH/USDT");
    assert!(empty_cat.get(&missing_key).is_none());
    let snap = CatalogSnapshot::new(
        2,
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![info],
    );
    assert_eq!(snap.generation(), 2);
    assert_eq!(snap.scopes().len(), 1);
    assert!(snap.is_route_loaded(&route));
    assert_eq!(snap.listings().len(), 1);
    assert!(snap.get(&key).is_some());
    assert!(snap.get(&missing_key).is_none());
    assert_eq!(snap.listings_for_route(&route).count(), 1);
    assert_eq!(
        snap.filter(
            Some(CapabilityId::Candlesticks),
            Some(InstrumentKind::Spot),
            Some(VenueId::Binance)
        )
        .len(),
        1
    );
    assert!(
        snap.filter(
            Some(CapabilityId::OrderBook),
            Some(InstrumentKind::Spot),
            Some(VenueId::Binance)
        )
        .is_empty()
    );
    assert!(
        snap.filter(
            Some(CapabilityId::Candlesticks),
            Some(InstrumentKind::Perpetual),
            Some(VenueId::Binance)
        )
        .is_empty()
    );
    assert!(
        snap.filter(
            Some(CapabilityId::Candlesticks),
            Some(InstrumentKind::Spot),
            Some(VenueId::Okx)
        )
        .is_empty()
    );
    assert_eq!(snap.filter(None, None, None).len(), 1);
    assert!(!format!("{snap:?}").is_empty());
    assert_eq!(snap.clone().generation(), 2);

    let all_tfs = [
        TimeFrame::Second1,
        TimeFrame::Minute1,
        TimeFrame::Minute2,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute10,
        TimeFrame::Minute15,
        TimeFrame::Minute20,
        TimeFrame::Minute30,
        TimeFrame::Minute45,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour3,
        TimeFrame::Hour4,
        TimeFrame::Hour6,
        TimeFrame::Hour8,
        TimeFrame::Hour12,
        TimeFrame::Day1,
        TimeFrame::Day2,
        TimeFrame::Day3,
        TimeFrame::Week1,
        TimeFrame::Month1,
        TimeFrame::Month3,
        TimeFrame::Quarter1,
        TimeFrame::Year1,
    ];
    assert_eq!(TimeFrame::default(), TimeFrame::Minute1);
    let mut tf_set = HashSet::new();
    for tf in all_tfs {
        assert!(!tf.label().is_empty());
        let _ = tf.duration_ms();
        let j = serde_json::to_string(&tf).unwrap();
        assert_eq!(serde_json::from_str::<TimeFrame>(&j).unwrap(), tf);
        tf_set.insert(clone_val(&tf));
        assert!(!format!("{tf:?}").is_empty());
    }
    assert_eq!(tf_set.len(), 25);
    assert!(TimeFrame::Second1 < TimeFrame::Year1);
    assert_eq!(
        TimeFrame::Second1.cmp(&TimeFrame::Minute1),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        TimeFrame::Second1.partial_cmp(&TimeFrame::Minute1),
        Some(std::cmp::Ordering::Less)
    );

    assert_eq!(Adjustment::default(), Adjustment::None);
    for adj in [Adjustment::None, Adjustment::Forward] {
        assert!(!adj.label().is_empty());
        let j = serde_json::to_string(&adj).unwrap();
        assert_eq!(serde_json::from_str::<Adjustment>(&j).unwrap(), adj);
        let mut s = HashSet::new();
        s.insert(clone_val(&adj));
        assert!(!format!("{adj:?}").is_empty());
    }

    assert_eq!(StatisticsTimeFrame::default(), StatisticsTimeFrame::Minute5);
    let mut stf_set = HashSet::new();
    for stf in StatisticsTimeFrame::ALL {
        assert!(!stf.label().is_empty());
        let j = serde_json::to_string(&stf).unwrap();
        assert_eq!(
            serde_json::from_str::<StatisticsTimeFrame>(&j).unwrap(),
            stf
        );
        stf_set.insert(clone_val(&stf));
        assert!(!format!("{stf:?}").is_empty());
    }
    assert_eq!(stf_set.len(), 9);
    assert!(StatisticsTimeFrame::Minute5 < StatisticsTimeFrame::Day1);
    assert_eq!(
        StatisticsTimeFrame::Minute5.cmp(&StatisticsTimeFrame::Day1),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        StatisticsTimeFrame::Minute5.partial_cmp(&StatisticsTimeFrame::Day1),
        Some(std::cmp::Ordering::Less)
    );

    for side in [TradeSide::Buy, TradeSide::Sell] {
        let j = serde_json::to_string(&side).unwrap();
        assert_eq!(serde_json::from_str::<TradeSide>(&j).unwrap(), side);
        let mut s = HashSet::new();
        s.insert(clone_val(&side));
        assert!(!format!("{side:?}").is_empty());
    }
    for ps in [PositionSide::Long, PositionSide::Short] {
        let j = serde_json::to_string(&ps).unwrap();
        assert_eq!(serde_json::from_str::<PositionSide>(&j).unwrap(), ps);
        let mut s = HashSet::new();
        s.insert(clone_val(&ps));
        assert!(!format!("{ps:?}").is_empty());
    }

    let lvl = OrderBookLevel {
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    assert_eq!(clone_val(&lvl), lvl);
    assert!(!format!("{lvl:?}").is_empty());

    let obs = OrderBookSnapshot {
        listing: key.clone(),
        sequence: 1,
        timestamp: UnixMillis::ZERO,
        bids: vec![lvl],
        asks: vec![lvl],
    };
    assert_eq!(obs.clone(), obs);
    assert!(!format!("{obs:?}").is_empty());

    let obu = OrderBookUpdate {
        listing: key.clone(),
        is_snapshot: true,
        first_sequence: 1,
        last_sequence: 1,
        previous_sequence: None,
        timestamp: UnixMillis::ZERO,
        bids: vec![lvl],
        asks: vec![lvl],
    };
    assert_eq!(obu.clone(), obu);
    assert!(!format!("{obu:?}").is_empty());

    let candle = Candle {
        open_time: UnixMillis::ZERO,
        open: Decimal::ONE,
        high: Decimal::TWO,
        low: Decimal::ONE,
        close: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Decimal::TEN,
        is_closed: true,
    };
    assert_eq!(clone_val(&candle), candle);
    assert!(!format!("{candle:?}").is_empty());

    let trade = MarketTrade {
        id: 1,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        price: Decimal::ONE,
        quantity: Decimal::ONE,
    };
    assert_eq!(clone_val(&trade), trade);
    assert!(!format!("{trade:?}").is_empty());

    let fo = ForceOrder {
        listing: key.clone(),
        position_side: PositionSide::Long,
        price: Decimal::ONE,
        quantity: Decimal::ONE,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(fo.clone(), fo);
    assert!(!format!("{fo:?}").is_empty());

    let tk = Ticker {
        listing: key.clone(),
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: Decimal::ONE,
        high: Some(Decimal::TWO),
        low: Some(Decimal::ONE),
        last: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Some(Decimal::TEN),
        mark_price: None,
        index_price: None,
    };
    assert_eq!(tk.clone(), tk);
    assert!(!format!("{tk:?}").is_empty());

    let oi = OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: Decimal::ONE,
        notional: Some(Decimal::TWO),
    };
    assert_eq!(clone_val(&oi), oi);
    assert!(!format!("{oi:?}").is_empty());

    let lsr = LongShortRatioPoint {
        timestamp: UnixMillis::ZERO,
        ratio: Decimal::ONE,
    };
    assert_eq!(clone_val(&lsr), lsr);
    assert!(!format!("{lsr:?}").is_empty());

    let tv = TakerVolumePoint {
        timestamp: UnixMillis::ZERO,
        buy_volume: Decimal::ONE,
        sell_volume: Decimal::TWO,
    };
    assert_eq!(clone_val(&tv), tv);
    assert!(!format!("{tv:?}").is_empty());

    let cq = CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 100,
    };
    assert_eq!(cq.clone(), cq);
    assert!(!format!("{cq:?}").is_empty());

    let sq = StatsQuery {
        listing: key,
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 30,
    };
    assert_eq!(sq.clone(), sq);
    assert!(!format!("{sq:?}").is_empty());
}

#[test]
fn prediction_hyperliquid_and_errors() {
    assert_eq!(PredictionRange::default(), PredictionRange::All);
    for r in PredictionRange::ALL {
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<PredictionRange>(&j).unwrap(), r);
        let mut s = HashSet::new();
        s.insert(clone_val(&r));
        assert!(!format!("{r:?}").is_empty());
    }

    let route = VenueRoute::new_static(VenueId::Polymarket, "predict");
    let ev_ref = PredictionEventRef {
        route: route.clone(),
        event_id: SmolStr::new_static("ev1"),
    };
    assert_eq!(ev_ref.cmp(&ev_ref), std::cmp::Ordering::Equal);
    assert_eq!(ev_ref.partial_cmp(&ev_ref), Some(std::cmp::Ordering::Equal));
    let ej = serde_json::to_string(&ev_ref).unwrap();
    assert_eq!(
        serde_json::from_str::<PredictionEventRef>(&ej).unwrap(),
        ev_ref
    );
    let mut ev_set = HashSet::new();
    ev_set.insert(ev_ref.clone());

    let m_ref = PredictionMarketRef {
        event: ev_ref.clone(),
        market_id: SmolStr::new_static("m1"),
    };
    assert_eq!(m_ref.cmp(&m_ref), std::cmp::Ordering::Equal);
    assert_eq!(m_ref.partial_cmp(&m_ref), Some(std::cmp::Ordering::Equal));
    let mj = serde_json::to_string(&m_ref).unwrap();
    assert_eq!(
        serde_json::from_str::<PredictionMarketRef>(&mj).unwrap(),
        m_ref
    );
    let mut m_set = HashSet::new();
    m_set.insert(m_ref.clone());

    let l_ref = PredictionLegRef {
        market: m_ref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    assert_eq!(l_ref.cmp(&l_ref), std::cmp::Ordering::Equal);
    assert_eq!(l_ref.partial_cmp(&l_ref), Some(std::cmp::Ordering::Equal));
    let lj = serde_json::to_string(&l_ref).unwrap();
    assert_eq!(
        serde_json::from_str::<PredictionLegRef>(&lj).unwrap(),
        l_ref
    );
    let mut l_set = HashSet::new();
    l_set.insert(l_ref.clone());

    let cat = PredictionCategory {
        key: SmolStr::new_static("crypto"),
        label: SmolStr::new_static("Crypto"),
    };
    let opt = PredictionOptionSummary {
        label: SmolStr::new_static("Yes"),
        probability: Some(Decimal::new(5, 1)),
    };
    let card = PredictionEventCard {
        event: ev_ref.clone(),
        title: SmolStr::new_static("BTC > 100k"),
        category: cat.clone(),
        options: vec![opt.clone()],
        volume: Some(Decimal::TEN),
        liquidity: Some(Decimal::ONE),
        end_time: Some(UnixMillis::ZERO),
    };
    let page = PredictionEventsPage {
        events: vec![card.clone()],
        categories: vec![cat.clone()],
        next_cursor: None,
    };
    let query = PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        cursor: None,
        page_size: 24,
    };
    let leg = PredictionLeg {
        leg: l_ref.clone(),
        label: SmolStr::new_static("Yes"),
    };
    let market = PredictionMarket {
        market: m_ref,
        label: SmolStr::new_static("M1"),
        group_key: SmolStr::new_static("g"),
        group_label: SmolStr::new_static("G"),
        open: true,
        headline: true,
        legs: vec![leg.clone()],
        default_leg: Some(l_ref.clone()),
    };
    let detail = PredictionEventDetail {
        event: ev_ref,
        title: SmolStr::new_static("T"),
        markets: vec![market.clone()],
    };
    let pt = PredictionPricePoint {
        timestamp: UnixMillis::ZERO,
        probability: Decimal::new(5, 1),
    };
    let series = PredictionSeries {
        leg: l_ref.clone(),
        points: vec![clone_val(&pt)],
    };
    let pbook = PredictionOrderBook {
        leg: l_ref,
        tick_size: Decimal::new(1, 3),
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::ZERO,
    };
    let updates = [
        PredictionOrderBookUpdate::Replace {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::Levels {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::TickSize {
            tick_size: Decimal::new(1, 2),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(5, 1),
            timestamp: UnixMillis::ZERO,
        },
    ];
    for u in &updates {
        assert_eq!(u.clone(), *u);
        assert!(!format!("{u:?}").is_empty());
    }
    assert_eq!(opt.clone(), opt);
    assert_eq!(card.clone(), card);
    assert_eq!(page.clone(), page);
    assert_eq!(query.clone(), query);
    assert_eq!(leg.clone(), leg);
    assert_eq!(market.clone(), market);
    assert_eq!(detail.clone(), detail);
    assert_eq!(series.clone(), series);
    assert_eq!(pbook.clone(), pbook);
    assert!(!format!("{cat:?}{opt:?}{card:?}{page:?}{query:?}{leg:?}{market:?}{detail:?}{pt:?}{series:?}{pbook:?}").is_empty());

    let addr = EvmAddress::from_bytes([1u8; 20]);
    let key = ListingKey::new(route.clone(), "BTC");
    let order_kinds = [
        HyperliquidOrderKind::Market,
        HyperliquidOrderKind::Limit,
        HyperliquidOrderKind::StopMarket {
            trigger_price: Decimal::ONE,
        },
        HyperliquidOrderKind::StopLimit {
            trigger_price: Decimal::ONE,
        },
        HyperliquidOrderKind::TakeProfitMarket {
            trigger_price: Decimal::ONE,
        },
        HyperliquidOrderKind::TakeProfitLimit {
            trigger_price: Decimal::ONE,
        },
    ];
    for ok in order_kinds {
        assert_eq!(clone_val(&ok), ok);
        assert!(!format!("{ok:?}").is_empty());
    }
    let fill_dirs = [
        HyperliquidFillDirection::OpenLong,
        HyperliquidFillDirection::CloseLong,
        HyperliquidFillDirection::OpenShort,
        HyperliquidFillDirection::CloseShort,
        HyperliquidFillDirection::LongToShort,
        HyperliquidFillDirection::ShortToLong,
        HyperliquidFillDirection::LiquidatedCrossLong,
        HyperliquidFillDirection::LiquidatedCrossShort,
        HyperliquidFillDirection::LiquidatedIsolatedLong,
        HyperliquidFillDirection::LiquidatedIsolatedShort,
        HyperliquidFillDirection::PartialBorrowLiquidation,
        HyperliquidFillDirection::BackstopBorrowLiquidation,
        HyperliquidFillDirection::AutoDeleveraging,
        HyperliquidFillDirection::Settlement,
        HyperliquidFillDirection::NetChildVaults,
        HyperliquidFillDirection::Buy,
        HyperliquidFillDirection::Sell,
        HyperliquidFillDirection::SpotDustConversion,
    ];
    let mut fd_set = HashSet::new();
    for fd in fill_dirs {
        fd_set.insert(clone_val(&fd));
        assert!(!format!("{fd:?}").is_empty());
    }
    assert_eq!(fd_set.len(), 18);

    let mut td_set = HashSet::new();
    for td in [
        HyperliquidTransferDirection::Incoming,
        HyperliquidTransferDirection::Outgoing,
    ] {
        td_set.insert(clone_val(&td));
        assert!(!format!("{td:?}").is_empty());
    }
    assert_eq!(td_set.len(), 2);

    let sb = HyperliquidSpotBalance {
        asset: SmolStr::new_static("USDC"),
        total: Decimal::TEN,
        hold: Decimal::ZERO,
    };
    let ss = HyperliquidSpotState {
        balances: vec![sb.clone()],
    };
    let pp = HyperliquidPerpetualPosition {
        listing: key.clone(),
        size: Decimal::ONE,
        side: PositionSide::Long,
        entry_price: Some(Decimal::TEN),
        mark_price: Some(Decimal::TEN),
        liquidation_price: None,
        position_value: Some(Decimal::TEN),
        unrealized_pnl: Decimal::ZERO,
        margin: Some(Decimal::ONE),
        funding_since_open: Decimal::ZERO,
    };
    let ps = HyperliquidPerpetualState {
        positions: vec![pp.clone()],
    };
    let sp = HyperliquidSpotPair {
        base: SmolStr::new_static("PURR"),
        quote: SmolStr::new_static("USDC"),
    };
    let oo = HyperliquidOpenOrder {
        listing: key.clone(),
        order_id: 1,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        timestamp: UnixMillis::ZERO,
    };
    let ho = HyperliquidHistoricalOrder {
        listing: key.clone(),
        order_id: 1,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        status: SmolStr::new_static("filled"),
        timestamp: UnixMillis::ZERO,
    };
    let uf = HyperliquidUserFill {
        address: addr,
        listing: key.clone(),
        tid: 1,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::ZERO,
        fee_token: SmolStr::new_static("USDC"),
        liquidation: false,
        direction: Some(HyperliquidFillDirection::OpenLong),
    };
    let le = HyperliquidLedgerEvent {
        address: addr,
        hash: SmolStr::new_static("0x1"),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::TEN),
        value: Some(Decimal::TEN),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::ZERO,
    };
    let ac = HyperliquidAssetContext {
        listing: key.clone(),
        mark_price: Some(Decimal::TEN),
        mid_price: Some(Decimal::TEN),
    };
    let h_updates = [
        HyperliquidWalletUpdate::UserFills {
            is_snapshot: true,
            fills: vec![uf.clone()],
        },
        HyperliquidWalletUpdate::UserLedger {
            is_snapshot: true,
            events: vec![le.clone()],
        },
        HyperliquidWalletUpdate::FastAssetContexts {
            contexts: vec![ac.clone()],
        },
    ];
    for hu in &h_updates {
        assert_eq!(hu.clone(), *hu);
        assert!(!format!("{hu:?}").is_empty());
    }
    assert_eq!(HyperliquidSpotState::default().balances.len(), 0);
    assert_eq!(HyperliquidPerpetualState::default().positions.len(), 0);
    assert_eq!(ss.clone(), ss);
    assert_eq!(ps.clone(), ps);
    assert_eq!(sp.clone(), sp);
    assert_eq!(oo.clone(), oo);
    assert_eq!(ho.clone(), ho);
    assert!(!format!("{sb:?}{ss:?}{pp:?}{ps:?}{sp:?}{oo:?}{ho:?}{uf:?}{le:?}{ac:?}").is_empty());

    let errs = [
        MarketError::VenueNotLoaded(VenueId::Binance),
        MarketError::CredentialsRequired(VenueId::Longbridge),
        MarketError::UnsupportedCapability {
            route,
            capability: CapabilityId::OrderBook,
        },
        MarketError::ListingNotFound(key),
        MarketError::NoOrderBook,
        MarketError::RateLimited,
        MarketError::Network {
            reason: SmolStr::new_static("net"),
            retryable: true,
        },
        MarketError::Network {
            reason: SmolStr::new_static("fatal"),
            retryable: false,
        },
        MarketError::Timeout,
        MarketError::Protocol {
            reason: SmolStr::new_static("proto"),
        },
        MarketError::InvalidRequest {
            reason: SmolStr::new_static("bad"),
        },
        MarketError::Cancelled,
        MarketError::ServiceClosed,
    ];
    for e in &errs {
        assert!(!e.to_string().is_empty());
        assert!(!e.i18n_key().is_empty());
        assert_eq!(e, &e.clone());
        assert!(!format!("{e:?}").is_empty());
    }
    assert!(errs[5].is_retryable());
    assert!(errs[6].is_retryable());
    assert!(!errs[7].is_retryable());
    assert!(errs[8].is_retryable());
    assert!(!errs[0].is_retryable());

    let states = [
        VenueLoadState::Unloaded,
        VenueLoadState::Loading,
        VenueLoadState::Loaded,
        VenueLoadState::Failed(MarketError::Timeout),
    ];
    for s in &states {
        assert_eq!(s.clone(), *s);
        assert!(!format!("{s:?}").is_empty());
    }
}

#[test]
fn contract_date_option_kind_and_instrument_unified_symbol_contracts() {
    assert_eq!(ContractDate::new(2026, 0, 15), None);
    assert_eq!(ContractDate::new(2026, 13, 15), None);
    assert_eq!(ContractDate::new(2026, 6, 0), None);
    assert_eq!(ContractDate::new(2026, 6, 32), None);
    let d1 = ContractDate::new(2026, 12, 25).unwrap();
    let d2 = ContractDate::new(2000, 1, 5).unwrap();
    assert_eq!(d1.format_yymmdd(), "261225");
    assert_eq!(d2.format_yymmdd(), "000105");
    assert!(d2 < d1);
    assert_eq!(d2.cmp(&d1), std::cmp::Ordering::Less);
    assert_eq!(d2.partial_cmp(&d1), Some(std::cmp::Ordering::Less));
    let mut date_set = HashSet::new();
    date_set.insert(clone_val(&d1));
    assert!(!format!("{d1:?}").is_empty());

    assert_eq!(OptionKind::Call.code(), "C");
    assert_eq!(OptionKind::Put.code(), "P");
    assert!(OptionKind::Call < OptionKind::Put);
    assert_eq!(
        OptionKind::Call.cmp(&OptionKind::Put),
        std::cmp::Ordering::Less
    );
    assert_eq!(
        OptionKind::Call.partial_cmp(&OptionKind::Put),
        Some(std::cmp::Ordering::Less)
    );
    let mut opt_set = HashSet::new();
    for ok in [OptionKind::Call, OptionKind::Put] {
        opt_set.insert(clone_val(&ok));
        assert!(!format!("{ok:?}").is_empty());
    }
    assert_eq!(opt_set.len(), 2);

    let spot_plain = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let spot_brk = Instrument::Spot {
        base: SmolStr::new_static("BRK.B"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let spot_disambiguated = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("107")),
    };
    let perp_kpepe = Instrument::Perpetual {
        base: SmolStr::new_static("kPEPE"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let perp_inverse = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
    };
    let future = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: d1,
    };
    let option_call = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: d1,
        strike: Decimal::new(10000000, 2),
        option_kind: OptionKind::Call,
    };
    let option_put = Instrument::Option {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
        expiry: ContractDate::new(2026, 3, 27).unwrap(),
        strike: Decimal::new(250050, 2),
        option_kind: OptionKind::Put,
    };
    let outcome_plain = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let outcome_disambiguated = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("29103")),
    };

    assert_eq!(spot_plain.unified_symbol(), "BTC/USDT");
    assert_eq!(spot_brk.unified_symbol(), "BRK.B/USD");
    assert_eq!(spot_disambiguated.unified_symbol(), "HYPE/USDC#107");
    assert_eq!(perp_kpepe.unified_symbol(), "kPEPE/USDC:USDC");
    assert_eq!(perp_inverse.unified_symbol(), "BTC/USD:BTC");
    assert_eq!(future.unified_symbol(), "BTC/USDT:USDT-261225");
    assert_eq!(option_call.unified_symbol(), "BTC/USD:BTC-261225-100000-C");
    assert_eq!(option_put.unified_symbol(), "ETH/USDC:USDC-260327-2500.5-P");
    assert_eq!(outcome_plain.unified_symbol(), "BTC > 100k? (Yes)");
    assert_eq!(
        outcome_disambiguated.unified_symbol(),
        "BTC > 100k? (Yes)#29103"
    );

    assert_eq!(spot_plain.kind(), InstrumentKind::Spot);
    assert_eq!(perp_kpepe.kind(), InstrumentKind::Perpetual);
    assert_eq!(future.kind(), InstrumentKind::Future);
    assert_eq!(option_call.kind(), InstrumentKind::Option);
    assert_eq!(outcome_plain.kind(), InstrumentKind::Outcome);

    assert_eq!(spot_plain.base(), "BTC");
    assert_eq!(perp_kpepe.base(), "kPEPE");
    assert_eq!(future.base(), "BTC");
    assert_eq!(option_call.base(), "BTC");
    assert_eq!(outcome_plain.base(), "Yes");

    assert_eq!(spot_plain.quote(), "USDT");
    assert_eq!(perp_kpepe.quote(), "USDC");
    assert_eq!(future.quote(), "USDT");
    assert_eq!(option_call.quote(), "USD");
    assert_eq!(outcome_plain.quote(), "USDC");

    assert_eq!(spot_plain.settle(), None);
    assert_eq!(perp_kpepe.settle(), Some("USDC"));
    assert_eq!(future.settle(), Some("USDT"));
    assert_eq!(option_call.settle(), Some("BTC"));
    assert_eq!(outcome_plain.settle(), None);

    assert_eq!(spot_plain.expiry(), None);
    assert_eq!(perp_kpepe.expiry(), None);
    assert_eq!(future.expiry(), Some(d1));
    assert_eq!(option_call.expiry(), Some(d1));
    assert_eq!(outcome_plain.expiry(), None);

    assert_eq!(spot_plain.option_kind(), None);
    assert_eq!(perp_kpepe.option_kind(), None);
    assert_eq!(future.option_kind(), None);
    assert_eq!(option_call.option_kind(), Some(OptionKind::Call));
    assert_eq!(option_put.option_kind(), Some(OptionKind::Put));
    assert_eq!(outcome_plain.option_kind(), None);

    assert_eq!(spot_plain.strike(), None);
    assert_eq!(perp_kpepe.strike(), None);
    assert_eq!(future.strike(), None);
    assert_eq!(option_call.strike(), Some(Decimal::new(10000000, 2)));
    assert_eq!(outcome_plain.strike(), None);

    let mut inst_set = HashSet::new();
    for inst in [
        &spot_plain,
        &spot_disambiguated,
        &perp_kpepe,
        &future,
        &option_call,
        &option_put,
        &outcome_plain,
        &outcome_disambiguated,
    ] {
        inst_set.insert(clone_val(inst));
        assert!(!format!("{inst:?}").is_empty());
    }
    assert_eq!(inst_set.len(), 8);
}

#[test]
fn listing_info_unified_symbol_formats_all_supported_kinds_and_venues() {
    use crate::{
        BINANCE_USD_M_PERP, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SWAP,
    };

    let make_listing = |route: VenueRoute,
                        instrument: Instrument,
                        description: Option<&'static str>,
                        native_symbol: &'static str| ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: description.map(SmolStr::new_static),
        native_symbol: SmolStr::new_static(native_symbol),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
    };

    let listings = [
        make_listing(
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            Instrument::Spot {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            },
            None,
            "BTCUSDT",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
            Instrument::Spot {
                base: SmolStr::new_static("HYPE"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: Some(SmolStr::new_static("107")),
            },
            None,
            "@107",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            Instrument::Spot {
                base: SmolStr::new_static("AAPL"),
                quote: SmolStr::new_static("USD"),
                disambiguator: None,
            },
            Some("Apple Inc. - Common Stock"),
            "AAPL.US",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
            },
            None,
            "BTCUSDT",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USD"),
                settle: SmolStr::new_static("BTC"),
            },
            None,
            "BTC-USD-SWAP",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            Instrument::Perpetual {
                base: SmolStr::new_static("kPEPE"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            None,
            "kPEPE",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Okx, "futures"),
            Instrument::Future {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
                expiry: ContractDate::new(2026, 12, 25).unwrap(),
            },
            None,
            "BTC-USDT-261225",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Okx, "option"),
            Instrument::Option {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USD"),
                settle: SmolStr::new_static("BTC"),
                expiry: ContractDate::new(2026, 12, 25).unwrap(),
                strike: Decimal::new(10000000, 2),
                option_kind: OptionKind::Call,
            },
            None,
            "BTC-USD-261225-100000-C",
        ),
        make_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core"),
            Instrument::Outcome {
                title: SmolStr::new_static("BTC > 100k?"),
                side: SmolStr::new_static("Yes"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            None,
            "#291030",
        ),
    ];

    let expected_symbols = [
        "BTC/USDT",
        "HYPE/USDC#107",
        "AAPL/USD",
        "BTC/USDT:USDT",
        "BTC/USD:BTC",
        "kPEPE/USDC:USDC",
        "BTC/USDT:USDT-261225",
        "BTC/USD:BTC-261225-100000-C",
        "BTC > 100k? (Yes)",
    ];
    for (listing, expected) in listings.iter().zip(expected_symbols) {
        assert_eq!(listing.unified_symbol(), expected);
        assert_eq!(listing.key.symbol, listing.unified_symbol());
        assert_eq!(listing.kind(), listing.instrument.kind());
        assert_eq!(listing.base(), listing.instrument.base());
        assert_eq!(listing.quote(), listing.instrument.quote());
        assert_eq!(listing.settle(), listing.instrument.settle());
    }
    assert_eq!(
        listings[2].description.as_deref(),
        Some("Apple Inc. - Common Stock")
    );
    assert_eq!(listings[0].description, None);

    let snap = CatalogSnapshot::new(1, Vec::new(), listings.to_vec());
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Future), None).len(),
        1
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Option), None).len(),
        1
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Outcome), None).len(),
        1
    );
}
