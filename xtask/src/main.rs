mod audit;
#[cfg(test)]
mod audit_tests;
mod bump;
#[cfg(test)]
mod bump_tests;
mod coverage;
#[cfg(test)]
mod coverage_tests;
mod dxil;
#[cfg(test)]
mod dxil_tests;
mod perf_gate;
#[cfg(test)]
mod perf_gate_tests;
mod verify;
#[cfg(test)]
mod verify_tests;
mod workspace;
#[cfg(test)]
mod workspace_tests;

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
        "audit" => {
            run_audit(args)?;
            Ok(ExitCode::SUCCESS)
        }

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

        "verify" => {
            run_verify(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "verify-dxil" => {
            run_verify_dxil(args)?;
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
    let mut group: Option<coverage::CoverageGroup> = None;
    let mut crate_name: Option<String> = None;
    let mut changed = false;
    let mut base: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--group" => {
                if group.is_some() || crate_name.is_some() || changed {
                    return Err(CliError::UnexpectedArgument(arg));
                }
                let raw = args.next().ok_or(CliError::MissingCoverageArg)?;
                let parsed = coverage::CoverageGroup::from_arg(&raw)
                    .ok_or(CliError::UnexpectedArgument(raw))?;
                group = Some(parsed);
            }
            "--crate" => {
                if group.is_some() || crate_name.is_some() || changed {
                    return Err(CliError::UnexpectedArgument(arg));
                }
                let name = args.next().ok_or(CliError::MissingCoverageArg)?;
                crate_name = Some(name);
            }
            "--changed" => {
                if group.is_some() || crate_name.is_some() || changed {
                    return Err(CliError::UnexpectedArgument(arg));
                }
                changed = true;
            }
            "--base" => {
                if base.is_some() {
                    return Err(CliError::UnexpectedArgument(arg));
                }
                let ref_name = args.next().ok_or(CliError::MissingCoverageArg)?;
                base = Some(ref_name);
            }
            other => return Err(CliError::UnexpectedArgument(other.to_owned())),
        }
    }

    if base.is_some() && !changed {
        return Err(CliError::InvalidCoverageArgs(
            "`--base` requires `--changed`".to_owned(),
        ));
    }

    if let Some(g) = group {
        Ok(coverage::CoverageScope::Group(g))
    } else if let Some(name) = crate_name {
        Ok(coverage::CoverageScope::Crate(name))
    } else if changed {
        Ok(coverage::CoverageScope::Changed { base })
    } else {
        Ok(coverage::CoverageScope::All)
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
            "--profile" => {
                let raw = args.next().ok_or(CliError::MissingPerfGateArg)?;
                let profile = perf_gate::PerfGateProfile::from_arg(&raw)
                    .ok_or(CliError::UnexpectedArgument(raw))?;
                opts.profile = profile;
            }
            "--package" => {
                let pkg = args.next().ok_or(CliError::MissingPerfGateArg)?;
                opts.packages.push(pkg);
            }
            "--changed" => {
                opts.changed = true;
            }
            "--base" => {
                let ref_name = args.next().ok_or(CliError::MissingPerfGateArg)?;
                opts.base = Some(ref_name);
            }
            "--rounds" => {
                let raw = args.next().ok_or(CliError::MissingPerfGateArg)?;
                let rounds = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::UnexpectedArgument(raw))?;
                opts.rounds = Some(rounds);
            }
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

fn parse_verify_options(
    mut args: impl Iterator<Item = String>,
) -> Result<verify::VerifyOptions, CliError> {
    let mut opts = verify::VerifyOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fast" => opts.fast = true,
            "--baseline" => {
                let p = args.next().ok_or(CliError::MissingVerifyArg)?;
                opts.baseline = Some(PathBuf::from(p));
            }
            "--full-perf" => opts.full_perf = true,
            "--base" => {
                let ref_name = args.next().ok_or(CliError::MissingVerifyArg)?;
                opts.base = Some(ref_name);
            }
            "--skip-dxil" => opts.skip_dxil = true,
            other => return Err(CliError::UnexpectedArgument(other.to_owned())),
        }
    }
    Ok(opts)
}

fn run_verify(args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let opts = parse_verify_options(args)?;
    let root = repository_root()?;
    verify::run(&root, &opts)?;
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

fn run_audit(mut args: impl Iterator<Item = String>) -> Result<(), CliError> {
    if let Some(extra) = args.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }
    let root = repository_root()?;
    audit::run(&root)?;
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
        "  cargo xtask audit\n",
        "  cargo xtask bump-version <major|minor|patch>\n",
        "  cargo xtask coverage [--group foundation|data|platform|ui | --crate <name> | --changed [--base <ref>]]\n",
        "  cargo xtask perf-gate [--profile perf-gate|release] [--package <pkg>]... [--changed [--base <ref>]] [--rounds <n>] [--baseline <path>] [--save-baseline <path>] [--max-regression-pct <pct>]\n",
        "  cargo xtask verify [--fast] [--baseline <path>] [--full-perf] [--base <ref>] [--skip-dxil]\n",
        "  cargo xtask verify-dxil\n",
        "\n",
        "audit runs all 13 zero-allowlist UI, OS SDK boundary, workspace feature, FFI shell, and test hygiene checks.\n",
        "\n",
        "bump-version bumps [workspace.package] version in Cargo.toml and the top-level\n",
        "version in Packager.toml, and creates release_notes/vX.Y.Z/en.md and zh-CN.md\n",
        "when the version directory is missing. A version directory that already exists\n",
        "must hold both files.\n",
        "\n",
        "coverage runs LLVM source-based coverage (crate lines >= 95%, crate regions >= 90%,\n",
        "file lines >= 90%) against foundation, data, platform, and ui crates.\n",
        "\n",
        "perf-gate validates performance redlines, Criterion bench compilation, and\n",
        "optional baseline regression comparisons.\n",
        "\n",
        "verify orchestrates fmt, audit, clippy, workspace tests, coverage, perf-gate,\n",
        "and verify-dxil.\n",
        "\n",
        "verify-dxil recompiles all 17 D3D12 HLSL entry points via dxc.exe and compares\n",
        "each output byte-for-byte against the committed .dxil files.\n",
    ));
}

#[derive(Debug, Error)]
enum CliError {
    #[error(
        "missing command (expected `audit`, `bump-version`, `coverage`, `perf-gate`, `verify`, or `verify-dxil`)"
    )]
    MissingCommand,
    #[error(
        "unknown command `{0}` (expected `audit`, `bump-version`, `coverage`, `perf-gate`, `verify`, or `verify-dxil`)"
    )]
    UnknownCommand(String),
    #[error("missing version bump kind (expected `major`, `minor`, or `patch`)")]
    MissingKind,
    #[error("invalid version bump kind `{0}` (expected `major`, `minor`, or `patch`)")]
    InvalidKind(String),
    #[error("missing value for coverage flag")]
    MissingCoverageArg,
    #[error("invalid coverage options: {0}")]
    InvalidCoverageArgs(String),
    #[error("missing value for perf-gate flag")]
    MissingPerfGateArg,
    #[error("missing value for verify flag")]
    MissingVerifyArg,
    #[error("unexpected argument `{0}`")]
    UnexpectedArgument(String),
    #[error("failed to read current directory: {0}")]
    CurrentDirectory(io::Error),
    #[error(transparent)]
    Audit(#[from] audit::AuditError),
    #[error(transparent)]
    Bump(#[from] bump::BumpError),
    #[error(transparent)]
    Coverage(#[from] coverage::CoverageError),
    #[error(transparent)]
    PerfGate(#[from] perf_gate::PerfGateError),
    #[error(transparent)]
    Verify(#[from] verify::VerifyError),
    #[error(transparent)]
    Dxil(#[from] dxil::DxilError),
}
