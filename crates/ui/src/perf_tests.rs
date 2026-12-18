use std::{hint::black_box, time::Duration};

use crate::perf::PerfSuite;

#[test]
fn resolve_profile_and_rounds_defaults_and_overrides() {
    assert_eq!(PerfSuite::resolve_profile(None, true), "dev");
    assert_eq!(PerfSuite::resolve_profile(Some("   "), false), "perf-gate");
    assert_eq!(
        PerfSuite::resolve_profile(Some(" release "), true),
        "release"
    );
    assert_eq!(PerfSuite::resolve_rounds(None), 1);
    assert_eq!(PerfSuite::resolve_rounds(Some("0")), 1);
    assert_eq!(PerfSuite::resolve_rounds(Some("bad")), 1);
    assert_eq!(PerfSuite::resolve_rounds(Some(" 7 ")), 7);
    assert_eq!(
        PerfSuite::new_with("test-backend", String::from("dev"), 0).rounds(),
        1
    );
}

#[test]
fn spin_warmup_and_single_round_measurements() {
    PerfSuite::spin_warmup_cpu();
    PerfSuite::spin_warmup_cpu_for(Duration::from_millis(1));

    let suite = PerfSuite::new("test-backend");
    assert!(suite.rounds() >= 1);

    let mut suite_single = PerfSuite::new_with("test-backend", String::from("perf-gate"), 1);
    assert_eq!(suite_single.rounds(), 1);
    let mut hits = 0usize;
    suite_single.measure_us("op_us", 1, 3, 1_000_000.0, || {
        hits += 1;
        black_box(hits);
    });
    suite_single.measure_batched_us("batched_us", 1, 3, 1_000_000.0, || {
        hits += 1;
        black_box(hits);
    });
    suite_single.measure_probe_us("probe_us", 1_000_000.0, || 12.5);
    assert!(hits >= 8);

    let report = suite_single.report();
    assert_eq!(report.backend, "test-backend");
    assert_eq!(report.profile, "perf-gate");
    assert_eq!(report.metrics.len(), 3);
    assert!(report.metrics[0].ci_low_us.is_none());
    assert_eq!(report.metrics[2].median_us, 12.5);

    let json = suite_single.to_json();
    assert!(json.contains("\"profile\":\"perf-gate\""));
    assert!(json.contains("\"name\":\"op_us\""));
    assert!(json.contains("\"name\":\"batched_us\""));
    assert!(json.contains("\"name\":\"probe_us\""));

    suite_single.finish_with(true, true);
}

#[test]
fn multi_round_sampling_and_ci_calculation() {
    assert_eq!(
        PerfSuite::summarize_rounds(vec![30.0, 10.0, 20.0]),
        (20.0, Some(10.0), Some(30.0))
    );
    assert_eq!(
        PerfSuite::summarize_rounds(vec![40.0, 10.0, 30.0, 20.0]),
        (25.0, Some(20.0), Some(30.0))
    );

    let mut suite = PerfSuite::new_with("test-backend", String::from("dev\n\"quoted\"\\x\t\r"), 4);
    assert_eq!(suite.rounds(), 4);
    suite.measure_us("multi_us", 1, 2, 1_000_000.0, || {
        black_box(42);
    });
    suite.measure_batched_us("multi_batched_us", 1, 2, 1_000_000.0, || {
        black_box(42);
    });
    let mut seq = 0.0f64;
    suite.measure_probe_us("multi_probe_us", 1_000_000.0, || {
        seq += 1.0;
        seq
    });
    let json = suite.to_json();
    assert!(json.contains("\\\"quoted\\\""));
    assert!(json.contains("\\\\x"));
    assert!(json.contains("\\n"));
    assert!(json.contains("\\r"));
    assert!(json.contains("\\t"));
    assert!(json.contains("\"ci_low_us\":"));
    assert!(json.contains("\"ci_high_us\":"));
    suite.finish_with(false, true);
}

#[test]
fn release_sample_helpers_and_finish_without_redline_enforcement() {
    let mut count = 0usize;
    let us_rel = PerfSuite::measure_once_us(1, 2, false, &mut || {
        count += 1;
        black_box(count);
    });
    assert!(us_rel >= 0.0);

    let batched_rel = PerfSuite::measure_batched_once_us(1, 2, false, &mut || {
        count += 1;
        black_box(count);
    });
    assert!(batched_rel >= 0.0);

    let mut suite = PerfSuite::new_with("test-backend", String::from("dev"), 1);
    suite.record_metric("over_redline", 999.0, None, None, 10.0);
    suite.finish_with(false, false);

    let ok_suite = PerfSuite::new("test-backend");
    ok_suite.finish();
}

#[test]
#[should_panic(expected = "perf redline `over_redline` failed")]
fn finish_panics_when_redlines_enforced_outside_xtask() {
    let mut suite = PerfSuite::new_with("test-backend", String::from("perf-gate"), 1);
    suite.record_metric("over_redline", 999.0, None, None, 10.0);
    suite.finish_with(false, true);
}

#[test]
#[should_panic(expected = "perf redline `nan_metric` failed")]
fn finish_panics_on_nan_when_redlines_enforced_outside_xtask() {
    let mut suite = PerfSuite::new_with("test-backend", String::from("perf-gate"), 1);
    suite.record_metric("nan_metric", f64::NAN, None, None, 10.0);
    suite.finish_with(false, true);
}

#[test]
#[should_panic(expected = "perf redline `inf_metric` failed")]
fn finish_panics_on_infinity_when_redlines_enforced_outside_xtask() {
    let mut suite = PerfSuite::new_with("test-backend", String::from("perf-gate"), 1);
    suite.record_metric("inf_metric", f64::INFINITY, None, None, 10.0);
    suite.finish_with(false, true);
}

#[test]
fn boundary_json_escaping_rounds_clamping_ci_trimming_and_non_finite_xtask_mode() {
    let mut suite_zero = PerfSuite::new_with("be\"\\1\n", String::from("prof\"\\2\n"), 0);
    assert_eq!(suite_zero.rounds(), 1);
    let mut calls = 0usize;
    suite_zero.measure_probe_us("m\"\\3\n", 100.0, || {
        calls += 1;
        15.0
    });
    assert_eq!(calls, 1);
    assert!(suite_zero.report().metrics[0].ci_low_us.is_none());
    let parsed: serde_json::Value =
        serde_json::from_str(&suite_zero.to_json()).expect("valid escaped json");
    assert_eq!(parsed["backend"], "be\"\\1\n");
    assert_eq!(parsed["profile"], "prof\"\\2\n");
    assert_eq!(parsed["metrics"][0]["name"], "m\"\\3\n");

    let mut suite_r3 = PerfSuite::new_with("test-backend", String::from("perf-gate"), 3);
    let seq3 = [999.0, 30.0, 10.0, 20.0];
    let mut i3 = 0usize;
    suite_r3.measure_probe_us("r3_probe", 100.0, || {
        let v = seq3[i3];
        i3 += 1;
        v
    });
    assert_eq!(i3, 4);
    assert_eq!(suite_r3.report().metrics[0].median_us, 20.0);
    assert_eq!(suite_r3.report().metrics[0].ci_low_us, Some(10.0));
    assert_eq!(suite_r3.report().metrics[0].ci_high_us, Some(30.0));

    let mut suite_r4 = PerfSuite::new_with("test-backend", String::from("perf-gate"), 4);
    let seq4 = [999.0, 40.0, 10.0, 30.0, 20.0];
    let mut i4 = 0usize;
    suite_r4.measure_probe_us("r4_probe", 100.0, || {
        let v = seq4[i4];
        i4 += 1;
        v
    });
    assert_eq!(i4, 5);
    assert_eq!(suite_r4.report().metrics[0].median_us, 25.0);
    assert_eq!(suite_r4.report().metrics[0].ci_low_us, Some(20.0));
    assert_eq!(suite_r4.report().metrics[0].ci_high_us, Some(30.0));

    let mut suite_non_finite = PerfSuite::new_with("test-backend", String::from("perf-gate"), 1);
    suite_non_finite.record_metric("nan_metric", f64::NAN, None, None, 10.0);
    suite_non_finite.record_metric("inf_metric", f64::INFINITY, None, None, 10.0);
    let raw_json = suite_non_finite.to_json();
    assert!(raw_json.contains("\"median_us\":NaN"));
    assert!(raw_json.contains("\"median_us\":inf"));
    suite_non_finite.finish_with(true, true);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_perf_probes_return_positive_samples() {
    let pso_us = crate::perf::bench_pso_library_load_all_9_us(1);
    let wm_us = crate::perf::bench_modal_wm_size_nonblocking_us(2);
    assert!(pso_us.is_finite() && pso_us >= 0.0);
    assert!(wm_us.is_finite() && wm_us >= 0.0);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_perf_probes_return_positive_samples() {
    let archive_us = crate::perf::bench_metal_warm_binary_archive_init_us(1);
    let readback_us = crate::perf::bench_metal_first_frame_with_readback_us(1);
    let fonts_us = crate::perf::bench_mac_fonts_targeted_load_us(1);
    assert!(archive_us.is_finite() && archive_us >= 0.0);
    assert!(readback_us.is_finite() && readback_us >= 0.0);
    assert!(fonts_us.is_finite() && fonts_us >= 0.0);
}
