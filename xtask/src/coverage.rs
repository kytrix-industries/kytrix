use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

use serde::Deserialize;
use thiserror::Error;

use crate::workspace::{self, WorkspaceError, WorkspaceGraph};

pub const MIN_CRATE_LINE_PCT: f64 = 95.0;
pub const MIN_CRATE_REGION_PCT: f64 = 90.0;
pub const MIN_FILE_LINE_PCT: f64 = 90.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CoverageScope {
    All,
    Group(CoverageGroup),
    Crate(String),
    Changed { base: Option<String> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverageGroup {
    Foundation,
    Data,
    Platform,
    Ui,
}

impl CoverageGroup {
    pub fn from_arg(value: &str) -> Option<Self> {
        match value {
            "foundation" => Some(Self::Foundation),
            "data" => Some(Self::Data),
            "platform" => Some(Self::Platform),
            "ui" => Some(Self::Ui),
            _ => None,
        }
    }

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Foundation => "foundation",
            Self::Data => "data",
            Self::Platform => "platform",
            Self::Ui => "ui",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CrateTarget {
    pub id: String,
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
    #[error(
        "crate `{0}` not found under crates/foundation, crates/data, crates/platform, or crates/ui"
    )]
    CrateNotFound(String),
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to parse llvm-cov json: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error(
        "coverage gate failed: {failed_crates} crate(s) below thresholds (crate lines >= 95%, crate regions >= 90%, file lines >= 90%)"
    )]
    ThresholdNotMet { failed_crates: usize },
}

pub fn run(root: &Path, scope: CoverageScope) -> Result<Vec<CrateCoverageReport>, CoverageError> {
    let root = std::path::absolute(root).map_err(|source| CoverageError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    let targets = discover_targets(&root, &scope)?;
    if targets.is_empty() {
        if matches!(scope, CoverageScope::Changed { .. }) {
            println!("[PASS] coverage: 0 affected baseline crate(s)");
            return Ok(Vec::new());
        }
        return Err(CoverageError::NoTargets);
    }

    let tools = locate_llvm_tools()?;
    let target_dir = root.join("target").join("llvm-cov-target");
    let prof_root = target_dir.join("profraw");
    fs::create_dir_all(&prof_root).map_err(|source| CoverageError::Io {
        path: prof_root.clone(),
        source,
    })?;

    let build_prof_dir = prof_root.join("_build");
    let executables_by_pkg =
        compile_all_test_binaries(&root, &target_dir, &build_prof_dir, &targets)?;

    let reports = execute_targets(&prof_root, &tools, &targets, &executables_by_pkg)?;

    let mut failed_crates = 0usize;
    for report in &reports {
        if !crate_meets_thresholds(report) {
            failed_crates += 1;
        }
    }

    print_reports(&reports);

    if failed_crates > 0 {
        return Err(CoverageError::ThresholdNotMet { failed_crates });
    }

    Ok(reports)
}

pub(crate) fn crate_meets_thresholds(report: &CrateCoverageReport) -> bool {
    report.files_checked > 0
        && pct(report.lines_covered, report.lines_total) >= MIN_CRATE_LINE_PCT
        && pct(report.regions_covered, report.regions_total) >= MIN_CRATE_REGION_PCT
        && report.failures.is_empty()
}

pub(crate) fn discover_targets(
    root: &Path,
    scope: &CoverageScope,
) -> Result<Vec<CrateTarget>, CoverageError> {
    let graph = WorkspaceGraph::load(root)?;
    let mut all = Vec::new();
    for pkg in graph.packages.values() {
        if is_baseline_crate_dir(&pkg.manifest_dir) {
            all.push((
                pkg.manifest_dir.as_str(),
                CrateTarget {
                    id: pkg.id.clone(),
                    package: pkg.name.clone(),
                    dir: pkg.abs_dir.clone(),
                },
            ));
        }
    }
    all.sort_by(|a, b| a.1.package.cmp(&b.1.package));

    match scope {
        CoverageScope::All => Ok(all.into_iter().map(|(_, target)| target).collect()),
        CoverageScope::Group(group) => {
            let group_dir = format!("crates/{}", group.dir_name());
            let group_prefix = format!("{group_dir}/");
            Ok(all
                .into_iter()
                .filter(|(manifest_dir, _)| {
                    *manifest_dir == group_dir || manifest_dir.starts_with(&group_prefix)
                })
                .map(|(_, target)| target)
                .collect())
        }
        CoverageScope::Crate(name) => {
            let found: Vec<CrateTarget> = all
                .into_iter()
                .map(|(_, target)| target)
                .filter(|item| item.package == *name)
                .collect();
            if found.is_empty() {
                return Err(CoverageError::CrateNotFound(name.clone()));
            }
            Ok(found)
        }
        CoverageScope::Changed { base } => {
            let changed = workspace::changed_files(root, base.as_deref())?;
            let affected: HashSet<String> = workspace::affected_packages(&graph, &changed)
                .into_iter()
                .collect();
            Ok(all
                .into_iter()
                .map(|(_, target)| target)
                .filter(|item| affected.contains(&item.package))
                .collect())
        }
    }
}

pub(crate) fn is_baseline_crate_dir(manifest_dir: &str) -> bool {
    manifest_dir == "crates/ui"
        || manifest_dir == "crates/platform/desktop_window"
        || manifest_dir == "crates/platform/desktop_render"
        || manifest_dir.starts_with("crates/foundation/")
        || manifest_dir.starts_with("crates/data/")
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

fn compile_all_test_binaries(
    root: &Path,
    target_dir: &Path,
    build_prof_dir: &Path,
    targets: &[CrateTarget],
) -> Result<HashMap<String, Vec<PathBuf>>, CoverageError> {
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

    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .args(["test", "--no-run", "--message-format=json"]);
    for target in targets {
        cmd.arg("-p").arg(&target.package);
    }
    cmd.args(["--lib", "--tests"]);

    let build_prof_pattern = build_prof_dir.join("%p-%m.profraw");
    cmd.env("CARGO_TARGET_DIR", target_dir)
        .env("RUSTFLAGS", "-C instrument-coverage")
        .env("LLVM_PROFILE_FILE", &build_prof_pattern)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = cmd.output().map_err(|source| CoverageError::Spawn {
        program: "cargo".to_owned(),
        source,
    })?;

    let _ = fs::remove_dir_all(build_prof_dir);

    if !out.status.success() {
        let pkg_list: Vec<&str> = targets.iter().map(|t| t.package.as_str()).collect();
        return Err(CoverageError::CommandFailed {
            command: format!(
                "cargo test --no-run --lib --tests -p {}",
                pkg_list.join(" -p ")
            ),
            status: out.status.to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }

    let id_to_pkg: HashMap<&str, &str> = targets
        .iter()
        .map(|t| (t.id.as_str(), t.package.as_str()))
        .collect();
    let mut executables_by_pkg: HashMap<String, Vec<PathBuf>> = HashMap::new();

    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<CargoMessage>(line) else {
            continue;
        };
        if msg.reason == "compiler-artifact"
            && msg.profile.is_some_and(|p| p.test)
            && let Some(pkg_id) = msg.package_id.as_deref()
            && let Some(&pkg_name) = id_to_pkg.get(pkg_id)
            && let Some(exe) = msg.executable
        {
            executables_by_pkg
                .entry(pkg_name.to_owned())
                .or_default()
                .push(PathBuf::from(exe));
        }
    }

    Ok(executables_by_pkg)
}

fn execute_targets(
    prof_root: &Path,
    tools: &LlvmTools,
    targets: &[CrateTarget],
    executables_by_pkg: &HashMap<String, Vec<PathBuf>>,
) -> Result<Vec<CrateCoverageReport>, CoverageError> {
    if cfg!(target_os = "macos") {
        let mut reports = Vec::with_capacity(targets.len());
        for target in targets {
            let exes = executables_by_pkg
                .get(&target.package)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            reports.push(measure_crate(prof_root, tools, target, exes)?);
        }
        return Ok(reports);
    }

    let mut parallel_indices = Vec::new();
    let mut serial_indices = Vec::new();
    for (idx, target) in targets.iter().enumerate() {
        if matches!(
            target.package.as_str(),
            "ui" | "platform_desktop_window" | "platform_desktop_render"
        ) {
            serial_indices.push(idx);
        } else {
            parallel_indices.push(idx);
        }
    }

    let results: Vec<Mutex<Option<Result<CrateCoverageReport, CoverageError>>>> =
        (0..targets.len()).map(|_| Mutex::new(None)).collect();
    let next_pos = Mutex::new(0usize);
    let worker_count = std::thread::available_parallelism()
        .map_or(4, |n| n.get().clamp(1, 8))
        .min(parallel_indices.len().max(1));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let target_idx = {
                        let mut guard = next_pos.lock().unwrap_or_else(|e| e.into_inner());
                        if *guard >= parallel_indices.len() {
                            return;
                        }
                        let idx = parallel_indices[*guard];
                        *guard += 1;
                        idx
                    };
                    let target = &targets[target_idx];
                    let exes = executables_by_pkg
                        .get(&target.package)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let res = measure_crate(prof_root, tools, target, exes);
                    let mut slot = results[target_idx]
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    *slot = Some(res);
                }
            });
        }
    });

    for idx in serial_indices {
        let target = &targets[idx];
        let exes = executables_by_pkg
            .get(&target.package)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let res = measure_crate(prof_root, tools, target, exes);
        let mut slot = results[idx].lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(res);
    }

    let mut reports = Vec::with_capacity(targets.len());
    for slot_mutex in results {
        let mut slot = slot_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(res) = slot.take() {
            reports.push(res?);
        }
    }
    Ok(reports)
}

fn measure_crate(
    prof_root: &Path,
    tools: &LlvmTools,
    target: &CrateTarget,
    executables: &[PathBuf],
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

    if executables.is_empty() {
        return Ok(empty_source_report(&target.package, &target.dir));
    }

    let prof_pattern = crate_prof_dir.join("%p-%m.profraw");
    for exe in executables {
        let mut test_cmd = Command::new(exe);
        test_cmd
            .current_dir(&target.dir)
            .env("CARGO_MANIFEST_DIR", &target.dir)
            .env("LLVM_PROFILE_FILE", &prof_pattern);
        if cfg!(target_os = "macos") {
            test_cmd.arg("--test-threads=1");
        }
        let run_out = test_cmd.output().map_err(|source| CoverageError::Spawn {
            program: exe.display().to_string(),
            source,
        })?;

        if !run_out.status.success() {
            let mut combined = String::from_utf8_lossy(&run_out.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&run_out.stderr));
            return Err(CoverageError::CommandFailed {
                command: format!("{} (package {})", exe.display(), target.package),
                status: run_out.status.to_string(),
                stderr: combined,
            });
        }
    }

    let profraw_files = collect_profraw(&crate_prof_dir)?;
    if profraw_files.is_empty() {
        return Ok(empty_source_report(&target.package, &target.dir));
    }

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
    append_objects(&mut export_cmd, executables);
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

    let mut measured_files = Vec::new();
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

        measured_files.push((PathBuf::from(entry.filename), s));
    }

    if report.files_checked == 0 {
        return Ok(empty_source_report(&target.package, &target.dir));
    }

    let crate_totals_ok = pct(report.lines_covered, report.lines_total) >= MIN_CRATE_LINE_PCT
        && pct(report.regions_covered, report.regions_total) >= MIN_CRATE_REGION_PCT;

    for (file, s) in measured_files {
        let file_lines_pct = pct(s.lines.covered, s.lines.count);
        let below_file_gate = file_lines_pct < MIN_FILE_LINE_PCT;
        let has_uncovered_when_crate_failed = !crate_totals_ok
            && (s.lines.covered < s.lines.count || s.regions.covered < s.regions.count);

        if below_file_gate || has_uncovered_when_crate_failed {
            report.failures.push(FileCoverageFailure {
                file,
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
        let details = show_uncovered_files(tools, executables, &merged_profdata, &files);
        for f in &mut report.failures {
            let key = canonicalize_normalized(&f.file);
            if let Some(d) = details.get(&key) {
                f.detail = d.clone();
            }
        }
    }

    Ok(report)
}

fn empty_source_report(package: &str, dir: &Path) -> CrateCoverageReport {
    CrateCoverageReport {
        package: package.to_owned(),
        files_checked: 0,
        lines_covered: 0,
        lines_total: 0,
        functions_covered: 0,
        functions_total: 0,
        regions_covered: 0,
        regions_total: 0,
        failures: vec![FileCoverageFailure {
            file: dir.join("src"),
            lines_covered: 0,
            lines_total: 1,
            functions_covered: 0,
            functions_total: 1,
            regions_covered: 0,
            regions_total: 1,
            detail: "no instrumented source files were measured".to_owned(),
        }],
    }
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

pub(crate) fn is_excluded_source(normalized_path: &str) -> bool {
    let file_name = normalized_path.rsplit('/').next().unwrap_or("");
    file_name.ends_with("_tests.rs") || file_name == "tests.rs" || file_name.ends_with("_ffi.rs")
}

fn print_reports(reports: &[CrateCoverageReport]) {
    for r in reports {
        let passed = crate_meets_thresholds(r);
        let status = if passed { "PASS" } else { "FAIL" };
        let line_pct = pct(r.lines_covered, r.lines_total);
        let func_pct = pct(r.functions_covered, r.functions_total);
        let region_pct = pct(r.regions_covered, r.regions_total);
        println!(
            "[{status}] {:<20} files={:<3} lines={}/{} ({line_pct:.2}%) funcs={}/{} ({func_pct:.2}%) regions={}/{} ({region_pct:.2}%)",
            r.package,
            r.files_checked,
            r.lines_covered,
            r.lines_total,
            r.functions_covered,
            r.functions_total,
            r.regions_covered,
            r.regions_total,
        );
        if !passed {
            if r.files_checked == 0 {
                eprintln!("  CRATE THRESHOLD FAILED: 0 instrumented source files measured");
            } else if line_pct < MIN_CRATE_LINE_PCT || region_pct < MIN_CRATE_REGION_PCT {
                eprintln!(
                    "  CRATE THRESHOLD FAILED: lines={line_pct:.2}% (min {MIN_CRATE_LINE_PCT:.2}%), regions={region_pct:.2}% (min {MIN_CRATE_REGION_PCT:.2}%)",
                );
            }
        }
        for f in &r.failures {
            eprintln!(
                "  UNCOVERED {}: lines={}/{} ({:.2}%) funcs={}/{} regions={}/{} ({:.2}%)",
                f.file.display(),
                f.lines_covered,
                f.lines_total,
                pct(f.lines_covered, f.lines_total),
                f.functions_covered,
                f.functions_total,
                f.regions_covered,
                f.regions_total,
                pct(f.regions_covered, f.regions_total),
            );
            for line in f.detail.lines() {
                eprintln!("    {line}");
            }
        }
    }
}

pub(crate) fn pct(covered: u64, total: u64) -> f64 {
    if total == 0 {
        100.0
    } else {
        (covered as f64 / total as f64) * 100.0
    }
}

#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    package_id: Option<String>,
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
