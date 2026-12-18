use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

use thiserror::Error;

use crate::{audit, coverage, dxil, perf_gate};

#[derive(Clone, Debug, Default)]
pub struct VerifyOptions {
    pub fast: bool,
    pub baseline: Option<PathBuf>,
    pub full_perf: bool,
    pub base: Option<String>,
    pub skip_dxil: bool,
}

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("command `{command}` failed with status {status}")]
    CommandFailed { command: String, status: String },
    #[error(transparent)]
    Audit(#[from] audit::AuditError),
    #[error(transparent)]
    Coverage(#[from] coverage::CoverageError),
    #[error(transparent)]
    PerfGate(#[from] perf_gate::PerfGateError),
    #[error(transparent)]
    Dxil(#[from] dxil::DxilError),
}

pub fn run(root: &Path, options: &VerifyOptions) -> Result<(), VerifyError> {
    println!("==> [1/7] cargo +nightly fmt --all -- --check");
    run_cargo(root, &["+nightly", "fmt", "--all", "--", "--check"])?;

    println!("==> [2/7] cargo xtask audit");
    audit::run(root)?;

    println!("==> [3/7] cargo +nightly clippy --workspace --all-targets -- -D warnings");
    run_cargo(
        root,
        &[
            "+nightly",
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;

    println!("==> [4/7] cargo test --workspace");
    if cfg!(target_os = "macos") {
        run_cargo(root, &["test", "--workspace", "--", "--test-threads=1"])?;
    } else {
        run_cargo(root, &["test", "--workspace"])?;
    }

    println!("==> [5/7] cargo xtask coverage");
    let cov_scope = if options.fast {
        coverage::CoverageScope::Changed {
            base: options.base.clone(),
        }
    } else {
        coverage::CoverageScope::All
    };
    coverage::run(root, cov_scope)?;

    println!("==> [6/7] cargo xtask perf-gate");
    let perf_opts = perf_gate::PerfGateOptions {
        profile: perf_gate::PerfGateProfile::PerfGate,
        changed: !options.full_perf,
        base: (!options.full_perf).then(|| options.base.clone()).flatten(),
        baseline: options.baseline.clone(),
        ..Default::default()
    };
    perf_gate::run(root, &perf_opts)?;

    #[cfg(target_os = "windows")]
    if !options.skip_dxil {
        println!("==> [7/7] cargo xtask verify-dxil");
        dxil::run(root)?;
    } else {
        println!("==> [7/7] verify-dxil skipped (--skip-dxil)");
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = options.skip_dxil;
        println!("==> [7/7] verify-dxil skipped (non-Windows host)");
    }

    println!("[PASS] verify completed all checks");
    Ok(())
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), VerifyError> {
    let status = Command::new("cargo")
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|source| VerifyError::Spawn {
            program: "cargo".to_owned(),
            source,
        })?;
    if !status.success() {
        return Err(VerifyError::CommandFailed {
            command: format!("cargo {}", args.join(" ")),
            status: status.to_string(),
        });
    }
    Ok(())
}
