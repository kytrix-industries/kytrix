use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Deserialize;
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CoverageScope {
    All,
    Group(CoverageGroup),
    Crate(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverageGroup {
    Foundation,
    Data,
    Ui,
}

impl CoverageGroup {
    pub fn from_arg(value: &str) -> Option<Self> {
        match value {
            "foundation" => Some(Self::Foundation),
            "data" => Some(Self::Data),
            "ui" => Some(Self::Ui),
            _ => None,
        }
    }

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Foundation => "foundation",
            Self::Data => "data",
            Self::Ui => "ui",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CrateTarget {
    pub package: String,
    pub dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct CrateCoverageReport {
    pub package: String,
    pub files_checked: usize,
    pub lines_covered: u64,
    pub lines_total: u64,
    pub functions_covered: u64,
    pub functions_total: u64,
    pub regions_covered: u64,
    pub regions_total: u64,
    pub failures: Vec<FileCoverageFailure>,
}

#[derive(Clone, Debug)]
pub struct FileCoverageFailure {
    pub file: PathBuf,
    pub lines_covered: u64,
    pub lines_total: u64,
    pub functions_covered: u64,
    pub functions_total: u64,
    pub regions_covered: u64,
    pub regions_total: u64,
    pub detail: String,
}

#[derive(Debug, Error)]
pub enum CoverageError {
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
    #[error("could not locate `{tool}` inside rustc sysroot `{sysroot:?}`")]
    MissingLlvmTool { tool: String, sysroot: PathBuf },
    #[error("no coverage target crates found for the requested scope")]
    NoTargets,
    #[error("crate `{0}` not found under crates/foundation, crates/data, or crates/ui")]
    CrateNotFound(String),
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to parse llvm-cov json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("coverage gate failed: {failed_crates} crate(s) below 100.00% coverage")]
    ThresholdNotMet { failed_crates: usize },
}

pub fn run(root: &Path, scope: CoverageScope) -> Result<Vec<CrateCoverageReport>, CoverageError> {
    let root = std::path::absolute(root).map_err(|source| CoverageError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    let targets = discover_targets(&root, &scope)?;
    if targets.is_empty() {
        return Err(CoverageError::NoTargets);
    }

    let tools = locate_llvm_tools()?;
    let target_dir = root.join("target").join("llvm-cov-target");
    let prof_root = target_dir.join("profraw");
    fs::create_dir_all(&prof_root).map_err(|source| CoverageError::Io {
        path: prof_root.clone(),
        source,
    })?;

    let mut reports = Vec::with_capacity(targets.len());
    let mut failed_crates = 0usize;

    for target in &targets {
        let report = measure_crate(&root, &target_dir, &prof_root, &tools, target)?;
        if !report.failures.is_empty() {
            failed_crates += 1;
        }
        reports.push(report);
    }

    print_reports(&reports);

    if failed_crates > 0 {
        return Err(CoverageError::ThresholdNotMet { failed_crates });
    }

    Ok(reports)
}

fn discover_targets(root: &Path, scope: &CoverageScope) -> Result<Vec<CrateTarget>, CoverageError> {
    let mut all = Vec::new();
    for group in [
        CoverageGroup::Foundation,
        CoverageGroup::Data,
        CoverageGroup::Ui,
    ] {
        let group_dir = root.join("crates").join(group.dir_name());
        if group_dir.is_dir() {
            collect_crates(&group_dir, &mut all)?;
        }
    }
    all.sort_by(|a, b| a.package.cmp(&b.package));

    match scope {
        CoverageScope::All => Ok(all),
        CoverageScope::Group(group) => {
            let prefix = root.join("crates").join(group.dir_name());
            Ok(all
                .into_iter()
                .filter(|item| item.dir.starts_with(&prefix))
                .collect())
        }
        CoverageScope::Crate(name) => {
            let found: Vec<CrateTarget> = all
                .into_iter()
                .filter(|item| item.package == *name)
                .collect();
            if found.is_empty() {
                return Err(CoverageError::CrateNotFound(name.clone()));
            }
            Ok(found)
        }
    }
}

fn collect_crates(dir: &Path, out: &mut Vec<CrateTarget>) -> Result<(), CoverageError> {
    let manifest = dir.join("Cargo.toml");
    if manifest.is_file() {
        let content = fs::read_to_string(&manifest).map_err(|source| CoverageError::Io {
            path: manifest.clone(),
            source,
        })?;
        if let Some(package) = parse_package_name(&content) {
            out.push(CrateTarget {
                package,
                dir: dir.to_path_buf(),
            });
        }
        return Ok(());
    }

    let entries = fs::read_dir(dir).map_err(|source| CoverageError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| CoverageError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_crates(&path, out)?;
        }
    }
    Ok(())
}

fn parse_package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some((key, val)) = trimmed.split_once('=')
            && key.trim() == "name"
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'');
            if !cleaned.is_empty() {
                return Some(cleaned.to_owned());
            }
        }
    }
    None
}

struct LlvmTools {
    profdata: PathBuf,
    cov: PathBuf,
}

fn locate_llvm_tools() -> Result<LlvmTools, CoverageError> {
    let sysroot_out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .map_err(|source| CoverageError::Spawn {
            program: "rustc".to_owned(),
            source,
        })?;
    if !sysroot_out.status.success() {
        return Err(CoverageError::CommandFailed {
            command: "rustc --print sysroot".to_owned(),
            status: sysroot_out.status.to_string(),
            stderr: String::from_utf8_lossy(&sysroot_out.stderr).into_owned(),
        });
    }
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot_out.stdout).trim());

    let host_out = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|source| CoverageError::Spawn {
            program: "rustc".to_owned(),
            source,
        })?;
    let host_text = String::from_utf8_lossy(&host_out.stdout);
    let host = host_text
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap_or("x86_64-pc-windows-msvc")
        .trim();

    let bin_dir = sysroot.join("lib").join("rustlib").join(host).join("bin");
    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let profdata = bin_dir.join(format!("llvm-profdata{exe_suffix}"));
    let cov = bin_dir.join(format!("llvm-cov{exe_suffix}"));

    if !profdata.is_file() {
        return Err(CoverageError::MissingLlvmTool {
            tool: "llvm-profdata".to_owned(),
            sysroot,
        });
    }
    if !cov.is_file() {
        return Err(CoverageError::MissingLlvmTool {
            tool: "llvm-cov".to_owned(),
            sysroot,
        });
    }

    Ok(LlvmTools { profdata, cov })
}

fn measure_crate(
    root: &Path,
    target_dir: &Path,
    prof_root: &Path,
    tools: &LlvmTools,
    target: &CrateTarget,
) -> Result<CrateCoverageReport, CoverageError> {
    let crate_prof_dir = prof_root.join(&target.package);
    if crate_prof_dir.exists() {
        fs::remove_dir_all(&crate_prof_dir).map_err(|source| CoverageError::Io {
            path: crate_prof_dir.clone(),
            source,
        })?;
    }
    fs::create_dir_all(&crate_prof_dir).map_err(|source| CoverageError::Io {
        path: crate_prof_dir.clone(),
        source,
    })?;

    let build_prof_dir = prof_root.join("_build");
    let executables = compile_test_binaries(root, target_dir, &build_prof_dir, &target.package)?;
    let prof_pattern = crate_prof_dir.join("%p-%m.profraw");

    let mut test_cmd = Command::new("cargo");
    test_cmd
        .current_dir(root)
        .args(["test", "-p", &target.package, "--lib", "--tests"])
        .env("CARGO_TARGET_DIR", target_dir)
        .env("RUSTFLAGS", "-C instrument-coverage")
        .env("LLVM_PROFILE_FILE", &prof_pattern);
    if cfg!(target_os = "macos") {
        test_cmd.args(["--", "--test-threads=1"]);
    }
    let run_out = test_cmd.output().map_err(|source| CoverageError::Spawn {
        program: "cargo".to_owned(),
        source,
    })?;

    if !run_out.status.success() {
        let mut combined = String::from_utf8_lossy(&run_out.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&run_out.stderr));
        return Err(CoverageError::CommandFailed {
            command: format!("cargo test -p {} --lib --tests", target.package),
            status: run_out.status.to_string(),
            stderr: combined,
        });
    }

    let profraw_files = collect_profraw(&crate_prof_dir)?;
    let merged_profdata = crate_prof_dir.join("merged.profdata");
    let mut merge_cmd = Command::new(&tools.profdata);
    merge_cmd.args(["merge", "-sparse"]);
    for file in &profraw_files {
        merge_cmd.arg(file);
    }
    merge_cmd.arg("-o").arg(&merged_profdata);
    let merge_out = merge_cmd.output().map_err(|source| CoverageError::Spawn {
        program: tools.profdata.display().to_string(),
        source,
    })?;
    if !merge_out.status.success() {
        return Err(CoverageError::CommandFailed {
            command: "llvm-profdata merge".to_owned(),
            status: merge_out.status.to_string(),
            stderr: String::from_utf8_lossy(&merge_out.stderr).into_owned(),
        });
    }

    let mut export_cmd = Command::new(&tools.cov);
    export_cmd.arg("export");
    append_objects(&mut export_cmd, &executables);
    export_cmd
        .arg(format!("--instr-profile={}", merged_profdata.display()))
        .arg("--summary-only");

    let export_out = export_cmd.output().map_err(|source| CoverageError::Spawn {
        program: tools.cov.display().to_string(),
        source,
    })?;
    if !export_out.status.success() {
        return Err(CoverageError::CommandFailed {
            command: "llvm-cov export".to_owned(),
            status: export_out.status.to_string(),
            stderr: String::from_utf8_lossy(&export_out.stderr).into_owned(),
        });
    }

    let parsed: LlvmCovExport = serde_json::from_slice(&export_out.stdout)?;
    let src_dir = canonicalize_normalized(&target.dir.join("src"));

    let mut report = CrateCoverageReport {
        package: target.package.clone(),
        files_checked: 0,
        lines_covered: 0,
        lines_total: 0,
        functions_covered: 0,
        functions_total: 0,
        regions_covered: 0,
        regions_total: 0,
        failures: Vec::new(),
    };

    for entry in parsed.data.into_iter().flat_map(|d| d.files) {
        let file_path = canonicalize_normalized(Path::new(&entry.filename));
        if !file_path.starts_with(&src_dir) {
            continue;
        }
        if is_excluded_source(&file_path) {
            continue;
        }

        let s = entry.summary;
        report.files_checked += 1;
        report.lines_covered += s.lines.covered;
        report.lines_total += s.lines.count;
        report.functions_covered += s.functions.covered;
        report.functions_total += s.functions.count;
        report.regions_covered += s.regions.covered;
        report.regions_total += s.regions.count;

        let full_lines = s.lines.covered == s.lines.count;
        let full_funcs = s.functions.covered == s.functions.count;
        let full_regions = s.regions.covered == s.regions.count;
        if !(full_lines && full_funcs && full_regions) {
            report.failures.push(FileCoverageFailure {
                file: PathBuf::from(entry.filename),
                lines_covered: s.lines.covered,
                lines_total: s.lines.count,
                functions_covered: s.functions.covered,
                functions_total: s.functions.count,
                regions_covered: s.regions.covered,
                regions_total: s.regions.count,
                detail: String::new(),
            });
        }
    }

    if !report.failures.is_empty() {
        let files: Vec<PathBuf> = report.failures.iter().map(|f| f.file.clone()).collect();
        let details = show_uncovered_files(tools, &executables, &merged_profdata, &files);
        for f in &mut report.failures {
            let key = canonicalize_normalized(&f.file);
            if let Some(d) = details.get(&key) {
                f.detail = d.clone();
            }
        }
    }

    if report.files_checked == 0 {
        report.failures.push(FileCoverageFailure {
            file: target.dir.join("src"),
            lines_covered: 0,
            lines_total: 1,
            functions_covered: 0,
            functions_total: 1,
            regions_covered: 0,
            regions_total: 1,
            detail: "no instrumented source files were measured".to_owned(),
        });
    }

    Ok(report)
}

fn compile_test_binaries(
    root: &Path,
    target_dir: &Path,
    build_prof_dir: &Path,
    package: &str,
) -> Result<Vec<PathBuf>, CoverageError> {
    if build_prof_dir.exists() {
        fs::remove_dir_all(build_prof_dir).map_err(|source| CoverageError::Io {
            path: build_prof_dir.to_path_buf(),
            source,
        })?;
    }
    fs::create_dir_all(build_prof_dir).map_err(|source| CoverageError::Io {
        path: build_prof_dir.to_path_buf(),
        source,
    })?;

    let build_prof_pattern = build_prof_dir.join("%p-%m.profraw");
    let out = Command::new("cargo")
        .current_dir(root)
        .args([
            "test",
            "--no-run",
            "--message-format=json",
            "-p",
            package,
            "--lib",
            "--tests",
        ])
        .env("CARGO_TARGET_DIR", target_dir)
        .env("RUSTFLAGS", "-C instrument-coverage")
        .env("LLVM_PROFILE_FILE", &build_prof_pattern)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|source| CoverageError::Spawn {
            program: "cargo".to_owned(),
            source,
        })?;

    let _ = fs::remove_dir_all(build_prof_dir);

    if !out.status.success() {
        return Err(CoverageError::CommandFailed {
            command: format!("cargo test --no-run -p {package}"),
            status: out.status.to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }

    let mut executables = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<CargoMessage>(line) else {
            continue;
        };
        if msg.reason == "compiler-artifact"
            && msg.profile.is_some_and(|p| p.test)
            && let Some(exe) = msg.executable
        {
            executables.push(PathBuf::from(exe));
        }
    }
    Ok(executables)
}

fn collect_profraw(dir: &Path) -> Result<Vec<PathBuf>, CoverageError> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(|source| CoverageError::Io {
        path: dir.to_path_buf(),
        source,
    })? {
        let entry = entry.map_err(|source| CoverageError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("profraw") {
            files.push(path);
        }
    }
    Ok(files)
}

fn append_objects(cmd: &mut Command, executables: &[PathBuf]) {
    for (idx, exe) in executables.iter().enumerate() {
        if idx == 0 {
            cmd.arg(exe);
        } else {
            cmd.arg("-object").arg(exe);
        }
    }
}

fn show_uncovered_files(
    tools: &LlvmTools,
    executables: &[PathBuf],
    profdata: &Path,
    files: &[PathBuf],
) -> HashMap<String, String> {
    let mut out_map: HashMap<String, String> = HashMap::new();
    if files.is_empty() {
        return out_map;
    }
    let mut cmd = Command::new(&tools.cov);
    cmd.arg("export");
    append_objects(&mut cmd, executables);
    cmd.arg(format!("--instr-profile={}", profdata.display()))
        .arg("--skip-expansions");
    for file in files {
        cmd.arg(file);
    }
    let Ok(out) = cmd.output() else {
        return out_map;
    };
    let Ok(parsed) = serde_json::from_slice::<LlvmCovFullExport>(&out.stdout) else {
        return out_map;
    };
    let wanted: HashSet<String> = files.iter().map(|f| canonicalize_normalized(f)).collect();
    let mut groups: HashMap<(String, u64, u64), Vec<LlvmCovFunction>> = HashMap::new();
    for data in parsed.data {
        for func in data.functions {
            let Some(first) = func.regions.first() else {
                continue;
            };
            let Some(raw_file) = func.filenames.get(first[5] as usize) else {
                continue;
            };
            let norm = canonicalize_normalized(Path::new(raw_file));
            if !wanted.contains(&norm) {
                continue;
            }
            groups
                .entry((norm, first[0], first[1]))
                .or_default()
                .push(func);
        }
    }
    let mut per_file: HashMap<String, Vec<(u64, u64, String)>> = HashMap::new();
    for ((file_key, start_line, start_col), list) in groups {
        let mut best: Option<(usize, u64, &LlvmCovFunction)> = None;
        for cand in &list {
            let zero_cnt = cand
                .regions
                .iter()
                .filter(|r| r[4] == 0 && r[7] == 0)
                .count();
            let replace = match best {
                None => true,
                Some((bz, bc, _)) => zero_cnt < bz || (zero_cnt == bz && cand.count > bc),
            };
            if replace {
                best = Some((zero_cnt, cand.count, cand));
            }
        }
        let Some((min_z, cnt, best_fn)) = best else {
            continue;
        };
        if min_z == 0 && cnt > 0 {
            continue;
        }
        let mut locs = String::new();
        for r in best_fn.regions.iter().filter(|r| r[4] == 0 && r[7] == 0) {
            if !locs.is_empty() {
                locs.push_str(", ");
            }
            let _ = write!(locs, "L{}:C{}-L{}:C{}", r[0], r[1], r[2], r[3]);
        }
        let line = format!(
            "L{start_line}:C{start_col} minZ={min_z} cnt={cnt} nInst={} {} -> {locs}",
            list.len(),
            best_fn.name
        );
        per_file
            .entry(file_key)
            .or_default()
            .push((start_line, start_col, line));
    }
    for (file_key, mut rows) in per_file {
        rows.sort_by_key(|(l, c, _)| (*l, *c));
        let mut buf = String::new();
        for (_, _, row) in rows {
            buf.push_str(&row);
            buf.push('\n');
        }
        out_map.insert(file_key, buf);
    }
    out_map
}

fn canonicalize_normalized(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('\\', "/");
    let stripped = text.strip_prefix("//?/").unwrap_or(&text);
    stripped.to_ascii_lowercase()
}

fn is_excluded_source(normalized_path: &str) -> bool {
    let file_name = normalized_path.rsplit('/').next().unwrap_or("");
    file_name.ends_with("_tests.rs")
        || file_name == "tests.rs"
        || file_name == "test_support.rs"
        || normalized_path.contains("/test_support/")
        || normalized_path.ends_with("/crates/ui/src/platform/windows/clipboard_ffi.rs")
        || normalized_path.ends_with("/crates/ui/src/platform/macos/clipboard_ffi.rs")
}

fn print_reports(reports: &[CrateCoverageReport]) {
    for r in reports {
        let status = if r.failures.is_empty() {
            "PASS"
        } else {
            "FAIL"
        };
        println!(
            "[{status}] {:<20} files={:<3} lines={}/{} ({:.2}%) funcs={}/{} ({:.2}%) regions={}/{} ({:.2}%)",
            r.package,
            r.files_checked,
            r.lines_covered,
            r.lines_total,
            pct(r.lines_covered, r.lines_total),
            r.functions_covered,
            r.functions_total,
            pct(r.functions_covered, r.functions_total),
            r.regions_covered,
            r.regions_total,
            pct(r.regions_covered, r.regions_total),
        );
        for f in &r.failures {
            eprintln!(
                "  UNCOVERED {}: lines={}/{} funcs={}/{} regions={}/{}",
                f.file.display(),
                f.lines_covered,
                f.lines_total,
                f.functions_covered,
                f.functions_total,
                f.regions_covered,
                f.regions_total,
            );
            for line in f.detail.lines() {
                eprintln!("    {line}");
            }
        }
    }
}

fn pct(covered: u64, total: u64) -> f64 {
    if total == 0 {
        100.0
    } else {
        (covered as f64 / total as f64) * 100.0
    }
}

#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    profile: Option<CargoProfile>,
    executable: Option<String>,
}

#[derive(Deserialize)]
struct CargoProfile {
    test: bool,
}

#[derive(Deserialize)]
struct LlvmCovExport {
    data: Vec<LlvmCovData>,
}

#[derive(Deserialize)]
struct LlvmCovData {
    files: Vec<LlvmCovFile>,
}

#[derive(Deserialize)]
struct LlvmCovFile {
    filename: String,
    summary: LlvmCovSummary,
}

#[derive(Deserialize)]
struct LlvmCovSummary {
    lines: LlvmCovMetric,
    functions: LlvmCovMetric,
    regions: LlvmCovMetric,
}

#[derive(Deserialize)]
struct LlvmCovMetric {
    count: u64,
    covered: u64,
}

#[derive(Deserialize)]
struct LlvmCovFullExport {
    data: Vec<LlvmCovFullData>,
}

#[derive(Deserialize)]
struct LlvmCovFullData {
    functions: Vec<LlvmCovFunction>,
}

#[derive(Deserialize)]
struct LlvmCovFunction {
    name: String,
    count: u64,
    filenames: Vec<String>,
    regions: Vec<[u64; 8]>,
}
