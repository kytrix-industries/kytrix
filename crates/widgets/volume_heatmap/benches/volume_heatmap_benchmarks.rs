use std::{hint::black_box, sync::Arc};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    instrument::{Instrument, ListingInfo, ListingStatus, QuantityKind},
    market::Ticker,
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_SPOT, OKX_SPOT, VenueId,
        VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    finance::treemap::{
        TREEMAP_GUTTER, TreemapFittedTile, TreemapItem, TreemapLayoutRect, fit_treemap_top_k,
    },
    math::{LogicalRect, px},
};
use widget_volume_heatmap::model::{
    MAX_TILE_LIMIT, RouteTickerAnswer, VenueSpotSnapshot, combine_venue_snapshots,
    format_integer_grouped, parse_venue_spot_snapshot,
};

fn build_route_answer(
    venue: VenueId,
    scope: &'static str,
    base_count: usize,
    include_usdc: bool,
    base_offset: usize,
    weight_scale: i64,
) -> RouteTickerAnswer {
    let route = VenueRoute::new_static(venue, scope);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers);
    let quotes: &[&str] = if include_usdc {
        &["USDT", "USDC"]
    } else {
        &["USDT"]
    };
    let total = base_count * quotes.len();
    let mut listings = Vec::with_capacity(total);
    let mut tickers = Vec::with_capacity(total);
    let ts = UnixMillis::new(1_700_000_000_000).expect("ts");

    for i in 0..base_count {
        let sym_id = base_offset + i;
        let base = format_smolstr!("SYM{sym_id:04}");
        let rank = (i + 1) as i64;
        for (q_idx, &quote_str) in quotes.iter().enumerate() {
            let quote = SmolStr::new_static(quote_str);
            let instrument = Instrument::Spot {
                base: base.clone(),
                quote,
                disambiguator: None,
            };
            let key = instrument.listing_key(route.clone());
            let native_symbol = format_smolstr!("{base}{quote_str}");
            listings.push(ListingInfo {
                key: key.clone(),
                instrument,
                status: ListingStatus::Trading,
                description: None,
                native_symbol,
                price_tick: Decimal::new(1, 2),
                qty_step: Decimal::new(1, 3),
                contract_size: None,
                quantity_kind: QuantityKind::BaseUnits,
                capabilities: caps,
            });
            let open = Decimal::new(10_000 + ((i % 250) as i64) * 17, 2);
            let delta = ((i % 19) as i64) - 9;
            let last = open + Decimal::new(delta * 13, 2);
            let quote_vol = (1_000_000_000i64 * weight_scale) / (rank + (q_idx as i64) + 1);
            tickers.push(Ticker {
                listing: key,
                timestamp: ts,
                monotonic_id: Some((i * 2 + q_idx + 1) as i64),
                open,
                high: Some(last + Decimal::new(120, 2)),
                low: Some(open - Decimal::new(90, 2)),
                last,
                volume: Decimal::new(50_000 + (i as i64) * 31, 2),
                quote_volume: Some(Decimal::new(quote_vol.max(1_000), 2)),
                mark_price: None,
                index_price: None,
            });
        }
    }

    RouteTickerAnswer { listings, tickers }
}

fn bench_volume_heatmap(c: &mut Criterion) {
    let mut g = c.benchmark_group("volume_heatmap");

    let answers_2000 = vec![build_route_answer(
        VenueId::Binance,
        BINANCE_SPOT,
        1_000,
        true,
        0,
        10,
    )];
    g.bench_function("parse_venue_2000_tickers", |b| {
        b.iter_batched(
            || answers_2000.clone(),
            |answers| {
                let snap =
                    parse_venue_spot_snapshot(VenueId::Binance, black_box(answers)).expect("snap");
                black_box(snap.entries.len())
            },
            BatchSize::SmallInput,
        );
    });

    let snapshots_3venues: Vec<Arc<VenueSpotSnapshot>> = vec![
        Arc::new(
            parse_venue_spot_snapshot(
                VenueId::Binance,
                vec![build_route_answer(
                    VenueId::Binance,
                    BINANCE_SPOT,
                    1_500,
                    true,
                    0,
                    12,
                )],
            )
            .expect("binance"),
        ),
        Arc::new(
            parse_venue_spot_snapshot(
                VenueId::Okx,
                vec![build_route_answer(
                    VenueId::Okx,
                    OKX_SPOT,
                    1_500,
                    true,
                    250,
                    8,
                )],
            )
            .expect("okx"),
        ),
        Arc::new(
            parse_venue_spot_snapshot(
                VenueId::Hyperliquid,
                vec![build_route_answer(
                    VenueId::Hyperliquid,
                    HYPERLIQUID_CORE_SPOT,
                    1_500,
                    false,
                    500,
                    5,
                )],
            )
            .expect("hyperliquid"),
        ),
    ];
    let selected_venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
    g.bench_function("combine_3venues_1500_bases", |b| {
        b.iter(|| {
            let tiles =
                combine_venue_snapshots(black_box(&selected_venues), black_box(&snapshots_3venues))
                    .expect("combine");
            black_box(tiles.len())
        });
    });

    let combined_tiles =
        combine_venue_snapshots(&selected_venues, &snapshots_3venues).expect("combine");
    let treemap_items: Vec<TreemapItem> = combined_tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.base_label.clone(),
            title: tile.base_label.clone(),
            subtitle: tile.notional_label.clone(),
            weight: tile.notional_weight,
            tone: tile.direction.to_treemap_tone(),
        })
        .collect();
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(800.0), px(520.0));
    let mut scratch: Vec<TreemapLayoutRect> = Vec::with_capacity(MAX_TILE_LIMIT);
    let mut fitted: Vec<TreemapFittedTile> = Vec::with_capacity(MAX_TILE_LIMIT);
    fit_treemap_top_k(
        &treemap_items,
        bounds,
        TREEMAP_GUTTER,
        MAX_TILE_LIMIT,
        &mut scratch,
        &mut fitted,
    );
    g.bench_function("squarified_top30_fit", |b| {
        b.iter(|| {
            fit_treemap_top_k(
                black_box(&treemap_items),
                black_box(bounds),
                TREEMAP_GUTTER,
                MAX_TILE_LIMIT,
                &mut scratch,
                &mut fitted,
            );
            black_box(fitted.len())
        });
    });

    let sample_decimals: Vec<Decimal> = (0..10_000i64)
        .map(|i| Decimal::new(1_234_567_890 + i * 97_531, 2))
        .collect();
    g.bench_function("format_integer_grouped_10k", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for &val in &sample_decimals {
                acc += format_integer_grouped(black_box(val)).len();
            }
            black_box(acc)
        });
    });

    g.finish();
}

criterion_group!(benches, bench_volume_heatmap);
criterion_main!(benches);
