use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    instrument::ListingKey,
    market::{OrderBookLevel, OrderBookSnapshot, OrderBookUpdate},
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use widget_order_book::{
    book::{BookSide, GroupedBookSnapshot, ListingPrecision, OrderBookEngine},
    depth::{AdaptiveDepthState, build_depth_ladder},
    flash::DepthFlashTracker,
    grouping::{AdaptiveGroupingState, build_adaptive_ladder, effective_min_step},
};

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn seed_5k_engine() -> (ListingKey, ListingPrecision, OrderBookEngine) {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");
    let precision = ListingPrecision {
        price_tick: dec("0.01"),
        quantity_tick: dec("0.001"),
    };
    let mut asks = Vec::with_capacity(5_000);
    let mut bids = Vec::with_capacity(5_000);
    for i in 1..=5_000u64 {
        let ask_p = Decimal::new(5_000_000 + i as i64, 2);
        let bid_p = Decimal::new(5_000_000 - i as i64, 2);
        let qty = Decimal::new(100 + (i % 900) as i64, 3);
        asks.push(OrderBookLevel {
            price: ask_p,
            quantity: qty,
        });
        bids.push(OrderBookLevel {
            price: bid_p,
            quantity: qty,
        });
    }
    let snap = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 1,
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
        bids,
        asks,
    };
    let mut engine = OrderBookEngine::new();
    engine.apply_snapshot(&snap);
    (listing, precision, engine)
}

fn bench_order_book(c: &mut Criterion) {
    let (listing, precision, mut engine) = seed_5k_engine();
    let mut grouped = GroupedBookSnapshot::default();
    let step_1x = dec("0.01");
    let step_100x = dec("1");
    engine.group_into(precision, step_1x, precision.price_tick, 25, &mut grouped);

    c.bench_function("order_book_5k_group_1x_25", |b| {
        b.iter(|| {
            engine.group_into(
                black_box(precision),
                black_box(step_1x),
                black_box(precision.price_tick),
                25,
                &mut grouped,
            );
            black_box(grouped.asks.len())
        });
    });

    c.bench_function("order_book_5k_group_100x_100", |b| {
        b.iter(|| {
            engine.group_into(
                black_box(precision),
                black_box(step_100x),
                black_box(precision.price_tick),
                100,
                &mut grouped,
            );
            black_box(grouped.asks.len())
        });
    });

    c.bench_function("order_book_5k_group_1x_150", |b| {
        b.iter(|| {
            engine.group_into(
                black_box(precision),
                black_box(step_1x),
                black_box(precision.price_tick),
                150,
                &mut grouped,
            );
            black_box(grouped.asks.len())
        });
    });

    let depth_cases: [(u16, Option<usize>, Option<usize>); 12] = [
        (10, Some(10), None),
        (10, Some(4), Some(50)),
        (20, Some(20), Some(50)),
        (20, Some(12), None),
        (400, Some(400), Some(100)),
        (1_000, Some(1_000), None),
        (5_000, Some(5_000), Some(150)),
        (5_000, Some(80), Some(50)),
        (5_000, Some(42), Some(20)),
        (5_000, Some(18), Some(50)),
        (5_000, Some(3), None),
        (12, Some(12), Some(25)),
    ];
    c.bench_function("order_book_adaptive_depth_ladder_matrix", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for &(route_depth, raw_depth, pref) in &depth_cases {
                let ladder = build_depth_ladder(black_box(route_depth), black_box(raw_depth));
                acc = acc
                    .wrapping_add(ladder.len())
                    .wrapping_add(ladder.default_option())
                    .wrapping_add(ladder.resolve_preference(black_box(pref)));
            }
            black_box(acc)
        });
    });

    let mut depth_state = AdaptiveDepthState::new(5_000);
    depth_state.on_initial_sync(engine.raw_depth(), None);
    c.bench_function("order_book_5k_live_depth_hysteresis_check", |b| {
        b.iter(|| {
            let raw = engine.raw_depth();
            let out = depth_state.on_live_book(black_box(raw), None);
            black_box(out.ladder_changed)
        });
    });

    let ladder_cases = [
        (VenueId::Binance, dec("0.01"), dec("60000"), dec("1000")),
        (VenueId::Binance, dec("0.1"), dec("47600"), dec("200")),
        (VenueId::Binance, dec("0.01"), dec("3000"), dec("150")),
        (VenueId::Binance, dec("0.01"), dec("150"), dec("15")),
        (
            VenueId::Binance,
            dec("0.00000001"),
            dec("0.00001234"),
            dec("0.000003"),
        ),
        (VenueId::Binance, dec("0.0001"), dec("1.0000"), dec("0.004")),
        (VenueId::Hyperliquid, dec("0.1"), dec("60000"), dec("19")),
        (VenueId::Hyperliquid, dec("0.0001"), dec("150"), dec("0.19")),
    ];
    c.bench_function("order_book_adaptive_ladder_matrix", |b| {
        b.iter(|| {
            let mut total_len = 0usize;
            for &(venue, tick, mid, span) in &ladder_cases {
                let eff =
                    effective_min_step(black_box(venue), black_box(tick), Some(black_box(mid)));
                let ladder = build_adaptive_ladder(eff, Some(mid), black_box(span));
                total_len += ladder.len();
            }
            black_box(total_len)
        });
    });

    let mut grouping_state = AdaptiveGroupingState::new(VenueId::Binance, precision.price_tick);
    let mut cfg_step = None;
    grouping_state.on_initial_sync(engine.mid_price(), engine.raw_book_span(), &mut cfg_step);
    c.bench_function("order_book_5k_raw_span_and_hysteresis_check", |b| {
        b.iter(|| {
            let mid = engine.mid_price();
            let span = engine.raw_book_span();
            let out = grouping_state.on_live_book(black_box(mid), black_box(span), &mut cfg_step);
            black_box(out.ladder_changed)
        });
    });

    let (ask_cutoff, bid_cutoff) = grouped.window_cutoffs(25);
    let deep_noise = OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: 2,
        last_sequence: 2,
        previous_sequence: Some(1),
        timestamp: UnixMillis::new(1_700_000_001_000).expect("ts"),
        asks: vec![OrderBookLevel {
            price: Decimal::new(5_004_000, 2),
            quantity: dec("3.500"),
        }],
        bids: vec![OrderBookLevel {
            price: Decimal::new(4_996_000, 2),
            quantity: dec("4.250"),
        }],
    };
    c.bench_function("order_book_deep_noise_filter", |b| {
        b.iter(|| {
            black_box(engine.update_affects_window(
                black_box(&deep_noise),
                black_box(ask_cutoff),
                black_box(bid_cutoff),
            ))
        });
    });

    let mut flash = DepthFlashTracker::new();
    flash.seed(&grouped.asks, &grouped.bids);
    let mut actions = Vec::with_capacity(25);
    let prev_prices: Vec<Option<Decimal>> = grouped.asks.iter().map(|l| Some(l.price)).collect();
    let mut seq = 2u64;
    let mut now_s = 1.0f64;
    c.bench_function("order_book_delta_group_and_flash_gate", |b| {
        b.iter(|| {
            seq += 1;
            now_s += 0.016;
            let upd = OrderBookUpdate {
                listing: listing.clone(),
                is_snapshot: false,
                first_sequence: seq,
                last_sequence: seq,
                previous_sequence: Some(seq - 1),
                timestamp: UnixMillis::new(1_700_000_001_000 + seq as i64).expect("ts"),
                asks: vec![OrderBookLevel {
                    price: Decimal::new(5_000_001, 2),
                    quantity: Decimal::new(100 + (seq % 50) as i64, 3),
                }],
                bids: vec![OrderBookLevel {
                    price: Decimal::new(4_999_999, 2),
                    quantity: Decimal::new(200 + (seq % 50) as i64, 3),
                }],
            };
            engine.apply_update(&upd);
            engine.group_into(precision, step_1x, precision.price_tick, 25, &mut grouped);
            flash.reconcile_side(
                BookSide::Ask,
                &grouped.asks,
                &grouped.asks,
                &prev_prices,
                now_s,
                true,
                false,
                &mut actions,
            );
            black_box(actions.len())
        });
    });
}

criterion_group!(benches, bench_order_book);
criterion_main!(benches);
