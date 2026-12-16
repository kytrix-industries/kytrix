use crate::perf_gate::{
    PERF_GATE_PACKAGES, PerfGateError, PerfGateReport, PerfInvariantSample, PerfMetricSample,
    evaluate_metric_regression, evaluate_report, merge_sampled_reports, validate_report,
};

fn metric(median_us: f64, ci_low_us: Option<f64>, ci_high_us: Option<f64>) -> PerfMetricSample {
    PerfMetricSample {
        name: "frame_us".to_owned(),
        median_us,
        ci_low_us,
        ci_high_us,
        max_us_redline: 1000.0,
    }
}

fn sample_report(inv_passed: bool, inv_actual: u64, metric_us: f64) -> PerfGateReport {
    PerfGateReport {
        os: "windows".to_owned(),
        arch: "x86_64".to_owned(),
        backend: "D3D12(Hardware)".to_owned(),
        invariants: vec![PerfInvariantSample {
            name: "allocs".to_owned(),
            actual: inv_actual,
            limit: 0,
            passed: inv_passed,
        }],
        metrics: vec![metric(metric_us, None, None)],
    }
}

#[test]
fn perf_gate_packages_includes_all_nine_crates() {
    assert_eq!(
        PERF_GATE_PACKAGES,
        [
            "ui",
            "widget",
            "widget_candlestick",
            "widget_order_book",
            "widget_market_trades",
            "widget_watchlist",
            "widget_liquidations",
            "widget_perpetual_metrics",
            "widget_volume_heatmap",
        ]
    );
}

#[test]
fn evaluate_metric_regression_enforces_floor_percentage_and_ci_separation() {
    assert_eq!(
        evaluate_metric_regression(&metric(10.0, None, None), &metric(0.0, None, None), 5.0),
        None
    );
    assert_eq!(
        evaluate_metric_regression(&metric(10.0, None, None), &metric(-1.0, None, None), 5.0),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric(f64::NAN, None, None),
            &metric(10.0, None, None),
            5.0
        ),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric(10.0, None, None),
            &metric(f64::NAN, None, None),
            5.0
        ),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric(10.0, Some(11.0), Some(12.0)),
            &metric(5.0, None, None),
            5.0
        ),
        None
    );

    let (sub_floor_pct, sub_floor_reg) = evaluate_metric_regression(
        &metric(0.7, Some(0.65), Some(0.75)),
        &metric(0.4, Some(0.35), Some(0.45)),
        5.0,
    )
    .expect("positive base");
    assert!(sub_floor_pct > 50.0);
    assert!(!sub_floor_reg);

    let (bimodal_pct, bimodal_reg) = evaluate_metric_regression(
        &metric(96.0, Some(84.0), Some(102.0)),
        &metric(84.0, Some(81.0), Some(101.0)),
        5.0,
    )
    .expect("positive base");
    assert!(bimodal_pct > 14.0);
    assert!(!bimodal_reg);

    let (tight_pct, tight_reg) = evaluate_metric_regression(
        &metric(102.0, Some(101.2), Some(103.0)),
        &metric(95.0, Some(94.5), Some(95.8)),
        5.0,
    )
    .expect("positive base");
    assert!(tight_pct > 7.0);
    assert!(tight_reg);

    let (legacy_ok_pct, legacy_ok_reg) =
        evaluate_metric_regression(&metric(520.0, None, None), &metric(500.0, None, None), 5.0)
            .expect("positive base");
    assert!((legacy_ok_pct - 4.0).abs() < 1e-6);
    assert!(!legacy_ok_reg);

    let (legacy_bad_pct, legacy_bad_reg) =
        evaluate_metric_regression(&metric(530.0, None, None), &metric(500.0, None, None), 5.0)
            .expect("positive base");
    assert!((legacy_bad_pct - 6.0).abs() < 1e-6);
    assert!(legacy_bad_reg);
}

#[test]
fn merge_sampled_reports_computes_order_statistic_ci_and_propagates_invariant_failure() {
    assert!(matches!(
        merge_sampled_reports(Vec::new()),
        Err(PerfGateError::MissingPayload)
    ));

    let merged_nine = merge_sampled_reports(vec![
        sample_report(true, 0, 139.1),
        sample_report(true, 0, 87.3),
        sample_report(true, 0, 98.2),
        sample_report(false, 3, 80.9),
        sample_report(true, 0, 88.9),
        sample_report(true, 0, 83.6),
        sample_report(true, 0, 101.7),
        sample_report(true, 0, 97.6),
        sample_report(true, 0, 87.4),
    ])
    .expect("nine merge succeeds");

    assert_eq!(merged_nine.invariants.len(), 1);
    assert!(!merged_nine.invariants[0].passed);
    assert_eq!(merged_nine.invariants[0].actual, 3);
    assert_eq!(merged_nine.metrics.len(), 1);
    assert!((merged_nine.metrics[0].median_us - 88.9).abs() < 1e-6);
    assert_eq!(merged_nine.metrics[0].ci_low_us, Some(83.6));
    assert_eq!(merged_nine.metrics[0].ci_high_us, Some(101.7));

    let merged_even = merge_sampled_reports(vec![
        sample_report(true, 0, 120.0),
        sample_report(true, 0, 95.0),
        sample_report(true, 0, 108.0),
        sample_report(true, 0, 112.0),
    ])
    .expect("even merge succeeds");

    assert!(merged_even.invariants[0].passed);
    assert!((merged_even.metrics[0].median_us - 110.0).abs() < 1e-6);
    assert_eq!(merged_even.metrics[0].ci_low_us, Some(108.0));
    assert_eq!(merged_even.metrics[0].ci_high_us, Some(112.0));

    let mut missing_sample = sample_report(true, 0, 100.0);
    missing_sample.metrics[0].name = "other_metric".to_owned();
    assert!(matches!(
        merge_sampled_reports(vec![sample_report(true, 0, 100.0), missing_sample]),
        Err(PerfGateError::InvalidReport(_))
    ));
}

#[test]
fn validate_and_evaluate_report_reject_invalid_backends_nans_and_missing_baseline_metrics() {
    let mut empty_backend = sample_report(true, 0, 10.0);
    empty_backend.backend = "   ".to_owned();
    assert!(matches!(
        validate_report(&empty_backend),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut wgpu_win = sample_report(true, 0, 10.0);
    wgpu_win.os = "windows".to_owned();
    wgpu_win.backend = "wgpu".to_owned();
    assert!(matches!(
        validate_report(&wgpu_win),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut empty_metrics = sample_report(true, 0, 10.0);
    empty_metrics.metrics.clear();
    assert!(matches!(
        validate_report(&empty_metrics),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut dup_metrics = sample_report(true, 0, 10.0);
    dup_metrics.metrics.push(metric(12.0, None, None));
    assert!(matches!(
        validate_report(&dup_metrics),
        Err(PerfGateError::InvalidReport(_))
    ));

    let nan_report = sample_report(true, 0, f64::NAN);
    assert!(matches!(
        validate_report(&nan_report),
        Err(PerfGateError::InvalidReport(_))
    ));

    let cur = sample_report(true, 0, 100.0);
    let mut base = sample_report(true, 0, 90.0);
    base.metrics.push(PerfMetricSample {
        name: "missing_in_cur".to_owned(),
        median_us: 50.0,
        ci_low_us: None,
        ci_high_us: None,
        max_us_redline: 1000.0,
    });
    assert!(matches!(
        evaluate_report(&cur, Some(&base), 5.0),
        Err(PerfGateError::MissingMetric { ref name }) if name == "missing_in_cur"
    ));

    let redline_fail = sample_report(true, 0, 1200.0);
    assert_eq!(evaluate_report(&redline_fail, None, 5.0).expect("eval"), 1);

    let inv_fail = sample_report(false, 2, 100.0);
    assert_eq!(evaluate_report(&inv_fail, None, 5.0).expect("eval"), 1);
}
