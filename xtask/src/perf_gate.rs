use std::{
    collections::{BTreeMap, HashSet},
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
pub(crate) const PERF_GATE_PACKAGES: [&str; 9] = [
    "ui",
    "widget",
    "widget_candlestick",
    "widget_order_book",
    "widget_market_trades",
    "widget_watchlist",
    "widget_liquidations",
    "widget_perpetual_metrics",
    "widget_volume_heatmap",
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
    #[error("invalid perf_gate report: {0}")]
    InvalidReport(String),
    #[error("baseline metric `{name}` is missing from the current perf_gate report")]
    MissingMetric { name: String },
    #[error("invalid perf-gate options: {0}")]
    InvalidOptions(String),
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
    if !options.max_regression_pct.is_finite() || options.max_regression_pct < 0.0 {
        return Err(PerfGateError::InvalidOptions(format!(
            "max_regression_pct must be finite and non-negative, got {}",
            options.max_regression_pct
        )));
    }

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
        validate_report(&base)?;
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
                if pkg_report.backend != acc.backend {
                    return Err(PerfGateError::InvalidReport(format!(
                        "inconsistent backend across packages: `{}` vs `{}` (package `{pkg}`)",
                        acc.backend, pkg_report.backend
                    )));
                }
                acc.invariants.extend(pkg_report.invariants);
                acc.metrics.extend(pkg_report.metrics);
            }
        }
    }
    let report = combined_report.ok_or(PerfGateError::MissingPayload)?;
    validate_report(&report)?;

    print_report(&report);

    let failures = evaluate_report(
        &report,
        loaded_baseline.as_ref(),
        options.max_regression_pct,
    )?;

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

pub(crate) fn validate_report(report: &PerfGateReport) -> Result<(), PerfGateError> {
    let backend = report.backend.trim();
    if backend.is_empty() {
        return Err(PerfGateError::InvalidReport(
            "backend must not be empty".to_owned(),
        ));
    }
    if (report.os.eq_ignore_ascii_case("windows") || cfg!(target_os = "windows"))
        && backend.eq_ignore_ascii_case("wgpu")
    {
        return Err(PerfGateError::InvalidReport(
            "wgpu backend is not allowed on Windows".to_owned(),
        ));
    }
    if (report.os.eq_ignore_ascii_case("macos") || cfg!(target_os = "macos"))
        && backend.eq_ignore_ascii_case("wgpu")
    {
        return Err(PerfGateError::InvalidReport(
            "wgpu backend is not allowed on macOS".to_owned(),
        ));
    }
    if report.metrics.is_empty() {
        return Err(PerfGateError::InvalidReport(
            "report must contain at least one metric".to_owned(),
        ));
    }

    let mut inv_names = HashSet::with_capacity(report.invariants.len());
    for inv in &report.invariants {
        if inv.name.trim().is_empty() {
            return Err(PerfGateError::InvalidReport(
                "invariant name must not be empty".to_owned(),
            ));
        }
        if !inv_names.insert(inv.name.as_str()) {
            return Err(PerfGateError::InvalidReport(format!(
                "duplicate invariant `{}`",
                inv.name
            )));
        }
    }

    let mut metric_names = HashSet::with_capacity(report.metrics.len());
    for m in &report.metrics {
        if m.name.trim().is_empty() {
            return Err(PerfGateError::InvalidReport(
                "metric name must not be empty".to_owned(),
            ));
        }
        if !metric_names.insert(m.name.as_str()) {
            return Err(PerfGateError::InvalidReport(format!(
                "duplicate metric `{}`",
                m.name
            )));
        }
        if !m.median_us.is_finite() || m.median_us < 0.0 {
            return Err(PerfGateError::InvalidReport(format!(
                "metric `{}` has invalid median_us: {}",
                m.name, m.median_us
            )));
        }
        if !m.max_us_redline.is_finite() || m.max_us_redline <= 0.0 {
            return Err(PerfGateError::InvalidReport(format!(
                "metric `{}` has invalid max_us_redline: {}",
                m.name, m.max_us_redline
            )));
        }
        match (m.ci_low_us, m.ci_high_us) {
            (Some(lo), Some(hi)) => {
                if !lo.is_finite()
                    || !hi.is_finite()
                    || lo < 0.0
                    || lo > hi
                    || m.median_us < lo
                    || m.median_us > hi
                {
                    return Err(PerfGateError::InvalidReport(format!(
                        "metric `{}` has invalid confidence interval [{lo}, {hi}] for median {}",
                        m.name, m.median_us
                    )));
                }
            }
            (None, None) => {}
            _ => {
                return Err(PerfGateError::InvalidReport(format!(
                    "metric `{}` must provide both ci_low_us and ci_high_us or neither",
                    m.name
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn evaluate_report(
    report: &PerfGateReport,
    baseline: Option<&PerfGateReport>,
    max_regression_pct: f64,
) -> Result<usize, PerfGateError> {
    validate_report(report)?;
    if !max_regression_pct.is_finite() || max_regression_pct < 0.0 {
        return Err(PerfGateError::InvalidOptions(format!(
            "max_regression_pct must be finite and non-negative, got {max_regression_pct}"
        )));
    }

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
        if !metric.median_us.is_finite() || metric.median_us > metric.max_us_redline {
            eprintln!(
                "[FAIL REDLINE] {}: median={:.2}us > redline={:.2}us",
                metric.name, metric.median_us, metric.max_us_redline
            );
            failures += 1;
        }
    }

    if let Some(base) = baseline {
        validate_report(base)?;
        let cur_map: BTreeMap<&str, &PerfMetricSample> = report
            .metrics
            .iter()
            .map(|m| (m.name.as_str(), m))
            .collect();
        for prev in &base.metrics {
            if !cur_map.contains_key(prev.name.as_str()) {
                return Err(PerfGateError::MissingMetric {
                    name: prev.name.clone(),
                });
            }
        }

        let base_map: BTreeMap<&str, &PerfMetricSample> =
            base.metrics.iter().map(|m| (m.name.as_str(), m)).collect();
        for metric in &report.metrics {
            if let Some(&prev) = base_map.get(metric.name.as_str())
                && let Some((delta_pct, regressed)) =
                    evaluate_metric_regression(metric, prev, max_regression_pct)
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
                        max_regression_pct,
                        metric.ci_low_us.unwrap_or(metric.median_us),
                        prev.ci_high_us.unwrap_or(prev.median_us),
                    );
                    failures += 1;
                }
            }
        }
    }

    Ok(failures)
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
        .env("KYTRIX_PERF_GATE_XTASK", "1")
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
    validate_report(&report)?;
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

pub(crate) fn merge_sampled_reports(
    samples: Vec<PerfGateReport>,
) -> Result<PerfGateReport, PerfGateError> {
    let Some(first) = samples.first() else {
        return Err(PerfGateError::MissingPayload);
    };
    for sample in &samples {
        validate_report(sample)?;
    }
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
        if vals.len() != samples.len() || vals.is_empty() {
            return Err(PerfGateError::InvalidReport(format!(
                "metric `{}` missing from one or more sampled reports",
                metric.name
            )));
        }
        if vals.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(PerfGateError::InvalidReport(format!(
                "metric `{}` contains non-finite or negative sample value",
                metric.name
            )));
        }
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

pub(crate) fn evaluate_metric_regression(
    cur: &PerfMetricSample,
    base: &PerfMetricSample,
    max_regression_pct: f64,
) -> Option<(f64, bool)> {
    if !cur.median_us.is_finite()
        || !base.median_us.is_finite()
        || !max_regression_pct.is_finite()
        || cur.median_us < 0.0
        || base.median_us <= 0.0
        || max_regression_pct < 0.0
    {
        return None;
    }

    let cur_low = match (cur.ci_low_us, cur.ci_high_us) {
        (Some(lo), Some(hi)) => {
            if !lo.is_finite()
                || !hi.is_finite()
                || lo < 0.0
                || lo > hi
                || cur.median_us < lo
                || cur.median_us > hi
            {
                return None;
            }
            lo
        }
        (None, None) => cur.median_us,
        _ => return None,
    };

    let base_high = match (base.ci_low_us, base.ci_high_us) {
        (Some(lo), Some(hi)) => {
            if !lo.is_finite()
                || !hi.is_finite()
                || lo < 0.0
                || lo > hi
                || base.median_us < lo
                || base.median_us > hi
            {
                return None;
            }
            hi
        }
        (None, None) => base.median_us,
        _ => return None,
    };

    let delta_us = cur.median_us - base.median_us;
    let delta_pct = (delta_us / base.median_us) * 100.0;
    if !delta_pct.is_finite() {
        return None;
    }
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
        let tag = if metric.median_us.is_finite() && metric.median_us <= metric.max_us_redline {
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
