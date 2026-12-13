use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use data_core::{Decimal, UnixMillis, parse_decimal};
use market_model::{
    BINANCE_SPOT, ListingKey, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, VenueId,
    VenueRoute,
};
use order_book::{
    book::{BookSide, GroupedBookSnapshot, ListingPrecision, OrderBookEngine},
    flash::DepthFlashTracker,
};

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn seed_5k_engine() -> (ListingKey, ListingPrecision, OrderBookEngine) {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTCUSDT");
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
    engine.group_into(precision, 1, 25, &mut grouped);

    c.bench_function("order_book_5k_group_1x_25", |b| {
        b.iter(|| {
            engine.group_into(black_box(precision), 1, 25, &mut grouped);
            black_box(grouped.asks.len())
        });
    });

    c.bench_function("order_book_5k_group_100x_100", |b| {
        b.iter(|| {
            engine.group_into(black_box(precision), 100, 100, &mut grouped);
            black_box(grouped.asks.len())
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
            engine.group_into(precision, 1, 25, &mut grouped);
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
