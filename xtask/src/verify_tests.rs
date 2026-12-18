use std::{fs, path::PathBuf};

use tempfile::TempDir;

use crate::{
    CliError,
    audit::AuditError,
    coverage::CoverageError,
    dxil::DxilError,
    parse_verify_options,
    perf_gate::PerfGateError,
    verify::{self, VerifyError, VerifyOptions},
};

#[test]
fn verify_options_default_and_cli_parsing_cover_all_flags() {
    let defaults = VerifyOptions::default();
    assert!(!defaults.fast);
    assert!(defaults.baseline.is_none());
    assert!(!defaults.full_perf);
    assert!(defaults.base.is_none());
    assert!(!defaults.skip_dxil);

    let parsed_default = parse_verify_options(Vec::<String>::new().into_iter()).expect("empty");
    assert!(!parsed_default.fast);
    assert!(!parsed_default.full_perf);
    assert!(!parsed_default.skip_dxil);
    assert!(parsed_default.baseline.is_none());
    assert!(parsed_default.base.is_none());

    let parsed_all = parse_verify_options(
        [
            "--fast",
            "--baseline",
            "target/perf-baseline.json",
            "--full-perf",
            "--base",
            "origin/main",
            "--skip-dxil",
        ]
        .into_iter()
        .map(str::to_owned),
    )
    .expect("all flags");
    assert!(parsed_all.fast);
    assert_eq!(
        parsed_all.baseline,
        Some(PathBuf::from("target/perf-baseline.json"))
    );
    assert!(parsed_all.full_perf);
    assert_eq!(parsed_all.base.as_deref(), Some("origin/main"));
    assert!(parsed_all.skip_dxil);

    assert!(matches!(
        parse_verify_options(["--baseline"].into_iter().map(str::to_owned)),
        Err(CliError::MissingVerifyArg)
    ));
    assert!(matches!(
        parse_verify_options(["--base"].into_iter().map(str::to_owned)),
        Err(CliError::MissingVerifyArg)
    ));
    assert!(matches!(
        parse_verify_options(["--unknown"].into_iter().map(str::to_owned)),
        Err(CliError::UnexpectedArgument(ref flag)) if flag == "--unknown"
    ));
}

#[test]
fn verify_error_conversions_and_display_messages_are_distinct() {
    let from_audit: VerifyError = AuditError::Violations { violations: 2 }.into();
    assert!(matches!(from_audit, VerifyError::Audit(_)));
    assert!(from_audit.to_string().contains("2 violation"));

    let from_cov: VerifyError = CoverageError::NoTargets.into();
    assert!(matches!(from_cov, VerifyError::Coverage(_)));
    assert!(from_cov.to_string().contains("coverage"));

    let from_perf: VerifyError = PerfGateError::MissingPayload.into();
    assert!(matches!(from_perf, VerifyError::PerfGate(_)));
    assert!(from_perf.to_string().contains("PERF_GATE_JSON:"));

    let from_dxil: VerifyError = DxilError::DxcNotFound {
        kits_dir: "kits".to_owned(),
    }
    .into();
    assert!(matches!(from_dxil, VerifyError::Dxil(_)));
    assert!(from_dxil.to_string().contains("dxc.exe"));
}

#[test]
fn verify_run_fails_fast_when_workspace_manifest_is_missing() {
    let dir = TempDir::new().expect("create tempdir");
    fs::write(dir.path().join("orphan.rs"), "fn main() {}\n").expect("write file");
    let err = verify::run(dir.path(), &VerifyOptions::default()).expect_err("must fail");
    assert!(matches!(err, VerifyError::CommandFailed { .. }));
}
