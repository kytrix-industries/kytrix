use ahash::AHashSet;
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    CalendarDate, CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot,
    MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem, NewsKind, NewsSource,
    PentagonPizzaIndexSnapshot, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::ws::{
    codec::DecodedPushEvent,
    protocol::SubscriptionTopic,
    replay_cache::{NEWS_REPLAY_LIMIT, ReplayCache, ShippingAreaState, ShippingSyncError},
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

fn ship(mmsi: u32, name: &str) -> ShippingShip {
    ShippingShip {
        mmsi,
        name: SmolStr::new(name),
        ship_type: 70,
        flag: Some(SmolStr::new_static("US")),
        destination: Some(SmolStr::new_static("PORT")),
        imo: Some(1_000_000 + mmsi),
        callsign: Some(SmolStr::new_static("CALL")),
        length_m: Some(200),
        width_m: Some(30),
        static_updated_at_ms: ts(1_700_000_000_000),
    }
}

fn pos(mmsi: u32, lat: i32, lon: i32) -> ShippingPosition {
    ShippingPosition {
        mmsi,
        lat_microdeg: lat,
        lon_microdeg: lon,
        heading: Some(90),
        updated_at_ms: ts(1_700_000_000_000),
    }
}

fn news_item(id: &str, ms: i64) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind: NewsKind::General,
        source: NewsSource::Telegram,
        channel: Some(SmolStr::new_static("chan")),
        title: None,
        content: SmolStr::new(format!("content-{id}")),
        url: None,
        published_at_ms: ts(ms),
    }
}

#[test]
fn shipping_area_state_sync_and_seq_strictness() {
    let mut state = ShippingAreaState::new(ShippingArea::Hormuz);
    assert_eq!(state.area(), ShippingArea::Hormuz);
    assert!(state.synthesize_keyframe().is_none());

    let delta_no_kf = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 2,
        base_seq: 1,
        keyframe: false,
        ships: vec![],
        positions: vec![pos(100, 1_000, 2_000)],
        removed: vec![],
        timestamp_ms: ts(1000),
    };
    assert_eq!(
        state.apply(&delta_no_kf),
        Err(ShippingSyncError::SequenceGap)
    );

    let kf = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 10,
        base_seq: 0,
        keyframe: true,
        ships: vec![ship(100, "A"), ship(200, "B")],
        positions: vec![pos(100, 10, 20), pos(200, 30, 40)],
        removed: vec![200],
        timestamp_ms: ts(2000),
    };
    state.apply(&kf).unwrap();
    let synth = state.synthesize_keyframe().unwrap();
    assert_eq!(synth.seq, 10);
    assert_eq!(synth.ships.len(), 1);
    assert_eq!(synth.positions.len(), 1);

    let same_seq_delta = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 10,
        base_seq: 10,
        keyframe: false,
        ships: vec![],
        positions: vec![pos(100, 11, 21)],
        removed: vec![],
        timestamp_ms: ts(2500),
    };
    assert_eq!(
        state.apply(&same_seq_delta),
        Err(ShippingSyncError::SequenceGap)
    );
    assert!(state.synthesize_keyframe().is_none());

    state.apply(&kf).unwrap();
    let lower_seq_delta = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 9,
        base_seq: 10,
        keyframe: false,
        ships: vec![],
        positions: vec![],
        removed: vec![],
        timestamp_ms: ts(2600),
    };
    assert_eq!(
        state.apply(&lower_seq_delta),
        Err(ShippingSyncError::SequenceGap)
    );

    state.apply(&kf).unwrap();
    let valid_delta = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        seq: 11,
        base_seq: 10,
        keyframe: false,
        ships: vec![ship(300, "C")],
        positions: vec![pos(300, 50, 60)],
        removed: vec![100],
        timestamp_ms: ts(3000),
    };
    state.apply(&valid_delta).unwrap();
    let after = state.synthesize_keyframe().unwrap();
    assert_eq!(after.seq, 11);
    assert_eq!(after.ships.len(), 1);
    assert_eq!(after.ships[0].mmsi, 300);
    assert_eq!(after.positions[0].mmsi, 300);

    let wrong_epoch = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 2,
        seq: 12,
        base_seq: 11,
        keyframe: false,
        ships: vec![],
        positions: vec![],
        removed: vec![],
        timestamp_ms: ts(3100),
    };
    assert_eq!(
        state.apply(&wrong_epoch),
        Err(ShippingSyncError::SequenceGap)
    );
    state.reset();
    assert!(state.synthesize_keyframe().is_none());
}

#[test]
fn replay_cache_caches_all_domains_caps_news_and_retains_active_topics() {
    let mut cache = ReplayCache::new();
    assert!(cache.replay_news().is_none());
    assert!(cache.crypto_etf().is_none());
    assert!(cache.market_indices_catalog().is_none());
    assert!(cache.economic_calendar().is_none());
    assert!(cache.fear_and_greed().is_none());
    assert!(cache.pentagon_pizza_index().is_none());
    assert!(cache.market_index_quote("SPX").is_none());
    assert!(cache.shipping_keyframe(ShippingArea::Hormuz).is_none());

    let initial_items: Vec<NewsItem> = (0..25)
        .map(|i| news_item(&format!("id-{i}"), 1_700_000_000_000 + i))
        .collect();
    cache
        .apply_push(&DecodedPushEvent::News(NewsEvent::Snapshot(initial_items)))
        .unwrap();
    let Some(NewsEvent::Snapshot(replayed)) = cache.replay_news() else {
        panic!("expected news replay");
    };
    assert_eq!(replayed.len(), NEWS_REPLAY_LIMIT);
    assert_eq!(replayed[0].id.as_str(), "id-5");
    assert_eq!(replayed[19].id.as_str(), "id-24");

    cache
        .apply_push(&DecodedPushEvent::News(NewsEvent::Item(news_item(
            "id-10",
            1_700_000_000_100,
        ))))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::News(NewsEvent::Item(news_item(
            "id-25",
            1_700_000_000_101,
        ))))
        .unwrap();
    let Some(NewsEvent::Snapshot(replayed2)) = cache.replay_news() else {
        panic!("expected news replay");
    };
    assert_eq!(replayed2.len(), NEWS_REPLAY_LIMIT);
    assert_eq!(replayed2.last().unwrap().id.as_str(), "id-25");

    cache
        .apply_push(&DecodedPushEvent::CryptoEtf(CryptoEtfSnapshot {
            assets: vec![],
            updated_at_ms: ts(1000),
        }))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 4,
                categories: vec![],
                indices: vec![],
            },
        ))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                events: vec![],
                updated_at_ms: ts(1000),
            },
        ))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::FearAndGreed(FearAndGreedSnapshot {
            current: 50,
            yesterday: None,
            last_week: None,
            last_month: None,
            last_year: None,
            yearly_high: None,
            yearly_low: None,
            updated_at_ms: ts(1000),
        }))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::PentagonPizzaIndex(
            PentagonPizzaIndexSnapshot {
                defcon_level: 4,
                observed_at_ms: ts(900),
                updated_at_ms: ts(1000),
            },
        ))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
            code: SmolStr::new_static("SPX"),
            last_price: 5000.0,
            open_price: 4990.0,
            high_price: 5010.0,
            low_price: 4980.0,
            prev_close_price: 4995.0,
            change_pct: 0.1,
            is_trading: true,
            timestamp_ms: ts(1000),
        }))
        .unwrap();
    cache
        .apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
            code: SmolStr::new_static("NDX"),
            last_price: 18000.0,
            open_price: 17990.0,
            high_price: 18010.0,
            low_price: 17980.0,
            prev_close_price: 17995.0,
            change_pct: 0.03,
            is_trading: true,
            timestamp_ms: ts(1000),
        }))
        .unwrap();
    cache
        .apply_shipping(&ShippingUpdate {
            area: ShippingArea::Hormuz,
            epoch: 1,
            seq: 1,
            base_seq: 0,
            keyframe: true,
            ships: vec![ship(1, "V")],
            positions: vec![pos(1, 100, 200)],
            removed: vec![],
            timestamp_ms: ts(1000),
        })
        .unwrap();

    assert!(cache.crypto_etf().is_some());
    assert_eq!(cache.market_indices_catalog().unwrap().revision, 4);
    assert!(cache.economic_calendar().is_some());
    assert_eq!(cache.fear_and_greed().unwrap().current, 50);
    assert_eq!(cache.pentagon_pizza_index().unwrap().defcon_level, 4);
    assert!(cache.market_index_quote("SPX").is_some());
    assert!(cache.shipping_keyframe(ShippingArea::Hormuz).is_some());

    let _ = CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };

    let mut active = AHashSet::new();
    active.insert(SubscriptionTopic::CryptoEtf);
    active.insert(SubscriptionTopic::MarketIndex(SmolStr::new_static("SPX")));
    cache.retain_topics(&active);

    assert!(cache.crypto_etf().is_some());
    assert!(cache.market_index_quote("SPX").is_some());
    assert!(cache.market_index_quote("NDX").is_none());
    assert!(cache.replay_news().is_none());
    assert!(cache.market_indices_catalog().is_none());
    assert!(cache.economic_calendar().is_none());
    assert!(cache.fear_and_greed().is_none());
    assert!(cache.pentagon_pizza_index().is_none());
    assert!(cache.shipping_keyframe(ShippingArea::Hormuz).is_none());

    cache.clear();
    assert!(cache.crypto_etf().is_none());
    assert!(cache.market_index_quote("SPX").is_none());
}

proptest! {
    #[test]
    fn proptest_shipping_delta_strict_increasing(
        start_seq in 1u64..1000u64,
        deltas in prop::collection::vec(0u64..5u64, 1..20)
    ) {
        let mut state = ShippingAreaState::new(ShippingArea::Hormuz);
        state.apply(&ShippingUpdate {
            area: ShippingArea::Hormuz,
            epoch: 1,
            seq: start_seq,
            base_seq: 0,
            keyframe: true,
            ships: vec![],
            positions: vec![pos(42, 1000, 2000)],
            removed: vec![],
            timestamp_ms: ts(1000),
        }).unwrap();

        let mut cur = start_seq;
        for step in deltas {
            let next_seq = cur + step;
            let res = state.apply(&ShippingUpdate {
                area: ShippingArea::Hormuz,
                epoch: 1,
                seq: next_seq,
                base_seq: cur,
                keyframe: false,
                ships: vec![],
                positions: vec![pos(42, 1000 + next_seq as i32, 2000)],
                removed: vec![],
                timestamp_ms: ts(1000 + next_seq as i64),
            });
            if step == 0 {
                prop_assert_eq!(res, Err(ShippingSyncError::SequenceGap));
                break;
            } else {
                prop_assert!(res.is_ok());
                cur = next_seq;
            }
        }
    }
}
