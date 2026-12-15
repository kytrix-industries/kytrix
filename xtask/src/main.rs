mod bump;
#[cfg(test)]
mod bump_tests;
mod coverage;
mod dxil;
#[cfg(test)]
mod dxil_tests;
mod perf_gate;
#[cfg(test)]
mod perf_gate_tests;
mod ui_audit;

use std::{io, path::PathBuf, process::ExitCode};

use bump::{BumpKind, BumpOutcome, find_repository_root, run};
use thiserror::Error;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    run_cli(args).unwrap_or_else(|error| {
        eprintln!("error: {error}");
        ExitCode::FAILURE
    })
}

fn run_cli(args: Vec<String>) -> Result<ExitCode, CliError> {
    let mut args = args.into_iter();
    let command = args.next().ok_or(CliError::MissingCommand)?;
    match command.as_str() {
        "bump-version" => {
            run_bump(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "coverage" => {
            run_coverage(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "perf-gate" => {
            run_perf_gate(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "verify-dxil" => {
            run_verify_dxil(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "ui-audit" => {
            run_ui_audit(args)?;
            Ok(ExitCode::SUCCESS)
        }

        command => Err(CliError::UnknownCommand(command.to_owned())),
    }
}

fn run_bump(mut args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let kind = args.next().ok_or(CliError::MissingKind)?;
    let kind = BumpKind::from_arg(&kind).ok_or(CliError::InvalidKind(kind))?;
    if let Some(extra) = args.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }

    let root = repository_root()?;
    let outcome = run(&root, kind)?;
    print_outcome(&outcome);

    Ok(())
}

fn parse_coverage_scope(
    mut args: impl Iterator<Item = String>,
) -> Result<coverage::CoverageScope, CliError> {
    match args.next().as_deref() {
        None => Ok(coverage::CoverageScope::All),
        Some("--group") => {
            let raw = args.next().ok_or(CliError::MissingCoverageArg)?;
            let group =
                coverage::CoverageGroup::from_arg(&raw).ok_or(CliError::UnexpectedArgument(raw))?;
            if let Some(extra) = args.next() {
                return Err(CliError::UnexpectedArgument(extra));
            }
            Ok(coverage::CoverageScope::Group(group))
        }
        Some("--crate") => {
            let name = args.next().ok_or(CliError::MissingCoverageArg)?;
            if let Some(extra) = args.next() {
                return Err(CliError::UnexpectedArgument(extra));
            }
            Ok(coverage::CoverageScope::Crate(name))
        }
        Some(flag) => Err(CliError::UnexpectedArgument(flag.to_owned())),
    }
}

fn run_coverage(args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let scope = parse_coverage_scope(args)?;
    let root = repository_root()?;
    coverage::run(&root, scope)?;
    Ok(())
}

fn parse_perf_gate_options(
    mut args: impl Iterator<Item = String>,
) -> Result<perf_gate::PerfGateOptions, CliError> {
    let mut opts = perf_gate::PerfGateOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--save-baseline" => {
                let p = args.next().ok_or(CliError::MissingPerfGateArg)?;
                opts.save_baseline = Some(PathBuf::from(p));
            }
            "--baseline" => {
                let p = args.next().ok_or(CliError::MissingPerfGateArg)?;
                opts.baseline = Some(PathBuf::from(p));
            }
            "--max-regression-pct" => {
                let raw = args.next().ok_or(CliError::MissingPerfGateArg)?;
                let pct = raw
                    .parse::<f64>()
                    .map_err(|_| CliError::UnexpectedArgument(raw))?;
                opts.max_regression_pct = pct;
            }
            "--skip-bench-compile" => {
                opts.skip_bench_compile = true;
            }
            other => return Err(CliError::UnexpectedArgument(other.to_owned())),
        }
    }
    Ok(opts)
}

fn run_perf_gate(args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let opts = parse_perf_gate_options(args)?;
    let root = repository_root()?;
    perf_gate::run(&root, &opts)?;
    Ok(())
}

fn run_verify_dxil(mut args: impl Iterator<Item = String>) -> Result<(), CliError> {
    if let Some(extra) = args.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }
    let root = repository_root()?;
    dxil::run(&root)?;
    Ok(())
}

fn run_ui_audit(mut args: impl Iterator<Item = String>) -> Result<(), CliError> {
    if let Some(extra) = args.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }
    let root = repository_root()?;
    ui_audit::run(&root)?;
    Ok(())
}

fn repository_root() -> Result<PathBuf, CliError> {
    let current_dir = std::env::current_dir().map_err(CliError::CurrentDirectory)?;
    Ok(find_repository_root(&current_dir)?)
}

fn print_outcome(outcome: &BumpOutcome) {
    println!("Bumped kytrix {} -> {}", outcome.previous, outcome.next);
    println!("  Cargo.toml: [workspace.package] version");
    println!("  Packager.toml: version");
    if outcome.notes_created {
        println!(
            "  release_notes/v{}/: created (en.md, zh-CN.md)",
            outcome.next
        );
    } else {
        println!(
            "  release_notes/v{}/: already exists (left unchanged)",
            outcome.next
        );
    }
    println!(
        "Next: review release_notes/v{0}/en.md and release_notes/v{0}/zh-CN.md and tag v{0}.",
        outcome.next
    );
}

fn print_usage() {
    println!(concat!(
        "Usage:\n",
        "  cargo xtask bump-version <major|minor|patch>\n",
        "  cargo xtask coverage [--group foundation|data|ui | --crate <name>]\n",
        "  cargo xtask perf-gate [--baseline <path>] [--save-baseline <path>] [--max-regression-pct <pct>]\n",
        "  cargo xtask verify-dxil\n",
        "  cargo xtask ui-audit\n",
        "\n",
        "bump-version bumps [workspace.package] version in Cargo.toml and the top-level\n",
        "version in Packager.toml, and creates release_notes/vX.Y.Z/en.md and zh-CN.md\n",
        "when the version directory is missing. A version directory that already exists\n",
        "must hold both files.\n",
        "\n",
        "coverage runs LLVM source-based coverage (lines, functions, regions = 100.00%)\n",
        "against foundation, data, and ui crates.\n",
        "\n",
        "perf-gate validates ui structural invariants, latency redlines, Criterion bench\n",
        "compilation, and optional baseline regression comparisons.\n",
        "\n",
        "verify-dxil recompiles all 15 D3D12 HLSL entry points via dxc.exe and compares\n",
        "each output byte-for-byte against the committed .dxil files.\n",
        "\n",
        "ui-audit runs zero-allowlist UI architecture, zero-comment, and asset checks.\n",
    ));
}

#[derive(Debug, Error)]
enum CliError {
    #[error(
        "missing command (expected `bump-version`, `coverage`, `perf-gate`, `verify-dxil`, or `ui-audit`)"
    )]
    MissingCommand,
    #[error(
        "unknown command `{0}` (expected `bump-version`, `coverage`, `perf-gate`, `verify-dxil`, or `ui-audit`)"
    )]
    UnknownCommand(String),
    #[error("missing version bump kind (expected `major`, `minor`, or `patch`)")]
    MissingKind,
    #[error("invalid version bump kind `{0}` (expected `major`, `minor`, or `patch`)")]
    InvalidKind(String),
    #[error("missing value for coverage flag")]
    MissingCoverageArg,
    #[error("missing value for perf-gate flag")]
    MissingPerfGateArg,
    #[error("unexpected argument `{0}`")]
    UnexpectedArgument(String),
    #[error("failed to read current directory: {0}")]
    CurrentDirectory(io::Error),
    #[error(transparent)]
    Bump(#[from] bump::BumpError),
    #[error(transparent)]
    Coverage(#[from] coverage::CoverageError),
    #[error(transparent)]
    PerfGate(#[from] perf_gate::PerfGateError),
    #[error(transparent)]
    Dxil(#[from] dxil::DxilError),
    #[error(transparent)]
    UiAudit(#[from] ui_audit::UiAuditError),
}
