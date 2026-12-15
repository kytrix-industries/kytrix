use std::{
    collections::BTreeMap,
    fs,
    hint::black_box,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const JSON_PREFIX: &str = "PERF_GATE_JSON:";
const BASELINE_WARMUP_ROUNDS: usize = 1;
const BASELINE_SAMPLE_ROUNDS: usize = 9;
const CPU_SPIN_WARMUP_MS: u64 = 50;
const MIN_REGRESSION_DELTA_US: f64 = 5.0;
const PERF_GATE_PACKAGES: [&str; 6] = [
    "ui",
    "candlestick",
    "order_book",
    "market_trade",
    "watch_list",
    "force_order",
];

#[derive(Deserialize)]
struct CargoArtifactMessage {
    reason: String,
    executable: Option<PathBuf>,
    target: Option<CargoTarget>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
}

#[derive(Clone, Debug)]
pub struct PerfGateOptions {
    pub save_baseline: Option<PathBuf>,
    pub baseline: Option<PathBuf>,
    pub max_regression_pct: f64,
    pub skip_bench_compile: bool,
}

impl Default for PerfGateOptions {
    fn default() -> Self {
        Self {
            save_baseline: None,
            baseline: None,
            max_regression_pct: 5.0,
            skip_bench_compile: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PerfMetricSample {
    pub name: String,
    pub median_us: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_low_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_high_us: Option<f64>,
    pub max_us_redline: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PerfInvariantSample {
    pub name: String,
    pub actual: u64,
    pub limit: u64,
    pub passed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PerfGateReport {
    pub os: String,
    pub arch: String,
    pub backend: String,
    pub invariants: Vec<PerfInvariantSample>,
    pub metrics: Vec<PerfMetricSample>,
}

#[derive(Debug, Error)]
pub enum PerfGateError {
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("command `{command}` failed with status {status}:\n{stderr}")]
    CommandFailed {
        command: String,
        status: String,
        stderr: String,
    },
    #[error("perf_gate test did not emit a `{JSON_PREFIX}` payload")]
    MissingPayload,
    #[error("failed to locate compiled perf_gate test binary for package `{package}`")]
    MissingExecutable { package: String },
    #[error("failed to parse perf gate JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("performance gate failed with {failures} violation(s)")]
    Violations { failures: usize },
}

pub fn run(root: &Path, options: &PerfGateOptions) -> Result<PerfGateReport, PerfGateError> {
    if !options.skip_bench_compile {
        for pkg in PERF_GATE_PACKAGES {
            let bench_out = Command::new("cargo")
                .current_dir(root)
                .args(["bench", "-p", pkg, "--no-run"])
                .output()
                .map_err(|source| PerfGateError::Spawn {
                    program: "cargo".to_owned(),
                    source,
                })?;
            if !bench_out.status.success() {
                let mut combined = String::from_utf8_lossy(&bench_out.stdout).into_owned();
                combined.push_str(&String::from_utf8_lossy(&bench_out.stderr));
                return Err(PerfGateError::CommandFailed {
                    command: format!("cargo bench -p {pkg} --no-run"),
                    status: bench_out.status.to_string(),
                    stderr: combined,
                });
            }
        }
    }

    let loaded_baseline = if let Some(baseline_path) = &options.baseline {
        let raw = fs::read_to_string(baseline_path).map_err(|source| PerfGateError::Io {
            path: baseline_path.clone(),
            source,
        })?;
        let base: PerfGateReport = serde_json::from_str(&raw)?;
        Some(base)
    } else {
        None
    };

    let baseline_mode = options.save_baseline.is_some() || loaded_baseline.is_some();
    let mut combined_report: Option<PerfGateReport> = None;
    for pkg in PERF_GATE_PACKAGES {
        let exe = compile_package_perf_gate_binary(root, pkg)?;
        let mut pkg_report = if baseline_mode {
            sample_package_baseline(root, pkg, &exe)?
        } else {
            execute_perf_gate_binary(root, pkg, &exe)?
        };
        if let Some(base) = &loaded_baseline
            && pkg_report.invariants.iter().all(|inv| inv.passed)
            && has_baseline_regression(&pkg_report, base, options.max_regression_pct)
        {
            let confirm = sample_package_baseline(root, pkg, &exe)?;
            pkg_report = confirm;
        }
        match &mut combined_report {
            None => combined_report = Some(pkg_report),
            Some(acc) => {
                acc.invariants.extend(pkg_report.invariants);
                acc.metrics.extend(pkg_report.metrics);
            }
        }
    }
    let report = combined_report.ok_or(PerfGateError::MissingPayload)?;

    print_report(&report);

    let mut failures = 0usize;
    for inv in &report.invariants {
        if !inv.passed {
            eprintln!(
                "[FAIL INVARIANT] {}: actual={} limit={}",
                inv.name, inv.actual, inv.limit
            );
            failures += 1;
        }
    }
    for metric in &report.metrics {
        if metric.median_us > metric.max_us_redline {
            eprintln!(
                "[FAIL REDLINE] {}: median={:.2}us > redline={:.2}us",
                metric.name, metric.median_us, metric.max_us_redline
            );
            failures += 1;
        }
    }

    if let Some(base) = &loaded_baseline {
        let base_map: BTreeMap<&str, &PerfMetricSample> =
            base.metrics.iter().map(|m| (m.name.as_str(), m)).collect();
        for metric in &report.metrics {
            if let Some(&prev) = base_map.get(metric.name.as_str())
                && let Some((delta_pct, regressed)) =
                    evaluate_metric_regression(metric, prev, options.max_regression_pct)
            {
                println!(
                    "  [BASELINE] {:<38} cur={:>9.2}us base={:>9.2}us delta={:>+6.2}%",
                    metric.name, metric.median_us, prev.median_us, delta_pct
                );
                if regressed {
                    eprintln!(
                        "[FAIL REGRESSION] {}: +{:.2}% exceeds max {:.2}% (cur_ci_low={:.2}us > base_ci_high={:.2}us)",
                        metric.name,
                        delta_pct,
                        options.max_regression_pct,
                        metric.ci_low_us.unwrap_or(metric.median_us),
                        prev.ci_high_us.unwrap_or(prev.median_us),
                    );
                    failures += 1;
                }
            }
        }
    }

    if let Some(save_path) = &options.save_baseline {
        if let Some(parent) = save_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| PerfGateError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let serialized = serde_json::to_string_pretty(&report)?;
        fs::write(save_path, serialized).map_err(|source| PerfGateError::Io {
            path: save_path.clone(),
            source,
        })?;
        println!("Saved perf baseline to {}", save_path.display());
    }

    if failures > 0 {
        return Err(PerfGateError::Violations { failures });
    }

    Ok(report)
}

fn spin_warmup_cpu(duration_ms: u64) {
    let start = Instant::now();
    let target = Duration::from_millis(duration_ms);
    let mut acc = 0x9E37_79B9_7F4A_7C15u64;
    while start.elapsed() < target {
        for _ in 0..1024 {
            acc = black_box(
                acc.wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407),
            );
        }
    }
    black_box(acc);
}

fn compile_package_perf_gate_binary(root: &Path, pkg: &str) -> Result<PathBuf, PerfGateError> {
    let out = Command::new("cargo")
        .current_dir(root)
        .args([
            "test",
            "--release",
            "--no-run",
            "--message-format=json",
            "-p",
            pkg,
            "--test",
            "perf_gate",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|source| PerfGateError::Spawn {
            program: "cargo".to_owned(),
            source,
        })?;

    if !out.status.success() {
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
        return Err(PerfGateError::CommandFailed {
            command: format!("cargo test --release --no-run -p {pkg} --test perf_gate"),
            status: out.status.to_string(),
            stderr: combined,
        });
    }

    let mut found = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<CargoArtifactMessage>(line) else {
            continue;
        };
        if msg.reason == "compiler-artifact"
            && msg
                .target
                .as_ref()
                .is_some_and(|target| target.name == "perf_gate")
            && let Some(exe) = msg.executable
        {
            found = Some(exe);
        }
    }

    found.ok_or_else(|| PerfGateError::MissingExecutable {
        package: pkg.to_owned(),
    })
}

fn execute_perf_gate_binary(
    root: &Path,
    pkg: &str,
    binary: &Path,
) -> Result<PerfGateReport, PerfGateError> {
    let out = Command::new(binary)
        .current_dir(root)
        .args(["--nocapture", "--test-threads=1"])
        .output()
        .map_err(|source| PerfGateError::Spawn {
            program: binary.display().to_string(),
            source,
        })?;

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let mut combined = stdout;
        combined.push_str(&stderr);
        return Err(PerfGateError::CommandFailed {
            command: format!("perf_gate ({pkg})"),
            status: out.status.to_string(),
            stderr: combined,
        });
    }

    let payload = stdout
        .lines()
        .find_map(|line| line.split_once(JSON_PREFIX).map(|(_, rest)| rest.trim()))
        .ok_or(PerfGateError::MissingPayload)?;
    let report: PerfGateReport = serde_json::from_str(payload)?;
    Ok(report)
}

fn sample_package_baseline(
    root: &Path,
    pkg: &str,
    exe: &Path,
) -> Result<PerfGateReport, PerfGateError> {
    spin_warmup_cpu(CPU_SPIN_WARMUP_MS);
    let mut samples = Vec::with_capacity(BASELINE_SAMPLE_ROUNDS + BASELINE_WARMUP_ROUNDS);
    for _ in 0..BASELINE_WARMUP_ROUNDS {
        let warm = execute_perf_gate_binary(root, pkg, exe)?;
        if !warm.invariants.iter().all(|inv| inv.passed) {
            samples.push(warm);
        }
    }
    for _ in 0..BASELINE_SAMPLE_ROUNDS {
        samples.push(execute_perf_gate_binary(root, pkg, exe)?);
    }
    merge_sampled_reports(samples)
}

fn has_baseline_regression(
    cur_report: &PerfGateReport,
    base_report: &PerfGateReport,
    max_regression_pct: f64,
) -> bool {
    let base_map: BTreeMap<&str, &PerfMetricSample> = base_report
        .metrics
        .iter()
        .map(|m| (m.name.as_str(), m))
        .collect();
    cur_report.metrics.iter().any(|metric| {
        base_map
            .get(metric.name.as_str())
            .and_then(|prev| evaluate_metric_regression(metric, prev, max_regression_pct))
            .is_some_and(|(_, regressed)| regressed)
    })
}

fn merge_sampled_reports(samples: Vec<PerfGateReport>) -> Result<PerfGateReport, PerfGateError> {
    let Some(first) = samples.first() else {
        return Err(PerfGateError::MissingPayload);
    };
    let mut merged = first.clone();
    for inv in &mut merged.invariants {
        for sample in &samples[1..] {
            if let Some(other) = sample.invariants.iter().find(|item| item.name == inv.name)
                && !other.passed
            {
                inv.actual = other.actual;
                inv.limit = other.limit;
                inv.passed = false;
            }
        }
    }
    for metric in &mut merged.metrics {
        let mut vals: Vec<f64> = samples
            .iter()
            .filter_map(|sample| {
                sample
                    .metrics
                    .iter()
                    .find(|item| item.name == metric.name)
                    .map(|item| item.median_us)
            })
            .collect();
        vals.sort_by(f64::total_cmp);
        let mid = vals.len() / 2;
        metric.median_us = if vals.len() % 2 == 1 {
            vals[mid]
        } else {
            (vals[mid - 1] + vals[mid]) * 0.5
        };
        if vals.len() >= 4 {
            metric.ci_low_us = Some(vals[1]);
            metric.ci_high_us = Some(vals[vals.len() - 2]);
        } else {
            metric.ci_low_us = vals.first().copied();
            metric.ci_high_us = vals.last().copied();
        }
    }
    Ok(merged)
}

fn evaluate_metric_regression(
    cur: &PerfMetricSample,
    base: &PerfMetricSample,
    max_regression_pct: f64,
) -> Option<(f64, bool)> {
    if base.median_us <= 0.0 {
        return None;
    }
    let delta_us = cur.median_us - base.median_us;
    let delta_pct = (delta_us / base.median_us) * 100.0;
    let cur_low = cur.ci_low_us.unwrap_or(cur.median_us);
    let base_high = base.ci_high_us.unwrap_or(base.median_us);
    let regressed =
        delta_us > MIN_REGRESSION_DELTA_US && delta_pct > max_regression_pct && cur_low > base_high;
    Some((delta_pct, regressed))
}

fn print_report(report: &PerfGateReport) {
    println!(
        "=== Perf Gate ({}/{} backend={}) ===",
        report.os, report.arch, report.backend
    );
    for inv in &report.invariants {
        let tag = if inv.passed { "PASS" } else { "FAIL" };
        println!(
            "  [{tag}] invariant {:<40} actual={:<6} limit={}",
            inv.name, inv.actual, inv.limit
        );
    }
    for metric in &report.metrics {
        let tag = if metric.median_us <= metric.max_us_redline {
            "PASS"
        } else {
            "FAIL"
        };
        println!(
            "  [{tag}] metric    {:<40} median={:>9.2}us redline={:>9.2}us",
            metric.name, metric.median_us, metric.max_us_redline
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn evaluate_metric_regression_enforces_floor_percentage_and_ci_separation() {
        assert_eq!(
            evaluate_metric_regression(&metric(10.0, None, None), &metric(0.0, None, None), 5.0),
            None
        );
        assert_eq!(
            evaluate_metric_regression(&metric(10.0, None, None), &metric(-1.0, None, None), 5.0),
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
    }
}
