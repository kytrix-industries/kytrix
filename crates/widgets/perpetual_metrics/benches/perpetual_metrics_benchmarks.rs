use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use market_model::market::{Candle, LongShortRatioPoint, OpenInterestPoint, TakerVolumePoint};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{reactive::ReactiveRuntime, theme::Theme};
use widget::services::LanguageState;
use widget_perpetual_metrics::{
    config::{OpenInterestUnit, RatioViewMode, TakerVolumeViewMode},
    metrics::common::{
        BaseSceneInput, HoverEvalInput, MetricMode, SceneScratch, build_base_scene, evaluate_hover,
    },
    model::{
        ListingMeta, MetricKind, QuantityUnitLabel, align_candles_to_timestamps, format_axis_time,
        format_compact, format_countdown, format_full_time, format_signed_compact,
        normalize_long_short_ratio, normalize_open_interest, normalize_taker_volume,
    },
    viewport::StatsViewport,
};

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_oi_500() -> Vec<OpenInterestPoint> {
    let base = 1_700_000_000_000i64;
    (0..500)
        .map(|i| {
            let qty = 10_000.0 + ((i as f64) * 0.17).sin() * 1_800.0 + (i as f64) * 12.0;
            OpenInterestPoint {
                timestamp: ts(base + (i as i64) * 300_000),
                quantity: dec(qty),
                notional: Some(dec(qty * 42_000.0)),
            }
        })
        .collect()
}

fn make_ratio_500() -> Vec<LongShortRatioPoint> {
    let base = 1_700_000_000_000i64;
    (0..500)
        .map(|i| {
            let r = 1.0 + ((i as f64) * 0.21).sin() * 0.45;
            LongShortRatioPoint {
                timestamp: ts(base + (i as i64) * 300_000),
                ratio: dec(r.max(0.2)),
            }
        })
        .collect()
}

fn make_taker_500() -> Vec<TakerVolumePoint> {
    let base = 1_700_000_000_000i64;
    (0..500)
        .map(|i| {
            let w = ((i as f64) * 0.27).sin();
            TakerVolumePoint {
                timestamp: ts(base + (i as i64) * 300_000),
                buy_volume: dec((600.0 + w * 320.0).max(40.0)),
                sell_volume: dec((580.0 - w * 290.0).max(40.0)),
            }
        })
        .collect()
}

fn make_candles_500() -> Vec<Candle> {
    let base = 1_700_000_000_000i64;
    let mut price = 42_000.0f64;
    (0..500)
        .map(|i| {
            let open = price;
            let close = (open + ((i as f64) * 0.23).sin() * 260.0 + 15.0).max(500.0);
            let high = open.max(close) + 90.0;
            let low = (open.min(close) - 85.0).max(200.0);
            price = close;
            Candle {
                open_time: ts(base + (i as i64) * 300_000),
                open: dec(open),
                high: dec(high),
                low: dec(low),
                close: dec(close),
                volume: dec(1_500.0),
                quote_volume: dec(1_500.0 * close),
                is_closed: true,
            }
        })
        .collect()
}

fn make_lang() -> LanguageState {
    let mut reactive = ReactiveRuntime::new();
    let store = i18n_locales::catalog::embedded();
    LanguageState::new(&mut reactive, Translate::new(store, Locale::En))
}

fn make_meta() -> ListingMeta {
    ListingMeta {
        price_tick: parse_decimal("0.1").unwrap(),
        qty_step: parse_decimal("0.001").unwrap(),
        base_unit: QuantityUnitLabel::Asset(SmolStr::new_static("BTC")),
        quote_label: SmolStr::new_static("USDT"),
    }
}

fn bench_ingest_and_align(c: &mut Criterion) {
    let oi_500 = make_oi_500();
    let ratio_500 = make_ratio_500();
    let taker_500 = make_taker_500();
    let candles_500 = make_candles_500();
    let oi_store = normalize_open_interest(oi_500.clone()).expect("oi store");

    c.bench_function("ingest_500_oi", |b| {
        b.iter(|| {
            let store = normalize_open_interest(black_box(oi_500.iter().cloned())).expect("oi");
            black_box(store.len());
        });
    });

    c.bench_function("ingest_500_ratio", |b| {
        b.iter(|| {
            let store =
                normalize_long_short_ratio(black_box(ratio_500.iter().cloned())).expect("ratio");
            black_box(store.len());
        });
    });

    c.bench_function("ingest_500_taker", |b| {
        b.iter(|| {
            let store =
                normalize_taker_volume(black_box(taker_500.iter().cloned())).expect("taker");
            black_box(store.len());
        });
    });

    c.bench_function("align_500_prices", |b| {
        b.iter(|| {
            let aligned = align_candles_to_timestamps(
                black_box(oi_store.timestamps()),
                black_box(&candles_500),
                300_000,
            );
            black_box(aligned.closes.len());
        });
    });
}

fn bench_scene_builders(c: &mut Criterion) {
    let oi_store = normalize_open_interest(make_oi_500()).expect("oi store");
    let ratio_store = normalize_long_short_ratio(make_ratio_500()).expect("ratio store");
    let taker_store = normalize_taker_volume(make_taker_500()).expect("taker store");
    let candles_500 = make_candles_500();
    let prices = align_candles_to_timestamps(oi_store.timestamps(), &candles_500, 300_000);
    let meta = make_meta();
    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = SceneScratch::default();

    let mut vp_60 = StatsViewport::default();
    vp_60.clamp(500);
    let mut vp_500 = StatsViewport {
        visible_bars: 500.0,
        right_offset: 0.0,
        custom_zoom: true,
    };
    vp_500.clamp(500);

    c.bench_function("scene_oi_60_with_price", |b| {
        b.iter(|| {
            let out = build_base_scene(
                BaseSceneInput {
                    metric: MetricKind::OpenInterest,
                    mode: MetricMode::OpenInterest(OpenInterestUnit::Usd),
                    store: oi_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    viewport: &vp_60,
                    show_price_overlay: true,
                    canvas_w: 1100.0,
                    canvas_h: 640.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(out.visible.end);
        });
    });

    c.bench_function("scene_oi_500_with_price", |b| {
        b.iter(|| {
            let out = build_base_scene(
                BaseSceneInput {
                    metric: MetricKind::OpenInterest,
                    mode: MetricMode::OpenInterest(OpenInterestUnit::Usd),
                    store: oi_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    viewport: &vp_500,
                    show_price_overlay: true,
                    canvas_w: 1100.0,
                    canvas_h: 640.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(out.visible.end);
        });
    });

    c.bench_function("scene_ratio_60_split_mesh", |b| {
        b.iter(|| {
            let out = build_base_scene(
                BaseSceneInput {
                    metric: MetricKind::TopTraderAccountRatio,
                    mode: MetricMode::Ratio(RatioViewMode::Ratio),
                    store: ratio_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    viewport: &vp_60,
                    show_price_overlay: true,
                    canvas_w: 1100.0,
                    canvas_h: 640.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(out.visible.end);
        });
    });

    c.bench_function("scene_ratio_500_split_mesh", |b| {
        b.iter(|| {
            let out = build_base_scene(
                BaseSceneInput {
                    metric: MetricKind::TopTraderAccountRatio,
                    mode: MetricMode::Ratio(RatioViewMode::Ratio),
                    store: ratio_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    viewport: &vp_500,
                    show_price_overlay: true,
                    canvas_w: 1100.0,
                    canvas_h: 640.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(out.visible.end);
        });
    });

    c.bench_function("scene_taker_60_delta_cvd_price", |b| {
        b.iter(|| {
            let out = build_base_scene(
                BaseSceneInput {
                    metric: MetricKind::TakerVolume,
                    mode: MetricMode::TakerVolume(TakerVolumeViewMode::DeltaCvd),
                    store: taker_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    viewport: &vp_60,
                    show_price_overlay: true,
                    canvas_w: 1100.0,
                    canvas_h: 640.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(out.visible.end);
        });
    });

    c.bench_function("scene_taker_500_delta_cvd_price", |b| {
        b.iter(|| {
            let out = build_base_scene(
                BaseSceneInput {
                    metric: MetricKind::TakerVolume,
                    mode: MetricMode::TakerVolume(TakerVolumeViewMode::DeltaCvd),
                    store: taker_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    viewport: &vp_500,
                    show_price_overlay: true,
                    canvas_w: 1100.0,
                    canvas_h: 640.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(out.visible.end);
        });
    });
}

fn bench_hover_and_format(c: &mut Criterion) {
    let taker_store = normalize_taker_volume(make_taker_500()).expect("taker store");
    let candles_500 = make_candles_500();
    let prices = align_candles_to_timestamps(taker_store.timestamps(), &candles_500, 300_000);
    let meta = make_meta();
    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = SceneScratch::default();

    let mut vp_60 = StatsViewport::default();
    vp_60.clamp(500);
    let base_scene = build_base_scene(
        BaseSceneInput {
            metric: MetricKind::TakerVolume,
            mode: MetricMode::TakerVolume(TakerVolumeViewMode::DeltaCvd),
            store: taker_store.as_ref(),
            prices: Some(&prices),
            meta: Some(&meta),
            viewport: &vp_60,
            show_price_overlay: true,
            canvas_w: 1100.0,
            canvas_h: 640.0,
            time_zone: UtcOffset::UTC,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );

    let mut lx = 100.0f32;
    c.bench_function("evaluate_hover_o1", |b| {
        b.iter(|| {
            lx = if lx > 1000.0 { 100.0 } else { lx + 13.0 };
            let hover = evaluate_hover(
                HoverEvalInput {
                    metric: MetricKind::TakerVolume,
                    mode: MetricMode::TakerVolume(TakerVolumeViewMode::DeltaCvd),
                    store: taker_store.as_ref(),
                    prices: Some(&prices),
                    meta: Some(&meta),
                    base: &base_scene,
                    local_x: lx,
                    local_y: 260.0,
                    time_zone: UtcOffset::UTC,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(hover);
        });
    });

    let mut tick_s = 0u64;
    c.bench_function("stack_format_time_and_compact", |b| {
        b.iter(|| {
            tick_s = (tick_s + 1) % 60;
            let ts_ms = 1_700_000_000_000i64 + (tick_s as i64) * 300_000;
            black_box(format_axis_time(ts_ms, UtcOffset::UTC));
            black_box(format_full_time(ts_ms, UtcOffset::UTC));
            black_box(format_countdown(tick_s));
            black_box(format_compact(12_345_678.9, 100_000.0));
            black_box(format_signed_compact(-987_654.3));
        });
    });
}

criterion_group!(
    benches,
    bench_ingest_and_align,
    bench_scene_builders,
    bench_hover_and_format
);
criterion_main!(benches);
