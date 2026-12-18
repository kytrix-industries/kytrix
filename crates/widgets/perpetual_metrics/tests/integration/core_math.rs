use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::MarketError,
    market::{
        Candle, LongShortRatioPoint, OpenInterestPoint, StatisticsTimeFrame, TakerVolumePoint,
        TimeFrame,
    },
};
use proptest::prelude::*;
use time::UtcOffset;
use ui::{
    color::Color,
    math::{LogicalPoint, px},
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::{
    persistence::{VersionedWidgetConfig, WidgetConfig},
    services::LanguageState,
};
use widget_perpetual_metrics::{
    config::{
        DEFAULT_TIMEFRAME, LongShortRatioTabConfig, OpenInterestTabConfig, OpenInterestUnit,
        RatioViewMode, StatisticsViewMode, TIMEFRAMES, TakerVolumeTabConfig, TakerVolumeViewMode,
    },
    metrics::{
        common::{BaseSceneInput, MetricAux, MetricMode, SceneScratch, build_base_scene},
        long_short_ratio::build_equilibrium_split_mesh,
        open_interest::effective_unit,
    },
    model::{
        FETCH_LIMIT, MetricKind, StatisticsStore, align_candles_to_timestamps, format_axis_time,
        format_compact, format_countdown, format_full_time, format_ratio, format_share,
        format_signed_compact, format_signed_percent, normalize_long_short_ratio,
        normalize_open_interest, normalize_taker_volume, stats_timeframe_ms,
        stats_timeframe_to_candle_timeframe,
    },
    viewport::{DEFAULT_VISIBLE_BARS, MIN_VISIBLE_BARS, StatsViewport},
};

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.6}")).expect("decimal")
}

fn dec_str(s: &str) -> Decimal {
    parse_decimal(s).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("timestamp")
}

fn make_lang() -> LanguageState {
    let mut reactive = ReactiveRuntime::new();
    let store = i18n_locales::catalog::embedded();
    let translate = Translate::new(store, Locale::En);
    LanguageState::new(&mut reactive, translate)
}

fn make_candle(open_time_ms: i64, close: f64) -> Candle {
    Candle {
        open_time: ts(open_time_ms),
        open: dec(close),
        high: dec(close + 5.0),
        low: dec((close - 5.0).max(1.0)),
        close: dec(close),
        volume: dec(100.0),
        quote_volume: dec(100.0 * close),
        is_closed: true,
    }
}

#[test]
fn normalize_open_interest_sorts_dedups_filters_and_truncates() {
    let mut raw = Vec::new();
    raw.push(OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: dec(10.0),
        notional: Some(dec(1000.0)),
    });
    for i in 0..505 {
        let t = 1_700_000_000_000 + ((504 - i) as i64) * 300_000;
        raw.push(OpenInterestPoint {
            timestamp: ts(t),
            quantity: dec(100.0 + i as f64),
            notional: Some(dec(10_000.0 + i as f64 * 10.0)),
        });
    }
    let dup_ts = 1_700_000_000_000 + 504 * 300_000;
    raw.push(OpenInterestPoint {
        timestamp: ts(dup_ts),
        quantity: dec(9999.0),
        notional: Some(dec(99990.0)),
    });

    let store = normalize_open_interest(raw).expect("valid oi");
    assert_eq!(store.len(), FETCH_LIMIT);
    let StatisticsStore::OpenInterest(oi) = store.as_ref() else {
        panic!("expected OpenInterest store");
    };
    assert!(oi.timestamps.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(oi.timestamps[0], 1_700_000_000_000 + 5 * 300_000);
    assert_eq!(*oi.timestamps.last().unwrap(), dup_ts);
    assert!((*oi.qty_f64.last().unwrap() - 9999.0).abs() < 1e-6);
    assert!(oi.has_notional);
    assert_eq!(oi.qty_delta_f64[0], 0.0);
    assert_eq!(oi.notional_delta_f64[0], 0.0);
}

#[test]
fn normalize_rejects_negative_values_with_protocol_error() {
    let neg_oi_qty = vec![OpenInterestPoint {
        timestamp: ts(1_700_000_000_000),
        quantity: dec_str("-1.0"),
        notional: None,
    }];
    assert!(matches!(
        normalize_open_interest(neg_oi_qty),
        Err(MarketError::Protocol { .. })
    ));

    let neg_oi_notional = vec![OpenInterestPoint {
        timestamp: ts(1_700_000_000_000),
        quantity: dec_str("10.0"),
        notional: Some(dec_str("-5.0")),
    }];
    assert!(matches!(
        normalize_open_interest(neg_oi_notional),
        Err(MarketError::Protocol { .. })
    ));

    let neg_ratio = vec![LongShortRatioPoint {
        timestamp: ts(1_700_000_000_000),
        ratio: dec_str("-0.25"),
    }];
    assert!(matches!(
        normalize_long_short_ratio(neg_ratio),
        Err(MarketError::Protocol { .. })
    ));

    let neg_buy = vec![TakerVolumePoint {
        timestamp: ts(1_700_000_000_000),
        buy_volume: dec_str("-1.0"),
        sell_volume: dec_str("2.0"),
    }];
    assert!(matches!(
        normalize_taker_volume(neg_buy),
        Err(MarketError::Protocol { .. })
    ));

    let neg_sell = vec![TakerVolumePoint {
        timestamp: ts(1_700_000_000_000),
        buy_volume: dec_str("1.0"),
        sell_volume: dec_str("-2.0"),
    }];
    assert!(matches!(
        normalize_taker_volume(neg_sell),
        Err(MarketError::Protocol { .. })
    ));
}

#[test]
fn open_interest_deltas_and_range_change_match_naive() {
    let pts = vec![
        OpenInterestPoint {
            timestamp: ts(1_700_000_000_000),
            quantity: dec(100.0),
            notional: Some(dec(5_000_000.0)),
        },
        OpenInterestPoint {
            timestamp: ts(1_700_000_300_000),
            quantity: dec(125.0),
            notional: Some(dec(6_250_000.0)),
        },
        OpenInterestPoint {
            timestamp: ts(1_700_000_600_000),
            quantity: dec(110.0),
            notional: None,
        },
        OpenInterestPoint {
            timestamp: ts(1_700_000_900_000),
            quantity: dec(150.0),
            notional: Some(dec(7_500_000.0)),
        },
    ];
    let store = normalize_open_interest(pts).expect("oi");
    let StatisticsStore::OpenInterest(oi) = store.as_ref() else {
        panic!("expected OpenInterest");
    };
    assert!((oi.qty_delta_f64[0] - 0.0).abs() < 1e-9);
    assert!((oi.qty_delta_f64[1] - 25.0).abs() < 1e-9);
    assert!((oi.qty_delta_f64[2] - (-15.0)).abs() < 1e-9);
    assert!((oi.qty_delta_f64[3] - 40.0).abs() < 1e-9);
    assert!((oi.notional_delta_f64[1] - 1_250_000.0).abs() < 1e-4);
    assert!(oi.notional_delta_f64[2].is_nan());
    assert!(oi.notional_delta_f64[3].is_nan());

    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = SceneScratch::default();
    let mut vp = StatsViewport::default();
    vp.clamp(store.len());

    let scene_coin = build_base_scene(
        BaseSceneInput {
            metric: MetricKind::OpenInterest,
            mode: MetricMode::OpenInterest(OpenInterestUnit::Coin),
            store: &store,
            prices: None,
            meta: None,
            viewport: &vp,
            show_price_overlay: false,
            canvas_w: 800.0,
            canvas_h: 400.0,
            time_zone: UtcOffset::UTC,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    match scene_coin.aux {
        MetricAux::OpenInterest {
            unit,
            range_change_pct,
            ..
        } => {
            assert_eq!(unit, OpenInterestUnit::Coin);
            let pct = range_change_pct.expect("range change pct");
            assert!((pct - 50.0).abs() < 1e-6);
        }
        other => panic!("unexpected aux: {other:?}"),
    }

    assert_eq!(
        effective_unit(OpenInterestUnit::Usd, false),
        OpenInterestUnit::Coin
    );
    assert_eq!(
        effective_unit(OpenInterestUnit::Usd, true),
        OpenInterestUnit::Usd
    );
}

#[test]
fn equilibrium_split_mesh_interpolates_crossings_and_assigns_colors() {
    let up = Color::rgb8(0, 200, 100);
    let dn = Color::rgb8(220, 50, 50);
    let eq_y = 100.0f32;
    let pts = vec![
        LogicalPoint::new(px(10.0), px(60.0)),
        LogicalPoint::new(px(30.0), px(140.0)),
        LogicalPoint::new(px(50.0), px(120.0)),
        LogicalPoint::new(px(70.0), px(80.0)),
    ];
    let mesh = build_equilibrium_split_mesh(&pts, eq_y, up, dn);
    assert!(!mesh.indices.is_empty());
    assert_eq!(mesh.indices.len() % 3, 0);

    let cross_1 = mesh
        .vertices
        .iter()
        .find(|v| (v.position.y - eq_y).abs() < 1e-5 && v.position.x > 10.0 && v.position.x < 30.0)
        .expect("first crossing vertex");
    assert!((cross_1.position.x - 20.0).abs() < 1e-5);

    let cross_2 = mesh
        .vertices
        .iter()
        .find(|v| (v.position.y - eq_y).abs() < 1e-5 && v.position.x > 50.0 && v.position.x < 70.0)
        .expect("second crossing vertex");
    assert!((cross_2.position.x - 60.0).abs() < 1e-5);

    for v in &mesh.vertices {
        if v.position.y < eq_y - 1e-4 {
            assert_eq!(v.color, up.with_opacity(0.22));
        } else if v.position.y > eq_y + 1e-4 {
            assert_eq!(v.color, dn.with_opacity(0.22));
        }
    }
}

#[test]
fn price_alignment_covers_exact_subinterval_missing_and_empty() {
    let tf_ms = stats_timeframe_ms(StatisticsTimeFrame::Minute5);
    assert_eq!(tf_ms, 300_000);
    assert_eq!(
        stats_timeframe_to_candle_timeframe(StatisticsTimeFrame::Minute5),
        TimeFrame::Minute5
    );

    let base = 1_700_000_000_000i64;
    let timestamps = vec![
        base - 100_000,
        base,
        base + 120_000,
        base + tf_ms + 50_000,
        base + 4 * tf_ms,
    ];

    let empty_aligned = align_candles_to_timestamps(&timestamps, &[], tf_ms);
    assert_eq!(empty_aligned.closes.len(), timestamps.len());
    assert!(empty_aligned.closes.iter().all(|v| v.is_nan()));

    let candles = vec![
        make_candle(base + tf_ms, 31_000.0),
        make_candle(base, 30_000.0),
        make_candle(base, 30_250.0),
    ];
    let aligned = align_candles_to_timestamps(&timestamps, &candles, tf_ms);
    assert!(aligned.price_at(0).is_none());
    assert!((aligned.price_at(1).unwrap() - 30_250.0).abs() < 1e-6);
    assert!((aligned.price_at(2).unwrap() - 30_250.0).abs() < 1e-6);
    assert!((aligned.price_at(3).unwrap() - 31_000.0).abs() < 1e-6);
    assert!(aligned.price_at(4).is_none());
}

#[test]
fn viewport_defaults_clamping_pan_xaxis_and_reconcile() {
    let mut vp = StatsViewport::default();
    assert_eq!(vp.visible_bars, DEFAULT_VISIBLE_BARS);
    assert!(vp.is_following_latest());

    vp.clamp(0);
    assert_eq!(vp.visible_bars, DEFAULT_VISIBLE_BARS);
    assert_eq!(vp.right_offset, 0.0);

    vp.clamp(24);
    assert_eq!(vp.visible_bars, DEFAULT_VISIBLE_BARS);
    assert!(!vp.custom_zoom);
    let proj_short = vp.x_projection(24, 8.0, 600.0);
    let vis_short = proj_short.visible_range(24);
    assert_eq!(vis_short.start, 0);
    assert_eq!(vis_short.end, 24);

    let len = 500usize;
    vp.clamp(len);
    assert!(vp.pan_by_px(0.0, 1.0, 800.0, len) || !vp.pan_by_px(0.0, 0.2, 800.0, len));
    let mut small_pan = StatsViewport::default();
    small_pan.pan_by_px(0.0, 0.5, 1000.0, len);
    assert_eq!(small_pan.right_offset, 0.0);

    let mut panned = StatsViewport::default();
    assert!(panned.pan_by_px(0.0, 400.0, 800.0, len));
    assert!(!panned.is_following_latest());
    assert!(panned.right_offset > 1.0);
    assert!(panned.pan_by_px(0.0, 999_999.0, 800.0, len));
    assert!((panned.right_offset - (len as f64 - MIN_VISIBLE_BARS)).abs() < 1e-6);

    let mut xdrag = StatsViewport::default();
    assert!(xdrag.zoom_from_xaxis_drag(60.0, 400.0, 250.0, 800.0, len));
    assert!(xdrag.custom_zoom);
    assert!(xdrag.visible_bars < 60.0);

    xdrag.jump_to_latest();
    assert!(xdrag.is_following_latest());
    xdrag.reset();
    assert_eq!(xdrag.visible_bars, DEFAULT_VISIBLE_BARS);
    assert_eq!(xdrag.right_offset, 0.0);
    assert!(!xdrag.custom_zoom);

    let old_ts: Vec<i64> = (0..100).map(|i| 1_700_000_000_000 + i * 300_000).collect();
    let new_ts: Vec<i64> = (3..103).map(|i| 1_700_000_000_000 + i * 300_000).collect();

    let mut follow_vp = StatsViewport::default();
    follow_vp.reconcile_after_snapshot(&old_ts, &new_ts);
    assert_eq!(follow_vp.right_offset, 0.0);

    let mut hist_vp = StatsViewport {
        visible_bars: 40.0,
        right_offset: 20.0,
        custom_zoom: true,
    };
    let expected_anchor_ts = old_ts[99 - 20];
    hist_vp.reconcile_after_snapshot(&old_ts, &new_ts);
    let new_anchor_idx = (99.0 - hist_vp.right_offset).round() as usize;
    assert_eq!(new_ts[new_anchor_idx], expected_anchor_ts);
}

#[test]
fn config_serde_roundtrip_and_legacy_defaults() {
    let oi_cfg = OpenInterestTabConfig {
        timeframe: StatisticsTimeFrame::Hour4,
        mode: OpenInterestUnit::Usd,
        show_price_overlay: true,
    };
    let enc = VersionedWidgetConfig::encode(&oi_cfg).expect("encode oi");
    assert_eq!(enc.schema_version, OpenInterestTabConfig::SCHEMA_VERSION);
    let dec_oi: OpenInterestTabConfig = enc.decode().expect("decode oi");
    assert_eq!(dec_oi, oi_cfg);

    let ls_cfg = LongShortRatioTabConfig {
        timeframe: StatisticsTimeFrame::Hour1,
        mode: RatioViewMode::Share,
        show_price_overlay: true,
    };
    let ls_json = serde_json::to_string(&ls_cfg).expect("serialize ls");
    let ls_round: LongShortRatioTabConfig = serde_json::from_str(&ls_json).expect("deserialize ls");
    assert_eq!(ls_round, ls_cfg);

    let tv_cfg = TakerVolumeTabConfig {
        timeframe: StatisticsTimeFrame::Day1,
        mode: TakerVolumeViewMode::DeltaCvd,
        show_price_overlay: false,
    };
    let tv_json = serde_json::to_string(&tv_cfg).expect("serialize tv");
    let tv_round: TakerVolumeTabConfig = serde_json::from_str(&tv_json).expect("deserialize tv");
    assert_eq!(tv_round, tv_cfg);

    let legacy = r#"{"timeframe":"15m"}"#;
    let dec_legacy_oi: OpenInterestTabConfig = serde_json::from_str(legacy).expect("legacy oi");
    assert_eq!(dec_legacy_oi.timeframe, StatisticsTimeFrame::Minute15);
    assert_eq!(dec_legacy_oi.mode, OpenInterestUnit::Coin);
    assert!(!dec_legacy_oi.show_price_overlay);

    let dec_legacy_ls: LongShortRatioTabConfig = serde_json::from_str(legacy).expect("legacy ls");
    assert_eq!(dec_legacy_ls.timeframe, StatisticsTimeFrame::Minute15);
    assert_eq!(dec_legacy_ls.mode, RatioViewMode::Ratio);

    let dec_legacy_tv: TakerVolumeTabConfig = serde_json::from_str(legacy).expect("legacy tv");
    assert_eq!(dec_legacy_tv.timeframe, StatisticsTimeFrame::Minute15);
    assert_eq!(dec_legacy_tv.mode, TakerVolumeViewMode::Volume);

    let mut def = OpenInterestTabConfig::default();
    assert_eq!(def.timeframe, DEFAULT_TIMEFRAME);
    assert!(!def.normalize());
    assert_eq!(TIMEFRAMES.len(), 9);
    assert_eq!(OpenInterestUnit::from_index(1), Some(OpenInterestUnit::Usd));
    assert_eq!(RatioViewMode::from_index(1), Some(RatioViewMode::Share));
    assert_eq!(
        TakerVolumeViewMode::from_index(1),
        Some(TakerVolumeViewMode::DeltaCvd)
    );
}

#[test]
fn formatting_helpers_handle_normal_and_edge_inputs() {
    assert_eq!(format_countdown(60), "01:00");
    assert_eq!(format_countdown(9), "00:09");
    assert_eq!(format_axis_time(0, UtcOffset::UTC), "01-01 00:00");
    assert_eq!(format_full_time(0, UtcOffset::UTC), "1970-01-01 00:00");
    assert_eq!(format_compact(1_250_000.0, 250_000.0), "1.3M");
    assert_eq!(format_compact(1_250_000.0, 1_250_000.0), "1.25M");
    assert_eq!(format_signed_compact(-12_500.0), "-12.5K");
    assert_eq!(format_ratio(1.5), "1.500");
    assert_eq!(format_share(0.55), "55.00%");
    assert_eq!(format_signed_percent(2.5), "+2.50%");
}

proptest! {
    #[test]
    fn taker_volume_prefix_sums_match_naive(
        pairs in prop::collection::vec((0.0f64..1_000_000.0, 0.0f64..1_000_000.0), 1..120),
        raw_start in 0usize..120,
        raw_end in 0usize..120,
        raw_idx in 0usize..120,
    ) {
        let points: Vec<TakerVolumePoint> = pairs
            .iter()
            .enumerate()
            .map(|(i, &(b, s))| TakerVolumePoint {
                timestamp: ts(1_700_000_000_000 + (i as i64) * 300_000),
                buy_volume: dec(b),
                sell_volume: dec(s),
            })
            .collect();
        let store = normalize_taker_volume(points).expect("taker store");
        let StatisticsStore::TakerVolume(tv) = store.as_ref() else {
            panic!("expected TakerVolume");
        };
        let n = tv.timestamps.len();
        let start = raw_start % n;
        let end = ((raw_end % n) + 1).max(start);
        let idx = (raw_idx % n).max(start);

        let (fast_buy, fast_sell) = tv.visible_totals(start, end);
        let naive_buy: f64 = tv.buy_f64[start..end].iter().sum();
        let naive_sell: f64 = tv.sell_f64[start..end].iter().sum();
        prop_assert!((fast_buy - naive_buy).abs() < 1e-6);
        prop_assert!((fast_sell - naive_sell).abs() < 1e-6);

        let fast_cvd = tv.cvd_anchored(start, idx);
        let naive_cvd: f64 = tv.net_delta_f64[start..=idx].iter().sum();
        prop_assert!((fast_cvd - naive_cvd).abs() < 1e-6);
    }

    #[test]
    fn long_short_ratio_visible_mean_matches_naive_with_zero_gaps(
        ratios in prop::collection::vec(prop_oneof![Just(0.0f64), 0.1f64..10.0], 1..120),
        raw_start in 0usize..120,
        raw_end in 0usize..120,
    ) {
        let points: Vec<LongShortRatioPoint> = ratios
            .iter()
            .enumerate()
            .map(|(i, &r)| LongShortRatioPoint {
                timestamp: ts(1_700_000_000_000 + (i as i64) * 300_000),
                ratio: dec(r),
            })
            .collect();
        let store = normalize_long_short_ratio(points).expect("ratio store");
        let StatisticsStore::LongShortRatio(ls) = store.as_ref() else {
            panic!("expected LongShortRatio");
        };
        let n = ls.timestamps.len();
        let s = raw_start % n;
        let e = ((raw_end % n) + 1).max(s);

        let fast_mean = ls.visible_mean(s, e);
        let mut sum = 0.0f64;
        let mut cnt = 0usize;
        for &r in &ls.ratio_f64[s..e] {
            if r.is_finite() {
                sum += r;
                cnt += 1;
            }
        }
        let naive_mean = (cnt > 0).then_some(sum / (cnt as f64));
        match (fast_mean, naive_mean) {
            (Some(a), Some(b)) => prop_assert!((a - b).abs() < 1e-9),
            (None, None) => {}
            _ => prop_assert!(false, "mean mismatch: {:?} vs {:?}", fast_mean, naive_mean),
        }
    }

    #[test]
    fn zoom_at_keeps_anchor_slot_invariant_when_unclamped(
        len in 120usize..500,
        plot_width in 300.0f32..1400.0,
        anchor_frac in 0.2f32..0.8,
        right_offset in 30.0f64..80.0,
        zoom_factor in 0.7f64..1.4,
    ) {
        let mut vp = StatsViewport {
            visible_bars: 60.0,
            right_offset,
            custom_zoom: true,
        };
        let plot_left = 8.0f32;
        let local_x = plot_left + plot_width * anchor_frac;
        let before_proj = vp.x_projection(len, plot_left, plot_width);
        let slot_before = before_proj.x_to_slot_f64(local_x);

        let max_right = (len as f64 - MIN_VISIBLE_BARS).max(0.0);
        if vp.zoom_at(local_x, plot_left, plot_width, len, zoom_factor)
            && vp.right_offset > 0.05
            && vp.right_offset < max_right - 1e-3
        {
            let after_proj = vp.x_projection(len, plot_left, plot_width);
            let slot_after = after_proj.x_to_slot_f64(local_x);
            prop_assert!((slot_before - slot_after).abs() < 1e-4);
        }
    }
}
