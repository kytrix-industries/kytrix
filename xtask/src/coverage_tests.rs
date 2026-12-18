use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::TempDir;

use crate::{
    CliError,
    coverage::{
        self, CoverageError, CoverageGroup, CoverageScope, CrateCoverageReport,
        FileCoverageFailure, MIN_CRATE_LINE_PCT, MIN_CRATE_REGION_PCT, MIN_FILE_LINE_PCT,
        crate_meets_thresholds, discover_targets, is_baseline_crate_dir, is_excluded_source, pct,
    },
    parse_coverage_scope,
};

fn make_report(
    files_checked: usize,
    lines_covered: u64,
    lines_total: u64,
    regions_covered: u64,
    regions_total: u64,
    functions_covered: u64,
    functions_total: u64,
    failures: Vec<FileCoverageFailure>,
) -> CrateCoverageReport {
    CrateCoverageReport {
        package: "demo".to_owned(),
        files_checked,
        lines_covered,
        lines_total,
        functions_covered,
        functions_total,
        regions_covered,
        regions_total,
        failures,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write file");
}

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scheme_a_thresholds_enforce_95_90_90_without_function_gate() {
    assert!((MIN_CRATE_LINE_PCT - 95.0).abs() < f64::EPSILON);
    assert!((MIN_CRATE_REGION_PCT - 90.0).abs() < f64::EPSILON);
    assert!((MIN_FILE_LINE_PCT - 90.0).abs() < f64::EPSILON);
    assert!((pct(0, 0) - 100.0).abs() < f64::EPSILON);
    assert!((pct(9, 10) - 90.0).abs() < f64::EPSILON);

    let passing = make_report(1, 95, 100, 90, 100, 1, 10, Vec::new());
    assert!(crate_meets_thresholds(&passing));

    let low_lines = make_report(1, 94, 100, 95, 100, 10, 10, Vec::new());
    assert!(!crate_meets_thresholds(&low_lines));

    let low_regions = make_report(1, 96, 100, 89, 100, 10, 10, Vec::new());
    assert!(!crate_meets_thresholds(&low_regions));

    let zero_files = make_report(0, 100, 100, 100, 100, 10, 10, Vec::new());
    assert!(!crate_meets_thresholds(&zero_files));

    let with_file_failure = make_report(
        2,
        96,
        100,
        92,
        100,
        10,
        10,
        vec![FileCoverageFailure {
            file: PathBuf::from("src/weak.rs"),
            lines_covered: 89,
            lines_total: 100,
            functions_covered: 1,
            functions_total: 1,
            regions_covered: 89,
            regions_total: 100,
            detail: "below 90%".to_owned(),
        }],
    );
    assert!(!crate_meets_thresholds(&with_file_failure));

    let exact_90_file = make_report(2, 9600, 10000, 9500, 10000, 5, 10, Vec::new());
    assert!(crate_meets_thresholds(&exact_90_file));

    let below_90_by_tenth = make_report(
        2,
        9600,
        10000,
        9500,
        10000,
        10,
        10,
        vec![FileCoverageFailure {
            file: PathBuf::from("src/almost.rs"),
            lines_covered: 899,
            lines_total: 1000,
            functions_covered: 1,
            functions_total: 1,
            regions_covered: 950,
            regions_total: 1000,
            detail: "89.90% < 90.00%".to_owned(),
        }],
    );
    assert!((pct(899, 1000) - 89.9).abs() < 1e-9);
    assert!((pct(900, 1000) - 90.0).abs() < 1e-9);
    assert!(!crate_meets_thresholds(&below_90_by_tenth));
}

#[test]
fn is_excluded_source_only_excludes_tests_and_ffi_shells() {
    assert!(is_excluded_source("crates/ui/src/core_tests.rs"));
    assert!(is_excluded_source("crates/ui/src/tests.rs"));
    assert!(is_excluded_source("crates/ui/src/platform/host_ffi.rs"));
    assert!(is_excluded_source("src/nested/win32_ffi.rs"));

    assert!(!is_excluded_source("crates/ui/src/lib.rs"));
    assert!(!is_excluded_source("crates/ui/src/tests_helper.rs"));
    assert!(!is_excluded_source("crates/ui/src/ffi_helpers.rs"));
    assert!(!is_excluded_source("crates/ui/src/test_support.rs"));
    assert!(!is_excluded_source("crates/ui/src/clipboard_ffi_extra.rs"));
}

#[test]
fn coverage_group_and_baseline_crate_dir_match_expected_universe() {
    assert_eq!(
        CoverageGroup::from_arg("foundation"),
        Some(CoverageGroup::Foundation)
    );
    assert_eq!(CoverageGroup::from_arg("data"), Some(CoverageGroup::Data));
    assert_eq!(
        CoverageGroup::from_arg("platform"),
        Some(CoverageGroup::Platform)
    );
    assert_eq!(CoverageGroup::from_arg("ui"), Some(CoverageGroup::Ui));
    assert_eq!(CoverageGroup::from_arg("widgets"), None);

    assert_eq!(CoverageGroup::Foundation.dir_name(), "foundation");
    assert_eq!(CoverageGroup::Data.dir_name(), "data");
    assert_eq!(CoverageGroup::Platform.dir_name(), "platform");
    assert_eq!(CoverageGroup::Ui.dir_name(), "ui");

    assert!(is_baseline_crate_dir("crates/ui"));
    assert!(is_baseline_crate_dir("crates/platform/desktop_window"));
    assert!(is_baseline_crate_dir("crates/platform/desktop_render"));
    assert!(is_baseline_crate_dir("crates/foundation/i18n"));
    assert!(is_baseline_crate_dir("crates/data/market_model"));
    assert!(!is_baseline_crate_dir("crates/platform/keyring"));
    assert!(!is_baseline_crate_dir("crates/platform/proxy"));
    assert!(!is_baseline_crate_dir("crates/platform/process"));
    assert!(!is_baseline_crate_dir("crates/platform/clipboard"));
    assert!(!is_baseline_crate_dir("crates/platform/font"));
    assert!(!is_baseline_crate_dir("crates/widget"));
    assert!(!is_baseline_crate_dir("crates/kytrix"));
    assert!(!is_baseline_crate_dir("crates/ai/local_ai"));
    assert!(!is_baseline_crate_dir("xtask"));
}

#[test]
fn discover_targets_and_changed_intersection_resolve_baseline_crates() {
    let dir = TempDir::new().expect("create tempdir");
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/foundation/i18n\", \"crates/data/data_core\", \"crates/platform/keyring\", \"crates/platform/desktop_window\", \"crates/platform/desktop_render\", \"crates/ui\", \"crates/widget\"]\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/i18n/Cargo.toml",
        "[package]\nname = \"i18n\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/i18n/src/lib.rs",
        "pub fn t() {}\n",
    );
    write_file(
        dir.path(),
        "crates/data/data_core/Cargo.toml",
        "[package]\nname = \"data_core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ni18n = { path = \"../../foundation/i18n\" }\n",
    );
    write_file(
        dir.path(),
        "crates/data/data_core/src/lib.rs",
        "pub fn d() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/keyring/Cargo.toml",
        "[package]\nname = \"platform_keyring\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/keyring/src/lib.rs",
        "pub fn k() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/Cargo.toml",
        "[package]\nname = \"platform_desktop_window\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/lib.rs",
        "pub fn dw() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/Cargo.toml",
        "[package]\nname = \"platform_desktop_render\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/lib.rs",
        "pub fn dr() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(dir.path(), "crates/ui/src/lib.rs", "pub fn u() {}\n");
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ndata_core = { path = \"../data/data_core\" }\n",
    );
    write_file(dir.path(), "crates/widget/src/lib.rs", "pub fn w() {}\n");

    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial"]);

    let all: Vec<String> = discover_targets(dir.path(), &CoverageScope::All)
        .expect("all targets")
        .into_iter()
        .map(|t| t.package)
        .collect();
    assert_eq!(
        all,
        vec![
            "data_core",
            "i18n",
            "platform_desktop_render",
            "platform_desktop_window",
            "ui",
        ]
    );

    let foundation: Vec<String> =
        discover_targets(dir.path(), &CoverageScope::Group(CoverageGroup::Foundation))
            .expect("foundation")
            .into_iter()
            .map(|t| t.package)
            .collect();
    assert_eq!(foundation, vec!["i18n"]);

    let platform: Vec<String> =
        discover_targets(dir.path(), &CoverageScope::Group(CoverageGroup::Platform))
            .expect("platform")
            .into_iter()
            .map(|t| t.package)
            .collect();
    assert_eq!(
        platform,
        vec!["platform_desktop_render", "platform_desktop_window"]
    );

    let only_ui: Vec<String> = discover_targets(dir.path(), &CoverageScope::Crate("ui".to_owned()))
        .expect("crate ui")
        .into_iter()
        .map(|t| t.package)
        .collect();
    assert_eq!(only_ui, vec!["ui"]);

    let only_dw: Vec<String> = discover_targets(
        dir.path(),
        &CoverageScope::Crate("platform_desktop_window".to_owned()),
    )
    .expect("crate platform_desktop_window")
    .into_iter()
    .map(|t| t.package)
    .collect();
    assert_eq!(only_dw, vec!["platform_desktop_window"]);

    let missing_thin = discover_targets(
        dir.path(),
        &CoverageScope::Crate("platform_keyring".to_owned()),
    )
    .expect_err("thin platform crate must return CrateNotFound");
    assert!(matches!(
        missing_thin,
        CoverageError::CrateNotFound(ref n) if n == "platform_keyring"
    ));
    assert!(missing_thin.to_string().contains("crates/platform"));

    let missing_err = discover_targets(dir.path(), &CoverageScope::Crate("widget".to_owned()))
        .expect_err("non-baseline crate must return CrateNotFound");
    assert!(matches!(missing_err, CoverageError::CrateNotFound(ref n) if n == "widget"));

    let empty_changed =
        coverage::run(dir.path(), CoverageScope::Changed { base: None }).expect("clean changed");
    assert!(empty_changed.is_empty());

    write_file(
        dir.path(),
        "crates/widget/src/lib.rs",
        "pub fn w() -> u32 { 1 }\n",
    );
    let non_baseline_only = discover_targets(dir.path(), &CoverageScope::Changed { base: None })
        .expect("changed non-baseline");
    assert!(non_baseline_only.is_empty());

    write_file(
        dir.path(),
        "crates/foundation/i18n/src/lib.rs",
        "pub fn t() -> u32 { 2 }\n",
    );
    let affected_baseline: Vec<String> =
        discover_targets(dir.path(), &CoverageScope::Changed { base: None })
            .expect("changed i18n")
            .into_iter()
            .map(|t| t.package)
            .collect();
    assert_eq!(affected_baseline, vec!["data_core", "i18n"]);
}

#[test]
fn coverage_error_diagnostics_and_cli_parsing_handle_invalid_inputs() {
    let empty_ws = TempDir::new().expect("create tempdir");
    write_file(
        empty_ws.path(),
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/widget\"]\n",
    );
    write_file(
        empty_ws.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        empty_ws.path(),
        "crates/widget/src/lib.rs",
        "pub fn w() {}\n",
    );
    let no_targets = coverage::run(empty_ws.path(), CoverageScope::All).expect_err("no targets");
    assert!(matches!(no_targets, CoverageError::NoTargets));

    let threshold_msg = CoverageError::ThresholdNotMet { failed_crates: 2 }.to_string();
    assert!(threshold_msg.contains("95%"));
    assert!(threshold_msg.contains("90%"));

    assert_eq!(
        parse_coverage_scope(Vec::<String>::new().into_iter()).expect("all"),
        CoverageScope::All
    );
    assert_eq!(
        parse_coverage_scope(["--group", "data"].into_iter().map(str::to_owned)).expect("group"),
        CoverageScope::Group(CoverageGroup::Data)
    );
    assert_eq!(
        parse_coverage_scope(["--group", "platform"].into_iter().map(str::to_owned))
            .expect("platform group"),
        CoverageScope::Group(CoverageGroup::Platform)
    );
    assert_eq!(
        parse_coverage_scope(["--crate", "ui"].into_iter().map(str::to_owned)).expect("crate"),
        CoverageScope::Crate("ui".to_owned())
    );
    assert_eq!(
        parse_coverage_scope(
            ["--changed", "--base", "HEAD~1"]
                .into_iter()
                .map(str::to_owned)
        )
        .expect("changed base"),
        CoverageScope::Changed {
            base: Some("HEAD~1".to_owned())
        }
    );

    assert!(matches!(
        parse_coverage_scope(["--base", "main"].into_iter().map(str::to_owned)),
        Err(CliError::InvalidCoverageArgs(_))
    ));
    assert!(matches!(
        parse_coverage_scope(
            ["--group", "ui", "--crate", "ui"]
                .into_iter()
                .map(str::to_owned)
        ),
        Err(CliError::UnexpectedArgument(_))
    ));
}
