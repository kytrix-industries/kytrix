use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    instrument::QuantityKind,
    market::{MarketTrade, TradeSide},
};
use smol_str::SmolStr;
use time::UtcOffset;
use widget_market_trades::{
    config::MinNotionalFilter,
    engine::{
        DisplayRow, ListingDisplayMeta, ListingPrecision, MAX_RAW_TRADES, QuantityUnitLabel,
        StreamLane, TradeEngine, format_trade_time_ms,
    },
    flash::{FlashCandidate, FlashReconcileFlags, TradeFlashTracker},
};

fn test_meta() -> ListingDisplayMeta {
    ListingDisplayMeta {
        precision: ListingPrecision {
            price_decimals: 2,
            qty_decimals: 3,
        },
        quote_label: Some(SmolStr::new_static("USDT")),
        quantity_unit: QuantityUnitLabel::Asset(SmolStr::new_static("BTC")),
        quantity_kind: QuantityKind::BaseUnits,
        contract_size: None,
    }
}

fn seed_2k_engine() -> (ListingDisplayMeta, TradeEngine) {
    let meta = test_meta();
    let mut history = Vec::with_capacity(MAX_RAW_TRADES);
    for i in 1..=MAX_RAW_TRADES as u64 {
        let bucket = i / 3;
        let price = Decimal::new(6_800_000 + (bucket % 40) as i64 * 10, 2);
        let qty = Decimal::new(50 + ((i * 37) % 850) as i64, 3);
        let side = if bucket % 2 == 0 {
            TradeSide::Buy
        } else {
            TradeSide::Sell
        };
        let ts = 1_700_000_000_000 + (bucket as i64) * 120 + ((i % 3) as i64) * 15;
        history.push(MarketTrade {
            id: i,
            timestamp: UnixMillis::new(ts).expect("valid ts"),
            side,
            price,
            quantity: qty,
        });
    }
    let mut engine = TradeEngine::new();
    engine.replace_with_history_and_live(&history, &[], Some(&meta));
    (meta, engine)
}

fn bench_market_trades(c: &mut Criterion) {
    let (meta, mut engine) = seed_2k_engine();
    let mut next_id = MAX_RAW_TRADES as u64 + 1;
    let mut next_ts = 1_700_001_000_000_i64;
    let mut flash_buf = Vec::with_capacity(256);

    c.bench_function("market_trades_2k_monotonic_live_single", |b| {
        b.iter(|| {
            next_id += 1;
            next_ts += 25;
            let trade = MarketTrade {
                id: next_id,
                timestamp: UnixMillis::new(next_ts).expect("ts"),
                side: if next_id.is_multiple_of(2) {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                price: Decimal::new(6_801_250 + (next_id % 10) as i64, 2),
                quantity: Decimal::new(100 + (next_id % 500) as i64, 3),
            };
            let out = engine.ingest_live_batch(
                black_box(std::slice::from_ref(&trade)),
                Some(&meta),
                &mut flash_buf,
            );
            black_box(out.changed)
        });
    });

    let mut burst_engine = engine.clone();
    let mut burst_id = next_id + 10_000;
    let mut burst_ts = next_ts + 100_000;
    let mut batch = Vec::with_capacity(256);
    c.bench_function("market_trades_2k_burst_batch_256", |b| {
        b.iter(|| {
            batch.clear();
            for _ in 0..256 {
                burst_id += 1;
                burst_ts += 2;
                batch.push(MarketTrade {
                    id: burst_id,
                    timestamp: UnixMillis::new(burst_ts).expect("ts"),
                    side: if burst_id.is_multiple_of(2) {
                        TradeSide::Buy
                    } else {
                        TradeSide::Sell
                    },
                    price: Decimal::new(6_802_000 + (burst_id % 5) as i64, 2),
                    quantity: Decimal::new(75 + (burst_id % 400) as i64, 3),
                });
            }
            let out =
                burst_engine.ingest_live_batch(black_box(&batch), Some(&meta), &mut flash_buf);
            black_box(out.unified.inserted_front)
        });
    });

    let (_, mut agg_engine) = seed_2k_engine();
    let mut toggle = false;
    c.bench_function("market_trades_2k_agg_filter_rebuild", |b| {
        b.iter(|| {
            toggle = !toggle;
            let filter = if toggle {
                MinNotionalFilter::N1K
            } else {
                MinNotionalFilter::All
            };
            agg_engine.set_projection_config(black_box(toggle), black_box(filter));
            black_box(agg_engine.unified_rows().len())
        });
    });

    let visible: Vec<DisplayRow> = engine.unified_rows().iter().take(30).copied().collect();
    let prev_keys: Vec<Option<u64>> = visible.iter().skip(1).map(|r| Some(r.key)).collect();
    let mut tracker = TradeFlashTracker::new();
    let mut actions = Vec::with_capacity(30);
    let mut now_s = 1.0_f64;
    let mut seq = 0_u64;
    c.bench_function("market_trades_flash_reconcile_30_slots", |b| {
        b.iter(|| {
            seq += 1;
            now_s += 0.016;
            let cands = [FlashCandidate {
                key: visible[(seq as usize) % visible.len()].key,
                is_buy: seq.is_multiple_of(2),
                is_whale: seq.is_multiple_of(16),
            }];
            tracker.reconcile_lane(
                StreamLane::Primary,
                black_box(&visible),
                black_box(&prev_keys),
                black_box(&cands),
                FlashReconcileFlags {
                    now_s,
                    allow_trigger: true,
                    reduce_motion: false,
                    side_filter: None,
                },
                &mut actions,
            );
            black_box(actions.len())
        });
    });

    let ts = UnixMillis::new(1_700_000_123_456).expect("ts");
    let offset = UtcOffset::from_hms(8, 0, 0).expect("offset");
    c.bench_function("market_trades_format_time_ms", |b| {
        b.iter(|| black_box(format_trade_time_ms(black_box(ts), black_box(offset))));
    });
}

criterion_group!(benches, bench_market_trades);
criterion_main!(benches);
