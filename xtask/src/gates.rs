//! `cargo xtask gates`: the typed three-platform gate runner.
//!
//! The flow is the one `.review/p1-gates.ps1` (local Windows) and
//! `.review/p1-remote.ps1` (macOS/Linux over ssh) established by hand: the same
//! commands, the same remote scratch-clone / shared-target protocol, and the
//! same host lock, so a migration gate run can never race a reviewer's run on
//! the same host. What this adds is that the commands are a plan of typed
//! records: every command is echoed before it runs, every command reports its
//! exit code and elapsed time, and any failure makes the process exit non-zero
//! with the failed commands named at the end.

mod baseline;
mod bench;
mod docs;
mod remote;
mod startup;

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use remote::RemoteMarker;
use thiserror::Error;

/// The crate whose gates carry the extra feature sets and test suites.
const UI_CORE: &str = "ui_core";

/// The product crate whose layer gates include a release build (plan §2.4).
const KYTRIX: &str = "kytrix";

/// `rustfmt` and `clippy` live in the nightly toolchain of this workspace.
const NIGHTLY: &str = "+nightly";

/// `ui_core`'s test run with the features the P1/P2 baselines used.
const UI_CORE_TEST_FEATURES: &str = "hud,test-support";

/// The `snapshot` and `gui_smoke` suites run with the P1/P2 scripts' feature set
/// (`test-support` alone), so their golden/GUI evidence stays comparable with the
/// historical `.review/p1-*` logs.
const UI_CORE_TEST_SUPPORT: &str = "test-support";

const UI_CORE_PROBE_FEATURE: &str = "perf-probe";

const UI_CORE_SOURCE_DIR: &str = "crates/ui_core/src";

const SYNC_SUBMIT_SOURCE: &str = "window/frame.rs";

const SYNC_SUBMIT_WRAPPER: &str = "fn inline_submit(";

const SYNC_SUBMIT_CFG: &str =
    "#[cfg(any(test, feature = \"test-support\", feature = \"perf-probe\"))]";

const SYNC_SUBMIT_CALL: &str = "renderer.publish(";

const SYNC_SUBMIT_API: &str = "Renderer::publish";

const UI_THREAD_BLOCKING_TOKENS: [&str; 3] = ["wait", "fence", "present"];

const UI_THREAD_TOKEN_WHITELIST: [&str; 3] = ["presented_at", "present_cpu_ns", "wait_value"];

const UI_CORE_RELEASE_RLIB: &str = "libui_core.rlib";

const RELEASE_CPU_TEST: &str = "app::scroll_motion_tests::a_compositor_scrolled_frame_costs_the_ui_no_more_than_two_microseconds";

const RENDERER_CONTROL_SYMBOL: &str = "8Renderer4poll";

const SYNC_SUBMIT_SYMBOLS: [&str; 2] = ["8Renderer7publish", "14WindowRenderer7publish"];

const ALL_TARGETS: &[&str] = &["--all-targets"];

const UI_CORE_LINT_TARGETS: &[&str] = &["--lib", "--tests", "--examples"];

const UI_CORE_BENCH_TARGETS: &[&str] = &["--benches"];

/// How long a remote run waits for the shared host lock by default.
const DEFAULT_LOCK_TIMEOUT_SECS: u64 = 1800;

const DEFAULT_BENCH_RUNS: u32 = 3;

/// Output lines kept per stream for failure diagnostics; the log keeps it all.
const HEAD_LINES: usize = 40;

/// Trailing stderr lines kept for failures that explain themselves at the end
/// (a linker error, a write that hit ENOSPC, a process killed mid-build).
const TAIL_LINES: usize = 20;

/// Which host a gate command runs on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Platform {
    Win,
    Mac,
    Linux,
}

impl Platform {
    fn from_arg(value: &str) -> Option<Self> {
        match value {
            "win" => Some(Self::Win),
            "mac" => Some(Self::Mac),
            "linux" => Some(Self::Linux),
            _ => None,
        }
    }

    fn local() -> Self {
        match std::env::consts::OS {
            "macos" => Self::Mac,
            "linux" => Self::Linux,
            _ => Self::Win,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Win => "win",
            Self::Mac => "mac",
            Self::Linux => "linux",
        }
    }

    /// The `~/.ssh/config` alias; the local Windows host has none.
    fn ssh_host(self) -> Option<&'static str> {
        match self {
            Self::Win => None,
            Self::Mac => Some("my_macos"),
            Self::Linux => Some("my_ubuntu"),
        }
    }

    /// The git remote that mirrors this repository as a bare repo on the host.
    fn git_remote(self) -> Option<&'static str> {
        match self {
            Self::Win => None,
            Self::Mac => Some("mac"),
            Self::Linux => Some("linux"),
        }
    }
}

/// Which gate set a run executes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Fast,
    Quick,
    Layer,
    /// Release builds of the scope (plan §2.4, `.review/p1-gates.ps1`'s `release`).
    Release,
    Bench,
    Docs,
    Startup,
    /// The `ui_core` acceptance harness in its headless CPU mode
    /// (`.review/p1-remote.ps1`'s `acceptance-cpu`).
    Accept,
    /// Every step the selected hosts can run: `quick` plus `layer`.
    All,
}

impl Step {
    fn from_arg(value: &str) -> Option<Self> {
        match value {
            "fast" => Some(Self::Fast),
            "quick" => Some(Self::Quick),
            "layer" => Some(Self::Layer),
            "release" => Some(Self::Release),
            "bench" => Some(Self::Bench),
            "docs" => Some(Self::Docs),
            "startup" => Some(Self::Startup),
            "accept" => Some(Self::Accept),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Quick => "quick",
            Self::Layer => "layer",
            Self::Release => "release",
            Self::Bench => "bench",
            Self::Docs => "docs",
            Self::Startup => "startup",
            Self::Accept => "accept",
            Self::All => "all",
        }
    }
}

/// The packages a run covers.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Scope {
    /// Every workspace member (`--workspace`, or `--all` for `cargo fmt`).
    Workspace,
    Crates(Vec<String>),
}

impl Scope {
    fn from_arg(value: &str) -> Result<Self, GateError> {
        if value == "all" {
            return Ok(Self::Workspace);
        }

        let mut crates: Vec<String> = Vec::new();
        for name in value.split(',') {
            let name = name.trim();
            if name.is_empty() {
                return Err(GateError::EmptyScope);
            }
            let valid = name.chars().all(|character| {
                character.is_ascii_lowercase()
                    || character.is_ascii_digit()
                    || character == '-'
                    || character == '_'
            });
            if !valid {
                return Err(GateError::InvalidCrateName(name.to_owned()));
            }
            if !crates.iter().any(|existing| existing == name) {
                crates.push(name.to_owned());
            }
        }

        Ok(Self::Crates(crates))
    }

    fn render(&self) -> String {
        match self {
            Self::Workspace => "all".to_owned(),
            Self::Crates(crates) => crates.join(","),
        }
    }

    fn includes(&self, name: &str) -> bool {
        match self {
            Self::Workspace => true,
            Self::Crates(crates) => crates.iter().any(|crate_name| crate_name == name),
        }
    }

    /// The packages whose gates run with default features: everything in scope
    /// except `ui_core`, whose gates run with the P1/P2 feature sets instead.
    /// `None` when the scope is `ui_core` alone.
    fn default_feature_packages(&self) -> Option<PackageSelection> {
        match self {
            Self::Workspace => Some(PackageSelection::WorkspaceExceptUiCore),
            Self::Crates(crates) => {
                let names = crates
                    .iter()
                    .filter(|name| name.as_str() != UI_CORE)
                    .cloned()
                    .collect::<Vec<_>>();
                if names.is_empty() {
                    None
                } else {
                    Some(PackageSelection::Crates(names))
                }
            }
        }
    }
}

/// How a cargo command names the packages it covers.
#[derive(Clone, Debug, Eq, PartialEq)]
enum PackageSelection {
    WorkspaceExceptUiCore,
    Crates(Vec<String>),
}

impl PackageSelection {
    fn push_args(&self, args: &mut Vec<String>) {
        match self {
            // `ui_core` has its own command with the feature sets, so the
            // default-feature pass excludes it instead of testing it twice.
            Self::WorkspaceExceptUiCore => {
                args.push("--workspace".to_owned());
                args.push("--exclude".to_owned());
                args.push(UI_CORE.to_owned());
            }
            Self::Crates(crates) => push_package_args(crates, args),
        }
    }
}

/// One `cargo` invocation of a platform's gate plan.
#[derive(Clone, Debug, Eq, PartialEq)]
struct CargoCommand {
    /// Short name used by the console and the remote markers.
    label: String,
    /// Arguments after `cargo`; `+nightly` comes first for fmt and clippy.
    args: Vec<String>,
    env: Vec<(String, String)>,
}

impl CargoCommand {
    fn render(&self) -> String {
        let mut rendered = String::new();
        for (name, value) in &self.env {
            rendered.push_str(name);
            rendered.push_str("='");
            rendered.push_str(value);
            rendered.push_str("' ");
        }
        rendered.push_str("cargo ");
        rendered.push_str(&self.args.join(" "));
        rendered
    }
}

/// The gate commands of one platform, in execution order.
struct PlatformPlan {
    platform: Platform,
    step: Step,
    commands: Vec<CargoCommand>,
}

/// The branch and scratch directory a remote run uses on every host.
struct RemoteNames {
    branch: String,
    directory: String,
}

/// What `--platform`, `--scope`, `--step` and friends resolved to.
#[derive(Debug)]
pub struct GatesConfig {
    platforms: Vec<Platform>,
    scope: Scope,
    step: Step,
    log: Option<PathBuf>,
    remote_dir: Option<String>,
    lock_timeout_secs: u64,
    record: bool,
    dry_run: bool,
    runs: u32,
    notes: Vec<String>,
}

/// Parses the arguments of `cargo xtask gates`.
pub fn parse_args(mut args: impl Iterator<Item = String>) -> Result<GatesConfig, GateError> {
    let mut platforms: Option<Vec<Platform>> = None;
    let mut scope: Option<Scope> = None;
    let mut step: Option<Step> = None;
    let mut log: Option<PathBuf> = None;
    let mut remote_dir: Option<String> = None;
    let mut lock_timeout_secs = DEFAULT_LOCK_TIMEOUT_SECS;
    let mut record = false;
    let mut dry_run = false;
    let mut runs: Option<u32> = None;
    let mut notes: Vec<String> = Vec::new();
    let mut seen = [false; 9];

    while let Some(argument) = args.next() {
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (argument.as_str(), None),
        };
        let option = match name {
            "--platform" => Some(0),
            "--scope" => Some(1),
            "--step" => Some(2),
            "--log" => Some(3),
            "--remote-dir" => Some(4),
            "--lock-timeout-secs" => Some(5),
            "--record" => Some(6),
            "--dry-run" => Some(7),
            "--runs" => Some(8),
            _ => None,
        };
        // Last-wins would silently drop half of a mistyped invocation, so a
        // repeated option is a usage error instead.
        if let Some(index) = option
            && std::mem::replace(&mut seen[index], true)
        {
            return Err(GateError::DuplicateOption(name.to_owned()));
        }
        match name {
            "--platform" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--platform"))?;
                platforms = Some(match value.as_str() {
                    "all" => vec![Platform::Win, Platform::Mac, Platform::Linux],
                    other => vec![
                        Platform::from_arg(other)
                            .ok_or_else(|| GateError::InvalidPlatform(other.to_owned()))?,
                    ],
                });
            }
            "--scope" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--scope"))?;
                scope = Some(Scope::from_arg(&value)?);
            }
            "--step" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--step"))?;
                step = Some(
                    Step::from_arg(&value).ok_or_else(|| GateError::InvalidStep(value.clone()))?,
                );
            }
            "--log" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--log"))?;
                log = Some(PathBuf::from(value));
            }
            "--remote-dir" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--remote-dir"))?;
                remote_dir = Some(validate_remote_directory(&value)?);
            }
            "--lock-timeout-secs" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--lock-timeout-secs"))?;
                lock_timeout_secs = value
                    .parse::<u64>()
                    .ok()
                    .filter(|seconds| *seconds > 0)
                    .ok_or_else(|| GateError::InvalidLockTimeout(value.clone()))?;
            }
            "--record" => {
                if inline.is_some() {
                    return Err(GateError::FlagValue("--record"));
                }
                record = true;
            }
            "--dry-run" => {
                if inline.is_some() {
                    return Err(GateError::FlagValue("--dry-run"));
                }
                dry_run = true;
            }
            "--runs" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--runs"))?;
                runs = Some(
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|count| *count > 0)
                        .ok_or(GateError::InvalidRuns(value.clone()))?,
                );
            }
            "--note" => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or(GateError::MissingValue("--note"))?;
                let text = value.trim();
                if text.is_empty() {
                    return Err(GateError::NoteEmpty);
                }
                notes.push(text.to_owned());
            }
            other => return Err(GateError::UnknownOption(other.to_owned())),
        }
    }

    let step = step.ok_or(GateError::MissingOption("--step"))?;
    let runs = runs.unwrap_or(DEFAULT_BENCH_RUNS);
    if record && !matches!(step, Step::Bench | Step::Startup) {
        return Err(GateError::FlagNeedsBenchOrStartup("--record"));
    }
    if dry_run && step != Step::Bench {
        return Err(GateError::FlagNeedsBench("--dry-run"));
    }
    if record && dry_run {
        return Err(GateError::RecordDryRun);
    }
    if seen[8] && step != Step::Bench {
        return Err(GateError::FlagNeedsBench("--runs"));
    }
    if !notes.is_empty() && (!record || step != Step::Bench) {
        return Err(GateError::NoteNeedsBenchRecord);
    }

    Ok(GatesConfig {
        platforms: platforms.ok_or(GateError::MissingOption("--platform"))?,
        scope: scope.ok_or(GateError::MissingOption("--scope"))?,
        step,
        log,
        remote_dir,
        lock_timeout_secs,
        record,
        dry_run,
        runs,
        notes,
    })
}

/// Runs the gate plan and reports whether every command passed.
///
/// A failed command does not stop the remaining commands on its host: the whole
/// plan runs so that one invocation shows every failure, and the caller exits
/// non-zero once the summary has named them.
pub fn run(root: &Path, config: &GatesConfig) -> Result<bool, GateError> {
    let plans = build_plan(config)?;
    let log_path = config
        .log
        .clone()
        .unwrap_or_else(|| default_log_path(root, config));
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| GateError::LogDirectory {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    // The log file is this run's evidence, so an explicit `--log` path is
    // truncated: appending would mix a previous run's failures into this one's.
    let log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .map_err(|source| GateError::LogOpen {
            path: log_path.clone(),
            source,
        })?;
    let output = Output::new(log);
    let started = Instant::now();

    output.line(StreamKind::Stdout, "== kytrix gates ==");
    output.line(
        StreamKind::Stdout,
        &format!("   platform: {}", platform_label(&config.platforms)),
    );
    output.line(
        StreamKind::Stdout,
        &format!("   step:     {}", config.step.name()),
    );
    output.line(
        StreamKind::Stdout,
        &format!("   scope:    {}", config.scope.render()),
    );
    output.line(
        StreamKind::Stdout,
        &format!("   checkout: {}", root.display()),
    );
    output.line(
        StreamKind::Stdout,
        &format!("   log:      {}", log_path.display()),
    );

    let local_platform = Platform::local();
    let remote_names = if plans
        .iter()
        .any(|plan| plan.platform != local_platform && plan.platform.ssh_host().is_some())
    {
        Some(remote_names(config, root)?)
    } else {
        None
    };

    for plan in &plans {
        let host = match plan.platform.ssh_host() {
            Some(host) if plan.platform != local_platform => format!(" (ssh {host})"),
            _ => String::new(),
        };
        output.line(
            StreamKind::Stdout,
            &format!("== plan [{}]{host} ==", plan.platform.name()),
        );
        for (index, command) in plan.commands.iter().enumerate() {
            output.line(
                StreamKind::Stdout,
                &format!("  {}. {}", index + 1, command.render()),
            );
        }
    }

    if config.step == Step::Docs {
        let report = docs::check_section_references(root)?;
        report.render(&output);
        let matrix = docs::check_semantics_matrix(root)?;
        matrix.render(&output);
        let research = docs::check_cited_documents(root)?;
        research.render(&output);
        let missing = report.missing_gate_sections().to_vec();
        if !missing.is_empty() {
            return Err(GateError::DesignAnchors {
                path: docs::design_doc_path(root),
                missing,
            });
        }
        if matrix.entries != docs::SEMANTICS_MATRIX_ENTRIES {
            return Err(GateError::SemanticsMatrixEntries {
                path: docs::semantics_matrix_path(root),
                found: matrix.entries,
                expected: docs::SEMANTICS_MATRIX_ENTRIES,
            });
        }
    }

    let mut results: Vec<GateResult> = Vec::with_capacity(plans.len() + 1);
    if config.step == Step::Startup {
        results.extend(startup::run(root, &output, config)?);
    } else if config.step == Step::Bench {
        results.extend(bench::run(root, &output, config)?);
    } else {
        for plan in &plans {
            let platform_results = if plan.platform == local_platform {
                run_local_plan(root, plan, &output)?
            } else if plan.platform.ssh_host().is_some() {
                let names = remote_names
                    .as_ref()
                    .ok_or(GateError::NotRemote(plan.platform.name()))?;
                remote::run(root, plan, config, names, &output)?
            } else {
                return Err(GateError::NotRemote(plan.platform.name()));
            };
            for result in &platform_results {
                print_result(&output, result);
            }
            results.extend(platform_results);
        }
    }

    let local_check = config.scope.includes(UI_CORE)
        && matches!(
            config.step,
            Step::Fast | Step::Layer | Step::All | Step::Release
        )
        && plans.iter().any(|plan| plan.platform == local_platform);
    if local_check {
        let source = source_gate(root, &output);
        print_result(&output, &source);
        results.push(source);
        if config.step == Step::Release {
            let symbols = release_symbol_gate(root, &output);
            print_result(&output, &symbols);
            results.push(symbols);
            let cpu = release_cpu_gate(root, &output)?;
            print_result(&output, &cpu);
            results.push(cpu);
        }
    }

    print_summary(&output, &results, started.elapsed(), &log_path);

    if let Some(source) = output.take_log_error() {
        return Err(GateError::LogWrite { source });
    }

    Ok(all_passed(&results))
}

/// Whether every command of a run passed.
///
/// This is the single place the exit-code contract is decided: the process exits
/// non-zero as soon as any command reports anything other than exit 0, including
/// a command that produced no exit status at all. An empty result set is not a
/// pass either: a run that executed nothing has gated nothing.
fn all_passed(results: &[GateResult]) -> bool {
    !results.is_empty() && results.iter().all(|result| result.exit_code == Some(0))
}

fn run_local_plan(
    root: &Path,
    plan: &PlatformPlan,
    output: &Output,
) -> Result<Vec<GateResult>, GateError> {
    let mut results = Vec::with_capacity(plan.commands.len());
    for (index, command) in plan.commands.iter().enumerate() {
        output.line(
            StreamKind::Stdout,
            &format!(
                "---- [{}] {}/{} {}",
                plan.platform.name(),
                index + 1,
                plan.commands.len(),
                command.render()
            ),
        );
        let process = stream_command(
            "cargo",
            &command.args,
            &command.env,
            root,
            Stdio::null(),
            output,
        )?;
        results.push(GateResult {
            platform: plan.platform,
            label: command.label.clone(),
            command: command.render(),
            exit_code: process.exit_code,
            elapsed: process.elapsed,
        });
    }
    Ok(results)
}

/// One finished gate command.
#[derive(Debug)]
struct GateResult {
    platform: Platform,
    label: String,
    command: String,
    exit_code: Option<i32>,
    elapsed: Duration,
}

/// Whether a step has anything to run on `platform`.
fn step_runs_on(step: Step, platform: Platform) -> bool {
    match step {
        Step::Fast | Step::Bench | Step::Startup => platform == Platform::Win,
        Step::Quick => platform != Platform::Win,
        Step::Layer | Step::Release | Step::Docs | Step::Accept | Step::All => true,
    }
}

/// Builds the plan for the selected platforms.
///
/// `--platform` selects hosts and the step decides which of them it runs on, so
/// `--platform all --step quick` is the two remote hosts, `--platform all --step
/// all` is both remote checks plus the full set everywhere, and `--platform all
/// --step layer` is all three hosts. A selection that leaves the step nothing to
/// run is an error instead of a silent no-op.
fn build_plan(config: &GatesConfig) -> Result<Vec<PlatformPlan>, GateError> {
    let platforms = config
        .platforms
        .iter()
        .copied()
        .filter(|platform| step_runs_on(config.step, *platform))
        .collect::<Vec<_>>();
    match config.step {
        Step::Fast | Step::Bench | Step::Startup if platforms.is_empty() => {
            return Err(GateError::LocalOnlyStep(config.step.name()));
        }
        Step::Quick if platforms.is_empty() => return Err(GateError::QuickNeedsRemote),
        _ => {}
    }
    if matches!(
        config.step,
        Step::Bench | Step::Docs | Step::Startup | Step::Accept
    ) && !config.scope.includes(UI_CORE)
    {
        return Err(GateError::StepNeedsUiCore(config.step.name()));
    }

    Ok(platforms
        .into_iter()
        .map(|platform| PlatformPlan {
            platform,
            step: config.step,
            commands: commands_for(config.step, platform, &config.scope),
        })
        .collect())
}

fn commands_for(step: Step, platform: Platform, scope: &Scope) -> Vec<CargoCommand> {
    let mut commands: Vec<CargoCommand> = Vec::with_capacity(9);

    // `quick` is the cheap remote compile check, so it goes first: a broken
    // compile fails the run before the full test set is spent on it.
    if matches!(step, Step::Quick | Step::All) && platform != Platform::Win {
        commands.extend(check_commands(scope));
    }
    match step {
        Step::Quick => {}
        Step::Fast => commands.extend(gate_commands(scope, false)),
        Step::Layer | Step::All => {
            // `layer` runs the ignored `gui_smoke` suite on every platform: it is
            // offscreen on all three (Windows WARP/D3D12, macOS Metal, Linux
            // Vulkan via lavapipe), and the P1/P2 baselines ran it on mac and
            // linux as well as on Windows.
            commands.extend(gate_commands(scope, true));
            // Plan §2.4: a layer run that involves the product crate also checks
            // that it still builds in release mode.
            if scope.includes(KYTRIX) {
                let packages = PackageSelection::Crates(vec![KYTRIX.to_owned()]);
                commands.push(CargoCommand {
                    label: format!("release({KYTRIX})"),
                    args: release_args(&packages, false),
                    env: Vec::new(),
                });
            }
        }
        Step::Release => commands.extend(release_commands(scope)),
        Step::Bench => commands.extend(bench::cargo_commands()),
        Step::Docs => commands.extend(docs::commands()),
        Step::Startup => {}
        Step::Accept => commands.extend(accept_commands()),
    }

    commands
}

fn check_commands(scope: &Scope) -> Vec<CargoCommand> {
    let mut commands = Vec::with_capacity(3);
    if let Some(packages) = scope.default_feature_packages() {
        commands.push(CargoCommand {
            label: "check".to_owned(),
            args: check_args(&packages, ALL_TARGETS, FeatureSelection::Default),
            env: Vec::new(),
        });
    }
    if scope.includes(UI_CORE) {
        let ui_core = PackageSelection::Crates(vec![UI_CORE.to_owned()]);
        commands.push(CargoCommand {
            label: "check(ui_core,all-features)".to_owned(),
            args: check_args(&ui_core, UI_CORE_LINT_TARGETS, FeatureSelection::All),
            env: Vec::new(),
        });
        commands.push(CargoCommand {
            label: "check(ui_core,benches,perf-probe)".to_owned(),
            args: check_args(
                &ui_core,
                UI_CORE_BENCH_TARGETS,
                FeatureSelection::NoDefaultProbe,
            ),
            env: Vec::new(),
        });
    }
    commands
}

/// The fmt/clippy/test/snapshot set that `fast` and `layer` share on every host.
fn gate_commands(scope: &Scope, gui_smoke: bool) -> Vec<CargoCommand> {
    let mut commands = vec![CargoCommand {
        label: "fmt".to_owned(),
        args: fmt_args(scope),
        env: Vec::new(),
    }];

    if let Some(packages) = scope.default_feature_packages() {
        commands.push(CargoCommand {
            label: "clippy".to_owned(),
            args: clippy_args(&packages, ALL_TARGETS, FeatureSelection::Default),
            env: Vec::new(),
        });
        commands.push(CargoCommand {
            label: "test".to_owned(),
            args: test_args(&packages, None),
            env: Vec::new(),
        });
    }

    if scope.includes(UI_CORE) {
        let ui_core = PackageSelection::Crates(vec![UI_CORE.to_owned()]);
        commands.push(CargoCommand {
            label: "clippy(ui_core,all-features)".to_owned(),
            args: clippy_args(&ui_core, UI_CORE_LINT_TARGETS, FeatureSelection::All),
            env: Vec::new(),
        });
        commands.push(CargoCommand {
            label: "clippy(ui_core,benches,perf-probe)".to_owned(),
            args: clippy_args(
                &ui_core,
                UI_CORE_BENCH_TARGETS,
                FeatureSelection::NoDefaultProbe,
            ),
            env: Vec::new(),
        });
        commands.push(CargoCommand {
            label: format!("test(ui_core,{UI_CORE_TEST_FEATURES})"),
            args: test_args(&ui_core, Some(UI_CORE_TEST_FEATURES)),
            env: Vec::new(),
        });
        let mut snapshot = test_args(&ui_core, Some(UI_CORE_TEST_SUPPORT));
        snapshot.push("--test".to_owned());
        snapshot.push("snapshot".to_owned());
        commands.push(CargoCommand {
            label: "snapshot".to_owned(),
            args: snapshot,
            env: Vec::new(),
        });

        if gui_smoke {
            let mut gui_smoke = test_args(&ui_core, Some(UI_CORE_TEST_SUPPORT));
            for argument in ["--test", "gui_smoke", "--", "--ignored", "--nocapture"] {
                gui_smoke.push(argument.to_owned());
            }
            commands.push(CargoCommand {
                label: "gui-smoke".to_owned(),
                args: gui_smoke,
                env: Vec::new(),
            });
        }
    }

    commands
}

/// The `--step release` set: every package of the scope in release mode.
fn release_commands(scope: &Scope) -> Vec<CargoCommand> {
    let mut commands = Vec::with_capacity(2);
    if let Some(packages) = scope.default_feature_packages() {
        commands.push(CargoCommand {
            label: "release".to_owned(),
            args: release_args(&packages, false),
            env: Vec::new(),
        });
    }
    if scope.includes(UI_CORE) {
        // `.review/p1-gates.ps1`'s `release` step builds `ui_core` with
        // `--all-features`, so the released feature surface is the full one.
        let ui_core = PackageSelection::Crates(vec![UI_CORE.to_owned()]);
        commands.push(CargoCommand {
            label: "release(ui_core,all-features)".to_owned(),
            args: release_args(&ui_core, true),
            env: Vec::new(),
        });
        commands.push(CargoCommand {
            label: "release(ui_core,no-feature)".to_owned(),
            args: release_args(&ui_core, false),
            env: Vec::new(),
        });
    }
    commands
}

fn rust_sources(directory: &Path, into: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("read {}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", directory.display()))?;
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, into)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            into.push(path);
        }
    }
    Ok(())
}

fn function_body_range(text: &str, signature_start: usize) -> Option<Range<usize>> {
    let mut open = None;
    let mut depth = 0_usize;
    let mut chars = text[signature_start..].char_indices().peekable();
    while let Some((offset, character)) = chars.next() {
        let absolute = signature_start + offset;
        match character {
            '{' => {
                depth += 1;
                open.get_or_insert(absolute);
            }
            '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open? + 1..absolute);
                }
            }
            '"' => {
                while let Some((_, character)) = chars.next() {
                    match character {
                        '\\' => {
                            let _ = chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '\'' => {
                let mut lookahead = chars.clone();
                match lookahead.next() {
                    Some((_, '\\')) => {
                        let _ = lookahead.next();
                        if let Some((_, '\'')) = lookahead.next() {
                            chars = lookahead;
                        }
                    }
                    Some((_, _)) => {
                        if let Some((_, '\'')) = lookahead.next() {
                            chars = lookahead;
                        }
                    }
                    None => {}
                }
            }
            '/' => match chars.peek() {
                Some((_, '/')) => {
                    for (_, character) in chars.by_ref() {
                        if character == '\n' {
                            break;
                        }
                    }
                }
                Some((_, '*')) => {
                    let _ = chars.next();
                    let mut previous = '\0';
                    for (_, character) in chars.by_ref() {
                        if previous == '*' && character == '/' {
                            break;
                        }
                        previous = character;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    None
}

fn blocking_ui_thread_token(text: &str) -> Option<(&str, &str)> {
    for token in text.split(|character: char| !(character.is_alphanumeric() || character == '_')) {
        if token.is_empty()
            || UI_THREAD_TOKEN_WHITELIST
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(token))
        {
            continue;
        }
        let lowered = token.to_ascii_lowercase();
        if let Some(blocked) = UI_THREAD_BLOCKING_TOKENS
            .iter()
            .find(|blocked| lowered.contains(**blocked))
        {
            return Some((token, blocked));
        }
    }
    None
}

fn check_sync_submit_call_sites(root: &Path) -> Result<(), String> {
    let source_dir = root.join(UI_CORE_SOURCE_DIR);
    let mut files = Vec::new();
    rust_sources(&source_dir, &mut files)?;
    let allowed = source_dir.join(SYNC_SUBMIT_SOURCE);
    for path in &files {
        let text = fs::read_to_string(path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if (text.contains(SYNC_SUBMIT_CALL) || text.contains(SYNC_SUBMIT_API)) && path != &allowed {
            return Err(format!(
                "{}: references the synchronous submit API; only {} may do so",
                path.display(),
                allowed.display()
            ));
        }
    }
    let text = fs::read_to_string(&allowed)
        .map_err(|error| format!("read {}: {error}", allowed.display()))?;
    let call = text.find(SYNC_SUBMIT_CALL).ok_or_else(|| {
        format!(
            "{}: no synchronous submit call site; the gate expects the sealed wrapper",
            allowed.display()
        )
    })?;
    if text[call + SYNC_SUBMIT_CALL.len()..].contains(SYNC_SUBMIT_CALL) {
        return Err(format!(
            "{}: more than one synchronous submit call site",
            allowed.display()
        ));
    }
    let wrapper = text.find(SYNC_SUBMIT_WRAPPER).ok_or_else(|| {
        format!(
            "{}: missing `{SYNC_SUBMIT_WRAPPER}`; the call site must stay inside it",
            allowed.display()
        )
    })?;
    let body = function_body_range(&text, wrapper).ok_or_else(|| {
        format!(
            "{}: could not match the braces of `{SYNC_SUBMIT_WRAPPER}`",
            allowed.display()
        )
    })?;
    if !body.contains(&call) {
        return Err(format!(
            "{}: the synchronous submit call site at byte {call} is outside the `{SYNC_SUBMIT_WRAPPER}` body {body:?}",
            allowed.display()
        ));
    }
    let cfg = text[..wrapper].rfind(SYNC_SUBMIT_CFG).ok_or_else(|| {
        format!(
            "{}: missing `{SYNC_SUBMIT_CFG}`; the wrapper must be compiled out of production builds",
            allowed.display()
        )
    })?;
    if !text[cfg + SYNC_SUBMIT_CFG.len()..wrapper].trim().is_empty() {
        return Err(format!(
            "{}: `{SYNC_SUBMIT_CFG}` does not directly gate `{SYNC_SUBMIT_WRAPPER}`",
            allowed.display()
        ));
    }
    if let Some((token, blocked)) = blocking_ui_thread_token(&text) {
        return Err(format!(
            "{}: the UI-thread submit file references `{token}`; a synchronous submit must not block on the `{blocked}` path",
            allowed.display()
        ));
    }
    Ok(())
}

fn release_rlib_path(root: &Path) -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), |directory| root.join(directory));
    target.join("release").join(UI_CORE_RELEASE_RLIB)
}

fn contains_symbol(bytes: &[u8], symbol: &str) -> bool {
    String::from_utf8_lossy(bytes).contains(symbol)
}

fn check_production_submit_symbols(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    if !contains_symbol(&bytes, RENDERER_CONTROL_SYMBOL) {
        return Err(format!(
            "{}: control symbol `{RENDERER_CONTROL_SYMBOL}` is absent, so the scan cannot tell whether synchronous submits leaked into the production library",
            path.display()
        ));
    }
    for symbol in SYNC_SUBMIT_SYMBOLS {
        if contains_symbol(&bytes, symbol) {
            return Err(format!(
                "{}: production library references the synchronous submit symbol `{symbol}`",
                path.display()
            ));
        }
    }
    Ok(())
}

fn source_gate(root: &Path, output: &Output) -> GateResult {
    let started = Instant::now();
    let outcome = check_sync_submit_call_sites(root);
    if let Err(detail) = &outcome {
        output.line(StreamKind::Stderr, detail);
    }
    GateResult {
        platform: Platform::local(),
        label: "source(ui_core,sync-submit)".to_owned(),
        command: format!("scan {UI_CORE_SOURCE_DIR} for synchronous submit call sites"),
        exit_code: Some(i32::from(outcome.is_err())),
        elapsed: started.elapsed(),
    }
}

fn release_symbol_gate(root: &Path, output: &Output) -> GateResult {
    let started = Instant::now();
    let path = release_rlib_path(root);
    let outcome = check_production_submit_symbols(&path);
    if let Err(detail) = &outcome {
        output.line(StreamKind::Stderr, detail);
    }
    GateResult {
        platform: Platform::local(),
        label: "rlib(ui_core,no-feature,sync-submit)".to_owned(),
        command: format!("scan {} for synchronous submit symbols", path.display()),
        exit_code: Some(i32::from(outcome.is_err())),
        elapsed: started.elapsed(),
    }
}

/// The release-mode scroll frame CPU gate: the absolute p50/p95 <= 2 us assertion
/// only compiles in a release test build, so the release step runs it explicitly
/// instead of leaving it to the debug `cargo test` set.
fn release_cpu_args() -> Vec<String> {
    [
        "test",
        "--release",
        "-p",
        UI_CORE,
        "--no-default-features",
        "--features",
        UI_CORE_TEST_SUPPORT,
        "--lib",
        RELEASE_CPU_TEST,
        "--",
        "--exact",
        "--nocapture",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn release_cpu_gate(root: &Path, output: &Output) -> Result<GateResult, GateError> {
    let started = Instant::now();
    let args = release_cpu_args();
    output.line(
        StreamKind::Stdout,
        &format!(
            "---- [{}] release-cpu cargo {}",
            Platform::local().name(),
            args.join(" ")
        ),
    );
    let process = stream_command("cargo", &args, &[], root, Stdio::null(), output)?;
    Ok(GateResult {
        platform: Platform::local(),
        label: "release(ui_core,scroll-cpu)".to_owned(),
        command: format!("cargo {}", args.join(" ")),
        exit_code: process.exit_code,
        elapsed: started.elapsed(),
    })
}

/// The `--step accept` set: the headless CPU acceptance harness.
fn accept_commands() -> Vec<CargoCommand> {
    vec![CargoCommand {
        label: "accept(ui_core,cpu)".to_owned(),
        args: vec![
            "run".to_owned(),
            "--release".to_owned(),
            "-p".to_owned(),
            UI_CORE.to_owned(),
            "--example".to_owned(),
            "acceptance".to_owned(),
            "--".to_owned(),
            "cpu".to_owned(),
        ],
        env: Vec::new(),
    }]
}

fn fmt_args(scope: &Scope) -> Vec<String> {
    let mut args = vec![NIGHTLY.to_owned(), "fmt".to_owned(), "--check".to_owned()];
    match scope {
        // `cargo fmt` spells the whole-workspace selection `--all`.
        Scope::Workspace => args.push("--all".to_owned()),
        Scope::Crates(crates) => push_package_args(crates, &mut args),
    }
    args
}

fn check_args(
    packages: &PackageSelection,
    targets: &[&str],
    features: FeatureSelection,
) -> Vec<String> {
    let mut args = vec!["check".to_owned()];
    packages.push_args(&mut args);
    for target in targets {
        args.push((*target).to_owned());
    }
    features.push_args(&mut args);
    args
}

fn clippy_args(
    packages: &PackageSelection,
    targets: &[&str],
    features: FeatureSelection,
) -> Vec<String> {
    let mut args = vec![NIGHTLY.to_owned(), "clippy".to_owned()];
    packages.push_args(&mut args);
    for target in targets {
        args.push((*target).to_owned());
    }
    features.push_args(&mut args);
    for argument in ["--", "-D", "warnings"] {
        args.push(argument.to_owned());
    }
    args
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FeatureSelection {
    Default,
    All,
    NoDefaultProbe,
}

impl FeatureSelection {
    fn push_args(self, args: &mut Vec<String>) {
        match self {
            Self::Default => {}
            Self::All => args.push("--all-features".to_owned()),
            Self::NoDefaultProbe => {
                args.push("--no-default-features".to_owned());
                args.push("--features".to_owned());
                args.push(UI_CORE_PROBE_FEATURE.to_owned());
            }
        }
    }
}

fn release_args(packages: &PackageSelection, all_features: bool) -> Vec<String> {
    let mut args = vec!["build".to_owned()];
    packages.push_args(&mut args);
    args.push("--release".to_owned());
    if all_features {
        args.push("--all-features".to_owned());
    }
    args
}

fn test_args(packages: &PackageSelection, features: Option<&str>) -> Vec<String> {
    let mut args = vec!["test".to_owned()];
    packages.push_args(&mut args);
    if let Some(features) = features {
        args.push("--features".to_owned());
        args.push(features.to_owned());
    }
    args
}

fn push_package_args(crates: &[String], args: &mut Vec<String>) {
    for name in crates {
        args.push("-p".to_owned());
        args.push(name.clone());
    }
}

fn platform_label(platforms: &[Platform]) -> &'static str {
    match platforms {
        [Platform::Win] => "win",
        [Platform::Mac] => "mac",
        [Platform::Linux] => "linux",
        _ => "all",
    }
}

fn validate_remote_directory(value: &str) -> Result<String, GateError> {
    let starts_well = value
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_lowercase() || character.is_ascii_digit());
    let valid = starts_well
        && value.len() <= 64
        && value.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || character == '.'
                || character == '-'
                || character == '_'
        });
    if valid {
        Ok(value.to_owned())
    } else {
        Err(GateError::InvalidRemoteDirectory(value.to_owned()))
    }
}

/// Resolves the scratch branch/directory name shared by the remote hosts.
///
/// The branch always carries the `mig-` prefix, so a run started from `main` or a
/// P1/P2 branch (`p1-a`, `main`) cannot force-push over that branch in the shared
/// bare mirror; the scratch directory keeps the `kytrix-mig-src-` prefix instead.
fn remote_names(config: &GatesConfig, root: &Path) -> Result<RemoteNames, GateError> {
    let directory = match &config.remote_dir {
        Some(name) => name.clone(),
        None => {
            let branch = current_branch(root)?;
            sanitize_branch(&branch)
                .ok_or_else(|| GateError::RemoteNameFromBranch(branch.clone()))?
        }
    };
    let branch = if directory.starts_with("mig-") {
        directory.clone()
    } else {
        format!("mig-{directory}")
    };
    Ok(RemoteNames { branch, directory })
}

fn current_branch(root: &Path) -> Result<String, GateError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .map_err(GateError::Git)?;
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || branch.is_empty() || branch == "HEAD" {
        return Err(GateError::DetachedHead);
    }
    Ok(branch)
}

/// Lowercases a branch name and replaces everything outside `a-z0-9._-` with a
/// single `-`, because the name becomes both a remote branch and a directory.
fn sanitize_branch(branch: &str) -> Option<String> {
    let mut name = String::with_capacity(branch.len());
    let mut after_dash = true;
    for character in branch.chars() {
        let character = character.to_ascii_lowercase();
        let allowed = character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '.'
            || character == '_';
        if allowed {
            name.push(character);
            after_dash = false;
        } else if !after_dash {
            name.push('-');
            after_dash = true;
        }
    }
    let name = name.trim_end_matches('-');
    (!name.is_empty() && name.len() <= 64).then(|| name.to_owned())
}

fn review_directory(root: &Path) -> PathBuf {
    let worktrees = root.parent();
    let agents = worktrees.and_then(Path::parent);
    if let (Some(worktrees), Some(agents)) = (worktrees, agents)
        && worktrees.file_name() == Some("worktrees".as_ref())
        && agents.file_name() == Some(".agents".as_ref())
        && let Some(main) = agents.parent()
    {
        return main.join(".review");
    }
    root.join(".review")
}

fn default_log_path(root: &Path, config: &GatesConfig) -> PathBuf {
    review_directory(root).join(format!(
        "mig-gates-{}-{}.log",
        unix_seconds(),
        platform_label(&config.platforms)
    ))
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

fn describe_exit(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => format!("exit {code}"),
        None => "no exit status".to_owned(),
    }
}

fn format_elapsed(elapsed: Duration) -> String {
    format!("{:.1}s", elapsed.as_secs_f64())
}

fn print_result(output: &Output, result: &GateResult) {
    output.line(
        StreamKind::Stdout,
        &format!(
            "---- [{}] {} {} {} ({})",
            result.platform.name(),
            result.label,
            if result.exit_code == Some(0) {
                "PASS"
            } else {
                "FAIL"
            },
            format_elapsed(result.elapsed),
            describe_exit(result.exit_code)
        ),
    );
}

fn print_summary(output: &Output, results: &[GateResult], elapsed: Duration, log_path: &Path) {
    let failed = results
        .iter()
        .filter(|result| result.exit_code != Some(0))
        .collect::<Vec<_>>();
    if failed.is_empty() {
        output.line(
            StreamKind::Stdout,
            &format!(
                "RESULT: PASS ({} commands, {})",
                results.len(),
                format_elapsed(elapsed)
            ),
        );
    } else {
        output.line(
            StreamKind::Stdout,
            &format!(
                "RESULT: FAIL ({} of {} commands)",
                failed.len(),
                results.len()
            ),
        );
        for result in failed {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  [{}] {}: {} ({})",
                    result.platform.name(),
                    result.label,
                    result.command,
                    describe_exit(result.exit_code)
                ),
            );
        }
    }
    output.line(StreamKind::Stdout, &format!("log: {}", log_path.display()));
}

/// One finished child process.
struct ProcessOutput {
    exit_code: Option<i32>,
    elapsed: Duration,
}

/// Runs `program`, streaming both output streams to the console and the log.
fn stream_command(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    stdin: Stdio,
    output: &Output,
) -> Result<ProcessOutput, GateError> {
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command.spawn().map_err(|source| GateError::Spawn {
        program: program.to_owned(),
        source,
    })?;

    let stdout = child.stdout.take().ok_or(GateError::MissingPipe {
        program: program.to_owned(),
        stream: "stdout",
    })?;
    let stderr = child.stderr.take().ok_or(GateError::MissingPipe {
        program: program.to_owned(),
        stream: "stderr",
    })?;

    thread::scope(|scope| {
        scope.spawn(|| pump(stdout, StreamKind::Stdout, output));
        scope.spawn(|| pump(stderr, StreamKind::Stderr, output));
    });

    let status = child.wait().map_err(|source| GateError::Wait {
        program: program.to_owned(),
        source,
    })?;

    Ok(ProcessOutput {
        exit_code: status.code(),
        elapsed: started.elapsed(),
    })
}

/// Copies one child stream into the run output line by line.
///
/// A read error only means the child closed the pipe while exiting, and the
/// child's exit status is the verdict, so the partial output is all that is lost.
fn pump(reader: impl Read, kind: StreamKind, output: &Output) {
    let mut reader = BufReader::new(reader);
    let mut bytes: Vec<u8> = Vec::with_capacity(1024);
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&bytes);
        output.line(kind, line.trim_end_matches(['\r', '\n']));
    }
}

/// Which stream a line of child output came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamKind {
    Stdout,
    Stderr,
}

/// The leading lines of each stream plus the trailing stderr, kept so a failure
/// can be diagnosed from the summary without opening the log.
#[derive(Default)]
struct Heads {
    stdout: Vec<String>,
    stderr: Vec<String>,
    stderr_tail: VecDeque<String>,
    truncated: bool,
}

impl Heads {
    fn render(&self) -> String {
        let mut lines: Vec<String> = Vec::with_capacity(HEAD_LINES + TAIL_LINES + 4);
        if !self.stderr.is_empty() {
            lines.push("  stderr:".to_owned());
            lines.extend(self.stderr.iter().map(|line| format!("    {line}")));
        }
        if self.truncated && !self.stderr_tail.is_empty() {
            lines.push("  stderr (tail):".to_owned());
            lines.extend(self.stderr_tail.iter().map(|line| format!("    {line}")));
        }
        if !self.stdout.is_empty() {
            lines.push("  stdout:".to_owned());
            lines.extend(self.stdout.iter().map(|line| format!("    {line}")));
        }
        if lines.is_empty() {
            lines.push("  (no output)".to_owned());
        }
        if self.truncated {
            lines.push("  (truncated; the full output is in the log)".to_owned());
        }
        lines.join("\n")
    }
}

/// Console plus log-file sink for one gate run.
struct Output {
    state: Mutex<OutputState>,
}

struct OutputState {
    log: File,
    log_error: Option<io::Error>,
    heads: Heads,
    markers: Vec<RemoteMarker>,
    capture: Option<String>,
}

impl Output {
    fn new(log: File) -> Self {
        Self {
            state: Mutex::new(OutputState {
                log,
                log_error: None,
                heads: Heads::default(),
                markers: Vec::new(),
                capture: None,
            }),
        }
    }

    /// The lock is never poisoned on purpose: a panicking writer must not turn
    /// the remaining gate output into a second panic.
    fn state(&self) -> MutexGuard<'_, OutputState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes one line to the console, the log file and the diagnostics head.
    fn line(&self, kind: StreamKind, text: &str) {
        // A closed console pipe (`| tee` dying, a crashed pager) must not fail the
        // gate run: the log file is the evidence, the console is convenience.
        match kind {
            StreamKind::Stdout => {
                let _ = writeln!(io::stdout().lock(), "{text}");
            }
            StreamKind::Stderr => {
                let _ = writeln!(io::stderr().lock(), "{text}");
            }
        }

        let mut state = self.state();
        if let Some(capture) = &mut state.capture
            && kind == StreamKind::Stdout
        {
            capture.push_str(text);
            capture.push('\n');
        }
        if kind == StreamKind::Stdout
            && let Some(marker) = remote::parse_marker(text)
        {
            state.markers.push(marker);
        }
        if kind == StreamKind::Stderr {
            let tail = &mut state.heads.stderr_tail;
            if tail.len() == TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(text.to_owned());
        }
        let head = match kind {
            StreamKind::Stdout => &mut state.heads.stdout,
            StreamKind::Stderr => &mut state.heads.stderr,
        };
        if head.len() < HEAD_LINES {
            head.push(text.to_owned());
        } else {
            state.heads.truncated = true;
        }
        if let Err(error) = writeln!(state.log, "{text}")
            && state.log_error.is_none()
        {
            state.log_error = Some(error);
        }
    }

    fn clear_heads(&self) {
        self.state().heads = Heads::default();
    }

    fn take_heads(&self) -> Heads {
        std::mem::take(&mut self.state().heads)
    }

    fn take_markers(&self) -> Vec<RemoteMarker> {
        std::mem::take(&mut self.state().markers)
    }

    fn take_log_error(&self) -> Option<io::Error> {
        self.state().log_error.take()
    }

    fn start_capture(&self) {
        self.state().capture = Some(String::new());
    }

    fn take_capture(&self) -> Option<String> {
        self.state().capture.take()
    }
}

#[derive(Debug, Error)]
pub enum GateError {
    #[error("missing required option `{0}`")]
    MissingOption(&'static str),
    #[error("option `{0}` needs a value")]
    MissingValue(&'static str),
    #[error("option `{0}` was given more than once; pass it once")]
    DuplicateOption(String),
    #[error("flag `{0}` takes no value")]
    FlagValue(&'static str),
    #[error("`{0}` only applies to `--step bench`")]
    FlagNeedsBench(&'static str),
    #[error("`{0}` applies only to `--step bench` or `--step startup`")]
    FlagNeedsBenchOrStartup(&'static str),
    #[error(
        "`--record` cannot be combined with `--dry-run`: a dry run plans the record but writes nothing"
    )]
    RecordDryRun,
    #[error("invalid `--runs` `{0}`: expected a positive whole number of bench rounds")]
    InvalidRuns(String),
    #[error("`--note` needs a non-empty text; it becomes a baseline meta note")]
    NoteEmpty,
    #[error("`--note` applies only to `--step bench --record`; no other step writes meta notes")]
    NoteNeedsBenchRecord,
    #[error("unknown option `{0}`")]
    UnknownOption(String),
    #[error("unknown platform `{0}`; expected win, mac, linux, or all")]
    InvalidPlatform(String),
    #[error(
        "unknown step `{0}`; expected fast, quick, layer, release, bench, docs, startup, accept, or all"
    )]
    InvalidStep(String),
    #[error("`--scope` names no crate; pass a comma separated crate list or `all`")]
    EmptyScope,
    #[error("invalid crate name `{0}`: crate names may only contain a-z, 0-9, `-`, and `_`")]
    InvalidCrateName(String),
    #[error(
        "invalid `--remote-dir` `{0}`: use at most 64 characters from a-z, 0-9, `.`, `-`, and `_`, starting with a letter or digit"
    )]
    InvalidRemoteDirectory(String),
    #[error("invalid `--lock-timeout-secs` `{0}`: expected a positive whole number of seconds")]
    InvalidLockTimeout(String),
    #[error(
        "step `{0}` runs only on the local Windows host; use `--platform win`, or a remote-capable step (`quick`, `layer`, `all`, `release`, `docs`) for the other hosts"
    )]
    LocalOnlyStep(&'static str),
    #[error(
        "step `quick` covers only the remote hosts; the local Windows host has no quick step, so use `fast`, `layer`, `all`, `release`, `docs`, `bench`, or `startup`"
    )]
    QuickNeedsRemote,
    #[error("step `{0}` runs against `ui_core`; include `ui_core` in `--scope`")]
    StepNeedsUiCore(&'static str),
    #[error(transparent)]
    Git(io::Error),
    #[error("`git rev-parse HEAD` failed in `{root}` ({exit})")]
    GitRevision { root: PathBuf, exit: String },
    #[error("`git status --porcelain` failed in `{root}` ({exit})")]
    GitStatus { root: PathBuf, exit: String },
    #[error("could not read the perf baseline `{path}`: {source}")]
    BaselineRead { path: PathBuf, source: io::Error },
    #[error("could not parse the perf baseline `{path}`: {source}")]
    BaselineParse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("the perf baseline `{path}` has schema version {found}; expected {expected}")]
    BaselineSchema {
        path: PathBuf,
        found: u32,
        expected: u32,
    },
    #[error(
        "the perf baseline `{path}` labels section `{section}` as build `{found}`; expected `{expected}`"
    )]
    BaselineBuildLabel {
        path: PathBuf,
        section: &'static str,
        found: &'static str,
        expected: &'static str,
    },
    #[error("could not serialize the perf baseline `{path}`: {source}")]
    BaselineSerialize {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("could not write the perf baseline `{path}`: {source}")]
    BaselineWrite { path: PathBuf, source: io::Error },
    #[error(
        "the perf baseline `{path}` section `{section}` must list the criterion benchmarks {expected:?}; found {found:?}"
    )]
    BaselineCriterionSet {
        path: PathBuf,
        section: &'static str,
        found: Vec<String>,
        expected: Vec<String>,
    },
    #[error(
        "the perf baseline `{path}` section `{section}` lists features {found:?}; that section is recorded with {expected:?}"
    )]
    BaselineFeatures {
        path: PathBuf,
        section: &'static str,
        found: Vec<String>,
        expected: Vec<String>,
    },
    #[error("the {target} bench disagrees with itself across runs on `{name}` field `{field}`")]
    BenchInconsistent {
        target: &'static str,
        name: String,
        field: &'static str,
    },
    #[error("an overhead sampling command failed: `{command}` ({exit})")]
    OverheadCommand { command: String, exit: String },
    #[error("the {target} bench printed no machine-readable output; expected {expected}")]
    BenchNoOutput {
        target: &'static str,
        expected: &'static str,
    },
    #[error("the {target} bench printed no records at all; the baseline would be empty")]
    BenchEmpty { target: &'static str },
    #[error("the {target} bench printed a line the gate cannot parse: {line}")]
    BenchLine { target: &'static str, line: String },
    #[error("the {target} bench output is missing the field `{field}`")]
    BenchField {
        target: &'static str,
        field: &'static str,
    },
    #[error("the {target} bench output has an invalid value for `{field}`: `{value}`")]
    BenchValue {
        target: &'static str,
        field: &'static str,
        value: String,
    },
    #[error("the {target} bench printed JSON the gate cannot parse: {source}")]
    BenchJson {
        target: &'static str,
        source: serde_json::Error,
    },
    #[error("the {target} bench reports schema `{found}`; expected `{expected}`")]
    BenchSchema {
        target: &'static str,
        found: String,
        expected: &'static str,
    },
    #[error("the {target} bench repeats the name `{name}`; every measured name must be unique")]
    BenchDuplicate { target: &'static str, name: String },
    #[error(
        "the perf recording is missing {count} {build} criterion benchmark(s): {names:?}",
        count = names.len()
    )]
    RecordCriterionMissing {
        build: &'static str,
        names: Vec<String>,
    },
    #[error(
        "the perf recording has no {section} measurements; nothing was measured for that section"
    )]
    RecordSectionEmpty { section: &'static str },
    #[error("the perf recording is missing the {section} field `{field}`")]
    RecordMissing {
        section: &'static str,
        field: &'static str,
    },
    #[error(
        "the {target} recording is missing {count} expected scene(s): {names:?}; the bench ran only part of the scenario set",
        count = names.len()
    )]
    RecordSceneMissing {
        target: &'static str,
        names: Vec<String>,
    },
    #[error(
        "the recorded startup section is missing the first_frame field(s) {fields:?}; run `cargo run -p xtask -- gates --platform win --scope ui_core --step startup --record` again"
    )]
    RecordStartupMissing { fields: Vec<&'static str> },
    #[error("the gpu gate measured {found} frames; the gate needs at least {minimum}")]
    RecordGpuFrames { found: u32, minimum: u32 },
    #[error("the gpu gate printed no adapter name; a real DXGI adapter description is required")]
    RecordGpuAdapterName,
    #[error("the gpu record `{name}` violates `{rule}`")]
    RecordGpuRule { name: String, rule: &'static str },
    #[error(
        "could not read the design document `{path}`: {source}; `.docs/perf-redesign/` must be committed (the `.gitignore` unignores the gate documents)"
    )]
    DesignDocRead { path: PathBuf, source: io::Error },
    #[error(
        "could not read the semantics matrix `{path}`: {source}; the P0 deliverable `.docs/perf-redesign/semantics-matrix.md` must be committed"
    )]
    SemanticsMatrixRead { path: PathBuf, source: io::Error },
    #[error(
        "could not read the cited document `{path}`: {source}; the design document cites `.docs/perf-redesign/baseline.md` and the five `research-*.md` reports, so they must be committed (the `.gitignore` unignores them)"
    )]
    CitedDocRead { path: PathBuf, source: io::Error },
    #[error(
        "the semantics matrix `{path}` registers {found} entries; the design `§4.7` registers {expected}"
    )]
    SemanticsMatrixEntries {
        path: PathBuf,
        found: usize,
        expected: usize,
    },
    #[error(
        "the design document `{path}` is missing the section(s) {missing:?}; the gate steps implement those sections, so a renumbering must update `xtask/src/gates/docs.rs`"
    )]
    DesignAnchors {
        path: PathBuf,
        missing: Vec<&'static str>,
    },
    #[error(
        "the `ui_core` example `{example}` could not be built ({exit}); it is added by the startup work package (examples/startup_probe.rs)"
    )]
    StartupProbeBuild { example: &'static str, exit: String },
    #[error(
        "cargo reported a successful build but `{0}` does not exist; the `startup_probe` example must produce that binary"
    )]
    StartupProbeMissing(PathBuf),
    #[error("could not start `{program}`: {source}")]
    StartupSpawn { program: String, source: io::Error },
    #[error("could not wait for `{program}`: {source}")]
    StartupWait { program: String, source: io::Error },
    #[error("startup sample {sample} did not exit within {timeout_secs}s")]
    StartupTimeout { sample: usize, timeout_secs: u64 },
    #[error("startup sample {sample} exited with {exit}; stderr:\n{stderr}")]
    StartupExit {
        sample: usize,
        exit: String,
        stderr: String,
    },
    #[error("the startup sample {sample} is not valid JSON: {source}")]
    StartupJson {
        sample: usize,
        source: serde_json::Error,
    },
    #[error("the startup_probe protocol was violated: {0}")]
    StartupProtocol(String),
    #[error(
        "the checkout is on a detached HEAD; pass `--remote-dir <name>` to name the remote scratch branch"
    )]
    DetachedHead,
    #[error(
        "branch `{0}` does not yield a usable remote directory name; pass `--remote-dir <name>`"
    )]
    RemoteNameFromBranch(String),
    #[error("could not create the log directory `{path}`: {source}")]
    LogDirectory { path: PathBuf, source: io::Error },
    #[error("could not open the log file `{path}`: {source}")]
    LogOpen { path: PathBuf, source: io::Error },
    #[error("could not write the gate log: {source}")]
    LogWrite { source: io::Error },
    #[error("could not start `{program}`: {source}")]
    Spawn { program: String, source: io::Error },
    #[error("`{program}` did not expose its {stream}")]
    MissingPipe {
        program: String,
        stream: &'static str,
    },
    #[error("could not wait for `{program}`: {source}")]
    Wait { program: String, source: io::Error },
    #[error("could not write the remote script `{path}`: {source}")]
    ScriptWrite { path: PathBuf, source: io::Error },
    #[error("could not read the remote script `{path}`: {source}")]
    ScriptOpen { path: PathBuf, source: io::Error },
    #[error(
        "platform `{0}` does not run on this host: it has no ssh gate runner here and this checkout does not identify as that platform"
    )]
    NotRemote(&'static str),
    #[error("git push to `{remote}` failed for branch `{branch}` ({exit})")]
    PushFailed {
        remote: String,
        branch: String,
        exit: String,
    },
    #[error(
        "ssh to `{host}` failed at the transport layer ({exit}); check that `ssh {host}` reaches the host with key authentication. Output:\n{head}"
    )]
    SshFailed {
        host: String,
        exit: String,
        head: String,
    },
    #[error(
        "the gate script on `{host}` stopped before reporting its summary ({detail}). Output:\n{head}"
    )]
    RemoteAborted {
        host: String,
        detail: String,
        head: String,
    },
    #[error(
        "timed out after {timeout}s waiting for the remote gate lock on `{host}`; another gate run there is using the shared target directory"
    )]
    RemoteLockTimeout { host: String, timeout: u64 },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<GatesConfig, GateError> {
        parse_args(arguments.iter().map(|argument| (*argument).to_owned()))
    }

    fn rendered_plan(config: &GatesConfig) -> Vec<(Platform, Vec<String>)> {
        build_plan(config)
            .expect("build the gate plan")
            .iter()
            .map(|plan| {
                (
                    plan.platform,
                    plan.commands.iter().map(CargoCommand::render).collect(),
                )
            })
            .collect()
    }

    fn fast_scope(scope: &str) -> GatesConfig {
        parse(&["--platform", "win", "--scope", scope, "--step", "fast"])
            .expect("parse the fast run")
    }

    #[test]
    fn a_fast_run_covers_fmt_clippy_and_test() {
        let config = fast_scope("xtask");
        assert_eq!(config.step, Step::Fast);
        assert_eq!(config.lock_timeout_secs, DEFAULT_LOCK_TIMEOUT_SECS);
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Win,
                vec![
                    "cargo +nightly fmt --check -p xtask".to_owned(),
                    "cargo +nightly clippy -p xtask --all-targets -- -D warnings".to_owned(),
                    "cargo test -p xtask".to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn ui_core_adds_the_feature_sets_the_bench_lint_and_the_snapshot_suite() {
        let config = fast_scope("ui_core");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Win,
                vec![
                    "cargo +nightly fmt --check -p ui_core".to_owned(),
                    "cargo +nightly clippy -p ui_core --lib --tests --examples --all-features -- -D warnings"
                        .to_owned(),
                    "cargo +nightly clippy -p ui_core --benches --no-default-features --features perf-probe -- -D warnings"
                        .to_owned(),
                    "cargo test -p ui_core --features hud,test-support".to_owned(),
                    "cargo test -p ui_core --features test-support --test snapshot".to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn the_ui_core_gates_never_build_the_benches_with_all_features() {
        for (step, platform) in [("fast", "win"), ("quick", "linux")] {
            let config = parse(&["--platform", platform, "--scope", "ui_core", "--step", step])
                .expect("parse the gate run");
            let commands = rendered_plan(&config);
            let rendered = commands
                .iter()
                .flat_map(|(_, commands)| commands.iter())
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                rendered.iter().any(|command| command
                    .contains("--benches --no-default-features --features perf-probe")),
                "step `{step}` must check the ui_core benches in the probe build: {rendered:?}"
            );
            assert!(
                !rendered
                    .iter()
                    .any(|command| command.contains("--all-targets --all-features")),
                "step `{step}` must not combine --all-targets with --all-features: {rendered:?}"
            );
        }
    }

    #[test]
    fn a_scope_that_mixes_ui_core_with_other_crates_splits_the_commands() {
        let config = fast_scope("ui_core,xtask");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Win,
                vec![
                    "cargo +nightly fmt --check -p ui_core -p xtask".to_owned(),
                    "cargo +nightly clippy -p xtask --all-targets -- -D warnings".to_owned(),
                    "cargo test -p xtask".to_owned(),
                    "cargo +nightly clippy -p ui_core --lib --tests --examples --all-features -- -D warnings"
                        .to_owned(),
                    "cargo +nightly clippy -p ui_core --benches --no-default-features --features perf-probe -- -D warnings"
                        .to_owned(),
                    "cargo test -p ui_core --features hud,test-support".to_owned(),
                    "cargo test -p ui_core --features test-support --test snapshot".to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn the_whole_workspace_uses_the_workspace_selection() {
        let config = fast_scope("all");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Win,
                vec![
                    "cargo +nightly fmt --check --all".to_owned(),
                    "cargo +nightly clippy --workspace --exclude ui_core --all-targets -- -D warnings".to_owned(),
                    "cargo test --workspace --exclude ui_core".to_owned(),
                    "cargo +nightly clippy -p ui_core --lib --tests --examples --all-features -- -D warnings".to_owned(),
                    "cargo +nightly clippy -p ui_core --benches --no-default-features --features perf-probe -- -D warnings".to_owned(),
                    "cargo test -p ui_core --features hud,test-support".to_owned(),
                    "cargo test -p ui_core --features test-support --test snapshot".to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn a_layer_run_on_windows_appends_the_gui_smoke_run() {
        let config = parse(&["--platform", "win", "--scope", "ui_core", "--step", "layer"])
            .expect("parse the layer run");
        let plan = build_plan(&config).expect("build the gate plan");
        let commands = &plan.first().expect("one platform").commands;
        let last = commands.last().expect("a last command");
        assert_eq!(last.label, "gui-smoke");
        assert_eq!(
            last.render(),
            "cargo test -p ui_core --features test-support --test gui_smoke -- --ignored --nocapture"
        );
    }

    #[test]
    fn a_layer_run_runs_the_gui_smoke_on_every_platform() {
        let config = parse(&["--platform", "all", "--scope", "ui_core", "--step", "layer"])
            .expect("parse the layer run");
        let plans = build_plan(&config).expect("build the gate plan");
        assert_eq!(
            plans.iter().map(|plan| plan.platform).collect::<Vec<_>>(),
            [Platform::Win, Platform::Mac, Platform::Linux]
        );

        for plan in &plans {
            let labels = plan
                .commands
                .iter()
                .map(|command| command.label.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                labels,
                [
                    "fmt",
                    "clippy(ui_core,all-features)",
                    "clippy(ui_core,benches,perf-probe)",
                    "test(ui_core,hud,test-support)",
                    "snapshot",
                    "gui-smoke"
                ],
                "the layer set on {:?} must run the offscreen gui smoke suite",
                plan.platform
            );
            let gui_smoke = plan.commands.last().expect("a last command");
            assert_eq!(
                gui_smoke.render(),
                "cargo test -p ui_core --features test-support --test gui_smoke -- --ignored --nocapture"
            );
        }
    }

    #[test]
    fn a_kytrix_layer_run_adds_the_release_build() {
        let config = parse(&["--platform", "win", "--scope", "kytrix", "--step", "layer"])
            .expect("parse the layer run");
        let plans = rendered_plan(&config);
        assert_eq!(
            plans[0].1.last().map(String::as_str),
            Some("cargo build -p kytrix --release")
        );

        let ui_core = parse(&["--platform", "win", "--scope", "ui_core", "--step", "layer"])
            .expect("parse the layer run");
        assert!(
            !rendered_plan(&ui_core)[0]
                .1
                .iter()
                .any(|command| command.contains("--release")),
            "a ui_core layer run has no release build"
        );
    }

    #[test]
    fn the_release_step_builds_the_scope_in_release_mode() {
        let config = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core,xtask",
            "--step",
            "release",
        ])
        .expect("parse the release run");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Win,
                vec![
                    "cargo build -p xtask --release".to_owned(),
                    "cargo build -p ui_core --release --all-features".to_owned(),
                    "cargo build -p ui_core --release".to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn the_release_step_runs_the_scroll_frame_cpu_gate_in_release_mode() {
        let args = release_cpu_args();
        assert_eq!(args[0], "test");
        assert!(args.contains(&"--release".to_owned()));
        assert!(args.contains(&UI_CORE.to_owned()));
        assert!(args.contains(&UI_CORE_TEST_SUPPORT.to_owned()));
        assert!(args.contains(&RELEASE_CPU_TEST.to_owned()));
        assert!(RELEASE_CPU_TEST.starts_with("app::scroll_motion_tests::"));
        assert_eq!(
            args.join(" "),
            "test --release -p ui_core --no-default-features --features test-support --lib \
             app::scroll_motion_tests::a_compositor_scrolled_frame_costs_the_ui_no_more_than_two_microseconds \
             -- --exact --nocapture"
        );
    }

    #[test]
    fn the_bench_step_runs_both_perf_builds_then_the_probe_benches_and_the_gpu_gate() {
        let config = parse(&["--platform", "win", "--scope", "ui_core", "--step", "bench"])
            .expect("parse the bench run");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Win,
                vec![
                    "cargo bench -p ui_core --no-default-features --bench perf -- --save-baseline p0-anchor".to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe --bench perf -- --baseline p0-anchor"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe --bench scenes"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench input_latency"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench input_present_latency"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench input_present_latency -- --refresh 120"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe --bench first_frame"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe --bench memory"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe,fake-second-window --bench window_bench"
                        .to_owned(),
                    "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench multi_window"
                        .to_owned(),
                    "cargo run --release -p ui_core --no-default-features --features perf-probe --example gpu_gate -- --warp --frames 120"
                        .to_owned(),
                    "cargo run --release -p ui_core --no-default-features --features perf-probe --example gpu_gate"
                        .to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn the_bench_and_startup_steps_run_only_on_the_local_windows_host() {
        for step in ["bench", "startup"] {
            let all = parse(&["--platform", "all", "--scope", "ui_core", "--step", step])
                .expect("parse the run");
            assert_eq!(
                build_plan(&all)
                    .expect("build the gate plan")
                    .iter()
                    .map(|plan| plan.platform)
                    .collect::<Vec<_>>(),
                [Platform::Win],
                "step `{step}` must not schedule a remote host"
            );
            let remote = parse(&["--platform", "linux", "--scope", "ui_core", "--step", step])
                .expect("parse the run");
            assert!(
                matches!(
                    build_plan(&remote),
                    Err(GateError::LocalOnlyStep(needed)) if needed == step
                ),
                "step `{step}` on a remote host must be rejected"
            );
        }
    }

    #[test]
    fn the_startup_step_has_no_cargo_commands() {
        let config = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "startup",
        ])
        .expect("parse the startup run");
        assert_eq!(rendered_plan(&config), [(Platform::Win, Vec::new())]);
    }

    #[test]
    fn the_docs_step_documents_ui_core_and_xtask_on_every_platform() {
        let config = parse(&["--platform", "all", "--scope", "ui_core", "--step", "docs"])
            .expect("parse the docs run");
        let commands = vec![
            "RUSTDOCFLAGS='-D warnings' cargo doc -p ui_core --no-deps --features perf-probe"
                .to_owned(),
            "cargo doc -p xtask --no-deps".to_owned(),
        ];
        assert_eq!(
            rendered_plan(&config),
            [
                (Platform::Win, commands.clone()),
                (Platform::Mac, commands.clone()),
                (Platform::Linux, commands),
            ]
        );
    }

    #[test]
    fn the_accept_step_runs_the_acceptance_harness_on_every_platform() {
        let config = parse(&[
            "--platform",
            "all",
            "--scope",
            "ui_core",
            "--step",
            "accept",
        ])
        .expect("parse the accept run");
        let accept = "cargo run --release -p ui_core --example acceptance -- cpu".to_owned();
        assert_eq!(
            rendered_plan(&config),
            [
                (Platform::Win, vec![accept.clone()]),
                (Platform::Mac, vec![accept.clone()]),
                (Platform::Linux, vec![accept]),
            ]
        );
    }

    #[test]
    fn the_ui_core_harness_steps_need_ui_core_in_scope() {
        for step in ["bench", "docs", "startup", "accept"] {
            let config = parse(&["--platform", "win", "--scope", "xtask", "--step", step])
                .expect("parse the run");
            assert!(
                matches!(
                    build_plan(&config),
                    Err(GateError::StepNeedsUiCore(needed)) if needed == step
                ),
                "step `{step}` without ui_core must be rejected"
            );
        }
    }

    #[test]
    fn a_quick_run_checks_every_remote_host() {
        let config = parse(&["--platform", "all", "--scope", "ui_core", "--step", "quick"])
            .expect("parse the quick run");
        assert_eq!(
            rendered_plan(&config),
            [
                (
                    Platform::Mac,
                    vec![
                        "cargo check -p ui_core --lib --tests --examples --all-features".to_owned(),
                        "cargo check -p ui_core --benches --no-default-features --features perf-probe"
                            .to_owned(),
                    ]
                ),
                (
                    Platform::Linux,
                    vec![
                        "cargo check -p ui_core --lib --tests --examples --all-features".to_owned(),
                        "cargo check -p ui_core --benches --no-default-features --features perf-probe"
                            .to_owned(),
                    ]
                ),
            ]
        );
    }

    #[test]
    fn a_quick_run_without_ui_core_checks_the_default_features() {
        let config = parse(&["--platform", "linux", "--scope", "xtask", "--step", "quick"])
            .expect("parse the quick run");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Linux,
                vec!["cargo check -p xtask --all-targets".to_owned()]
            )]
        );
    }

    #[test]
    fn a_quick_run_over_the_workspace_splits_ui_core_out() {
        let config = parse(&["--platform", "mac", "--scope", "all", "--step", "quick"])
            .expect("parse the quick run");
        assert_eq!(
            rendered_plan(&config),
            [(
                Platform::Mac,
                vec![
                    "cargo check --workspace --exclude ui_core --all-targets".to_owned(),
                    "cargo check -p ui_core --lib --tests --examples --all-features".to_owned(),
                    "cargo check -p ui_core --benches --no-default-features --features perf-probe"
                        .to_owned(),
                ]
            )]
        );
    }

    #[test]
    fn a_full_run_on_windows_is_the_layer_set() {
        let all = parse(&["--platform", "win", "--scope", "ui_core", "--step", "all"])
            .expect("parse the full run");
        let layer = parse(&["--platform", "win", "--scope", "ui_core", "--step", "layer"])
            .expect("parse the layer run");
        assert_eq!(rendered_plan(&all), rendered_plan(&layer));
    }

    #[test]
    fn a_full_run_checks_the_remotes_before_the_test_set() {
        let config = parse(&["--platform", "all", "--scope", "ui_core", "--step", "all"])
            .expect("parse the full run");
        let plans = rendered_plan(&config);
        assert_eq!(
            plans
                .iter()
                .map(|(platform, _)| *platform)
                .collect::<Vec<_>>(),
            [Platform::Win, Platform::Mac, Platform::Linux]
        );
        let remote = [
            "cargo check -p ui_core --lib --tests --examples --all-features".to_owned(),
            "cargo check -p ui_core --benches --no-default-features --features perf-probe".to_owned(),
            "cargo +nightly fmt --check -p ui_core".to_owned(),
            "cargo +nightly clippy -p ui_core --lib --tests --examples --all-features -- -D warnings"
                .to_owned(),
            "cargo +nightly clippy -p ui_core --benches --no-default-features --features perf-probe -- -D warnings"
                .to_owned(),
            "cargo test -p ui_core --features hud,test-support".to_owned(),
            "cargo test -p ui_core --features test-support --test snapshot".to_owned(),
            "cargo test -p ui_core --features test-support --test gui_smoke -- --ignored --nocapture"
                .to_owned(),
        ];
        assert_eq!(plans[1].1, remote);
        assert_eq!(plans[2].1, remote);
        assert_eq!(
            plans[0].1.last().map(String::as_str),
            Some(
                "cargo test -p ui_core --features test-support --test gui_smoke -- --ignored --nocapture"
            )
        );
    }

    #[test]
    fn options_accept_the_inline_form() {
        let config = parse(&[
            "--platform=mac",
            "--scope=ui_core,xtask",
            "--step=quick",
            "--log=target/gates.log",
            "--remote-dir=mig-p0-2",
            "--lock-timeout-secs=60",
        ])
        .expect("parse the inline options");
        assert_eq!(config.platforms, [Platform::Mac]);
        assert_eq!(
            config.scope,
            Scope::Crates(vec!["ui_core".to_owned(), "xtask".to_owned()])
        );
        assert_eq!(config.step, Step::Quick);
        assert_eq!(config.log.as_deref(), Some(Path::new("target/gates.log")));
        assert_eq!(config.remote_dir.as_deref(), Some("mig-p0-2"));
        assert_eq!(config.lock_timeout_secs, 60);
    }

    #[test]
    fn every_step_parses_and_round_trips_its_name() {
        for (argument, expected) in [
            ("fast", Step::Fast),
            ("quick", Step::Quick),
            ("layer", Step::Layer),
            ("release", Step::Release),
            ("bench", Step::Bench),
            ("docs", Step::Docs),
            ("startup", Step::Startup),
            ("accept", Step::Accept),
            ("all", Step::All),
        ] {
            let step = Step::from_arg(argument).expect("parse the step");
            assert_eq!(step, expected);
            assert_eq!(step.name(), argument);
        }
    }

    #[test]
    fn a_fast_run_selected_for_every_host_only_runs_on_windows() {
        let config = parse(&["--platform", "all", "--scope", "xtask", "--step", "fast"])
            .expect("parse the run");
        let plans = build_plan(&config).expect("build the gate plan");
        assert_eq!(
            plans.iter().map(|plan| plan.platform).collect::<Vec<_>>(),
            [Platform::Win]
        );
    }

    #[test]
    fn a_remote_only_selection_leaves_fast_nothing_to_run() {
        let config = parse(&["--platform", "mac", "--scope", "xtask", "--step", "fast"])
            .expect("parse the run");
        assert!(matches!(
            build_plan(&config),
            Err(GateError::LocalOnlyStep("fast"))
        ));
    }

    #[test]
    fn a_windows_only_selection_leaves_quick_nothing_to_run() {
        let config = parse(&["--platform", "win", "--scope", "xtask", "--step", "quick"])
            .expect("parse the run");
        assert!(matches!(
            build_plan(&config),
            Err(GateError::QuickNeedsRemote)
        ));
    }

    #[test]
    fn missing_and_unknown_options_are_named() {
        assert!(matches!(
            parse(&["--scope", "xtask", "--step", "fast"]),
            Err(GateError::MissingOption("--platform"))
        ));
        assert!(matches!(
            parse(&["--platform", "win", "--scope", "xtask"]),
            Err(GateError::MissingOption("--step"))
        ));
        assert!(matches!(
            parse(&["--platform", "win", "--scope", "xtask", "--step"]),
            Err(GateError::MissingValue("--step"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "xtask",
                "--step",
                "fast",
                "--nope"
            ]),
            Err(GateError::UnknownOption(_))
        ));
    }

    #[test]
    fn repeated_options_are_rejected_instead_of_overwriting() {
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--platform",
                "mac",
                "--scope",
                "xtask",
                "--step",
                "fast"
            ]),
            Err(GateError::DuplicateOption(name)) if name == "--platform"
        ));
        assert!(matches!(
            parse(&[
                "--platform=win",
                "--scope=xtask",
                "--step=fast",
                "--log=a",
                "--log=b"
            ]),
            Err(GateError::DuplicateOption(name)) if name == "--log"
        ));
    }

    #[test]
    fn invalid_values_are_rejected() {
        assert!(matches!(
            parse(&[
                "--platform",
                "solaris",
                "--scope",
                "xtask",
                "--step",
                "fast"
            ]),
            Err(GateError::InvalidPlatform(_))
        ));
        assert!(matches!(
            parse(&["--platform", "win", "--scope", "xtask", "--step", "slow"]),
            Err(GateError::InvalidStep(_))
        ));
        assert!(matches!(Scope::from_arg(""), Err(GateError::EmptyScope)));
        assert!(matches!(
            Scope::from_arg("ui_core,"),
            Err(GateError::EmptyScope)
        ));
        assert!(matches!(
            Scope::from_arg("ui core"),
            Err(GateError::InvalidCrateName(_))
        ));
        assert!(matches!(
            Scope::from_arg("Ui_Core"),
            Err(GateError::InvalidCrateName(_))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "xtask",
                "--step",
                "fast",
                "--lock-timeout-secs",
                "0"
            ]),
            Err(GateError::InvalidLockTimeout(_))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "xtask",
                "--step",
                "fast",
                "--lock-timeout-secs",
                "soon"
            ]),
            Err(GateError::InvalidLockTimeout(_))
        ));
        for invalid in [".", "..", ".hidden", "-leading", "_leading", "a b"] {
            assert!(
                matches!(
                    parse(&[
                        "--platform",
                        "win",
                        "--scope",
                        "xtask",
                        "--step",
                        "fast",
                        "--remote-dir",
                        invalid,
                    ]),
                    Err(GateError::InvalidRemoteDirectory(_))
                ),
                "`--remote-dir {invalid}` must be rejected"
            );
        }
    }

    #[test]
    fn record_parses_for_bench_and_startup_and_dry_run_only_for_bench() {
        let config = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--record",
        ])
        .expect("parse the record run");
        assert!(config.record);
        assert!(!config.dry_run);
        assert_eq!(config.runs, DEFAULT_BENCH_RUNS);
        let compare = parse(&["--platform", "win", "--scope", "ui_core", "--step", "bench"])
            .expect("parse the compare run");
        assert!(!compare.record);
        assert_eq!(compare.runs, DEFAULT_BENCH_RUNS);
        let startup = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "startup",
            "--record",
        ])
        .expect("parse the startup record run");
        assert!(startup.record);
        let dry_run = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--dry-run",
        ])
        .expect("parse the dry run");
        assert!(dry_run.dry_run);
        assert!(!dry_run.record);
        assert!(!fast_scope("xtask").record);
        assert!(!fast_scope("xtask").dry_run);
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "fast",
                "--record"
            ]),
            Err(GateError::FlagNeedsBenchOrStartup("--record"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "startup",
                "--dry-run"
            ]),
            Err(GateError::FlagNeedsBench("--dry-run"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "docs",
                "--dry-run"
            ]),
            Err(GateError::FlagNeedsBench("--dry-run"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record",
                "--dry-run"
            ]),
            Err(GateError::RecordDryRun)
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record=true"
            ]),
            Err(GateError::FlagValue("--record"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record",
                "--record"
            ]),
            Err(GateError::DuplicateOption(name)) if name == "--record"
        ));
    }

    #[test]
    fn runs_parses_for_bench_record_and_compare_as_a_positive_round_count() {
        let record = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--record",
            "--runs",
            "5",
        ])
        .expect("parse the five-round record run");
        assert!(record.record);
        assert_eq!(record.runs, 5);
        let inline = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--record",
            "--runs=7",
        ])
        .expect("parse the inline record round count");
        assert_eq!(inline.runs, 7);
        let compare = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--runs",
            "5",
        ])
        .expect("parse the five-round compare run");
        assert!(!compare.record);
        assert_eq!(compare.runs, 5);
        let compare_inline = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--runs=2",
        ])
        .expect("parse the inline compare round count");
        assert_eq!(compare_inline.runs, 2);
        let compare_default =
            parse(&["--platform", "win", "--scope", "ui_core", "--step", "bench"])
                .expect("parse the default compare run");
        assert_eq!(compare_default.runs, DEFAULT_BENCH_RUNS);
        assert_eq!(DEFAULT_BENCH_RUNS, 3);
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--runs",
                "0"
            ]),
            Err(GateError::InvalidRuns(value)) if value == "0"
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--runs",
                "many"
            ]),
            Err(GateError::InvalidRuns(value)) if value == "many"
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "fast",
                "--runs",
                "3"
            ]),
            Err(GateError::FlagNeedsBench("--runs"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "startup",
                "--record",
                "--runs",
                "3"
            ]),
            Err(GateError::FlagNeedsBench("--runs"))
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record",
                "--runs",
                "3",
                "--runs",
                "4"
            ]),
            Err(GateError::DuplicateOption(name)) if name == "--runs"
        ));
    }

    #[test]
    fn note_parses_only_for_a_bench_record_and_keeps_every_repeated_text_in_order() {
        let config = parse(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--record",
            "--note",
            "env load: 12% background CPU during the run",
            "--note=A/B: probe overhead 2.1% on 3 of 5 rounds",
            "--note",
            "  padded text  ",
        ])
        .expect("parse the noted record run");
        assert_eq!(
            config.notes,
            [
                "env load: 12% background CPU during the run",
                "A/B: probe overhead 2.1% on 3 of 5 rounds",
                "padded text",
            ]
        );
        let compare = parse(&["--platform", "win", "--scope", "ui_core", "--step", "bench"])
            .expect("parse the compare run");
        assert!(compare.notes.is_empty());
        for arguments in [
            vec![
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--note",
                "a",
            ],
            vec![
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--dry-run",
                "--note",
                "a",
            ],
            vec![
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "startup",
                "--record",
                "--note",
                "a",
            ],
            vec![
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "fast",
                "--note",
                "a",
            ],
        ] {
            assert!(
                matches!(parse(&arguments), Err(GateError::NoteNeedsBenchRecord)),
                "`{arguments:?}` must be rejected"
            );
        }
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record",
                "--note",
                "   "
            ]),
            Err(GateError::NoteEmpty)
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record",
                "--note="
            ]),
            Err(GateError::NoteEmpty)
        ));
        assert!(matches!(
            parse(&[
                "--platform",
                "win",
                "--scope",
                "ui_core",
                "--step",
                "bench",
                "--record",
                "--note"
            ]),
            Err(GateError::MissingValue("--note"))
        ));
    }

    #[test]
    fn the_local_platform_matches_the_running_host() {
        let expected = match std::env::consts::OS {
            "macos" => Platform::Mac,
            "linux" => Platform::Linux,
            _ => Platform::Win,
        };
        assert_eq!(Platform::local(), expected);
        assert_eq!(Platform::local().name(), expected.name());
    }

    #[test]
    fn a_scope_list_is_deduplicated() {
        assert_eq!(
            Scope::from_arg("xtask,xtask,ui_core").expect("parse the scope"),
            Scope::Crates(vec!["xtask".to_owned(), "ui_core".to_owned()])
        );
    }

    #[test]
    fn a_branch_name_becomes_a_remote_directory_name() {
        assert_eq!(sanitize_branch("mig/p0-2"), Some("mig-p0-2".to_owned()));
        assert_eq!(
            sanitize_branch("gui-engine-migration"),
            Some("gui-engine-migration".to_owned())
        );
        assert_eq!(sanitize_branch("P0/A--B"), Some("p0-a-b".to_owned()));
        assert_eq!(sanitize_branch("///"), None);
        assert_eq!(sanitize_branch(""), None);
    }

    #[test]
    fn the_remote_branch_always_carries_the_mig_prefix() {
        let config = parse(&[
            "--platform",
            "mac",
            "--scope",
            "xtask",
            "--step",
            "quick",
            "--remote-dir",
            "p1-a",
        ])
        .expect("parse the remote run");
        let names = remote_names(&config, Path::new("E:/kytrix")).expect("resolve the names");
        assert_eq!(names.branch, "mig-p1-a");
        assert_eq!(names.directory, "p1-a");

        // A name that already starts with `mig-` is not prefixed twice, so a
        // migration branch keeps its own remote branch instead of a `mig-mig-*`.
        let config = parse(&[
            "--platform",
            "mac",
            "--scope",
            "xtask",
            "--step",
            "quick",
            "--remote-dir",
            "mig-p0-2",
        ])
        .expect("parse the remote run");
        let names = remote_names(&config, Path::new("E:/kytrix")).expect("resolve the names");
        assert_eq!(names.branch, "mig-p0-2");
        assert_eq!(names.directory, "mig-p0-2");
    }

    #[test]
    fn agent_worktrees_share_the_main_checkout_review_directory() {
        let main = Path::new("E:/kytrix");
        assert_eq!(
            review_directory(&main.join(".agents/worktrees/p0-2")),
            main.join(".review")
        );
        assert_eq!(review_directory(main), main.join(".review"));
        assert_eq!(
            review_directory(Path::new("E:/other/worktrees/p0-2")),
            Path::new("E:/other/worktrees/p0-2").join(".review")
        );
    }

    #[test]
    fn the_default_log_name_carries_the_timestamp_and_platform() {
        let config = fast_scope("xtask");
        let path = default_log_path(Path::new("E:/kytrix"), &config);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a log name");
        assert!(name.starts_with("mig-gates-"));
        assert!(name.ends_with("-win.log"), "unexpected log name {name}");
        assert_eq!(path.parent(), Some(Path::new("E:/kytrix/.review")));
    }

    #[test]
    fn a_remote_plan_names_the_scratch_branch_from_the_checkout_branch() {
        let config = parse(&["--platform", "mac", "--scope", "xtask", "--step", "quick"])
            .expect("parse the run");
        let names = RemoteNames {
            branch: "mig-p0-2".to_owned(),
            directory: "mig-p0-2".to_owned(),
        };
        let plan = build_plan(&config).expect("build the gate plan").remove(0);
        let script = remote::build_script(&plan, config.lock_timeout_secs, &names);
        assert!(
            script.contains("LOCKDIR=/tmp/kytrix-p1-remote.lock"),
            "{script}"
        );
        assert!(
            script.contains("if [ \"$tries\" -gt 1800 ]; then"),
            "{script}"
        );
        assert!(script.contains("BRANCH='mig-p0-2'"), "{script}");
        assert!(
            script.contains("SRC=\"$HOME/kytrix-mig-src-mig-p0-2\""),
            "{script}"
        );
        assert!(script.contains("KYTRIX_LOCK_TIMEOUT=1800"), "{script}");
        assert!(
            script.contains("git clone -q \"$HOME/kytrix-p1.git\" \"$SRC\""),
            "{script}"
        );
        assert!(script.contains("touch crates/ui_core/build.rs"), "{script}");
        assert!(
            script.contains("export CARGO_TARGET_DIR=\"$HOME/kytrix-review-target\""),
            "{script}"
        );
        assert!(
            script.contains("gate 0 'check' '-p' 'xtask' '--all-targets'"),
            "{script}"
        );
        assert!(
            script.contains("echo \"KYTRIX_TOTAL_EXIT=$overall\""),
            "{script}"
        );
        // The lock must be released on every exit path, successful or not: a
        // leaked lock makes the next run on that host wait for the full timeout.
        assert!(
            script.contains("trap 'rmdir \"$LOCKDIR\" 2>/dev/null' EXIT"),
            "{script}"
        );
    }

    #[test]
    fn the_ssh_invocation_sets_a_connect_timeout() {
        let arguments = remote::ssh_arguments("my_macos");
        assert!(
            arguments.contains(&"ConnectTimeout=15".to_owned()),
            "{arguments:?}"
        );
        assert!(
            arguments.contains(&"BatchMode=yes".to_owned()),
            "{arguments:?}"
        );
        assert_eq!(
            &arguments[arguments.len() - 3..],
            ["my_macos", "bash", "-s"]
        );
    }

    #[test]
    fn a_remote_script_quotes_every_cargo_argument() {
        let config = parse(&[
            "--platform",
            "linux",
            "--scope",
            "ui_core",
            "--step",
            "layer",
        ])
        .expect("parse the run");
        let names = RemoteNames {
            branch: "mig-p0-2".to_owned(),
            directory: "mig-p0-2".to_owned(),
        };
        let plan = build_plan(&config).expect("build the gate plan").remove(0);
        let script = remote::build_script(&plan, 5, &names);
        assert!(
            script.contains("gate 1 '+nightly' 'clippy' '-p' 'ui_core' '--lib' '--tests' '--examples' '--all-features' '--' '-D' 'warnings'"),
            "{script}"
        );
        assert!(script.contains("if [ \"$tries\" -gt 5 ]; then"), "{script}");
    }

    #[test]
    fn a_remote_docs_script_sets_rustdocflags_for_the_ui_core_doc() {
        let config = parse(&[
            "--platform",
            "linux",
            "--scope",
            "ui_core",
            "--step",
            "docs",
        ])
        .expect("parse the run");
        let names = RemoteNames {
            branch: "mig-p0-5".to_owned(),
            directory: "p0-5".to_owned(),
        };
        let plan = build_plan(&config).expect("build the gate plan").remove(0);
        let script = remote::build_script(&plan, 5, &names);
        assert!(
            script.contains(
                "RUSTDOCFLAGS='-D warnings' gate 0 'doc' '-p' 'ui_core' '--no-deps' '--features' 'perf-probe'"
            ),
            "{script}"
        );
        assert!(
            script.contains("gate 1 'doc' '-p' 'xtask' '--no-deps'"),
            "{script}"
        );
    }

    #[test]
    fn the_output_captures_stdout_for_bench_parsing() {
        let file = tempfile::tempfile().expect("temp log file");
        let output = Output::new(file);
        output.start_capture();
        output.line(StreamKind::Stdout, "test idle_frame ... bench: 500 ns/iter");
        output.line(StreamKind::Stderr, "Benchmarking idle_frame: Warming up");
        assert_eq!(
            output.take_capture().as_deref(),
            Some("test idle_frame ... bench: 500 ns/iter\n")
        );
        assert!(output.take_capture().is_none());
    }

    #[test]
    fn remote_markers_round_trip() {
        assert_eq!(
            remote::parse_marker("KYTRIX_GATE_EXIT=0 2 41"),
            Some(RemoteMarker::GateExit {
                index: 2,
                exit_code: 0,
                elapsed_secs: 41,
            })
        );
        assert_eq!(
            remote::parse_marker("KYTRIX_TOTAL_EXIT=1"),
            Some(RemoteMarker::TotalExit(1))
        );
        assert_eq!(
            remote::parse_marker("KYTRIX_ABORT=checkout"),
            Some(RemoteMarker::Abort("checkout".to_owned()))
        );
        assert_eq!(
            remote::parse_marker("KYTRIX_LOCK_TIMEOUT=1800"),
            Some(RemoteMarker::LockTimeout(1800))
        );
        assert_eq!(remote::parse_marker("KYTRIX_GATE_EXIT=oops 2 3"), None);
        assert_eq!(remote::parse_marker("KYTRIX_GATE_EXIT=0"), None);
        assert_eq!(remote::parse_marker("running 12 tests"), None);
    }

    #[test]
    fn heads_render_the_leading_output_and_the_truncation_note() {
        let mut heads = Heads {
            stdout: vec!["compiling".to_owned(), "running tests".to_owned()],
            stderr: vec!["warning: unused".to_owned()],
            stderr_tail: VecDeque::new(),
            truncated: false,
        };
        let rendered = heads.render();
        assert!(
            rendered.contains("stderr:\n    warning: unused"),
            "{rendered}"
        );
        assert!(rendered.contains("stdout:\n    compiling"), "{rendered}");
        assert!(!rendered.contains("truncated"), "{rendered}");

        heads.truncated = true;
        heads.stderr_tail = VecDeque::from(["error: out of disk".to_owned()]);
        let rendered = heads.render();
        assert!(rendered.contains("truncated"), "{rendered}");
        assert!(
            rendered.contains("stderr (tail):\n    error: out of disk"),
            "{rendered}"
        );
    }

    fn gate_result(exit_code: Option<i32>) -> GateResult {
        GateResult {
            platform: Platform::Win,
            label: "test".to_owned(),
            command: "cargo test".to_owned(),
            exit_code,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn a_run_passes_only_when_every_command_passed() {
        assert!(all_passed(&[gate_result(Some(0)), gate_result(Some(0))]));
        assert!(!all_passed(&[gate_result(Some(0)), gate_result(Some(101))]));
        // A command that never produced an exit status did not pass.
        assert!(!all_passed(&[gate_result(None)]));
        // A run that executed nothing has not gated anything.
        assert!(!all_passed(&[]));
    }

    fn remote_plan(platform: Platform, scope: &str, step: &str) -> PlatformPlan {
        let config = parse(&[
            "--platform",
            platform.name(),
            "--scope",
            scope,
            "--step",
            step,
        ])
        .expect("parse the remote run");
        build_plan(&config)
            .expect("build the remote plan")
            .remove(0)
    }

    fn session(exit_code: Option<i32>) -> ProcessOutput {
        ProcessOutput {
            exit_code,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn a_remote_summary_maps_every_marker_to_its_command() {
        let plan = remote_plan(Platform::Mac, "ui_core", "layer");
        let markers = [
            RemoteMarker::GateExit {
                index: 0,
                exit_code: 0,
                elapsed_secs: 1,
            },
            RemoteMarker::GateExit {
                index: 2,
                exit_code: 101,
                elapsed_secs: 3,
            },
            RemoteMarker::TotalExit(1),
        ];
        let results = remote::interpret(
            &plan,
            session(Some(1)),
            &Heads::default(),
            &markers,
            "my_macos",
        )
        .expect("a completed run");
        assert_eq!(results.len(), plan.commands.len());
        assert_eq!(results[0].exit_code, Some(0));
        assert_eq!(results[0].elapsed, Duration::from_secs(1));
        // A command without its own marker never counts as a pass.
        assert_eq!(results[1].exit_code, None);
        assert_eq!(results[2].exit_code, Some(101));
        assert_eq!(results[4].exit_code, None);
        assert!(!all_passed(&results));
    }

    #[test]
    fn the_first_marker_for_a_command_wins() {
        let plan = remote_plan(Platform::Mac, "ui_core", "layer");
        let markers = [
            RemoteMarker::GateExit {
                index: 1,
                exit_code: 0,
                elapsed_secs: 4,
            },
            RemoteMarker::GateExit {
                index: 1,
                exit_code: 101,
                elapsed_secs: 9,
            },
            RemoteMarker::TotalExit(0),
        ];
        let results = remote::interpret(
            &plan,
            session(Some(0)),
            &Heads::default(),
            &markers,
            "my_macos",
        )
        .expect("a completed run");
        assert_eq!(results[1].exit_code, Some(0));
        assert_eq!(results[1].elapsed, Duration::from_secs(4));
    }

    #[test]
    fn a_remote_lock_timeout_names_the_host() {
        let plan = remote_plan(Platform::Linux, "xtask", "layer");
        let error = remote::interpret(
            &plan,
            session(Some(9)),
            &Heads::default(),
            &[RemoteMarker::LockTimeout(1800)],
            "my_ubuntu",
        )
        .expect_err("a lock timeout is an error");
        assert!(
            matches!(&error, GateError::RemoteLockTimeout { host, timeout } if host == "my_ubuntu" && *timeout == 1800),
            "{error}"
        );
    }

    #[test]
    fn a_remote_checkout_abort_names_the_stage() {
        let plan = remote_plan(Platform::Mac, "xtask", "quick");
        let error = remote::interpret(
            &plan,
            session(Some(5)),
            &Heads::default(),
            &[RemoteMarker::Abort("checkout".to_owned())],
            "my_macos",
        )
        .expect_err("an aborted checkout is an error");
        let message = error.to_string();
        assert!(message.contains("my_macos"), "{message}");
        assert!(message.contains("checkout"), "{message}");
    }

    #[test]
    fn an_ssh_transport_failure_is_reported_as_ssh() {
        let plan = remote_plan(Platform::Mac, "xtask", "quick");
        let error = remote::interpret(
            &plan,
            session(Some(255)),
            &Heads::default(),
            &[],
            "my_macos",
        )
        .expect_err("a transport failure is an error");
        assert!(
            matches!(&error, GateError::SshFailed { host, .. } if host == "my_macos"),
            "{error}"
        );
    }

    #[test]
    fn a_script_killed_before_its_summary_is_a_remote_abort() {
        let plan = remote_plan(Platform::Linux, "xtask", "layer");
        let heads = Heads {
            stdout: Vec::new(),
            stderr: (0..HEAD_LINES)
                .map(|line| format!("compiling line {line}"))
                .collect(),
            stderr_tail: VecDeque::from(["error: Disk quota exceeded (os error 122)".to_owned()]),
            truncated: true,
        };
        let error = remote::interpret(&plan, session(Some(137)), &heads, &[], "my_ubuntu")
            .expect_err("a killed script is an error");
        assert!(matches!(&error, GateError::RemoteAborted { .. }), "{error}");
        let message = error.to_string();
        assert!(message.contains("my_ubuntu"), "{message}");
        assert!(message.contains("exit 137"), "{message}");
        assert!(
            message.contains("Disk quota exceeded"),
            "the stderr tail must be kept: {message}"
        );
    }

    #[test]
    fn an_interrupted_script_is_not_reported_as_an_ssh_failure() {
        // ssh itself was killed locally (no exit status): the classification must
        // not point the reader at key authentication.
        let plan = remote_plan(Platform::Mac, "xtask", "quick");
        let error = remote::interpret(&plan, session(None), &Heads::default(), &[], "my_macos")
            .expect_err("an interrupted run is an error");
        assert!(matches!(&error, GateError::RemoteAborted { .. }), "{error}");
    }

    fn source_tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temp dir");
        for (name, contents) in files {
            let path = root.path().join(UI_CORE_SOURCE_DIR).join(name);
            fs::create_dir_all(path.parent().expect("source dir")).expect("create source dir");
            fs::write(&path, contents).expect("write source fixture");
        }
        root
    }

    fn sealed_wrapper() -> String {
        format!(
            "{SYNC_SUBMIT_CFG}\nfn inline_submit() {{\n    renderer.publish(FrameRequest {{}});\n}}\n"
        )
    }

    #[test]
    fn an_ungated_synchronous_submit_fails_the_source_gate() {
        let root = source_tree(&[(
            SYNC_SUBMIT_SOURCE,
            "fn submit_gpu() { renderer.publish(FrameRequest {}); }\n",
        )]);
        let error = check_sync_submit_call_sites(root.path())
            .expect_err("an unsealed call site must fail the gate");
        assert!(error.contains(SYNC_SUBMIT_WRAPPER), "{error}");
    }

    #[test]
    fn a_sealed_synchronous_submit_passes_the_source_gate() {
        let root = source_tree(&[
            (SYNC_SUBMIT_SOURCE, &sealed_wrapper()),
            ("render/compose.rs", "fn compose() {}\n"),
        ]);
        check_sync_submit_call_sites(root.path()).expect("a sealed wrapper passes");
    }

    #[test]
    fn a_synchronous_submit_outside_the_sealed_file_fails_the_source_gate() {
        let root = source_tree(&[
            (SYNC_SUBMIT_SOURCE, &sealed_wrapper()),
            (
                "render/delta.rs",
                "fn leak() { renderer.publish(FrameRequest {}); }\n",
            ),
        ]);
        let error = check_sync_submit_call_sites(root.path())
            .expect_err("a call outside the sealed file must fail");
        assert!(error.contains("delta.rs"), "{error}");
    }

    #[test]
    fn a_synchronous_submit_outside_the_wrapper_body_fails_the_source_gate() {
        let root = source_tree(&[(
            SYNC_SUBMIT_SOURCE,
            &format!(
                "{SYNC_SUBMIT_CFG}\nfn inline_submit() {{\n    let _ = 0;\n}}\nfn leak() {{\n    renderer.publish(FrameRequest {{}});\n}}\n"
            ),
        )]);
        let error = check_sync_submit_call_sites(root.path())
            .expect_err("a call outside the wrapper body must fail");
        assert!(error.contains("outside"), "{error}");
    }

    #[test]
    fn a_cfg_attribute_that_does_not_directly_gate_the_wrapper_fails_the_source_gate() {
        let root = source_tree(&[(
            SYNC_SUBMIT_SOURCE,
            &format!(
                "{SYNC_SUBMIT_CFG}\nfn spacer() {{}}\nfn inline_submit() {{\n    renderer.publish(FrameRequest {{}});\n}}\n"
            ),
        )]);
        let error = check_sync_submit_call_sites(root.path())
            .expect_err("a cfg that gates another item must fail");
        assert!(error.contains(SYNC_SUBMIT_CFG), "{error}");
    }

    #[test]
    fn a_blocking_token_inside_the_ui_thread_submit_file_fails_the_source_gate() {
        for (statement, expected) in [
            ("renderer.wait_fence();", "wait_fence"),
            ("present.submit();", "present"),
        ] {
            let root = source_tree(&[(
                SYNC_SUBMIT_SOURCE,
                &format!(
                    "{SYNC_SUBMIT_CFG}\nfn inline_submit() {{\n    {statement}\n    renderer.publish(FrameRequest {{}});\n}}\n"
                ),
            )]);
            let error = check_sync_submit_call_sites(root.path())
                .expect_err("a blocking token must fail the source gate");
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn whitelisted_observation_names_pass_the_blocking_token_scan() {
        let root = source_tree(&[(
            SYNC_SUBMIT_SOURCE,
            &format!(
                "{SYNC_SUBMIT_CFG}\nfn inline_submit() {{\n    let presented_at = 1_u64;\n    let present_cpu_ns = presented_at;\n    let wait_value = present_cpu_ns;\n    renderer.publish(FrameRequest {{}});\n}}\n"
            ),
        )]);
        check_sync_submit_call_sites(root.path()).expect("whitelisted observation names pass");
    }

    #[test]
    fn the_repository_sources_pass_the_synchronous_submit_source_gate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        check_sync_submit_call_sites(&root)
            .expect("the ui_core sources must keep synchronous submits sealed");
    }

    fn symbol_fixture(symbols: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().expect("temp dir");
        let path = root.path().join(UI_CORE_RELEASE_RLIB);
        let bytes = symbols.join("..");
        fs::write(&path, bytes.as_bytes()).expect("write rlib fixture");
        (root, path)
    }

    #[test]
    fn the_synchronous_submit_symbols_are_the_expected_mangled_names() {
        assert_eq!(
            SYNC_SUBMIT_SYMBOLS,
            ["8Renderer7publish", "14WindowRenderer7publish"],
            "mangled lengths are part of the scan: WindowRenderer is 14 bytes and Renderer is 8"
        );
    }

    #[test]
    fn the_production_symbol_scan_rejects_every_referenced_submit_symbol() {
        for symbol in SYNC_SUBMIT_SYMBOLS {
            let (_root, path) = symbol_fixture(&[RENDERER_CONTROL_SYMBOL, symbol]);
            let error = check_production_submit_symbols(&path)
                .expect_err("a leaked submit symbol must fail the gate");
            assert!(error.contains(symbol), "{error}");
        }
    }

    #[test]
    fn the_production_symbol_scan_accepts_a_library_without_the_submit_symbol() {
        let (_root, path) = symbol_fixture(&[RENDERER_CONTROL_SYMBOL]);
        check_production_submit_symbols(&path).expect("a sealed submit passes");
    }

    #[test]
    fn the_production_symbol_scan_needs_its_control_symbol() {
        let (_root, path) = symbol_fixture(&["no renderer symbols"]);
        let error = check_production_submit_symbols(&path)
            .expect_err("an unreadable library cannot prove anything");
        assert!(error.contains(RENDERER_CONTROL_SYMBOL), "{error}");
    }
}
