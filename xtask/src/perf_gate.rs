use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::workspace::{self, WorkspaceError, WorkspaceGraph};

const JSON_PREFIX: &str = "PERF_GATE_JSON:";
const DEFAULT_BASELINE_ROUNDS: usize = 7;
const MIN_REGRESSION_DELTA_US: f64 = 5.0;
pub(crate) const PERF_GATE_PACKAGES: [&str; 11] = [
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
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PerfGateProfile {
    #[default]
    PerfGate,
    Release,
}

impl PerfGateProfile {
    pub fn from_arg(value: &str) -> Option<Self> {
        match value {
            "perf-gate" => Some(Self::PerfGate),
            "release" => Some(Self::Release),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerfGate => "perf-gate",
            Self::Release => "release",
        }
    }
}

#[derive(Deserialize)]
struct CargoArtifactMessage {
    reason: String,
    package_id: Option<String>,
    executable: Option<PathBuf>,
    target: Option<CargoTarget>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
    #[serde(default)]
    kind: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct PerfGateOptions {
    pub profile: PerfGateProfile,
    pub packages: Vec<String>,
    pub changed: bool,
    pub base: Option<String>,
    pub rounds: Option<usize>,
    pub save_baseline: Option<PathBuf>,
    pub baseline: Option<PathBuf>,
    pub max_regression_pct: f64,
}

impl Default for PerfGateOptions {
    fn default() -> Self {
        Self {
            profile: PerfGateProfile::PerfGate,
            packages: Vec::new(),
            changed: false,
            base: None,
            rounds: None,
            save_baseline: None,
            baseline: None,
            max_regression_pct: 5.0,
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
pub struct PerfGateReport {
    pub os: String,
    pub arch: String,
    pub backend: String,
    pub profile: String,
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
    #[error("perf_gate bench did not emit a `{JSON_PREFIX}` payload")]
    MissingPayload,
    #[error("failed to locate compiled perf_gate bench binary for package `{package}`")]
    MissingExecutable { package: String },
    #[error("invalid perf_gate report: {0}")]
    InvalidReport(String),
    #[error("baseline metric `{name}` is missing from the current perf_gate report")]
    MissingMetric { name: String },
    #[error("invalid perf-gate options: {0}")]
    InvalidOptions(String),
    #[error("failed to parse perf gate JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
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
    validate_options(options)?;

    let selected_packages = resolve_selected_packages(root, options)?;
    if selected_packages.is_empty() {
        println!("[PASS] perf-gate: 0 affected perf-gate package(s)");
        return Ok(PerfGateReport {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            backend: "none".to_owned(),
            profile: options.profile.as_str().to_owned(),
            metrics: Vec::new(),
        });
    }

    let profile_str = options.profile.as_str();
    let loaded_baseline = if let Some(baseline_path) = &options.baseline {
        let raw = fs::read_to_string(baseline_path).map_err(|source| PerfGateError::Io {
            path: baseline_path.clone(),
            source,
        })?;
        let base: PerfGateReport = serde_json::from_str(&raw)?;
        validate_report(&base)?;
        if base.profile != profile_str {
            return Err(PerfGateError::InvalidReport(format!(
                "baseline profile `{}` does not match current profile `{profile_str}`",
                base.profile
            )));
        }
        Some(base)
    } else {
        None
    };

    let sample_rounds = resolve_rounds(options)?;
    let graph = WorkspaceGraph::load(root)?;
    let executables = compile_perf_gate_binaries(root, &graph, &selected_packages, profile_str)?;

    let mut combined_report: Option<PerfGateReport> = None;
    for pkg in &selected_packages {
        let exe = executables
            .get(*pkg)
            .ok_or_else(|| PerfGateError::MissingExecutable {
                package: (*pkg).to_owned(),
            })?;
        let mut pkg_report = execute_perf_gate_binary(root, pkg, exe, profile_str, sample_rounds)?;
        if pkg_report.profile != profile_str {
            return Err(PerfGateError::InvalidReport(format!(
                "package `{pkg}` reported profile `{}` instead of `{profile_str}`",
                pkg_report.profile
            )));
        }
        let needs_confirm = has_redline_violation(&pkg_report)
            || loaded_baseline.as_ref().is_some_and(|base| {
                has_baseline_regression(&pkg_report, base, options.max_regression_pct)
            });
        if needs_confirm {
            pkg_report = execute_perf_gate_binary(root, pkg, exe, profile_str, sample_rounds)?;
            if pkg_report.profile != profile_str {
                return Err(PerfGateError::InvalidReport(format!(
                    "package `{pkg}` reported profile `{}` instead of `{profile_str}`",
                    pkg_report.profile
                )));
            }
        }
        merge_pkg_report(&mut combined_report, pkg, pkg_report)?;
    }
    let report = combined_report.ok_or(PerfGateError::MissingPayload)?;
    validate_report(&report)?;

    print_report(&report);

    let is_partial = !options.packages.is_empty() || options.changed;
    let failures = if is_partial {
        evaluate_report_inner(
            &report,
            loaded_baseline.as_ref(),
            options.max_regression_pct,
            false,
        )?
    } else {
        evaluate_report(
            &report,
            loaded_baseline.as_ref(),
            options.max_regression_pct,
        )?
    };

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

pub(crate) fn merge_pkg_report(
    combined: &mut Option<PerfGateReport>,
    pkg: &str,
    pkg_report: PerfGateReport,
) -> Result<(), PerfGateError> {
    match combined {
        None => *combined = Some(pkg_report),
        Some(acc) => {
            if acc.backend == "none" {
                acc.backend = pkg_report.backend;
            } else if pkg_report.backend != "none" && pkg_report.backend != acc.backend {
                return Err(PerfGateError::InvalidReport(format!(
                    "inconsistent backend across packages: `{}` vs `{}` (package `{pkg}`)",
                    acc.backend, pkg_report.backend
                )));
            }
            if pkg_report.profile != acc.profile {
                return Err(PerfGateError::InvalidReport(format!(
                    "inconsistent profile across packages: `{}` vs `{}` (package `{pkg}`)",
                    acc.profile, pkg_report.profile
                )));
            }
            acc.metrics.extend(pkg_report.metrics);
        }
    }
    Ok(())
}

pub(crate) fn resolve_rounds(options: &PerfGateOptions) -> Result<usize, PerfGateError> {
    let env_rounds = std::env::var("KYTRIX_PERF_ROUNDS").ok();
    resolve_rounds_with_env(options, env_rounds.as_deref())
}

pub(crate) fn resolve_rounds_with_env(
    options: &PerfGateOptions,
    env_rounds: Option<&str>,
) -> Result<usize, PerfGateError> {
    if let Some(rounds) = options.rounds {
        if rounds == 0 {
            return Err(PerfGateError::InvalidOptions(
                "`--rounds` must be >= 1".to_owned(),
            ));
        }
        return Ok(rounds);
    }
    if let Some(raw) = env_rounds {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let parsed = trimmed.parse::<usize>().map_err(|_| {
                PerfGateError::InvalidOptions(format!(
                    "`KYTRIX_PERF_ROUNDS` must be a positive integer, got `{raw}`"
                ))
            })?;
            if parsed == 0 {
                return Err(PerfGateError::InvalidOptions(
                    "`KYTRIX_PERF_ROUNDS` must be >= 1".to_owned(),
                ));
            }
            return Ok(parsed);
        }
    }
    let baseline_mode = options.save_baseline.is_some() || options.baseline.is_some();
    Ok(if baseline_mode {
        DEFAULT_BASELINE_ROUNDS
    } else {
        1
    })
}

pub(crate) fn validate_options(options: &PerfGateOptions) -> Result<(), PerfGateError> {
    if !options.max_regression_pct.is_finite() || options.max_regression_pct < 0.0 {
        return Err(PerfGateError::InvalidOptions(format!(
            "max_regression_pct must be finite and non-negative, got {}",
            options.max_regression_pct
        )));
    }
    if !options.packages.is_empty() && options.changed {
        return Err(PerfGateError::InvalidOptions(
            "cannot combine `--package` with `--changed`".to_owned(),
        ));
    }
    if options.base.is_some() && !options.changed {
        return Err(PerfGateError::InvalidOptions(
            "`--base` requires `--changed`".to_owned(),
        ));
    }
    if options.save_baseline.is_some() && (!options.packages.is_empty() || options.changed) {
        return Err(PerfGateError::InvalidOptions(
            "`--save-baseline` cannot be combined with `--package` or `--changed`".to_owned(),
        ));
    }
    resolve_rounds(options)?;
    for pkg in &options.packages {
        if !PERF_GATE_PACKAGES.contains(&pkg.as_str()) {
            return Err(PerfGateError::InvalidOptions(format!(
                "unknown perf-gate package `{pkg}`"
            )));
        }
    }
    Ok(())
}

pub(crate) fn resolve_selected_packages(
    root: &Path,
    options: &PerfGateOptions,
) -> Result<Vec<&'static str>, PerfGateError> {
    if !options.packages.is_empty() {
        let requested: HashSet<&str> = options.packages.iter().map(String::as_str).collect();
        return Ok(PERF_GATE_PACKAGES
            .iter()
            .copied()
            .filter(|pkg| requested.contains(pkg))
            .collect());
    }
    if options.changed {
        let graph = WorkspaceGraph::load(root)?;
        let changed = workspace::changed_files(root, options.base.as_deref())?;
        let affected: HashSet<String> = workspace::affected_packages(&graph, &changed)
            .into_iter()
            .collect();
        return Ok(PERF_GATE_PACKAGES
            .iter()
            .copied()
            .filter(|pkg| affected.contains(*pkg))
            .collect());
    }
    Ok(PERF_GATE_PACKAGES.to_vec())
}

pub(crate) fn validate_report(report: &PerfGateReport) -> Result<(), PerfGateError> {
    let backend = report.backend.trim();
    if backend.is_empty() {
        return Err(PerfGateError::InvalidReport(
            "backend must not be empty".to_owned(),
        ));
    }
    let profile = report.profile.trim();
    if PerfGateProfile::from_arg(profile).is_none() {
        return Err(PerfGateError::InvalidReport(format!(
            "invalid profile `{}` (expected `perf-gate` or `release`)",
            report.profile
        )));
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
    evaluate_report_inner(report, baseline, max_regression_pct, true)
}

pub(crate) fn evaluate_report_inner(
    report: &PerfGateReport,
    baseline: Option<&PerfGateReport>,
    max_regression_pct: f64,
    require_all_baseline_metrics: bool,
) -> Result<usize, PerfGateError> {
    validate_report(report)?;
    if !max_regression_pct.is_finite() || max_regression_pct < 0.0 {
        return Err(PerfGateError::InvalidOptions(format!(
            "max_regression_pct must be finite and non-negative, got {max_regression_pct}"
        )));
    }

    let mut failures = 0usize;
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
        if base.profile != report.profile {
            return Err(PerfGateError::InvalidReport(format!(
                "baseline profile `{}` does not match current profile `{}`",
                base.profile, report.profile
            )));
        }
        if base.os != report.os {
            return Err(PerfGateError::InvalidReport(format!(
                "baseline os `{}` does not match current os `{}`",
                base.os, report.os
            )));
        }
        if base.arch != report.arch {
            return Err(PerfGateError::InvalidReport(format!(
                "baseline arch `{}` does not match current arch `{}`",
                base.arch, report.arch
            )));
        }
        if require_all_baseline_metrics {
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

pub(crate) fn build_compile_command(
    root: &Path,
    selected_packages: &[&str],
    profile: &str,
) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args([
        "bench",
        "--profile",
        profile,
        "--no-run",
        "--message-format=json",
    ]);
    for pkg in selected_packages {
        cmd.arg("-p").arg(pkg);
    }
    cmd.args(["--bench", "perf_gate"]);
    cmd
}

pub(crate) fn parse_bench_executables(
    stdout: &str,
    graph: &WorkspaceGraph,
    selected_packages: &[&str],
) -> Result<BTreeMap<String, PathBuf>, PerfGateError> {
    let id_to_pkg: HashMap<&str, &str> = graph
        .packages
        .values()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let selected: HashSet<&str> = selected_packages.iter().copied().collect();
    let mut executables = BTreeMap::new();

    for line in stdout.lines() {
        let Ok(msg) = serde_json::from_str::<CargoArtifactMessage>(line) else {
            continue;
        };
        if msg.reason == "compiler-artifact"
            && msg
                .target
                .as_ref()
                .is_some_and(|t| t.name == "perf_gate" && t.kind.iter().any(|k| k == "bench"))
            && let Some(pkg_id) = msg.package_id.as_deref()
            && let Some(&pkg_name) = id_to_pkg.get(pkg_id)
            && selected.contains(pkg_name)
            && let Some(exe) = msg.executable
        {
            executables.insert(pkg_name.to_owned(), exe);
        }
    }

    for pkg in selected_packages {
        if !executables.contains_key(*pkg) {
            return Err(PerfGateError::MissingExecutable {
                package: (*pkg).to_owned(),
            });
        }
    }

    Ok(executables)
}

fn compile_perf_gate_binaries(
    root: &Path,
    graph: &WorkspaceGraph,
    selected_packages: &[&str],
    profile: &str,
) -> Result<BTreeMap<String, PathBuf>, PerfGateError> {
    let mut cmd = build_compile_command(root, selected_packages, profile);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = cmd.output().map_err(|source| PerfGateError::Spawn {
        program: "cargo".to_owned(),
        source,
    })?;

    if !out.status.success() {
        let args: Vec<String> = cmd
            .get_args()
            .map(OsStr::to_string_lossy)
            .map(|s| s.into_owned())
            .collect();
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
        return Err(PerfGateError::CommandFailed {
            command: format!("cargo {}", args.join(" ")),
            status: out.status.to_string(),
            stderr: combined,
        });
    }

    parse_bench_executables(
        &String::from_utf8_lossy(&out.stdout),
        graph,
        selected_packages,
    )
}

pub(crate) fn build_perf_gate_command(
    root: &Path,
    binary: &Path,
    profile: &str,
    rounds: usize,
) -> Command {
    let mut cmd = Command::new(binary);
    cmd.current_dir(root)
        .env("KYTRIX_PERF_GATE_XTASK", "1")
        .env("KYTRIX_PERF_PROFILE", profile)
        .env("KYTRIX_PERF_ROUNDS", rounds.to_string());
    cmd
}

fn execute_perf_gate_binary(
    root: &Path,
    pkg: &str,
    binary: &Path,
    profile: &str,
    rounds: usize,
) -> Result<PerfGateReport, PerfGateError> {
    let out = build_perf_gate_command(root, binary, profile, rounds)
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

pub(crate) fn has_redline_violation(report: &PerfGateReport) -> bool {
    report
        .metrics
        .iter()
        .any(|metric| !metric.median_us.is_finite() || metric.median_us > metric.max_us_redline)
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
        "=== Perf Gate ({}/{} backend={} profile={}) ===",
        report.os, report.arch, report.backend, report.profile
    );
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
