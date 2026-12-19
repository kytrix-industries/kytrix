use std::{collections::BTreeMap, ffi::OsStr, fs, path::PathBuf, process::Command};

use tempfile::TempDir;

use crate::{
    CliError, parse_perf_gate_options,
    perf_gate::{
        PERF_GATE_PACKAGES, PerfGateError, PerfGateOptions, PerfGateProfile, PerfGateReport,
        PerfMetricSample, build_compile_command, build_perf_gate_command,
        evaluate_metric_regression, evaluate_report, evaluate_report_inner, has_redline_violation,
        merge_pkg_report, parse_bench_executables, resolve_rounds, resolve_rounds_with_env,
        resolve_selected_packages, validate_options, validate_report,
    },
    workspace::{WorkspaceGraph, WorkspacePackage},
};

fn metric(
    name: &str,
    median_us: f64,
    ci_low_us: Option<f64>,
    ci_high_us: Option<f64>,
) -> PerfMetricSample {
    PerfMetricSample {
        name: name.to_owned(),
        median_us,
        ci_low_us,
        ci_high_us,
        max_us_redline: 1000.0,
    }
}

fn sample_report(profile: &str, metrics: Vec<PerfMetricSample>) -> PerfGateReport {
    PerfGateReport {
        os: "windows".to_owned(),
        arch: "x86_64".to_owned(),
        backend: "D3D12(Hardware)".to_owned(),
        profile: profile.to_owned(),
        metrics,
    }
}

#[test]
fn perf_gate_packages_includes_all_eleven_crates() {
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
            "kytrix",
            "kytrix_client",
        ]
    );
}

#[test]
fn perf_gate_profile_options_and_rounds_resolution_enforce_contracts() {
    assert_eq!(
        PerfGateProfile::from_arg("perf-gate"),
        Some(PerfGateProfile::PerfGate)
    );
    assert_eq!(
        PerfGateProfile::from_arg("release"),
        Some(PerfGateProfile::Release)
    );
    assert_eq!(PerfGateProfile::from_arg("dev"), None);
    assert_eq!(PerfGateProfile::PerfGate.as_str(), "perf-gate");
    assert_eq!(PerfGateProfile::Release.as_str(), "release");

    let defaults = PerfGateOptions::default();
    assert_eq!(defaults.profile, PerfGateProfile::PerfGate);
    assert!(defaults.packages.is_empty());
    assert!(!defaults.changed);
    assert!(defaults.base.is_none());
    assert!(defaults.rounds.is_none());
    assert!(defaults.save_baseline.is_none());
    assert!(defaults.baseline.is_none());
    assert!((defaults.max_regression_pct - 5.0).abs() < f64::EPSILON);
    validate_options(&defaults).expect("default options valid");
    assert_eq!(resolve_rounds(&defaults).expect("default rounds"), 1);
    assert_eq!(
        resolve_rounds_with_env(&defaults, None).expect("no env rounds"),
        1
    );
    assert_eq!(
        resolve_rounds_with_env(&defaults, Some("")).expect("empty env rounds"),
        1
    );
    assert_eq!(
        resolve_rounds_with_env(&defaults, Some("5")).expect("env rounds"),
        5
    );
    assert!(matches!(
        resolve_rounds_with_env(&defaults, Some("0")),
        Err(PerfGateError::InvalidOptions(_))
    ));
    assert!(matches!(
        resolve_rounds_with_env(&defaults, Some("not-a-number")),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let save_baseline_opts = PerfGateOptions {
        save_baseline: Some(PathBuf::from("target/base.json")),
        ..Default::default()
    };
    assert_eq!(
        resolve_rounds_with_env(&save_baseline_opts, None).expect("save baseline default rounds"),
        7
    );
    assert_eq!(
        resolve_rounds_with_env(&save_baseline_opts, Some("11")).expect("env overrides baseline"),
        11
    );

    let load_baseline_opts = PerfGateOptions {
        baseline: Some(PathBuf::from("target/base.json")),
        ..Default::default()
    };
    assert_eq!(
        resolve_rounds_with_env(&load_baseline_opts, None).expect("load baseline default rounds"),
        7
    );

    let explicit_rounds_opts = PerfGateOptions {
        baseline: Some(PathBuf::from("target/base.json")),
        rounds: Some(3),
        ..Default::default()
    };
    assert_eq!(
        resolve_rounds_with_env(&explicit_rounds_opts, Some("0"))
            .expect("explicit --rounds overrides env"),
        3
    );

    let parsed = parse_perf_gate_options(
        [
            "--profile",
            "release",
            "--package",
            "widget_candlestick",
            "--package",
            "ui",
            "--rounds",
            "7",
            "--baseline",
            "target/base.json",
            "--max-regression-pct",
            "4.5",
        ]
        .into_iter()
        .map(str::to_owned),
    )
    .expect("valid cli options");
    assert_eq!(parsed.profile, PerfGateProfile::Release);
    assert_eq!(parsed.packages, vec!["widget_candlestick", "ui"]);
    assert_eq!(parsed.rounds, Some(7));
    assert_eq!(parsed.baseline, Some(PathBuf::from("target/base.json")));
    assert!((parsed.max_regression_pct - 4.5).abs() < f64::EPSILON);
    validate_options(&parsed).expect("parsed options valid");

    let parsed_changed = parse_perf_gate_options(
        ["--changed", "--base", "origin/main"]
            .into_iter()
            .map(str::to_owned),
    )
    .expect("changed options");
    assert!(parsed_changed.changed);
    assert_eq!(parsed_changed.base.as_deref(), Some("origin/main"));
    validate_options(&parsed_changed).expect("changed options valid");

    assert!(matches!(
        parse_perf_gate_options(["--skip-bench-compile"].into_iter().map(str::to_owned)),
        Err(CliError::UnexpectedArgument(ref flag)) if flag == "--skip-bench-compile"
    ));

    let pkg_and_changed = PerfGateOptions {
        packages: vec!["ui".to_owned()],
        changed: true,
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&pkg_and_changed),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let base_without_changed = PerfGateOptions {
        base: Some("HEAD".to_owned()),
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&base_without_changed),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let save_with_pkg = PerfGateOptions {
        packages: vec!["ui".to_owned()],
        save_baseline: Some(PathBuf::from("target/base.json")),
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&save_with_pkg),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let save_with_changed = PerfGateOptions {
        changed: true,
        save_baseline: Some(PathBuf::from("target/base.json")),
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&save_with_changed),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let zero_rounds = PerfGateOptions {
        rounds: Some(0),
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&zero_rounds),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let unknown_pkg = PerfGateOptions {
        packages: vec!["not_a_perf_crate".to_owned()],
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&unknown_pkg),
        Err(PerfGateError::InvalidOptions(_))
    ));

    let neg_pct = PerfGateOptions {
        max_regression_pct: -0.1,
        ..Default::default()
    };
    assert!(matches!(
        validate_options(&neg_pct),
        Err(PerfGateError::InvalidOptions(_))
    ));
}

#[test]
fn resolve_selected_packages_handles_all_explicit_and_changed_closure() {
    let dir = TempDir::new().expect("create tempdir");
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success());
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);

    fs::create_dir_all(dir.path().join("crates/ui/src")).expect("mkdir ui");
    fs::create_dir_all(dir.path().join("crates/widget/src")).expect("mkdir widget");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/ui\", \"crates/widget\"]\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        dir.path().join("crates/ui/Cargo.toml"),
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("write ui Cargo.toml");
    fs::write(dir.path().join("crates/ui/src/lib.rs"), "pub fn u() {}\n").expect("write ui lib");
    fs::write(
        dir.path().join("crates/widget/Cargo.toml"),
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nui = { path = \"../ui\" }\n",
    )
    .expect("write widget Cargo.toml");
    fs::write(
        dir.path().join("crates/widget/src/lib.rs"),
        "pub fn w() {}\n",
    )
    .expect("write widget lib");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    let all = resolve_selected_packages(dir.path(), &PerfGateOptions::default()).expect("all");
    assert_eq!(all, PERF_GATE_PACKAGES);

    let explicit = resolve_selected_packages(
        dir.path(),
        &PerfGateOptions {
            packages: vec!["widget_watchlist".to_owned(), "ui".to_owned()],
            ..Default::default()
        },
    )
    .expect("explicit");
    assert_eq!(explicit, vec!["ui", "widget_watchlist"]);

    let clean_changed = resolve_selected_packages(
        dir.path(),
        &PerfGateOptions {
            changed: true,
            ..Default::default()
        },
    )
    .expect("clean changed");
    assert!(clean_changed.is_empty());

    fs::write(
        dir.path().join("crates/ui/src/lib.rs"),
        "pub fn u() -> u32 { 1 }\n",
    )
    .expect("modify ui");
    let ui_changed = resolve_selected_packages(
        dir.path(),
        &PerfGateOptions {
            changed: true,
            ..Default::default()
        },
    )
    .expect("ui changed");
    assert_eq!(ui_changed, vec!["ui", "widget"]);
}

#[test]
fn compile_and_run_helpers_build_single_parallel_bench_commands_and_parse_artifacts() {
    let root = PathBuf::from("e:/kytrix");
    let compile_cmd = build_compile_command(&root, &["ui", "widget_candlestick"], "perf-gate");
    assert_eq!(compile_cmd.get_program(), OsStr::new("cargo"));
    assert_eq!(compile_cmd.get_current_dir(), Some(root.as_path()));
    let compile_args: Vec<String> = compile_cmd
        .get_args()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        compile_args,
        vec![
            "bench",
            "--profile",
            "perf-gate",
            "--no-run",
            "--message-format=json",
            "-p",
            "ui",
            "-p",
            "widget_candlestick",
            "--bench",
            "perf_gate",
        ]
    );

    let bin_path = PathBuf::from("target/perf-gate/perf_gate.exe");
    let run_cmd = build_perf_gate_command(&root, &bin_path, "release", 7);
    assert_eq!(run_cmd.get_program(), bin_path.as_os_str());
    assert_eq!(run_cmd.get_current_dir(), Some(root.as_path()));
    assert_eq!(run_cmd.get_args().count(), 0);
    let envs: BTreeMap<String, Option<String>> = run_cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|val| val.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert_eq!(
        envs.get("KYTRIX_PERF_GATE_XTASK")
            .and_then(Option::as_deref),
        Some("1")
    );
    assert_eq!(
        envs.get("KYTRIX_PERF_PROFILE").and_then(Option::as_deref),
        Some("release")
    );
    assert_eq!(
        envs.get("KYTRIX_PERF_ROUNDS").and_then(Option::as_deref),
        Some("7")
    );

    let mut packages = BTreeMap::new();
    packages.insert(
        "ui".to_owned(),
        WorkspacePackage {
            id: "path+file:///E:/kytrix/crates/ui#ui@0.0.3".to_owned(),
            name: "ui".to_owned(),
            manifest_dir: "crates/ui".to_owned(),
            abs_dir: root.join("crates/ui"),
            reverse_deps: Vec::new(),
        },
    );
    packages.insert(
        "widget_candlestick".to_owned(),
        WorkspacePackage {
            id: "path+file:///E:/kytrix/crates/widgets/candlestick#widget_candlestick@0.0.3"
                .to_owned(),
            name: "widget_candlestick".to_owned(),
            manifest_dir: "crates/widgets/candlestick".to_owned(),
            abs_dir: root.join("crates/widgets/candlestick"),
            reverse_deps: Vec::new(),
        },
    );
    let graph = WorkspaceGraph { packages };

    let stdout = concat!(
        "{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file:///E:/kytrix/crates/ui#ui@0.0.3\",\"target\":{\"kind\":[\"lib\"],\"name\":\"ui\"},\"executable\":null}\n",
        "{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file:///E:/kytrix/crates/ui#ui@0.0.3\",\"target\":{\"kind\":[\"bench\"],\"name\":\"ui_benchmarks\"},\"executable\":\"E:/kytrix/target/perf-gate/ui_benchmarks.exe\"}\n",
        "{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file:///E:/kytrix/crates/ui#ui@0.0.3\",\"target\":{\"kind\":[\"bench\"],\"name\":\"perf_gate\"},\"executable\":\"E:/kytrix/target/perf-gate/ui_perf_gate.exe\"}\n",
        "{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file:///E:/kytrix/crates/widgets/candlestick#widget_candlestick@0.0.3\",\"target\":{\"kind\":[\"bench\"],\"name\":\"perf_gate\"},\"executable\":\"E:/kytrix/target/perf-gate/candlestick_perf_gate.exe\"}\n",
    );
    let exes = parse_bench_executables(stdout, &graph, &["ui", "widget_candlestick"])
        .expect("parse bench executables");
    assert_eq!(
        exes.get("ui"),
        Some(&PathBuf::from(
            "E:/kytrix/target/perf-gate/ui_perf_gate.exe"
        ))
    );
    assert_eq!(
        exes.get("widget_candlestick"),
        Some(&PathBuf::from(
            "E:/kytrix/target/perf-gate/candlestick_perf_gate.exe"
        ))
    );

    let missing = parse_bench_executables(stdout, &graph, &["ui", "widget_order_book"]);
    assert!(matches!(
        missing,
        Err(PerfGateError::MissingExecutable { ref package }) if package == "widget_order_book"
    ));
}

#[test]
fn evaluate_metric_regression_enforces_floor_percentage_and_ci_separation() {
    assert_eq!(
        evaluate_metric_regression(
            &metric("frame_us", 10.0, None, None),
            &metric("frame_us", 0.0, None, None),
            5.0
        ),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric("frame_us", 10.0, None, None),
            &metric("frame_us", -1.0, None, None),
            5.0
        ),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric("frame_us", f64::NAN, None, None),
            &metric("frame_us", 10.0, None, None),
            5.0
        ),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric("frame_us", 10.0, None, None),
            &metric("frame_us", f64::NAN, None, None),
            5.0
        ),
        None
    );
    assert_eq!(
        evaluate_metric_regression(
            &metric("frame_us", 10.0, Some(11.0), Some(12.0)),
            &metric("frame_us", 5.0, None, None),
            5.0
        ),
        None
    );

    let (sub_floor_pct, sub_floor_reg) = evaluate_metric_regression(
        &metric("frame_us", 0.7, Some(0.65), Some(0.75)),
        &metric("frame_us", 0.4, Some(0.35), Some(0.45)),
        5.0,
    )
    .expect("positive base");
    assert!(sub_floor_pct > 50.0);
    assert!(!sub_floor_reg);

    let (bimodal_pct, bimodal_reg) = evaluate_metric_regression(
        &metric("frame_us", 96.0, Some(84.0), Some(102.0)),
        &metric("frame_us", 84.0, Some(81.0), Some(101.0)),
        5.0,
    )
    .expect("positive base");
    assert!(bimodal_pct > 14.0);
    assert!(!bimodal_reg);

    let (tight_pct, tight_reg) = evaluate_metric_regression(
        &metric("frame_us", 102.0, Some(101.2), Some(103.0)),
        &metric("frame_us", 95.0, Some(94.5), Some(95.8)),
        5.0,
    )
    .expect("positive base");
    assert!(tight_pct > 7.0);
    assert!(tight_reg);

    let (legacy_ok_pct, legacy_ok_reg) = evaluate_metric_regression(
        &metric("frame_us", 520.0, None, None),
        &metric("frame_us", 500.0, None, None),
        5.0,
    )
    .expect("positive base");
    assert!((legacy_ok_pct - 4.0).abs() < 1e-6);
    assert!(!legacy_ok_reg);

    let (legacy_bad_pct, legacy_bad_reg) = evaluate_metric_regression(
        &metric("frame_us", 530.0, None, None),
        &metric("frame_us", 500.0, None, None),
        5.0,
    )
    .expect("positive base");
    assert!((legacy_bad_pct - 6.0).abs() < 1e-6);
    assert!(legacy_bad_reg);
}

#[test]
fn validate_and_evaluate_report_enforce_profile_schema_cross_profile_rejection_and_partial_baselines()
 {
    let json_payload = r#"{"os":"windows","arch":"x86_64","backend":"D3D12(Hardware)","profile":"perf-gate","metrics":[{"name":"frame_us","median_us":12.5,"ci_low_us":11.0,"ci_high_us":13.0,"max_us_redline":100.0}]}"#;
    let parsed: PerfGateReport = serde_json::from_str(json_payload).expect("parse report json");
    assert_eq!(parsed.profile, "perf-gate");
    validate_report(&parsed).expect("valid parsed report");

    let mut release_report = parsed.clone();
    release_report.profile = "release".to_owned();
    validate_report(&release_report).expect("release profile valid");

    let mut bad_profile = parsed.clone();
    bad_profile.profile = "dev".to_owned();
    assert!(matches!(
        validate_report(&bad_profile),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut empty_backend = parsed.clone();
    empty_backend.backend = "   ".to_owned();
    assert!(matches!(
        validate_report(&empty_backend),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut wgpu_win = parsed.clone();
    wgpu_win.os = "windows".to_owned();
    wgpu_win.backend = "wgpu".to_owned();
    assert!(matches!(
        validate_report(&wgpu_win),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut wgpu_mac = parsed.clone();
    wgpu_mac.os = "macos".to_owned();
    wgpu_mac.backend = "wgpu".to_owned();
    assert!(matches!(
        validate_report(&wgpu_mac),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut empty_metrics = parsed.clone();
    empty_metrics.metrics.clear();
    assert!(matches!(
        validate_report(&empty_metrics),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut dup_metrics = parsed.clone();
    dup_metrics
        .metrics
        .push(metric("frame_us", 12.0, None, None));
    assert!(matches!(
        validate_report(&dup_metrics),
        Err(PerfGateError::InvalidReport(_))
    ));

    let nan_report = sample_report("perf-gate", vec![metric("frame_us", f64::NAN, None, None)]);
    assert!(matches!(
        validate_report(&nan_report),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut mismatched_ci = parsed;
    mismatched_ci.metrics[0].ci_high_us = None;
    assert!(matches!(
        validate_report(&mismatched_ci),
        Err(PerfGateError::InvalidReport(_))
    ));

    let cur = sample_report("perf-gate", vec![metric("frame_us", 100.0, None, None)]);
    let mut base = sample_report(
        "perf-gate",
        vec![
            metric("frame_us", 90.0, None, None),
            metric("unexecuted_pkg_metric", 50.0, None, None),
        ],
    );
    assert!(matches!(
        evaluate_report(&cur, Some(&base), 5.0),
        Err(PerfGateError::MissingMetric { ref name }) if name == "unexecuted_pkg_metric"
    ));
    assert_eq!(
        evaluate_report_inner(&cur, Some(&base), 5.0, false).expect("partial baseline eval"),
        1
    );

    let ok_partial_cur = sample_report(
        "perf-gate",
        vec![metric("frame_us", 92.0, Some(90.0), Some(94.0))],
    );
    assert_eq!(
        evaluate_report_inner(&ok_partial_cur, Some(&base), 5.0, false)
            .expect("partial baseline pass"),
        0
    );

    base.profile = "release".to_owned();
    assert!(matches!(
        evaluate_report(&cur, Some(&base), 5.0),
        Err(PerfGateError::InvalidReport(_))
    ));
    assert!(matches!(
        evaluate_report_inner(&cur, Some(&base), 5.0, false),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut diff_os = sample_report("perf-gate", vec![metric("frame_us", 90.0, None, None)]);
    diff_os.os = "linux".to_owned();
    assert!(matches!(
        evaluate_report(&cur, Some(&diff_os), 5.0),
        Err(PerfGateError::InvalidReport(_))
    ));

    let mut diff_arch = sample_report("perf-gate", vec![metric("frame_us", 90.0, None, None)]);
    diff_arch.arch = "aarch64".to_owned();
    assert!(matches!(
        evaluate_report(&cur, Some(&diff_arch), 5.0),
        Err(PerfGateError::InvalidReport(_))
    ));

    let redline_fail = sample_report("perf-gate", vec![metric("frame_us", 1200.0, None, None)]);
    assert_eq!(evaluate_report(&redline_fail, None, 5.0).expect("eval"), 1);
}

#[test]
fn has_redline_violation_detects_over_redline_and_non_finite_metrics() {
    let under = sample_report("perf-gate", vec![metric("frame_us", 999.9, None, None)]);
    assert!(!has_redline_violation(&under));

    let exact = sample_report("perf-gate", vec![metric("frame_us", 1000.0, None, None)]);
    assert!(!has_redline_violation(&exact));

    let over = sample_report("perf-gate", vec![metric("frame_us", 1000.1, None, None)]);
    assert!(has_redline_violation(&over));

    let nan = sample_report("perf-gate", vec![metric("frame_us", f64::NAN, None, None)]);
    assert!(has_redline_violation(&nan));
}

#[test]
fn merge_pkg_report_treats_none_backend_as_agnostic_and_rejects_gpu_mismatch() {
    let gpu_report = |name: &str, backend: &str| PerfGateReport {
        os: "windows".to_owned(),
        arch: "x86_64".to_owned(),
        backend: backend.to_owned(),
        profile: "perf-gate".to_owned(),
        metrics: vec![metric(name, 10.0, None, None)],
    };

    let mut gpu_then_none = None;
    merge_pkg_report(
        &mut gpu_then_none,
        "ui",
        gpu_report("ui_frame_us", "D3D12(Hardware)"),
    )
    .expect("first gpu report");
    merge_pkg_report(
        &mut gpu_then_none,
        "kytrix_client",
        gpu_report("kytrix_wire_encode_client_frame_us", "none"),
    )
    .expect("none backend merges into gpu backend");
    let combined = gpu_then_none.expect("combined report");
    assert_eq!(combined.backend, "D3D12(Hardware)");
    assert_eq!(combined.metrics.len(), 2);

    let mut none_then_gpu = None;
    merge_pkg_report(
        &mut none_then_gpu,
        "kytrix_client",
        gpu_report("kytrix_wire_encode_client_frame_us", "none"),
    )
    .expect("first none report");
    merge_pkg_report(
        &mut none_then_gpu,
        "ui",
        gpu_report("ui_frame_us", "Metal(Apple M4)"),
    )
    .expect("gpu backend promotes none backend");
    let promoted = none_then_gpu.expect("promoted report");
    assert_eq!(promoted.backend, "Metal(Apple M4)");
    assert_eq!(promoted.metrics.len(), 2);

    let mut none_only = None;
    merge_pkg_report(
        &mut none_only,
        "kytrix_client",
        gpu_report("kytrix_wire_encode_client_frame_us", "none"),
    )
    .expect("first none report");
    merge_pkg_report(
        &mut none_only,
        "kytrix_client_extra",
        gpu_report("kytrix_wire_decode_shipping_delta_200_us", "none"),
    )
    .expect("none merges with none");
    assert_eq!(none_only.expect("none report").backend, "none");

    let mut mismatch = None;
    merge_pkg_report(
        &mut mismatch,
        "ui",
        gpu_report("ui_frame_us", "D3D12(Hardware)"),
    )
    .expect("first gpu report");
    let err = merge_pkg_report(&mut mismatch, "widget", gpu_report("widget_us", "Vulkan"))
        .expect_err("mismatched non-none backends must fail");
    assert!(matches!(err, PerfGateError::InvalidReport(_)));
}
