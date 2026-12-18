use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{ForceOrder, PositionSide},
    venue::{
        BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, OKX_SWAP, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use widget_liquidations::{
    config::{MinNotionalFilter, StatsTimeWindow},
    engine::{LiquidationTier, LiquidationsEngine, MAX_RAW_ORDERS, RawOrder, StreamLane},
    flash::{FlashCandidate, FlashReconcileFlags, LiquidationsFlashTracker},
    format::{format_time_ms, format_usd_notional_compact},
    symbol_picker::{SymbolPickerModel, SymbolPickerSide},
};

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn build_2k_catalog_snapshot() -> CatalogSnapshot {
    let caps = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
    let bin_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let mut infos = Vec::with_capacity(2_400);
    for i in 0..1_200usize {
        let base = format_smolstr!("SYM{i:04}");
        let b_inst = Instrument::Perpetual {
            base: base.clone(),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        infos.push(ListingInfo {
            key: b_inst.listing_key(bin_route.clone()),
            instrument: b_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}USDT"),
            price_tick: dec("0.01"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });

        let o_inst = Instrument::Perpetual {
            base: base.clone(),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        infos.push(ListingInfo {
            key: o_inst.listing_key(okx_route.clone()),
            instrument: o_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}-USDT-SWAP"),
            price_tick: dec("0.01"),
            qty_step: dec("1"),
            contract_size: Some(dec("0.01")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: caps,
        });
    }
    for i in 0..800usize {
        let base = format_smolstr!("USDC{i:04}");
        let b_inst = Instrument::Perpetual {
            base: base.clone(),
            quote: SmolStr::new_static("USDC"),
            settle: SmolStr::new_static("USDC"),
        };
        infos.push(ListingInfo {
            key: b_inst.listing_key(bin_route.clone()),
            instrument: b_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}USDC"),
            price_tick: dec("0.01"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
    }
    CatalogSnapshot::new(
        1,
        vec![
            ScopeDescriptor {
                route: bin_route,
                capabilities: caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_route,
                capabilities: caps,
                has_catalog: true,
            },
        ],
        infos,
    )
}

fn build_2k_sorted_symbols() -> Vec<SmolStr> {
    let mut syms = Vec::with_capacity(2_000);
    for i in 0..2_000usize {
        let quote = if i % 4 == 0 { "USDC" } else { "USDT" };
        syms.push(format_smolstr!("COIN{i:04}/{quote}:{quote}"));
    }
    syms.sort_unstable();
    syms
}

fn seed_engine(count: usize) -> (LiquidationsEngine, Vec<ListingKey>) {
    let caps = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
    let bin_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let coins = ["BTC", "ETH", "SOL", "DOGE", "XRP", "BNB", "ADA", "AVAX"];
    let mut infos = Vec::with_capacity(coins.len() * 2);
    let mut keys = Vec::with_capacity(coins.len() * 2);
    for coin in coins {
        let b_instrument = Instrument::Perpetual {
            base: SmolStr::new(coin),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let b_key = b_instrument.listing_key(bin_route.clone());
        let b_sym = format_smolstr!("{coin}USDT");
        infos.push(ListingInfo {
            key: b_key.clone(),
            instrument: b_instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: b_sym,
            price_tick: dec("0.01"),
            qty_step: dec("0.001"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
        keys.push(b_key);

        let o_instrument = Instrument::Perpetual {
            base: SmolStr::new(coin),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let o_key = o_instrument.listing_key(okx_route.clone());
        let o_sym = format_smolstr!("{coin}-USDT-SWAP");
        infos.push(ListingInfo {
            key: o_key.clone(),
            instrument: o_instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: o_sym,
            price_tick: dec("0.01"),
            qty_step: dec("1"),
            contract_size: Some(dec("0.01")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: caps,
        });
        keys.push(o_key);
    }

    let snapshot = CatalogSnapshot::new(
        1,
        vec![
            ScopeDescriptor {
                route: bin_route,
                capabilities: caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_route,
                capabilities: caps,
                has_catalog: true,
            },
        ],
        infos,
    );

    let mut engine = LiquidationsEngine::new();
    let _ = engine.reconcile_catalog(&snapshot);
    let mut flash = Vec::with_capacity(256);
    let mut audio = Vec::with_capacity(256);
    let mut batch = Vec::with_capacity(count);
    for i in 0..count as u64 {
        let key = &keys[(i as usize) % keys.len()];
        batch.push(ForceOrder {
            listing: key.clone(),
            position_side: if i.is_multiple_of(2) {
                PositionSide::Short
            } else {
                PositionSide::Long
            },
            price: Decimal::new(6_500_000 + ((i % 100) as i64) * 10, 2),
            quantity: Decimal::new(50 + ((i * 37) % 1_000) as i64, 2),
            timestamp: UnixMillis::new(1_700_000_000_000 + (i as i64) * 100).expect("ts"),
        });
    }
    engine.ingest_live_batch(&batch, 0.0, &mut flash, &mut audio);
    (engine, keys)
}

fn bench_liquidations(c: &mut Criterion) {
    let (mut engine, keys) = seed_engine(MAX_RAW_ORDERS);
    let mut next_seq = MAX_RAW_ORDERS as u64 + 1;
    let mut next_ts = 1_700_001_000_000_i64;
    let mut flash = Vec::with_capacity(256);
    let mut audio = Vec::with_capacity(256);

    c.bench_function("liquidations_2k_monotonic_live_single", |b| {
        b.iter(|| {
            next_seq += 1;
            next_ts += 25;
            let key = &keys[(next_seq as usize) % keys.len()];
            let order = ForceOrder {
                listing: key.clone(),
                position_side: if next_seq.is_multiple_of(2) {
                    PositionSide::Short
                } else {
                    PositionSide::Long
                },
                price: Decimal::new(6_800_000 + (next_seq % 20) as i64, 2),
                quantity: Decimal::new(150 + (next_seq % 400) as i64, 2),
                timestamp: UnixMillis::new(next_ts).expect("ts"),
            };
            let out = engine.ingest_live_batch(
                black_box(std::slice::from_ref(&order)),
                1.0,
                &mut flash,
                &mut audio,
            );
            black_box(out.changed)
        });
    });

    let mut burst_engine = engine.clone();
    let mut burst_seq = next_seq + 10_000;
    let mut burst_ts = next_ts + 100_000;
    let mut batch = Vec::with_capacity(256);
    c.bench_function("liquidations_2k_burst_batch_256", |b| {
        b.iter(|| {
            batch.clear();
            for _ in 0..256 {
                burst_seq += 1;
                burst_ts += 2;
                let key = &keys[(burst_seq as usize) % keys.len()];
                batch.push(ForceOrder {
                    listing: key.clone(),
                    position_side: if burst_seq.is_multiple_of(2) {
                        PositionSide::Short
                    } else {
                        PositionSide::Long
                    },
                    price: Decimal::new(6_802_000 + (burst_seq % 10) as i64, 2),
                    quantity: Decimal::new(100 + (burst_seq % 500) as i64, 2),
                    timestamp: UnixMillis::new(burst_ts).expect("ts"),
                });
            }
            let out =
                burst_engine.ingest_live_batch(black_box(&batch), 2.0, &mut flash, &mut audio);
            black_box(out.unified.inserted_front)
        });
    });

    let (mut filter_engine, _) = seed_engine(MAX_RAW_ORDERS);
    let filter_syms = [
        SmolStr::new_static("BTC/USDT:USDT"),
        SmolStr::new_static("ETH/USDT:USDT"),
        SmolStr::new_static("SOL/USDT:USDT"),
    ];
    let mut toggle = false;
    c.bench_function("liquidations_2k_filter_rebuild", |b| {
        b.iter(|| {
            toggle = !toggle;
            if toggle {
                filter_engine.apply_filters(
                    black_box(&[VenueId::Binance]),
                    black_box(&filter_syms),
                    black_box(MinNotionalFilter::N10K),
                );
            } else {
                filter_engine.apply_filters(
                    black_box(&[]),
                    black_box(&[]),
                    black_box(MinNotionalFilter::All),
                );
            }
            black_box(filter_engine.unified_rows().len())
        });
    });

    let (mut stats_engine, _) = seed_engine(10_000);
    let stats_syms = [
        SmolStr::new_static("BTC/USDT:USDT"),
        SmolStr::new_static("SOL/USDT:USDT"),
    ];
    let mut st_toggle = false;
    c.bench_function("liquidations_stats_10k_window_recalc", |b| {
        b.iter(|| {
            st_toggle = !st_toggle;
            if st_toggle {
                stats_engine.apply_filters(
                    black_box(&[VenueId::Okx]),
                    black_box(&stats_syms),
                    black_box(MinNotionalFilter::N1K),
                );
            } else {
                stats_engine.apply_filters(
                    black_box(&[]),
                    black_box(&[]),
                    black_box(MinNotionalFilter::All),
                );
            }
            black_box(
                stats_engine
                    .window_summary(StatsTimeWindow::Hour1)
                    .total_usd,
            )
        });
    });

    let snapshot_2k = build_2k_catalog_snapshot();
    let mut cat_engine = LiquidationsEngine::new();
    c.bench_function("liquidations_catalog_2k_dedup_reconcile", |b| {
        b.iter(|| {
            let changed = cat_engine.reconcile_catalog(black_box(&snapshot_2k));
            black_box(changed)
        });
    });

    let symbols_2k = build_2k_sorted_symbols();
    let mut search_model = SymbolPickerModel::new(symbols_2k.clone(), &[]);
    let queries = ["coin12", "coin 04 usdc", "99", ""];
    let mut q_idx = 0usize;
    c.bench_function("liquidations_picker_2k_nucleo_search", |b| {
        b.iter(|| {
            let q = queries[q_idx % queries.len()];
            q_idx += 1;
            let changed = search_model.set_query(SymbolPickerSide::Available, black_box(q));
            black_box((
                changed,
                search_model.visible_ids(SymbolPickerSide::Available).len(),
            ))
        });
    });

    let mut inc_model = SymbolPickerModel::new(symbols_2k, &[]);
    let mut add_phase = true;
    c.bench_function("liquidations_picker_2k_add_remove_incremental", |b| {
        b.iter(|| {
            if add_phase {
                let _ = inc_model.add_right_visible(black_box(0));
            } else {
                let _ = inc_model.remove_left_visible(black_box(0));
            }
            add_phase = !add_phase;
            black_box((
                inc_model.total_selected_count(),
                inc_model.total_available_count(),
            ))
        });
    });

    let visible: Vec<RawOrder> = engine.unified_rows().iter().take(30).copied().collect();
    let prev_ids: Vec<Option<u64>> = visible.iter().skip(1).map(|r| Some(r.id)).collect();
    let mut tracker = LiquidationsFlashTracker::new();
    let mut actions = Vec::with_capacity(30);
    let mut now_s = 1.0_f64;
    let mut seq = 0_u64;
    c.bench_function("liquidations_flash_reconcile_30_slots", |b| {
        b.iter(|| {
            seq += 1;
            now_s += 0.016;
            let cands = [FlashCandidate {
                id: visible[(seq as usize) % visible.len()].id,
                is_positive_impact: seq.is_multiple_of(2),
                tier: if seq.is_multiple_of(16) {
                    LiquidationTier::Whale
                } else {
                    LiquidationTier::Normal
                },
            }];
            tracker.reconcile_lane(
                StreamLane::Primary,
                black_box(&visible),
                black_box(&prev_ids),
                black_box(&cands),
                FlashReconcileFlags {
                    now_s,
                    allow_trigger: true,
                    reduce_motion: false,
                    impact_filter: None,
                },
                &mut actions,
            );
            black_box(actions.len())
        });
    });

    let ts = UnixMillis::new(1_700_000_123_456).expect("ts");
    let offset = UtcOffset::from_hms(8, 0, 0).expect("offset");
    c.bench_function("liquidations_format_time_ms", |b| {
        b.iter(|| black_box(format_time_ms(black_box(ts), black_box(offset))));
    });
    c.bench_function("liquidations_format_notional", |b| {
        b.iter(|| black_box(format_usd_notional_compact(black_box(128_542.75))));
    });
}

criterion_group!(benches, bench_liquidations);
criterion_main!(benches);
