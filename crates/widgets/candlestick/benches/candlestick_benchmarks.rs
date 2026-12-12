use std::hint::black_box;

use candlestick::{
    CandlePoint, CandleStore, CandlestickIndicatorConfig, CandlestickTabConfig, PriceScaleMode,
    indicators::IndicatorEngine,
    scene::{SceneScratch, build_base_chart_scene, evaluate_crosshair},
    simd_kernels::{
        lod_aggregate_ohlcv, lod_aggregate_ohlcv_scalar, min_max_f64, min_max_f64_scalar,
        project_linear_y_to_f32, project_linear_y_to_f32_scalar,
    },
    store::MAX_CANDLES,
    viewport::ChartViewport,
};
use criterion::{Criterion, criterion_group, criterion_main};
use time::UtcOffset;
use ui::{
    math::{LogicalPoint, px},
    theme::Theme,
};

fn build_store(count: usize) -> CandleStore {
    let mut pts = Vec::with_capacity(count);
    let mut price = 60_000.0f64;
    for i in 0..count {
        let open = price;
        let delta = ((i as f64) * 0.23).sin() * 120.0;
        let close = (open + delta).max(100.0);
        let high = open.max(close) + 45.0;
        let low = (open.min(close) - 40.0).max(50.0);
        let volume = 100.0 + ((i * 31) % 5000) as f64;
        pts.push(CandlePoint {
            timestamp: 1_700_000_000_000 + (i as i64) * 60_000,
            open,
            high,
            low,
            close,
            volume,
        });
        price = close;
    }
    let mut store = CandleStore::default();
    store.seed_points(pts);
    store
}

fn all_indicators_config() -> CandlestickIndicatorConfig {
    let mut cfg = CandlestickIndicatorConfig::default();
    cfg.ma.enabled = true;
    cfg.ema.enabled = true;
    cfg.vol.enabled = true;
    cfg.macd.enabled = true;
    cfg.rsi.enabled = true;
    cfg.kdj.enabled = true;
    cfg.sanitize();
    cfg
}

fn bench_simd_kernels(c: &mut Criterion) {
    let store = build_store(MAX_CANDLES);
    let close = store.close();
    let mut out_y = vec![0.0f32; MAX_CANDLES];

    c.bench_function("simd_min_max_20k", |b| {
        b.iter(|| black_box(min_max_f64(black_box(close))));
    });
    c.bench_function("scalar_min_max_20k", |b| {
        b.iter(|| black_box(min_max_f64_scalar(black_box(close))));
    });
    c.bench_function("simd_project_y_20k", |b| {
        b.iter(|| {
            project_linear_y_to_f32(black_box(close), 70_000.0, 0.02, 24.0, &mut out_y);
            black_box(&out_y);
        });
    });
    c.bench_function("scalar_project_y_20k", |b| {
        b.iter(|| {
            project_linear_y_to_f32_scalar(black_box(close), 70_000.0, 0.02, 24.0, &mut out_y);
            black_box(&out_y);
        });
    });
    c.bench_function("simd_lod_20k", |b| {
        b.iter(|| {
            black_box(lod_aggregate_ohlcv(
                store.open(),
                store.high(),
                store.low(),
                store.close(),
                store.volume(),
                0,
                MAX_CANDLES,
            ))
        });
    });
    c.bench_function("scalar_lod_20k", |b| {
        b.iter(|| {
            black_box(lod_aggregate_ohlcv_scalar(
                store.open(),
                store.high(),
                store.low(),
                store.close(),
                store.volume(),
                0,
                MAX_CANDLES,
            ))
        });
    });
}

fn bench_indicators(c: &mut Criterion) {
    let mut store = build_store(MAX_CANDLES);
    let cfg = all_indicators_config();
    let mut engine = IndicatorEngine::default();
    engine.recompute_all(&store, &cfg);

    c.bench_function("indicators_full_20k_all6", |b| {
        b.iter(|| {
            engine.recompute_all(black_box(&store), black_box(&cfg));
            black_box(&engine);
        });
    });

    let mut tick = 0u64;
    c.bench_function("indicators_live_tick_o1_20k_all6", |b| {
        b.iter(|| {
            tick = tick.wrapping_add(1);
            let mut last = store.latest_point().unwrap();
            last.close += if tick.is_multiple_of(2) { 1.5 } else { -1.5 };
            last.high = last.high.max(last.close);
            last.low = last.low.min(last.close);
            let out = store.upsert_live_point(last);
            engine.update_tail(&store, &cfg, out.appended_new_bar);
            black_box(&engine);
        });
    });
}

fn bench_scene_and_crosshair(c: &mut Criterion) {
    let mut store = build_store(MAX_CANDLES);
    let mut tab_cfg = CandlestickTabConfig {
        indicator: all_indicators_config(),
        ..CandlestickTabConfig::default()
    };
    let mut engine = IndicatorEngine::default();
    engine.recompute_all(&store, &tab_cfg.indicator);
    let theme = Theme::dark();
    let mut scratch = SceneScratch::default();

    let vp_100 = ChartViewport {
        step_px: 10.0,
        scroll_offset: 0.0,
        x_custom_zoom: false,
        y_manual: None,
    };
    c.bench_function("scene_build_100_visible_all6", |b| {
        b.iter(|| {
            let out = build_base_chart_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_100,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });

    let vp_20k_lod = ChartViewport {
        step_px: 1.0,
        scroll_offset: 0.0,
        x_custom_zoom: true,
        y_manual: None,
    };
    c.bench_function("scene_build_20k_lod_all6", |b| {
        b.iter(|| {
            let out = build_base_chart_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_20k_lod,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });

    tab_cfg.price_scale = PriceScaleMode::Log;
    store.ensure_ln_cache();
    c.bench_function("scene_build_100_visible_log", |b| {
        b.iter(|| {
            let out = build_base_chart_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_100,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });

    tab_cfg.price_scale = PriceScaleMode::Linear;
    let base = build_base_chart_scene(
        &mut store,
        &engine,
        &tab_cfg,
        &vp_100,
        1000.0,
        600.0,
        2,
        UtcOffset::UTC,
        &theme,
        &mut scratch,
    );
    let mut x = 100.0f32;
    c.bench_function("crosshair_evaluate_only", |b| {
        b.iter(|| {
            x = if x > 900.0 { 100.0 } else { x + 7.0 };
            let ch = evaluate_crosshair(
                LogicalPoint::new(px(x), px(240.0)),
                1000.0,
                600.0,
                &store,
                &vp_100,
                &base.bands,
                &base.main_transform,
                &base.sub_transforms,
                tab_cfg.timeframe,
                UtcOffset::UTC,
                2,
            );
            black_box(ch);
        });
    });
}

criterion_group!(
    benches,
    bench_simd_kernels,
    bench_indicators,
    bench_scene_and_crosshair
);
criterion_main!(benches);
