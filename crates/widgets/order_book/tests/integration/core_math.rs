use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    instrument::ListingKey,
    market::{OrderBookLevel, OrderBookSnapshot, OrderBookUpdate},
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};
use widget_order_book::{
    book::{BookSide, GroupedLevel, ListingPrecision, OrderBookEngine, TickDirection},
    config::{OrderBookDisplayMode, OrderBookTabConfig},
    depth::{
        AdaptiveDepthState, TARGET_DEFAULT_DEPTH, TARGET_MAX_DEPTH_OPTIONS, UI_MAX_DEPTH,
        build_depth_ladder,
    },
    grouping::{
        AdaptiveGroupingState, TARGET_MAX_OPTIONS, build_adaptive_ladder, effective_min_step,
        format_step_text, is_exact_multiple,
    },
};

fn dec(text: &str) -> Decimal {
    parse_decimal(text).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid timestamp")
}

fn make_level(price: &str, qty: &str) -> OrderBookLevel {
    OrderBookLevel {
        price: dec(price),
        quantity: dec(qty),
    }
}

#[test]
fn pure_book_engine_grouping_cap_mid_spread_tick_imbalance_and_deep_noise_skip() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");
    let precision = ListingPrecision {
        price_tick: dec("0.01"),
        quantity_tick: dec("0.001"),
    };

    let mut engine = OrderBookEngine::new();
    let empty = engine.group(precision, dec("0.01"), dec("0.01"), 25);
    assert!(empty.is_empty);
    assert_eq!(empty.mid_price, None);
    assert_eq!(empty.spread, None);
    assert_eq!(empty.tick_direction, TickDirection::Flat);
    assert!((empty.bid_ratio - 0.5).abs() < 1e-6);
    assert!((empty.ask_ratio - 0.5).abs() < 1e-6);
    assert!(empty.range_summary(BookSide::Bid, 0).is_none());

    let mut asks = Vec::with_capacity(5_050);
    let mut bids = Vec::with_capacity(5_050);
    for i in 1..=5_050u64 {
        let ask_p = format!("{:.2}", 100.0 + (i as f64) * 0.01);
        let bid_p = format!("{:.3}", 100.0 - (i as f64) * 0.005);
        asks.push(make_level(&ask_p, "1.000"));
        bids.push(make_level(&bid_p, "1.000"));
    }
    let big_snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 1,
        timestamp: ts(1_700_000_000_000),
        bids,
        asks,
    };
    engine.apply_snapshot(&big_snap);
    assert_eq!(engine.raw_ask_count(), 5_000);
    assert_eq!(engine.raw_bid_count(), 5_000);
    assert_eq!(engine.best_ask(), Some(dec("100.01")));
    assert_eq!(engine.best_bid(), Some(dec("99.995")));

    let g25 = engine.group(precision, dec("0.01"), dec("0.01"), 25);
    assert_eq!(g25.asks.len(), 25);
    assert_eq!(g25.bids.len(), 25);
    let (ask_cut, bid_cut) = g25.window_cutoffs(25);
    assert_eq!(ask_cut, Some(dec("100.25")));
    let deep_only = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 2,
        last_sequence: 2,
        previous_sequence: Some(1),
        timestamp: ts(1_700_000_000_200),
        asks: vec![make_level("120.00", "5.000")],
        bids: vec![make_level("80.00", "5.000")],
    };
    assert!(!engine.update_affects_window(&deep_only, ask_cut, bid_cut));
    let in_win = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 3,
        last_sequence: 3,
        previous_sequence: Some(2),
        timestamp: ts(1_700_000_000_300),
        asks: vec![make_level("100.10", "5.000")],
        bids: vec![],
    };
    assert!(engine.update_affects_window(&in_win, ask_cut, bid_cut));

    let grouped_snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 10,
        timestamp: ts(1_700_000_001_000),
        asks: vec![
            make_level("100.01", "2.000"),
            make_level("100.45", "3.000"),
            make_level("101.00", "5.000"),
            make_level("101.05", "1.000"),
        ],
        bids: vec![
            make_level("99.95", "4.000"),
            make_level("99.10", "6.000"),
            make_level("99.00", "2.000"),
            make_level("98.80", "3.000"),
        ],
    };
    engine.clear();
    engine.apply_snapshot(&grouped_snap);
    assert_eq!(engine.tick_direction(), TickDirection::Flat);

    let grouped = engine.group(precision, dec("1"), dec("0.01"), 25);
    assert_eq!(grouped.asks.len(), 2);
    assert_eq!(grouped.asks[0].price, dec("101"));
    assert_eq!(grouped.asks[0].amount, dec("10"));
    assert_eq!(grouped.asks[0].total, dec("10"));
    assert_eq!(grouped.asks[0].notional_cum, dec("1010"));
    assert_eq!(grouped.asks[1].price, dec("102"));
    assert_eq!(grouped.asks[1].amount, dec("1"));
    assert_eq!(grouped.asks[1].total, dec("11"));
    assert_eq!(grouped.asks[1].notional_cum, dec("1112"));

    let ask_summary = grouped
        .range_summary(BookSide::Ask, 1)
        .expect("ask summary");
    assert_eq!(ask_summary.levels, 2);
    assert_eq!(ask_summary.sum_amount, dec("11"));
    assert_eq!(ask_summary.sum_notional, dec("1112"));
    assert_eq!(ask_summary.avg_price, dec("1112") / dec("11"));

    assert_eq!(grouped.bids.len(), 2);
    assert_eq!(grouped.bids[0].price, dec("99"));
    assert_eq!(grouped.bids[0].amount, dec("12"));
    assert_eq!(grouped.bids[0].total, dec("12"));
    assert_eq!(grouped.bids[1].price, dec("98"));
    assert_eq!(grouped.bids[1].amount, dec("3"));
    assert_eq!(grouped.bids[1].total, dec("15"));

    let bid_summary = grouped
        .range_summary(BookSide::Bid, 99)
        .expect("clamped summary");
    assert_eq!(bid_summary.levels, 2);
    assert_eq!(bid_summary.sum_amount, dec("15"));
    assert_eq!(bid_summary.sum_notional, dec("1482"));
    assert_eq!(bid_summary.avg_price, dec("1482") / dec("15"));

    assert_eq!(grouped.mid_price, Some(dec("99.98")));
    assert_eq!(grouped.spread, Some(dec("0.06")));
    assert!((grouped.bid_ratio - (15.0 / 26.0)).abs() < 1e-4);
    assert!((grouped.ask_ratio - (11.0 / 26.0)).abs() < 1e-4);

    let up_update = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 11,
        last_sequence: 11,
        previous_sequence: Some(10),
        timestamp: ts(1_700_000_002_000),
        asks: vec![make_level("100.01", "0")],
        bids: vec![],
    };
    let (_, tick_up) = engine.apply_update(&up_update);
    assert_eq!(tick_up, Some(TickDirection::Up));
    assert_eq!(engine.tick_direction(), TickDirection::Up);

    let down_update = OrderBookUpdate {
        listing,
        is_snapshot: false,
        first_sequence: 12,
        last_sequence: 12,
        previous_sequence: Some(11),
        timestamp: ts(1_700_000_003_000),
        asks: vec![make_level("100.00", "2.000")],
        bids: vec![make_level("99.95", "0")],
    };
    let (_, tick_down) = engine.apply_update(&down_update);
    assert_eq!(tick_down, Some(TickDirection::Down));
    assert_eq!(engine.tick_direction(), TickDirection::Down);

    assert_eq!(
        OrderBookTabConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    let mut cfg = OrderBookTabConfig {
        price_step: Some(dec("0.015")),
        window_size: Some(999),
        display_mode: OrderBookDisplayMode::BidsOnly,
    };
    assert!(cfg.normalize(Some(dec("0.01"))));
    assert_eq!(cfg.price_step, None);
    assert_eq!(cfg.window_size, None);
    assert_eq!(cfg.display_mode, OrderBookDisplayMode::BidsOnly);
    cfg.window_size = Some(0);
    assert!(cfg.normalize(Some(dec("0.01"))));
    assert_eq!(cfg.window_size, None);
    cfg.window_size = Some(TARGET_DEFAULT_DEPTH);
    assert!(cfg.normalize(Some(dec("0.01"))));
    assert_eq!(cfg.window_size, None);
    cfg.window_size = Some(50);
    assert!(!cfg.normalize(Some(dec("0.01"))));
    assert_eq!(cfg.window_size, Some(50));
    cfg.price_step = Some(dec("0.01"));
    assert!(cfg.normalize(Some(dec("0.01"))));
    assert_eq!(cfg.price_step, None);
    cfg.price_step = Some(dec("5.00"));
    assert!(!cfg.normalize(Some(dec("0.01"))));
    assert_eq!(cfg.price_step, Some(dec("5")));
    assert_eq!(cfg.window_size, Some(50));
}

#[test]
fn flash_tracker_single_flash_cooldown_no_retrigger_and_slot_transfer() {
    use widget_order_book::flash::{
        DEPTH_BAR_REST_OPACITY, DEPTH_FLASH_COOLDOWN_S, DEPTH_FLASH_DURATION_S, DepthFlashTracker,
        SlotFlashAction,
    };

    let mk = |p: &str, a: &str| GroupedLevel {
        price: dec(p),
        amount: dec(a),
        total: dec(a),
        notional_cum: dec(p) * dec(a),
        depth_ratio: 0.5,
    };

    let mut tracker = DepthFlashTracker::new();
    let initial = vec![mk("100.01", "2.000"), mk("100.02", "3.000")];
    tracker.seed(&initial, &[]);
    assert_eq!(tracker.triggers_total(), 0);

    let mut actions = Vec::new();
    let prev = [Some(dec("100.01")), Some(dec("100.02"))];

    tracker.reconcile_side(
        BookSide::Ask,
        &initial,
        &initial,
        &prev,
        1.0,
        true,
        false,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![SlotFlashAction::EnsureRest, SlotFlashAction::EnsureRest]
    );
    assert_eq!(tracker.triggers_total(), 0);

    let changed_1 = vec![mk("100.01", "2.500"), mk("100.02", "3.000")];
    tracker.reconcile_side(
        BookSide::Ask,
        &changed_1,
        &changed_1,
        &prev,
        1.00,
        true,
        false,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![SlotFlashAction::TriggerFresh, SlotFlashAction::EnsureRest]
    );
    assert_eq!(tracker.triggers_for(BookSide::Ask), 1);

    for (t, qty) in [
        (1.00, "2.800"),
        (1.05, "2.100"),
        (1.12, "3.400"),
        (1.25, "1.900"),
    ] {
        let rapid = vec![mk("100.01", qty), mk("100.02", "3.000")];
        tracker.reconcile_side(
            BookSide::Ask,
            &rapid,
            &rapid,
            &prev,
            t,
            true,
            false,
            &mut actions,
        );
        assert_eq!(
            actions,
            vec![SlotFlashAction::KeepRunning, SlotFlashAction::EnsureRest]
        );
        assert_eq!(tracker.triggers_for(BookSide::Ask), 1);
    }

    let shifted = vec![mk("100.00", "1.000"), mk("100.01", "1.900")];
    tracker.reconcile_side(
        BookSide::Ask,
        &shifted,
        &shifted,
        &prev,
        1.20,
        true,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::TriggerFresh);
    match actions[1] {
        SlotFlashAction::TransferRemaining {
            from_opacity,
            remaining_s,
        } => {
            assert!(from_opacity > DEPTH_BAR_REST_OPACITY && from_opacity < 1.0);
            assert!((remaining_s - (DEPTH_FLASH_DURATION_S - 0.20)).abs() < 1e-6);
        }
        other => panic!("expected TransferRemaining, got {other:?}"),
    }
    assert_eq!(tracker.triggers_for(BookSide::Ask), 2);

    let removed = vec![mk("100.00", "1.000")];
    tracker.reconcile_side(
        BookSide::Ask,
        &removed,
        &removed,
        &[Some(dec("100.00"))],
        1.38,
        true,
        false,
        &mut actions,
    );
    let spoof_back = vec![mk("100.00", "1.000"), mk("100.01", "5.000")];
    tracker.reconcile_side(
        BookSide::Ask,
        &spoof_back,
        &spoof_back,
        &[Some(dec("100.00")), None],
        1.42,
        true,
        false,
        &mut actions,
    );
    assert_eq!(actions[1], SlotFlashAction::EnsureRest);
    assert_eq!(tracker.triggers_for(BookSide::Ask), 2);

    let after_cooldown = vec![mk("100.00", "1.000"), mk("100.01", "6.000")];
    tracker.reconcile_side(
        BookSide::Ask,
        &after_cooldown,
        &after_cooldown,
        &[Some(dec("100.00")), Some(dec("100.01"))],
        1.00 + DEPTH_FLASH_COOLDOWN_S + 0.02,
        true,
        false,
        &mut actions,
    );
    assert_eq!(actions[1], SlotFlashAction::TriggerFresh);
    assert_eq!(tracker.triggers_for(BookSide::Ask), 3);

    let reduced = vec![mk("100.00", "1.000"), mk("100.01", "9.000")];
    tracker.reconcile_side(
        BookSide::Ask,
        &reduced,
        &reduced,
        &[Some(dec("100.00")), Some(dec("100.01"))],
        3.0,
        true,
        true,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![SlotFlashAction::EnsureRest, SlotFlashAction::EnsureRest]
    );
    assert_eq!(tracker.triggers_for(BookSide::Ask), 3);
}

#[test]
fn adaptive_grouping_ladder_matrix_and_invariants() {
    struct LadderCase<'a> {
        name: &'a str,
        venue: VenueId,
        catalog_tick: &'a str,
        mid: &'a str,
        span: &'a str,
        expected_min: &'a str,
        expected_steps: &'a [&'a str],
    }

    let cases: &[LadderCase<'_>] = &[
        LadderCase {
            name: "binance_btc_spot_60k",
            venue: VenueId::Binance,
            catalog_tick: "0.01",
            mid: "60000",
            span: "1000",
            expected_min: "0.01",
            expected_steps: &["0.01", "0.1", "1", "5", "10", "50", "100"],
        },
        LadderCase {
            name: "binance_btc_spot_100k",
            venue: VenueId::Binance,
            catalog_tick: "0.01",
            mid: "100000",
            span: "2000",
            expected_min: "0.01",
            expected_steps: &["0.01", "0.1", "1", "10", "50", "100", "500"],
        },
        LadderCase {
            name: "binance_btc_perp_47k",
            venue: VenueId::Binance,
            catalog_tick: "0.1",
            mid: "47600",
            span: "200",
            expected_min: "0.1",
            expected_steps: &["0.1", "0.5", "1", "5", "10", "50"],
        },
        LadderCase {
            name: "binance_eth_spot",
            venue: VenueId::Binance,
            catalog_tick: "0.01",
            mid: "3000",
            span: "150",
            expected_min: "0.01",
            expected_steps: &["0.01", "0.05", "0.1", "0.5", "1", "5", "10"],
        },
        LadderCase {
            name: "binance_sol_spot",
            venue: VenueId::Binance,
            catalog_tick: "0.01",
            mid: "150",
            span: "15",
            expected_min: "0.01",
            expected_steps: &["0.01", "0.02", "0.05", "0.1", "0.2", "0.5", "1"],
        },
        LadderCase {
            name: "binance_pepe_spot",
            venue: VenueId::Binance,
            catalog_tick: "0.00000001",
            mid: "0.00001234",
            span: "0.000003",
            expected_min: "0.00000001",
            expected_steps: &["0.00000001", "0.00000002", "0.00000005"],
        },
        LadderCase {
            name: "binance_usdc_usdt",
            venue: VenueId::Binance,
            catalog_tick: "0.0001",
            mid: "1.0000",
            span: "0.0040",
            expected_min: "0.0001",
            expected_steps: &["0.0001", "0.0002", "0.0005", "0.001"],
        },
        LadderCase {
            name: "hyperliquid_btc_60k",
            venue: VenueId::Hyperliquid,
            catalog_tick: "0.1",
            mid: "60000",
            span: "19",
            expected_min: "1",
            expected_steps: &["1", "2", "5"],
        },
        LadderCase {
            name: "hyperliquid_btc_123456_integer_exception",
            venue: VenueId::Hyperliquid,
            catalog_tick: "0.1",
            mid: "123456",
            span: "25",
            expected_min: "1",
            expected_steps: &["1", "2", "5"],
        },
        LadderCase {
            name: "hyperliquid_sol_150",
            venue: VenueId::Hyperliquid,
            catalog_tick: "0.0001",
            mid: "150",
            span: "0.19",
            expected_min: "0.01",
            expected_steps: &["0.01", "0.02", "0.05"],
        },
        LadderCase {
            name: "hyperliquid_hype_25",
            venue: VenueId::Hyperliquid,
            catalog_tick: "0.0001",
            mid: "25",
            span: "0.05",
            expected_min: "0.001",
            expected_steps: &["0.001", "0.002", "0.005", "0.01"],
        },
        LadderCase {
            name: "hyperliquid_low_price_pepe",
            venue: VenueId::Hyperliquid,
            catalog_tick: "0.00001",
            mid: "0.01234",
            span: "0.0005",
            expected_min: "0.00001",
            expected_steps: &["0.00001", "0.00002", "0.00005"],
        },
        LadderCase {
            name: "longbridge_aapl_shallow",
            venue: VenueId::Longbridge,
            catalog_tick: "0.01",
            mid: "200.00",
            span: "0.16",
            expected_min: "0.01",
            expected_steps: &["0.01", "0.02", "0.05"],
        },
        LadderCase {
            name: "non_power_of_10_tick_0_05",
            venue: VenueId::Okx,
            catalog_tick: "0.05",
            mid: "3000",
            span: "60",
            expected_min: "0.05",
            expected_steps: &["0.05", "0.1", "0.5", "1", "5", "10"],
        },
        LadderCase {
            name: "non_power_of_10_tick_0_25",
            venue: VenueId::Okx,
            catalog_tick: "0.25",
            mid: "500",
            span: "15",
            expected_min: "0.25",
            expected_steps: &["0.25", "0.5", "1", "2"],
        },
        LadderCase {
            name: "non_power_of_10_tick_0_02",
            venue: VenueId::Okx,
            catalog_tick: "0.02",
            mid: "150",
            span: "6",
            expected_min: "0.02",
            expected_steps: &["0.02", "0.1", "0.2", "0.5", "1"],
        },
        LadderCase {
            name: "exotic_prime_factor_tick_0_03",
            venue: VenueId::Okx,
            catalog_tick: "0.03",
            mid: "200",
            span: "3",
            expected_min: "0.03",
            expected_steps: &["0.03", "0.06", "0.15", "0.3", "0.6"],
        },
    ];

    for case in cases {
        let name = case.name;
        let catalog_tick = dec(case.catalog_tick);
        let mid = dec(case.mid);
        let span = dec(case.span);
        let eff_min = effective_min_step(case.venue, catalog_tick, Some(mid));
        assert_eq!(
            eff_min,
            dec(case.expected_min),
            "{name}: unexpected effective_min_step"
        );
        let ladder = build_adaptive_ladder(eff_min, Some(mid), span);
        let actual_strs: Vec<String> = ladder
            .as_slice()
            .iter()
            .map(|&s| format_step_text(s).to_string())
            .collect();
        let expected_vec: Vec<String> = case
            .expected_steps
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(actual_strs, expected_vec, "{name}: ladder mismatch");

        assert!(!ladder.is_empty(), "{name}: empty ladder");
        assert!(
            ladder.len() <= TARGET_MAX_OPTIONS,
            "{name}: exceeded TARGET_MAX_OPTIONS ({})",
            ladder.len()
        );
        assert_eq!(ladder.first(), Some(eff_min), "{name}: first != eff_min");
        let max_price = mid * dec("0.008");
        let max_span = span / dec("3");
        for pair in ladder.as_slice().windows(2) {
            assert!(pair[0] < pair[1], "{name}: not strictly increasing");
        }
        for &step in ladder.as_slice() {
            assert!(
                is_exact_multiple(step, eff_min),
                "{name}: {step} not multiple of eff_min {eff_min}"
            );
            assert!(
                is_exact_multiple(step, catalog_tick),
                "{name}: {step} not multiple of catalog_tick {catalog_tick}"
            );
            if step > eff_min {
                assert!(
                    step <= max_price && step <= max_span,
                    "{name}: step {step} exceeded upper bound"
                );
            }
            let text = format_step_text(step);
            assert!(
                !text.contains('e') && !text.contains('E'),
                "{name}: scientific notation in {text}"
            );
        }
    }

    assert_eq!(
        build_adaptive_ladder(dec("0.01"), None, dec("100")).as_slice(),
        &[dec("0.01")]
    );
    assert_eq!(
        build_adaptive_ladder(dec("0.01"), Some(dec("100")), Decimal::ZERO).as_slice(),
        &[dec("0.01")]
    );
    assert_eq!(
        build_adaptive_ladder(dec("0.01"), Some(dec("0.50")), dec("0.20")).as_slice(),
        &[dec("0.01")]
    );
    let extreme = build_adaptive_ladder(dec("0.000000000001"), Some(dec("1000000")), dec("100000"));
    assert!(extreme.len() >= 2 && extreme.len() <= TARGET_MAX_OPTIONS);
    assert_eq!(extreme.first(), Some(dec("0.000000000001")));

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "AAPL");
    let mut engine = OrderBookEngine::new();
    let mut asks = Vec::new();
    let mut bids = Vec::new();
    for i in 1..=9u64 {
        asks.push(make_level(&format!("200.{i:02}"), "10"));
        bids.push(make_level(&format!("199.{:02}", 100 - i), "10"));
    }
    asks.push(make_level("350.00", "1"));
    bids.push(make_level("50.00", "1"));
    engine.apply_snapshot(&OrderBookSnapshot {
        listing,
        sequence: 1,
        timestamp: ts(1_700_000_000_000),
        bids,
        asks,
    });
    assert_eq!(engine.raw_book_span(), dec("0.08"));
}

#[test]
fn adaptive_grouping_hysteresis_pinning_and_hl_boundary() {
    let mut state = AdaptiveGroupingState::new(VenueId::Binance, dec("0.01"));
    let mut cfg = Some(dec("50"));
    state.reset(VenueId::Binance, dec("0.01"), cfg);
    assert_eq!(
        state.displayed_ladder().as_slice(),
        &[dec("0.01"), dec("50")]
    );

    let init = state.on_initial_sync(Some(dec("60000")), dec("1000"), &mut cfg);
    assert!(!init.config_changed);
    assert!(init.ladder_changed);
    assert_eq!(cfg, Some(dec("50")));
    assert_eq!(
        state.displayed_ladder().as_slice(),
        &[
            dec("0.01"),
            dec("0.1"),
            dec("1"),
            dec("5"),
            dec("10"),
            dec("50"),
            dec("100"),
        ]
    );

    let jitter = state.on_live_book(Some(dec("63000")), dec("750"), &mut cfg);
    assert!(!jitter.ladder_changed);
    assert!(!jitter.config_changed);
    assert!(!jitter.effective_min_changed);

    let transient_zero = state.on_live_book(Some(dec("61000")), Decimal::ZERO, &mut cfg);
    assert!(!transient_zero.ladder_changed);
    assert!(!transient_zero.config_changed);
    assert_eq!(cfg, Some(dec("50")));

    let thinned = state.on_live_book(Some(dec("60000")), dec("20"), &mut cfg);
    assert!(thinned.ladder_changed);
    assert!(!thinned.config_changed);
    assert_eq!(cfg, Some(dec("50")));
    assert_eq!(state.active_step(cfg), dec("50"));
    assert!(
        state.displayed_ladder().contains(dec("50")),
        "selected coarse step 50 must remain pinned when liquidity thins"
    );
    assert!(
        !state.base_ladder().contains(dec("50")),
        "base ladder must reflect thinned span"
    );
    assert_eq!(state.displayed_ladder().last(), Some(dec("50")));

    assert!(state.select_step(dec("5"), &mut cfg));
    assert_eq!(cfg, Some(dec("5")));
    assert!(
        !state.displayed_ladder().contains(dec("50")),
        "temporary pin must clear once user chooses an in-range step"
    );

    let mut zero_init_state = AdaptiveGroupingState::new(VenueId::Binance, dec("0.01"));
    let mut zero_cfg = None;
    let first = zero_init_state.on_initial_sync(Some(dec("3000")), Decimal::ZERO, &mut zero_cfg);
    assert!(!first.config_changed);
    assert_eq!(
        zero_init_state.displayed_ladder().as_slice(),
        &[dec("0.01")]
    );
    let populated = zero_init_state.on_live_book(Some(dec("3000")), dec("150"), &mut zero_cfg);
    assert!(populated.ladder_changed);
    assert!(zero_init_state.displayed_ladder().len() > 1);

    let mut stale_state = AdaptiveGroupingState::new(VenueId::Binance, dec("0.0001"));
    let mut stale_cfg = Some(dec("50"));
    stale_state.reset(VenueId::Binance, dec("0.0001"), stale_cfg);
    let settled = stale_state.on_initial_sync(Some(dec("1.0000")), dec("0.0040"), &mut stale_cfg);
    assert!(settled.config_changed);
    assert_eq!(stale_cfg, None);

    let mut hl_default = AdaptiveGroupingState::new(VenueId::Hyperliquid, dec("0.1"));
    let mut hl_default_cfg = None;
    hl_default.on_initial_sync(Some(dec("9500")), dec("20"), &mut hl_default_cfg);
    assert_eq!(hl_default.effective_min(), dec("0.1"));
    let hl_up = hl_default.on_live_book(Some(dec("10500")), dec("20"), &mut hl_default_cfg);
    assert!(hl_up.effective_min_changed);
    assert_eq!(hl_default.effective_min(), dec("1"));
    assert_eq!(hl_default_cfg, None);

    let mut hl_valid = AdaptiveGroupingState::new(VenueId::Hyperliquid, dec("0.1"));
    let mut hl_valid_cfg = Some(dec("5"));
    hl_valid.on_initial_sync(Some(dec("9500")), dec("20"), &mut hl_valid_cfg);
    assert_eq!(hl_valid_cfg, Some(dec("5")));
    let hl_valid_up = hl_valid.on_live_book(Some(dec("10500")), dec("20"), &mut hl_valid_cfg);
    assert!(hl_valid_up.effective_min_changed);
    assert!(!hl_valid_up.config_changed);
    assert_eq!(hl_valid_cfg, Some(dec("5")));

    let mut hl_invalid = AdaptiveGroupingState::new(VenueId::Hyperliquid, dec("0.1"));
    let mut hl_invalid_cfg = Some(dec("0.5"));
    hl_invalid.on_initial_sync(Some(dec("9500")), dec("20"), &mut hl_invalid_cfg);
    assert_eq!(hl_invalid_cfg, Some(dec("0.5")));
    let hl_invalid_up = hl_invalid.on_live_book(Some(dec("10500")), dec("20"), &mut hl_invalid_cfg);
    assert!(hl_invalid_up.effective_min_changed);
    assert!(hl_invalid_up.config_changed);
    assert_eq!(hl_invalid_cfg, None);
    assert_eq!(hl_invalid.active_step(hl_invalid_cfg), dec("1"));
}

#[test]
fn adaptive_depth_ladder_matrix_and_universal_invariants() {
    struct DepthCase<'a> {
        name: &'a str,
        route_depth: u16,
        raw_depth: Option<usize>,
        expected: &'a [usize],
        expected_default: usize,
    }

    let cases = [
        DepthCase {
            name: "longbridge_us_full",
            route_depth: 10,
            raw_depth: Some(10),
            expected: &[5, 10],
            expected_default: 10,
        },
        DepthCase {
            name: "longbridge_us_premarket_thin",
            route_depth: 10,
            raw_depth: Some(4),
            expected: &[5],
            expected_default: 5,
        },
        DepthCase {
            name: "hyperliquid_full",
            route_depth: 20,
            raw_depth: Some(20),
            expected: &[5, 10, 15, 20],
            expected_default: 20,
        },
        DepthCase {
            name: "hyperliquid_thin",
            route_depth: 20,
            raw_depth: Some(12),
            expected: &[5, 10, 15],
            expected_default: 15,
        },
        DepthCase {
            name: "okx_deep",
            route_depth: 400,
            raw_depth: Some(400),
            expected: &[5, 10, 25, 50, 100, 150],
            expected_default: 25,
        },
        DepthCase {
            name: "binance_perp_deep",
            route_depth: 1_000,
            raw_depth: Some(1_000),
            expected: &[5, 10, 25, 50, 100, 150],
            expected_default: 25,
        },
        DepthCase {
            name: "binance_spot_deep",
            route_depth: 5_000,
            raw_depth: Some(5_000),
            expected: &[5, 10, 25, 50, 100, 150],
            expected_default: 25,
        },
        DepthCase {
            name: "binance_medium_80",
            route_depth: 5_000,
            raw_depth: Some(80),
            expected: &[5, 10, 25, 50, 100],
            expected_default: 25,
        },
        DepthCase {
            name: "binance_shallow_42",
            route_depth: 5_000,
            raw_depth: Some(42),
            expected: &[5, 10, 15, 20, 25, 50],
            expected_default: 25,
        },
        DepthCase {
            name: "binance_thin_18",
            route_depth: 5_000,
            raw_depth: Some(18),
            expected: &[5, 10, 15, 20],
            expected_default: 20,
        },
        DepthCase {
            name: "binance_ultra_thin_3",
            route_depth: 5_000,
            raw_depth: Some(3),
            expected: &[5],
            expected_default: 5,
        },
        DepthCase {
            name: "non_standard_route_12",
            route_depth: 12,
            raw_depth: Some(12),
            expected: &[5, 10, 12],
            expected_default: 12,
        },
        DepthCase {
            name: "non_standard_route_30",
            route_depth: 30,
            raw_depth: Some(30),
            expected: &[5, 10, 15, 20, 25, 30],
            expected_default: 25,
        },
        DepthCase {
            name: "ultra_shallow_route_3",
            route_depth: 3,
            raw_depth: Some(1),
            expected: &[3],
            expected_default: 3,
        },
        DepthCase {
            name: "defensive_zero_route",
            route_depth: 0,
            raw_depth: None,
            expected: &[1],
            expected_default: 1,
        },
    ];

    for case in &cases {
        let ladder = build_depth_ladder(case.route_depth, case.raw_depth);
        let actual: Vec<usize> = ladder.iter().collect();
        assert_eq!(actual, case.expected, "ladder mismatch for {}", case.name);
        assert_eq!(
            ladder.default_option(),
            case.expected_default,
            "default mismatch for {}",
            case.name
        );
    }

    let raw_samples = [
        None,
        Some(0),
        Some(1),
        Some(3),
        Some(5),
        Some(10),
        Some(12),
        Some(18),
        Some(20),
        Some(25),
        Some(42),
        Some(50),
        Some(80),
        Some(100),
        Some(150),
        Some(500),
    ];
    for route_depth in (1u16..=200).chain([400, 1_000, 5_000]) {
        let route_cap = usize::from(route_depth).clamp(1, UI_MAX_DEPTH);
        for raw_depth in raw_samples {
            let ladder = build_depth_ladder(route_depth, raw_depth);
            assert!(
                !ladder.is_empty() && ladder.len() <= TARGET_MAX_DEPTH_OPTIONS,
                "len {} out of bounds for route={route_depth} raw={raw_depth:?}",
                ladder.len()
            );
            let items: Vec<usize> = ladder.iter().collect();
            for pair in items.windows(2) {
                assert!(
                    pair[0] < pair[1],
                    "ladder not strictly ascending: {items:?}"
                );
            }
            let max_opt = ladder.last().expect("non-empty");
            assert!(
                max_opt <= route_cap,
                "max option {max_opt} exceeded route_cap {route_cap}"
            );
            if let Some(raw) = raw_depth.filter(|&r| r > 0) {
                let needed = raw.min(route_cap);
                assert!(
                    max_opt >= needed,
                    "max option {max_opt} truncated real depth {needed} (route={route_depth} raw={raw})"
                );
            }
            let def = ladder.default_option();
            assert!(ladder.contains(def));
            assert_eq!(ladder.resolve_preference(None), def);
            assert_eq!(ladder.resolve_preference(Some(TARGET_DEFAULT_DEPTH)), def);
            for pref in [1, 5, 10, 15, 20, 25, 30, 50, 100, 150] {
                let resolved = ladder.resolve_preference(Some(pref));
                assert!(
                    ladder.contains(resolved),
                    "resolved {resolved} not in {items:?}"
                );
            }
        }
    }
}

#[test]
fn adaptive_depth_hysteresis_saturation_and_pinning_state_machine() {
    let mut deep = AdaptiveDepthState::new(5_000);
    assert_eq!(
        deep.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 25, 50, 100, 150]
    );
    let init_deep = deep.on_initial_sync(5_000, None);
    assert!(!init_deep.ladder_changed);
    assert!(!init_deep.active_window_changed);
    for raw in [5_000, 1_000, 400, 150, 2_500] {
        let out = deep.on_live_book(raw, None);
        assert!(!out.ladder_changed);
        assert!(!out.active_window_changed);
    }

    let mut thin = AdaptiveDepthState::new(5_000);
    let mut cfg: Option<usize> = None;
    let init_thin = thin.on_initial_sync(18, cfg);
    assert!(init_thin.ladder_changed);
    assert!(init_thin.active_window_changed);
    assert_eq!(
        thin.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15, 20]
    );
    assert_eq!(thin.active_window(cfg), 20);
    for raw in 9..=26 {
        let out = thin.on_live_book(raw, cfg);
        assert!(
            !out.ladder_changed && !out.active_window_changed,
            "raw={raw} must stay inside hysteresis band for anchor=18"
        );
    }
    let expand = thin.on_live_book(27, cfg);
    assert!(expand.ladder_changed);
    assert!(expand.active_window_changed);
    assert_eq!(
        thin.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15, 20, 25, 50]
    );
    assert_eq!(thin.active_window(cfg), 25);

    let mut hl = AdaptiveDepthState::new(20);
    hl.on_initial_sync(14, None);
    assert_eq!(
        hl.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15]
    );
    assert_eq!(hl.active_window(None), 15);
    let hl_sat = hl.on_live_book(20, None);
    assert!(hl_sat.ladder_changed);
    assert!(hl_sat.active_window_changed);
    assert_eq!(
        hl.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15, 20]
    );
    assert_eq!(hl.active_window(None), 20);
    let hl_dip = hl.on_live_book(14, None);
    assert!(!hl_dip.ladder_changed);
    assert!(!hl_dip.active_window_changed);

    let mut lb = AdaptiveDepthState::new(10);
    lb.on_initial_sync(4, None);
    assert_eq!(lb.displayed_ladder().iter().collect::<Vec<_>>(), vec![5]);
    assert_eq!(lb.active_window(None), 5);
    let lb_open = lb.on_live_book(10, None);
    assert!(lb_open.ladder_changed);
    assert!(lb_open.active_window_changed);
    assert_eq!(
        lb.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10]
    );
    assert_eq!(lb.active_window(None), 10);

    let mut pin_state = AdaptiveDepthState::new(5_000);
    pin_state.on_initial_sync(100, cfg);
    assert!(pin_state.select_window(50, &mut cfg));
    assert_eq!(cfg, Some(50));
    let thin1 = pin_state.on_live_book(18, cfg);
    assert!(thin1.ladder_changed);
    assert!(!thin1.active_window_changed);
    assert_eq!(pin_state.pinned_window(), Some(50));
    assert_eq!(
        pin_state.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15, 20, 50]
    );
    assert_eq!(pin_state.active_window(cfg), 50);

    let thin2 = pin_state.on_live_book(4, cfg);
    assert!(thin2.ladder_changed);
    assert!(!thin2.active_window_changed);
    assert_eq!(pin_state.pinned_window(), Some(50));
    assert_eq!(
        pin_state.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 50]
    );
    assert_eq!(pin_state.active_window(cfg), 50);

    let recover = pin_state.on_live_book(80, cfg);
    assert!(recover.ladder_changed);
    assert!(!recover.active_window_changed);
    assert_eq!(pin_state.pinned_window(), None);
    assert_eq!(
        pin_state.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 25, 50, 100]
    );

    let thin3 = pin_state.on_live_book(14, cfg);
    assert!(thin3.ladder_changed);
    assert_eq!(
        pin_state.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15, 50]
    );
    assert!(pin_state.select_window(10, &mut cfg));
    assert_eq!(cfg, Some(10));
    assert_eq!(pin_state.pinned_window(), None);
    assert_eq!(
        pin_state.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15]
    );
    assert!(pin_state.select_window(15, &mut cfg));
    assert_eq!(cfg, None);

    let mut tier_pin = AdaptiveDepthState::new(5_000);
    let mut tier_cfg = None;
    tier_pin.on_initial_sync(42, tier_cfg);
    assert!(tier_pin.select_window(15, &mut tier_cfg));
    assert_eq!(tier_cfg, Some(15));
    let deepen = tier_pin.on_live_book(150, tier_cfg);
    assert!(deepen.ladder_changed);
    assert!(!deepen.active_window_changed);
    assert_eq!(tier_pin.pinned_window(), Some(15));
    assert_eq!(
        tier_pin.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 15, 25, 50, 100, 150]
    );
    assert!(tier_pin.select_window(25, &mut tier_cfg));
    assert_eq!(tier_cfg, None);
    assert_eq!(tier_pin.pinned_window(), None);
    assert_eq!(
        tier_pin.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5, 10, 25, 50, 100, 150]
    );

    let mut no_phantom = AdaptiveDepthState::new(5_000);
    let pref = Some(50);
    no_phantom.on_initial_sync(18, pref);
    assert_eq!(no_phantom.active_window(pref), 20);
    assert_eq!(no_phantom.pinned_window(), None);
    no_phantom.on_live_book(4, pref);
    assert_eq!(no_phantom.pinned_window(), None);
    assert_eq!(
        no_phantom.displayed_ladder().iter().collect::<Vec<_>>(),
        vec![5]
    );
    assert_eq!(no_phantom.active_window(pref), 5);
    no_phantom.on_live_book(80, pref);
    assert_eq!(no_phantom.pinned_window(), None);
    assert_eq!(no_phantom.active_window(pref), 50);
}

proptest! {
    #[test]
    fn prop_depth_ladder_bounds_and_preference_resolution(
        route_depth in any::<u16>(),
        raw_depth in prop::option::of(0usize..10_000),
        pref in prop::option::of(0usize..500),
    ) {
        let ladder = build_depth_ladder(route_depth, raw_depth);
        prop_assert!(!ladder.is_empty() && ladder.len() <= TARGET_MAX_DEPTH_OPTIONS);
        let items: Vec<usize> = ladder.iter().collect();
        for pair in items.windows(2) {
            prop_assert!(pair[0] < pair[1]);
        }
        let route_cap = usize::from(route_depth).clamp(1, UI_MAX_DEPTH);
        let last = ladder.last().expect("non-empty");
        prop_assert!(last <= route_cap);
        let def = ladder.default_option();
        prop_assert!(ladder.contains(def));
        let resolved = ladder.resolve_preference(pref);
        prop_assert!(ladder.contains(resolved));
    }

    #[test]
    fn prop_adaptive_step_ladder_monotonic_and_exact_multiples(
        venue_idx in 0usize..5,
        tick_exp in 0u32..6,
        tick_mantissa in prop::sample::select(vec![1i64, 2, 5]),
        mid_mult in 10i64..100_000,
        span_mult in 0i64..5_000,
    ) {
        let venue = match venue_idx {
            0 => VenueId::Binance,
            1 => VenueId::Okx,
            2 => VenueId::Hyperliquid,
            3 => VenueId::Longbridge,
            _ => VenueId::Polymarket,
        };
        let tick = Decimal::new(tick_mantissa, tick_exp);
        let mid = tick * Decimal::from(mid_mult);
        let span = tick * Decimal::from(span_mult);
        let eff_min = effective_min_step(venue, tick, Some(mid));
        prop_assert!(is_exact_multiple(eff_min, tick));
        let ladder = build_adaptive_ladder(eff_min, Some(mid), span);
        prop_assert!(!ladder.is_empty() && ladder.len() <= TARGET_MAX_OPTIONS);
        prop_assert_eq!(ladder.first(), Some(eff_min));
        for pair in ladder.as_slice().windows(2) {
            prop_assert!(pair[0] < pair[1]);
        }
        for &step in ladder.as_slice() {
            prop_assert!(is_exact_multiple(step, eff_min));
            prop_assert!(is_exact_multiple(step, tick));
            let label = format_step_text(step);
            prop_assert!(!label.is_empty() && !label.contains('e') && !label.contains('E'));
        }
    }

    #[test]
    fn prop_engine_grouping_monotonic_totals_and_ratios(
        ask_offsets in prop::collection::vec(1i64..500, 1..40),
        bid_offsets in prop::collection::vec(1i64..500, 1..40),
        step_mult in prop::sample::select(vec![1i64, 5, 10, 50]),
        window in 1usize..50,
    ) {
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let listing = ListingKey::new(route, "BTC/USDT");
        let precision = ListingPrecision {
            price_tick: dec("0.01"),
            quantity_tick: dec("0.001"),
        };
        let asks: Vec<OrderBookLevel> = ask_offsets
            .iter()
            .enumerate()
            .map(|(i, &off)| OrderBookLevel {
                price: Decimal::new(50_000 + off, 2),
                quantity: Decimal::new(100 + (i as i64 % 20) * 50, 3),
            })
            .collect();
        let bids: Vec<OrderBookLevel> = bid_offsets
            .iter()
            .enumerate()
            .map(|(i, &off)| OrderBookLevel {
                price: Decimal::new(50_000 - off, 2),
                quantity: Decimal::new(100 + (i as i64 % 20) * 50, 3),
            })
            .collect();
        let mut engine = OrderBookEngine::new();
        engine.apply_snapshot(&OrderBookSnapshot {
            listing,
            sequence: 1,
            timestamp: ts(1_700_000_000_000),
            bids,
            asks,
        });
        let step = Decimal::new(step_mult, 2);
        let grouped = engine.group(precision, step, precision.price_tick, window);
        prop_assert!(grouped.asks.len() <= window);
        prop_assert!(grouped.bids.len() <= window);
        for pair in grouped.asks.windows(2) {
            prop_assert!(pair[0].price < pair[1].price);
            prop_assert!(pair[0].total <= pair[1].total);
            prop_assert!(pair[0].notional_cum <= pair[1].notional_cum);
        }
        for pair in grouped.bids.windows(2) {
            prop_assert!(pair[0].price > pair[1].price);
            prop_assert!(pair[0].total <= pair[1].total);
            prop_assert!(pair[0].notional_cum <= pair[1].notional_cum);
        }
        for lvl in grouped.asks.iter().chain(grouped.bids.iter()) {
            prop_assert!(lvl.amount > Decimal::ZERO);
            prop_assert!((0.0..=1.0).contains(&lvl.depth_ratio));
        }
        prop_assert!((grouped.bid_ratio + grouped.ask_ratio - 1.0).abs() < 1e-4);
    }
}
