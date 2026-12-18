use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::Ticker,
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::services::WidgetHost;
use widget_watchlist::{
    config::{
        MAX_WATCHLIST_ENTRIES, SortDirection, WatchlistConfig, WatchlistSort, WatchlistSortColumn,
    },
    engine::{FilterPolarity, WatchlistEngine},
    flash::{FlashCandidate, FlashReconcileFlags, WatchlistFlashTracker},
    format::{format_ticker_metrics, format_updated_time},
};

fn make_host(rt: &tokio::runtime::Runtime) -> WidgetHost {
    let mut reactive = ReactiveRuntime::new();
    let theme = ThemeSignal::new(&mut reactive, ThemeConfig::default());
    let store = i18n_locales::catalog::embedded();
    let translate = Translate::new(store, Locale::En);
    WidgetHost::new(
        &mut reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        translate,
    )
}

fn make_catalog_and_engine(
    rt: &tokio::runtime::Runtime,
) -> (Vec<ListingKey>, CatalogSnapshot, WatchlistEngine) {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let caps = CapabilitySet::EMPTY.with(CapabilityId::Tickers);
    let mut keys = Vec::with_capacity(MAX_WATCHLIST_ENTRIES);
    let mut infos = Vec::with_capacity(MAX_WATCHLIST_ENTRIES);
    for i in 0..MAX_WATCHLIST_ENTRIES {
        let base = format_smolstr!("SYM{i}");
        let quote = SmolStr::new_static("USDT");
        let instrument = Instrument::Spot {
            base,
            quote,
            disambiguator: None,
        };
        let key = instrument.listing_key(route.clone());
        let native_symbol = format_smolstr!("SYM{i}USDT");
        infos.push(ListingInfo {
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
        keys.push(key);
    }
    let snapshot = CatalogSnapshot::new(
        1,
        vec![ScopeDescriptor {
            route,
            capabilities: caps,
            has_catalog: true,
        }],
        infos,
    );
    let host = make_host(rt);
    let cfg = WatchlistConfig::from_entries(keys.clone());
    let mut engine = WatchlistEngine::from_config(cfg, None, &host);
    let _ = engine.reconcile_catalog(Some(&snapshot), &host, 0.0);
    let mut flashes = Vec::with_capacity(MAX_WATCHLIST_ENTRIES);
    for (idx, key) in keys.iter().enumerate() {
        let open = Decimal::new(10_000 + (idx as i64) * 50, 2);
        let last = Decimal::new(10_000 + (idx as i64) * 53, 2);
        let ticker = Ticker {
            listing: key.clone(),
            timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
            monotonic_id: Some(1),
            open,
            high: Some(last + Decimal::new(250, 2)),
            low: Some(open - Decimal::new(150, 2)),
            last,
            volume: Decimal::new(150_000 + (idx as i64) * 1000, 2),
            quote_volume: Some(Decimal::new(15_000_000 + (idx as i64) * 90_000, 2)),
            mark_price: None,
            index_price: None,
        };
        let _ = engine.apply_ticker_update(key, 1, ticker, &[], &mut flashes);
    }
    let _ = engine.finish_live_batch(true, 0.0, false);
    (keys, snapshot, engine)
}

fn bench_watchlist(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let (keys, _snapshot, mut engine) = make_catalog_and_engine(&rt);
    let mut seq = 2_i64;
    let mut now_s = 1.0_f64;
    let mut flashes = Vec::with_capacity(MAX_WATCHLIST_ENTRIES);

    c.bench_function("watchlist_100_live_batch_ingest", |b| {
        b.iter(|| {
            flashes.clear();
            seq += 1;
            now_s += 0.016;
            for (idx, key) in keys.iter().enumerate() {
                let open = Decimal::new(10_000 + (idx as i64) * 50, 2);
                let delta = ((seq + idx as i64) % 21) - 10;
                let last = open + Decimal::new(delta * 10, 2);
                let ticker = Ticker {
                    listing: key.clone(),
                    timestamp: UnixMillis::new(1_700_000_000_000 + seq * 16).expect("ts"),
                    monotonic_id: Some(seq),
                    open,
                    high: Some(last + Decimal::new(250, 2)),
                    low: Some(open - Decimal::new(150, 2)),
                    last,
                    volume: Decimal::new(150_000 + seq * 10, 2),
                    quote_volume: Some(Decimal::new(15_000_000 + seq * 1_000, 2)),
                    mark_price: None,
                    index_price: None,
                };
                let _ = engine.apply_ticker_update(key, 1, ticker, &[], &mut flashes);
            }
            let out = engine.finish_live_batch(true, now_s, false);
            black_box(out.any_updated)
        });
    });

    let (_, _, mut sort_engine) = make_catalog_and_engine(&rt);
    let mut toggle = false;
    c.bench_function("watchlist_100_sort_filter_projection", |b| {
        b.iter(|| {
            toggle = !toggle;
            let dir = if toggle {
                SortDirection::Desc
            } else {
                SortDirection::Asc
            };
            sort_engine.set_sort(
                Some(WatchlistSort::new(WatchlistSortColumn::ChangePercent, dir)),
                black_box(1.0),
            );
            let _ = sort_engine.set_polarity(
                if toggle {
                    FilterPolarity::UpOnly
                } else {
                    FilterPolarity::All
                },
                black_box(1.0),
            );
            black_box(sort_engine.projected().len())
        });
    });

    let (pol_keys, _, mut pol_engine) = make_catalog_and_engine(&rt);
    let mut pol_flashes = Vec::with_capacity(MAX_WATCHLIST_ENTRIES);
    for (idx, key) in pol_keys.iter().enumerate() {
        let open = Decimal::new(10_000 + (idx as i64) * 50, 2);
        let delta = ((idx as i64) % 3) - 1;
        let last = open + Decimal::new(delta * 25, 2);
        let ticker = Ticker {
            listing: key.clone(),
            timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
            monotonic_id: Some(2),
            open,
            high: Some(last + Decimal::new(250, 2)),
            low: Some(open - Decimal::new(150, 2)),
            last,
            volume: Decimal::new(150_000 + (idx as i64) * 1000, 2),
            quote_volume: Some(Decimal::new(15_000_000 + (idx as i64) * 90_000, 2)),
            mark_price: None,
            index_price: None,
        };
        let _ = pol_engine.apply_ticker_update(key, 1, ticker, &[], &mut pol_flashes);
    }
    let _ = pol_engine.finish_live_batch(true, 1.0, false);
    let mut pol_step = 0usize;
    c.bench_function("watchlist_100_polarity_filter_only", |b| {
        b.iter(|| {
            pol_step = (pol_step + 1) % 3;
            let next = match pol_step {
                1 => FilterPolarity::UpOnly,
                2 => FilterPolarity::DownOnly,
                _ => FilterPolarity::All,
            };
            let _ = pol_engine.set_polarity(next, black_box(2.0));
            black_box(pol_engine.projected().len())
        });
    });

    let visible: Vec<u16> = (0..30).collect();
    let prev_keys: Vec<Option<u16>> = (1..31).map(Some).collect();
    let mut tracker = WatchlistFlashTracker::new();
    let mut actions = Vec::with_capacity(30);
    let mut f_now = 1.0_f64;
    let mut f_seq = 0_u64;
    c.bench_function("watchlist_flash_reconcile_30_slots", |b| {
        b.iter(|| {
            f_seq += 1;
            f_now += 0.016;
            let cands = [FlashCandidate {
                key: (f_seq % 30) as u16,
                is_up: f_seq.is_multiple_of(2),
            }];
            tracker.reconcile(
                black_box(&visible),
                black_box(&prev_keys),
                black_box(&cands),
                FlashReconcileFlags {
                    now_s: f_now,
                    allow_trigger: true,
                    reduce_motion: false,
                },
                &mut actions,
            );
            black_box(actions.len())
        });
    });

    let sample_key = keys[0].clone();
    let sample_ticker = Ticker {
        listing: sample_key,
        timestamp: UnixMillis::new(1_700_000_123_456).expect("ts"),
        monotonic_id: Some(10),
        open: Decimal::new(6_000_000, 2),
        high: Some(Decimal::new(6_650_000, 2)),
        low: Some(Decimal::new(5_950_000, 2)),
        last: Decimal::new(6_523_450, 2),
        volume: Decimal::new(1_250_000, 3),
        quote_volume: Some(Decimal::new(8_125_000_000, 2)),
        mark_price: Some(Decimal::new(6_523_500, 2)),
        index_price: Some(Decimal::new(6_523_100, 2)),
    };
    let tz = UtcOffset::from_hms(8, 0, 0).expect("offset");
    c.bench_function("watchlist_format_ticker_metrics", |b| {
        b.iter(|| {
            let m = format_ticker_metrics(black_box(&sample_ticker), Some(Decimal::new(1, 2)));
            let t = format_updated_time(sample_ticker.timestamp, tz);
            black_box((m.price.text, t))
        });
    });
}

criterion_group!(benches, bench_watchlist);
criterion_main!(benches);
