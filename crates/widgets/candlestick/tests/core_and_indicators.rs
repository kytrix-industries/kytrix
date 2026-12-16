use data_core::{Decimal, UnixMillis, parse_decimal};
use fearless_simd::Level;
use i18n::{Locale, Translate};
use market_model::{
    Adjustment, BINANCE_SPOT, Candle, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
    Instrument, LONGBRIDGE_US, ListingInfo, ListingKey, ListingStatus, OKX_SWAP, QuantityKind,
    Ticker, TimeFrame, VenueId, VenueRoute,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::{ActiveBarGlowShape, BarStyle, ChartLayer},
    color::Color,
    math::{LogicalPoint, px},
    reactive::ReactiveRuntime,
    theme::{MarketColorScheme, Theme, ThemeConfig},
};
use widget::services::LanguageState;
use widget_candlestick::{
    CandlePoint, CandleStore, CandlestickIndicatorConfig, CandlestickTabConfig, ChartStyle,
    ChartTimeZone, IndicatorKind, LiveBarAnimator, LiveBarVisual, PaneId, PaneWeights,
    PriceScaleMode, SubplotOrder,
    config::{
        MAIN_WEIGHT_DEFAULT, PANE_WEIGHT_MAX, PANE_WEIGHT_MIN, SUB_WEIGHT_DEFAULT, timeframe_label,
    },
    indicators::IndicatorEngine,
    scene::{
        SUB_BADGE_HEIGHT, SUB_BADGE_SLOT_H, SceneScratch, SubplotBadgeCandidate,
        build_chart_panes_scene, evaluate_crosshair, resolve_subplot_badges, slot_timestamp,
        try_build_main_live_fast_path,
    },
    simd_kernels::{
        self, active_simd_level, compute_ema_batch_4_scalar, compute_ema_batch_4_with_level,
        compute_kdj_j_scalar, compute_kdj_j_with_level, compute_macd_hist_scalar,
        compute_macd_hist_with_level, compute_sub_slice_scalar, compute_sub_slice_with_level,
        lod_aggregate_ohlcv_scalar, lod_aggregate_ohlcv_with_level, max_f64_scalar,
        max_f64_with_level, min_max_f64_scalar, min_max_f64_with_level,
        project_linear_y_to_f32_scalar, project_linear_y_to_f32_with_level,
    },
    store::{DEFAULT_STEP_PX, MAX_CANDLES, MAX_STEP_PX, MIN_STEP_PX},
    time_axis::{
        format_close_countdown_at, format_date_time_inputs, parse_go_to_datetime,
        resolve_utc_offset, timeframe_millis,
    },
    toolbar::{
        TickerDirection, TickerLabels, TickerMeta, TickerSlot, TickerState, accept_monotonic,
        build_item_tooltip, format_change_and_percent, format_compact_quantity,
        format_full_decimal_grouped, format_price_decimal, is_us_session_route,
        resolve_base_volume_unit, supports_toolbar_ticker,
    },
    viewport::{
        ChartViewport, DEFAULT_RIGHT_OFFSET, DirtyPanes, MIN_VISIBLE_BARS, PANE_GAP_PX,
        PaneYManual, YTransform, allocate_panes, build_lod_bars, effective_min_heights,
        resize_adjacent_pane_weights,
    },
    widget::supports_live_ticker_fusion,
};

fn make_candle(
    ts: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    is_closed: bool,
) -> Candle {
    Candle {
        open_time: UnixMillis::new(ts).expect("valid ts"),
        open: Decimal::from_f64_retain(open).expect("open"),
        high: Decimal::from_f64_retain(high).expect("high"),
        low: Decimal::from_f64_retain(low).expect("low"),
        close: Decimal::from_f64_retain(close).expect("close"),
        volume: Decimal::from_f64_retain(volume).expect("volume"),
        quote_volume: Decimal::ZERO,
        is_closed,
    }
}

fn make_synthetic_points(count: usize, start_ts: i64, step_ms: i64) -> Vec<CandlePoint> {
    let mut pts = Vec::with_capacity(count);
    let mut price = 100.0f64;
    for i in 0..count {
        let wave = ((i as f64) * 0.17).sin() * 3.5 + ((i as f64) * 0.03).cos() * 8.0;
        let open = (price + wave * 0.1).max(1.0);
        let close = (open + ((i as f64) * 0.41).sin() * 2.2).max(1.0);
        let high = open.max(close) + ((i % 7) as f64 + 1.0) * 0.35;
        let low = (open.min(close) - ((i % 5) as f64 + 1.0) * 0.3).max(0.5);
        let volume = 50.0 + ((i * 19) % 1000) as f64;
        pts.push(CandlePoint {
            timestamp: start_ts + (i as i64) * step_ms,
            open,
            high,
            low,
            close,
            volume,
        });
        price = close;
    }
    pts
}

fn assert_approx(a: f64, b: f64, eps: f64) {
    if a.is_nan() && b.is_nan() {
        return;
    }
    assert!(
        (a - b).abs() <= eps,
        "expected {a} ~= {b} within {eps} (diff={})",
        (a - b).abs()
    );
}

proptest! {
    #[test]
    fn prop_simd_min_max_and_max_match_scalar(
        values in prop::collection::vec(
            prop_oneof![
                -1.0e6f64..1.0e6f64,
                Just(f64::NAN),
                Just(f64::INFINITY),
                Just(f64::NEG_INFINITY),
            ],
            0..=140,
        )
    ) {
        let expected_mm = min_max_f64_scalar(&values);
        let expected_max = max_f64_scalar(&values);
        for level in [active_simd_level(), Level::baseline()] {
            let got_mm = min_max_f64_with_level(level, &values);
            prop_assert_eq!(got_mm, expected_mm);
            let got_max = max_f64_with_level(level, &values);
            prop_assert_eq!(got_max, expected_max);
        }
    }

    #[test]
    fn prop_simd_projection_matches_scalar(
        values in prop::collection::vec(1.0f64..100_000.0f64, 0..=130),
        y_max in 100.0f64..100_000.0f64,
        scale_y in 0.001f64..20.0f64,
        draw_y in 0.0f64..400.0f64,
    ) {
        let mut scalar_out = vec![0.0f32; values.len()];
        project_linear_y_to_f32_scalar(&values, y_max, scale_y, draw_y, &mut scalar_out);
        for level in [active_simd_level(), Level::baseline()] {
            let mut simd_out = vec![0.0f32; values.len()];
            project_linear_y_to_f32_with_level(level, &values, y_max, scale_y, draw_y, &mut simd_out);
            for (a, b) in simd_out.iter().zip(scalar_out.iter()) {
                prop_assert!((a - b).abs() <= 1e-3, "simd={a} scalar={b}");
            }
        }
    }

    #[test]
    fn prop_simd_ema_sub_macd_kdj_match_scalar(
        close in prop::collection::vec(10.0f64..50_000.0f64, 1..=96),
        p0 in 1usize..=60,
        p1 in 1usize..=60,
        p2 in 1usize..=60,
        p3 in 1usize..=60,
    ) {
        let n = close.len();
        let periods = [p0, p1, p2, p3];
        let mut s0 = vec![0.0; n];
        let mut s1 = vec![0.0; n];
        let mut s2 = vec![0.0; n];
        let mut s3 = vec![0.0; n];
        compute_ema_batch_4_scalar(&close, periods, [&mut s0, &mut s1, &mut s2, &mut s3]);

        for level in [active_simd_level(), Level::baseline()] {
            let mut v0 = vec![0.0; n];
            let mut v1 = vec![0.0; n];
            let mut v2 = vec![0.0; n];
            let mut v3 = vec![0.0; n];
            compute_ema_batch_4_with_level(level, &close, periods, [&mut v0, &mut v1, &mut v2, &mut v3]);
            for i in 0..n {
                prop_assert!((v0[i] - s0[i]).abs() <= 1e-9);
                prop_assert!((v1[i] - s1[i]).abs() <= 1e-9);
                prop_assert!((v2[i] - s2[i]).abs() <= 1e-9);
                prop_assert!((v3[i] - s3[i]).abs() <= 1e-9);
            }

            let mut sub_s = vec![0.0; n];
            let mut sub_v = vec![0.0; n];
            compute_sub_slice_scalar(&s0, &s1, &mut sub_s);
            compute_sub_slice_with_level(level, &s0, &s1, &mut sub_v);

            let mut hist_s = vec![0.0; n];
            let mut hist_v = vec![0.0; n];
            compute_macd_hist_scalar(&sub_s, &s2, &mut hist_s);
            compute_macd_hist_with_level(level, &sub_s, &s2, &mut hist_v);

            let mut j_s = vec![0.0; n];
            let mut j_v = vec![0.0; n];
            compute_kdj_j_scalar(&s0, &s1, &mut j_s);
            compute_kdj_j_with_level(level, &s0, &s1, &mut j_v);

            for i in 0..n {
                prop_assert!((sub_v[i] - sub_s[i]).abs() <= 1e-10);
                prop_assert!((hist_v[i] - hist_s[i]).abs() <= 1e-10);
                prop_assert!((j_v[i] - j_s[i]).abs() <= 1e-9);
            }
        }
    }

    #[test]
    fn prop_lod_aggregate_simd_matches_scalar(
        len in 1usize..=100,
    ) {
        let pts = make_synthetic_points(len, 1_700_000_000_000, 60_000);
        let mut store = CandleStore::default();
        store.seed_points(pts);
        let scalar = lod_aggregate_ohlcv_scalar(
            store.open(),
            store.high(),
            store.low(),
            store.close(),
            store.volume(),
            0,
            len,
        );
        for level in [active_simd_level(), Level::baseline()] {
            let simd = lod_aggregate_ohlcv_with_level(
                level,
                store.open(),
                store.high(),
                store.low(),
                store.close(),
                store.volume(),
                0,
                len,
            );
            prop_assert_eq!(simd.open, scalar.open);
            prop_assert_eq!(simd.close, scalar.close);
            prop_assert_eq!(simd.high, scalar.high);
            prop_assert_eq!(simd.low, scalar.low);
            prop_assert!((simd.volume - scalar.volume).abs() <= 1e-6);
        }
    }

    #[test]
    fn prop_pane_y_scale_and_pan_semantics(
        lo in -5000.0f64..5000.0f64,
        span in 1.0f64..5000.0f64,
        dy in -320.0f32..320.0f32,
        pan_dy in -200.0f32..200.0f32,
    ) {
        let hi = lo + span;
        let mid = 0.5 * (lo + hi);

        let mut vp = ChartViewport::default();
        prop_assert!(vp.scale_pane_y(PaneId::Vol, (0.0, span), dy));
        let (vlo, vhi) = vp.y_manual_for(PaneId::Vol).unwrap();
        prop_assert_eq!(vlo, 0.0);
        prop_assert!(vhi > 0.0 && vhi.is_finite());
        prop_assert!(!vp.pan_pane_y(PaneId::Vol, (vlo, vhi), pan_dy, 120.0));
        prop_assert_eq!(vp.y_manual_for(PaneId::Vol), Some((vlo, vhi)));

        for pane in [PaneId::Main, PaneId::Macd, PaneId::Rsi, PaneId::Kdj] {
            let mut p_vp = ChartViewport::default();
            prop_assert!(p_vp.scale_pane_y(pane, (lo, hi), dy));
            let (nlo, nhi) = p_vp.y_manual_for(pane).unwrap();
            prop_assert!(nlo < nhi);
            let nmid = 0.5 * (nlo + nhi);
            prop_assert!((nmid - mid).abs() <= 1e-6 * (1.0 + mid.abs()));
            if dy > 1.0 {
                prop_assert!(nhi - nlo > span);
            } else if dy < -1.0 {
                prop_assert!(nhi - nlo < span);
            }

            prop_assert!(p_vp.pan_pane_y(pane, (nlo, nhi), pan_dy, 200.0));
            let (plo, phi) = p_vp.y_manual_for(pane).unwrap();
            prop_assert!(((phi - plo) - (nhi - nlo)).abs() <= 1e-6 * (1.0 + (nhi - nlo).abs()));
        }
    }

    #[test]
    fn prop_subplot_value_badge_collision_avoidance_and_offscreen_culling(
        pane_h in 24.0f32..260.0f32,
        ys in prop::collection::vec(-40.0f32..300.0f32, 0..=8),
    ) {
        let candidates: Vec<SubplotBadgeCandidate> = ys
            .iter()
            .enumerate()
            .map(|(i, &y)| SubplotBadgeCandidate {
                y_raw: y,
                label: SmolStr::new(format!("V{i}")),
                bg: Color::rgb8(40, 180, 120),
                fg: Color::WHITE,
            })
            .collect();

        let resolved = resolve_subplot_badges(&candidates, pane_h);
        let half = SUB_BADGE_HEIGHT * 0.5;
        for badge in &resolved {
            prop_assert!(badge.y_raw >= 0.0 && badge.y_raw <= pane_h);
            prop_assert!(badge.y_placed - half >= 2.0 - 1e-3);
            prop_assert!(badge.y_placed + half <= pane_h - 2.0 + 1e-3);
        }
        for pair in resolved.windows(2) {
            prop_assert!(
                pair[1].y_placed - pair[0].y_placed >= SUB_BADGE_SLOT_H - 1e-3,
                "badges overlapped: {} vs {}",
                pair[0].y_placed,
                pair[1].y_placed
            );
        }
    }

    #[test]
    fn prop_right_offset_bounds_and_two_bar_visibility_invariant(
        len in 1usize..=20_000,
        plot_w in 20.0f32..=3840.0,
        step_px in MIN_STEP_PX..=MAX_STEP_PX,
        raw_offset in -25_000.0f64..=25_000.0,
    ) {
        let mut vp = ChartViewport {
            step_px,
            right_offset: raw_offset,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        let min_ro = vp.min_right_offset(len, plot_w);
        let max_ro = vp.max_right_offset(len, plot_w);
        prop_assert!(min_ro <= 1e-9);
        prop_assert!(max_ro >= -1e-9);
        prop_assert!(min_ro <= max_ro + 1e-9);

        vp.clamp(len, plot_w);
        prop_assert!(vp.right_offset >= min_ro - 1e-9);
        prop_assert!(vp.right_offset <= max_ro + 1e-9);

        let vis = vp.visible_range(len, plot_w);
        prop_assert!(vis.data_start < vis.data_end);
        prop_assert!(vis.data_end <= len);
        let cap = f64::from(plot_w) / f64::from(step_px);
        let expected_min_bars = (MIN_VISIBLE_BARS.min(len as f64).min(cap.floor())).max(1.0) as usize;
        prop_assert!(
            vis.data_end - vis.data_start >= expected_min_bars,
            "visible bars {} < expected {} (len={len}, plot_w={plot_w}, step={step_px}, ro={})",
            vis.data_end - vis.data_start,
            expected_min_bars,
            vp.right_offset
        );

        if len >= 2 && cap >= 2.0 {
            let mut at_left_limit = vp;
            at_left_limit.right_offset = max_ro;
            let left_vis = at_left_limit.visible_range(len, plot_w);
            prop_assert_eq!(left_vis.data_start, len - 2);
            prop_assert_eq!(left_vis.data_end, len);
            let proj_l = at_left_limit.x_projection(len, plot_w);
            prop_assert!((proj_l.slot_to_x_f64((len - 2) as i64) - 0.5 * f64::from(step_px)).abs() <= 1e-6);
            prop_assert!((proj_l.slot_to_x_f64((len - 1) as i64) - 1.5 * f64::from(step_px)).abs() <= 1e-6);

            let mut at_right_limit = vp;
            at_right_limit.right_offset = min_ro;
            let right_vis = at_right_limit.visible_range(len, plot_w);
            prop_assert_eq!(right_vis.data_start, 0);
            prop_assert_eq!(right_vis.data_end, 2);
            let proj_r = at_right_limit.x_projection(len, plot_w);
            prop_assert!((proj_r.slot_to_x_f64(0) - (f64::from(plot_w) - 1.5 * f64::from(step_px))).abs() <= 1e-6);
            prop_assert!((proj_r.slot_to_x_f64(1) - (f64::from(plot_w) - 0.5 * f64::from(step_px))).abs() <= 1e-6);
        }
    }

    #[test]
    fn prop_x_projection_roundtrip_and_strict_monotonicity(
        len in 1usize..=20_000,
        plot_w in 80.0f32..=2560.0,
        step_px in MIN_STEP_PX..=MAX_STEP_PX,
        offset_frac in 0.0f64..=1.0,
        slot_delta in -200i64..=200,
    ) {
        let mut vp = ChartViewport {
            step_px,
            right_offset: DEFAULT_RIGHT_OFFSET,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        let lo = vp.min_right_offset(len, plot_w);
        let hi = vp.max_right_offset(len, plot_w);
        vp.right_offset = lo + (hi - lo) * offset_frac;
        let proj = vp.x_projection(len, plot_w);
        let vis = vp.visible_range(len, plot_w);
        let base_slot = (vis.slot_start + vis.slot_end) / 2 + slot_delta;
        let x0_f64 = proj.slot_to_x_f64(base_slot);
        let x1_f64 = proj.slot_to_x_f64(base_slot + 1);
        prop_assert!((x1_f64 - x0_f64 - f64::from(step_px)).abs() <= 1e-8);
        let x0 = proj.slot_to_x(base_slot);
        let x1 = proj.slot_to_x(base_slot + 1);
        prop_assert!((x1 - x0 - step_px).abs() <= 1e-2);
        prop_assert_eq!(proj.x_to_slot(x0), base_slot);
        let expected_idx = (base_slot >= 0 && (base_slot as usize) < len).then_some(base_slot as usize);
        prop_assert_eq!(proj.x_to_index(x0, len), expected_idx);
    }

    #[test]
    fn prop_resize_preserves_right_anchor_step_and_two_bar_clamp(
        len in 2usize..=2_000,
        step_px in 2.0f32..=32.0,
        old_w in 120.0f32..=2400.0,
        new_w in 80.0f32..=2400.0,
        offset_frac in 0.0f64..=1.0,
    ) {
        let mut vp = ChartViewport {
            step_px,
            right_offset: DEFAULT_RIGHT_OFFSET,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        let lo = vp.min_right_offset(len, old_w);
        let hi = vp.max_right_offset(len, old_w);
        let initial_ro = lo + (hi - lo) * offset_frac;
        vp.right_offset = initial_ro;

        let dist_before = f64::from(old_w) - vp.x_projection(len, old_w).slot_to_x_f64((len - 1) as i64);
        let new_lo = vp.min_right_offset(len, new_w);
        let new_hi = vp.max_right_offset(len, new_w);
        let fits_unclamped = initial_ro >= new_lo && initial_ro <= new_hi;

        vp.on_resize(len, new_w);
        prop_assert_eq!(vp.step_px, step_px);

        if fits_unclamped {
            prop_assert!((vp.right_offset - initial_ro).abs() <= 1e-9);
            let dist_after = f64::from(new_w) - vp.x_projection(len, new_w).slot_to_x_f64((len - 1) as i64);
            prop_assert!((dist_after - dist_before).abs() <= 1e-6);
        } else {
            prop_assert!((vp.right_offset - initial_ro.clamp(new_lo, new_hi)).abs() <= 1e-9);
        }

        let vis = vp.visible_range(len, new_w);
        let min_vis = (MIN_VISIBLE_BARS.min(len as f64).min((f64::from(new_w) / f64::from(step_px)).floor())).max(1.0) as usize;
        prop_assert!(vis.data_end - vis.data_start >= min_vis);
    }

    #[test]
    fn prop_wheel_zoom_and_xaxis_drag_zoom_semantics(
        len in 50usize..=1_000,
        plot_w in 300.0f32..=1600.0,
        start_step in 4.0f32..=24.0,
        start_ro in -30.0f64..=20.0,
        anchor_frac in 0.15f32..=0.85,
        drag_left_px in 20.0f32..=180.0,
        drag_right_px in 20.0f32..=120.0,
    ) {
        let mut vp_w = ChartViewport {
            step_px: start_step,
            right_offset: start_ro,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        vp_w.clamp(len, plot_w);
        let anchor_x = plot_w * anchor_frac;
        let slot_before = vp_w.x_projection(len, plot_w).x_to_slot_f64(anchor_x);
        if vp_w.zoom_at(1.0, anchor_x, len, plot_w) {
            let min_ro = vp_w.min_right_offset(len, plot_w);
            let max_ro = vp_w.max_right_offset(len, plot_w);
            if vp_w.right_offset > min_ro + 1e-2 && vp_w.right_offset < max_ro - 1e-2 {
                let slot_after = vp_w.x_projection(len, plot_w).x_to_slot_f64(anchor_x);
                prop_assert!((slot_after - slot_before).abs() <= 1e-6);
            }
        }

        let start_local_x = plot_w * 0.5;
        let mut vp_left = ChartViewport {
            step_px: start_step,
            right_offset: start_ro,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        vp_left.clamp(len, plot_w);
        let ro_init = vp_left.right_offset;
        let slot_grabbed = vp_left.x_projection(len, plot_w).x_to_slot_f64(start_local_x);
        let curr_left = start_local_x - drag_left_px;
        let changed_l = vp_left.zoom_from_axis_drag(
            start_step,
            ro_init,
            start_local_x,
            curr_left,
            len,
            plot_w,
        );
        prop_assert!(changed_l);
        prop_assert!(vp_left.step_px > start_step);
        let l_min = vp_left.min_right_offset(len, plot_w);
        let l_max = vp_left.max_right_offset(len, plot_w);
        if ro_init >= l_min && ro_init <= l_max {
            prop_assert!((vp_left.right_offset - ro_init).abs() <= 1e-9);
            if vp_left.step_px < MAX_STEP_PX - 1e-2 {
                let slot_now = vp_left.x_projection(len, plot_w).x_to_slot_f64(curr_left);
                prop_assert!((slot_now - slot_grabbed).abs() <= 1e-3);
            }
        }

        let mut vp_right = ChartViewport {
            step_px: start_step,
            right_offset: ro_init,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        let curr_right = (start_local_x + drag_right_px).min(plot_w - 10.0);
        if curr_right > start_local_x + 5.0 {
            let changed_r = vp_right.zoom_from_axis_drag(
                start_step,
                ro_init,
                start_local_x,
                curr_right,
                len,
                plot_w,
            );
            prop_assert!(changed_r);
            prop_assert!(vp_right.step_px < start_step);
        }
    }
}

#[test]
fn simd_handles_all_edge_lengths_up_to_20k() {
    let pts = make_synthetic_points(MAX_CANDLES, 1_700_000_000_000, 60_000);
    let mut store = CandleStore::default();
    store.seed_points(pts);
    for len in [
        0usize,
        1,
        2,
        3,
        4,
        5,
        7,
        8,
        9,
        15,
        16,
        17,
        63,
        64,
        65,
        1023,
        MAX_CANDLES,
    ] {
        let slice = &store.close()[..len];
        assert_eq!(simd_kernels::min_max_f64(slice), min_max_f64_scalar(slice));
        assert_eq!(simd_kernels::max_f64(slice), max_f64_scalar(slice));
    }
}

#[test]
fn store_block_index_matches_brute_force_across_mutations() {
    let pts = make_synthetic_points(520, 1_700_000_000_000, 60_000);
    let mut store = CandleStore::default();
    store.seed_points(pts);
    store.ensure_ln_cache();

    let last = store.latest_point().expect("last");
    let expanded = CandlePoint {
        high: last.high + 50.0,
        low: (last.low - 20.0).max(0.1),
        volume: last.volume + 5000.0,
        close: last.close + 10.0,
        ..last
    };
    let out1 = store.upsert_live_point(expanded);
    assert!(out1.tail_only && !out1.appended_new_bar);

    let shrunk = make_candle(
        last.timestamp,
        last.open,
        last.open + 0.1,
        last.open - 0.1,
        last.open,
        1.0,
        true,
    );
    let out2 = store.upsert_live(shrunk, false);
    assert!(out2.changed && out2.tail_only && !out2.appended_new_bar);

    let appended = CandlePoint {
        timestamp: last.timestamp + 60_000,
        open: last.close,
        high: last.close + 3.0,
        low: (last.close - 2.0).max(0.2),
        close: last.close + 1.5,
        volume: 777.0,
    };
    let out3 = store.upsert_live_point(appended);
    assert!(out3.tail_only && out3.appended_new_bar);

    for (s, e) in [
        (0, 1),
        (0, 64),
        (10, 200),
        (63, 65),
        (64, 521),
        (450, 521),
        (0, 521),
    ] {
        let (got_lo, got_hi) = store.range_price_extrema(s, e).expect("extrema");
        let exp_lo = store.low()[s..e]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let exp_hi = store.high()[s..e]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        assert_approx(got_lo, exp_lo, 1e-12);
        assert_approx(got_hi, exp_hi, 1e-12);

        let got_vol = store.range_max_volume(s, e);
        let exp_vol = store.volume()[s..e].iter().copied().fold(0.0f64, f64::max);
        assert_approx(got_vol, exp_vol, 1e-12);

        let (ln_lo, ln_hi) = store.range_ln_extrema(s, e).expect("ln extrema");
        assert_approx(ln_lo, exp_lo.ln(), 1e-12);
        assert_approx(ln_hi, exp_hi.ln(), 1e-12);
    }

    assert_approx(
        store.ln_close()[store.len() - 1],
        appended.close.ln(),
        1e-12,
    );
}

#[test]
fn indicators_incremental_tail_matches_full_recompute_within_1e9() {
    let mut cfg = CandlestickIndicatorConfig::default();
    cfg.ma.enabled = true;
    cfg.ema.enabled = true;
    cfg.ema.lines = vec![
        widget_candlestick::IndicatorLineConfig::new(1, 0),
        widget_candlestick::IndicatorLineConfig::new(5, 1),
        widget_candlestick::IndicatorLineConfig::new(12, 2),
        widget_candlestick::IndicatorLineConfig::new(26, 3),
        widget_candlestick::IndicatorLineConfig::new(50, 4),
    ];
    cfg.macd.enabled = true;
    cfg.rsi.enabled = true;
    cfg.kdj.enabled = true;
    cfg.kdj.period = 9;
    cfg.sanitize();

    let base_pts = make_synthetic_points(80, 1_700_000_000_000, 60_000);
    let mut store = CandleStore::default();
    store.seed_points(base_pts);

    let mut inc = IndicatorEngine::default();
    inc.recompute_all(&store, &cfg);

    let mut full = IndicatorEngine::default();

    for step in 0..60 {
        let last = store.latest_point().expect("last");
        let is_new_bar = step % 3 == 0;
        let next_pt = if is_new_bar {
            let open = last.close;
            let close = (open + ((step as f64) * 0.7).sin() * 4.0).max(1.0);
            CandlePoint {
                timestamp: last.timestamp + 60_000,
                open,
                high: open.max(close) + 1.8,
                low: (open.min(close) - 1.4).max(0.5),
                close,
                volume: 120.0 + (step as f64) * 5.0,
            }
        } else {
            let close = (last.close + ((step as f64) * 1.3).cos() * 2.5).max(1.0);
            CandlePoint {
                high: last.high.max(close + 0.5),
                low: last.low.min((close - 0.5).max(0.5)),
                close,
                volume: last.volume + 33.0,
                ..last
            }
        };

        let outcome = store.upsert_live_point(next_pt);
        assert!(outcome.tail_only);
        inc.update_tail(&store, &cfg, outcome.appended_new_bar);
        full.recompute_all(&store, &cfg);

        for (a, b) in inc.ma.iter().zip(full.ma.iter()) {
            assert_eq!(a.values.len(), b.values.len());
            for (x, y) in a.values.iter().zip(b.values.iter()) {
                assert_approx(*x, *y, 1e-9);
            }
        }
        for (a, b) in inc.ema.iter().zip(full.ema.iter()) {
            assert_eq!(a.values.len(), b.values.len());
            for (x, y) in a.values.iter().zip(b.values.iter()) {
                assert_approx(*x, *y, 1e-9);
            }
        }
        let (im, fm) = (inc.macd.as_ref().unwrap(), full.macd.as_ref().unwrap());
        for i in 0..store.len() {
            assert_approx(im.dif[i], fm.dif[i], 1e-9);
            assert_approx(im.dea[i], fm.dea[i], 1e-9);
            assert_approx(im.hist[i], fm.hist[i], 1e-9);
        }
        for (a, b) in inc.rsi.iter().zip(full.rsi.iter()) {
            assert_eq!(a.values.len(), b.values.len());
            for (x, y) in a.values.iter().zip(b.values.iter()) {
                assert_approx(*x, *y, 1e-9);
            }
        }
        let (ik, fk) = (inc.kdj.as_ref().unwrap(), full.kdj.as_ref().unwrap());
        for i in 0..store.len() {
            assert_approx(ik.k[i], fk.k[i], 1e-9);
            assert_approx(ik.d[i], fk.d[i], 1e-9);
            assert_approx(ik.j[i], fk.j[i], 1e-9);
        }
    }
}

#[test]
fn indicators_edge_period_1_and_period_500_match_incremental() {
    let mut cfg = CandlestickIndicatorConfig::default();
    cfg.ma.lines = vec![
        widget_candlestick::IndicatorLineConfig::new(1, 0),
        widget_candlestick::IndicatorLineConfig::new(500, 1),
    ];
    cfg.rsi.enabled = true;
    cfg.rsi.lines = vec![widget_candlestick::IndicatorLineConfig::new(1, 0)];
    cfg.kdj.enabled = true;
    cfg.kdj.period = 1;
    cfg.sanitize();

    let mut store = CandleStore::default();
    store.seed_points(make_synthetic_points(505, 1_700_000_000_000, 60_000));
    let mut inc = IndicatorEngine::default();
    inc.recompute_all(&store, &cfg);

    let last = store.latest_point().unwrap();
    let out = store.upsert_live_point(CandlePoint {
        timestamp: last.timestamp + 60_000,
        open: last.close,
        high: last.close + 5.0,
        low: (last.close - 5.0).max(0.5),
        close: last.close + 2.0,
        volume: 999.0,
    });
    inc.update_tail(&store, &cfg, out.appended_new_bar);

    let mut full = IndicatorEngine::default();
    full.recompute_all(&store, &cfg);

    for i in 0..store.len() {
        assert_approx(inc.ma[0].values[i], full.ma[0].values[i], 1e-9);
        assert_approx(inc.ma[1].values[i], full.ma[1].values[i], 1e-9);
        assert_approx(inc.rsi[0].values[i], full.rsi[0].values[i], 1e-9);
        assert_approx(
            inc.kdj.as_ref().unwrap().k[i],
            full.kdj.as_ref().unwrap().k[i],
            1e-9,
        );
    }
}

#[test]
fn pane_weights_and_subplot_order_sanitize_and_move_skipping_disabled() {
    let mut weights = PaneWeights {
        main: 0,
        vol: PANE_WEIGHT_MAX + 500,
        macd: SUB_WEIGHT_DEFAULT,
        rsi: 10,
        kdj: MAIN_WEIGHT_DEFAULT,
    };
    weights.sanitize();
    assert_eq!(weights.main, PANE_WEIGHT_MIN);
    assert_eq!(weights.vol, PANE_WEIGHT_MAX);
    assert_eq!(weights.rsi, PANE_WEIGHT_MIN);

    let mut order = SubplotOrder([
        IndicatorKind::Ma,
        IndicatorKind::Rsi,
        IndicatorKind::Rsi,
        IndicatorKind::Ema,
    ]);
    order.sanitize();
    assert_eq!(
        order.0,
        [
            IndicatorKind::Rsi,
            IndicatorKind::Vol,
            IndicatorKind::Macd,
            IndicatorKind::Kdj,
        ]
    );

    let mut ind = CandlestickIndicatorConfig::default();
    ind.vol.enabled = true;
    ind.macd.enabled = false;
    ind.rsi.enabled = true;
    ind.kdj.enabled = false;
    let mut default_order = SubplotOrder::default();
    assert!(!default_order.move_enabled(&ind, IndicatorKind::Vol, -1));
    assert!(!default_order.move_enabled(&ind, IndicatorKind::Rsi, 1));
    assert!(default_order.move_enabled(&ind, IndicatorKind::Rsi, -1));
    let (subs, count) = default_order.enabled_subplots(&ind);
    assert_eq!(count, 2);
    assert_eq!(&subs[..2], &[IndicatorKind::Rsi, IndicatorKind::Vol]);
    assert!(default_order.move_enabled(&ind, IndicatorKind::Rsi, 1));
    let (subs2, _) = default_order.enabled_subplots(&ind);
    assert_eq!(&subs2[..2], &[IndicatorKind::Vol, IndicatorKind::Rsi]);

    let tab_cfg = CandlestickTabConfig {
        subplot_order: default_order,
        pane_weights: weights,
        ..Default::default()
    };
    let json = serde_json::to_string(&tab_cfg).expect("serialize tab config");
    let decoded: CandlestickTabConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, tab_cfg);
}

#[test]
fn allocate_panes_exact_sum_min_heights_and_adjacent_resize_invariance() {
    let all_panes = PaneId::ALL;
    for stack_h in [120.0f32, 320.0, 600.0, 950.0, 1440.0] {
        for count in 1..=all_panes.len() {
            let layout = allocate_panes(stack_h, &all_panes[..count], PaneWeights::default());
            assert_eq!(layout.count, count);
            assert_eq!(layout.divider_count, count - 1);
            let sum_h: f32 = layout.active_panes().iter().map(|r| r.height).sum();
            let gaps = PANE_GAP_PX * (layout.divider_count as f32);
            assert!((sum_h + gaps - stack_h).abs() <= 1e-2);
            for i in 0..layout.divider_count {
                let d = layout.dividers[i];
                assert_eq!(d.upper_pane, all_panes[i]);
                assert_eq!(d.lower_pane, all_panes[i + 1]);
                assert!((d.y - (layout.panes[i].bottom() + PANE_GAP_PX * 0.5)).abs() <= 1e-3);
            }
        }
    }

    let stack_h = 800.0f32;
    let mut weights = PaneWeights::default();
    let initial = allocate_panes(stack_h, &all_panes, weights);
    let usable_h = stack_h - PANE_GAP_PX * 4.0;
    let mins = effective_min_heights(usable_h, &all_panes);
    let start_upper_h = initial.panes[1].height;
    let start_lower_h = initial.panes[2].height;
    let start_upper_w = weights.get(PaneId::Vol);
    let start_lower_w = weights.get(PaneId::Macd);

    for dy in [-45.0f32, -18.0, 22.0, 50.0] {
        let mut w = weights;
        let changed = resize_adjacent_pane_weights(
            &mut w,
            PaneId::Vol,
            PaneId::Macd,
            start_upper_h,
            start_lower_h,
            start_upper_w,
            start_lower_w,
            dy,
            mins[1],
            mins[2],
        );
        assert!(changed);
        assert_eq!(
            w.get(PaneId::Vol) + w.get(PaneId::Macd),
            start_upper_w + start_lower_w
        );
        let next = allocate_panes(stack_h, &all_panes, w);
        assert_eq!(next.panes[0].height, initial.panes[0].height);
        assert_eq!(next.panes[0].top, initial.panes[0].top);
        assert_eq!(next.panes[3].height, initial.panes[3].height);
        assert_eq!(next.panes[3].top, initial.panes[3].top);
        assert_eq!(next.panes[4].height, initial.panes[4].height);
        assert_eq!(next.panes[4].top, initial.panes[4].top);
        assert!(
            ((next.panes[1].height + next.panes[2].height) - (start_upper_h + start_lower_h)).abs()
                <= 1e-3
        );
    }
    weights.sanitize();
}

#[test]
fn nice_scale_ticks_across_linear_percent_log_and_tight_subplot_zoom() {
    let lin = YTransform::new(
        PriceScaleMode::Linear,
        60_123.4,
        64_987.6,
        60_500.0,
        40.0,
        360.0,
        false,
    );
    let lin_ticks = lin.nice_ticks(PaneId::Main, 420.0, 2);
    assert!(lin_ticks.len() >= 3);
    for pair in lin_ticks.windows(2) {
        assert!(pair[1].y - pair[0].y >= 18.0);
    }

    let pct = YTransform::new(
        PriceScaleMode::Percent,
        98.0,
        107.0,
        100.0,
        40.0,
        360.0,
        false,
    );
    let pct_ticks = pct.nice_ticks(PaneId::Main, 420.0, 2);
    assert!(pct_ticks.len() >= 3);
    assert!(pct_ticks.iter().all(|t| t.label.ends_with('%')));

    let log_narrow = YTransform::new(
        PriceScaleMode::Log,
        100.0f64.ln(),
        180.0f64.ln(),
        100.0,
        40.0,
        360.0,
        false,
    );
    assert!(log_narrow.nice_ticks(PaneId::Main, 420.0, 2).len() >= 3);

    let log_wide = YTransform::new(
        PriceScaleMode::Log,
        1.0f64.ln(),
        10_000.0f64.ln(),
        100.0,
        40.0,
        360.0,
        false,
    );
    assert!(log_wide.nice_ticks(PaneId::Main, 420.0, 2).len() >= 3);

    let vol = YTransform::new(
        PriceScaleMode::Linear,
        0.0,
        15_000.0,
        1.0,
        20.0,
        100.0,
        false,
    );
    let vol_ticks = vol.nice_ticks(PaneId::Vol, 124.0, 2);
    assert!(vol_ticks.len() >= 2);
    assert!(vol_ticks.iter().all(|t| t.domain >= 0.0));

    let rsi_tight = YTransform::new(PriceScaleMode::Linear, 48.0, 52.0, 1.0, 20.0, 110.0, false);
    let rsi_ticks = rsi_tight.nice_ticks(PaneId::Rsi, 134.0, 2);
    assert!(rsi_ticks.len() >= 2);
    assert!(
        rsi_ticks
            .iter()
            .all(|t| t.domain >= 47.0 && t.domain <= 53.0)
    );

    let kdj_high = YTransform::new(
        PriceScaleMode::Linear,
        110.0,
        130.0,
        1.0,
        20.0,
        110.0,
        false,
    );
    let kdj_ticks = kdj_high.nice_ticks(PaneId::Kdj, 134.0, 2);
    assert!(kdj_ticks.len() >= 2);
}

#[test]
fn selective_dirty_panes_and_badge_overflow_capping() {
    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.vol.enabled = true;
    cfg.indicator.macd.enabled = true;
    cfg.indicator.rsi.enabled = true;
    cfg.indicator.kdj.enabled = true;
    cfg.sanitize();

    let mut store = CandleStore::default();
    store.seed_points(make_synthetic_points(120, 1_700_000_000_000, 60_000));
    let mut engine = IndicatorEngine::default();
    engine.recompute_all(&store, &cfg.indicator);
    let vp = ChartViewport::default();
    let theme = Theme::dark();
    let mut scratch = SceneScratch::default();

    let single = build_chart_panes_scene(
        &mut store,
        &engine,
        &cfg,
        &vp,
        900.0,
        700.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::single(PaneId::Rsi),
        false,
        None,
        &mut scratch,
    );
    assert_eq!(single.rebuilt_panes, 1);
    assert!(single.x_ticks.is_none());
    let rsi_slot = single.layout.slot_of(PaneId::Rsi).expect("rsi slot");
    for (slot, scene) in single.pane_scenes.iter().enumerate() {
        assert_eq!(scene.is_some(), slot == rsi_slot);
    }

    let pair = build_chart_panes_scene(
        &mut store,
        &engine,
        &cfg,
        &vp,
        900.0,
        700.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::pair(PaneId::Vol, PaneId::Macd),
        false,
        None,
        &mut scratch,
    );
    assert_eq!(pair.rebuilt_panes, 2);
    let vol_slot = pair.layout.slot_of(PaneId::Vol).expect("vol slot");
    let macd_slot = pair.layout.slot_of(PaneId::Macd).expect("macd slot");
    for (slot, scene) in pair.pane_scenes.iter().enumerate() {
        assert_eq!(scene.is_some(), slot == vol_slot || slot == macd_slot);
    }

    let clustered: Vec<SubplotBadgeCandidate> = (0..6)
        .map(|i| SubplotBadgeCandidate {
            y_raw: 20.0,
            label: SmolStr::new(format!("R{i}")),
            bg: Color::rgb8(100, 120, 220),
            fg: Color::WHITE,
        })
        .collect();
    let capped = resolve_subplot_badges(&clustered, 40.0);
    assert_eq!(capped.len(), 2);
    assert!(capped[1].y_placed - capped[0].y_placed >= SUB_BADGE_SLOT_H - 1e-3);
}

#[test]
fn coordinate_transforms_lod_conservation_and_time_axis_parsing() {
    for mode in PriceScaleMode::ALL {
        let (dmin, dmax) = if mode == PriceScaleMode::Log {
            (10.0f64.ln(), 500.0f64.ln())
        } else {
            (10.0, 500.0)
        };
        let tr = YTransform::new(mode, dmin, dmax, 100.0, 20.0, 400.0, false);
        for price in [15.0, 100.0, 250.0, 480.0] {
            let y = tr.price_to_y(price);
            let round = tr.y_to_price(y);
            assert_approx(round, price, 1e-2);
        }
        if mode == PriceScaleMode::Percent {
            assert!(tr.format_price_label(110.0, 2).ends_with('%'));
        }
    }

    let pts = make_synthetic_points(4_000, 1_700_000_000_000, 60_000);
    let mut store = CandleStore::default();
    store.seed_points(pts);
    let vp = ChartViewport {
        step_px: 1.0,
        right_offset: DEFAULT_RIGHT_OFFSET,
        x_custom_zoom: true,
        y_manual: PaneYManual::default(),
    };
    let vis = vp.visible_range(store.len(), 800.0);
    let mut lod = Vec::new();
    build_lod_bars(&store, &vp, 800.0, vis.data_start, vis.data_end, &mut lod);
    assert!(!lod.is_empty() && lod.len() <= 450);
    assert_eq!(lod.first().unwrap().agg.open, store.open()[vis.data_start]);
    assert_eq!(
        lod.last().unwrap().agg.close,
        store.close()[vis.data_end - 1]
    );
    let lod_hi = lod
        .iter()
        .map(|b| b.agg.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let lod_lo = lod.iter().map(|b| b.agg.low).fold(f64::INFINITY, f64::min);
    let (exact_lo, exact_hi) = store
        .range_price_extrema(vis.data_start, vis.data_end)
        .unwrap();
    assert_approx(lod_hi, exact_hi, 1e-12);
    assert_approx(lod_lo, exact_lo, 1e-12);

    let mut cfg = CandlestickTabConfig::default();
    assert_eq!(cfg.time_zone, ChartTimeZone::Local);
    cfg.indicator.set_enabled(IndicatorKind::Vol, true);
    cfg.indicator.set_enabled(IndicatorKind::Macd, true);
    cfg.indicator.set_enabled(IndicatorKind::Rsi, true);
    cfg.indicator.set_enabled(IndicatorKind::Kdj, true);
    let (panes, count) = cfg.active_panes();
    let layout = allocate_panes(600.0, &panes[..count], cfg.pane_weights);
    assert_eq!(layout.count, 5);
    assert_eq!(layout.divider_count, 4);
    assert!(layout.panes[0].height >= 150.0);

    for hours in [-8i8, 0, 8] {
        let off = UtcOffset::from_hms(hours, 0, 0).unwrap();
        let ts = 1_735_689_600_000i64;
        let (d, t) = format_date_time_inputs(ts, off);
        assert_eq!(parse_go_to_datetime(&d, &t, off), Some(ts));
    }
    assert_eq!(
        parse_go_to_datetime("2026-02-30", "12:00", UtcOffset::UTC),
        None
    );
    assert_eq!(
        parse_go_to_datetime("2026-01-10", "25:00", UtcOffset::UTC),
        None
    );
    assert_eq!(
        parse_go_to_datetime("invalid", "00:00", UtcOffset::UTC),
        None
    );
    let _ = resolve_utc_offset(ChartTimeZone::Local);

    assert_eq!(
        format_close_countdown_at(1_000_000, TimeFrame::Minute1, 1_015_000).as_str(),
        "00:45"
    );
    assert_eq!(
        format_close_countdown_at(1_000_000, TimeFrame::Hour2, 1_000_000).as_str(),
        "02:00:00"
    );
    assert_eq!(
        format_close_countdown_at(1_000_000, TimeFrame::Day2, 1_000_000).as_str(),
        "2d 00h"
    );
    assert_eq!(
        format_close_countdown_at(1_000_000, TimeFrame::Minute1, 1_059_500).as_str(),
        "00:00"
    );
    assert_eq!(
        format_close_countdown_at(1_000_000, TimeFrame::Minute1, 1_060_000).as_str(),
        "00:00"
    );
    assert_eq!(
        format_close_countdown_at(1_000_000, TimeFrame::Minute1, 1_070_000).as_str(),
        "00:00"
    );
}

#[test]
fn store_live_ticker_fusion_updates_tail_and_respects_bar_bounds() {
    let mut store = CandleStore::default();
    assert!(
        store
            .apply_live_ticker_price(100.0, 1_700_000_000_000, 60_000)
            .is_none()
    );

    let pts = make_synthetic_points(10, 1_700_000_000_000, 60_000);
    store.seed_points(pts);
    let last = store.latest_point().unwrap();

    assert!(
        store
            .apply_live_ticker_price(last.close + 5.0, last.timestamp - 1, 60_000)
            .is_none()
    );
    assert!(
        store
            .apply_live_ticker_price(last.close + 5.0, last.timestamp + 60_000, 60_000)
            .is_none()
    );
    assert!(
        store
            .apply_live_ticker_price(last.close, last.timestamp + 5_000, 60_000)
            .is_none()
    );

    let hi_tick = last.high + 12.5;
    let out = store
        .apply_live_ticker_price(hi_tick, last.timestamp + 10_000, 60_000)
        .expect("ticker update applied");
    assert!(!out.appended_new_bar);
    assert!(out.tail_only);
    let updated = store.latest_point().unwrap();
    assert_approx(updated.close, hi_tick, 1e-12);
    assert_approx(updated.high, hi_tick, 1e-12);
    assert_approx(updated.low, last.low, 1e-12);

    let lo_tick = (last.low - 8.25).max(1.0);
    let out2 = store
        .apply_live_ticker_price(lo_tick, last.timestamp + 20_000, 60_000)
        .expect("low ticker applied");
    assert!(out2.tail_only);
    let updated2 = store.latest_point().unwrap();
    assert_approx(updated2.close, lo_tick, 1e-12);
    assert_approx(updated2.low, lo_tick, 1e-12);
    assert_approx(updated2.high, hi_tick, 1e-12);
}

#[test]
fn store_fusion_locks_closed_bars_and_rejects_stale_unclosed_reversions() {
    let t0 = 1_797_085_020_000i64;
    let t1 = t0 + 60_000;
    let mut store = CandleStore::default();
    store.merge_initial_history(vec![
        make_candle(
            t0 - 60_000,
            48023.6,
            48062.6,
            48013.9,
            48029.0,
            23329.5,
            true,
        ),
        make_candle(t0, 48029.0, 48029.0, 48021.2, 48021.3, 437.67, false),
    ]);

    assert!(
        store
            .apply_live_ticker_price(48017.6, t0 + 4_272, 60_000)
            .is_some()
    );
    assert!(
        store
            .apply_live_ticker_price(48017.5, t0 + 4_568, 60_000)
            .is_some()
    );
    assert!(
        store
            .apply_live_ticker_price(48025.0, t0 + 4_100, 60_000)
            .is_none()
    );

    let stale_unclosed = store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48021.2, 48021.2, 463.59, false),
        true,
    );
    assert!(stale_unclosed.changed);
    let p = store.latest_point().unwrap();
    assert_approx(p.close, 48017.5, 1e-9);
    assert_approx(p.low, 48017.5, 1e-9);
    assert_approx(p.volume, 463.59, 1e-9);

    let smaller_vol = store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48021.2, 48021.3, 400.0, false),
        true,
    );
    assert!(!smaller_vol.changed);

    let newer_candle = store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48017.2, 48017.2, 725.27, false),
        true,
    );
    assert!(newer_candle.changed);
    let p2 = store.latest_point().unwrap();
    assert_approx(p2.close, 48017.2, 1e-9);
    assert_approx(p2.low, 48017.2, 1e-9);

    store.clear_active_ticker();
    let after_ticker_end = store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48017.2, 48019.0, 750.0, false),
        false,
    );
    assert!(after_ticker_end.changed);
    assert_approx(store.latest_point().unwrap().close, 48019.0, 1e-9);

    let next_bar = store.upsert_live(
        make_candle(t1, 48020.5, 48022.0, 48020.0, 48021.0, 12.0, false),
        false,
    );
    assert!(next_bar.changed && next_bar.appended_new_bar);

    let stale_prev_unclosed = store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48018.0, 48018.0, 740.0, false),
        false,
    );
    assert!(!stale_prev_unclosed.changed);

    let delayed_confirm = store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48017.2, 48020.5, 810.0, true),
        false,
    );
    assert!(delayed_confirm.changed && !delayed_confirm.tail_only);
    let prev_final = store.point_at(store.len() - 2).unwrap();
    assert_approx(prev_final.close, 48020.5, 1e-9);
    assert_approx(prev_final.volume, 810.0, 1e-9);

    let rejected_after_confirm = store.upsert_live(
        make_candle(t0, 48029.0, 48030.0, 48010.0, 48012.0, 999.0, false),
        false,
    );
    assert!(!rejected_after_confirm.changed);
    assert_approx(
        store.point_at(store.len() - 2).unwrap().close,
        48020.5,
        1e-9,
    );

    let closed_tail = store.upsert_live(
        make_candle(t1, 48020.5, 48025.0, 48020.0, 48024.0, 50.0, true),
        true,
    );
    assert!(closed_tail.changed);
    assert!(
        store
            .apply_live_ticker_price(48030.0, t1 + 10_000, 60_000)
            .is_none()
    );

    let mut merge_store = CandleStore::default();
    merge_store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48020.0, 48021.0, 100.0, false),
        false,
    );
    merge_store.merge_initial_history(vec![
        make_candle(t0, 48029.0, 48035.0, 48015.0, 48031.0, 900.0, true),
        make_candle(t1, 48031.0, 48032.0, 48030.0, 48031.5, 50.0, true),
    ]);
    assert_approx(merge_store.point_at(0).unwrap().close, 48031.0, 1e-9);
    let replayed_buffered = merge_store.upsert_live(
        make_candle(t0, 48029.0, 48029.0, 48020.0, 48021.0, 100.0, false),
        false,
    );
    assert!(!replayed_buffered.changed);
    assert!(
        merge_store
            .apply_live_ticker_price(48033.0, t1 + 5_000, 60_000)
            .is_some()
    );
    assert_approx(merge_store.latest_point().unwrap().close, 48033.0, 1e-9);

    let full_caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let candle_only = CapabilitySet::EMPTY.with(CapabilityId::Candlesticks);
    assert!(supports_live_ticker_fusion(
        VenueId::Okx,
        full_caps,
        Adjustment::None
    ));
    assert!(supports_live_ticker_fusion(
        VenueId::Binance,
        full_caps,
        Adjustment::None
    ));
    assert!(!supports_live_ticker_fusion(
        VenueId::Hyperliquid,
        full_caps,
        Adjustment::None
    ));
    assert!(!supports_live_ticker_fusion(
        VenueId::Longbridge,
        full_caps,
        Adjustment::None
    ));
    assert!(!supports_live_ticker_fusion(
        VenueId::Okx,
        full_caps,
        Adjustment::Forward
    ));
    assert!(!supports_live_ticker_fusion(
        VenueId::Okx,
        candle_only,
        Adjustment::None
    ));
}

#[test]
fn viewport_live_new_bar_follow_and_history_lock() {
    let plot_w = 1000.0f32;
    let len = 200usize;

    for start_ro in [0.0f64, DEFAULT_RIGHT_OFFSET, 42.0] {
        let mut vp = ChartViewport {
            step_px: 10.0,
            right_offset: start_ro,
            x_custom_zoom: false,
            y_manual: PaneYManual::default(),
        };
        let last_x_before = vp.index_to_x(len - 1, len, plot_w);
        vp.on_new_bar_appended(len + 1, plot_w);
        assert_approx(vp.right_offset, start_ro, 1e-9);
        let new_last_x = vp.index_to_x(len, len + 1, plot_w);
        assert_approx(f64::from(new_last_x), f64::from(last_x_before), 1e-3);
        let prev_last_x = vp.index_to_x(len - 1, len + 1, plot_w);
        assert_approx(
            f64::from(prev_last_x),
            f64::from(last_x_before - vp.step_px),
            1e-3,
        );
    }

    let mut vp_hist = ChartViewport {
        step_px: 10.0,
        right_offset: -25.0,
        x_custom_zoom: false,
        y_manual: PaneYManual::default(),
    };
    let anchor_idx = 120usize;
    let anchor_x_before = vp_hist.index_to_x(anchor_idx, len, plot_w);
    vp_hist.on_new_bar_appended(len + 1, plot_w);
    assert_approx(vp_hist.right_offset, -26.0, 1e-9);
    let anchor_x_after = vp_hist.index_to_x(anchor_idx, len + 1, plot_w);
    assert_approx(f64::from(anchor_x_after), f64::from(anchor_x_before), 1e-3);
}

#[test]
fn blank_space_projected_ticks_free_crosshair_and_strict_auto_y() {
    let tf = TimeFrame::Minute1;
    let tf_ms = timeframe_millis(tf);
    let base_ts = 1_700_000_000_000i64;
    let mut pts = make_synthetic_points(100, base_ts, tf_ms);
    for pt in pts.iter_mut().take(98) {
        pt.open = 100.0;
        pt.high = 105.0;
        pt.low = 95.0;
        pt.close = 100.0;
    }
    pts[97].high = 9_999.0;
    pts[97].low = 1.0;
    pts[98] = CandlePoint {
        timestamp: base_ts + 98 * tf_ms,
        open: 200.0,
        high: 210.0,
        low: 195.0,
        close: 205.0,
        volume: 500.0,
    };
    pts[99] = CandlePoint {
        timestamp: base_ts + 99 * tf_ms,
        open: 205.0,
        high: 215.0,
        low: 200.0,
        close: 212.0,
        volume: 600.0,
    };

    let mut store = CandleStore::default();
    store.seed_points(pts);
    let mut cfg = CandlestickTabConfig::default();
    cfg.indicator.ma.enabled = false;
    cfg.indicator.ema.enabled = false;
    cfg.indicator.vol.enabled = true;
    cfg.sanitize();
    let mut engine = IndicatorEngine::default();
    engine.recompute_all(&store, &cfg.indicator);

    let plot_w = 1000.0f32;
    let mut vp = ChartViewport {
        step_px: 10.0,
        right_offset: 500.0,
        x_custom_zoom: false,
        y_manual: PaneYManual::default(),
    };
    vp.clamp(store.len(), plot_w);
    assert_approx(vp.right_offset, 98.0, 1e-9);

    let theme = Theme::dark();
    let mut scratch = SceneScratch::default();
    let out = build_chart_panes_scene(
        &mut store,
        &engine,
        &cfg,
        &vp,
        plot_w,
        600.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::ALL,
        true,
        None,
        &mut scratch,
    );
    assert_eq!(out.visible_start, 98);
    assert_eq!(out.visible_end, 100);

    let main_scene = out.pane_scenes[0].as_ref().expect("main scene");
    assert!(
        main_scene.transform.domain_max < 250.0,
        "offscreen spike at index 97 must not pollute strict auto-Y: max={}",
        main_scene.transform.domain_max
    );
    assert!(
        main_scene.transform.domain_min > 170.0,
        "offscreen low spike at index 97 must not pollute strict auto-Y: min={}",
        main_scene.transform.domain_min
    );
    assert_approx(main_scene.transform.percent_base, 200.0, 1e-9);

    let x_ticks = out.x_ticks.as_ref().expect("x ticks");
    assert!(
        x_ticks.len() >= 5,
        "projected future ticks must span the right blank area: got {}",
        x_ticks.len()
    );
    let last_bar_x = vp.index_to_x(99, store.len(), plot_w);
    assert!(x_ticks.iter().any(|t| t.x > last_bar_x + 300.0));
    for pair in x_ticks.windows(2) {
        assert!(pair[1].x > pair[0].x + 100.0);
    }

    let hover_x = 655.0f32;
    let ch = evaluate_crosshair(
        0,
        PaneId::Main,
        LogicalPoint::new(px(hover_x), px(120.0)),
        plot_w,
        out.layout.panes[0].height,
        &store,
        &vp,
        &main_scene.transform,
        tf,
        UtcOffset::UTC,
        2,
    )
    .expect("blank-space crosshair");
    assert_eq!(ch.snapped_index, None);
    assert!(ch.snapped_bar_slot > 99);
    assert!((ch.snapped_x - hover_x).abs() <= vp.step_px * 0.5 + 1e-2);
    let expected_ts = slot_timestamp(store.timestamps(), ch.snapped_bar_slot, tf_ms).unwrap();
    assert_eq!(
        expected_ts,
        store.latest_timestamp().unwrap() + (ch.snapped_bar_slot - 99) * tf_ms
    );
    assert_eq!(
        ch.x_label,
        widget_candlestick::time_axis::format_hover_timestamp(expected_ts, tf, UtcOffset::UTC)
    );
}

#[test]
fn viewport_reset_jump_to_latest_and_center_on_latest_bar() {
    let len = 150usize;
    let plot_w = 1000.0f32;
    let mut vp = ChartViewport::default();
    assert_eq!(vp.step_px, DEFAULT_STEP_PX);
    assert_eq!(vp.right_offset, DEFAULT_RIGHT_OFFSET);

    vp.center_on_index(len - 1, len, plot_w);
    let centered_x = vp.index_to_x(len - 1, len, plot_w);
    assert_approx(f64::from(centered_x), f64::from(plot_w * 0.5), 1e-2);

    vp.jump_to_latest(len, plot_w);
    assert_approx(vp.right_offset, DEFAULT_RIGHT_OFFSET, 1e-9);

    vp.zoom_at(1.0, 300.0, len, plot_w);
    assert!(vp.has_custom_x());
    vp.reset_x(len, plot_w);
    assert!(!vp.has_custom_x());
    assert_eq!(vp.step_px, DEFAULT_STEP_PX);
    assert_approx(vp.right_offset, DEFAULT_RIGHT_OFFSET, 1e-9);

    let mut narrow_vp = ChartViewport::default();
    narrow_vp.jump_to_latest(len, 40.0);
    assert!(narrow_vp.right_offset <= narrow_vp.max_right_offset(len, 40.0) + 1e-9);
}

#[test]
fn viewport_index_visibility_and_store_live_latest_index() {
    let len = 100usize;
    let plot_w = 500.0f32;
    let mut vp = ChartViewport::default();
    assert!(!vp.is_index_in_viewport(0, 0, plot_w));
    assert!(!vp.is_index_in_viewport(len, len, plot_w));
    assert!(!vp.is_index_in_viewport(len - 1, len, 1.0));
    assert!(vp.is_index_in_viewport(len - 1, len, plot_w));

    vp.right_offset = 0.0;
    assert!(vp.is_index_in_viewport(len - 1, len, plot_w));
    vp.right_offset = -0.5;
    assert!(vp.is_index_in_viewport(len - 1, len, plot_w));
    vp.right_offset = -0.84;
    assert!(vp.is_index_in_viewport(len - 1, len, plot_w));
    vp.right_offset = -0.85;
    assert!(!vp.is_index_in_viewport(len - 1, len, plot_w));
    vp.right_offset = -5.0;
    assert!(!vp.is_index_in_viewport(len - 1, len, plot_w));

    vp.right_offset = vp.max_right_offset(len, plot_w);
    assert!(vp.is_index_in_viewport(len - 1, len, plot_w));
    assert!(!vp.is_index_in_viewport(0, len, plot_w));

    let base_ts = 1_700_000_000_000i64;
    let step_ms = 60_000i64;
    let mut store = CandleStore::default();
    assert_eq!(store.live_latest_index(), None);

    let live_candles: Vec<Candle> = (0..100)
        .map(|i| {
            let ts = base_ts + i as i64 * step_ms;
            make_candle(ts, 100.0, 105.0, 95.0, 102.0, 10.0, i < 99)
        })
        .collect();
    store.merge_initial_history(live_candles);
    assert_eq!(store.live_latest_index(), Some(99));

    let old_window: Vec<Candle> = (0..50)
        .map(|i| {
            let ts = base_ts - (500 - i as i64) * step_ms;
            make_candle(ts, 90.0, 95.0, 85.0, 92.0, 10.0, true)
        })
        .collect();
    store.replace_with_historical_window(old_window, base_ts - 475 * step_ms);
    assert_eq!(store.live_latest_index(), None);

    let overlapping_window: Vec<Candle> = (50..100)
        .map(|i| {
            let ts = base_ts + i as i64 * step_ms;
            make_candle(ts, 100.0, 105.0, 95.0, 102.0, 10.0, i < 99)
        })
        .collect();
    store.replace_with_historical_window(overlapping_window, base_ts + 80 * step_ms);
    assert_eq!(store.live_latest_index(), Some(49));

    store.record_live_timestamp(base_ts + 100 * step_ms);
    assert_eq!(store.live_latest_index(), None);
}

fn make_test_lang(locale: Locale) -> LanguageState {
    let mut reactive = ReactiveRuntime::new();
    let catalog = i18n_locales::embedded();
    LanguageState::new(&mut reactive, Translate::new(catalog, locale))
}

#[allow(clippy::too_many_arguments)]
fn make_test_ticker(
    listing: ListingKey,
    open: &str,
    last: &str,
    high: Option<&str>,
    low: Option<&str>,
    volume: &str,
    quote_volume: Option<&str>,
    monotonic_id: Option<i64>,
) -> Ticker {
    Ticker {
        listing,
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
        monotonic_id,
        open: parse_decimal(open).unwrap(),
        high: high.map(|v| parse_decimal(v).unwrap()),
        low: low.map(|v| parse_decimal(v).unwrap()),
        last: parse_decimal(last).unwrap(),
        volume: parse_decimal(volume).unwrap(),
        quote_volume: quote_volume.map(|v| parse_decimal(v).unwrap()),
        mark_price: None,
        index_price: None,
    }
}

#[test]
fn toolbar_ticker_state_direction_monotonic_and_warm_restore() {
    let listing = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let mut state = TickerState::default();
    assert!(state.last_ticker().is_none());
    assert_eq!(state.price_direction(), TickerDirection::Flat);

    assert!(state.apply_ticker(make_test_ticker(
        listing.clone(),
        "60000",
        "61000",
        Some("62000"),
        Some("59000"),
        "123.45",
        Some("7500000"),
        Some(10),
    )));
    assert_eq!(state.price_direction(), TickerDirection::Flat);

    assert!(state.apply_ticker(make_test_ticker(
        listing.clone(),
        "60000",
        "61250.5",
        Some("62000"),
        Some("59000"),
        "124.0",
        Some("7550000"),
        Some(11),
    )));
    assert_eq!(state.price_direction(), TickerDirection::Up);

    assert!(!state.apply_ticker(make_test_ticker(
        listing.clone(),
        "60000",
        "58000",
        Some("62000"),
        Some("58000"),
        "120.0",
        Some("7000000"),
        Some(9),
    )));
    assert_eq!(state.price_direction(), TickerDirection::Up);
    assert_eq!(
        state.last_ticker().unwrap().last,
        parse_decimal("61250.5").unwrap()
    );

    assert!(state.apply_ticker(make_test_ticker(
        listing.clone(),
        "60000",
        "61250.5",
        Some("62000"),
        Some("59000"),
        "130.0",
        Some("7900000"),
        Some(12),
    )));
    assert_eq!(state.price_direction(), TickerDirection::Flat);

    assert!(state.apply_ticker(make_test_ticker(
        listing.clone(),
        "60000",
        "61100",
        Some("62000"),
        Some("59000"),
        "131.0",
        Some("7950000"),
        Some(13),
    )));
    assert_eq!(state.price_direction(), TickerDirection::Down);

    let saved = state.last_ticker().unwrap().clone();
    state.clear();
    assert!(state.last_ticker().is_none());
    assert_eq!(state.price_direction(), TickerDirection::Flat);

    state.restore_warm(saved);
    assert_eq!(state.price_direction(), TickerDirection::Flat);
    assert_eq!(
        state.last_ticker().unwrap().last,
        parse_decimal("61100").unwrap()
    );

    let mut mono = Some(5);
    assert!(!accept_monotonic(&mut mono, Some(4)));
    assert!(accept_monotonic(&mut mono, Some(5)));
    assert!(accept_monotonic(&mut mono, Some(8)));
    assert_eq!(mono, Some(8));
    assert!(accept_monotonic(&mut mono, None));
}

#[test]
fn toolbar_decimal_formatting_compact_and_full_precision() {
    assert_eq!(
        format_full_decimal_grouped(parse_decimal("0").unwrap(), 8),
        "0"
    );
    assert_eq!(
        format_full_decimal_grouped(parse_decimal("-0.000").unwrap(), 8),
        "0"
    );
    assert_eq!(
        format_full_decimal_grouped(parse_decimal("45678900").unwrap(), 8),
        "45,678,900"
    );
    assert_eq!(
        format_full_decimal_grouped(parse_decimal("12345.67800000").unwrap(), 8),
        "12,345.678"
    );
    assert_eq!(
        format_full_decimal_grouped(parse_decimal("0.00045000").unwrap(), 8),
        "0.00045"
    );
    assert_eq!(
        format_full_decimal_grouped(parse_decimal("845231900.123456789").unwrap(), 8),
        "845,231,900.12345679"
    );

    assert_eq!(
        format_compact_quantity(parse_decimal("0.0456").unwrap()),
        "0.0456"
    );
    assert_eq!(
        format_compact_quantity(parse_decimal("12345.678").unwrap()),
        "12.35K"
    );
    assert_eq!(
        format_compact_quantity(parse_decimal("845231900.12").unwrap()),
        "845.23M"
    );
    assert_eq!(
        format_compact_quantity(parse_decimal("2500000000").unwrap()),
        "2.50B"
    );

    assert_eq!(
        format_price_decimal(parse_decimal("68888.8").unwrap(), 2),
        "68,888.80"
    );
    assert_eq!(
        format_price_decimal(parse_decimal("68888.875").unwrap(), 2),
        "68,888.875"
    );

    let (dir_up, chg_up, pct_up) = format_change_and_percent(
        parse_decimal("105").unwrap(),
        parse_decimal("100").unwrap(),
        2,
    );
    assert_eq!(dir_up, TickerDirection::Up);
    assert_eq!(chg_up, "+5.00");
    assert_eq!(pct_up, "+5.00%");

    let (dir_down, chg_down, pct_down) = format_change_and_percent(
        parse_decimal("95").unwrap(),
        parse_decimal("100").unwrap(),
        2,
    );
    assert_eq!(dir_down, TickerDirection::Down);
    assert_eq!(chg_down, "-5.00");
    assert_eq!(pct_down, "-5.00%");

    let (dir_flat, chg_flat, pct_flat) = format_change_and_percent(
        parse_decimal("100").unwrap(),
        parse_decimal("100").unwrap(),
        2,
    );
    assert_eq!(dir_flat, TickerDirection::Flat);
    assert_eq!(chg_flat, "0.00");
    assert_eq!(pct_flat, "0.00%");

    let (dir_zero_open, chg_zero_open, pct_zero_open) = format_change_and_percent(
        parse_decimal("100").unwrap(),
        parse_decimal("0").unwrap(),
        2,
    );
    assert_eq!(dir_zero_open, TickerDirection::Up);
    assert_eq!(chg_zero_open, "+100.00");
    assert_eq!(pct_zero_open, "--");
}

#[test]
fn toolbar_unit_resolution_and_rich_tooltip_spans_zh_and_en() {
    let zh = make_test_lang(Locale::ZhCn);
    let en = make_test_lang(Locale::En);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);

    let make_info =
        |route: VenueRoute, native: &str, instrument: Instrument, kind: QuantityKind| ListingInfo {
            key: instrument.listing_key(route),
            instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new(native),
            price_tick: parse_decimal("0.01").unwrap(),
            qty_step: parse_decimal("0.001").unwrap(),
            contract_size: None,
            quantity_kind: kind,
            capabilities: caps,
        };

    let btc_spot = make_info(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTCUSDT",
        Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        QuantityKind::BaseUnits,
    );
    let okx_swap = make_info(
        VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
        "BTC-USDT-SWAP",
        Instrument::Perpetual {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        },
        QuantityKind::Contracts,
    );
    let outcome = make_info(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        "YES",
        Instrument::Outcome {
            title: SmolStr::new_static("Test"),
            side: SmolStr::new_static("YES"),
            quote: SmolStr::new_static("USDC"),
            disambiguator: None,
        },
        QuantityKind::OutcomeShares,
    );
    let notional = make_info(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "ETHUSDT",
        Instrument::Spot {
            base: SmolStr::new_static("ETH"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        QuantityKind::QuoteNotional,
    );
    let us_stock = make_info(
        VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
        "NVDA.US",
        Instrument::Spot {
            base: SmolStr::new_static("NVDA"),
            quote: SmolStr::new_static("USD"),
            disambiguator: None,
        },
        QuantityKind::BaseUnits,
    );

    assert_eq!(resolve_base_volume_unit(&btc_spot, &zh), "BTC");
    assert_eq!(resolve_base_volume_unit(&okx_swap, &zh), "合约");
    assert_eq!(resolve_base_volume_unit(&okx_swap, &en), "Contracts");
    assert_eq!(resolve_base_volume_unit(&outcome, &zh), "结果代币");
    assert_eq!(resolve_base_volume_unit(&outcome, &en), "Outcome tokens");
    assert_eq!(resolve_base_volume_unit(&notional, &zh), "USDT");

    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        ..ThemeConfig::default()
    });
    let mut state = TickerState::default();
    state.apply_ticker(make_test_ticker(
        btc_spot.key.clone(),
        "67000",
        "68000",
        Some("69120.5"),
        Some("66400"),
        "12345.678",
        Some("845231900.12"),
        None,
    ));
    state.apply_ticker(make_test_ticker(
        btc_spot.key.clone(),
        "67000",
        "68888.88",
        Some("69120.5"),
        Some("66400"),
        "12345.678",
        Some("845231900.12"),
        None,
    ));

    let btc_meta_zh = TickerMeta::from_listing(&btc_spot, &zh);
    let btc_labels_zh = TickerLabels::resolve(&btc_meta_zh, &zh);
    let tip_a = build_item_tooltip(
        TickerSlot::Price,
        &state,
        &btc_meta_zh,
        &btc_labels_zh,
        theme.palette,
    )
    .expect("price tooltip");
    assert!(tip_a.tabular_nums);
    assert_eq!(
        tip_a.text.as_str(),
        "最新成交价：68,888.88\n24小时价差：+1,888.88\n24小时涨跌幅：+2.82%"
    );
    assert_eq!(tip_a.spans.len(), 3);
    assert_eq!(
        &tip_a.text[tip_a.spans[0].start..tip_a.spans[0].end],
        "68,888.88"
    );
    assert_eq!(tip_a.spans[0].color, Some(theme.palette.market_up));
    assert_eq!(
        &tip_a.text[tip_a.spans[1].start..tip_a.spans[1].end],
        "+1,888.88"
    );
    assert_eq!(tip_a.spans[1].color, Some(theme.palette.market_up));
    assert_eq!(
        &tip_a.text[tip_a.spans[2].start..tip_a.spans[2].end],
        "+2.82%"
    );
    assert_eq!(tip_a.spans[2].color, Some(theme.palette.market_up));

    assert_eq!(
        build_item_tooltip(
            TickerSlot::High,
            &state,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "24小时最高价：69,120.50"
    );
    assert_eq!(
        build_item_tooltip(
            TickerSlot::Low,
            &state,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "24小时最低价：66,400.00"
    );
    assert_eq!(
        build_item_tooltip(
            TickerSlot::BaseVolume,
            &state,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "24小时成交量（BTC）：12,345.678"
    );
    assert_eq!(
        build_item_tooltip(
            TickerSlot::QuoteVolume,
            &state,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "24小时成交量（USDT）：845,231,900.12"
    );

    let okx_meta_zh = TickerMeta::from_listing(&okx_swap, &zh);
    let okx_labels_zh = TickerLabels::resolve(&okx_meta_zh, &zh);
    assert_eq!(
        build_item_tooltip(
            TickerSlot::BaseVolume,
            &state,
            &okx_meta_zh,
            &okx_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "24小时成交量（合约）：12,345.678"
    );

    let us_meta_zh = TickerMeta::from_listing(&us_stock, &zh);
    let us_labels_zh = TickerLabels::resolve(&us_meta_zh, &zh);
    let mut us_state = TickerState::default();
    us_state.apply_ticker(make_test_ticker(
        us_stock.key.clone(),
        "135.00",
        "136.00",
        Some("137.20"),
        Some("133.50"),
        "45678900",
        Some("6123456789.50"),
        None,
    ));
    us_state.apply_ticker(make_test_ticker(
        us_stock.key.clone(),
        "135.00",
        "134.00",
        Some("137.20"),
        Some("133.50"),
        "45678900",
        Some("6123456789.50"),
        None,
    ));
    let us_tip_a = build_item_tooltip(
        TickerSlot::Price,
        &us_state,
        &us_meta_zh,
        &us_labels_zh,
        theme.palette,
    )
    .unwrap();
    assert_eq!(
        us_tip_a.text.as_str(),
        "最新成交价：134.00\n当日价差：-1.00\n当日涨跌幅：-0.74%"
    );
    assert_eq!(us_tip_a.spans[0].color, Some(theme.palette.market_down));
    assert_eq!(us_tip_a.spans[1].color, Some(theme.palette.market_down));
    assert_eq!(us_tip_a.spans[2].color, Some(theme.palette.market_down));
    assert_eq!(
        build_item_tooltip(
            TickerSlot::High,
            &us_state,
            &us_meta_zh,
            &us_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "当日最高价：137.20"
    );
    assert_eq!(
        build_item_tooltip(
            TickerSlot::BaseVolume,
            &us_state,
            &us_meta_zh,
            &us_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "当日成交量（NVDA）：45,678,900"
    );
    assert_eq!(
        build_item_tooltip(
            TickerSlot::QuoteVolume,
            &us_state,
            &us_meta_zh,
            &us_labels_zh,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "当日成交量（USD）：6,123,456,789.5"
    );

    let us_meta_en = TickerMeta::from_listing(&us_stock, &en);
    let us_labels_en = TickerLabels::resolve(&us_meta_en, &en);
    assert_eq!(
        build_item_tooltip(
            TickerSlot::Price,
            &us_state,
            &us_meta_en,
            &us_labels_en,
            theme.palette
        )
        .unwrap()
        .text
        .as_str(),
        "Last price: 134.00\nChange: -1.00\nChange %: -0.74%"
    );

    let empty_unit_meta = TickerMeta {
        is_us_session: false,
        price_decimals: 2,
        base_unit: SmolStr::new_static(""),
        quote_unit: SmolStr::new_static(""),
    };
    let empty_labels = TickerLabels::resolve(&empty_unit_meta, &zh);
    assert_eq!(empty_labels.base_volume_prefix.as_str(), "24小时成交量：");
    assert_eq!(empty_labels.quote_volume_prefix.as_str(), "24小时成交量：");

    let missing_fields_ticker = make_test_ticker(
        btc_spot.key.clone(),
        "100",
        "100",
        None,
        None,
        "50",
        None,
        None,
    );
    let mut partial = TickerState::default();
    partial.apply_ticker(missing_fields_ticker);
    assert!(
        build_item_tooltip(
            TickerSlot::High,
            &partial,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .is_none()
    );
    assert!(
        build_item_tooltip(
            TickerSlot::Low,
            &partial,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .is_none()
    );
    assert!(
        build_item_tooltip(
            TickerSlot::QuoteVolume,
            &partial,
            &btc_meta_zh,
            &btc_labels_zh,
            theme.palette
        )
        .is_none()
    );
}

#[test]
fn toolbar_ticker_capability_vs_candle_fusion_matrix() {
    let full_caps = CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::Tickers);
    let candle_only = CapabilitySet::EMPTY.with(CapabilityId::Candlesticks);

    assert!(supports_toolbar_ticker(full_caps));
    assert!(!supports_toolbar_ticker(candle_only));
    assert!(is_us_session_route(&VenueRoute::new_static(
        VenueId::Longbridge,
        LONGBRIDGE_US
    )));
    assert!(!is_us_session_route(&VenueRoute::new_static(
        VenueId::Binance,
        BINANCE_SPOT
    )));

    for venue in [
        VenueId::Binance,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Longbridge,
    ] {
        for adj in [Adjustment::None, Adjustment::Forward] {
            assert!(supports_toolbar_ticker(full_caps));
            let expected_fusion =
                matches!(venue, VenueId::Binance | VenueId::Okx) && matches!(adj, Adjustment::None);
            assert_eq!(
                supports_live_ticker_fusion(venue, full_caps, adj),
                expected_fusion
            );
        }
    }
}

#[test]
fn timeframe_label_formats_all_variants_in_en_and_zh_cn() {
    let en = make_test_lang(Locale::En);
    let zh = make_test_lang(Locale::ZhCn);
    let cases = [
        (TimeFrame::Second1, "1s", "1秒"),
        (TimeFrame::Minute1, "1m", "1分钟"),
        (TimeFrame::Minute2, "2m", "2分钟"),
        (TimeFrame::Minute3, "3m", "3分钟"),
        (TimeFrame::Minute5, "5m", "5分钟"),
        (TimeFrame::Minute10, "10m", "10分钟"),
        (TimeFrame::Minute15, "15m", "15分钟"),
        (TimeFrame::Minute20, "20m", "20分钟"),
        (TimeFrame::Minute30, "30m", "30分钟"),
        (TimeFrame::Minute45, "45m", "45分钟"),
        (TimeFrame::Hour1, "1H", "1小时"),
        (TimeFrame::Hour2, "2H", "2小时"),
        (TimeFrame::Hour3, "3H", "3小时"),
        (TimeFrame::Hour4, "4H", "4小时"),
        (TimeFrame::Hour6, "6H", "6小时"),
        (TimeFrame::Hour8, "8H", "8小时"),
        (TimeFrame::Hour12, "12H", "12小时"),
        (TimeFrame::Day1, "1D", "1天"),
        (TimeFrame::Day2, "2D", "2天"),
        (TimeFrame::Day3, "3D", "3天"),
        (TimeFrame::Week1, "1W", "1周"),
        (TimeFrame::Month1, "1M", "1月"),
        (TimeFrame::Month3, "3M", "3月"),
        (TimeFrame::Quarter1, "1Q", "1季度"),
        (TimeFrame::Year1, "1Y", "1年"),
    ];
    for (tf, expected_en, expected_zh) in cases {
        assert_eq!(timeframe_label(tf, &en).as_str(), expected_en);
        assert_eq!(timeframe_label(tf, &zh).as_str(), expected_zh);
    }
}

#[test]
fn chart_style_config_serde_and_defaults() {
    let default_cfg = CandlestickTabConfig::default();
    assert_eq!(default_cfg.chart_style, ChartStyle::Candles);
    assert_eq!(ChartStyle::ALL.len(), 5);

    let mut keys = std::collections::HashSet::new();
    let mut icons = std::collections::HashSet::new();
    let en = make_test_lang(Locale::En);
    let zh = make_test_lang(Locale::ZhCn);
    for style in ChartStyle::ALL {
        assert!(keys.insert(style.label_key()));
        assert!(icons.insert(style.icon()));
        assert_ne!(en.text(style.label_key()).as_str(), style.label_key());
        assert_ne!(zh.text(style.label_key()).as_str(), style.label_key());
        assert_eq!(
            style.uses_close_extrema(),
            matches!(style, ChartStyle::Line | ChartStyle::StepLine)
        );
        let cfg = CandlestickTabConfig {
            chart_style: style,
            ..CandlestickTabConfig::default()
        };
        let encoded = serde_json::to_string(&cfg).expect("serialize tab config");
        let decoded: CandlestickTabConfig =
            serde_json::from_str(&encoded).expect("deserialize tab config");
        assert_eq!(decoded.chart_style, style);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_store_close_extrema_and_ln_close_extrema_match_brute_force(
        count in 1usize..260usize,
        updates in prop::collection::vec(
            (50.0f64..500.0f64, any::<bool>()),
            1..24
        ),
        ranges in prop::collection::vec((0usize..260usize, 0usize..260usize), 1..16),
    ) {
        let mut pts = make_synthetic_points(count, 1_700_000_000_000, 60_000);
        for (i, p) in pts.iter_mut().enumerate() {
            p.high += 50.0 + (i % 7) as f64 * 10.0;
            p.low = (p.low - 40.0).max(1.0);
        }
        let mut store = CandleStore::default();
        store.seed_points(pts);

        let mut next_ts = store.latest_point().unwrap().timestamp;
        for (new_close, append_new) in updates {
            if append_new {
                next_ts += 60_000;
            }
            let open = if append_new {
                store.latest_point().unwrap().close
            } else {
                store.latest_point().unwrap().open
            };
            let high = open.max(new_close) + 12.0;
            let low = (open.min(new_close) - 12.0).max(0.5);
            let _ = store.upsert_live_point(CandlePoint {
                timestamp: next_ts,
                open,
                high,
                low,
                close: new_close,
                volume: 42.0,
            });
            let _ = store.apply_live_ticker_price(new_close * 1.001, next_ts + 500, 60_000);
        }

        let len = store.len();
        for (a, b) in ranges {
            let s = a % len;
            let e = ((b % len) + 1).max(s + 1).min(len);
            let got = store.range_close_extrema(s, e).expect("close extrema");
            let mut exp_min = f64::INFINITY;
            let mut exp_max = f64::NEG_INFINITY;
            for &c in &store.close()[s..e] {
                exp_min = exp_min.min(c);
                exp_max = exp_max.max(c);
            }
            prop_assert!((got.0 - exp_min).abs() < 1e-12);
            prop_assert!((got.1 - exp_max).abs() < 1e-12);

            let got_ln = store.range_ln_close_extrema(s, e).expect("ln close extrema");
            prop_assert!((got_ln.0 - exp_min.ln()).abs() < 1e-12);
            prop_assert!((got_ln.1 - exp_max.ln()).abs() < 1e-12);
        }
    }

    #[test]
    fn prop_live_bar_animator_zero_overshoot_ohlc_invariant_and_scale_invariance(
        scale_exp in -6i32..6i32,
        moves in prop::collection::vec((-0.25f64..0.25f64, 0.004f64..0.05f64), 2..10),
    ) {
        let base_price = 10.0f64.powi(scale_exp);
        let start_pt = CandlePoint {
            timestamp: 1_700_000_000_000,
            open: base_price,
            high: base_price * 1.02,
            low: base_price * 0.98,
            close: base_price,
            volume: 100.0,
        };
        let mut anim = LiveBarAnimator::default();
        let mut now_s = 1.0;
        anim.snap(start_pt, now_s);
        prop_assert!(!anim.is_active());

        let mut target = start_pt;
        let eps = base_price * 1e-9;
        for (rel_delta, step_dt) in moves {
            let prev_vis = anim.sample(target, now_s, false);
            let next_close = (target.close * (1.0 + rel_delta)).max(base_price * 0.1);
            target.close = next_close;
            target.high = target.high.max(target.open.max(next_close));
            target.low = target.low.min(target.open.min(next_close));
            anim.retarget(target, now_s, false);
            prop_assert!(anim.is_active());

            let lo_bound = prev_vis.close.min(target.close) - eps;
            let hi_bound = prev_vis.close.max(target.close) + eps;
            let mut prev_pulse = 1.01f32;

            for _ in 0..4 {
                now_s += step_dt;
                let v = anim.sample(target, now_s, false);
                prop_assert!(v.close.is_finite() && v.high.is_finite() && v.low.is_finite());
                prop_assert!(
                    v.low <= v.open.min(v.close) + eps && v.high >= v.open.max(v.close) - eps,
                    "OHLC invariant violated: open={} close={} high={} low={}",
                    v.open, v.close, v.high, v.low
                );
                prop_assert!(
                    v.close >= lo_bound && v.close <= hi_bound,
                    "overshoot detected: v.close={} outside [{}, {}]",
                    v.close, lo_bound, hi_bound
                );
                prop_assert!(v.glow_pulse >= 0.0 && v.glow_pulse <= prev_pulse + 1e-5);
                prev_pulse = v.glow_pulse;
            }
        }

        now_s += 0.5;
        let settled = anim.sample(target, now_s, false);
        prop_assert!(!anim.is_active());
        prop_assert_eq!(settled.glow_pulse, 0.0);
        prop_assert!((settled.close - target.close).abs() <= eps);
        prop_assert!((settled.high - target.high).abs() <= eps);
        prop_assert!((settled.low - target.low).abs() <= eps);

        let mut reduced = LiveBarAnimator::default();
        reduced.snap(start_pt, 1.0);
        reduced.retarget(target, 1.0, true);
        prop_assert!(!reduced.is_active());
        let snapped = reduced.sample(target, 1.0, true);
        prop_assert_eq!(snapped.close, target.close);
        prop_assert_eq!(snapped.glow_pulse, 0.0);

        let new_bar = CandlePoint {
            timestamp: 1_700_000_060_000,
            open: target.close,
            high: target.close * 1.08,
            low: target.close * 0.99,
            close: target.close * 1.05,
            volume: 10.0,
        };
        let mut nb_anim = LiveBarAnimator::default();
        nb_anim.snap(target, 2.0);
        nb_anim.start_new_bar(new_bar, 2.0, false);
        prop_assert!(nb_anim.is_active());
        let v0 = nb_anim.sample(new_bar, 2.0, false);
        prop_assert!((v0.close - new_bar.open).abs() <= eps);
        let v_mid = nb_anim.sample(new_bar, 2.05, false);
        prop_assert!(v_mid.close > new_bar.open && v_mid.close < new_bar.close + eps);
    }
}

#[test]
fn scene_all_five_chart_styles_semantics_glow_and_fast_path_equivalence() {
    let theme = Theme::dark();
    let up_col = theme.market_color(true);
    let down_col = theme.market_color(false);
    let accent_col = theme.palette.accent;

    let hollow_pts = vec![
        CandlePoint {
            timestamp: 1_700_000_000_000,
            open: 100.0,
            high: 112.0,
            low: 95.0,
            close: 105.0,
            volume: 10.0,
        },
        CandlePoint {
            timestamp: 1_700_000_060_000,
            open: 104.0,
            high: 118.0,
            low: 101.0,
            close: 110.0,
            volume: 10.0,
        },
        CandlePoint {
            timestamp: 1_700_000_120_000,
            open: 116.0,
            high: 119.0,
            low: 108.0,
            close: 112.0,
            volume: 10.0,
        },
        CandlePoint {
            timestamp: 1_700_000_180_000,
            open: 104.0,
            high: 115.0,
            low: 102.0,
            close: 108.0,
            volume: 10.0,
        },
        CandlePoint {
            timestamp: 1_700_000_240_000,
            open: 107.0,
            high: 110.0,
            low: 98.0,
            close: 102.0,
            volume: 10.0,
        },
        CandlePoint {
            timestamp: 1_700_000_300_000,
            open: 103.0,
            high: 114.0,
            low: 100.0,
            close: 109.0,
            volume: 10.0,
        },
    ];
    let mut store = CandleStore::default();
    store.seed_points(hollow_pts);
    let mut engine = IndicatorEngine::default();
    let mut cfg = CandlestickTabConfig {
        chart_style: ChartStyle::HollowCandles,
        ..CandlestickTabConfig::default()
    };
    cfg.indicator.vol.enabled = false;
    cfg.sanitize();
    engine.recompute_all(&store, &cfg.indicator);
    let vp = ChartViewport::default();
    let mut scratch = SceneScratch::default();

    let hollow_out = build_chart_panes_scene(
        &mut store,
        &engine,
        &cfg,
        &vp,
        800.0,
        400.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::ALL,
        true,
        None,
        &mut scratch,
    );
    let main_hollow = hollow_out.pane_scenes[0].as_ref().expect("main hollow");
    let base_bars = main_hollow
        .content
        .layers
        .iter()
        .find_map(|l| match l {
            ChartLayer::Bars(b) => Some(b),
            _ => None,
        })
        .expect("hollow base bars");
    assert_eq!(base_bars.len(), 5);
    assert_eq!(base_bars[0].style, BarStyle::Hollow);
    assert_eq!(base_bars[0].body_color, up_col);
    assert_eq!(base_bars[1].style, BarStyle::Hollow);
    assert_eq!(base_bars[1].body_color, up_col);
    assert_eq!(base_bars[2].style, BarStyle::Solid);
    assert_eq!(base_bars[2].body_color, up_col);
    assert_eq!(base_bars[3].style, BarStyle::Hollow);
    assert_eq!(base_bars[3].body_color, down_col);
    assert_eq!(base_bars[4].style, BarStyle::Solid);
    assert_eq!(base_bars[4].body_color, down_col);

    let live_hollow = main_hollow.live_content.as_ref().expect("live hollow");
    assert!(live_hollow.layers.iter().any(|l| matches!(
        l,
        ChartLayer::ActiveGlow(g) if matches!(g.shape, ActiveBarGlowShape::HollowCandle { .. }) && g.color == up_col
    )));
    assert!(
        !live_hollow
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Discs(_))),
        "hollow candle must not emit redundant close-edge disc"
    );

    let mut tall_wick_pts = make_synthetic_points(40, 1_700_000_000_000, 60_000);
    for p in &mut tall_wick_pts {
        p.open = 100.0;
        p.close = 101.0;
        p.high = 180.0;
        p.low = 40.0;
    }
    tall_wick_pts[39].close = 102.0;
    let mut wick_store = CandleStore::default();
    wick_store.seed_points(tall_wick_pts);
    engine.recompute_all(&wick_store, &cfg.indicator);

    let mut candle_cfg = cfg.clone();
    candle_cfg.chart_style = ChartStyle::Candles;
    let candle_out = build_chart_panes_scene(
        &mut wick_store,
        &engine,
        &candle_cfg,
        &vp,
        800.0,
        400.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::ALL,
        true,
        None,
        &mut scratch,
    );
    let candle_tr = candle_out.pane_scenes[0].as_ref().unwrap().transform;
    let candle_live = candle_out.pane_scenes[0]
        .as_ref()
        .unwrap()
        .live_content
        .as_ref()
        .unwrap();
    assert!(candle_live.layers.iter().any(|l| matches!(
        l,
        ChartLayer::ActiveGlow(g) if matches!(g.shape, ActiveBarGlowShape::SolidCandle { .. })
    )));
    assert!(
        !candle_live
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Discs(_))),
        "candles must not emit redundant close-edge disc"
    );

    let mut bars_cfg = cfg.clone();
    bars_cfg.chart_style = ChartStyle::Bars;
    let bars_out = build_chart_panes_scene(
        &mut wick_store,
        &engine,
        &bars_cfg,
        &vp,
        800.0,
        400.0,
        2,
        UtcOffset::UTC,
        &theme,
        DirtyPanes::ALL,
        true,
        None,
        &mut scratch,
    );
    let bars_main = bars_out.pane_scenes[0].as_ref().unwrap();
    let ohlc_bars = bars_main
        .content
        .layers
        .iter()
        .find_map(|l| match l {
            ChartLayer::Bars(b) => Some(b),
            _ => None,
        })
        .expect("ohlc base bars");
    assert!(ohlc_bars.iter().all(|b| b.style == BarStyle::Ohlc));
    assert!(
        bars_main
            .live_content
            .as_ref()
            .unwrap()
            .layers
            .iter()
            .any(|l| matches!(
                l,
                ChartLayer::ActiveGlow(g) if matches!(g.shape, ActiveBarGlowShape::OhlcBar { .. })
            ))
    );

    for line_style in [ChartStyle::Line, ChartStyle::StepLine] {
        let mut lcfg = cfg.clone();
        lcfg.chart_style = line_style;
        let lout = build_chart_panes_scene(
            &mut wick_store,
            &engine,
            &lcfg,
            &vp,
            800.0,
            400.0,
            2,
            UtcOffset::UTC,
            &theme,
            DirtyPanes::ALL,
            true,
            None,
            &mut scratch,
        );
        let lmain = lout.pane_scenes[0].as_ref().unwrap();
        assert!(
            lmain.transform.domain_max < candle_tr.domain_max - 40.0
                && lmain.transform.domain_min > candle_tr.domain_min + 30.0,
            "{line_style:?} must auto-scale from close extrema instead of tall wicks"
        );
        assert!(
            !lmain
                .content
                .layers
                .iter()
                .any(|l| matches!(l, ChartLayer::Mesh(_))),
            "{line_style:?} must be pure line with zero area fill"
        );
        let base_accent_line = lmain.content.layers.iter().find_map(|l| match l {
            ChartLayer::Polyline(pl) if pl.color == accent_col => Some(pl),
            _ => None,
        });
        assert!(base_accent_line.is_some());
        let llive = lmain.live_content.as_ref().unwrap();
        assert!(llive.layers.iter().any(|l| matches!(
            l,
            ChartLayer::ActiveGlow(g) if matches!(g.shape, ActiveBarGlowShape::SegmentTip { .. }) && g.color == accent_col
        )));
        assert!(llive.layers.iter().any(|l| matches!(
            l,
            ChartLayer::Discs(d) if d.len() == 1 && (d[0].radius - 2.5).abs() < 1e-4 && d[0].color == accent_col
        )));
        let dashed_price_line = llive.layers.iter().find_map(|l| match l {
            ChartLayer::Polyline(pl) if pl.dash.is_some() => Some(pl),
            _ => None,
        });
        assert!(dashed_price_line.is_some());
        assert_eq!(dashed_price_line.unwrap().color, up_col.with_opacity(0.65));
        assert!(lmain.last_price_marker.as_ref().unwrap().is_up);

        if line_style == ChartStyle::StepLine {
            let step_pts = &base_accent_line.unwrap().points;
            assert!(step_pts.len() >= 4);
            assert!(
                (step_pts[0].y.value() - step_pts[1].y.value()).abs() < 1e-4,
                "step line must form flat horizontal plateaus"
            );
            let live_accent_pl = llive
                .layers
                .iter()
                .find_map(|l| match l {
                    ChartLayer::Polyline(pl) if pl.color == accent_col => Some(pl),
                    _ => None,
                })
                .expect("step live segment");
            let x_last = vp.index_to_x(wick_store.len() - 1, wick_store.len(), 800.0);
            assert!(
                (live_accent_pl.points.last().unwrap().x.value() - x_last).abs() < 0.05,
                "step line final plateau must terminate at last bar center x"
            );
        }
    }

    let mut hist_store = CandleStore::default();
    hist_store.replace_with_historical_window(
        vec![
            make_candle(1_700_000_000_000, 100.0, 105.0, 95.0, 102.0, 10.0, true),
            make_candle(1_700_000_060_000, 102.0, 108.0, 100.0, 106.0, 10.0, true),
        ],
        1_700_000_060_000,
    );
    engine.recompute_all(&hist_store, &cfg.indicator);
    for style in ChartStyle::ALL {
        let mut hcfg = cfg.clone();
        hcfg.chart_style = style;
        let hout = build_chart_panes_scene(
            &mut hist_store,
            &engine,
            &hcfg,
            &vp,
            800.0,
            400.0,
            2,
            UtcOffset::UTC,
            &theme,
            DirtyPanes::ALL,
            true,
            None,
            &mut scratch,
        );
        let hmain = hout.pane_scenes[0].as_ref().unwrap();
        assert!(
            !hmain
                .live_content
                .as_ref()
                .unwrap()
                .layers
                .iter()
                .any(|l| matches!(l, ChartLayer::ActiveGlow(_))),
            "historical anchor mode must emit zero live glow for {style:?}"
        );
    }

    let mut big_pts = make_synthetic_points(MAX_CANDLES, 1_700_000_000_000, 60_000);
    let last_ref = big_pts[MAX_CANDLES - 1].close;
    big_pts[MAX_CANDLES - 10].high = last_ref + 80.0;
    big_pts[MAX_CANDLES - 10].close = last_ref + 60.0;
    big_pts[MAX_CANDLES - 8].low = (last_ref - 80.0).max(1.0);
    big_pts[MAX_CANDLES - 8].close = (last_ref - 60.0).max(1.0);
    let mut big_store = CandleStore::default();
    big_store.seed_points(big_pts);
    let mut big_cfg = CandlestickTabConfig::default();
    big_cfg.indicator.ma.enabled = true;
    big_cfg.indicator.ema.enabled = true;
    big_cfg.sanitize();
    engine.recompute_all(&big_store, &big_cfg.indicator);

    let vp_direct = ChartViewport::default();
    let vp_lod = ChartViewport {
        step_px: 1.0,
        right_offset: DEFAULT_RIGHT_OFFSET,
        x_custom_zoom: true,
        y_manual: PaneYManual::default(),
    };
    for &test_vp in &[&vp_direct, &vp_lod] {
        for style in ChartStyle::ALL {
            big_cfg.chart_style = style;
            let last = big_store.latest_point().unwrap();
            let base = build_chart_panes_scene(
                &mut big_store,
                &engine,
                &big_cfg,
                test_vp,
                900.0,
                500.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::ALL,
                true,
                Some(LiveBarVisual::settled(last)),
                &mut scratch,
            );
            let cache = base.main_base_cache.expect("main base cache");
            let in_range_vis = LiveBarVisual {
                open: last.open,
                high: last.high,
                low: last.low,
                close: (last.open + last.close) * 0.5,
                real_close: last.close,
                glow_pulse: 0.65,
            };
            let fast = try_build_main_live_fast_path(
                &cache,
                &big_store,
                &engine,
                &big_cfg,
                test_vp,
                in_range_vis,
                2,
                &theme,
            )
            .expect("in-range visual must take O(1) fast path");
            let full = build_chart_panes_scene(
                &mut big_store,
                &engine,
                &big_cfg,
                test_vp,
                900.0,
                500.0,
                2,
                UtcOffset::UTC,
                &theme,
                DirtyPanes::single(PaneId::Main),
                false,
                Some(in_range_vis),
                &mut scratch,
            );
            let full_main = full.pane_scenes[0].as_ref().unwrap();
            assert_eq!(
                fast.live_content.layers,
                full_main.live_content.as_ref().unwrap().layers,
                "fast path live layers must match full build for {style:?} lod={}",
                cache.lod_active
            );
            assert_eq!(fast.last_price_marker, full_main.last_price_marker);

            let breakout_vis = LiveBarVisual {
                open: last.open,
                high: last.high + 50_000.0,
                low: last.low,
                close: last.close + 50_000.0,
                real_close: last.close + 50_000.0,
                glow_pulse: 0.9,
            };
            assert!(
                try_build_main_live_fast_path(
                    &cache,
                    &big_store,
                    &engine,
                    &big_cfg,
                    test_vp,
                    breakout_vis,
                    2,
                    &theme,
                )
                .is_none(),
                "breakout visual in auto-Y mode must invalidate fast path for {style:?}"
            );
        }
    }
}
