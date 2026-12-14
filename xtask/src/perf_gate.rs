use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const JSON_PREFIX: &str = "PERF_GATE_JSON:";
const PERF_GATE_PACKAGES: [&str; 6] = [
    "ui",
    "candlestick",
    "order_book",
    "market_trade",
    "watch_list",
    "force_order",
];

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

    let mut combined_report: Option<PerfGateReport> = None;
    for pkg in PERF_GATE_PACKAGES {
        let pkg_report = run_package_perf_gate(root, pkg)?;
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

    if let Some(baseline_path) = &options.baseline {
        let raw = fs::read_to_string(baseline_path).map_err(|source| PerfGateError::Io {
            path: baseline_path.clone(),
            source,
        })?;
        let base: PerfGateReport = serde_json::from_str(&raw)?;
        let base_map: BTreeMap<&str, f64> = base
            .metrics
            .iter()
            .map(|m| (m.name.as_str(), m.median_us))
            .collect();
        for metric in &report.metrics {
            if let Some(&prev) = base_map.get(metric.name.as_str())
                && prev > 0.0
            {
                let delta_pct = ((metric.median_us - prev) / prev) * 100.0;
                println!(
                    "  [BASELINE] {:<38} cur={:>9.2}us base={:>9.2}us delta={:>+6.2}%",
                    metric.name, metric.median_us, prev, delta_pct
                );
                if delta_pct > options.max_regression_pct {
                    eprintln!(
                        "[FAIL REGRESSION] {}: +{:.2}% exceeds max {:.2}%",
                        metric.name, delta_pct, options.max_regression_pct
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

fn run_package_perf_gate(root: &Path, pkg: &str) -> Result<PerfGateReport, PerfGateError> {
    let out = Command::new("cargo")
        .current_dir(root)
        .args([
            "test",
            "--release",
            "-p",
            pkg,
            "--test",
            "perf_gate",
            "--",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .map_err(|source| PerfGateError::Spawn {
            program: "cargo".to_owned(),
            source,
        })?;

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let mut combined = stdout;
        combined.push_str(&stderr);
        return Err(PerfGateError::CommandFailed {
            command: format!("cargo test --release -p {pkg} --test perf_gate"),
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
