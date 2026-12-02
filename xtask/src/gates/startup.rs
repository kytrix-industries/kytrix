use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;

use super::{
    GateError, GateResult, GatesConfig, Output, Platform, StreamKind,
    baseline::{
        self, BaselineBuild, BaselineMeta, PerfBaseline, SCHEMA_VERSION, STARTUP_NOTE_PREFIX,
        STARTUP_REASON, STARTUP_SUBJECT, StartupSection, StartupTier, probe_features,
        replace_notes,
    },
    describe_exit, stream_command,
};

const PROBE_EXAMPLE: &str = "startup_probe";
const PROBE_BUILD_ARGS: [&str; 9] = [
    "build",
    "--release",
    "-p",
    "ui_core",
    "--no-default-features",
    "--features",
    "perf-probe",
    "--example",
    PROBE_EXAMPLE,
];
const WARM_SAMPLES: usize = 30;
const COLD_SAMPLES: usize = 1;
const MIN_VALID_SAMPLES: u32 = 30;
const SAMPLE_ATTEMPTS: usize = 3;
const SAMPLE_TIMEOUT_SECS: u64 = 120;
const STDERR_TAIL_LINES: usize = 8;
const COLD_NOTE: &str =
    "startup: 非 OS-cold、n=1，仅记录（page cache 已热，真实 OS-cold 样本需要重启）";
const THRESHOLD_NOTE: &str = "startup: TTID/TTFD 按设计 §4.2.2 Q1-②/③ 以 warm 档 p95 设阈值（TTID <=150 ms、TTFD <=250 ms；cold 档 n=1 只记录），并按 INV-T6 要求首帧字形完整度 >=90%";
const TTID_P95_LIMIT_NS: u64 = 150_000_000;
const TTFD_P95_LIMIT_NS: u64 = 250_000_000;
const FIRST_FRAME_MIN_COMPLETENESS_PERCENT: u64 = 90;

pub(super) fn run(
    root: &Path,
    output: &Output,
    config: &GatesConfig,
) -> Result<Vec<GateResult>, GateError> {
    let started = Instant::now();
    output.line(StreamKind::Stdout, "== startup probe ==");
    output.line(
        StreamKind::Stdout,
        &format!("   subject: {STARTUP_SUBJECT} (proxy)"),
    );
    output.line(StreamKind::Stdout, &format!("   reason:  {STARTUP_REASON}"));
    output.line(
        StreamKind::Stdout,
        &format!(
            "   samples: {COLD_SAMPLES} cold + {WARM_SAMPLES} warm fresh processes, {SAMPLE_ATTEMPTS} attempts each, {SAMPLE_TIMEOUT_SECS}s timeout"
        ),
    );
    output.line(
        StreamKind::Stdout,
        "   cold:    the first process of this run; the page cache is already warm, so a true OS-cache-cold sample needs a reboot",
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   gate:    at least {MIN_VALID_SAMPLES} valid warm samples; {}",
            if config.record {
                "the baseline is written"
            } else {
                "print only, pass `--record` to write the baseline"
            }
        ),
    );

    let binary = build_probe(root, output)?;
    let report = spawn_samples(root, &binary, output)?;
    if let Some(cold) = &report.cold {
        print_tier(output, "cold", cold);
    } else {
        output.line(
            StreamKind::Stdout,
            "   cold:    no valid cold sample was collected",
        );
    }
    if let Some(warm) = &report.warm {
        print_tier(output, "warm", warm);
    } else {
        output.line(
            StreamKind::Stdout,
            "   warm:    no valid warm sample was collected",
        );
    }
    output.line(
        StreamKind::Stdout,
        &format!(
            "   samples: {} ok, {} failed after {SAMPLE_ATTEMPTS} attempts; present_basis `{}`",
            report.samples.len(),
            report.failed,
            report.present_basis
        ),
    );
    let offset_samples = report
        .samples
        .iter()
        .filter(|sample| {
            sample
                .first_present_index_offset
                .is_some_and(|offset| offset > 0)
        })
        .count();
    let max_offset = report
        .samples
        .iter()
        .filter_map(|sample| sample.first_present_index_offset)
        .max()
        .unwrap_or(0);
    output.line(
        StreamKind::Stdout,
        &format!(
            "   first-frame: {} sample(s) recorded a positive first_present_index offset (max {max_offset}); the TTID anchor is the presentation at first_present_index, never a silently substituted later frame",
            offset_samples
        ),
    );
    if let Some(section) = report.section() {
        output.line(
            StreamKind::Stdout,
            &format!(
                "   present: cold presented {}, first-frame glyphs: {}/{}, rasterized: {}",
                section.presented_ns.map_or_else(
                    || "not available".to_owned(),
                    |value| format!("{} ms", millis(value))
                ),
                section.first_frame_missing_glyphs.unwrap_or_default(),
                section.first_frame_total_glyphs.unwrap_or_default(),
                section.first_frame_rasterized.unwrap_or_default()
            ),
        );
    }
    let valid = report.valid();
    if !valid {
        output.line(
            StreamKind::Stdout,
            &format!(
                "   FAIL: the startup run holds fewer than {MIN_VALID_SAMPLES} valid warm samples or no cold sample; the gate fails and the baseline is unchanged"
            ),
        );
    }
    print_thresholds(output, &report);
    let mut results = Vec::new();
    if config.record {
        if let Some(section) = report.section().filter(|_| valid) {
            let path = baseline::baseline_path(root);
            let previous = PerfBaseline::load_or_skeleton(&path)?;
            let recorded = baseline::recorded_commit(root)?;
            let notes = replace_notes(
                &previous.meta.notes,
                STARTUP_NOTE_PREFIX,
                report.notes(&recorded),
            );
            let meta = BaselineMeta {
                schema_version: SCHEMA_VERSION,
                commit: Some(recorded.commit),
                device: Some(baseline::device_description()),
                timestamp: Some(baseline::utc_timestamp_now()),
                notes,
            };
            let baseline = PerfBaseline {
                meta,
                startup: section,
                ..previous
            };
            baseline.save(&path)?;
            output.line(
                StreamKind::Stdout,
                &format!("   recorded: startup section in {}", path.display()),
            );

            results.push(gate_result(&binary, &report, Some(0), started));
        } else {
            results.push(gate_result(&binary, &report, Some(1), started));
        }
    } else if valid {
        output.line(
            StreamKind::Stdout,
            "   startup: print only; pass `--record` to write the startup section of the baseline",
        );

        results.push(gate_result(&binary, &report, Some(0), started));
    } else {
        results.push(gate_result(&binary, &report, Some(1), started));
    }
    Ok(results)
}

fn gate_result(
    binary: &Path,
    report: &SampleReport,
    exit_code: Option<i32>,
    started: Instant,
) -> GateResult {
    GateResult {
        platform: Platform::Win,
        label: "startup(ui_core_example_proxy)".to_owned(),
        command: format!(
            "{} x{} ({} failed)",
            binary.display(),
            report.samples.len() + report.failed as usize,
            report.failed
        ),
        exit_code,
        elapsed: started.elapsed(),
    }
}

fn print_thresholds(output: &Output, report: &SampleReport) {
    let warm = report.warm.as_ref();
    let ttid = warm.map(|tier| tier.submit_p95_ns);
    let ttfd = warm.and_then(|tier| tier.fully_drawn_p95_ns);
    let mut pass = true;
    pass &= print_threshold(
        output,
        "TTID p95 (warm submit)",
        ttid,
        TTID_P95_LIMIT_NS,
        "upper",
    );
    pass &= print_threshold(
        output,
        "TTID p95 (warm present)",
        warm.and_then(|tier| tier.presented_p95_ns),
        TTID_P95_LIMIT_NS,
        "upper",
    );
    pass &= print_threshold(
        output,
        "TTFD p95 (warm fully drawn)",
        ttfd,
        TTFD_P95_LIMIT_NS,
        "upper",
    );
    let completeness = report.samples.first().map(first_frame_completeness_percent);
    let completeness_pass = match completeness {
        Some(percent) => percent >= FIRST_FRAME_MIN_COMPLETENESS_PERCENT,
        None => false,
    };
    pass &= completeness_pass;
    output.line(
        StreamKind::Stdout,
        &format!(
            "   INV-T6: first-frame glyph completeness = {} (limit >= {FIRST_FRAME_MIN_COMPLETENESS_PERCENT}%; missing/total = {}/{}, rasterized = {}) {}",
            completeness.map_or_else(|| "n/a".to_owned(), |percent| format!("{percent}%")),
            report
                .samples
                .first()
                .map_or(0, |sample| sample.first_frame_missing_glyphs),
            report
                .samples
                .first()
                .map_or(0, |sample| sample.first_frame_total_glyphs),
            report
                .samples
                .first()
                .map_or(0, |sample| sample.first_frame_rasterized),
            if completeness_pass { "PASS" } else { "FAIL" }
        ),
    );
    if pass {
        output.line(
            StreamKind::Stdout,
            "   thresholds: PASS (warm p95 TTID <=150 ms, TTFD <=250 ms, INV-T6 first-frame glyphs >=90%)",
        );
    } else {
        output.line(
            StreamKind::Stdout,
            "   NOTE: the design §4.2.2 Q1 thresholds bind the product subject; this gate measures `ui_core_example_proxy` because kytrix links llama_sys (AD-001/STARTUP_REASON), so an over-limit proxy value is recorded here and stays owned by the product startup acceptance instead of failing the proxy sample gate",
        );
    }
}

fn first_frame_completeness_percent(sample: &StartupSample) -> u64 {
    if sample.first_frame_total_glyphs == 0 {
        return 100;
    }
    let missing = sample
        .first_frame_missing_glyphs
        .min(sample.first_frame_total_glyphs);
    (sample.first_frame_total_glyphs - missing).saturating_mul(100)
        / sample.first_frame_total_glyphs
}

fn print_threshold(
    output: &Output,
    label: &str,
    value_ns: Option<u64>,
    limit_ns: u64,
    direction: &str,
) -> bool {
    let pass = value_ns.is_some_and(|value| match direction {
        "upper" => value <= limit_ns,
        _ => value >= limit_ns,
    });
    output.line(
        StreamKind::Stdout,
        &format!(
            "   {label}: {} (limit {direction} {} ms) {}",
            value_ns.map_or_else(|| "n/a".to_owned(), |value| format!("{} ms", millis(value))),
            millis(limit_ns),
            if pass { "PASS" } else { "FAIL" }
        ),
    );
    pass
}

fn print_tier(output: &Output, label: &str, tier: &StartupTier) {
    let presented = match (tier.presented_p50_ns, tier.presented_p95_ns) {
        (Some(p50), Some(p95)) => format!("{}/{} ms", millis(p50), millis(p95)),
        _ => "n/a (no present sample)".to_owned(),
    };
    output.line(
        StreamKind::Stdout,
        &format!(
            "   {label:<4} ({} samples): submit p50/p95 = {}/{} ms, presented p50/p95 = {presented}, present/submit = {}/{}",
            tier.samples,
            millis(tier.submit_p50_ns),
            millis(tier.submit_p95_ns),
            tier.present_samples,
            tier.submit_samples
        ),
    );
}

fn millis(nanoseconds: u64) -> String {
    format!("{:.2}", nanoseconds as f64 / 1e6)
}

fn build_probe(root: &Path, output: &Output) -> Result<PathBuf, GateError> {
    let args = PROBE_BUILD_ARGS
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect::<Vec<_>>();
    output.line(
        StreamKind::Stdout,
        &format!("---- startup: cargo {}", args.join(" ")),
    );
    let build = stream_command("cargo", &args, &[], root, Stdio::null(), output)?;
    if build.exit_code != Some(0) {
        return Err(GateError::StartupProbeBuild {
            example: PROBE_EXAMPLE,
            exit: describe_exit(build.exit_code),
        });
    }
    let binary = probe_binary(root);
    if !binary.is_file() {
        return Err(GateError::StartupProbeMissing(binary));
    }
    Ok(binary)
}

fn probe_binary(root: &Path) -> PathBuf {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let target_dir = if target_dir.is_absolute() {
        target_dir
    } else {
        root.join(target_dir)
    };
    target_dir
        .join("release")
        .join("examples")
        .join(format!("{PROBE_EXAMPLE}{}", std::env::consts::EXE_SUFFIX))
}

struct SampleReport {
    samples: Vec<StartupSample>,
    failed: u32,
    cold: Option<StartupTier>,
    warm: Option<StartupTier>,
    present_basis: String,
}

impl SampleReport {
    fn valid(&self) -> bool {
        self.cold.is_some()
            && self
                .warm
                .as_ref()
                .is_some_and(|warm| warm.samples >= MIN_VALID_SAMPLES)
    }

    fn section(&self) -> Option<StartupSection> {
        let first = self.samples.first()?;
        let cold = self.cold.as_ref()?;
        let warm = self.warm.clone()?;
        Some(StartupSection {
            build: BaselineBuild::PerfProbe,
            features: probe_features(),
            subject: Some(STARTUP_SUBJECT.to_owned()),
            reason: Some(STARTUP_REASON.to_owned()),
            samples_ok: Some(u32::try_from(self.samples.len()).ok()?),
            samples_failed: Some(self.failed),
            present_basis: Some(self.present_basis.clone()),
            first_frame_missing_glyphs: Some(first.first_frame_missing_glyphs),
            first_frame_total_glyphs: Some(first.first_frame_total_glyphs),
            first_frame_rasterized: Some(first.first_frame_rasterized),
            presented_ns: first.presented_elapsed_ns(),
            ttid_p95_ns: Some(warm.submit_p95_ns),
            ttfd_p95_ns: warm.fully_drawn_p95_ns,
            cold: Some(cold.clone()),
            warm: Some(warm),
        })
    }

    fn notes(&self, recorded: &baseline::RecordedCommit) -> Vec<String> {
        let cold = self.cold.as_ref();
        let warm = self.warm.as_ref();
        let counts = |tier: Option<&StartupTier>| match tier {
            Some(tier) => format!("{}/{}", tier.present_samples, tier.submit_samples),
            None => "n/a".to_owned(),
        };
        let mut notes = vec![
            COLD_NOTE.to_owned(),
            THRESHOLD_NOTE.to_owned(),
            format!(
                "startup: present_basis is decided per sample and this run recorded `{}` (cold {} and warm {} present/submit). `present` samples carry the real presented timestamp, `submit` samples only the first-submit lower bound",
                self.present_basis,
                counts(cold),
                counts(warm)
            ),
            "startup: submit_ns is t1, the first frame submit time, and backs TTID; presented_ns is the first real present time and backs TTFP, so the two are recorded in separate columns".to_owned(),
            format!(
                "startup: {} of {} samples succeeded and {} failed after {SAMPLE_ATTEMPTS} attempts; the gate needs at least {MIN_VALID_SAMPLES} valid warm samples",
                self.samples.len(),
                self.samples.len() + self.failed as usize,
                self.failed
            ),
            "startup: presented p50/p95 only aggregate `present` samples; submit p50/p95 aggregate every sample".to_owned(),
            format!(
                "startup: each sample records first_frame_index/first_present_index/first_present_index_offset; {} of {} samples anchored TTID on a presentation with a positive index offset, max offset {max} (the probe reports the offset instead of silently substituting a later frame)",
                self.samples
                    .iter()
                    .filter(|sample| sample.first_present_index_offset.is_some_and(|offset| offset > 0))
                    .count(),
                self.samples.len(),
                max = self
                    .samples
                    .iter()
                    .filter_map(|sample| sample.first_present_index_offset)
                    .max()
                    .unwrap_or(0)
            ),
        ];
        if recorded.changed_paths > 0 {
            notes.push(format!(
                "startup: recorded from a checkout with {} uncommitted paths, so the commit carries +dirty",
                recorded.changed_paths
            ));
        }
        notes
    }
}

fn spawn_samples(root: &Path, binary: &Path, output: &Output) -> Result<SampleReport, GateError> {
    let total = COLD_SAMPLES + WARM_SAMPLES;
    let mut samples: Vec<StartupSample> = Vec::with_capacity(total);
    let mut cold_samples: Vec<StartupSample> = Vec::with_capacity(COLD_SAMPLES);
    let mut warm_samples: Vec<StartupSample> = Vec::with_capacity(WARM_SAMPLES);
    let mut failed = 0_u32;
    for index in 0..total {
        let kind = if index < COLD_SAMPLES { "cold" } else { "warm" };
        let mut last_error = None;
        for attempt in 0..SAMPLE_ATTEMPTS {
            match spawn_sample(root, binary, index) {
                Ok(sample) => {
                    output.line(
                        StreamKind::Stdout,
                        &format!(
                            "   sample {:02} ({kind}, attempt {}): submit = {} ms, t2 = {} ms, presented = {}, basis = {}, first_frame = {}/present = {}/offset = {}",
                            index + 1,
                            attempt + 1,
                            millis(sample.submit_elapsed_ns()),
                            millis(sample.t2_elapsed_ns()),
                            sample.presented_elapsed_ns().map_or_else(
                                || "n/a".to_owned(),
                                |presented| format!("{} ms", millis(presented))
                            ),
                            if sample.presented_ns.is_some() {
                                "present"
                            } else {
                                "submit"
                            },
                            sample.first_frame_index,
                            sample.present_index().map_or_else(
                                || "n/a".to_owned(),
                                |present| present.to_string()
                            ),
                            sample.first_present_index_offset.map_or_else(
                                || "n/a".to_owned(),
                                |offset| offset.to_string()
                            ),
                        ),
                    );
                    if index < COLD_SAMPLES {
                        cold_samples.push(sample.clone());
                    } else {
                        warm_samples.push(sample.clone());
                    }
                    samples.push(sample);
                    last_error = None;
                    break;
                }
                Err(error) => {
                    if attempt + 1 < SAMPLE_ATTEMPTS {
                        output.line(
                            StreamKind::Stdout,
                            &format!(
                                "   sample {:02} ({kind}, attempt {}): {}; retrying",
                                index + 1,
                                attempt + 1,
                                error
                            ),
                        );
                    }
                    last_error = Some(error);
                }
            }
        }
        if last_error.is_some() {
            failed += 1;
            output.line(
                StreamKind::Stdout,
                &format!(
                    "   sample {:02} ({kind}): failed after {SAMPLE_ATTEMPTS} attempts",
                    index + 1
                ),
            );
        }
    }
    let cold = tier(&cold_samples);
    let warm = tier(&warm_samples);
    let present_basis = basis_summary(&samples).to_owned();
    Ok(SampleReport {
        samples,
        failed,
        cold,
        warm,
        present_basis,
    })
}

fn spawn_sample(root: &Path, binary: &Path, index: usize) -> Result<StartupSample, GateError> {
    let t0_ns = unix_nanos_now();
    let mut command = Command::new(binary);
    command
        .current_dir(root)
        .arg("--t0-ns")
        .arg(t0_ns.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|source| GateError::StartupSpawn {
        program: binary.display().to_string(),
        source,
    })?;
    let deadline = Instant::now() + Duration::from_secs(SAMPLE_TIMEOUT_SECS);
    loop {
        match child.try_wait().map_err(|source| GateError::StartupWait {
            program: binary.display().to_string(),
            source,
        })? {
            Some(_) => break,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GateError::StartupTimeout {
                        sample: index + 1,
                        timeout_secs: SAMPLE_TIMEOUT_SECS,
                    });
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let captured = child
        .wait_with_output()
        .map_err(|source| GateError::StartupWait {
            program: binary.display().to_string(),
            source,
        })?;
    if captured.status.code() != Some(0) {
        return Err(GateError::StartupExit {
            sample: index + 1,
            exit: describe_exit(captured.status.code()),
            stderr: stderr_tail(&captured.stderr),
        });
    }
    let stdout = String::from_utf8_lossy(&captured.stdout);
    parse_probe_output(&stdout, t0_ns, index + 1)
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines = text.lines().collect::<Vec<_>>();
    let start = lines.len().saturating_sub(STDERR_TAIL_LINES);
    lines[start..].join("\n")
}

#[derive(Clone, Debug)]
struct StartupSample {
    t0_ns: u64,
    submit_ns: u64,
    t2_ns: u64,
    presented_ns: Option<u64>,
    first_frame_index: u32,
    first_present_index: Option<u32>,
    first_present_index_offset: Option<u32>,
    first_frame_missing_glyphs: u64,
    first_frame_total_glyphs: u64,
    first_frame_rasterized: u64,
}

impl StartupSample {
    fn submit_elapsed_ns(&self) -> u64 {
        self.submit_ns - self.t0_ns
    }

    fn t2_elapsed_ns(&self) -> u64 {
        self.t2_ns - self.t0_ns
    }

    fn presented_elapsed_ns(&self) -> Option<u64> {
        self.presented_ns.map(|presented| presented - self.t0_ns)
    }

    fn present_index(&self) -> Option<u32> {
        self.first_present_index
    }
}

#[derive(Deserialize)]
struct StartupProbeOutput {
    t0_ns: u64,
    t1_ns: u64,
    submit_ns: u64,
    t2_ns: u64,
    presented_ns: Option<u64>,
    present_basis: String,
    first_frame_index: u32,
    first_present_index: Option<u32>,
    first_present_index_offset: Option<u32>,
    first_frame_missing_glyphs: u64,
    first_frame_total_glyphs: u64,
    first_frame_rasterized: u64,
}

fn parse_probe_output(stdout: &str, t0_ns: u64, sample: usize) -> Result<StartupSample, GateError> {
    let line = stdout
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .ok_or_else(|| {
            GateError::StartupProtocol(format!(
                "sample {sample}: startup_probe printed no JSON object on stdout"
            ))
        })?;
    let parsed: StartupProbeOutput = serde_json::from_str(line.trim())
        .map_err(|source| GateError::StartupJson { sample, source })?;
    if parsed.t0_ns != t0_ns {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: startup_probe reported t0_ns {} but xtask recorded the spawn time {t0_ns}",
            parsed.t0_ns
        )));
    }
    if parsed.t1_ns != parsed.submit_ns {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: submit_ns {} must equal t1_ns {}",
            parsed.submit_ns, parsed.t1_ns
        )));
    }
    if parsed.submit_ns < parsed.t0_ns || parsed.t2_ns < parsed.submit_ns {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: startup_probe timestamps must satisfy t0 <= submit <= t2, got {} {} {} (report t0/submit/t2 in UNIX-epoch nanoseconds)",
            parsed.t0_ns, parsed.submit_ns, parsed.t2_ns
        )));
    }
    match (parsed.present_basis.as_str(), parsed.presented_ns) {
        ("present", Some(presented_ns)) if presented_ns >= parsed.submit_ns => {}
        ("present", Some(presented_ns)) => {
            return Err(GateError::StartupProtocol(format!(
                "sample {sample}: presented_ns {presented_ns} is before the first submit submit_ns {}",
                parsed.submit_ns
            )));
        }
        ("present", None) => {
            return Err(GateError::StartupProtocol(format!(
                "sample {sample}: present_basis is `present` but no presented_ns was reported"
            )));
        }
        ("submit", None) => {}
        ("submit", Some(presented_ns)) => {
            return Err(GateError::StartupProtocol(format!(
                "sample {sample}: present_basis is `submit` but presented_ns {presented_ns} was reported"
            )));
        }
        (other, _) => {
            return Err(GateError::StartupProtocol(format!(
                "sample {sample}: present_basis must be `present` or `submit`, got `{other}`"
            )));
        }
    }
    if parsed
        .presented_ns
        .is_some_and(|presented| presented > parsed.t2_ns)
    {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: presented_ns must not be later than t2_ns"
        )));
    }
    let Some(present_index) = parsed.first_present_index else {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: the probe reported no first_present_index; the first committed frame index {} must be paired with the index of the presentation used as the TTID anchor",
            parsed.first_frame_index
        )));
    };
    if present_index < parsed.first_frame_index {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: first_present_index {present_index} is before first_frame_index {}",
            parsed.first_frame_index
        )));
    }
    let Some(offset) = parsed.first_present_index_offset else {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: first_present_index_offset must be recorded next to first_frame_index/first_present_index"
        )));
    };
    if offset != present_index - parsed.first_frame_index {
        return Err(GateError::StartupProtocol(format!(
            "sample {sample}: first_present_index_offset {offset} disagrees with first_present_index {present_index} - first_frame_index {}",
            parsed.first_frame_index
        )));
    }
    Ok(StartupSample {
        t0_ns,
        submit_ns: parsed.submit_ns,
        t2_ns: parsed.t2_ns,
        presented_ns: parsed.presented_ns,
        first_frame_index: parsed.first_frame_index,
        first_present_index: Some(present_index),
        first_present_index_offset: Some(offset),
        first_frame_missing_glyphs: parsed.first_frame_missing_glyphs,
        first_frame_total_glyphs: parsed.first_frame_total_glyphs,
        first_frame_rasterized: parsed.first_frame_rasterized,
    })
}

fn tier(samples: &[StartupSample]) -> Option<StartupTier> {
    if samples.is_empty() {
        return None;
    }
    let mut submit = samples
        .iter()
        .map(StartupSample::submit_elapsed_ns)
        .collect::<Vec<_>>();
    let mut presented = samples
        .iter()
        .filter_map(StartupSample::presented_elapsed_ns)
        .collect::<Vec<_>>();
    let mut fully_drawn = samples
        .iter()
        .map(StartupSample::t2_elapsed_ns)
        .collect::<Vec<_>>();
    let sample_count = u32::try_from(samples.len()).ok()?;
    let present_samples = u32::try_from(
        samples
            .iter()
            .filter(|sample| sample.presented_ns.is_some())
            .count(),
    )
    .ok()?;
    Some(StartupTier {
        samples: sample_count,
        submit_p50_ns: percentile_opt(&mut submit, 50.0)?,
        submit_p95_ns: percentile_opt(&mut submit, 95.0)?,
        presented_p50_ns: percentile_opt(&mut presented, 50.0),
        presented_p95_ns: percentile_opt(&mut presented, 95.0),
        fully_drawn_p50_ns: percentile_opt(&mut fully_drawn, 50.0),
        fully_drawn_p95_ns: percentile_opt(&mut fully_drawn, 95.0),
        present_samples,
        submit_samples: sample_count - present_samples,
    })
}

fn percentile_opt(values: &mut [u64], percentile: f64) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let count = values.len();
    let rank = ((percentile / 100.0) * count as f64).ceil() as usize;
    Some(values[rank.saturating_sub(1).min(count - 1)])
}

fn basis_summary(samples: &[StartupSample]) -> &'static str {
    let present = samples
        .iter()
        .filter(|sample| sample.presented_ns.is_some())
        .count();
    if present == 0 {
        "submit"
    } else if present == samples.len() {
        "present"
    } else {
        "mixed"
    }
}

fn unix_nanos_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t0_ns: u64, submit_ns: u64, t2_ns: u64) -> StartupSample {
        StartupSample {
            t0_ns,
            submit_ns,
            t2_ns,
            presented_ns: Some(submit_ns + 1_000),
            first_frame_index: 1,
            first_present_index: Some(1),
            first_present_index_offset: Some(0),
            first_frame_missing_glyphs: 0,
            first_frame_total_glyphs: 2_000,
            first_frame_rasterized: 1_900,
        }
    }

    fn submit_sample(t0_ns: u64, submit_ns: u64, t2_ns: u64) -> StartupSample {
        StartupSample {
            presented_ns: None,
            ..sample(t0_ns, submit_ns, t2_ns)
        }
    }

    fn probe_line(t0_ns: u64, submit_ns: u64, t2_ns: u64, presented_ns: Option<u64>) -> String {
        let presented = presented_ns.map_or_else(|| "null".to_owned(), |value| value.to_string());
        let basis = if presented_ns.is_some() {
            "present"
        } else {
            "submit"
        };
        format!(
            "{{\"t0_ns\":{t0_ns},\"t1_ns\":{submit_ns},\"submit_ns\":{submit_ns},\"t2_ns\":{t2_ns},\"presented_ns\":{presented},\"present_basis\":\"{basis}\",\"first_frame_index\":1,\"first_present_index\":1,\"first_present_index_offset\":0,\"first_frame_missing_glyphs\":0,\"first_frame_total_glyphs\":2000,\"first_frame_rasterized\":1900,\"committed_frames\":8,\"profile\":{{\"frame_class\":\"Full\"}}}}"
        )
    }

    #[test]
    fn the_probe_protocol_round_trips_through_the_parser() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, Some(1_130_000_000));
        let sample = parse_probe_output(&line, 1_000, 1).expect("parse the probe output");
        assert_eq!(sample.t0_ns, 1_000);
        assert_eq!(sample.submit_ns, 1_120_000_000);
        assert_eq!(sample.t2_ns, 1_240_000_000);
        assert_eq!(sample.presented_ns, Some(1_130_000_000));
        assert_eq!(sample.submit_elapsed_ns(), 1_120_000_000 - 1_000);
        assert_eq!(sample.presented_elapsed_ns(), Some(1_130_000_000 - 1_000));
        assert_eq!(sample.first_frame_missing_glyphs, 0);
        assert_eq!(sample.first_frame_total_glyphs, 2_000);
        assert_eq!(sample.first_frame_rasterized, 1_900);
    }

    #[test]
    fn a_submit_only_sample_has_no_presented_timestamp() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, None);
        let sample = parse_probe_output(&line, 1_000, 1).expect("parse the probe output");
        assert_eq!(sample.presented_ns, None);
        assert_eq!(sample.presented_elapsed_ns(), None);
        assert_eq!(sample.submit_elapsed_ns(), 1_120_000_000 - 1_000);
    }

    #[test]
    fn a_present_basis_without_a_presented_timestamp_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, None).replace(
            "\"present_basis\":\"submit\"",
            "\"present_basis\":\"present\"",
        );
        let error = parse_probe_output(&line, 1_000, 1).expect_err("presented_ns is required");
        assert!(error.to_string().contains("presented_ns"), "{error}");
    }

    #[test]
    fn an_unknown_present_basis_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, None).replace(
            "\"present_basis\":\"submit\"",
            "\"present_basis\":\"vsync\"",
        );
        let error = parse_probe_output(&line, 1_000, 1).expect_err("the basis must be known");
        assert!(error.to_string().contains("present_basis"), "{error}");
    }

    #[test]
    fn a_presented_timestamp_before_the_first_submit_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, Some(1_110_000_000));
        let error = parse_probe_output(&line, 1_000, 1).expect_err("presented >= submit");
        assert!(error.to_string().contains("presented_ns"), "{error}");
    }

    #[test]
    fn a_presented_timestamp_after_the_settled_frame_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, Some(1_250_000_000));
        let error = parse_probe_output(&line, 1_000, 1).expect_err("presented <= t2");
        assert!(error.to_string().contains("t2_ns"), "{error}");
    }

    #[test]
    fn a_submit_basis_with_a_presented_timestamp_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, Some(1_130_000_000)).replace(
            "\"present_basis\":\"present\"",
            "\"present_basis\":\"submit\"",
        );
        let error = parse_probe_output(&line, 1_000, 1).expect_err("submit means no presented");
        assert!(error.to_string().contains("presented_ns"), "{error}");
    }

    #[test]
    fn a_submit_ns_that_disagrees_with_t1_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, None)
            .replace("\"submit_ns\":1120000000", "\"submit_ns\":1120000001");
        let error = parse_probe_output(&line, 1_000, 1).expect_err("t1 == submit_ns");
        assert!(error.to_string().contains("submit_ns"), "{error}");
    }

    #[test]
    fn extra_json_fields_and_other_stdout_lines_are_ignored() {
        let line = probe_line(10, 20, 30, None);
        let stdout = format!("warning: something\n{line}\n");
        let sample = parse_probe_output(&stdout, 10, 2).expect("parse the probe output");
        assert_eq!(sample.submit_ns, 20);
    }

    #[test]
    fn a_child_t0_that_disagrees_with_the_spawn_time_is_a_protocol_error() {
        let line = probe_line(10, 20, 30, None);
        let error = parse_probe_output(&line, 11, 1).expect_err("a t0 mismatch is an error");
        assert!(error.to_string().contains("t0_ns"), "{error}");
    }

    #[test]
    fn timestamps_out_of_order_are_a_protocol_error() {
        let line = probe_line(10, 9, 30, None);
        let error = parse_probe_output(&line, 10, 1).expect_err("submit < t0 is an error");
        assert!(error.to_string().contains("t0 <= submit <= t2"), "{error}");
    }

    #[test]
    fn missing_json_on_stdout_is_a_protocol_error() {
        let error = parse_probe_output("no json here\n", 10, 4).expect_err("no JSON is an error");
        assert!(error.to_string().contains("sample 4"), "{error}");
    }

    #[test]
    fn a_missing_or_inconsistent_first_present_index_is_a_protocol_error() {
        let line = probe_line(1_000, 1_120_000_000, 1_240_000_000, Some(1_130_000_000));
        let missing = line.replace(",\"first_present_index\":1", "");
        let error = parse_probe_output(&missing, 1_000, 1).expect_err("present index is required");
        assert!(error.to_string().contains("first_present_index"), "{error}");

        let missing_offset = line.replace(",\"first_present_index_offset\":0", "");
        let error =
            parse_probe_output(&missing_offset, 1_000, 1).expect_err("the offset is required");
        assert!(
            error.to_string().contains("first_present_index_offset"),
            "{error}"
        );

        let wrong_offset = line.replace(
            "\"first_present_index_offset\":0",
            "\"first_present_index_offset\":2",
        );
        let error =
            parse_probe_output(&wrong_offset, 1_000, 1).expect_err("the offset must be derived");
        assert!(error.to_string().contains("disagrees"), "{error}");

        let later = line.replace("\"first_frame_index\":1", "\"first_frame_index\":2");
        let error = parse_probe_output(&later, 1_000, 1)
            .expect_err("first_present_index must not be before first_frame_index");
        assert!(
            error.to_string().contains("before first_frame_index"),
            "{error}"
        );
    }

    #[test]
    fn the_tier_reports_nearest_rank_submit_percentiles_and_present_only_presented_ones() {
        let samples = (1..=30)
            .map(|value| sample(1_000, 1_000 + value * 1_000_000, 1_000 + value * 2_000_000))
            .collect::<Vec<_>>();
        let tier = tier(&samples).expect("a populated tier");
        assert_eq!(tier.samples, 30);
        assert_eq!(tier.submit_p50_ns, 15_000_000);
        assert_eq!(tier.submit_p95_ns, 29_000_000);
        assert_eq!(tier.present_samples, 30);
        assert_eq!(tier.submit_samples, 0);
        assert_eq!(tier.presented_p50_ns, Some(15_001_000));
        assert_eq!(tier.presented_p95_ns, Some(29_001_000));
        assert_eq!(tier.fully_drawn_p50_ns, Some(30_000_000));
        assert_eq!(tier.fully_drawn_p95_ns, Some(58_000_000));
    }

    #[test]
    fn a_tier_without_present_samples_keeps_the_presented_percentiles_empty() {
        let samples = (1..=3)
            .map(|value| submit_sample(1_000, 1_000 + value * 1_000_000, 1_000 + value * 2_000_000))
            .collect::<Vec<_>>();
        let tier = tier(&samples).expect("a populated tier");
        assert_eq!(tier.present_samples, 0);
        assert_eq!(tier.submit_samples, 3);
        assert_eq!(tier.presented_p50_ns, None);
        assert_eq!(tier.presented_p95_ns, None);
    }

    #[test]
    fn an_empty_tier_is_absent() {
        assert!(tier(&[]).is_none());
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let mut values = [10, 20, 30, 40];
        assert_eq!(percentile_opt(&mut values, 50.0), Some(20));
        assert_eq!(percentile_opt(&mut values, 95.0), Some(40));
        assert_eq!(percentile_opt(&mut [7], 95.0), Some(7));
        assert_eq!(percentile_opt(&mut [], 95.0), None);
    }

    #[test]
    fn the_basis_summary_follows_the_presented_timestamps() {
        let present = sample(1_000, 2_000, 3_000);
        let submit = submit_sample(1_000, 4_000, 5_000);
        assert_eq!(basis_summary(&[present.clone(), submit.clone()]), "mixed");
        assert_eq!(basis_summary(std::slice::from_ref(&present)), "present");
        assert_eq!(basis_summary(std::slice::from_ref(&submit)), "submit");
    }

    #[test]
    fn a_report_below_the_warm_sample_minimum_is_not_valid() {
        let mut report = SampleReport {
            samples: vec![sample(1_000, 2_000_000, 3_000_000)],
            failed: 0,
            cold: tier(&[sample(1_000, 2_000_000, 3_000_000)]),
            warm: tier(&[sample(1_000, 2_000_000, 3_000_000)]),
            present_basis: "present".to_owned(),
        };
        assert!(!report.valid());
        let warm = (1..=MIN_VALID_SAMPLES)
            .map(|value| sample(1_000, 1_000 + u64::from(value) * 1_000_000, 2_000))
            .collect::<Vec<_>>();
        report.warm = tier(&warm);
        assert!(report.valid());
        let section = report.section().expect("a recorded section");
        assert_eq!(section.samples_ok, Some(1));
        assert_eq!(section.samples_failed, Some(0));
        assert_eq!(section.present_basis.as_deref(), Some("present"));
        assert!(section.cold.is_some());
        assert!(section.warm.is_some());
        assert_eq!(
            section.ttid_p95_ns,
            section.warm.as_ref().map(|warm| warm.submit_p95_ns),
            "TTID 必须记录 warm 档 p95（设计 §4.2.2 Q1-②）"
        );
        assert_eq!(
            section.ttfd_p95_ns,
            section
                .warm
                .as_ref()
                .and_then(|warm| warm.fully_drawn_p95_ns),
            "TTFD 必须记录 warm 档 fully-drawn p95（设计 §4.2.2 Q1-③）"
        );
        assert!(section.ttid_p95_ns.is_some());
        assert!(section.ttfd_p95_ns.is_some());
    }

    #[test]
    fn the_measured_f5_probe_sample_parses_with_submit_and_presented_separate() {
        let line = "{\"t0_ns\":1795948133124000000,\"t1_ns\":1795948232508272900,\"submit_ns\":1795948232508272900,\"t2_ns\":1795948232816274300,\"presented_ns\":1795948232516895600,\"present_basis\":\"present\",\"first_frame_index\":1,\"first_present_index\":1,\"first_present_index_offset\":0,\"first_frame_missing_glyphs\":0,\"first_frame_total_glyphs\":2000,\"first_frame_rasterized\":64,\"committed_frames\":2,\"profile\":{\"frame_class\":\"Full\"}}";
        let sample = parse_probe_output(line, 1_795_948_133_124_000_000, 1).expect("parse");
        assert_eq!(sample.submit_ns, 1_795_948_232_508_272_900);
        assert_eq!(sample.presented_ns, Some(1_795_948_232_516_895_600));
        assert_eq!(
            sample.submit_elapsed_ns(),
            1_795_948_232_508_272_900 - 1_795_948_133_124_000_000
        );
        assert_eq!(
            sample.presented_elapsed_ns(),
            Some(1_795_948_232_516_895_600 - 1_795_948_133_124_000_000)
        );
        assert_eq!(sample.first_frame_rasterized, 64);
        assert_eq!(
            sample.t2_elapsed_ns(),
            1_795_948_232_816_274_300 - 1_795_948_133_124_000_000
        );
    }

    #[test]
    fn the_probe_binary_follows_the_cargo_target_directory() {
        let root = Path::new("E:/kytrix");
        let binary = probe_binary(root);
        assert!(
            binary.starts_with(root.join("target").join("release").join("examples")),
            "{}",
            binary.display()
        );
        assert!(
            binary
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("startup_probe")),
            "{}",
            binary.display()
        );
    }

    #[test]
    fn the_stderr_tail_keeps_only_the_last_lines() {
        let stderr = (1..=12)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = stderr_tail(stderr.as_bytes());
        assert_eq!(tail.lines().count(), STDERR_TAIL_LINES);
        assert!(tail.starts_with("line 5"), "{tail}");
        assert!(tail.ends_with("line 12"), "{tail}");
    }

    #[test]
    fn the_probe_build_command_is_the_release_gate_build() {
        assert_eq!(
            PROBE_BUILD_ARGS.join(" "),
            "build --release -p ui_core --no-default-features --features perf-probe --example startup_probe"
        );
    }

    #[test]
    fn the_recorded_startup_notes_name_the_cold_tier_and_the_design_thresholds() {
        assert!(COLD_NOTE.contains("n=1"));
        assert!(COLD_NOTE.contains("非 OS-cold"));
        assert!(THRESHOLD_NOTE.contains("TTID <=150 ms"));
        assert!(THRESHOLD_NOTE.contains("TTFD <=250 ms"));
        assert!(THRESHOLD_NOTE.contains("INV-T6"));
        assert_eq!(TTID_P95_LIMIT_NS, 150_000_000);
        assert_eq!(TTFD_P95_LIMIT_NS, 250_000_000);
        assert_eq!(FIRST_FRAME_MIN_COMPLETENESS_PERCENT, 90);
    }

    #[test]
    fn the_first_frame_completeness_counts_missing_glyphs_not_rasterized_unique_glyphs() {
        let complete = sample(1_000, 2_000, 3_000);
        assert_eq!(
            first_frame_completeness_percent(&complete),
            100,
            "2000 个绘制字形由 1900 个 rasterized 唯一字形覆盖、missing=0 ⇒ 完整度 100%"
        );
        let mut shared = complete.clone();
        shared.first_frame_rasterized = 64;
        assert_eq!(
            first_frame_completeness_percent(&shared),
            100,
            "共享字形（64 个唯一字形覆盖 2000 glyph）不得被当成 3% 完整度"
        );
        let mut missing = complete.clone();
        missing.first_frame_missing_glyphs = 200;
        assert_eq!(first_frame_completeness_percent(&missing), 90);
        let mut empty = complete.clone();
        empty.first_frame_total_glyphs = 0;
        empty.first_frame_rasterized = 0;
        assert_eq!(first_frame_completeness_percent(&empty), 100);
        let mut clamped = complete;
        clamped.first_frame_missing_glyphs = 5_000;
        assert_eq!(first_frame_completeness_percent(&clamped), 0);
    }
}
