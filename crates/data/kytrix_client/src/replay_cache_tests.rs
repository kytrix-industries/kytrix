use std::collections::BTreeMap;

use ahash::AHashSet;
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    FinancialIndexTick, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::ws::replay_cache::{FinancialIndexCache, ShippingAreaState, ShippingSyncError};

fn sample_ship(mmsi: u32, name: &str) -> ShippingShip {
    ShippingShip {
        mmsi,
        imo: 1000 + mmsi,
        call_sign: SmolStr::new("CALL"),
        name: SmolStr::new(name),
        destination: SmolStr::new("DEST"),
        ship_type: 70,
        flag_mid: 235,
        draught: 120,
        dim_to_bow: 100,
        dim_to_stern: 50,
        dim_to_port: 15,
        dim_to_starboard: 15,
        eta_month: 6,
        eta_day: 12,
        eta_hour: 10,
        eta_minute: 30,
        static_updated_at: UnixMillis::new(1_700_000_000_000).expect("ts"),
    }
}

fn sample_pos(mmsi: u32, lat: i32, lon: i32) -> ShippingPosition {
    ShippingPosition {
        mmsi,
        latitude_microdeg: lat,
        longitude_microdeg: lon,
        sog: 125,
        cog: 1800,
        heading: 180,
        nav_status: 0,
        last_update: UnixMillis::new(1_700_000_000_000).expect("ts"),
    }
}

#[test]
fn shipping_area_state_keyframe_delta_gap_and_synthesis() {
    let mut state = ShippingAreaState::new(ShippingArea::Hormuz);
    assert_eq!(state.area(), ShippingArea::Hormuz);
    assert!(state.synthesize_keyframe().is_none());

    let delta_before_keyframe = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 2,
        base: 1,
        keyframe: false,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp: UnixMillis::new(1000).expect("ts"),
    };
    assert_eq!(
        state.apply(&delta_before_keyframe),
        Err(ShippingSyncError::SequenceGap)
    );

    let keyframe = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 10,
        base: 0,
        keyframe: true,
        ships: vec![
            sample_ship(300, "Charlie"),
            sample_ship(100, "Alpha"),
            sample_ship(200, "Beta"),
        ],
        positions: vec![
            sample_pos(300, 26_000_000, 56_000_000),
            sample_pos(100, 26_100_000, 56_100_000),
            sample_pos(200, 26_200_000, 56_200_000),
        ],
        removed: vec![200],
        timestamp: UnixMillis::new(2000).expect("ts"),
    };
    state.apply(&keyframe).expect("keyframe applies");

    let synth = state.synthesize_keyframe().expect("synthesized keyframe");
    assert!(synth.keyframe);
    assert_eq!(synth.epoch, 1);
    assert_eq!(synth.sequence, 10);
    assert_eq!(synth.base, 0);
    assert_eq!(
        synth.ships.iter().map(|s| s.mmsi).collect::<Vec<_>>(),
        vec![100, 300]
    );
    assert_eq!(
        synth.positions.iter().map(|p| p.mmsi).collect::<Vec<_>>(),
        vec![100, 300]
    );

    let delta_ok = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 11,
        base: 10,
        keyframe: false,
        ships: vec![sample_ship(150, "Mid")],
        positions: vec![sample_pos(150, 26_500_000, 56_500_000)],
        removed: vec![300],
        timestamp: UnixMillis::new(3000).expect("ts"),
    };
    state.apply(&delta_ok).expect("delta applies");
    let synth2 = state
        .synthesize_keyframe()
        .expect("synthesized after delta");
    assert_eq!(synth2.sequence, 11);
    assert_eq!(
        synth2.ships.iter().map(|s| s.mmsi).collect::<Vec<_>>(),
        vec![100, 150]
    );
    assert_eq!(
        synth2.positions.iter().map(|p| p.mmsi).collect::<Vec<_>>(),
        vec![100, 150]
    );

    let wrong_epoch = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 2,
        sequence: 12,
        base: 11,
        keyframe: false,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp: UnixMillis::new(4000).expect("ts"),
    };
    assert_eq!(
        state.apply(&wrong_epoch),
        Err(ShippingSyncError::SequenceGap)
    );
    assert!(state.synthesize_keyframe().is_none());

    state.apply(&keyframe).expect("reinit");
    let wrong_base = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 12,
        base: 9,
        keyframe: false,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp: UnixMillis::new(4000).expect("ts"),
    };
    assert_eq!(
        state.apply(&wrong_base),
        Err(ShippingSyncError::SequenceGap)
    );
    assert!(state.synthesize_keyframe().is_none());

    state.apply(&keyframe).expect("reinit 2");
    let backward_seq = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 1,
        sequence: 9,
        base: 10,
        keyframe: false,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp: UnixMillis::new(4000).expect("ts"),
    };
    assert_eq!(
        state.apply(&backward_seq),
        Err(ShippingSyncError::SequenceGap)
    );
    assert!(state.synthesize_keyframe().is_none());

    state.apply(&keyframe).expect("reinit 3");
    state.reset();
    assert!(state.synthesize_keyframe().is_none());
}

#[test]
fn financial_index_cache_operations() {
    let mut cache = FinancialIndexCache::new();
    let tick_spx = FinancialIndexTick {
        code: SmolStr::new_static("SPX"),
        last_cents: 500_000,
        open_cents: 499_000,
        high_cents: 501_000,
        low_cents: 498_000,
        close_cents: 499_500,
        is_trading: true,
        timestamp: UnixMillis::new(1000).expect("ts"),
    };
    let tick_ndx = FinancialIndexTick {
        code: SmolStr::new_static("NDX"),
        last_cents: 1_800_000,
        open_cents: 1_790_000,
        high_cents: 1_810_000,
        low_cents: 1_785_000,
        close_cents: 1_795_000,
        is_trading: false,
        timestamp: UnixMillis::new(2000).expect("ts"),
    };

    cache.record(tick_spx.clone());
    cache.record(tick_ndx.clone());
    assert_eq!(cache.get("SPX"), Some(tick_spx.clone()));
    assert_eq!(cache.get("NDX"), Some(tick_ndx));
    assert_eq!(cache.get("MISSING"), None);

    let mut active = AHashSet::new();
    active.insert(SmolStr::new_static("SPX"));
    cache.retain_codes(&active);
    assert_eq!(cache.get("SPX"), Some(tick_spx));
    assert_eq!(cache.get("NDX"), None);

    cache.clear();
    assert_eq!(cache.get("SPX"), None);
}

proptest! {
    #[test]
    fn prop_shipping_state_monotonic_deltas_and_keyframe_equivalence(
        epoch in 1u64..10u64,
        init_seq in 1u64..50u64,
        init_mmsis in prop::collection::vec(1u32..40u32, 0..10),
        steps in prop::collection::vec(
            (0u64..5u64, prop::collection::vec(1u32..40u32, 0..5), prop::collection::vec(1u32..40u32, 0..5)),
            1..15
        ),
    ) {
        let mut state = ShippingAreaState::new(ShippingArea::Hormuz);
        let mut expected = BTreeMap::new();
        let mut ships = Vec::new();
        let mut positions = Vec::new();
        for &mmsi in &init_mmsis {
            let ship = sample_ship(mmsi, "S");
            let pos = sample_pos(mmsi, 26_000_000, 56_000_000);
            expected.insert(mmsi, (ship.clone(), pos));
            ships.push(ship);
            positions.push(pos);
        }

        let keyframe = ShippingUpdate {
            area: ShippingArea::Hormuz,
            epoch,
            sequence: init_seq,
            base: 0,
            keyframe: true,
            ships,
            positions,
            removed: Vec::new(),
            timestamp: UnixMillis::new(1000).unwrap(),
        };
        prop_assert_eq!(state.apply(&keyframe), Ok(()));

        let mut cur_seq = init_seq;
        for (idx, (seq_step, adds, removes)) in steps.into_iter().enumerate() {
            let next_seq = cur_seq + seq_step;
            let mut d_ships = Vec::new();
            let mut d_pos = Vec::new();
            for mmsi in &removes {
                expected.remove(mmsi);
            }
            for mmsi in &adds {
                let ship = sample_ship(*mmsi, "D");
                let pos = sample_pos(*mmsi, 26_000_000 + idx as i32, 56_000_000);
                expected.insert(*mmsi, (ship.clone(), pos));
                d_ships.push(ship);
                d_pos.push(pos);
            }
            let delta = ShippingUpdate {
                area: ShippingArea::Hormuz,
                epoch,
                sequence: next_seq,
                base: cur_seq,
                keyframe: false,
                ships: d_ships,
                positions: d_pos,
                removed: removes,
                timestamp: UnixMillis::new(2000 + idx as i64).unwrap(),
            };
            prop_assert_eq!(state.apply(&delta), Ok(()));
            cur_seq = next_seq;
        }

        let synth = state.synthesize_keyframe().unwrap();
        prop_assert_eq!(synth.epoch, epoch);
        prop_assert_eq!(synth.sequence, cur_seq);
        let expected_mmsis: Vec<u32> = expected.keys().copied().collect();
        let actual_ship_mmsis: Vec<u32> = synth.ships.iter().map(|s| s.mmsi).collect();
        let actual_pos_mmsis: Vec<u32> = synth.positions.iter().map(|p| p.mmsi).collect();
        prop_assert_eq!(&actual_ship_mmsis, &expected_mmsis);
        prop_assert_eq!(&actual_pos_mmsis, &expected_mmsis);

        let mut replayed = ShippingAreaState::new(ShippingArea::Hormuz);
        prop_assert_eq!(replayed.apply(&synth), Ok(()));
        prop_assert_eq!(replayed.synthesize_keyframe(), Some(synth));
    }

    #[test]
    fn prop_shipping_state_rejects_any_non_monotonic_or_mismatched_delta(
        epoch in 1u64..10u64,
        seq in 10u64..100u64,
        bad_epoch in 11u64..20u64,
        bad_base_offset in 1u64..9u64,
        back_step in 1u64..9u64,
    ) {
        let keyframe = ShippingUpdate {
            area: ShippingArea::Hormuz,
            epoch,
            sequence: seq,
            base: 0,
            keyframe: true,
            ships: vec![sample_ship(10, "A")],
            positions: vec![sample_pos(10, 26_000_000, 56_000_000)],
            removed: Vec::new(),
            timestamp: UnixMillis::new(1000).unwrap(),
        };

        for bad_delta in [
            ShippingUpdate {
                epoch: bad_epoch,
                base: seq,
                sequence: seq + 1,
                keyframe: false,
                ..keyframe.clone()
            },
            ShippingUpdate {
                epoch,
                base: seq - bad_base_offset,
                sequence: seq + 1,
                keyframe: false,
                ..keyframe.clone()
            },
            ShippingUpdate {
                epoch,
                base: seq,
                sequence: seq - back_step,
                keyframe: false,
                ..keyframe.clone()
            },
        ] {
            let mut s = ShippingAreaState::new(ShippingArea::Hormuz);
            prop_assert_eq!(s.apply(&keyframe), Ok(()));
            prop_assert_eq!(s.apply(&bad_delta), Err(ShippingSyncError::SequenceGap));
            prop_assert!(s.synthesize_keyframe().is_none());
        }
    }

    #[test]
    fn prop_financial_index_cache_retain_evicts_only_inactive_codes(
        records in prop::collection::vec(("[A-Z]{2,5}", 1u32..100_000u32), 1..20),
        retain in prop::collection::vec("[A-Z]{2,5}", 0..10),
    ) {
        let mut cache = FinancialIndexCache::new();
        let mut latest = BTreeMap::new();
        for (idx, (code, price)) in records.into_iter().enumerate() {
            let tick = FinancialIndexTick {
                code: SmolStr::new(&code),
                last_cents: price,
                open_cents: price,
                high_cents: price,
                low_cents: price,
                close_cents: price,
                is_trading: idx % 2 == 0,
                timestamp: UnixMillis::new(1000 + idx as i64).unwrap(),
            };
            latest.insert(code, tick.clone());
            cache.record(tick);
        }

        let active: AHashSet<SmolStr> = retain.iter().map(SmolStr::new).collect();
        cache.retain_codes(&active);

        for (code, expected_tick) in latest {
            let smol = SmolStr::new(&code);
            if active.contains(&smol) {
                prop_assert_eq!(cache.get(&code), Some(expected_tick));
            } else {
                prop_assert_eq!(cache.get(&code), None);
            }
        }
    }
}

#[test]
fn replay_cache_extreme_sequence_and_empty_code_boundaries() {
    let mut state = ShippingAreaState::new(ShippingArea::Hormuz);
    let keyframe = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 0,
        sequence: u64::MAX - 1,
        base: 0,
        keyframe: true,
        ships: vec![sample_ship(10, "A")],
        positions: vec![sample_pos(10, 1_000_000, 103_000_000)],
        removed: vec![10],
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(state.apply(&keyframe), Ok(()));
    let synth0 = state.synthesize_keyframe().unwrap();
    assert!(synth0.ships.is_empty());
    assert!(synth0.positions.is_empty());

    let dup_seq_delta = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 0,
        sequence: u64::MAX - 1,
        base: u64::MAX - 1,
        keyframe: false,
        ships: vec![sample_ship(20, "B")],
        positions: Vec::new(),
        removed: vec![20],
        timestamp: UnixMillis::new(1).unwrap(),
    };
    assert_eq!(state.apply(&dup_seq_delta), Ok(()));
    let synth1 = state.synthesize_keyframe().unwrap();
    assert_eq!(synth1.ships.len(), 1);
    assert!(synth1.positions.is_empty());

    let max_delta = ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 0,
        sequence: u64::MAX,
        base: u64::MAX - 1,
        keyframe: false,
        ships: Vec::new(),
        positions: vec![sample_pos(20, 2_000_000, 104_000_000)],
        removed: Vec::new(),
        timestamp: UnixMillis::new(i64::MAX).unwrap(),
    };
    assert_eq!(state.apply(&max_delta), Ok(()));
    let synth2 = state.synthesize_keyframe().unwrap();
    assert_eq!(synth2.sequence, u64::MAX);
    assert_eq!(synth2.timestamp.as_i64(), i64::MAX);

    let cache = FinancialIndexCache::new();
    assert_eq!(cache.get(""), None);
}
