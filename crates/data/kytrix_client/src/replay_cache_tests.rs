use ahash::AHashSet;
use data_core::UnixMillis;
use kytrix_model::{
    FinancialIndexTick, ShippingArea, ShippingPosition, ShippingShip, ShippingUpdate,
};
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
    assert_eq!(state.clone(), state);
    assert!(!format!("{state:?}").is_empty());

    let err_copy = ShippingSyncError::SequenceGap;
    assert_eq!(err_copy, ShippingSyncError::SequenceGap);
    assert!(!format!("{err_copy:?}").is_empty());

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
    assert_eq!(state.clone(), state);
    assert!(!format!("{state:?}").is_empty());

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
    assert_eq!(cache.clone(), cache);
    assert!(!format!("{cache:?}").is_empty());

    let mut active = AHashSet::new();
    active.insert(SmolStr::new_static("SPX"));
    cache.retain_codes(&active);
    assert_eq!(cache.get("SPX"), Some(tick_spx));
    assert_eq!(cache.get("NDX"), None);

    cache.clear();
    assert_eq!(cache.get("SPX"), None);
}
