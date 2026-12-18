use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use time::UtcOffset;
use ui::{
    math::{LogicalPoint, px},
    theme::Theme,
};
use widget_candlestick::{
    animator::LiveBarVisual,
    config::{
        CandlestickIndicatorConfig, CandlestickTabConfig, ChartStyle, PaneId, PriceScaleMode,
    },
    indicators::IndicatorEngine,
    scene::{
        SceneScratch, build_chart_panes_scene, evaluate_crosshair, try_build_main_live_fast_path,
    },
    simd_kernels::{
        lod_aggregate_ohlcv, lod_aggregate_ohlcv_scalar, min_max_f64, min_max_f64_scalar,
        project_linear_y_to_f32, project_linear_y_to_f32_scalar,
    },
    store::{CandlePoint, CandleStore, MAX_CANDLES},
    viewport::{ChartViewport, DEFAULT_RIGHT_OFFSET, DirtyPanes, PaneYManual},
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
        right_offset: DEFAULT_RIGHT_OFFSET,
        x_custom_zoom: false,
        y_manual: PaneYManual::default(),
    };
    c.bench_function("scene_build_100_visible_all6", |b| {
        b.iter(|| {
            let out = build_chart_panes_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_100,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::ALL,
                true,
                None,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });

    let vp_20k_lod = ChartViewport {
        step_px: 1.0,
        right_offset: DEFAULT_RIGHT_OFFSET,
        x_custom_zoom: true,
        y_manual: PaneYManual::default(),
    };
    c.bench_function("scene_build_20k_lod_all6", |b| {
        b.iter(|| {
            let out = build_chart_panes_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_20k_lod,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::ALL,
                true,
                None,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });

    c.bench_function("scene_build_single_subplot_only_20k", |b| {
        b.iter(|| {
            let out = build_chart_panes_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_20k_lod,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::single(PaneId::Rsi),
                false,
                None,
                &mut scratch,
            );
            black_box(out.rebuilt_panes);
        });
    });

    tab_cfg.price_scale = PriceScaleMode::Log;
    store.ensure_ln_cache();
    c.bench_function("scene_build_100_visible_log", |b| {
        b.iter(|| {
            let out = build_chart_panes_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_100,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::ALL,
                true,
                None,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });

    tab_cfg.price_scale = PriceScaleMode::Linear;
    let base = build_chart_panes_scene(
        &mut store,
        &engine,
        &tab_cfg,
        &vp_100,
        1000.0,
        600.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::ALL,
        true,
        None,
        &mut scratch,
    );
    let main_tr = base.pane_scenes[0].as_ref().unwrap().transform;
    let main_h = base.layout.panes[0].height;
    let mut x = 100.0f32;
    c.bench_function("crosshair_evaluate_only", |b| {
        b.iter(|| {
            x = if x > 900.0 { 100.0 } else { x + 7.0 };
            let ch = evaluate_crosshair(
                0,
                PaneId::Main,
                LogicalPoint::new(px(x), px(120.0)),
                1000.0,
                main_h,
                &store,
                &vp_100,
                &main_tr,
                tab_cfg.timeframe,
                UtcOffset::UTC,
                2,
            );
            black_box(ch);
        });
    });

    let mut vp_two_bars = ChartViewport {
        step_px: 10.0,
        right_offset: 1000.0,
        x_custom_zoom: false,
        y_manual: PaneYManual::default(),
    };
    vp_two_bars.clamp(store.len(), 1000.0);
    c.bench_function("scene_build_two_bars_left_edge", |b| {
        b.iter(|| {
            let out = build_chart_panes_scene(
                &mut store,
                &engine,
                &tab_cfg,
                &vp_two_bars,
                1000.0,
                600.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::ALL,
                true,
                None,
                &mut scratch,
            );
            black_box(out.rendered_bars);
        });
    });
    let mut bx = 200.0f32;
    c.bench_function("crosshair_evaluate_blank_space", |b| {
        b.iter(|| {
            bx = if bx > 950.0 { 200.0 } else { bx + 11.0 };
            let ch = evaluate_crosshair(
                0,
                PaneId::Main,
                LogicalPoint::new(px(bx), px(120.0)),
                1000.0,
                main_h,
                &store,
                &vp_two_bars,
                &main_tr,
                tab_cfg.timeframe,
                UtcOffset::UTC,
                2,
            );
            black_box(ch);
        });
    });

    let last_pt = store.latest_point().expect("latest");
    for (name, style) in [
        ("candles", ChartStyle::Candles),
        ("hollow", ChartStyle::HollowCandles),
        ("bars", ChartStyle::Bars),
        ("line", ChartStyle::Line),
        ("step_line", ChartStyle::StepLine),
    ] {
        let mut scfg = tab_cfg.clone();
        scfg.chart_style = style;
        c.bench_function(&format!("scene_build_100_visible_{name}"), |b| {
            b.iter(|| {
                let out = build_chart_panes_scene(
                    &mut store,
                    &engine,
                    &scfg,
                    &vp_100,
                    1000.0,
                    600.0,
                    2,
                    UtcOffset::UTC,
                    &theme,
                    DirtyPanes::single(PaneId::Main),
                    false,
                    None,
                    &mut scratch,
                );
                black_box(out.rendered_bars);
            });
        });
        c.bench_function(&format!("scene_build_20k_lod_{name}"), |b| {
            b.iter(|| {
                let out = build_chart_panes_scene(
                    &mut store,
                    &engine,
                    &scfg,
                    &vp_20k_lod,
                    1000.0,
                    600.0,
                    2,
                    UtcOffset::UTC,
                    &theme,
                    DirtyPanes::single(PaneId::Main),
                    false,
                    None,
                    &mut scratch,
                );
                black_box(out.rendered_bars);
            });
        });
        let seeded = build_chart_panes_scene(
            &mut store,
            &engine,
            &scfg,
            &vp_100,
            1000.0,
            600.0,
            2,
            UtcOffset::UTC,
            &theme,
            DirtyPanes::ALL,
            true,
            Some(LiveBarVisual::settled(last_pt)),
            &mut scratch,
        );
        let cache = seeded.main_base_cache.expect("cache");
        let vis = LiveBarVisual {
            open: last_pt.open,
            high: last_pt.high,
            low: last_pt.low,
            close: (last_pt.open + last_pt.close) * 0.5,
            real_close: last_pt.close,
            glow_pulse: 0.5,
        };
        c.bench_function(&format!("live_anim_o1_fast_path_{name}"), |b| {
            b.iter(|| {
                let out = try_build_main_live_fast_path(
                    &cache, &store, &engine, &scfg, &vp_100, vis, 2, &theme,
                );
                black_box(out.is_some());
            });
        });
    }
}

criterion_group!(
    benches,
    bench_simd_kernels,
    bench_indicators,
    bench_scene_and_crosshair
);
criterion_main!(benches);
