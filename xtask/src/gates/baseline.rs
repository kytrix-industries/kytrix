use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::GateError;

pub(super) const BASELINE_FILE: &str = "perf-baseline.json";
pub(super) const SCHEMA_VERSION: u32 = 3;
pub(super) const PERF_PROBE_FEATURES: [&str; 1] = ["perf-probe"];
pub(super) const STARTUP_SUBJECT: &str = "ui_core_example_proxy";
pub(super) const STARTUP_REASON: &str = "measured through crates/ui_core/examples/startup_probe because kytrix links llama_sys, which the perf gate does not build";
pub(super) const BENCH_NOTE_PREFIX: &str = "bench: ";
pub(super) const STARTUP_NOTE_PREFIX: &str = "startup: ";

pub(super) const CRITERION_NAMES: [&str; 21] = [
    "idle_frame",
    "a11y_only_update_10k",
    "signal_write_64",
    "frame_incremental_512",
    "frame_incremental_1k",
    "frame_incremental_10k",
    "frame_full_512",
    "frame_full_10k",
    "scroll_1px_10k",
    "layout_512",
    "text_pass_320_parley",
    "text_pass_320_digit",
    "text_update_320",
    "text_shape_32",
    "text_layout_32",
    "digit_fast_path_320",
    "digit_fast_path_off_320",
    "tree_build_512",
    "tree_build_1k",
    "tree_build_10k",
    "color_resolve_256",
];

pub(super) fn probe_features() -> Vec<String> {
    PERF_PROBE_FEATURES
        .iter()
        .map(|feature| (*feature).to_owned())
        .collect()
}

pub(super) fn baseline_path(root: &Path) -> PathBuf {
    root.join(".review").join(BASELINE_FILE)
}

pub(super) fn replace_notes(existing: &[String], prefix: &str, notes: Vec<String>) -> Vec<String> {
    let mut merged = existing
        .iter()
        .filter(|note| !note.starts_with(prefix))
        .cloned()
        .collect::<Vec<_>>();
    merged.extend(notes);
    merged
}

#[derive(Clone, Debug)]
pub(super) struct RecordedCommit {
    pub commit: String,
    pub changed_paths: usize,
}

pub(super) fn recorded_commit(root: &Path) -> Result<RecordedCommit, GateError> {
    let commit = current_commit(root)?;
    let changed_paths = worktree_change_count(root)?;
    let commit = if changed_paths == 0 {
        commit
    } else {
        format!("{commit}+dirty")
    };
    Ok(RecordedCommit {
        commit,
        changed_paths,
    })
}

fn worktree_change_count(root: &Path) -> Result<usize, GateError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain"])
        .output()
        .map_err(GateError::Git)?;
    if !output.status.success() {
        return Err(GateError::GitStatus {
            root: root.to_path_buf(),
            exit: exit_code(output.status.code()),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count())
}

fn exit_code(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("exit {code}"),
        None => "no exit status".to_owned(),
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct PerfBaseline {
    pub meta: BaselineMeta,
    pub criterion: CriterionSection,
    pub criterion_probe: CriterionSection,
    pub scenes: BenchmarkSection,
    pub memory: MemorySection,
    pub gpu: GpuSection,
    pub startup: StartupSection,
}

impl PerfBaseline {
    pub(super) fn load(path: &Path) -> Result<Self, GateError> {
        let text = fs::read_to_string(path).map_err(|source| GateError::BaselineRead {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(path, &text)
    }

    pub(super) fn load_or_skeleton(path: &Path) -> Result<Self, GateError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(path, &text),
            Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(Self::skeleton()),
            Err(source) => Err(GateError::BaselineRead {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    fn parse(path: &Path, text: &str) -> Result<Self, GateError> {
        let baseline: Self =
            serde_json::from_str(text).map_err(|source| GateError::BaselineParse {
                path: path.to_path_buf(),
                source,
            })?;
        baseline.validate(path)?;
        Ok(baseline)
    }

    fn validate(&self, path: &Path) -> Result<(), GateError> {
        if self.meta.schema_version != SCHEMA_VERSION {
            return Err(GateError::BaselineSchema {
                path: path.to_path_buf(),
                found: self.meta.schema_version,
                expected: SCHEMA_VERSION,
            });
        }
        for (section, criterion, expected) in [
            ("criterion", &self.criterion, BaselineBuild::NoFeature),
            (
                "criterion_probe",
                &self.criterion_probe,
                BaselineBuild::PerfProbe,
            ),
        ] {
            validate_build(
                path,
                section,
                criterion.build,
                &criterion.features,
                expected,
            )?;
            let found = criterion
                .benchmarks
                .iter()
                .map(|record| record.name.clone())
                .collect::<Vec<_>>();
            let expected_names = CRITERION_NAMES
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>();
            if found != expected_names {
                return Err(GateError::BaselineCriterionSet {
                    path: path.to_path_buf(),
                    section,
                    found,
                    expected: expected_names,
                });
            }
        }
        for (section, build, features, expected) in [
            (
                "scenes",
                self.scenes.build,
                self.scenes.features.as_slice(),
                BaselineBuild::PerfProbe,
            ),
            (
                "memory",
                self.memory.build,
                self.memory.features.as_slice(),
                BaselineBuild::PerfProbe,
            ),
            (
                "gpu",
                self.gpu.build,
                self.gpu.features.as_slice(),
                BaselineBuild::Warp,
            ),
            (
                "startup",
                self.startup.build,
                self.startup.features.as_slice(),
                BaselineBuild::PerfProbe,
            ),
        ] {
            validate_build(path, section, build, features, expected)?;
        }
        Ok(())
    }

    pub(super) fn skeleton() -> Self {
        Self {
            meta: BaselineMeta {
                schema_version: SCHEMA_VERSION,
                commit: None,
                device: None,
                timestamp: None,
                notes: Vec::new(),
            },
            criterion: CriterionSection {
                build: BaselineBuild::NoFeature,
                features: Vec::new(),
                benchmarks: CRITERION_NAMES
                    .iter()
                    .map(|name| BenchmarkRecord::empty(name))
                    .collect(),
            },
            criterion_probe: CriterionSection {
                build: BaselineBuild::PerfProbe,
                features: probe_features(),
                benchmarks: CRITERION_NAMES
                    .iter()
                    .map(|name| BenchmarkRecord::empty(name))
                    .collect(),
            },
            scenes: BenchmarkSection {
                build: BaselineBuild::PerfProbe,
                features: probe_features(),
                benchmarks: Vec::new(),
            },
            memory: MemorySection {
                build: BaselineBuild::PerfProbe,
                features: probe_features(),
                text_slot_bytes: None,
                benchmarks: Vec::new(),
            },
            gpu: GpuSection {
                build: BaselineBuild::Warp,
                features: probe_features(),
                adapter: None,
                adapter_name: None,
                measured_frames: None,
                fill_sweep: Vec::new(),
            },
            startup: StartupSection {
                build: BaselineBuild::PerfProbe,
                features: probe_features(),
                subject: Some(STARTUP_SUBJECT.to_owned()),
                reason: Some(STARTUP_REASON.to_owned()),
                samples_ok: None,
                samples_failed: None,
                present_basis: None,
                first_frame_missing_glyphs: None,
                first_frame_total_glyphs: None,
                first_frame_rasterized: None,
                presented_ns: None,
                ttid_p95_ns: None,
                ttfd_p95_ns: None,
                cold: None,
                warm: None,
            },
        }
    }

    pub(super) fn save(&self, path: &Path) -> Result<(), GateError> {
        let mut text =
            serde_json::to_string_pretty(self).map_err(|source| GateError::BaselineSerialize {
                path: path.to_path_buf(),
                source,
            })?;
        text.push('\n');
        let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
        fs::write(&temporary, text).map_err(|source| GateError::BaselineWrite {
            path: temporary.clone(),
            source,
        })?;
        if let Err(source) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(&temporary);
            return Err(GateError::BaselineWrite {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(())
    }
}

fn validate_build(
    path: &Path,
    section: &'static str,
    build: BaselineBuild,
    features: &[String],
    expected: BaselineBuild,
) -> Result<(), GateError> {
    if build != expected {
        return Err(GateError::BaselineBuildLabel {
            path: path.to_path_buf(),
            section,
            found: build.label(),
            expected: expected.label(),
        });
    }
    let expected_features = match expected {
        BaselineBuild::NoFeature => Vec::new(),
        BaselineBuild::PerfProbe | BaselineBuild::Warp => probe_features(),
    };
    if features != expected_features.as_slice() {
        return Err(GateError::BaselineFeatures {
            path: path.to_path_buf(),
            section,
            found: features.to_vec(),
            expected: expected_features,
        });
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct BaselineMeta {
    pub schema_version: u32,
    pub commit: Option<String>,
    pub device: Option<String>,
    pub timestamp: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) enum BaselineBuild {
    #[serde(rename = "no-feature")]
    NoFeature,
    #[serde(rename = "perf-probe")]
    PerfProbe,
    #[serde(rename = "warp")]
    Warp,
}

impl BaselineBuild {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NoFeature => "no-feature",
            Self::PerfProbe => "perf-probe",
            Self::Warp => "warp",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct CriterionSection {
    pub build: BaselineBuild,
    pub features: Vec<String>,
    pub benchmarks: Vec<BenchmarkRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct BenchmarkSection {
    pub build: BaselineBuild,
    pub features: Vec<String>,
    pub benchmarks: Vec<BenchmarkRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct BenchmarkRecord {
    pub name: String,
    pub p50_ns: Option<f64>,
    pub p95_ns: Option<f64>,
    pub p99_ns: Option<f64>,
    pub samples: Option<u32>,
    pub frame_class: Option<String>,
    pub uploaded_bytes: Option<u64>,
    pub allocations: Option<u64>,
}

impl BenchmarkRecord {
    pub(super) fn empty(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            p50_ns: None,
            p95_ns: None,
            p99_ns: None,
            samples: None,
            frame_class: None,
            uploaded_bytes: None,
            allocations: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct MemorySection {
    pub build: BaselineBuild,
    pub features: Vec<String>,
    pub text_slot_bytes: Option<u64>,
    pub benchmarks: Vec<MemoryRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct MemoryRecord {
    pub name: String,
    pub nodes: Option<u64>,
    pub live_bytes: Option<u64>,
    pub peak_bytes: Option<u64>,
    pub build_alloc_calls: Option<u64>,
    pub bytes_per_node: Option<f64>,
    pub model_ratio: Option<f64>,
    pub allocation_factor: Option<f64>,
    pub retained_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct GpuSection {
    pub build: BaselineBuild,
    pub features: Vec<String>,
    pub adapter: Option<String>,
    pub adapter_name: Option<String>,
    pub measured_frames: Option<u32>,
    pub fill_sweep: Vec<GpuRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct GpuRecord {
    pub name: String,
    pub overdraw: Option<u32>,
    pub instances: Option<u32>,
    pub draw_calls: Option<u32>,
    pub coverage_px: Option<u64>,
    pub gpu_ns_p50: Option<u64>,
    pub gpu_ns_p95: Option<u64>,
    pub bytes_px: Option<f64>,
    pub uploaded_bytes: Option<u64>,
    pub samples: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct StartupSection {
    pub build: BaselineBuild,
    pub features: Vec<String>,
    pub subject: Option<String>,
    pub reason: Option<String>,
    pub samples_ok: Option<u32>,
    pub samples_failed: Option<u32>,
    pub present_basis: Option<String>,
    pub first_frame_missing_glyphs: Option<u64>,
    pub first_frame_total_glyphs: Option<u64>,
    pub first_frame_rasterized: Option<u64>,
    pub presented_ns: Option<u64>,
    pub ttid_p95_ns: Option<u64>,
    pub ttfd_p95_ns: Option<u64>,
    pub cold: Option<StartupTier>,
    pub warm: Option<StartupTier>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct StartupTier {
    pub samples: u32,
    pub submit_p50_ns: u64,
    pub submit_p95_ns: u64,
    pub presented_p50_ns: Option<u64>,
    pub presented_p95_ns: Option<u64>,
    pub fully_drawn_p50_ns: Option<u64>,
    pub fully_drawn_p95_ns: Option<u64>,
    pub present_samples: u32,
    pub submit_samples: u32,
}

fn current_commit(root: &Path) -> Result<String, GateError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(GateError::Git)?;
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || commit.is_empty() {
        return Err(GateError::GitRevision {
            root: root.to_path_buf(),
            exit: exit_code(output.status.code()),
        });
    }
    Ok(commit)
}

pub(super) fn device_description() -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let cores = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or_default();
    let mut description = format!("{os} {arch}, {cores} logical cores");
    if let Ok(processor) = std::env::var("PROCESSOR_IDENTIFIER") {
        let processor = processor.trim();
        if !processor.is_empty() {
            description.push_str(", ");
            description.push_str(processor);
        }
    }
    description
}

pub(super) fn utc_timestamp_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    utc_timestamp(seconds)
}

pub(super) fn utc_timestamp(unix_seconds: u64) -> String {
    let days = unix_seconds / 86_400;
    let seconds_of_day = unix_seconds % 86_400;
    let (year, month, day) = civil_date(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_date(days_since_epoch: u64) -> (i64, u32, u32) {
    let shifted = days_since_epoch as i64 + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn committed_baseline_path() -> PathBuf {
        baseline_path(&Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
    }

    fn benchmark_record() -> BenchmarkRecord {
        BenchmarkRecord {
            name: "scene_e1_point_color_10k".to_owned(),
            p50_ns: Some(3500.0),
            p95_ns: Some(4000.0),
            p99_ns: Some(4200.0),
            samples: Some(40),
            frame_class: Some("Full".to_owned()),
            uploaded_bytes: Some(1024),
            allocations: Some(10),
        }
    }

    fn memory_record() -> MemoryRecord {
        MemoryRecord {
            name: "containers_10k".to_owned(),
            nodes: Some(10_001),
            live_bytes: Some(1_000_000),
            peak_bytes: Some(1_200_000),
            build_alloc_calls: Some(10_000),
            bytes_per_node: Some(100.0),
            model_ratio: Some(1.3),
            allocation_factor: None,
            retained_bytes: Some(0),
        }
    }

    fn gpu_record() -> GpuRecord {
        GpuRecord {
            name: "quad_overdraw_1".to_owned(),
            overdraw: Some(1),
            instances: Some(1),
            draw_calls: Some(1),
            coverage_px: Some(8_294_400),
            gpu_ns_p50: Some(500_000),
            gpu_ns_p95: Some(600_000),
            bytes_px: Some(128.0),
            uploaded_bytes: Some(0),
            samples: Some(30),
        }
    }

    fn startup_tier() -> StartupTier {
        StartupTier {
            samples: 30,
            submit_p50_ns: 6_000_000,
            submit_p95_ns: 7_000_000,
            presented_p50_ns: Some(6_100_000),
            presented_p95_ns: Some(7_100_000),
            fully_drawn_p50_ns: Some(7_500_000),
            fully_drawn_p95_ns: Some(8_500_000),
            present_samples: 20,
            submit_samples: 10,
        }
    }

    fn skeleton_with_measurements() -> PerfBaseline {
        let mut baseline = PerfBaseline::skeleton();
        baseline.criterion.benchmarks[0].p50_ns = Some(500.0);
        baseline.criterion.benchmarks[0].p95_ns = Some(520.0);
        baseline.criterion_probe.benchmarks[0].p50_ns = Some(505.0);
        baseline.criterion_probe.benchmarks[0].p95_ns = Some(525.0);
        baseline.scenes.benchmarks.push(benchmark_record());
        baseline.memory.text_slot_bytes = Some(72);
        baseline.memory.benchmarks.push(memory_record());
        baseline.gpu.adapter = Some("warp".to_owned());
        baseline.gpu.adapter_name = Some("Microsoft Basic Render Driver".to_owned());
        baseline.gpu.measured_frames = Some(30);
        baseline.gpu.fill_sweep.push(gpu_record());
        baseline.startup.samples_ok = Some(31);
        baseline.startup.samples_failed = Some(0);
        baseline.startup.present_basis = Some("mixed".to_owned());
        baseline.startup.first_frame_missing_glyphs = Some(0);
        baseline.startup.first_frame_total_glyphs = Some(2_000);
        baseline.startup.first_frame_rasterized = Some(1_900);
        baseline.startup.presented_ns = Some(9_000_000);
        baseline.startup.cold = Some(StartupTier {
            samples: 1,
            submit_p50_ns: 8_000_000,
            submit_p95_ns: 8_000_000,
            presented_p50_ns: Some(9_000_000),
            presented_p95_ns: Some(9_000_000),
            fully_drawn_p50_ns: Some(10_000_000),
            fully_drawn_p95_ns: Some(10_000_000),
            present_samples: 1,
            submit_samples: 0,
        });
        baseline.startup.warm = Some(startup_tier());
        baseline
    }

    #[test]
    fn the_baseline_path_is_the_worktree_review_file() {
        let main = Path::new("E:/kytrix");
        let worktree = main.join(".agents/worktrees/p0-2");
        assert_eq!(
            baseline_path(&worktree),
            worktree.join(".review").join(BASELINE_FILE)
        );
        assert_eq!(
            baseline_path(main),
            main.join(".review").join(BASELINE_FILE)
        );
        assert_eq!(baseline_path(&worktree), baseline_path(&worktree));
    }

    #[test]
    fn the_committed_baseline_path_is_the_one_the_gate_records() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert_eq!(committed_baseline_path(), baseline_path(&root));
        assert_eq!(
            baseline_path(&root),
            root.join(".review").join(BASELINE_FILE)
        );
        assert_eq!(
            committed_baseline_path(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../.review/perf-baseline.json")
                .components()
                .collect::<PathBuf>()
        );
    }

    #[test]
    fn the_committed_baseline_keeps_both_build_segments_and_the_startup_subject() {
        let path = committed_baseline_path();
        let parsed = PerfBaseline::load(&path).expect("load the committed baseline");
        assert_eq!(parsed.meta.schema_version, SCHEMA_VERSION);
        assert_eq!(parsed.criterion.build, BaselineBuild::NoFeature);
        assert!(parsed.criterion.features.is_empty());
        assert_eq!(parsed.criterion_probe.build, BaselineBuild::PerfProbe);
        assert_eq!(parsed.criterion_probe.features, PERF_PROBE_FEATURES);
        assert_eq!(parsed.scenes.build, BaselineBuild::PerfProbe);
        assert_eq!(parsed.memory.build, BaselineBuild::PerfProbe);
        assert_eq!(parsed.gpu.build, BaselineBuild::Warp);
        assert_eq!(parsed.startup.build, BaselineBuild::PerfProbe);
        for section in [&parsed.criterion, &parsed.criterion_probe] {
            assert_eq!(
                section
                    .benchmarks
                    .iter()
                    .map(|record| record.name.as_str())
                    .collect::<Vec<_>>(),
                CRITERION_NAMES
            );
        }
        assert_eq!(parsed.startup.subject.as_deref(), Some(STARTUP_SUBJECT));
        assert_eq!(parsed.startup.reason.as_deref(), Some(STARTUP_REASON));
        let rewritten = serde_json::to_string_pretty(&parsed).expect("serialize the baseline");
        let reparsed: PerfBaseline =
            serde_json::from_str(&rewritten).expect("reparse the baseline");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn the_committed_baseline_holds_measured_values_once_it_is_recorded() {
        let parsed = PerfBaseline::load(&committed_baseline_path()).expect("load the baseline");
        let recorded = parsed
            .criterion
            .benchmarks
            .iter()
            .chain(parsed.criterion_probe.benchmarks.iter())
            .any(|record| record.p50_ns.is_some());
        if !recorded {
            assert!(
                parsed
                    .criterion
                    .benchmarks
                    .iter()
                    .chain(parsed.criterion_probe.benchmarks.iter())
                    .all(|record| record.p50_ns.is_none() && record.p95_ns.is_none()),
                "an unrecorded baseline must not mix measured and null criterion rows"
            );
            assert!(parsed.scenes.benchmarks.is_empty());
            assert!(parsed.memory.benchmarks.is_empty());
            assert!(parsed.gpu.fill_sweep.is_empty());
            return;
        }
        assert!(
            parsed
                .criterion
                .benchmarks
                .iter()
                .chain(parsed.criterion_probe.benchmarks.iter())
                .all(|record| record.p50_ns.is_some() && record.p95_ns.is_some()),
            "a recorded baseline must carry measured criterion values"
        );
        assert!(!parsed.scenes.benchmarks.is_empty());
        assert!(!parsed.memory.benchmarks.is_empty());
        assert!(!parsed.gpu.fill_sweep.is_empty());
        assert!(parsed.startup.cold.is_some());
        assert!(parsed.startup.warm.is_some());
    }

    #[test]
    fn a_saved_skeleton_is_parseable_and_reversible() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let skeleton = PerfBaseline::skeleton();
        skeleton.save(&path).expect("save the skeleton");
        let loaded = PerfBaseline::load(&path).expect("load the skeleton");
        assert_eq!(loaded, skeleton);
    }

    #[test]
    fn saving_replaces_the_file_and_leaves_no_temporary_behind() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let mut baseline = PerfBaseline::skeleton();
        baseline.save(&path).expect("save the skeleton");
        baseline.meta.notes.push("first".to_owned());
        baseline.save(&path).expect("overwrite the baseline");
        let loaded = PerfBaseline::load(&path).expect("load the overwritten baseline");
        assert_eq!(loaded.meta.notes, ["first"]);
        let entries = fs::read_dir(directory.path())
            .expect("list the baseline directory")
            .collect::<Result<Vec<_>, _>>()
            .expect("read the baseline directory");
        assert_eq!(entries.len(), 1, "{entries:?}");
    }

    #[test]
    fn measurements_round_trip_through_save_and_load() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let baseline = skeleton_with_measurements();
        baseline.save(&path).expect("save the baseline");
        let loaded = PerfBaseline::load(&path).expect("load the baseline");
        assert_eq!(loaded, baseline);
        assert_eq!(loaded.scenes.benchmarks[0].p99_ns, Some(4200.0));
        assert_eq!(loaded.scenes.benchmarks[0].samples, Some(40));
        assert_eq!(
            loaded.scenes.benchmarks[0].frame_class.as_deref(),
            Some("Full")
        );
        assert_eq!(loaded.scenes.benchmarks[0].allocations, Some(10));
        assert_eq!(loaded.memory.text_slot_bytes, Some(72));
        assert_eq!(loaded.memory.benchmarks[0].model_ratio, Some(1.3));
        assert_eq!(loaded.memory.benchmarks[0].allocation_factor, None);
        assert_eq!(loaded.memory.benchmarks[0].nodes, Some(10_001));
        assert_eq!(loaded.gpu.adapter.as_deref(), Some("warp"));
        assert_eq!(
            loaded.gpu.adapter_name.as_deref(),
            Some("Microsoft Basic Render Driver")
        );
        assert_eq!(loaded.gpu.measured_frames, Some(30));
        assert_eq!(loaded.gpu.fill_sweep[0].gpu_ns_p95, Some(600_000));
        assert_eq!(loaded.gpu.fill_sweep[0].instances, Some(1));
        assert_eq!(loaded.gpu.fill_sweep[0].samples, Some(30));
        assert_eq!(loaded.startup.samples_ok, Some(31));
        assert_eq!(loaded.startup.samples_failed, Some(0));
        assert_eq!(loaded.startup.first_frame_rasterized, Some(1_900));
        assert_eq!(loaded.startup.presented_ns, Some(9_000_000));
        assert_eq!(loaded.startup.present_basis.as_deref(), Some("mixed"));
        let warm = loaded.startup.warm.expect("the recorded warm tier");
        assert_eq!(warm.samples, 30);
        assert_eq!(warm.present_samples, 20);
        assert_eq!(warm.submit_samples, 10);
        assert_eq!(warm.presented_p95_ns, Some(7_100_000));
    }

    #[test]
    fn an_empty_skeleton_has_no_recorded_measurement() {
        let baseline = PerfBaseline::skeleton();
        assert_eq!(baseline.criterion.benchmarks.len(), CRITERION_NAMES.len());
        assert_eq!(
            baseline.criterion_probe.benchmarks.len(),
            CRITERION_NAMES.len()
        );
        assert!(
            baseline
                .criterion
                .benchmarks
                .iter()
                .chain(baseline.criterion_probe.benchmarks.iter())
                .all(|record| record.p50_ns.is_none() && record.p95_ns.is_none())
        );
        assert!(baseline.scenes.benchmarks.is_empty());
        assert!(baseline.memory.benchmarks.is_empty());
        assert!(baseline.gpu.fill_sweep.is_empty());
        assert!(baseline.gpu.adapter.is_none());
        assert!(baseline.startup.present_basis.is_none());
        assert!(baseline.startup.cold.is_none());
    }

    #[test]
    fn the_gpu_section_is_the_warp_build() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let mut baseline = PerfBaseline::skeleton();
        assert_eq!(baseline.gpu.build, BaselineBuild::Warp);
        assert_eq!(baseline.gpu.features, PERF_PROBE_FEATURES);
        baseline.save(&path).expect("save the baseline");
        assert_eq!(
            PerfBaseline::load(&path).expect("load the warp baseline"),
            baseline
        );
        baseline.gpu.build = BaselineBuild::PerfProbe;
        baseline.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineBuildLabel { section, found, expected, .. })
                if section == "gpu" && found == "perf-probe" && expected == "warp"
        ));
    }

    #[test]
    fn a_swapped_or_missing_build_label_is_rejected() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let mut swapped = PerfBaseline::skeleton();
        swapped.criterion.build = BaselineBuild::PerfProbe;
        swapped.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineBuildLabel { section, found, expected, .. })
                if section == "criterion" && found == "perf-probe" && expected == "no-feature"
        ));

        let mut probe_swapped = PerfBaseline::skeleton();
        probe_swapped.criterion_probe.build = BaselineBuild::NoFeature;
        probe_swapped.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineBuildLabel { section, found, expected, .. })
                if section == "criterion_probe" && found == "no-feature" && expected == "perf-probe"
        ));
    }

    #[test]
    fn a_section_whose_features_disagree_with_its_build_is_rejected() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let mut baseline = PerfBaseline::skeleton();
        baseline.criterion.features = probe_features();
        baseline.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineFeatures { section, found, expected, .. })
                if section == "criterion" && found == ["perf-probe"] && expected.is_empty()
        ));

        let mut baseline = PerfBaseline::skeleton();
        baseline.scenes.features.clear();
        baseline.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineFeatures { section, found, expected, .. })
                if section == "scenes" && found.is_empty() && expected == ["perf-probe"]
        ));
    }

    #[test]
    fn a_missing_or_reordered_criterion_set_is_rejected() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let mut missing = PerfBaseline::skeleton();
        missing.criterion_probe.benchmarks.pop();
        missing.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineCriterionSet { section, found, expected, .. })
                if section == "criterion_probe"
                    && found.len() == CRITERION_NAMES.len() - 1
                    && expected.len() == CRITERION_NAMES.len()
        ));

        let mut reordered = PerfBaseline::skeleton();
        reordered.criterion.benchmarks.swap(0, 1);
        reordered.save(&path).expect("save the reordered baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineCriterionSet { section, .. }) if section == "criterion"
        ));
    }

    #[test]
    fn a_schema_version_mismatch_is_rejected() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        let mut baseline = PerfBaseline::skeleton();
        baseline.meta.schema_version = SCHEMA_VERSION + 1;
        baseline.save(&path).expect("save the baseline");
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineSchema { found, expected, .. })
                if found == SCHEMA_VERSION + 1 && expected == SCHEMA_VERSION
        ));
    }

    #[test]
    fn a_missing_baseline_loads_as_a_skeleton_only_for_record_mode() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(BASELINE_FILE);
        assert!(matches!(
            PerfBaseline::load(&path),
            Err(GateError::BaselineRead { .. })
        ));
        assert_eq!(
            PerfBaseline::load_or_skeleton(&path).expect("load the skeleton"),
            PerfBaseline::skeleton()
        );
    }

    #[test]
    fn notes_are_replaced_per_prefix() {
        let existing = vec![
            "bench: old".to_owned(),
            "startup: keep".to_owned(),
            "other".to_owned(),
        ];
        let merged = replace_notes(&existing, BENCH_NOTE_PREFIX, vec!["bench: new".to_owned()]);
        assert_eq!(merged, ["startup: keep", "other", "bench: new"]);
    }

    #[test]
    fn the_utc_timestamp_renders_known_instants() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_timestamp(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(utc_timestamp(2_000_000_000), "2033-05-18T03:33:20Z");
    }

    #[test]
    fn the_device_description_names_the_platform() {
        let description = device_description();
        assert!(description.contains(std::env::consts::OS), "{description}");
        assert!(
            description.contains(std::env::consts::ARCH),
            "{description}"
        );
    }

    #[test]
    fn the_recorded_commit_of_this_checkout_names_the_dirty_worktree() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let recorded = recorded_commit(&root).expect("read the checkout commit");
        assert!(!recorded.commit.is_empty());
        if recorded.changed_paths == 0 {
            assert!(!recorded.commit.contains("+dirty"));
        } else {
            assert!(recorded.commit.ends_with("+dirty"));
            assert!(!recorded.commit.contains("+dirty:"));
        }
    }
}
