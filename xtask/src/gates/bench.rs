use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use serde::Deserialize;

use super::{
    CargoCommand, GateError, GateResult, GatesConfig, Output, Platform, StreamKind,
    baseline::{
        self, BENCH_NOTE_PREFIX, BaselineBuild, BaselineMeta, BenchmarkRecord, BenchmarkSection,
        CRITERION_NAMES, CriterionSection, GpuRecord, GpuSection, MemoryRecord, MemorySection,
        PerfBaseline, SCHEMA_VERSION, probe_features,
    },
    describe_exit, format_elapsed, print_result, stream_command,
};

const REGRESSION_FAILURE_PERCENT: f64 = 10.0;
const REGRESSION_EXPLANATION_PERCENT: f64 = 3.0;
const P99_FAILURE_PERCENT: f64 = 25.0;
const ALLOCATION_EXPLANATION_PERCENT: f64 = 20.0;
const PROBE_OVERHEAD_PERCENT: f64 = 5.0;
const CRITERION_MINUS_SIGN: char = '\u{2212}';
const OVERHEAD_BENCHMARK: &str = "frame_full_10k";
const OVERHEAD_ANCHOR: &str = "p0-anchor";
const OVERHEAD_PAIR_ANCHOR: &str = "p0-overhead-anchor";
const OVERHEAD_RECORD_PAIRS: u32 = 15;
const OVERHEAD_COMPARE_PAIRS: u32 = 9;
const MIN_STABLE_SAMPLES: u32 = 8;
const SCENE_OBSERVATION_SAMPLES: u32 = 40;
const USER_NOTE_PREFIX: &str = "note: ";
const GPU_GATE_SCHEMA: &str = "gpu_gate.v1";
const GPU_MIN_MEASURED_FRAMES: u32 = 30;
const GPU_VARIANTS: [&str; 11] = [
    "solid",
    "quad",
    "rounded",
    "shadow",
    "rounded_uber",
    "shadow_uber",
    "clip",
    "clip_single",
    "clip_interp",
    "text_run",
    "text_run_uber",
];
const GPU_OVERDRAWS: [u32; 4] = [1, 2, 4, 8];
const E15_HW_ROW: &str = "E15 hardware GPU p95";
const E15_HW_GPU_P95_LIMIT_NS: f64 = 8_000_000.0;
const SCENE_PREFIXES: [&str; 26] = [
    "E1", "E2", "E3", "E4", "E5", "E6", "E7", "E8", "E9", "E10", "E11", "E12", "E13", "E14", "E16",
    "E17", "E18", "G1", "G2", "G3", "G4", "G5", "G6", "G7", "G8", "S3b",
];
const SCENE_NAMES: [&str; 4] = [
    "absorb_10k_chunk",
    "frame_hook_idle_1k",
    "frame_hook_work_1k",
    "frame_idle_round_1k",
];
const FIRST_FRAME_PREFIXES: [&str; 1] = ["S1"];
const FIRST_FRAME_NAMES: [&str; 2] = ["first_frame_window_create", "first_frame_window_resources"];
const WINDOW_BENCH_PREFIXES: [&str; 1] = ["W0"];
const WINDOW_BENCH_NAMES: [&str; 0] = [];
const MULTI_WINDOW_NAMES: [&str; 24] = [
    "W1_single_window_10k_bulk_frame",
    "W1_window_a_4k_popup_animation",
    "W1_window_a_4k_popup_repaint",
    "W1_window_b_1440p_virtual_list_scroll",
    "W1_gpu_two_windows_total",
    "W1_gpu_two_windows_upload",
    "W1b_four_windows_total_ui_thread",
    "W1b_gpu_four_windows_total",
    "W2_create_window_cpu",
    "W2_second_window_first_frame",
    "W2_second_window_first_visible",
    "W2_window_a_animation_baseline",
    "W2_window_a_frame_during_create",
    "W2_window_a_frame_after_destroy",
    "W2a_window_a_dpi_frame",
    "W2a_window_b_isolation",
    "W3_window_a_input_submit_t",
    "W3_window_b_scroll_frame",
    "W4_four_windows_static_round",
    "W4_window_0_gpu_target",
    "W4_window_1_gpu_target",
    "W4_window_2_gpu_target",
    "W4_window_3_gpu_target",
    "W4_process_resident",
];
const W1_CPU_P50_LIMIT_NS: f64 = 3_000_000.0;
const W1_CPU_P95_LIMIT_NS: f64 = 4_000_000.0;
const W1B_P50_LIMIT_NS: f64 = 8_000_000.0;
const W1B_P95_LIMIT_NS: f64 = 12_000_000.0;
const W1B_MIN_DEFERRALS: f64 = 1.0;
const W2_FIRST_FRAME_P95_LIMIT_NS: f64 = 10_000_000.0;
const W2_VISIBLE_P95_LIMIT_NS: f64 = 100_000_000.0;
const W2_A_REGRESSION_P95_LIMIT_NS: f64 = 16_700_000.0;
const W2A_DPI_P95_LIMIT_NS: f64 = 16_700_000.0;
const W4_GPU_TARGET_ROWS: [(&str, &str); 4] = [
    ("W4_window_0_gpu_target", "W4 window 0 gpu target"),
    ("W4_window_1_gpu_target", "W4 window 1 gpu target"),
    ("W4_window_2_gpu_target", "W4 window 2 gpu target"),
    ("W4_window_3_gpu_target", "W4 window 3 gpu target"),
];
const W1_CPU_ROWS: [&str; 3] = [
    "W1_window_a_4k_popup_animation",
    "W1_window_a_4k_popup_repaint",
    "W1_window_b_1440p_virtual_list_scroll",
];
const MULTI_WINDOW_STAGE_NOTE: &str = "W1/W1b/W2/W2a are CPU absolute gates read from benches/multi_window.rs (no renderer): W1 per-window p50 <= 3 ms / p95 <= 4 ms for the 4K 441-node popup frames and the 1440p 10k virtual-list scroll frame, W1b four-window UI-thread total p50 <= 8 ms / p95 <= 12 ms (P6a-3a hard-gates this CPU row while design Q16=A marks the scenario best effort, so a failure is reported here and adjudicated with the owner instead of being silently dropped), W2 second-window first frame p95 <= 10 ms and the first window's frame regression p95 <= 1 vsync (16.7 ms) with resubmitted chunks == 0, W2a A-window DPI frame p95 <= 1 vsync with A resubmitted chunks > 0 and B resubmitted chunks == 0 (this row is the CPU DPI frame from benches/multi_window.rs; the real-window present/flip isolation evidence from benches/present/w2a.rs is a bench-only NOTE — synchronous WM_DPICHANGED injection over one window period — and is never an absolute gate); the W1 GPU rows are WARP offscreen timestamp records only (the <= 8 ms two-window GPU budget is a hardware-GPU gate, WARP is relative per design 4.5); W2 resource creation is now a real worker thread (`Window::request_offscreen_resources` / `WindowResources::pending -> ready`), so W2 has two rows: `W2_second_window_first_frame` is the CPU submit after the resource is ready (design ①, <=10 ms) and `W2_second_window_first_visible` is create -> worker ready -> first committed frame (design ②, <=100 ms); `max_windows_per_tick` is enforced by `App::frame_tick` (K=2, extra dirty windows are deferred one tick and counted; the W1b row carries the `deferrals` machine field and the gate requires at least one K deferral); per-window GPU target bytes are read from the renderer and must be > 0 and <= the independent `WINDOW_GPU_TARGET_BUDGET_BYTES` ceiling (`W4_window_*_gpu_target`; the WARP offscreen proxy allocates no swapchain/DComp buffers, so these rows are relative proxy evidence, not a real-window hardware budget proof) and the process working set is recorded as `W4_process_resident` (the 60 MiB resident target binds the product subject, so the proxy value is a NOTE); the WARP GPU rows stay relative records and hardware GPU budgets stay NOTE-only";
const E1_SCENE_NAMES: [&str; 3] = [
    "E1_single_color_1k",
    "E1_single_color_10k",
    "E1_single_color_50k",
];
const E1_P50_LIMIT_NS: [f64; 3] = [3_000.0, 3_500.0, 4_000.0];
const E1_SLOPE_LIMIT_NS_PER_NODE: f64 = 0.05;
const E1_SLOPE_NODE_SPAN: f64 = 49_000.0;
const E1_DIRTY_NODES: f64 = 1.0;
const E1_PAINT_SCANNED_PER_DIRTY: f64 = 2.0;
const E5_SCENE_NAME: &str = "E5_scroll_1px_10k";
const E5_P50_LIMIT_NS: f64 = 10_000.0;
const E2_STAGE_NOTE: &str = "E2 is gated only relative to the P0 baseline (+/-10% fail, +3% explain); the absolute <=1.5 ms target is owned by P3b (§4.4.1) and is not gated here";
const E7_SCENE_NAME: &str = "E7_text_320";
const E7_P50_LIMIT_NS: f64 = 1_000_000.0;
const E8A_SCENE_NAME: &str = "E8a_text_1k_unique";
const E8A_P50_LIMIT_NS: f64 = 3_500_000.0;
const E8B_SCENE_NAME: &str = "E8b_text_1k_repeat";
const E8B_P50_LIMIT_NS: f64 = 2_500_000.0;
const E4B_SCENE_NAME: &str = "E4b_dpr_500_text_5frames";
const E4B_P50_LIMIT_NS: f64 = 10_000_000.0;
const E4B_MIN_COMPLETE_PERCENT: f64 = 90.0;
const E4C_SCENE_NAME: &str = "E4c_dpr_a11y_2k";
const E4C_P50_LIMIT_NS: f64 = 10_000_000.0;
const S4_SCENE_NAME: &str = "S4_g1_pump_round";
const S4_P95_LIMIT_NS: f64 = 100_000.0;
const E17A_SCENE_NAME: &str = "E17a_atlas_inplace_rebuild";
const E17B_SCENE_NAME: &str = "E17b_atlas_page_evict";
const E17_P50_FACTOR: f64 = 1.5;
const E17_FANOUT: f64 = 1_000.0;
const E17_EPOCHS: f64 = 1.0;
const E17_SCANNED: f64 = 1_000.0;
const E10_SCENE_NAME: &str = "E10_table_200x8";
const E10_P50_LIMIT_NS: f64 = 3_000_000.0;
const E10_STAGE_NOTE: &str = "E10 (table 200x8) is hard-gated at p50 <= 3.0 ms (AD-024): P2b measures 2.88 ms, so AD-014's deferred absolute target lands at <=3.0 ms and the original <=1.7 ms design target moves to P3b; the relative P0 comparison still runs next to this absolute row";
const S3B_MOVE_SCENE: &str = "S3b_g7_selector_pointer_move";
const S3B_CLICK_SCENE: &str = "S3b_g7_selector_pointer_click";
const S3B_MOVE_120HZ_SCENE: &str = "S3b_g7_selector_pointer_move_120hz";
const S3B_CLICK_120HZ_SCENE: &str = "S3b_g7_selector_pointer_click_120hz";
const S3B_P95_LIMIT_NS: f64 = 800_000.0;
const S3B_120HZ_P95_LIMIT_NS: f64 = 400_000.0;
const S3B_MIN_SAMPLES: f64 = 1_000.0;
const S3B_STAGE_NOTE: &str = "S3b is the input frame submit cost T from FrameProfile.input_submit_ns (dispatch + styles/text/layout/paint/delta/absorb/encode; application work — action handler callbacks and the focus repair inside dispatch — is booked as FrameProfile.input_action_ns and stays outside T; no pre/commit/present/GPU); the S3b conclusion gate is adjudicated from the real S3 rows of benches/input_present_latency.rs (`input_submit_ns` field), because the headless input_latency rows run without a renderer and only export the T composition split; p95 <= 0.8 ms at 60 Hz is the gate with >= 1000 real input frames, p99 is recorded only (design §3.6.4 fixes the phase model so p99 is a consequence of T, not a second budget), and the 120 Hz p95 <= 0.4 ms row is adjudicated from the 120 Hz S3 rows (`S3b_g7_selector_pointer_move_120hz` / `S3b_g7_selector_pointer_click_120hz`) when the panel runs at 120 Hz; without a 120 Hz panel the bench prints `SKIP 120HZ` and the row is a NOTE, never a pass";
const S3_SCENE_PREFIX: &str = "S3_";
const S3_MOVE_60HZ_SCENE: &str = "S3_g7_present_pointer_move_60hz";
const S3_CLICK_60HZ_SCENE: &str = "S3_g7_present_pointer_click_60hz";
const S3_MOVE_120HZ_SCENE: &str = "S3_g7_present_pointer_move_120hz";
const S3_CLICK_120HZ_SCENE: &str = "S3_g7_present_pointer_click_120hz";
const S3_120HZ_P95_LIMIT_NS: f64 = 8_300_000.0;
const S3_MIN_SAMPLES: f64 = 1_000.0;
const S3_RESIDUAL_LIMIT_NS: f64 = 100_000.0;
const S3_STAGE_NOTE: &str = "S3 is the end-to-end input latency from the injection timestamp to the frame's flip on-screen instant on a real window + DComp flip swapchain (waitable + SetMaximumFrameLatency(1), benches/input_present_latency.rs): the row value is injection -> flip, where GetLastPresentCount names the present id of that frame's Present1 and DXGI GetFrameStatistics maps that present id to the physical vsync QPC time, so the value is a real flip timestamp instead of a synthetic composition boundary; a sample only counts when flip.at >= FramePresentation.completed_at and presented_at <= flip.at (otherwise it is dropped and counted, never fabricated), and each row also carries `period_ns` (measured refresh period), `input_submit_ns` (real T p95), `input_action_ns` (application work p95) and `residual_ns` (p95 |flip - vsync grid|, which must stay <= 100 us because a flip timestamp that does not land on the vsync grid is not credible evidence); the 60 Hz rows are hard-gated at p95 <= the measured period, p99 <= 2x the measured period and residual p95 <= 100 us with >= 1000 injected input frames, and the S3b input submit T gate is adjudicated from the same rows' `input_submit_ns` (<= 0.8 ms p95); the 120 Hz rows are hard-gated at p95 <= 8.3 ms, residual p95 <= 100 us with >= 1000 injected input frames when a 120 Hz panel is present, and the S3b 120 Hz T gate reads their `input_submit_ns` (<= 0.4 ms p95); `--refresh 120` requires the measured refresh to fall in 110..=130 Hz, otherwise the bench prints `SKIP 120HZ` and emits no 120 Hz row, which is reported as a NOTE and never as a pass; a machine without a real desktop/swapchain prints `SKIP S3` and emits no row, which is reported as a NOTE and never as a pass, and a missing 60 Hz row without `SKIP S3` is a hard failure (no virtual clock may stand in for S3)";
const S3B_HEADLESS_PROBE_SCENES: [&str; 2] = [S3B_MOVE_SCENE, S3B_CLICK_SCENE];
const TEXT_SLOT_LIMIT_BYTES: f64 = 104.0;
const TEXT_MEMORY_LIMIT_BYTES_PER_NODE: f64 = 614.4;
const TEXT_MEMORY_GROWTH_LIMIT_PERCENT: f64 = 5.0;
const TEXT_MEMORY_1K_SCENARIO: &str = "text_1k_repeat";
const TEXT_MEMORY_5K_SCENARIO: &str = "text_5k_repeat";
const TEXT_MEMORY_UNIQUE_1K_SCENARIO: &str = "text_1k_unique";
const TEXT_MEMORY_UNIQUE_5K_SCENARIO: &str = "text_5k_unique";
const UPLOAD_LIMIT_BYTES: f64 = 800_000.0;
const GLYPH_RUN_BYTES: f64 = 40.0;
const GLYPH_QUAD_BYTES: f64 = 20.0;
const ABSOLUTE_SECTION: &str = "absolute";

#[derive(Clone, Copy)]
struct GlyphUploadProbe {
    scene: &'static str,
    row: &'static str,
    runs: f64,
    quads: f64,
}

const GLYPH_UPLOAD_PROBES: [GlyphUploadProbe; 2] = [
    GlyphUploadProbe {
        scene: "E8b_upload_warp",
        row: "E8b upload 1k",
        runs: 1_000.0,
        quads: 19_000.0,
    },
    GlyphUploadProbe {
        scene: "E8b_upload_warp_2k",
        row: "E8b upload 2k",
        runs: 2_000.0,
        quads: 36_000.0,
    },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BenchTarget {
    Criterion,
    CriterionProbe,
    Scenes,
    Scenes120,
    FirstFrame,
    Memory,
    WindowBench,
    MultiWindow,
    Gpu,
    GpuHardware,
}

impl BenchTarget {
    fn name(self) -> &'static str {
        match self {
            Self::Criterion => "criterion",
            Self::CriterionProbe => "criterion_probe",
            Self::Scenes => "scenes",
            Self::Scenes120 => "scenes_120hz",
            Self::FirstFrame => "first_frame",
            Self::Memory => "memory",
            Self::WindowBench => "window_bench",
            Self::MultiWindow => "multi_window",
            Self::Gpu => "gpu",
            Self::GpuHardware => "gpu_hardware",
        }
    }
}

fn scene_matches_prefix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_ascii_digit()))
}

fn expected_scenes() -> Vec<String> {
    let mut expected = SCENE_PREFIXES
        .iter()
        .chain(FIRST_FRAME_PREFIXES.iter())
        .chain(WINDOW_BENCH_PREFIXES.iter())
        .map(|prefix| format!("{prefix}_*"))
        .collect::<Vec<_>>();
    expected.extend(SCENE_NAMES.iter().map(|name| (*name).to_owned()));
    expected.extend(FIRST_FRAME_NAMES.iter().map(|name| (*name).to_owned()));
    expected.extend(WINDOW_BENCH_NAMES.iter().map(|name| (*name).to_owned()));
    expected.extend(MULTI_WINDOW_NAMES.iter().map(|name| (*name).to_owned()));
    expected
}

struct BenchCommand {
    label: String,
    args: Vec<String>,
    target: BenchTarget,
}

fn bench_args(features: &[&str], target: &str) -> Vec<String> {
    let mut args = [
        "bench",
        "-p",
        "ui_core",
        "--no-default-features",
        "--bench",
        target,
    ]
    .iter()
    .map(|argument| (*argument).to_owned())
    .collect::<Vec<_>>();
    if !features.is_empty() {
        let position = args.len() - 2;
        args.insert(position, "--features".to_owned());
        args.insert(position + 1, features.join(","));
    }
    args
}

fn criterion_args(features: &[&str], criterion: &[&str]) -> Vec<String> {
    let mut args = bench_args(features, "perf");
    args.push("--".to_owned());
    args.extend(criterion.iter().map(|argument| (*argument).to_owned()));
    args
}

fn overhead_args(features: &[&str], anchor: &str, compare: bool) -> Vec<String> {
    let mut args = bench_args(features, "perf");
    args.push("--".to_owned());
    args.push(OVERHEAD_BENCHMARK.to_owned());
    if compare {
        args.push("--baseline".to_owned());
        args.push(anchor.to_owned());
    } else {
        args.push("--save-baseline".to_owned());
        args.push(anchor.to_owned());
    }
    args
}

fn commands() -> Vec<BenchCommand> {
    vec![
        BenchCommand {
            label: "bench(ui_core,perf,no-feature)".to_owned(),
            args: criterion_args(&[], &["--save-baseline", OVERHEAD_ANCHOR]),
            target: BenchTarget::Criterion,
        },
        BenchCommand {
            label: "bench(ui_core,perf,perf-probe)".to_owned(),
            args: criterion_args(&["perf-probe"], &["--baseline", OVERHEAD_ANCHOR]),
            target: BenchTarget::CriterionProbe,
        },
        BenchCommand {
            label: "bench(ui_core,scenes)".to_owned(),
            args: bench_args(&["perf-probe"], "scenes"),
            target: BenchTarget::Scenes,
        },
        BenchCommand {
            label: "bench(ui_core,input_latency)".to_owned(),
            args: bench_args(&["perf-probe", "automation"], "input_latency"),
            target: BenchTarget::Scenes,
        },
        BenchCommand {
            label: "bench(ui_core,input_present_latency)".to_owned(),
            args: bench_args(&["perf-probe", "automation"], "input_present_latency"),
            target: BenchTarget::Scenes,
        },
        BenchCommand {
            label: "bench(ui_core,input_present_latency,120hz)".to_owned(),
            args: {
                let mut args = bench_args(&["perf-probe", "automation"], "input_present_latency");
                args.extend(["--".to_owned(), "--refresh".to_owned(), "120".to_owned()]);
                args
            },
            target: BenchTarget::Scenes120,
        },
        BenchCommand {
            label: "bench(ui_core,first_frame)".to_owned(),
            args: bench_args(&["perf-probe"], "first_frame"),
            target: BenchTarget::FirstFrame,
        },
        BenchCommand {
            label: "bench(ui_core,memory)".to_owned(),
            args: bench_args(&["perf-probe"], "memory"),
            target: BenchTarget::Memory,
        },
        BenchCommand {
            label: "bench(ui_core,window_bench)".to_owned(),
            args: bench_args(&["perf-probe", "fake-second-window"], "window_bench"),
            target: BenchTarget::WindowBench,
        },
        BenchCommand {
            label: "bench(ui_core,multi_window)".to_owned(),
            args: bench_args(&["perf-probe", "automation"], "multi_window"),
            target: BenchTarget::MultiWindow,
        },
        BenchCommand {
            label: "gpu_gate(ui_core,warp)".to_owned(),
            args: [
                "run",
                "--release",
                "-p",
                "ui_core",
                "--no-default-features",
                "--features",
                "perf-probe",
                "--example",
                "gpu_gate",
                "--",
                "--warp",
                "--frames",
                "120",
            ]
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect(),
            target: BenchTarget::Gpu,
        },
        BenchCommand {
            label: "gpu_gate(ui_core,hardware)".to_owned(),
            args: [
                "run",
                "--release",
                "-p",
                "ui_core",
                "--no-default-features",
                "--features",
                "perf-probe",
                "--example",
                "gpu_gate",
            ]
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect(),
            target: BenchTarget::GpuHardware,
        },
    ]
}

pub(super) fn cargo_commands() -> Vec<CargoCommand> {
    commands()
        .into_iter()
        .map(|command| CargoCommand {
            label: command.label,
            args: command.args,
            env: Vec::new(),
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PaintCounts {
    scanned: Option<u64>,
    emitted: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SceneCounters {
    fanout: Option<u64>,
    epochs: Option<u64>,
    pending: Option<u64>,
    complete: Option<u64>,
    instances: Option<u64>,
    glyph_runs: Option<u64>,
    glyph_quads: Option<u64>,
    glyph_quad_bytes: Option<u64>,
    geometry_bytes: Option<u64>,
    styles_ns: Option<u64>,
    period_ns: Option<u64>,
    input_submit_ns: Option<u64>,
    input_action_ns: Option<u64>,
    residual_ns: Option<u64>,
    resubmitted_chunks: Option<u64>,
    deferrals: Option<u64>,
    rss_bytes: Option<u64>,
    gpu_bytes: Option<u64>,
    gpu_budget_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
struct SceneObservation {
    name: String,
    paint: PaintCounts,
    counters: SceneCounters,
}

#[derive(Clone, Debug, PartialEq)]
struct SceneLine {
    record: BenchmarkRecord,
    paint: PaintCounts,
    counters: SceneCounters,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct TextMemory {
    per_node_1k: Option<f64>,
    per_node_5k: Option<f64>,
    unique_per_node_1k: Option<f64>,
    unique_per_node_5k: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
struct MeasuredData {
    criterion: Vec<BenchmarkRecord>,
    criterion_probe: Vec<BenchmarkRecord>,
    scenes: Vec<BenchmarkRecord>,
    observations: Vec<SceneObservation>,
    memory: MemorySection,
    text_memory: TextMemory,
    gpu: GpuSection,
    gpu_hardware: Option<GpuSection>,
    s3_skip: Option<String>,
    s3_120_skip: Option<String>,
    e15_hw_skip: Option<String>,
}

impl MeasuredData {
    fn empty() -> Self {
        Self {
            criterion: Vec::new(),
            criterion_probe: Vec::new(),
            scenes: Vec::new(),
            observations: Vec::new(),
            memory: MemorySection {
                build: BaselineBuild::PerfProbe,
                features: probe_features(),
                text_slot_bytes: None,
                benchmarks: Vec::new(),
            },
            text_memory: TextMemory::default(),
            gpu: GpuSection {
                build: BaselineBuild::Warp,
                features: probe_features(),
                adapter: None,
                adapter_name: None,
                measured_frames: None,
                fill_sweep: Vec::new(),
            },
            gpu_hardware: None,
            s3_skip: None,
            s3_120_skip: None,
            e15_hw_skip: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OverheadSample {
    anchor_ns: f64,
    probe_ns: f64,
    change_percent: f64,
    from_criterion_change: bool,
}

struct CriterionEntry {
    name: String,
    values: [f64; 3],
    change: Option<[f64; 3]>,
}

fn criterion_entries(output: &str) -> Vec<CriterionEntry> {
    let mut entries: Vec<CriterionEntry> = Vec::new();
    let mut previous_line: Option<String> = None;
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(values) = time_values(line) {
            let inline_name = line
                .split_once("time:")
                .map(|(prefix, _)| prefix.trim())
                .filter(|prefix| !prefix.is_empty())
                .map(str::to_owned);
            let name = inline_name.or_else(|| previous_line.take());
            if let Some(name) = name
                && !name.contains("time:")
                && !name.contains("thrpt:")
            {
                entries.push(CriterionEntry {
                    name,
                    values,
                    change: None,
                });
            }
            previous_line = None;
            continue;
        }
        if let Some(change) = change_values(line) {
            if let Some(last) = entries.last_mut() {
                last.change = Some(change);
            }
            previous_line = None;
            continue;
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            previous_line = Some(trimmed.to_owned());
        }
    }
    entries
}

fn parse_criterion_output(output: &str) -> Vec<BenchmarkRecord> {
    criterion_entries(output)
        .into_iter()
        .map(|entry| {
            let mut record = BenchmarkRecord::empty(&entry.name);
            record.p50_ns = Some(entry.values[1]);
            record.p95_ns = Some(entry.values[2]);
            record
        })
        .collect()
}

fn parse_change(output: &str, benchmark: &str) -> Option<f64> {
    criterion_entries(output)
        .into_iter()
        .find(|entry| entry.name == benchmark)
        .and_then(|entry| entry.change)
        .map(|change| change[1])
}

fn change_values(line: &str) -> Option<[f64; 3]> {
    let (_, rest) = line.split_once("change:")?;
    let start = rest.find('[')?;
    let end = rest[start..].find(']')? + start;
    let mut tokens = rest[start + 1..end].split_whitespace();
    let mut values = [0.0_f64; 3];
    for value in &mut values {
        let token = tokens.next()?;
        let number = token.strip_suffix('%').unwrap_or(token);
        let parsed: f64 = number
            .replace(',', "")
            .replace(CRITERION_MINUS_SIGN, "-")
            .parse()
            .ok()?;
        if !parsed.is_finite() {
            return None;
        }
        *value = parsed;
    }
    if tokens.next().is_some() {
        return None;
    }
    Some(values)
}

fn time_values(line: &str) -> Option<[f64; 3]> {
    let (_, rest) = line.split_once("time:")?;
    let start = rest.find('[')?;
    let end = rest[start..].find(']')? + start;
    let mut tokens = rest[start + 1..end].split_whitespace();
    let mut values = [0.0_f64; 3];
    for value in &mut values {
        let number: f64 = tokens.next()?.replace(',', "").parse().ok()?;
        let unit = tokens.next()?;
        *value = number * unit_scale(unit)?;
    }
    if tokens.next().is_some() {
        return None;
    }
    Some(values)
}

fn unit_scale(unit: &str) -> Option<f64> {
    match unit {
        "ps" => Some(1e-3),
        "ns" => Some(1.0),
        "µs" | "μs" | "us" => Some(1e3),
        "ms" => Some(1e6),
        "s" => Some(1e9),
        _ => None,
    }
}

fn scene_duration(
    value: &str,
    target: &'static str,
    field: &'static str,
) -> Result<f64, GateError> {
    let parsed = value.parse::<f64>().map_err(|_| GateError::BenchValue {
        target,
        field,
        value: value.to_owned(),
    })?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err(GateError::BenchValue {
            target,
            field,
            value: value.to_owned(),
        });
    }
    Ok(parsed)
}

fn scene_optional_u64(
    value: &str,
    target: &'static str,
    field: &'static str,
) -> Result<Option<u64>, GateError> {
    if value == "null" {
        return Ok(None);
    }
    value
        .parse::<u64>()
        .map(Some)
        .map_err(|_| GateError::BenchValue {
            target,
            field,
            value: value.to_owned(),
        })
}

fn scene_u32(value: &str, target: &'static str, field: &'static str) -> Result<u32, GateError> {
    value
        .parse::<u32>()
        .ok()
        .filter(|parsed| *parsed > 0)
        .ok_or_else(|| GateError::BenchValue {
            target,
            field,
            value: value.to_owned(),
        })
}

fn parse_scene_line(rest: &str, target: &'static str) -> Result<SceneLine, GateError> {
    let mut tokens = rest.split_whitespace();
    let name = tokens
        .next()
        .ok_or_else(|| GateError::BenchLine {
            target,
            line: rest.to_owned(),
        })?
        .to_owned();
    let mut p50_ns = None;
    let mut p95_ns = None;
    let mut p99_ns = None;
    let mut frame_class = None;
    let mut uploaded_bytes = None;
    let mut allocations = None;
    let mut scanned = None;
    let mut emitted = None;
    let mut counters = SceneCounters::default();
    let mut samples = None;
    for token in tokens {
        let Some((key, value)) = token.split_once('=') else {
            return Err(GateError::BenchLine {
                target,
                line: rest.to_owned(),
            });
        };
        match key {
            "p50_ns" => p50_ns = Some(scene_duration(value, target, "p50_ns")?),
            "p95_ns" => p95_ns = Some(scene_duration(value, target, "p95_ns")?),
            "p99_ns" => p99_ns = Some(scene_duration(value, target, "p99_ns")?),
            "frame_class" => {
                frame_class = Some(if value == "null" {
                    None
                } else {
                    Some(value.to_owned())
                });
            }
            "uploaded_bytes" => {
                uploaded_bytes = scene_optional_u64(value, target, "uploaded_bytes")?;
            }
            "allocs" => allocations = scene_optional_u64(value, target, "allocs")?,
            "scanned" => scanned = scene_optional_u64(value, target, "scanned")?,
            "emitted" => emitted = scene_optional_u64(value, target, "emitted")?,
            "fanout" => counters.fanout = scene_optional_u64(value, target, "fanout")?,
            "epochs" => counters.epochs = scene_optional_u64(value, target, "epochs")?,
            "pending" => counters.pending = scene_optional_u64(value, target, "pending")?,
            "complete" => counters.complete = scene_optional_u64(value, target, "complete")?,
            "instances" => counters.instances = scene_optional_u64(value, target, "instances")?,
            "runs" => counters.glyph_runs = scene_optional_u64(value, target, "runs")?,
            "quads" => counters.glyph_quads = scene_optional_u64(value, target, "quads")?,
            "quadB" => counters.glyph_quad_bytes = scene_optional_u64(value, target, "quadB")?,
            "geometry" => counters.geometry_bytes = scene_optional_u64(value, target, "geometry")?,
            "styles_ns" => counters.styles_ns = scene_optional_u64(value, target, "styles_ns")?,
            "period_ns" => counters.period_ns = scene_optional_u64(value, target, "period_ns")?,
            "input_submit_ns" => {
                counters.input_submit_ns = scene_optional_u64(value, target, "input_submit_ns")?;
            }
            "input_action_ns" => {
                counters.input_action_ns = scene_optional_u64(value, target, "input_action_ns")?;
            }
            "residual_ns" => {
                counters.residual_ns = scene_optional_u64(value, target, "residual_ns")?
            }
            "resubmitted" => {
                counters.resubmitted_chunks = scene_optional_u64(value, target, "resubmitted")?
            }
            "deferrals" => counters.deferrals = scene_optional_u64(value, target, "deferrals")?,
            "rss_bytes" => counters.rss_bytes = scene_optional_u64(value, target, "rss_bytes")?,
            "gpu_bytes" => counters.gpu_bytes = scene_optional_u64(value, target, "gpu_bytes")?,
            "gpu_budget" => {
                counters.gpu_budget_bytes = scene_optional_u64(value, target, "gpu_budget")?
            }
            "samples" => samples = Some(scene_u32(value, target, "samples")?),
            _ => {
                return Err(GateError::BenchLine {
                    target,
                    line: rest.to_owned(),
                });
            }
        }
    }
    let required = |value: Option<f64>, field: &'static str| -> Result<f64, GateError> {
        value.ok_or(GateError::BenchField { target, field })
    };
    let frame_class = frame_class.ok_or(GateError::BenchField {
        target,
        field: "frame_class",
    })?;
    let samples = samples.ok_or(GateError::BenchField {
        target,
        field: "samples",
    })?;
    Ok(SceneLine {
        record: BenchmarkRecord {
            name,
            p50_ns: Some(required(p50_ns, "p50_ns")?),
            p95_ns: Some(required(p95_ns, "p95_ns")?),
            p99_ns: Some(required(p99_ns, "p99_ns")?),
            samples: Some(samples),
            frame_class,
            uploaded_bytes,
            allocations,
        },
        paint: PaintCounts { scanned, emitted },
        counters,
    })
}

fn parse_scene_output(output: &str, target: BenchTarget) -> Result<Vec<SceneLine>, GateError> {
    let name = target.name();
    let mut records: Vec<SceneLine> = Vec::new();
    for line in output.lines() {
        let line = line.trim_end_matches('\r').trim_start();
        let Some(rest) = line.strip_prefix("SCENE ") else {
            continue;
        };
        let record = parse_scene_line(rest, name)?;
        if records
            .iter()
            .any(|existing| existing.record.name == record.record.name)
        {
            return Err(GateError::BenchDuplicate {
                target: name,
                name: record.record.name,
            });
        }
        records.push(record);
    }
    Ok(records)
}

#[derive(Deserialize)]
struct MemoryOutput {
    scenarios: Vec<MemoryScenarioOutput>,
    size_of: Vec<TypeSizeOutput>,
    text_slot_bytes: Option<u64>,
}

#[derive(Deserialize)]
struct MemoryScenarioOutput {
    scenario: String,
    nodes: u64,
    live_bytes: u64,
    peak_bytes: u64,
    build_alloc_calls: u64,
    bytes_per_node: f64,
    model_ratio: f64,
    allocation_factor: Option<f64>,
    retained_bytes: u64,
    text_bytes_per_node: Option<f64>,
}

#[derive(Deserialize)]
struct TypeSizeOutput {
    name: String,
    bytes: u64,
}

fn parse_memory_output(output: &str) -> Result<(MemorySection, TextMemory), GateError> {
    const TARGET: &str = "memory";
    let json = output
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .find_map(|line| line.trim_start().strip_prefix("MEMORY "))
        .ok_or(GateError::BenchNoOutput {
            target: TARGET,
            expected: "MEMORY <json>",
        })?;
    let parsed: MemoryOutput =
        serde_json::from_str(json.trim()).map_err(|source| GateError::BenchJson {
            target: TARGET,
            source,
        })?;
    if parsed.scenarios.is_empty() {
        return Err(GateError::BenchEmpty { target: TARGET });
    }
    let text_slot_bytes = parsed.text_slot_bytes.or_else(|| {
        parsed
            .size_of
            .iter()
            .find(|entry| entry.name == "TextSlot")
            .map(|entry| entry.bytes)
    });
    let mut text_memory = TextMemory::default();
    let mut benchmarks: Vec<MemoryRecord> = Vec::with_capacity(parsed.scenarios.len());
    for scenario in parsed.scenarios {
        if benchmarks
            .iter()
            .any(|existing| existing.name == scenario.scenario)
        {
            return Err(GateError::BenchDuplicate {
                target: TARGET,
                name: scenario.scenario,
            });
        }
        if scenario.scenario == TEXT_MEMORY_1K_SCENARIO {
            text_memory.per_node_1k = scenario.text_bytes_per_node;
        } else if scenario.scenario == TEXT_MEMORY_5K_SCENARIO {
            text_memory.per_node_5k = scenario.text_bytes_per_node;
        } else if scenario.scenario == TEXT_MEMORY_UNIQUE_1K_SCENARIO {
            text_memory.unique_per_node_1k = scenario.text_bytes_per_node;
        } else if scenario.scenario == TEXT_MEMORY_UNIQUE_5K_SCENARIO {
            text_memory.unique_per_node_5k = scenario.text_bytes_per_node;
        }
        benchmarks.push(MemoryRecord {
            name: scenario.scenario,
            nodes: Some(scenario.nodes),
            live_bytes: Some(scenario.live_bytes),
            peak_bytes: Some(scenario.peak_bytes),
            build_alloc_calls: Some(scenario.build_alloc_calls),
            bytes_per_node: Some(scenario.bytes_per_node),
            model_ratio: Some(scenario.model_ratio),
            allocation_factor: scenario.allocation_factor,
            retained_bytes: Some(scenario.retained_bytes),
        });
    }
    Ok((
        MemorySection {
            build: BaselineBuild::PerfProbe,
            features: probe_features(),
            text_slot_bytes,
            benchmarks,
        },
        text_memory,
    ))
}

#[derive(Deserialize)]
struct GpuGateOutput {
    schema: String,
    adapter: String,
    adapter_name: Option<String>,
    adapter_warp: Option<bool>,
    measured_frames: u32,
    records: Vec<GpuGateRecordOutput>,
}

#[derive(Deserialize)]
struct GpuGateRecordOutput {
    name: String,
    variant: String,
    overdraw: u32,
    instances: Option<u32>,
    draw_calls: Option<u32>,
    coverage_px: u64,
    gpu_ns_p50: Option<u64>,
    gpu_ns_p95: Option<u64>,
    bytes_px: Option<f64>,
    uploaded_bytes: Option<u64>,
    samples: u32,
}

fn parse_gpu_output(output: &str) -> Result<GpuSection, GateError> {
    parse_gpu_output_for(output, None)
}

fn parse_hardware_gpu_output(output: &str) -> Result<GpuSection, GateError> {
    parse_gpu_output_for(output, Some("hardware"))
}

fn parse_gpu_output_for(
    output: &str,
    expected_adapter: Option<&str>,
) -> Result<GpuSection, GateError> {
    const TARGET: &str = "gpu";
    let missing = || GateError::BenchNoOutput {
        target: TARGET,
        expected: "one gpu_gate JSON object",
    };
    let start = output.find('{').ok_or_else(missing)?;
    let end = output.rfind('}').ok_or_else(missing)?;
    if end <= start {
        return Err(missing());
    }
    let parsed: GpuGateOutput =
        serde_json::from_str(&output[start..=end]).map_err(|source| GateError::BenchJson {
            target: TARGET,
            source,
        })?;
    if parsed.schema != GPU_GATE_SCHEMA {
        return Err(GateError::BenchSchema {
            target: TARGET,
            found: parsed.schema,
            expected: GPU_GATE_SCHEMA,
        });
    }
    if parsed.adapter != "hardware" && parsed.adapter != "warp" {
        return Err(GateError::BenchValue {
            target: TARGET,
            field: "adapter",
            value: parsed.adapter,
        });
    }
    if let Some(expected) = expected_adapter
        && parsed.adapter != expected
    {
        return Err(GateError::BenchValue {
            target: TARGET,
            field: "adapter",
            value: parsed.adapter,
        });
    }
    if expected_adapter == Some("hardware") && parsed.adapter_warp != Some(false) {
        return Err(GateError::BenchValue {
            target: TARGET,
            field: "adapter_warp",
            value: format!("{:?}", parsed.adapter_warp),
        });
    }
    let Some(adapter_name) = parsed.adapter_name.filter(|name| !name.trim().is_empty()) else {
        return Err(GateError::RecordGpuAdapterName);
    };
    if parsed.records.is_empty() {
        return Err(GateError::BenchEmpty { target: TARGET });
    }
    let mut fill_sweep: Vec<GpuRecord> = Vec::with_capacity(parsed.records.len());
    for record in &parsed.records {
        if fill_sweep
            .iter()
            .any(|existing| existing.name == record.name)
        {
            return Err(GateError::BenchDuplicate {
                target: TARGET,
                name: record.name.clone(),
            });
        }
        let text_run = record.variant == "text_run" || record.variant == "text_run_uber";
        if text_run {
            if record
                .instances
                .is_none_or(|instances| instances < record.overdraw)
            {
                return Err(GateError::RecordGpuRule {
                    name: record.name.clone(),
                    rule: "text_run instances >= overdraw",
                });
            }
        } else if record.instances != Some(record.overdraw) {
            return Err(GateError::RecordGpuRule {
                name: record.name.clone(),
                rule: "instances == overdraw",
            });
        }
        if record.draw_calls.is_none_or(|draw_calls| draw_calls < 1) {
            return Err(GateError::RecordGpuRule {
                name: record.name.clone(),
                rule: "draw_calls >= 1",
            });
        }
        if record.samples != parsed.measured_frames {
            return Err(GateError::RecordGpuRule {
                name: record.name.clone(),
                rule: "samples == measured_frames",
            });
        }
        fill_sweep.push(GpuRecord {
            name: record.name.clone(),
            overdraw: Some(record.overdraw),
            instances: Some(record.overdraw),
            draw_calls: record.draw_calls,
            coverage_px: Some(record.coverage_px),
            gpu_ns_p50: record.gpu_ns_p50,
            gpu_ns_p95: record.gpu_ns_p95,
            bytes_px: record.bytes_px,
            uploaded_bytes: record.uploaded_bytes,
            samples: Some(record.samples),
        });
    }
    for variant in GPU_VARIANTS {
        if !parsed
            .records
            .iter()
            .any(|record| record.variant == variant)
        {
            return Err(GateError::BenchValue {
                target: TARGET,
                field: "variant",
                value: variant.to_owned(),
            });
        }
    }
    for overdraw in GPU_OVERDRAWS {
        if !parsed
            .records
            .iter()
            .any(|record| record.overdraw == overdraw)
        {
            return Err(GateError::BenchValue {
                target: TARGET,
                field: "overdraw",
                value: overdraw.to_string(),
            });
        }
    }
    Ok(GpuSection {
        build: if parsed.adapter == "warp" {
            BaselineBuild::Warp
        } else {
            BaselineBuild::PerfProbe
        },
        features: probe_features(),
        adapter: Some(parsed.adapter),
        adapter_name: Some(adapter_name),
        measured_frames: Some(parsed.measured_frames),
        fill_sweep,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Metric {
    P50Ns,
    P95Ns,
    P99Ns,
    GpuNsP50,
    GpuNsP95,
    LiveBytes,
    ModelRatio,
    Allocations,
}

impl Metric {
    fn label(self) -> &'static str {
        match self {
            Self::P50Ns => "p50",
            Self::P95Ns => "p95",
            Self::P99Ns => "p99",
            Self::GpuNsP50 => "gpu p50",
            Self::GpuNsP95 => "gpu p95",
            Self::LiveBytes => "live bytes",
            Self::ModelRatio => "model ratio",
            Self::Allocations => "allocs",
        }
    }

    fn accepts(self, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        if matches!(self, Self::Allocations) {
            value >= 0.0
        } else {
            value > 0.0
        }
    }

    fn format(self, value: f64) -> String {
        match self {
            Self::P50Ns | Self::P95Ns | Self::P99Ns | Self::GpuNsP50 | Self::GpuNsP95 => {
                format_duration_ns(value)
            }
            Self::LiveBytes => format_bytes(value),
            Self::ModelRatio | Self::Allocations => format!("{value:.3}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ComparisonVerdict {
    Pass,
    Improved,
    Explain,
    Fail,
}

impl ComparisonVerdict {
    fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Improved => "IMPROVED",
            Self::Explain => "EXPLAIN",
            Self::Fail => "FAIL",
        }
    }
}

struct ComparisonRow {
    section: &'static str,
    name: String,
    metric: Metric,
    samples: Option<u32>,
    sample_floor: u32,
    baseline: f64,
    measured: f64,
    change_percent: Option<f64>,
    verdict: ComparisonVerdict,
    downgraded: bool,
}

struct AbsoluteRow {
    name: &'static str,
    metric: &'static str,
    measured: f64,
    limit: f64,
    verdict: ComparisonVerdict,
}

impl AbsoluteRow {
    fn format_value(metric: &str, value: f64) -> String {
        match metric {
            "slope" => format!("{value:.4} ns/node"),
            "paint_scanned" | "fanout" | "epochs" | "scanned" => format!("{value:.0}"),
            "complete" | "growth" => format!("{value:.2}%"),
            "bytes_per_node" => format!("{value:.1} B/node"),
            "text_slot" | "upload" => format_bytes(value),
            _ => format_duration_ns(value),
        }
    }

    fn render(&self) -> String {
        format!(
            "  {:<8} [{:<9}] {:<34} {:<13} {} (limit {})",
            self.verdict.label(),
            ABSOLUTE_SECTION,
            self.name,
            self.metric,
            Self::format_value(self.metric, self.measured),
            Self::format_value(self.metric, self.limit)
        )
    }
}

struct PendingRow {
    section: &'static str,
    name: String,
    metric: Metric,
    measured: Option<f64>,
}

struct StaticMismatch {
    section: &'static str,
    name: String,
    field: &'static str,
    recorded: String,
    measured: String,
}

struct FrameClassMismatch {
    section: &'static str,
    name: String,
    recorded: Option<String>,
    measured: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OverheadRow {
    anchor_ns: f64,
    probe_ns: f64,
    change_percent: f64,
    pairs: u32,
    minimum_percent: f64,
    maximum_percent: f64,
    standard_error_percent: f64,
    elapsed: Duration,
}

impl OverheadRow {
    fn failed(self) -> bool {
        self.change_percent.abs() > PROBE_OVERHEAD_PERCENT
    }

    fn verdict(self) -> ComparisonVerdict {
        if self.failed() {
            ComparisonVerdict::Fail
        } else {
            ComparisonVerdict::Pass
        }
    }

    fn render(self) -> String {
        format!(
            "  {:<8} probe overhead [{} {} pairs] {} -> {} ({:+.2}%), range {:+.2}%..{:+.2}%, standard error {:.2}%, sampled in {}, limit +/-{PROBE_OVERHEAD_PERCENT:.0}%",
            self.verdict().label(),
            OVERHEAD_BENCHMARK,
            self.pairs,
            format_duration_ns(self.anchor_ns),
            format_duration_ns(self.probe_ns),
            self.change_percent,
            self.minimum_percent,
            self.maximum_percent,
            self.standard_error_percent,
            format_elapsed(self.elapsed)
        )
    }
}

#[derive(Default)]
struct ComparisonReport {
    rows: Vec<ComparisonRow>,
    absolute: Vec<AbsoluteRow>,
    absolute_missing: Vec<&'static str>,
    stage_notes: Vec<String>,
    unrecorded: Vec<PendingRow>,
    missing: Vec<PendingRow>,
    invalid: Vec<PendingRow>,
    unbaselined: Vec<(&'static str, String)>,
    empty_sections: Vec<&'static str>,
    adapter_mismatch: Option<(String, String)>,
    static_mismatches: Vec<StaticMismatch>,
    frame_class_mismatches: Vec<FrameClassMismatch>,
    missing_startup: Vec<&'static str>,
    missing_overhead: bool,
    overhead: Option<OverheadRow>,
}

impl ComparisonReport {
    fn failures(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.verdict == ComparisonVerdict::Fail)
            .count()
            + self
                .absolute
                .iter()
                .filter(|row| row.verdict == ComparisonVerdict::Fail)
                .count()
            + self.absolute_missing.len()
            + self.unrecorded.len()
            + self.missing.len()
            + self.invalid.len()
            + self.empty_sections.len()
            + usize::from(self.adapter_mismatch.is_some())
            + self.static_mismatches.len()
            + self.frame_class_mismatches.len()
            + self.missing_startup.len()
            + usize::from(self.missing_overhead)
            + self.overhead.iter().filter(|row| row.failed()).count()
    }

    fn explanations(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.verdict == ComparisonVerdict::Explain)
            .count()
    }

    fn low_sample_rows(&self) -> usize {
        self.rows.iter().filter(|row| row.downgraded).count()
    }

    fn render(&self, output: &Output, path: &Path, meta: &BaselineMeta) {
        output.line(
            StreamKind::Stdout,
            &format!("== perf baseline: {} ==", path.display()),
        );
        let device = meta.device.as_deref().unwrap_or("not recorded");
        let commit = meta.commit.as_deref().unwrap_or("not recorded");
        let timestamp = meta.timestamp.as_deref().unwrap_or("not recorded");
        output.line(
            StreamKind::Stdout,
            &format!("   recorded: commit {commit}, device {device}, timestamp {timestamp}"),
        );
        output.line(
            StreamKind::Stdout,
            "   sections: criterion (no-feature anchor) + criterion_probe (perf-probe) + scenes + memory (live bytes, model ratio) + gpu (adapter name, gpu_ns_p50/p95) + startup",
        );
        for row in &self.rows {
            let samples = row
                .samples
                .map_or_else(String::new, |samples| format!(", n={samples}"));
            let downgraded = if row.downgraded {
                format!(" (n<{}: explain only)", row.sample_floor)
            } else {
                String::new()
            };
            let change = row.change_percent.map_or_else(
                || "baseline 0".to_owned(),
                |change_percent| format!("{change_percent:+.2}%"),
            );
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  {:<8} [{:<9}] {:<34} {:<10} {} -> {} ({change}{samples}){downgraded}",
                    row.verdict.label(),
                    row.section,
                    row.name,
                    row.metric.label(),
                    row.metric.format(row.baseline),
                    row.metric.format(row.measured)
                ),
            );
        }
        for row in &self.absolute {
            output.line(StreamKind::Stdout, &row.render());
        }
        for name in &self.absolute_missing {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     [{ABSOLUTE_SECTION:<9}] {name:<34} p50           the scene row is missing from this run"
                ),
            );
        }
        for note in &self.stage_notes {
            output.line(
                StreamKind::Stdout,
                &format!("  NOTE     [{ABSOLUTE_SECTION:<9}] {note}"),
            );
        }
        for row in &self.unrecorded {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     [{:<9}] {:<34} {:<10} the baseline has no recorded value; measured {}",
                    row.section,
                    row.name,
                    row.metric.label(),
                    row.measured
                        .map_or_else(|| "not measured".to_owned(), |value| row.metric.format(value))
                ),
            );
        }
        for row in &self.missing {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     [{:<9}] {:<34} {:<10} recorded in the baseline but missing from this run",
                    row.section,
                    row.name,
                    row.metric.label()
                ),
            );
        }
        for row in &self.invalid {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     [{:<9}] {:<34} {:<10} a baseline or measured value is not positive: {}",
                    row.section,
                    row.name,
                    row.metric.label(),
                    row.measured
                        .map_or_else(|| "not measured".to_owned(), |value| row.metric.format(value))
                ),
            );
        }
        for mismatch in &self.static_mismatches {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     [{:<9}] {:<34} {:<10} static value changed: recorded {}, measured {}",
                    mismatch.section, mismatch.name, mismatch.field, mismatch.recorded, mismatch.measured
                ),
            );
        }
        for mismatch in &self.frame_class_mismatches {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     [{:<9}] {:<34} {:<10} frame class changed: recorded {:?}, measured {:?}",
                    mismatch.section,
                    mismatch.name,
                    "frame_class",
                    mismatch.recorded,
                    mismatch.measured
                ),
            );
        }
        for (section, name) in &self.unbaselined {
            output.line(
                StreamKind::Stdout,
                &format!("  NOTE     [{section:<9}] {name}: measured but not in the baseline"),
            );
        }
        for section in &self.empty_sections {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     section `{section}` is empty in the baseline; nothing was recorded for it"
                ),
            );
        }
        if let Some((recorded, measured)) = &self.adapter_mismatch {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     gpu adapter: baseline `{recorded}` but this run measured `{measured}`; the runs are not comparable"
                ),
            );
        }
        if !self.missing_startup.is_empty() {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     startup: the baseline is missing {:?}; record it with `cargo run -p xtask -- gates --platform win --scope ui_core --step startup --record`",
                    self.missing_startup
                ),
            );
        }
        if self.missing_overhead {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "  FAIL     probe overhead: the dedicated sampling produced no anchor/probe pair for {OVERHEAD_BENCHMARK}"
                ),
            );
        }
        if let Some(overhead) = &self.overhead {
            output.line(StreamKind::Stdout, &overhead.render());
        }
        if !self.empty_sections.is_empty() || !self.missing_startup.is_empty() {
            output.line(
                StreamKind::Stdout,
                "   record with `cargo run -p xtask -- gates --platform win --scope ui_core --step bench --record` and `--step startup --record`",
            );
        }
        output.line(
            StreamKind::Stdout,
            &format!(
                "   compared {} metrics; {} over the explanation budget, {} gate failures, {} rows below their sample floor (explain only), {} measured names without a baseline entry",
                self.rows.len(),
                self.explanations(),
                self.failures(),
                self.low_sample_rows(),
                self.unbaselined.len()
            ),
        );
    }

    fn gate_result(
        &self,
        platform: Platform,
        path: &Path,
        elapsed: std::time::Duration,
    ) -> GateResult {
        GateResult {
            platform,
            label: "baseline(perf)".to_owned(),
            command: format!("compare {}", path.display()),
            exit_code: Some(if self.failures() == 0 { 0 } else { 1 }),
            elapsed,
        }
    }
}

fn absolute_scene_p50(measured: &MeasuredData, name: &str) -> Option<f64> {
    measured
        .scenes
        .iter()
        .find(|record| record.name == name)
        .and_then(|record| record.p50_ns)
}

fn absolute_scene_p95(measured: &MeasuredData, name: &str) -> Option<f64> {
    measured
        .scenes
        .iter()
        .find(|record| record.name == name)
        .and_then(|record| record.p95_ns)
}

fn absolute_observation<'a>(
    measured: &'a MeasuredData,
    name: &str,
) -> Option<&'a SceneObservation> {
    measured
        .observations
        .iter()
        .find(|observation| observation.name == name)
}

fn absolute_verdict(measured: f64, limit: f64) -> ComparisonVerdict {
    if measured <= limit {
        ComparisonVerdict::Pass
    } else {
        ComparisonVerdict::Fail
    }
}

fn absolute_at_least(measured: f64, limit: f64) -> ComparisonVerdict {
    if measured >= limit {
        ComparisonVerdict::Pass
    } else {
        ComparisonVerdict::Fail
    }
}

fn absolute_equal(measured: f64, expected: f64) -> ComparisonVerdict {
    if (measured - expected).abs() < 0.5 {
        ComparisonVerdict::Pass
    } else {
        ComparisonVerdict::Fail
    }
}

fn push_absolute(
    report: &mut ComparisonReport,
    name: &'static str,
    metric: &'static str,
    measured: f64,
    limit: f64,
    verdict: ComparisonVerdict,
) {
    report.absolute.push(AbsoluteRow {
        name,
        metric,
        measured,
        limit,
        verdict,
    });
}

fn push_absolute_p50(
    report: &mut ComparisonReport,
    measured: &MeasuredData,
    name: &'static str,
    limit: f64,
) {
    match absolute_scene_p50(measured, name) {
        Some(p50) => push_absolute(
            report,
            name,
            "p50",
            p50,
            limit,
            absolute_verdict(p50, limit),
        ),
        None => report.absolute_missing.push(name),
    }
}

const E17_GATE_ROWS: [(&str, &str, &str, &str, &str); 2] = [
    (
        E17A_SCENE_NAME,
        "E17a p50",
        "E17a fanout",
        "E17a epochs",
        "E17a scanned",
    ),
    (
        E17B_SCENE_NAME,
        "E17b p50",
        "E17b fanout",
        "E17b epochs",
        "E17b scanned",
    ),
];

fn absolute_gates(measured: &MeasuredData, report: &mut ComparisonReport) {
    for (index, name) in E1_SCENE_NAMES.iter().enumerate() {
        match absolute_scene_p50(measured, name) {
            Some(p50) => {
                let limit = E1_P50_LIMIT_NS[index];
                push_absolute(
                    report,
                    name,
                    "p50",
                    p50,
                    limit,
                    absolute_verdict(p50, limit),
                );
            }
            None => report.absolute_missing.push(name),
        }
        let scanned = absolute_observation(measured, name)
            .and_then(|observation| observation.paint.scanned.map(|scanned| scanned as f64));
        match scanned {
            Some(scanned) => {
                let limit = E1_PAINT_SCANNED_PER_DIRTY * E1_DIRTY_NODES;
                push_absolute(
                    report,
                    name,
                    "paint_scanned",
                    scanned,
                    limit,
                    absolute_verdict(scanned, limit),
                );
            }
            None => report.stage_notes.push(format!(
                "{name}: paint_scanned is not exported by this run, so the <=2x dirty gate can only NOTE the missing exit"
            )),
        }
    }
    match (
        absolute_scene_p50(measured, E1_SCENE_NAMES[0]),
        absolute_scene_p50(measured, E1_SCENE_NAMES[2]),
    ) {
        (Some(first), Some(last)) => {
            let slope = (last - first) / E1_SLOPE_NODE_SPAN;
            push_absolute(
                report,
                "E1 slope (1k->50k)",
                "slope",
                slope,
                E1_SLOPE_LIMIT_NS_PER_NODE,
                absolute_verdict(slope, E1_SLOPE_LIMIT_NS_PER_NODE),
            );
        }
        _ => report.absolute_missing.push("E1 slope (1k->50k)"),
    }
    push_absolute_p50(report, measured, E5_SCENE_NAME, E5_P50_LIMIT_NS);
    if let Some(observation) = absolute_observation(measured, E5_SCENE_NAME) {
        let scanned = observation
            .paint
            .scanned
            .map_or_else(|| "null".to_owned(), |value| value.to_string());
        let emitted = observation
            .paint
            .emitted
            .map_or_else(|| "null".to_owned(), |value| value.to_string());
        report.stage_notes.push(format!(
            "{E5_SCENE_NAME}: paint_scanned={scanned} emitted={emitted} (the scroll scene exports no dirty count, so this row is a NOTE)"
        ));
    }
    push_absolute_p50(report, measured, E7_SCENE_NAME, E7_P50_LIMIT_NS);
    push_absolute_p50(report, measured, E8A_SCENE_NAME, E8A_P50_LIMIT_NS);
    push_absolute_p50(report, measured, E8B_SCENE_NAME, E8B_P50_LIMIT_NS);
    match absolute_scene_p50(measured, E4B_SCENE_NAME) {
        Some(p50) => push_absolute(
            report,
            E4B_SCENE_NAME,
            "p50",
            p50,
            E4B_P50_LIMIT_NS,
            absolute_verdict(p50, E4B_P50_LIMIT_NS),
        ),
        None => report.absolute_missing.push(E4B_SCENE_NAME),
    }
    match absolute_observation(measured, E4B_SCENE_NAME).and_then(|observation| {
        observation
            .counters
            .complete
            .map(|complete| complete as f64)
    }) {
        Some(complete) => push_absolute(
            report,
            "E4b text completeness",
            "complete",
            complete,
            E4B_MIN_COMPLETE_PERCENT,
            absolute_at_least(complete, E4B_MIN_COMPLETE_PERCENT),
        ),
        None => report.absolute_missing.push("E4b text completeness"),
    }
    push_absolute_p50(report, measured, E4C_SCENE_NAME, E4C_P50_LIMIT_NS);
    match absolute_scene_p95(measured, S4_SCENE_NAME) {
        Some(p95) => push_absolute(
            report,
            S4_SCENE_NAME,
            "p95",
            p95,
            S4_P95_LIMIT_NS,
            absolute_verdict(p95, S4_P95_LIMIT_NS),
        ),
        None => report.absolute_missing.push(S4_SCENE_NAME),
    }
    let e17_limit = absolute_scene_p50(measured, E8B_SCENE_NAME).map(|p50| p50 * E17_P50_FACTOR);
    for (scene, p50_row, fanout_row, epochs_row, scanned_row) in E17_GATE_ROWS {
        match (absolute_scene_p50(measured, scene), e17_limit) {
            (Some(p50), Some(limit)) => {
                push_absolute(
                    report,
                    p50_row,
                    "p50",
                    p50,
                    limit,
                    absolute_verdict(p50, limit),
                );
            }
            _ => report.absolute_missing.push(p50_row),
        }
        let observation = absolute_observation(measured, scene);
        let counters = [
            (
                "fanout",
                E17_FANOUT,
                fanout_row,
                observation.and_then(|observation| observation.counters.fanout),
            ),
            (
                "epochs",
                E17_EPOCHS,
                epochs_row,
                observation.and_then(|observation| observation.counters.epochs),
            ),
            (
                "scanned",
                E17_SCANNED,
                scanned_row,
                observation.and_then(|observation| observation.paint.scanned),
            ),
        ];
        for (metric, expected, row, value) in counters {
            match value {
                Some(value) => {
                    let value = value as f64;
                    push_absolute(
                        report,
                        row,
                        metric,
                        value,
                        expected,
                        absolute_equal(value, expected),
                    );
                }
                None => report.absolute_missing.push(row),
            }
        }
    }
    if e17_limit.is_some() {
        report.stage_notes.push(format!(
            "E17 gate: both fanout rows are judged against the measured E8b p50 x {E17_P50_FACTOR} (AD-016 takes the worse of the in-place rebuild and the real page eviction), and each row must keep fanout == {E17_FANOUT:.0}, epochs == {E17_EPOCHS:.0} and scanned == {E17_SCANNED:.0}"
        ));
    }
    match absolute_scene_p50(measured, E10_SCENE_NAME) {
        Some(p50) => {
            push_absolute(
                report,
                E10_SCENE_NAME,
                "p50",
                p50,
                E10_P50_LIMIT_NS,
                absolute_verdict(p50, E10_P50_LIMIT_NS),
            );
            report.stage_notes.push(format!(
                "{E10_SCENE_NAME}: measured p50 {} against the AD-024 hard gate <= {}; {E10_STAGE_NOTE}",
                format_duration_ns(p50),
                format_duration_ns(E10_P50_LIMIT_NS)
            ));
        }
        None => {
            report.absolute_missing.push(E10_SCENE_NAME);
            report.stage_notes.push(format!(
                "{E10_SCENE_NAME}: the row is missing from this run, so the AD-024 absolute gate has no measurement; {E10_STAGE_NOTE}"
            ));
        }
    }
    for scene in S3B_HEADLESS_PROBE_SCENES {
        let Some(record) = measured.scenes.iter().find(|record| record.name == scene) else {
            report.stage_notes.push(format!(
                "{scene}: the headless T composition probe row is missing from this run; it is no longer the S3b conclusion gate, so this is a NOTE only; {S3B_STAGE_NOTE}"
            ));
            continue;
        };
        let observation = measured
            .observations
            .iter()
            .find(|observation| observation.name == scene);
        report.stage_notes.push(format!(
            "{scene}: headless T composition probe (no renderer, no present) T p95 {} / frame p50 {} (n={}, application p95 {}): this row only splits T into its segments and is NOT adjudicated as the S3b conclusion gate, which reads the real S3 rows' `input_submit_ns`; {S3B_STAGE_NOTE}",
            observation
                .and_then(|observation| observation.counters.input_submit_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            record
                .p50_ns
                .map_or_else(|| "n/a".to_owned(), format_duration_ns),
            record
                .samples
                .map_or_else(|| "n/a".to_owned(), |samples| samples.to_string()),
            observation
                .and_then(|observation| observation.counters.input_action_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
        ));
    }
    let s3_rows: Vec<&BenchmarkRecord> = measured
        .scenes
        .iter()
        .filter(|record| record.name.starts_with(S3_SCENE_PREFIX))
        .collect();
    let s3_observation = |name: &str| {
        measured
            .observations
            .iter()
            .find(|observation| observation.name == name)
    };
    let mut s3_missing: Vec<&'static str> = Vec::new();
    let mut adjudicated = 0usize;
    for scene in [S3_MOVE_60HZ_SCENE, S3_CLICK_60HZ_SCENE] {
        let Some(record) = s3_rows.iter().find(|record| record.name == scene) else {
            s3_missing.push(scene);
            continue;
        };
        let observation = s3_observation(scene);
        let Some(period_ns) = observation.and_then(|observation| observation.counters.period_ns)
        else {
            report.absolute_missing.push(scene);
            report.stage_notes.push(format!(
                "{scene}: the S3 row does not export `period_ns`, so the measured-period p95/p99 gates have no measurement; {S3_STAGE_NOTE}"
            ));
            continue;
        };
        let period = period_ns as f64;
        adjudicated = adjudicated.saturating_add(1);
        let Some(p95) = record.p95_ns else {
            report.absolute_missing.push(scene);
            continue;
        };
        push_absolute(
            report,
            scene,
            "p95",
            p95,
            period,
            absolute_verdict(p95, period),
        );
        match record.p99_ns {
            Some(p99) => push_absolute(
                report,
                scene,
                "p99",
                p99,
                period * 2.0,
                absolute_verdict(p99, period * 2.0),
            ),
            None => report.absolute_missing.push(scene),
        }
        match record.samples.map(f64::from) {
            Some(samples) => push_absolute(
                report,
                scene,
                "samples",
                samples,
                S3_MIN_SAMPLES,
                absolute_at_least(samples, S3_MIN_SAMPLES),
            ),
            None => report.absolute_missing.push(scene),
        }
        match observation.and_then(|observation| observation.counters.input_submit_ns) {
            Some(t_p95) => push_absolute(
                report,
                scene,
                "input_submit",
                t_p95 as f64,
                S3B_P95_LIMIT_NS,
                absolute_verdict(t_p95 as f64, S3B_P95_LIMIT_NS),
            ),
            None => report.absolute_missing.push(scene),
        }
        match observation.and_then(|observation| observation.counters.residual_ns) {
            Some(residual) => push_absolute(
                report,
                scene,
                "residual",
                residual as f64,
                S3_RESIDUAL_LIMIT_NS,
                absolute_verdict(residual as f64, S3_RESIDUAL_LIMIT_NS),
            ),
            None => report.absolute_missing.push(scene),
        }
        report.stage_notes.push(format!(
            "{scene}: measured S3 p50 {} / p95 {} / p99 {} / residual p95 {} / T p95 {} / application p95 {} over {} injected input frames against the measured-period gate p95 <= {} and p99 <= {}; {S3B_STAGE_NOTE}; {S3_STAGE_NOTE}",
            record
                .p50_ns
                .map_or_else(|| "n/a".to_owned(), format_duration_ns),
            format_duration_ns(p95),
            record
                .p99_ns
                .map_or_else(|| "n/a".to_owned(), format_duration_ns),
            observation
                .and_then(|observation| observation.counters.residual_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            observation
                .and_then(|observation| observation.counters.input_submit_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            observation
                .and_then(|observation| observation.counters.input_action_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            record
                .samples
                .map_or_else(|| "n/a".to_owned(), |samples| samples.to_string()),
            format_duration_ns(period),
            format_duration_ns(period * 2.0),
        ));
    }
    let mut s3_120_missing: Vec<&'static str> = Vec::new();
    for (scene, s3b_row) in [
        (S3_MOVE_120HZ_SCENE, S3B_MOVE_120HZ_SCENE),
        (S3_CLICK_120HZ_SCENE, S3B_CLICK_120HZ_SCENE),
    ] {
        let Some(record) = s3_rows.iter().find(|record| record.name == scene) else {
            s3_120_missing.push(scene);
            continue;
        };
        let observation = s3_observation(scene);
        let Some(period_ns) = observation.and_then(|observation| observation.counters.period_ns)
        else {
            report.absolute_missing.push(scene);
            report.stage_notes.push(format!(
                "{scene}: the 120 Hz S3 row does not export `period_ns`, so the measured-period p99 gate has no measurement; {S3_STAGE_NOTE}"
            ));
            continue;
        };
        let Some(p95) = record.p95_ns else {
            report.absolute_missing.push(scene);
            continue;
        };
        push_absolute(
            report,
            scene,
            "p95",
            p95,
            S3_120HZ_P95_LIMIT_NS,
            absolute_verdict(p95, S3_120HZ_P95_LIMIT_NS),
        );
        match record.p99_ns {
            Some(p99) => push_absolute(
                report,
                scene,
                "p99",
                p99,
                period_ns as f64 * 2.0,
                absolute_verdict(p99, period_ns as f64 * 2.0),
            ),
            None => report.absolute_missing.push(scene),
        }
        match record.samples.map(f64::from) {
            Some(samples) => push_absolute(
                report,
                scene,
                "samples",
                samples,
                S3_MIN_SAMPLES,
                absolute_at_least(samples, S3_MIN_SAMPLES),
            ),
            None => report.absolute_missing.push(scene),
        }
        match observation.and_then(|observation| observation.counters.input_submit_ns) {
            Some(t_p95) => push_absolute(
                report,
                s3b_row,
                "input_submit",
                t_p95 as f64,
                S3B_120HZ_P95_LIMIT_NS,
                absolute_verdict(t_p95 as f64, S3B_120HZ_P95_LIMIT_NS),
            ),
            None => report.absolute_missing.push(s3b_row),
        }
        match observation.and_then(|observation| observation.counters.residual_ns) {
            Some(residual) => push_absolute(
                report,
                scene,
                "residual",
                residual as f64,
                S3_RESIDUAL_LIMIT_NS,
                absolute_verdict(residual as f64, S3_RESIDUAL_LIMIT_NS),
            ),
            None => report.absolute_missing.push(scene),
        }
        report.stage_notes.push(format!(
            "{scene}: measured 120 Hz S3 p50 {} / p95 {} / p99 {} / residual p95 {} / T p95 {} / application p95 {} over {} injected input frames; S3 gate p95 <= {} and p99 <= 2x measured period {}, S3b gate `{s3b_row}` input_submit p95 <= {}; {S3_STAGE_NOTE}",
            record
                .p50_ns
                .map_or_else(|| "n/a".to_owned(), format_duration_ns),
            format_duration_ns(p95),
            record
                .p99_ns
                .map_or_else(|| "n/a".to_owned(), format_duration_ns),
            observation
                .and_then(|observation| observation.counters.residual_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            observation
                .and_then(|observation| observation.counters.input_submit_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            observation
                .and_then(|observation| observation.counters.input_action_ns)
                .map_or_else(|| "n/a".to_owned(), |value| format_duration_ns(value as f64)),
            record
                .samples
                .map_or_else(|| "n/a".to_owned(), |samples| samples.to_string()),
            format_duration_ns(S3_120HZ_P95_LIMIT_NS),
            format_duration_ns(period_ns as f64 * 2.0),
            format_duration_ns(S3B_120HZ_P95_LIMIT_NS),
        ));
    }
    if let Some(skip) = measured.s3_120_skip.as_deref() {
        report.stage_notes.push(format!(
            "S3/S3b 120 Hz: {skip}；120 Hz 验收行不产出、不判失败，也不冒充通过（需要 120 Hz 面板与 --refresh 120 实测周期在 110..=130 Hz）；{S3_STAGE_NOTE}"
        ));
    } else if !s3_120_missing.is_empty() {
        if let Some(skip) = measured.s3_skip.as_deref() {
            report.stage_notes.push(format!(
                "S3/S3b 120 Hz: {skip}；没有真实 present 路径时 120 Hz 行同样不产出、不判失败，也不冒充通过；{S3_STAGE_NOTE}"
            ));
        } else {
            for scene in &s3_120_missing {
                report.absolute_missing.push(scene);
            }
            report.stage_notes.push(format!(
                "S3/S3b 120 Hz: 没有 `SKIP 120HZ` 但 120 Hz 行（{}）缺失：这是硬失败，120 Hz 门禁不得当作通过；{S3_STAGE_NOTE}",
                s3_120_missing
                    .iter()
                    .map(|scene| (*scene).to_owned())
                    .collect::<Vec<_>>()
                    .join(" / ")
            ));
        }
    }
    if !s3_missing.is_empty() {
        let missing = s3_missing
            .iter()
            .map(|scene| (*scene).to_owned())
            .collect::<Vec<_>>()
            .join(" / ");
        let has_120hz = s3_rows.iter().any(|record| {
            record.name == S3_MOVE_120HZ_SCENE || record.name == S3_CLICK_120HZ_SCENE
        });
        match measured.s3_skip.as_deref() {
            Some(skip) => report.stage_notes.push(format!(
                "S3: {skip}；本机没有真实 present 路径，60 Hz 验收行（{missing}）缺失只作 NOTE，绝不算通过；{S3_STAGE_NOTE}"
            )),
            None if has_120hz => report.stage_notes.push(format!(
                "S3: the panel rows are 120 Hz, so the 60 Hz acceptance rows ({missing}) are absent; the 120 Hz rows are adjudicated above at p95 <= {} / S3b input_submit <= {}, and their absence is covered by `SKIP 120HZ`; a 60 Hz row cannot be produced on a 120 Hz-only panel, so this is a NOTE only; {S3_STAGE_NOTE}",
                format_duration_ns(S3_120HZ_P95_LIMIT_NS),
                format_duration_ns(S3B_120HZ_P95_LIMIT_NS),
            )),
            None => {
                for scene in &s3_missing {
                    report.absolute_missing.push(scene);
                }
                report.stage_notes.push(format!(
                    "S3: no `SKIP S3` was printed and the 60 Hz acceptance rows ({missing}) are missing, so this run has no end-to-end S3 measurement: a missing row is a hard failure, never a pass (the bench must print `SKIP S3` when the real present path is unavailable); {S3_STAGE_NOTE}"
                ));
            }
        }
        if adjudicated == 0 && measured.s3_skip.is_some() && !s3_rows.is_empty() {
            report.stage_notes.push(
                "S3: the run printed `SKIP S3` but also emitted S3 rows; only the rows with a `period_ns` are adjudicated above"
                    .to_owned(),
            );
        }
    }
    match measured.memory.text_slot_bytes {
        Some(bytes) => {
            let bytes = bytes as f64;
            push_absolute(
                report,
                "TextSlot",
                "text_slot",
                bytes,
                TEXT_SLOT_LIMIT_BYTES,
                absolute_verdict(bytes, TEXT_SLOT_LIMIT_BYTES),
            );
        }
        None => report.absolute_missing.push("TextSlot size"),
    }
    match (
        measured.text_memory.per_node_1k,
        measured.text_memory.per_node_5k,
    ) {
        (Some(one), Some(five)) => {
            let growth = if one > 0.0 {
                ((five - one) / one * 100.0).abs()
            } else {
                0.0
            };
            report.stage_notes.push(format!(
                "text memory (observation, budget NOT enforced): {one:.1} B/node at 1k and {five:.1} B/node at 5k (|growth| {growth:.1}%) against the design 0.6 KiB = {TEXT_MEMORY_LIMIT_BYTES_PER_NODE:.1} B and {TEXT_MEMORY_GROWTH_LIMIT_PERCENT:.0}% growth; the global counting allocator attributes the per-App text pipeline and shared caches to the nodes, so this metric cannot isolate the node-owned text objects the budget names. The mount-only control in the same bench records the node structures themselves; a hard text-memory gate needs a per-category allocation or text-cache-bytes exit (P2a observability gap)"
            ));
            if let (Some(unique_one), Some(unique_five)) = (
                measured.text_memory.unique_per_node_1k,
                measured.text_memory.unique_per_node_5k,
            ) {
                report.stage_notes.push(format!(
                    "text memory (unique text, observation only): {unique_one:.1} B/node at 1k and {unique_five:.1} B/node at 5k; unique strings own a per-node layout outside the shared cache budget"
                ));
            }
        }
        _ => report.stage_notes.push(
            "text memory: the memory bench did not export the text scenarios, so this run has no text-memory measurement".to_owned(),
        ),    }
    let uploads = measured
        .scenes
        .iter()
        .filter_map(|record| {
            record
                .uploaded_bytes
                .map(|bytes| (record.name.as_str(), bytes))
        })
        .collect::<Vec<_>>();
    match uploads.iter().map(|(_, bytes)| *bytes).max() {
        Some(max) => {
            let measured_on = uploads
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            report.stage_notes.push(format!(
                "upload: {max} B measured on SCENE rows {measured_on}"
            ));
            push_absolute(
                report,
                "frame upload",
                "upload",
                max as f64,
                UPLOAD_LIMIT_BYTES,
                absolute_verdict(max as f64, UPLOAD_LIMIT_BYTES),
            );
        }
        None => report.stage_notes.push(
            "upload: no SCENE row exported uploaded_bytes in this run (the timing scenes run without a renderer), so the P2b <=0.8 MB upload budget has no measured exit here and stays a NOTE; the E8b_upload_warp 1k/2k WARP offscreen rows own the upload probe".to_owned(),
        ),
    }
    glyph_upload_gates(measured, report);
}

fn glyph_upload_gates(measured: &MeasuredData, report: &mut ComparisonReport) {
    for probe in GLYPH_UPLOAD_PROBES {
        let Some(record) = measured
            .scenes
            .iter()
            .find(|record| record.name == probe.scene)
        else {
            report.absolute_missing.push(probe.row);
            continue;
        };
        let Some(observation) = measured
            .observations
            .iter()
            .find(|observation| observation.name == probe.scene)
        else {
            report.absolute_missing.push(probe.row);
            continue;
        };
        let counters = observation.counters;
        let (Some(instances), Some(runs), Some(quads)) = (
            counters.instances,
            counters.glyph_runs,
            counters.glyph_quads,
        ) else {
            report.absolute_missing.push(probe.row);
            continue;
        };
        report.stage_notes.push(format!(
            "glyph upload: {} instances={instances} runs={runs} quads={quads} quad_bytes={:?} geometry={:?} upload={:?}",
            probe.scene, counters.glyph_quad_bytes, counters.geometry_bytes, record.uploaded_bytes
        ));
        push_absolute(
            report,
            probe.row,
            "instances",
            instances as f64,
            runs as f64,
            absolute_equal(instances as f64, runs as f64),
        );
        push_absolute(
            report,
            probe.row,
            "runs",
            runs as f64,
            probe.runs,
            absolute_equal(runs as f64, probe.runs),
        );
        push_absolute(
            report,
            probe.row,
            "quads",
            quads as f64,
            probe.quads,
            absolute_equal(quads as f64, probe.quads),
        );
        match counters.glyph_quad_bytes {
            Some(bytes) => {
                let stride = bytes as f64 / quads.max(1) as f64;
                push_absolute(
                    report,
                    probe.row,
                    "quad B",
                    stride,
                    GLYPH_QUAD_BYTES,
                    absolute_equal(stride, GLYPH_QUAD_BYTES),
                );
            }
            None => report.absolute_missing.push(probe.row),
        }
        match (record.uploaded_bytes, counters.geometry_bytes) {
            (Some(upload), Some(geometry)) => {
                let expected = runs as f64 * GLYPH_RUN_BYTES
                    + quads as f64 * GLYPH_QUAD_BYTES
                    + geometry as f64;
                push_absolute(
                    report,
                    probe.row,
                    "upload",
                    upload as f64,
                    expected,
                    absolute_equal(upload as f64, expected),
                );
            }
            _ => report.absolute_missing.push(probe.row),
        }
    }
    e15_hardware_gate(measured, report);
    multi_window_absolute_gates(measured, report);
}

fn e15_hardware_gate(measured: &MeasuredData, report: &mut ComparisonReport) {
    let Some(gpu) = measured.gpu_hardware.as_ref() else {
        match measured.e15_hw_skip.as_deref() {
            Some(skip) => report.stage_notes.push(format!(
                "E15 hardware: {skip}；没有非 WARP hardware GPU 或没有 D3D12 timestamp，E15-HW 只登记 SKIP、不判失败也不冒充通过；WARP 的相对门禁仍由 gpu_gate --warp 负责"
            )),
            None => report.stage_notes.push(
                "E15 hardware: 本次运行没有 hardware gpu_gate 记录也没有 `SKIP E15-HW`，E15 hardware 绝对门禁没有测量（NOTE，不算通过）".to_owned(),
            ),
        }
        return;
    };
    let mut worst: Option<(&str, f64)> = None;
    let mut missing = 0usize;
    for record in &gpu.fill_sweep {
        match record.gpu_ns_p95 {
            Some(p95) => {
                if worst.is_none_or(|(_, previous)| (p95 as f64) > previous) {
                    worst = Some((record.name.as_str(), p95 as f64));
                }
            }
            None => missing = missing.saturating_add(1),
        }
    }
    let Some((worst_name, worst_p95)) = worst else {
        report.stage_notes.push(
            "E15 hardware: hardware gpu_gate 记录里没有任何 gpu_ns_p95，E15-HW 不判通过".to_owned(),
        );
        return;
    };
    if missing > 0 {
        report.stage_notes.push(format!(
            "E15 hardware: {missing} 条记录缺 gpu_ns_p95，E15-HW 只按其余记录判定，缺失项不伪造"
        ));
    }
    push_absolute(
        report,
        E15_HW_ROW,
        "gpu p95",
        worst_p95,
        E15_HW_GPU_P95_LIMIT_NS,
        absolute_verdict(worst_p95, E15_HW_GPU_P95_LIMIT_NS),
    );
    let p50_min = gpu
        .fill_sweep
        .iter()
        .filter_map(|record| record.gpu_ns_p50)
        .min()
        .map_or_else(
            || "n/a".to_owned(),
            |value| format_duration_ns(value as f64),
        );
    let p50_max = gpu
        .fill_sweep
        .iter()
        .filter_map(|record| record.gpu_ns_p50)
        .max()
        .map_or_else(
            || "n/a".to_owned(),
            |value| format_duration_ns(value as f64),
        );
    report.stage_notes.push(format!(
        "E15 hardware: adapter=`{}` adapter_warp=false，{} 条 4K fill-sweep 记录（{} measured frames each），最坏 p95 `{worst_name}` = {} against the hardware absolute limit <= {}（p50 range {}..{}）；该行不使用 WARP 的 <=1.1x 相对规则",
        gpu.adapter_name.as_deref().unwrap_or("unknown"),
        gpu.fill_sweep.len(),
        gpu.measured_frames
            .map_or_else(|| "n/a".to_owned(), |frames| frames.to_string()),
        format_duration_ns(worst_p95),
        format_duration_ns(E15_HW_GPU_P95_LIMIT_NS),
        p50_min,
        p50_max,
    ));
}

fn push_absolute_p95(
    report: &mut ComparisonReport,
    measured: &MeasuredData,
    name: &'static str,
    limit: f64,
) {
    match absolute_scene_p95(measured, name) {
        Some(p95) => push_absolute(
            report,
            name,
            "p95",
            p95,
            limit,
            absolute_verdict(p95, limit),
        ),
        None => report.absolute_missing.push(name),
    }
}

fn push_absolute_resubmitted(
    report: &mut ComparisonReport,
    measured: &MeasuredData,
    scene: &str,
    row: &'static str,
    expected: f64,
    verdict: fn(f64, f64) -> ComparisonVerdict,
) {
    match absolute_observation(measured, scene)
        .and_then(|observation| observation.counters.resubmitted_chunks)
    {
        Some(value) => {
            let value = value as f64;
            push_absolute(
                report,
                row,
                "resubmitted",
                value,
                expected,
                verdict(value, expected),
            );
        }
        None => report.absolute_missing.push(row),
    }
}

fn multi_window_absolute_gates(measured: &MeasuredData, report: &mut ComparisonReport) {
    for name in W1_CPU_ROWS {
        push_absolute_p50(report, measured, name, W1_CPU_P50_LIMIT_NS);
        match absolute_scene_p95(measured, name) {
            Some(p95) => push_absolute(
                report,
                name,
                "p95",
                p95,
                W1_CPU_P95_LIMIT_NS,
                absolute_verdict(p95, W1_CPU_P95_LIMIT_NS),
            ),
            None => report.absolute_missing.push(name),
        }
        push_absolute_resubmitted(
            report,
            measured,
            name,
            match name {
                "W1_window_a_4k_popup_animation" => "W1 A animation resubmitted",
                "W1_window_a_4k_popup_repaint" => "W1 A repaint resubmitted",
                _ => "W1 B scroll resubmitted",
            },
            0.0,
            absolute_equal,
        );
    }
    push_absolute_p50(
        report,
        measured,
        "W1b_four_windows_total_ui_thread",
        W1B_P50_LIMIT_NS,
    );
    push_absolute_p95(
        report,
        measured,
        "W1b_four_windows_total_ui_thread",
        W1B_P95_LIMIT_NS,
    );
    push_absolute_p95(
        report,
        measured,
        "W2_second_window_first_frame",
        W2_FIRST_FRAME_P95_LIMIT_NS,
    );
    push_absolute_p95(
        report,
        measured,
        "W2_second_window_first_visible",
        W2_VISIBLE_P95_LIMIT_NS,
    );
    match absolute_observation(measured, "W1b_four_windows_total_ui_thread")
        .and_then(|observation| observation.counters.deferrals)
    {
        Some(deferrals) => {
            let measured = deferrals as f64;
            push_absolute(
                report,
                "W1b_max_windows_per_tick",
                "deferrals",
                measured,
                W1B_MIN_DEFERRALS,
                absolute_at_least(measured, W1B_MIN_DEFERRALS),
            );
        }
        None => report.absolute_missing.push("W1b_max_windows_per_tick"),
    }
    for (scene, row) in W4_GPU_TARGET_ROWS {
        let observation = absolute_observation(measured, scene);
        let gpu_bytes = observation.and_then(|observation| observation.counters.gpu_bytes);
        let budget = observation.and_then(|observation| observation.counters.gpu_budget_bytes);
        match (gpu_bytes, budget) {
            (Some(gpu_bytes), Some(budget)) => {
                let measured = gpu_bytes as f64;
                let limit = budget as f64;
                let verdict = if absolute_at_least(measured, 1.0) == ComparisonVerdict::Pass
                    && absolute_verdict(measured, limit) == ComparisonVerdict::Pass
                {
                    ComparisonVerdict::Pass
                } else {
                    ComparisonVerdict::Fail
                };
                push_absolute(report, row, "gpu_bytes", measured, limit, verdict);
            }
            _ => report.absolute_missing.push(row),
        }
    }
    report.stage_notes.push(
        "W4 gpu-target rows: each window's renderer-reported GPU target bytes must be > 0 and within the independent per-window ceiling WINDOW_GPU_TARGET_BUDGET_BYTES (design 4.3.2 4K upper bound 322 MB); the row is measured on the WARP offscreen proxy, which allocates no swapchain/DComp buffers, so it is relative proxy evidence and not a real-window hardware budget proof; the 60 MiB process resident row stays a product-subject NOTE"
            .to_owned(),
    );
    match absolute_observation(measured, "W4_process_resident")
        .and_then(|observation| observation.counters.rss_bytes)
    {
        Some(rss) => report.stage_notes.push(format!(
            "W4 process resident working set = {:.1} MiB (bench/probe proxy build); the design's 60 MiB resident target binds the product subject, so this row is recorded and not hard-gated",
            rss as f64 / (1024.0 * 1024.0)
        )),
        None => report
            .stage_notes
            .push("W4 process resident: the bench exported no rss_bytes field".to_owned()),
    }
    if measured
        .scenes
        .iter()
        .any(|record| record.name == "W1b_gpu_four_windows_total")
    {
        report.stage_notes.push(
            "W1b_gpu_four_windows_total: WARP offscreen GPU timestamp sum for four windows; the hardware-GPU budget stays a hardware NOTE and WARP is relative-only (design 4.5)"
                .to_owned(),
        );
    }
    for (scene, row) in [
        (
            "W2_window_a_frame_during_create",
            "W2 create-stall A resubmitted",
        ),
        (
            "W2_window_a_frame_after_destroy",
            "W2 destroy-stall A resubmitted",
        ),
    ] {
        push_absolute_p95(report, measured, scene, W2_A_REGRESSION_P95_LIMIT_NS);
        push_absolute_resubmitted(report, measured, scene, row, 0.0, absolute_equal);
    }
    push_absolute_p95(
        report,
        measured,
        "W2a_window_a_dpi_frame",
        W2A_DPI_P95_LIMIT_NS,
    );
    push_absolute_resubmitted(
        report,
        measured,
        "W2a_window_a_dpi_frame",
        "W2a A dpi resubmitted",
        1.0,
        absolute_at_least,
    );
    push_absolute_resubmitted(
        report,
        measured,
        "W2a_window_b_isolation",
        "W2a B isolation resubmitted",
        0.0,
        absolute_equal,
    );
    report.stage_notes.push(MULTI_WINDOW_STAGE_NOTE.to_owned());
    if measured
        .scenes
        .iter()
        .any(|record| record.name == "W1_gpu_two_windows_total")
    {
        report.stage_notes.push(
            "W1_gpu_two_windows_total: WARP offscreen GPU timestamp record for the two-window GPU sum (p50/p95); the design's <= 8 ms two-window GPU budget is a hardware-GPU gate and WARP stays relative-only, so this row is recorded and never hard-gated"
                .to_owned(),
        );
    }
}

fn compare(
    baseline: &PerfBaseline,
    measured: &MeasuredData,
    overhead: Option<OverheadRow>,
) -> ComparisonReport {
    let mut report = ComparisonReport {
        overhead,
        missing_overhead: overhead.is_none(),
        ..ComparisonReport::default()
    };
    absolute_gates(measured, &mut report);
    for observation in &measured.observations {
        if !observation.name.starts_with("E14") {
            continue;
        }
        let Some(styles_ns) = observation.counters.styles_ns else {
            continue;
        };
        report.stage_notes.push(format!(
            "{}: resolve 段 styles_ns={:.2} µs（SCENE p50 是整帧口径；E14 设计 ≤0.6 ms 的口径待 AD 裁决，这里只记录、不设门禁）",
            observation.name,
            styles_ns as f64 / 1e3
        ));
    }
    for record in &baseline.criterion.benchmarks {
        compare_benchmark(&mut report, "criterion", record, &measured.criterion);
    }
    for record in &baseline.criterion_probe.benchmarks {
        compare_benchmark(
            &mut report,
            "criterion_probe",
            record,
            &measured.criterion_probe,
        );
    }
    for record in &baseline.scenes.benchmarks {
        compare_benchmark(&mut report, "scenes", record, &measured.scenes);
    }
    for record in &baseline.memory.benchmarks {
        let found = measured
            .memory
            .benchmarks
            .iter()
            .find(|entry| entry.name == record.name);
        push_metric(
            &mut report,
            MetricInput {
                section: "memory",
                name: &record.name,
                metric: Metric::LiveBytes,
                samples: None,
                sample_floor: MIN_STABLE_SAMPLES,
                baseline: record.live_bytes.map(|value| value as f64),
                measured: found.and_then(|entry| entry.live_bytes.map(|value| value as f64)),
                measured_present: found.is_some(),
            },
        );
        push_metric(
            &mut report,
            MetricInput {
                section: "memory",
                name: &record.name,
                metric: Metric::ModelRatio,
                samples: None,
                sample_floor: MIN_STABLE_SAMPLES,
                baseline: record.model_ratio,
                measured: found.and_then(|entry| entry.model_ratio),
                measured_present: found.is_some(),
            },
        );
    }
    for record in &baseline.gpu.fill_sweep {
        let found = measured
            .gpu
            .fill_sweep
            .iter()
            .find(|entry| entry.name == record.name);
        push_metric(
            &mut report,
            MetricInput {
                section: "gpu",
                name: &record.name,
                metric: Metric::GpuNsP50,
                samples: record.samples,
                sample_floor: MIN_STABLE_SAMPLES,
                baseline: record.gpu_ns_p50.map(|value| value as f64),
                measured: found.and_then(|entry| entry.gpu_ns_p50.map(|value| value as f64)),
                measured_present: found.is_some(),
            },
        );
        push_metric(
            &mut report,
            MetricInput {
                section: "gpu",
                name: &record.name,
                metric: Metric::GpuNsP95,
                samples: record.samples,
                sample_floor: MIN_STABLE_SAMPLES,
                baseline: record.gpu_ns_p95.map(|value| value as f64),
                measured: found.and_then(|entry| entry.gpu_ns_p95.map(|value| value as f64)),
                measured_present: found.is_some(),
            },
        );
        if let Some(found) = found {
            for (field, recorded, measured_value) in [
                (
                    "coverage_px",
                    record.coverage_px.map(|value| value.to_string()),
                    found.coverage_px.map(|value| value.to_string()),
                ),
                (
                    "bytes_px",
                    record.bytes_px.map(|value| format!("{value:.3}")),
                    found.bytes_px.map(|value| format!("{value:.3}")),
                ),
            ] {
                if let Some(recorded) = recorded {
                    let measured_value =
                        measured_value.unwrap_or_else(|| "not recorded".to_owned());
                    if recorded != measured_value {
                        report.static_mismatches.push(StaticMismatch {
                            section: "gpu",
                            name: record.name.clone(),
                            field,
                            recorded,
                            measured: measured_value,
                        });
                    }
                }
            }
        }
    }
    if baseline.scenes.benchmarks.is_empty() {
        report.empty_sections.push("scenes");
    }
    if baseline.memory.benchmarks.is_empty() {
        report.empty_sections.push("memory");
    }
    if baseline.gpu.fill_sweep.is_empty() {
        report.empty_sections.push("gpu");
    }
    if let (Some(recorded), Some(measured_name)) =
        (&baseline.gpu.adapter_name, &measured.gpu.adapter_name)
        && recorded != measured_name
    {
        report.adapter_mismatch = Some((recorded.clone(), measured_name.clone()));
    }
    if baseline.gpu.adapter_name.is_some() && measured.gpu.adapter_name.is_none() {
        report.adapter_mismatch = Some((
            baseline.gpu.adapter_name.clone().unwrap_or_default(),
            "not recorded".to_owned(),
        ));
    }
    if let (Some(recorded), Some(measured_mode)) = (&baseline.gpu.adapter, &measured.gpu.adapter)
        && recorded != measured_mode
    {
        report.static_mismatches.push(StaticMismatch {
            section: "gpu",
            name: "adapter".to_owned(),
            field: "mode",
            recorded: recorded.clone(),
            measured: measured_mode.clone(),
        });
    }
    report.missing_startup = startup_missing_fields(&baseline.startup);
    add_unbaselined(
        &mut report,
        "criterion",
        &baseline.criterion.benchmarks,
        &measured.criterion,
        |record| record.name.as_str(),
    );
    add_unbaselined(
        &mut report,
        "criterion_probe",
        &baseline.criterion_probe.benchmarks,
        &measured.criterion_probe,
        |record| record.name.as_str(),
    );
    add_unbaselined(
        &mut report,
        "scenes",
        &baseline.scenes.benchmarks,
        &measured.scenes,
        |record| record.name.as_str(),
    );
    add_unbaselined(
        &mut report,
        "memory",
        &baseline.memory.benchmarks,
        &measured.memory.benchmarks,
        |record| record.name.as_str(),
    );
    add_unbaselined(
        &mut report,
        "gpu",
        &baseline.gpu.fill_sweep,
        &measured.gpu.fill_sweep,
        |record| record.name.as_str(),
    );
    report
}

fn compare_benchmark(
    report: &mut ComparisonReport,
    section: &'static str,
    record: &BenchmarkRecord,
    measured: &[BenchmarkRecord],
) {
    let found = measured.iter().find(|entry| entry.name == record.name);
    if let Some(found) = found
        && record.frame_class != found.frame_class
    {
        report.frame_class_mismatches.push(FrameClassMismatch {
            section,
            name: record.name.clone(),
            recorded: record.frame_class.clone(),
            measured: found.frame_class.clone(),
        });
    }
    let samples = match (record.samples, found.and_then(|entry| entry.samples)) {
        (Some(recorded), Some(measured)) => Some(recorded.min(measured)),
        (recorded, measured) => recorded.or(measured),
    };
    let sample_floor = if section == "scenes" {
        SCENE_OBSERVATION_SAMPLES
    } else {
        MIN_STABLE_SAMPLES
    };
    push_metric(
        report,
        MetricInput {
            section,
            name: &record.name,
            metric: Metric::P50Ns,
            samples,
            sample_floor,
            baseline: record.p50_ns,
            measured: found.and_then(|entry| entry.p50_ns),
            measured_present: found.is_some(),
        },
    );
    push_metric(
        report,
        MetricInput {
            section,
            name: &record.name,
            metric: Metric::P95Ns,
            samples,
            sample_floor,
            baseline: record.p95_ns,
            measured: found.and_then(|entry| entry.p95_ns),
            measured_present: found.is_some(),
        },
    );
    if record.p99_ns.is_some() {
        push_metric(
            report,
            MetricInput {
                section,
                name: &record.name,
                metric: Metric::P99Ns,
                samples,
                sample_floor,
                baseline: record.p99_ns,
                measured: found.and_then(|entry| entry.p99_ns),
                measured_present: found.is_some(),
            },
        );
    }
    if record.allocations.is_some() {
        push_metric(
            report,
            MetricInput {
                section,
                name: &record.name,
                metric: Metric::Allocations,
                samples,
                sample_floor,
                baseline: record.allocations.map(|value| value as f64),
                measured: found.and_then(|entry| entry.allocations.map(|value| value as f64)),
                measured_present: found.is_some(),
            },
        );
    }
}

struct MetricInput<'a> {
    section: &'static str,
    name: &'a str,
    metric: Metric,
    samples: Option<u32>,
    sample_floor: u32,
    baseline: Option<f64>,
    measured: Option<f64>,
    measured_present: bool,
}

fn push_metric(report: &mut ComparisonReport, input: MetricInput<'_>) {
    let MetricInput {
        section,
        name,
        metric,
        samples,
        sample_floor,
        baseline,
        measured,
        measured_present,
    } = input;
    let Some(baseline_value) = baseline else {
        report.unrecorded.push(PendingRow {
            section,
            name: name.to_owned(),
            metric,
            measured,
        });
        return;
    };
    let Some(measured_value) = measured else {
        let row = PendingRow {
            section,
            name: name.to_owned(),
            metric,
            measured: None,
        };
        if measured_present {
            report.invalid.push(row);
        } else {
            report.missing.push(row);
        }
        return;
    };
    if !metric.accepts(baseline_value) || !metric.accepts(measured_value) {
        report.invalid.push(PendingRow {
            section,
            name: name.to_owned(),
            metric,
            measured: Some(measured_value),
        });
        return;
    }
    let change_percent = if baseline_value == 0.0 {
        (measured_value == 0.0).then_some(0.0)
    } else {
        Some(change_percent(baseline_value, measured_value))
    };
    let mut verdict = change_percent.map_or(ComparisonVerdict::Explain, |change_percent| {
        verdict(metric, change_percent)
    });
    let downgraded =
        verdict == ComparisonVerdict::Fail && samples.is_some_and(|samples| samples < sample_floor);
    if downgraded {
        verdict = ComparisonVerdict::Explain;
    }
    report.rows.push(ComparisonRow {
        section,
        name: name.to_owned(),
        metric,
        samples,
        sample_floor,
        baseline: baseline_value,
        measured: measured_value,
        change_percent,
        verdict,
        downgraded,
    });
}

fn add_unbaselined<T>(
    report: &mut ComparisonReport,
    section: &'static str,
    baseline: &[T],
    measured: &[T],
    name: impl Fn(&T) -> &str,
) {
    for record in measured {
        let measured_name = name(record);
        if !baseline.iter().any(|entry| name(entry) == measured_name) {
            report.unbaselined.push((section, measured_name.to_owned()));
        }
    }
}

fn change_percent(baseline_value: f64, measured_value: f64) -> f64 {
    (measured_value - baseline_value) / baseline_value * 100.0
}

fn verdict(metric: Metric, change_percent: f64) -> ComparisonVerdict {
    match metric {
        Metric::P99Ns => {
            if change_percent > P99_FAILURE_PERCENT {
                ComparisonVerdict::Fail
            } else if change_percent < -REGRESSION_EXPLANATION_PERCENT {
                ComparisonVerdict::Improved
            } else {
                ComparisonVerdict::Pass
            }
        }
        Metric::Allocations => {
            if change_percent > ALLOCATION_EXPLANATION_PERCENT {
                ComparisonVerdict::Explain
            } else if change_percent < -REGRESSION_EXPLANATION_PERCENT {
                ComparisonVerdict::Improved
            } else {
                ComparisonVerdict::Pass
            }
        }
        Metric::P50Ns
        | Metric::P95Ns
        | Metric::GpuNsP50
        | Metric::GpuNsP95
        | Metric::LiveBytes
        | Metric::ModelRatio => {
            if change_percent > REGRESSION_FAILURE_PERCENT {
                ComparisonVerdict::Fail
            } else if change_percent > REGRESSION_EXPLANATION_PERCENT {
                ComparisonVerdict::Explain
            } else if change_percent < -REGRESSION_EXPLANATION_PERCENT {
                ComparisonVerdict::Improved
            } else {
                ComparisonVerdict::Pass
            }
        }
    }
}

fn format_duration_ns(nanoseconds: f64) -> String {
    if nanoseconds < 1e3 {
        format!("{nanoseconds:.2} ns")
    } else if nanoseconds < 1e6 {
        format!("{:.3} µs", nanoseconds / 1e3)
    } else if nanoseconds < 1e9 {
        format!("{:.4} ms", nanoseconds / 1e6)
    } else {
        format!("{:.4} s", nanoseconds / 1e9)
    }
}

fn format_bytes(bytes: f64) -> String {
    if bytes < 1e3 {
        format!("{bytes:.0} B")
    } else if bytes < 1e6 {
        format!("{:.2} kB", bytes / 1e3)
    } else if bytes < 1e9 {
        format!("{:.2} MB", bytes / 1e6)
    } else {
        format!("{:.2} GB", bytes / 1e9)
    }
}

fn required<T>(
    value: Option<T>,
    section: &'static str,
    field: &'static str,
) -> Result<T, GateError> {
    value.ok_or(GateError::RecordMissing { section, field })
}

fn positive(value: f64, section: &'static str, field: &'static str) -> Result<f64, GateError> {
    if value > 0.0 {
        Ok(value)
    } else {
        Err(GateError::RecordMissing { section, field })
    }
}

fn median_f64(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        Some((sorted[middle - 1] + sorted[middle]) / 2.0)
    } else {
        Some(sorted[middle])
    }
}

fn median_u64(values: &[u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        Some(sorted[middle - 1].midpoint(sorted[middle]))
    } else {
        Some(sorted[middle])
    }
}

fn median_u32(values: &[u32]) -> Option<u32> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        Some(sorted[middle - 1].midpoint(sorted[middle]))
    } else {
        Some(sorted[middle])
    }
}

fn consistent_median_f64(
    target: &'static str,
    name: &str,
    field: &'static str,
    values: impl Iterator<Item = Option<f64>>,
) -> Result<Option<f64>, GateError> {
    let values = values.collect::<Vec<_>>();
    let present = values.iter().flatten().copied().collect::<Vec<_>>();
    if present.is_empty() {
        return Ok(None);
    }
    if present.len() != values.len() {
        return Err(GateError::BenchInconsistent {
            target,
            name: name.to_owned(),
            field,
        });
    }
    Ok(median_f64(&present))
}

fn median_present_f64(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    median_f64(&values.flatten().collect::<Vec<_>>())
}

fn median_present_u64(values: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    median_u64(&values.flatten().collect::<Vec<_>>())
}

fn merge_benchmarks(
    target: &'static str,
    runs: &[&[BenchmarkRecord]],
) -> Result<Vec<BenchmarkRecord>, GateError> {
    let mut names: Vec<String> = Vec::new();
    for run in runs {
        for record in *run {
            if !names.contains(&record.name) {
                names.push(record.name.clone());
            }
        }
    }
    let mut merged = Vec::with_capacity(names.len());
    for name in names {
        let matched = runs
            .iter()
            .map(|run| run.iter().find(|record| record.name == name))
            .collect::<Vec<_>>();
        let Some(first) = matched.first().copied().flatten() else {
            continue;
        };
        if matched.iter().any(Option::is_none) {
            return Err(GateError::BenchInconsistent {
                target,
                name,
                field: "presence",
            });
        }
        let records = matched
            .iter()
            .filter_map(|record| *record)
            .collect::<Vec<_>>();
        let frame_classes = records
            .iter()
            .map(|record| record.frame_class.clone())
            .collect::<Vec<_>>();
        if frame_classes.windows(2).any(|pair| pair[0] != pair[1]) {
            return Err(GateError::BenchInconsistent {
                target,
                name,
                field: "frame_class",
            });
        }
        let samples = records
            .iter()
            .try_fold(0_u32, |total, record| total.checked_add(record.samples?));
        merged.push(BenchmarkRecord {
            name: first.name.clone(),
            p50_ns: consistent_median_f64(
                target,
                &first.name,
                "p50_ns",
                records.iter().map(|record| record.p50_ns),
            )?,
            p95_ns: consistent_median_f64(
                target,
                &first.name,
                "p95_ns",
                records.iter().map(|record| record.p95_ns),
            )?,
            p99_ns: consistent_median_f64(
                target,
                &first.name,
                "p99_ns",
                records.iter().map(|record| record.p99_ns),
            )?,
            samples,
            frame_class: first.frame_class.clone(),
            uploaded_bytes: median_present_u64(records.iter().map(|record| record.uploaded_bytes)),
            allocations: median_present_u64(records.iter().map(|record| record.allocations)),
        });
    }
    Ok(merged)
}

fn merge_memory(runs: &[MemorySection]) -> Result<MemorySection, GateError> {
    let target = "memory";
    let mut names: Vec<String> = Vec::new();
    for run in runs {
        for record in &run.benchmarks {
            if !names.contains(&record.name) {
                names.push(record.name.clone());
            }
        }
    }
    let mut benchmarks = Vec::with_capacity(names.len());
    for name in names {
        let records = runs
            .iter()
            .map(|run| {
                run.benchmarks
                    .iter()
                    .find(|record| record.name == name)
                    .ok_or_else(|| GateError::BenchInconsistent {
                        target,
                        name: name.clone(),
                        field: "presence",
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let nodes = records
            .iter()
            .map(|record| record.nodes)
            .collect::<Vec<_>>();
        if nodes.windows(2).any(|pair| pair[0] != pair[1]) {
            return Err(GateError::BenchInconsistent {
                target,
                name,
                field: "nodes",
            });
        }
        benchmarks.push(MemoryRecord {
            name: name.clone(),
            nodes: records.first().and_then(|record| record.nodes),
            live_bytes: median_present_u64(records.iter().map(|record| record.live_bytes)),
            peak_bytes: median_present_u64(records.iter().map(|record| record.peak_bytes)),
            build_alloc_calls: median_present_u64(
                records.iter().map(|record| record.build_alloc_calls),
            ),
            bytes_per_node: median_present_f64(records.iter().map(|record| record.bytes_per_node)),
            model_ratio: median_present_f64(records.iter().map(|record| record.model_ratio)),
            allocation_factor: median_present_f64(
                records.iter().map(|record| record.allocation_factor),
            ),
            retained_bytes: median_present_u64(records.iter().map(|record| record.retained_bytes)),
        });
    }
    Ok(MemorySection {
        build: BaselineBuild::PerfProbe,
        features: probe_features(),
        text_slot_bytes: median_present_u64(runs.iter().map(|run| run.text_slot_bytes)),
        benchmarks,
    })
}

fn merge_gpu(runs: &[GpuSection]) -> Result<GpuSection, GateError> {
    let target = "gpu";
    let Some(first) = runs.first() else {
        return Ok(MeasuredData::empty().gpu);
    };
    if runs.iter().any(|run| run.adapter != first.adapter) {
        return Err(GateError::BenchInconsistent {
            target,
            name: "adapter".to_owned(),
            field: "mode",
        });
    }
    if runs
        .iter()
        .any(|run| run.adapter_name != first.adapter_name)
    {
        return Err(GateError::BenchInconsistent {
            target,
            name: "adapter".to_owned(),
            field: "name",
        });
    }
    if runs
        .iter()
        .any(|run| run.measured_frames != first.measured_frames)
    {
        return Err(GateError::BenchInconsistent {
            target,
            name: "frames".to_owned(),
            field: "measured_frames",
        });
    }
    let mut names: Vec<String> = Vec::new();
    for run in runs {
        for record in &run.fill_sweep {
            if !names.contains(&record.name) {
                names.push(record.name.clone());
            }
        }
    }
    let mut fill_sweep = Vec::with_capacity(names.len());
    for name in names {
        let records = runs
            .iter()
            .map(|run| {
                run.fill_sweep
                    .iter()
                    .find(|record| record.name == name)
                    .ok_or_else(|| GateError::BenchInconsistent {
                        target,
                        name: name.clone(),
                        field: "presence",
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (field, equal) in [
            (
                "overdraw",
                records
                    .windows(2)
                    .all(|pair| pair[0].overdraw == pair[1].overdraw),
            ),
            (
                "instances",
                records
                    .windows(2)
                    .all(|pair| pair[0].instances == pair[1].instances),
            ),
            (
                "draw_calls",
                records
                    .windows(2)
                    .all(|pair| pair[0].draw_calls == pair[1].draw_calls),
            ),
            (
                "coverage_px",
                records
                    .windows(2)
                    .all(|pair| pair[0].coverage_px == pair[1].coverage_px),
            ),
            (
                "bytes_px",
                records
                    .windows(2)
                    .all(|pair| pair[0].bytes_px == pair[1].bytes_px),
            ),
        ] {
            if !equal {
                return Err(GateError::BenchInconsistent {
                    target,
                    name,
                    field,
                });
            }
        }
        fill_sweep.push(GpuRecord {
            name,
            overdraw: records.first().and_then(|record| record.overdraw),
            instances: records.first().and_then(|record| record.instances),
            draw_calls: records.first().and_then(|record| record.draw_calls),
            coverage_px: records.first().and_then(|record| record.coverage_px),
            gpu_ns_p50: median_present_f64(
                records
                    .iter()
                    .map(|record| record.gpu_ns_p50.map(|value| value as f64)),
            )
            .map(|value| value.round() as u64),
            gpu_ns_p95: median_present_f64(
                records
                    .iter()
                    .map(|record| record.gpu_ns_p95.map(|value| value as f64)),
            )
            .map(|value| value.round() as u64),
            bytes_px: median_present_f64(records.iter().map(|record| record.bytes_px)),
            uploaded_bytes: median_present_u64(records.iter().map(|record| record.uploaded_bytes)),
            samples: median_u32(
                &records
                    .iter()
                    .filter_map(|record| record.samples)
                    .collect::<Vec<_>>(),
            ),
        });
    }
    Ok(GpuSection {
        build: first.build,
        features: probe_features(),
        adapter: first.adapter.clone(),
        adapter_name: first.adapter_name.clone(),
        measured_frames: first.measured_frames,
        fill_sweep,
    })
}

fn merge_hardware_gpu(runs: &[MeasuredData]) -> Result<Option<GpuSection>, GateError> {
    let present = runs.iter().filter(|run| run.gpu_hardware.is_some()).count();
    if present == 0 {
        return Ok(None);
    }
    if present != runs.len() {
        return Err(GateError::BenchInconsistent {
            target: "gpu_hardware",
            name: "hardware".to_owned(),
            field: "presence",
        });
    }
    let sections = runs
        .iter()
        .filter_map(|run| run.gpu_hardware.clone())
        .collect::<Vec<_>>();
    Ok(Some(merge_gpu(&sections)?))
}

fn merge_observations(runs: &[MeasuredData]) -> Vec<SceneObservation> {
    let mut names: Vec<&str> = Vec::new();
    for run in runs {
        for observation in &run.observations {
            if !names.iter().any(|name| *name == observation.name) {
                names.push(&observation.name);
            }
        }
    }
    names
        .into_iter()
        .map(|name| {
            let observations = runs
                .iter()
                .filter_map(|run| {
                    run.observations
                        .iter()
                        .find(|observation| observation.name == name)
                })
                .collect::<Vec<_>>();
            SceneObservation {
                name: name.to_owned(),
                paint: PaintCounts {
                    scanned: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.paint.scanned),
                    ),
                    emitted: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.paint.emitted),
                    ),
                },
                counters: SceneCounters {
                    fanout: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.fanout),
                    ),
                    epochs: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.epochs),
                    ),
                    pending: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.pending),
                    ),
                    complete: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.complete),
                    ),
                    instances: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.instances),
                    ),
                    glyph_runs: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.glyph_runs),
                    ),
                    glyph_quads: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.glyph_quads),
                    ),
                    glyph_quad_bytes: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.glyph_quad_bytes),
                    ),
                    geometry_bytes: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.geometry_bytes),
                    ),
                    styles_ns: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.styles_ns),
                    ),
                    period_ns: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.period_ns),
                    ),
                    input_submit_ns: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.input_submit_ns),
                    ),
                    input_action_ns: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.input_action_ns),
                    ),
                    residual_ns: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.residual_ns),
                    ),
                    resubmitted_chunks: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.resubmitted_chunks),
                    ),
                    deferrals: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.deferrals),
                    ),
                    rss_bytes: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.rss_bytes),
                    ),
                    gpu_bytes: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.gpu_bytes),
                    ),
                    gpu_budget_bytes: median_present_u64(
                        observations
                            .iter()
                            .map(|observation| observation.counters.gpu_budget_bytes),
                    ),
                },
            }
        })
        .collect()
}

fn merge_text_memory(runs: &[MeasuredData]) -> TextMemory {
    TextMemory {
        per_node_1k: median_present_f64(runs.iter().map(|run| run.text_memory.per_node_1k)),
        per_node_5k: median_present_f64(runs.iter().map(|run| run.text_memory.per_node_5k)),
        unique_per_node_1k: median_present_f64(
            runs.iter().map(|run| run.text_memory.unique_per_node_1k),
        ),
        unique_per_node_5k: median_present_f64(
            runs.iter().map(|run| run.text_memory.unique_per_node_5k),
        ),
    }
}

fn merge_runs(runs: &[MeasuredData]) -> Result<MeasuredData, GateError> {
    let criterion = merge_benchmarks(
        "criterion",
        &runs
            .iter()
            .map(|run| run.criterion.as_slice())
            .collect::<Vec<_>>(),
    )?;
    let criterion_probe = merge_benchmarks(
        "criterion_probe",
        &runs
            .iter()
            .map(|run| run.criterion_probe.as_slice())
            .collect::<Vec<_>>(),
    )?;
    let scenes = merge_benchmarks(
        "scenes",
        &runs
            .iter()
            .map(|run| run.scenes.as_slice())
            .collect::<Vec<_>>(),
    )?;
    let memory = merge_memory(
        &runs
            .iter()
            .map(|run| run.memory.clone())
            .collect::<Vec<_>>(),
    )?;
    let gpu = merge_gpu(&runs.iter().map(|run| run.gpu.clone()).collect::<Vec<_>>())?;
    let gpu_hardware = merge_hardware_gpu(runs)?;
    let text_memory = merge_text_memory(runs);
    Ok(MeasuredData {
        criterion,
        criterion_probe,
        scenes,
        observations: merge_observations(runs),
        memory,
        text_memory,
        gpu,
        gpu_hardware,
        s3_skip: runs.iter().find_map(|run| run.s3_skip.clone()),
        s3_120_skip: runs.iter().find_map(|run| run.s3_120_skip.clone()),
        e15_hw_skip: runs.iter().find_map(|run| run.e15_hw_skip.clone()),
    })
}

fn overhead_pairs(config: &GatesConfig) -> u32 {
    if config.record {
        OVERHEAD_RECORD_PAIRS
    } else {
        OVERHEAD_COMPARE_PAIRS
    }
}

fn standard_error(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let count = values.len() as f64;
    let mean = values.iter().sum::<f64>() / count;
    let variance = values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0);
    variance.sqrt() / count.sqrt()
}

fn overhead_row(samples: &[OverheadSample], elapsed: Duration) -> Option<OverheadRow> {
    let changes = samples
        .iter()
        .map(|sample| sample.change_percent)
        .collect::<Vec<_>>();
    Some(OverheadRow {
        anchor_ns: median_f64(
            &samples
                .iter()
                .map(|sample| sample.anchor_ns)
                .collect::<Vec<_>>(),
        )?,
        probe_ns: median_f64(
            &samples
                .iter()
                .map(|sample| sample.probe_ns)
                .collect::<Vec<_>>(),
        )?,
        change_percent: median_f64(&changes)?,
        pairs: samples.len() as u32,
        minimum_percent: changes.iter().copied().fold(f64::INFINITY, f64::min),
        maximum_percent: changes.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        standard_error_percent: standard_error(&changes),
        elapsed,
    })
}

fn overhead_pair_line(pair: u32, pairs: u32, sample: OverheadSample) -> String {
    format!(
        "   overhead pair {pair}/{pairs}: {} -> {} ({:+.2}%, {})",
        format_duration_ns(sample.anchor_ns),
        format_duration_ns(sample.probe_ns),
        sample.change_percent,
        if sample.from_criterion_change {
            "criterion change"
        } else {
            "p50 ratio"
        }
    )
}

fn sample_overhead(root: &Path, output: &Output, pairs: u32) -> Result<OverheadRow, GateError> {
    let started = Instant::now();
    output.line(
        StreamKind::Stdout,
        &format!("== overhead: {pairs} alternating anchor/probe pairs of {OVERHEAD_BENCHMARK} =="),
    );
    let mut samples = Vec::with_capacity(pairs as usize);
    for pair in 0..pairs {
        let anchor = format!("{OVERHEAD_PAIR_ANCHOR}-{pair}");
        let anchor_text = run_bench_capture(root, output, &overhead_args(&[], &anchor, false))?;
        let probe_text =
            run_bench_capture(root, output, &overhead_args(&["perf-probe"], &anchor, true))?;
        let sample = overhead_sample(&anchor_text, &probe_text)?;
        output.line(
            StreamKind::Stdout,
            &overhead_pair_line(pair + 1, pairs, sample),
        );
        samples.push(sample);
    }
    let elapsed = started.elapsed();
    let row = overhead_row(&samples, elapsed).ok_or(GateError::BenchNoOutput {
        target: "criterion",
        expected: "at least one anchor/probe overhead pair",
    })?;
    output.line(
        StreamKind::Stdout,
        &format!(
            "   overhead sampled: {pairs} pairs in {}; median {:+.2}%, range {:+.2}%..{:+.2}%, standard error {:.2}%, limit +/-{PROBE_OVERHEAD_PERCENT:.0}%",
            format_elapsed(elapsed),
            row.change_percent,
            row.minimum_percent,
            row.maximum_percent,
            row.standard_error_percent
        ),
    );
    Ok(row)
}

fn run_bench_capture(root: &Path, output: &Output, args: &[String]) -> Result<String, GateError> {
    output.line(
        StreamKind::Stdout,
        &format!("---- [win] cargo {}", args.join(" ")),
    );
    output.start_capture();
    let process = stream_command("cargo", args, &[], root, Stdio::null(), output)?;
    let text = output.take_capture().unwrap_or_default();
    if process.exit_code != Some(0) {
        return Err(GateError::OverheadCommand {
            command: format!("cargo {}", args.join(" ")),
            exit: describe_exit(process.exit_code),
        });
    }
    Ok(text)
}

fn overhead_p50(text: &str, target: &'static str) -> Result<f64, GateError> {
    criterion_entries(text)
        .into_iter()
        .find(|entry| entry.name == OVERHEAD_BENCHMARK)
        .map(|entry| entry.values[1])
        .ok_or(GateError::BenchNoOutput {
            target,
            expected: "a frame_full_10k time row in the overhead run",
        })
}

fn overhead_sample(anchor_text: &str, probe_text: &str) -> Result<OverheadSample, GateError> {
    let anchor_ns = overhead_p50(anchor_text, "criterion")?;
    let probe_ns = overhead_p50(probe_text, "criterion_probe")?;
    let criterion_change = parse_change(probe_text, OVERHEAD_BENCHMARK);
    Ok(OverheadSample {
        anchor_ns,
        probe_ns,
        change_percent: criterion_change.unwrap_or_else(|| change_percent(anchor_ns, probe_ns)),
        from_criterion_change: criterion_change.is_some(),
    })
}

fn skip_message(text: &str, prefix: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim_end_matches('\r').trim_start();
        line.starts_with(prefix).then(|| line.to_owned())
    })
}

fn s3_skip_message(text: &str) -> Option<String> {
    skip_message(text, "SKIP S3")
}

fn parse_captured(captured: &[(BenchTarget, String)]) -> Result<MeasuredData, GateError> {
    let mut measured = MeasuredData::empty();
    for (target, text) in captured {
        if let Some(skip) = s3_skip_message(text) {
            measured.s3_skip = Some(skip);
        }
        if let Some(skip) = skip_message(text, "SKIP 120HZ") {
            measured.s3_120_skip = Some(skip);
        }
        if let Some(skip) = skip_message(text, "SKIP E15-HW") {
            measured.e15_hw_skip = Some(skip);
        }
        match target {
            BenchTarget::Criterion | BenchTarget::CriterionProbe => {
                let records = parse_criterion_output(text);
                if records.is_empty() {
                    return Err(GateError::BenchNoOutput {
                        target: target.name(),
                        expected: "criterion `time: [lower point upper]` lines",
                    });
                }
                if *target == BenchTarget::Criterion {
                    measured.criterion = records;
                } else {
                    measured.criterion_probe = records;
                }
            }
            BenchTarget::Memory => {
                let (memory, text_memory) = parse_memory_output(text)?;
                measured.memory = memory;
                measured.text_memory = text_memory;
            }
            BenchTarget::Gpu => measured.gpu = parse_gpu_output(text)?,
            BenchTarget::GpuHardware => {
                if measured.e15_hw_skip.is_none() {
                    measured.gpu_hardware = Some(parse_hardware_gpu_output(text)?);
                }
            }
            BenchTarget::Scenes
            | BenchTarget::Scenes120
            | BenchTarget::FirstFrame
            | BenchTarget::WindowBench
            | BenchTarget::MultiWindow => {
                let replace_s3_rows = *target == BenchTarget::Scenes120;
                let lines = parse_scene_output(text, *target)?;
                if lines.is_empty() {
                    if s3_skip_message(text).is_some() || skip_message(text, "SKIP 120HZ").is_some()
                    {
                        continue;
                    }
                    return Err(GateError::BenchNoOutput {
                        target: target.name(),
                        expected: "SCENE <name> p50_ns=<n> p95_ns=<n> p99_ns=<n> frame_class=<class|null> uploaded_bytes=<null|n> allocs=<null|n> scanned=<null|n> emitted=<null|n> fanout=<null|n> epochs=<null|n> pending=<null|n> complete=<null|n> instances=<null|n> runs=<null|n> quads=<null|n> quadB=<null|n> geometry=<null|n> styles_ns=<null|n> resubmitted=<null|n> samples=<n> plus the optional S3 fields period_ns/input_submit_ns/input_action_ns/residual_ns",
                    });
                }
                for line in lines {
                    let record = line.record;
                    let existing = measured
                        .scenes
                        .iter()
                        .position(|existing| existing.name == record.name);
                    if let Some(position) = existing {
                        if replace_s3_rows && record.name.starts_with(S3_SCENE_PREFIX) {
                            measured.scenes[position] = record;
                            let observation = SceneObservation {
                                name: measured.scenes[position].name.clone(),
                                paint: line.paint,
                                counters: line.counters,
                            };
                            if let Some(index) = measured
                                .observations
                                .iter()
                                .position(|entry| entry.name == observation.name)
                            {
                                measured.observations[index] = observation;
                            } else {
                                measured.observations.push(observation);
                            }
                            continue;
                        }
                        return Err(GateError::BenchDuplicate {
                            target: target.name(),
                            name: record.name,
                        });
                    }
                    measured.observations.push(SceneObservation {
                        name: record.name.clone(),
                        paint: line.paint,
                        counters: line.counters,
                    });
                    measured.scenes.push(record);
                }
            }
        }
    }
    Ok(measured)
}

fn criterion_section(
    build: BaselineBuild,
    measured: &[BenchmarkRecord],
) -> Result<CriterionSection, GateError> {
    let mut benchmarks = Vec::with_capacity(CRITERION_NAMES.len());
    let mut missing = Vec::new();
    for name in CRITERION_NAMES {
        let Some(record) = measured.iter().find(|entry| entry.name == name) else {
            missing.push(name.to_owned());
            continue;
        };
        let mut recorded = record.clone();
        recorded.p50_ns = Some(positive(
            required(record.p50_ns, "criterion", "p50_ns")?,
            "criterion",
            "p50_ns",
        )?);
        recorded.p95_ns = Some(positive(
            required(record.p95_ns, "criterion", "p95_ns")?,
            "criterion",
            "p95_ns",
        )?);
        recorded.p99_ns = None;
        recorded.samples = None;
        recorded.frame_class = None;
        recorded.uploaded_bytes = None;
        recorded.allocations = None;
        benchmarks.push(recorded);
    }
    if !missing.is_empty() {
        return Err(GateError::RecordCriterionMissing {
            build: build.label(),
            names: missing,
        });
    }
    let features = match build {
        BaselineBuild::NoFeature => Vec::new(),
        BaselineBuild::PerfProbe | BaselineBuild::Warp => probe_features(),
    };
    Ok(CriterionSection {
        build,
        features,
        benchmarks,
    })
}

fn record_scenes(measured: &[BenchmarkRecord]) -> Result<Vec<BenchmarkRecord>, GateError> {
    let missing = expected_scenes()
        .into_iter()
        .filter(|expected| {
            if let Some(prefix) = expected.strip_suffix("_*") {
                !measured
                    .iter()
                    .any(|record| scene_matches_prefix(&record.name, prefix))
            } else {
                !measured.iter().any(|record| record.name == *expected)
            }
        })
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(GateError::RecordSceneMissing {
            target: "scenes",
            names: missing,
        });
    }
    let mut recorded = Vec::with_capacity(measured.len());
    for record in measured {
        let mut entry = record.clone();
        entry.p50_ns = Some(positive(
            required(record.p50_ns, "scenes", "p50_ns")?,
            "scenes",
            "p50_ns",
        )?);
        entry.p95_ns = Some(positive(
            required(record.p95_ns, "scenes", "p95_ns")?,
            "scenes",
            "p95_ns",
        )?);
        entry.p99_ns = Some(positive(
            required(record.p99_ns, "scenes", "p99_ns")?,
            "scenes",
            "p99_ns",
        )?);
        entry.samples = Some(required(record.samples, "scenes", "samples")?);
        recorded.push(entry);
    }
    Ok(recorded)
}

fn record_memory(measured: &MemorySection) -> Result<MemorySection, GateError> {
    if measured.benchmarks.is_empty() {
        return Err(GateError::RecordSectionEmpty { section: "memory" });
    }
    let text_slot_bytes = required(measured.text_slot_bytes, "memory", "text_slot_bytes")?;
    let mut benchmarks = Vec::with_capacity(measured.benchmarks.len());
    for record in &measured.benchmarks {
        let mut entry = record.clone();
        entry.nodes = Some(required(record.nodes, "memory", "nodes")?);
        entry.live_bytes = Some(required(record.live_bytes, "memory", "live_bytes")?);
        entry.peak_bytes = Some(required(record.peak_bytes, "memory", "peak_bytes")?);
        entry.build_alloc_calls = Some(required(
            record.build_alloc_calls,
            "memory",
            "build_alloc_calls",
        )?);
        entry.bytes_per_node = Some(positive(
            required(record.bytes_per_node, "memory", "bytes_per_node")?,
            "memory",
            "bytes_per_node",
        )?);
        entry.model_ratio = Some(positive(
            required(record.model_ratio, "memory", "model_ratio")?,
            "memory",
            "model_ratio",
        )?);
        entry.retained_bytes = Some(required(record.retained_bytes, "memory", "retained_bytes")?);
        benchmarks.push(entry);
    }
    Ok(MemorySection {
        build: BaselineBuild::PerfProbe,
        features: probe_features(),
        text_slot_bytes: Some(text_slot_bytes),
        benchmarks,
    })
}

fn record_gpu(measured: &GpuSection) -> Result<GpuSection, GateError> {
    if measured.fill_sweep.is_empty() {
        return Err(GateError::RecordSectionEmpty { section: "gpu" });
    }
    let measured_frames = required(measured.measured_frames, "gpu", "measured_frames")?;
    if measured_frames < GPU_MIN_MEASURED_FRAMES {
        return Err(GateError::RecordGpuFrames {
            found: measured_frames,
            minimum: GPU_MIN_MEASURED_FRAMES,
        });
    }
    let adapter = required(measured.adapter.clone(), "gpu", "adapter")?;
    let adapter_name = required(measured.adapter_name.clone(), "gpu", "adapter_name")?;
    let mut fill_sweep = Vec::with_capacity(measured.fill_sweep.len());
    for record in &measured.fill_sweep {
        let mut entry = record.clone();
        entry.overdraw = Some(required(record.overdraw, "gpu", "overdraw")?);
        entry.instances = Some(required(record.instances, "gpu", "instances")?);
        entry.draw_calls = Some(required(record.draw_calls, "gpu", "draw_calls")?);
        entry.coverage_px = Some(required(record.coverage_px, "gpu", "coverage_px")?);
        entry.gpu_ns_p50 = Some(required(record.gpu_ns_p50, "gpu", "gpu_ns_p50")?);
        entry.gpu_ns_p95 = Some(required(record.gpu_ns_p95, "gpu", "gpu_ns_p95")?);
        entry.bytes_px = Some(positive(
            required(record.bytes_px, "gpu", "bytes_px")?,
            "gpu",
            "bytes_px",
        )?);
        entry.samples = Some(required(record.samples, "gpu", "samples")?);
        if entry.instances != entry.overdraw {
            return Err(GateError::RecordGpuRule {
                name: entry.name,
                rule: "instances == overdraw",
            });
        }
        if entry.draw_calls.is_some_and(|draw_calls| draw_calls < 1) {
            return Err(GateError::RecordGpuRule {
                name: entry.name,
                rule: "draw_calls >= 1",
            });
        }
        if entry.samples != Some(measured_frames) {
            return Err(GateError::RecordGpuRule {
                name: entry.name,
                rule: "samples == measured_frames",
            });
        }
        fill_sweep.push(entry);
    }
    Ok(GpuSection {
        build: BaselineBuild::Warp,
        features: probe_features(),
        adapter: Some(adapter),
        adapter_name: Some(adapter_name),
        measured_frames: Some(measured_frames),
        fill_sweep,
    })
}

fn startup_missing_fields(startup: &baseline::StartupSection) -> Vec<&'static str> {
    let mut missing = Vec::new();
    for (field, recorded) in [
        ("present_basis", startup.present_basis.is_some()),
        ("cold", startup.cold.is_some()),
        ("warm", startup.warm.is_some()),
        (
            "first_frame_missing_glyphs",
            startup.first_frame_missing_glyphs.is_some(),
        ),
        (
            "first_frame_total_glyphs",
            startup.first_frame_total_glyphs.is_some(),
        ),
        (
            "first_frame_rasterized",
            startup.first_frame_rasterized.is_some(),
        ),
    ] {
        if !recorded {
            missing.push(field);
        }
    }
    missing
}

fn build_baseline(
    previous: &PerfBaseline,
    measured: &MeasuredData,
    runs: u32,
    meta: BaselineMeta,
    user_notes: &[String],
) -> Result<PerfBaseline, GateError> {
    let criterion = criterion_section(BaselineBuild::NoFeature, &measured.criterion)?;
    let criterion_probe = criterion_section(BaselineBuild::PerfProbe, &measured.criterion_probe)?;
    let recordable = measured
        .scenes
        .iter()
        .filter(|record| !record.name.starts_with(S3_SCENE_PREFIX))
        .cloned()
        .collect::<Vec<_>>();
    let scenes = record_scenes(&recordable)?;
    let memory = record_memory(&measured.memory)?;
    let gpu = record_gpu(&measured.gpu)?;
    let missing_startup = startup_missing_fields(&previous.startup);
    if !missing_startup.is_empty() {
        return Err(GateError::RecordStartupMissing {
            fields: missing_startup,
        });
    }
    let meta = BaselineMeta {
        notes: merge_notes(&meta.notes, record_notes(measured, runs), user_notes),
        ..meta
    };
    Ok(PerfBaseline {
        meta,
        criterion,
        criterion_probe,
        scenes: BenchmarkSection {
            build: BaselineBuild::PerfProbe,
            features: probe_features(),
            benchmarks: scenes,
        },
        memory,
        gpu,
        startup: previous.startup.clone(),
    })
}

fn merge_notes(existing: &[String], generated: Vec<String>, user_notes: &[String]) -> Vec<String> {
    let generated = baseline::replace_notes(existing, BENCH_NOTE_PREFIX, generated);
    let user = user_notes
        .iter()
        .map(|note| format!("{USER_NOTE_PREFIX}{note}"))
        .collect::<Vec<_>>();
    baseline::replace_notes(&generated, USER_NOTE_PREFIX, user)
}

fn record_notes(measured: &MeasuredData, runs: u32) -> Vec<String> {
    let mut notes = vec![
        "bench: criterion p50 is criterion's point estimate (middle of the 95% CI), p95 is the upper bound of the 95% CI; criterion reports no p99, sample count, frame class or allocation count, so those stay null in the criterion sections".to_owned(),
        "bench: criterion is the no-feature anchor (--no-default-features) and is the main gate; criterion_probe is the same benchmark in the perf-probe build and only validates probe overhead".to_owned(),
        format!("bench: the {OVERHEAD_BENCHMARK} probe overhead is sampled separately from the full perf rounds: {OVERHEAD_RECORD_PAIRS} alternating anchor/probe pairs run `cargo bench -p ui_core --no-default-features --bench perf -- {OVERHEAD_BENCHMARK} --save-baseline <pair tag>` and the same with `--features perf-probe --baseline <pair tag>`; each pair contributes criterion's paired change point estimate (or the p50 ratio when that row cannot be parsed) and the gate judges the paired median against +/-{PROBE_OVERHEAD_PERCENT:.0}%. A compare run samples {OVERHEAD_COMPARE_PAIRS} pairs. The full perf rounds only supply the section values and never contribute overhead samples, so one noisy round never decides the gate; the +/-{PROBE_OVERHEAD_PERCENT:.0}% budget is the design noise budget (single full-round pairs were previously observed with 13.8% noise)"),
        format!("bench: every section is the per-name median of {runs} independent bench rounds; the scene `samples` field is the harness sample count summed over the rounds. Scene rows below {SCENE_OBSERVATION_SAMPLES} harness samples (the bench harness marks them as observation-only) and rows below {MIN_STABLE_SAMPLES} samples in any other section can only be explained, never hard-failed"),
        "bench: scenes/first_frame/window_bench/multi_window p50/p95/p99 are nearest-rank percentiles over the harness samples; p99 is compared on its own +/-25% budget, while p50/p95 keep the +/-10% fail / +3% explain budget; frame_class must match the recorded class exactly".to_owned(),
        format!("bench: the E1 rows (1k/10k/50k single-point color change) are gated absolutely at p50 <= 3/3.5/4 us plus a slope gate (t_50k - t_1k)/49k <= {E1_SLOPE_LIMIT_NS_PER_NODE} ns/node, E5 at p50 <= {E5_P50_LIMIT_NS:.0} us (10k rows, 1 px scroll), and E1 paint_scanned <= {E1_PAINT_SCANNED_PER_DIRTY:.0}x dirty when the SCENE row exports `scanned`; a missing absolute row or count is a failure/NOTE of this step, not a baseline comparison"),
        format!("bench: {E2_STAGE_NOTE}"),
        format!("bench: the P2a text budgets are gated absolutely from the SCENE rows: E7 p50 <= {:.1} ms, E8a <= {:.1} ms, E8b <= {:.1} ms, E4b <= {:.1} ms with the SCENE `complete` field >= {E4B_MIN_COMPLETE_PERCENT:.0}%, and the E17 fanout rows at p50 <= the measured E8b x {E17_P50_FACTOR:.1} with fanout == {E17_FANOUT:.0}, epochs == {E17_EPOCHS:.0} and scanned == {E17_SCANNED:.0}; a missing row or field fails this step", E7_P50_LIMIT_NS / 1e6, E8A_P50_LIMIT_NS / 1e6, E8B_P50_LIMIT_NS / 1e6, E4B_P50_LIMIT_NS / 1e6),
        format!("bench: E17 covers both atlas-epoch fanout paths (AD-016): `{E17A_SCENE_NAME}` rebuilds the glyph atlas in place without moving tiles, `{E17B_SCENE_NAME}` evicts a real atlas page so the rows that reference that page fall back; the gate takes the worse of the two rows against E8b x {E17_P50_FACTOR:.1} and the fanout/epochs/scanned counters of both rows, so a synthetic in-place rebuild alone can never pass the E17 gate"),
        format!("bench: E4b is the DPR 1.0<->1.5 switch with 500 unique text nodes: the timed frame is the first frame after the switch (p50 <= {:.1} ms) and `complete` is the worst text completeness over the following five frames (>= {E4B_MIN_COMPLETE_PERCENT:.0}%); the row also exports the timed frame's allocations and profile counters", E4B_P50_LIMIT_NS / 1e6),
        format!("bench: E4c is the DPR 1.0<->2.0 switch with a11y activation on 2k nodes: the timed sample is the first frame after the switch plus the first full a11y snapshot (p50 <= {:.1} ms); the bench also asserts the first complete snapshot arrives within 3 frames and covers every mounted node, and fails the run when it does not", E4C_P50_LIMIT_NS / 1e6),
        format!("bench: S4 is the G1 pump round without a frame: p95 <= {:.1} us and the bench also asserts the animation rounds invoke the frame hook zero times; a missing row fails this step", S4_P95_LIMIT_NS / 1e3),
        format!("bench: text memory is measured by the memory bench as the per-node text objects of N repeated text nodes minus N plain cells minus the glyph-atlas capacity, for N = 1k and 5k ({TEXT_MEMORY_1K_SCENARIO}/{TEXT_MEMORY_5K_SCENARIO}); repeated text keeps the layout shared, so the intended value is the node-owned text object cost the 0.6 KiB budget names. The current global counting allocator also attributes the per-App text pipeline and shared caches to the nodes, so the step records the measured value as an observation NOTE instead of hard-failing a metric it cannot isolate; unique text ({TEXT_MEMORY_UNIQUE_1K_SCENARIO}/{TEXT_MEMORY_UNIQUE_5K_SCENARIO}) is recorded the same way. A hard text-memory gate needs a per-category allocation or text-cache-bytes exit (P2a observability gap). The measured `text_slot_bytes` is gated hard at <= {TEXT_SLOT_LIMIT_BYTES:.0} B (design §3.4.2)"),
        format!("bench: frame upload is gated <= {:.1} MB (decimal) from the SCENE `uploaded_bytes` of renderer-backed rows, and the two WARP offscreen probes `E8b_upload_warp` (1k text / 19k glyphs) and `E8b_upload_warp_2k` (2k text / 36k glyphs) also gate integer identities: instances == runs, runs == 1000/2000, quads == 19000/36000, quad stride == 20 B, and uploaded_bytes == runs x 40 + quads x 20 + geometry; the timing scenes run without a renderer so their upload stays null, and an absent probe row or field is a failure rather than a fake zero", UPLOAD_LIMIT_BYTES / 1e6),
        format!("bench: {E10_STAGE_NOTE}"),
        "bench: E14 exports the design shape (`E14_design_foreground_10k_800`: 10k tree / 800 consumers) plus a per-frame resolve-segment row (`E14_design_resolve_10k_800`) and the SCENE `styles_ns` field (refresh_styles + inherit::resolve). The design <=0.6 ms target is a whole-frame measurement while the recorded resolve segment is the AD-033 candidate measurement, so these rows and fields are recorded as NOTES and only hard-gated after that measurement decision lands".to_owned(),
        "bench: scene allocation counts are compared with a +20% explain-only budget until P3a owns allocation gating".to_owned(),
        "bench: memory model_ratio is the P0 observed live_bytes / (model bytes per node x nodes) ratio, not the design `f`; allocation_factor stays null until P3a measures it, and build_alloc_calls covers the mount window only".to_owned(),
        "bench: a11y_only_update_10k is the a11y placeholder row: P0 has no a11y producer, so the a11y part of the frame profile is not measured and the row covers the engine CPU path only".to_owned(),
        "bench: the scenes/first_frame/window_bench/multi_window harness runs without a renderer, so renderer-dependent fields (GPU timings, uploads, present) are null by construction rather than measured as zero; multi_window additionally exports `resubmitted` (per-window chunks re-emitted by a DPI/atlas epoch change)".to_owned(),
        "bench: the startup cold tier is n=1 and not OS-cold (the page cache is already warm), so it is recorded as a reference point only".to_owned(),
        format!(
            "bench: measured {} criterion, {} criterion_probe, {} scenes, {} memory and {} gpu entries",
            measured.criterion.len(),
            measured.criterion_probe.len(),
            measured.scenes.len(),
            measured.memory.benchmarks.len(),
            measured.gpu.fill_sweep.len()
        ),
    ];
    if let Some(adapter_name) = &measured.gpu.adapter_name {
        notes.push(format!(
            "bench: the gpu fill sweep ran on `{adapter_name}`; gpu_ns_p50/p95 are D3D12 timestamp query percentiles, bytes_px/coverage_px are static values compared for exact equality, and uploaded_bytes 0 is the steady-state upload count rather than an upload gate"
        ));
    }
    if let Some(gpu) = &measured.gpu_hardware {
        notes.push(format!(
            "bench: the E15 hardware fill sweep ran on `{}` (adapter_warp=false, {} records, {} measured frames each); its gpu_ns_p50/p95 are hardware D3D12 timestamp percentiles and are gated absolutely at p95 <= {} by the compare step, not recorded into the WARP baseline",
            gpu.adapter_name.as_deref().unwrap_or("unknown"),
            gpu.fill_sweep.len(),
            gpu.measured_frames
                .map_or_else(|| "n/a".to_owned(), |frames| frames.to_string()),
            format_duration_ns(E15_HW_GPU_P95_LIMIT_NS),
        ));
    }
    if let Some(skip) = &measured.e15_hw_skip {
        notes.push(format!(
            "bench: E15 hardware GPU timing was skipped: {skip} (the WARP baseline is unchanged; E15-HW is never a pass without a non-WARP timestamp)"
        ));
    }
    if let Some(skip) = &measured.s3_120_skip {
        notes.push(format!(
            "bench: 120 Hz S3/S3b rows were skipped: {skip} (the 60 Hz S3 rows remain the hard gate; a 120 Hz row is never fabricated without a 110..=130 Hz measured refresh)"
        ));
    }
    notes
}

fn absolute_gate_lines(output: &Output) {
    output.line(
        StreamKind::Stdout,
        &format!(
            "   absolute: E1 p50 <= {} / {} / {} for 1k/10k/50k, slope (50k-1k)/{E1_SLOPE_NODE_SPAN:.0} <= {E1_SLOPE_LIMIT_NS_PER_NODE} ns/node, E5 p50 <= {}; E1 paint_scanned <= {E1_PAINT_SCANNED_PER_DIRTY:.0}x dirty when the SCENE row exports it (missing counts NOTE)",
            format_duration_ns(E1_P50_LIMIT_NS[0]),
            format_duration_ns(E1_P50_LIMIT_NS[1]),
            format_duration_ns(E1_P50_LIMIT_NS[2]),
            format_duration_ns(E5_P50_LIMIT_NS),
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   p2a:       E7 p50 <= {}, E8a <= {}, E8b <= {}, E4b <= {} with SCENE complete >= {E4B_MIN_COMPLETE_PERCENT:.0}%, E17a/E17b p50 <= E8b x {E17_P50_FACTOR:.1} with fanout/epochs/scanned == {E17_FANOUT:.0}/{E17_EPOCHS:.0}/{E17_SCANNED:.0}, TextSlot <= {TEXT_SLOT_LIMIT_BYTES:.0} B, upload <= {:.1} MB with the 1k/2k WARP probes matching instances == runs, runs == 1000/2000, quads == 19000/36000, quad stride == 20 B and upload == runs x 40 + quads x 20 + geometry; text memory is recorded as an observation (the global allocator cannot isolate the node-owned text objects yet)",
            format_duration_ns(E7_P50_LIMIT_NS),
            format_duration_ns(E8A_P50_LIMIT_NS),
            format_duration_ns(E8B_P50_LIMIT_NS),
            format_duration_ns(E4B_P50_LIMIT_NS),
            UPLOAD_LIMIT_BYTES / 1e6,
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!("   e2:        {E2_STAGE_NOTE}"),
    );
    output.line(
        StreamKind::Stdout,
        &format!("   e10:       {E10_STAGE_NOTE}"),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   s3b:       T p95 <= {} is adjudicated from the real S3 rows (`input_submit_ns`) with >= {S3B_MIN_SAMPLES:.0} injected input frames each; the headless {} / {} rows are T composition probes only (no renderer, no present) and are never the conclusion gate; T p99 is recorded as a NOTE; the 120 Hz T gate p95 <= {} is adjudicated from the 120 Hz S3 rows (`S3b_g7_selector_pointer_move_120hz` / `S3b_g7_selector_pointer_click_120hz`) and requires a 120 Hz panel; `SKIP 120HZ` is a NOTE, never a pass; {S3B_STAGE_NOTE}",
            format_duration_ns(S3B_P95_LIMIT_NS),
            S3B_MOVE_SCENE,
            S3B_CLICK_SCENE,
            format_duration_ns(S3B_120HZ_P95_LIMIT_NS),
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   s3:        end-to-end input latency p95 <= the measured period and p99 <= 2x the measured period, residual p95 <= {}, for {} and {} with >= {S3_MIN_SAMPLES:.0} injected input frames each on a 60 Hz panel (real window + DComp flip swapchain, on-screen instant = flip timestamp from GetLastPresentCount + DXGI GetFrameStatistics, flip.at >= completed_at and presented_at <= flip.at or the sample is dropped and counted); a missing 60 Hz row without `SKIP S3` is a hard failure, `SKIP S3` is only a NOTE; the 120 Hz rows {} / {} are adjudicated at p95 <= {} with residual p95 <= {} and >= {S3_MIN_SAMPLES:.0} frames when a 120 Hz panel is present, otherwise `SKIP 120HZ` keeps them a NOTE and never a pass; {S3_STAGE_NOTE}",
            format_duration_ns(S3_RESIDUAL_LIMIT_NS),
            S3_MOVE_60HZ_SCENE,
            S3_CLICK_60HZ_SCENE,
            S3_MOVE_120HZ_SCENE,
            S3_CLICK_120HZ_SCENE,
            format_duration_ns(S3_120HZ_P95_LIMIT_NS),
            format_duration_ns(S3_RESIDUAL_LIMIT_NS),
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   e15-hw:    non-WARP hardware GPU fill sweep p95 <= {} ({}; absolute record, the WARP <=1.1x relative rule does not apply); no non-WARP hardware GPU or no D3D12 timestamp prints `SKIP E15-HW` and is a NOTE, never a pass",
            format_duration_ns(E15_HW_GPU_P95_LIMIT_NS),
            E15_HW_ROW,
        ),
    );
}

fn dry_run_lines(output: &Output, pairs: u32, runs: u32) {
    for (index, command) in commands().iter().enumerate() {
        output.line(
            StreamKind::Stdout,
            &format!("  {}. cargo {}", index + 1, command.args.join(" ")),
        );
    }
    let next = commands().len() + 1;
    output.line(
        StreamKind::Stdout,
        &format!(
            "  {next}a. cargo bench -p ui_core --no-default-features --bench perf -- {OVERHEAD_BENCHMARK} --save-baseline {OVERHEAD_PAIR_ANCHOR}-<pair>"
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "  {next}b. cargo bench -p ui_core --no-default-features --features perf-probe --bench perf -- {OVERHEAD_BENCHMARK} --baseline {OVERHEAD_PAIR_ANCHOR}-<pair>"
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!("  {next}a and {next}b run {pairs} times, alternating anchor then probe"),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   rounds:   the plan above runs {runs} times; every section keeps the per-name median and the scene `samples` field is summed, then the {pairs} overhead pairs run"
        ),
    );
    output.line(
        StreamKind::Stdout,
        "   absolute: after the overhead pairs the E1 p50/slope, E5 p50, E1 paint_scanned, P2a text budgets (E7/E8a/E8b/E4b/E17), the 1k/2k glyph upload identities, text memory/TextSlot, upload, the real S3 rows (60 Hz: p95 <= measured period, p99 <= 2x period, residual p95 <= 100 us, S3b T p95 <= 0.8 ms; 120 Hz: p95 <= 8.3 ms, S3b T p95 <= 0.4 ms, or `SKIP 120HZ` NOTE), the E15 non-WARP hardware GPU p95 <= 8 ms absolute row (or `SKIP E15-HW` NOTE), the multi-window W1/W1b/W2/W2a CPU rows with their resubmitted-chunk counters, are evaluated from the merged SCENE/memory/gpu rows; the headless S3b_* rows are T composition probes only; E2 stays relative to the P0 baseline and E10 is hard-gated at p50 <= 3.0 ms (AD-024) next to its relative row",
    );
}

pub(super) fn run(
    root: &Path,
    output: &Output,
    config: &GatesConfig,
) -> Result<Vec<GateResult>, GateError> {
    let started = Instant::now();
    let path = baseline::baseline_path(root);
    let recorded_commit = baseline::recorded_commit(root)?;
    let mode = if config.dry_run {
        "dry run"
    } else if config.record {
        "record"
    } else {
        "compare"
    };
    output.line(StreamKind::Stdout, "== bench ==");
    output.line(
        StreamKind::Stdout,
        &format!(
            "   anchor build: cargo bench -p ui_core --no-default-features --bench perf -- --save-baseline {OVERHEAD_ANCHOR}"
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   probe build:  cargo bench -p ui_core --no-default-features --features perf-probe --bench perf -- --baseline {OVERHEAD_ANCHOR}"
        ),
    );
    let commit = recorded_commit.commit.clone();
    let device = baseline::device_description();
    output.line(StreamKind::Stdout, &format!("   commit:   {commit}"));
    output.line(StreamKind::Stdout, &format!("   device:   {device}"));
    output.line(
        StreamKind::Stdout,
        &format!("   mode:     {mode} (baseline: {})", path.display()),
    );
    output.line(StreamKind::Stdout, &format!("   runs:     {}", config.runs));
    if !config.notes.is_empty() {
        output.line(
            StreamKind::Stdout,
            &format!(
                "   notes:    {} appended to meta.notes after the generated bench notes",
                config.notes.len()
            ),
        );
        for note in &config.notes {
            output.line(StreamKind::Stdout, &format!("   note:     {note}"));
        }
    }
    output.line(
        StreamKind::Stdout,
        &format!(
            "   overhead: {} dedicated anchor/probe pairs of {OVERHEAD_BENCHMARK}, alternating `--save-baseline`/`--baseline <pair tag>`; the paired median change must stay within +/-{PROBE_OVERHEAD_PERCENT:.0}%",
            overhead_pairs(config)
        ),
    );
    output.line(
        StreamKind::Stdout,
        &format!(
            "   serially:  every bench target runs alone; the {} full perf rounds only supply the section values, and the overhead pairs run after them",
            config.runs
        ),
    );
    absolute_gate_lines(output);

    if config.dry_run {
        dry_run_lines(output, overhead_pairs(config), config.runs);
        output.line(
            StreamKind::Stdout,
            "   dry run: no command ran, nothing was compared or recorded",
        );
        return Ok(vec![GateResult {
            platform: Platform::Win,
            label: "bench(dry-run)".to_owned(),
            command: format!("{} planned commands", commands().len()),
            exit_code: Some(0),
            elapsed: started.elapsed(),
        }]);
    }

    let rounds = config.runs;
    let planned = commands();
    let total = planned.len();
    let mut results: Vec<GateResult> = Vec::with_capacity(total * rounds as usize + 1);
    let mut measured_runs: Vec<MeasuredData> = Vec::with_capacity(rounds as usize);
    for round in 0..rounds {
        let round_started = Instant::now();
        let mut captured: Vec<(BenchTarget, String)> = Vec::with_capacity(total);
        for (index, command) in planned.iter().enumerate() {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "---- [win] {}/{} round {}/{} cargo {}",
                    index + 1,
                    total,
                    round + 1,
                    rounds,
                    command.args.join(" ")
                ),
            );
            output.start_capture();
            let process = stream_command("cargo", &command.args, &[], root, Stdio::null(), output)?;
            let text = output.take_capture().unwrap_or_default();
            let result = GateResult {
                platform: Platform::Win,
                label: command.label.clone(),
                command: format!("cargo {}", command.args.join(" ")),
                exit_code: process.exit_code,
                elapsed: process.elapsed,
            };
            print_result(output, &result);
            if process.exit_code == Some(0) {
                captured.push((command.target, text));
            }
            results.push(result);
        }
        if captured.len() != total {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "   round {}/{}: a bench command failed, so this round is not used; {}",
                    round + 1,
                    rounds,
                    if config.record {
                        "the baseline is unchanged"
                    } else {
                        "the gate fails on the command failures"
                    }
                ),
            );
            return Ok(results);
        }
        measured_runs.push(parse_captured(&captured)?);
        output.line(
            StreamKind::Stdout,
            &format!(
                "   round {}/{}: {} for {total} bench commands",
                round + 1,
                rounds,
                format_elapsed(round_started.elapsed())
            ),
        );
    }

    let comparison_started = Instant::now();
    let measured = merge_runs(&measured_runs)?;
    output.line(
        StreamKind::Stdout,
        &format!(
            "   merged:   per-name median of {rounds} rounds for criterion/criterion_probe/scenes/memory/gpu; the scene `samples` field is summed over the rounds"
        ),
    );
    let overhead = sample_overhead(root, output, overhead_pairs(config))?;
    if config.record {
        output.line(StreamKind::Stdout, &overhead.render());
        if overhead.failed() {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "   record: skipped because the paired probe overhead moves {OVERHEAD_BENCHMARK} by {:+.2}%, outside the +/-{PROBE_OVERHEAD_PERCENT:.0}% budget",
                    overhead.change_percent
                ),
            );
            results.push(GateResult {
                platform: Platform::Win,
                label: "baseline(record)".to_owned(),
                command: format!("write {}", path.display()),
                exit_code: Some(1),
                elapsed: comparison_started.elapsed(),
            });
            return Ok(results);
        }
        let previous = PerfBaseline::load_or_skeleton(&path)?;
        let meta = BaselineMeta {
            schema_version: SCHEMA_VERSION,
            commit: Some(recorded_commit.commit),
            device: Some(baseline::device_description()),
            timestamp: Some(baseline::utc_timestamp_now()),
            notes: previous.meta.notes.clone(),
        };
        let baseline = build_baseline(&previous, &measured, config.runs, meta, &config.notes)?;
        let verification = compare(&baseline, &measured, Some(overhead));
        if verification.failures() > 0 {
            verification.render(output, &path, &baseline.meta);
            output.line(
                StreamKind::Stdout,
                "   record: skipped because the recorded baseline does not compare clean against its own measurements",
            );
            results.push(GateResult {
                platform: Platform::Win,
                label: "baseline(record)".to_owned(),
                command: format!("write {}", path.display()),
                exit_code: Some(1),
                elapsed: comparison_started.elapsed(),
            });
            return Ok(results);
        }
        baseline.save(&path)?;
        output.line(
            StreamKind::Stdout,
            &format!(
                "   recorded: criterion {}, criterion_probe {}, scenes {}, memory {}, gpu {} after {rounds} rounds",
                baseline.criterion.benchmarks.len(),
                baseline.criterion_probe.benchmarks.len(),
                baseline.scenes.benchmarks.len(),
                baseline.memory.benchmarks.len(),
                baseline.gpu.fill_sweep.len()
            ),
        );
        output.line(
            StreamKind::Stdout,
            &format!("   baseline: {}", path.display()),
        );
        output.line(
            StreamKind::Stdout,
            &format!(
                "   notes:    {} in meta.notes ({} from --note)",
                baseline.meta.notes.len(),
                config.notes.len()
            ),
        );
        results.push(GateResult {
            platform: Platform::Win,
            label: "baseline(record)".to_owned(),
            command: format!("write {}", path.display()),
            exit_code: Some(0),
            elapsed: comparison_started.elapsed(),
        });
    } else {
        let baseline = PerfBaseline::load(&path)?;
        let report = compare(&baseline, &measured, Some(overhead));
        report.render(output, &path, &baseline.meta);
        results.push(report.gate_result(Platform::Win, &path, comparison_started.elapsed()));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::gates::baseline::{StartupSection, StartupTier};

    fn record(name: &str, p50_ns: Option<f64>, p95_ns: Option<f64>) -> BenchmarkRecord {
        let mut record = BenchmarkRecord::empty(name);
        record.p50_ns = p50_ns;
        record.p95_ns = p95_ns;
        record
    }

    fn scene(name: &str, p50_ns: f64, p95_ns: f64, p99_ns: f64, samples: u32) -> BenchmarkRecord {
        let mut record = BenchmarkRecord::empty(name);
        record.p50_ns = Some(p50_ns);
        record.p95_ns = Some(p95_ns);
        record.p99_ns = Some(p99_ns);
        record.samples = Some(samples);
        record.frame_class = Some("bulk".to_owned());
        record.allocations = Some(10);
        record
    }

    fn memory_record(name: &str, live_bytes: u64, model_ratio: f64) -> MemoryRecord {
        MemoryRecord {
            name: name.to_owned(),
            nodes: Some(10_001),
            live_bytes: Some(live_bytes),
            peak_bytes: Some(live_bytes + 1_000),
            build_alloc_calls: Some(20_000),
            bytes_per_node: Some(100.0),
            model_ratio: Some(model_ratio),
            allocation_factor: None,
            retained_bytes: Some(0),
        }
    }

    fn gpu_record(name: &str, p50: u64, p95: u64) -> GpuRecord {
        GpuRecord {
            name: name.to_owned(),
            overdraw: Some(1),
            instances: Some(1),
            draw_calls: Some(1),
            coverage_px: Some(8_294_400),
            gpu_ns_p50: Some(p50),
            gpu_ns_p95: Some(p95),
            bytes_px: Some(128.0),
            uploaded_bytes: Some(0),
            samples: Some(GPU_MIN_MEASURED_FRAMES),
        }
    }

    fn startup_tier(samples: u32) -> StartupTier {
        StartupTier {
            samples,
            submit_p50_ns: 6_000_000,
            submit_p95_ns: 7_000_000,
            presented_p50_ns: Some(6_100_000),
            presented_p95_ns: Some(7_100_000),
            fully_drawn_p50_ns: Some(7_500_000),
            fully_drawn_p95_ns: Some(8_500_000),
            present_samples: samples,
            submit_samples: 0,
        }
    }

    fn startup_section() -> StartupSection {
        StartupSection {
            build: BaselineBuild::PerfProbe,
            features: probe_features(),
            subject: Some("ui_core_example_proxy".to_owned()),
            reason: Some("proxy".to_owned()),
            samples_ok: Some(31),
            samples_failed: Some(0),
            present_basis: Some("present".to_owned()),
            first_frame_missing_glyphs: Some(0),
            first_frame_total_glyphs: Some(2_000),
            first_frame_rasterized: Some(1_900),
            presented_ns: Some(9_000_000),
            ttid_p95_ns: Some(7_000_000),
            ttfd_p95_ns: Some(8_500_000),
            cold: Some(startup_tier(1)),
            warm: Some(startup_tier(30)),
        }
    }

    fn previous_baseline() -> PerfBaseline {
        let mut baseline = PerfBaseline::skeleton();
        baseline.startup = startup_section();
        baseline
    }

    fn scene_names() -> Vec<String> {
        let mut names = Vec::new();
        for prefix in SCENE_PREFIXES {
            names.push(format!("{prefix}_fixture"));
        }
        names.extend(SCENE_NAMES.iter().map(|name| (*name).to_owned()));
        names.push("S1_mount_to_commit_2k".to_owned());
        names.extend(FIRST_FRAME_NAMES.iter().map(|name| (*name).to_owned()));
        names.push("W0_window_a_full_frame".to_owned());
        names
    }

    fn observation(
        name: &str,
        scanned: Option<u64>,
        emitted: Option<u64>,
        counters: SceneCounters,
    ) -> SceneObservation {
        SceneObservation {
            name: name.to_owned(),
            paint: PaintCounts { scanned, emitted },
            counters,
        }
    }

    fn e17_counters() -> SceneCounters {
        SceneCounters {
            fanout: Some(1_000),
            epochs: Some(1),
            ..SceneCounters::default()
        }
    }

    fn glyph_counters(instances: u64, runs: u64, quads: u64, quad_bytes: u64) -> SceneCounters {
        SceneCounters {
            instances: Some(instances),
            glyph_runs: Some(runs),
            glyph_quads: Some(quads),
            glyph_quad_bytes: Some(quad_bytes),
            geometry_bytes: Some(0),
            ..SceneCounters::default()
        }
    }

    fn s3_counters() -> SceneCounters {
        SceneCounters {
            period_ns: Some(16_666_667),
            input_submit_ns: Some(60_000),
            input_action_ns: Some(2_000),
            residual_ns: Some(20_000),
            ..SceneCounters::default()
        }
    }

    fn s3b_probe_counters() -> SceneCounters {
        SceneCounters {
            input_submit_ns: Some(6_100),
            input_action_ns: Some(900),
            ..SceneCounters::default()
        }
    }

    fn set_scene_p50(measured: &mut MeasuredData, name: &str, p50: f64) {
        let record = measured
            .scenes
            .iter_mut()
            .find(|record| record.name == name)
            .expect("the scene row exists");
        record.p50_ns = Some(p50);
    }

    fn set_scene_p95(measured: &mut MeasuredData, name: &str, p95: f64) {
        let record = measured
            .scenes
            .iter_mut()
            .find(|record| record.name == name)
            .expect("the scene row exists");
        record.p95_ns = Some(p95);
    }

    fn set_scene_p99(measured: &mut MeasuredData, name: &str, p99: f64) {
        let record = measured
            .scenes
            .iter_mut()
            .find(|record| record.name == name)
            .expect("the scene row exists");
        record.p99_ns = Some(p99);
    }

    fn set_scene_samples(measured: &mut MeasuredData, name: &str, samples: u32) {
        let record = measured
            .scenes
            .iter_mut()
            .find(|record| record.name == name)
            .expect("the scene row exists");
        record.samples = Some(samples);
    }

    fn set_paint_scanned(measured: &mut MeasuredData, name: &str, scanned: Option<u64>) {
        let observation = measured
            .observations
            .iter_mut()
            .find(|observation| observation.name == name)
            .expect("the paint observation exists");
        observation.paint.scanned = scanned;
    }

    fn set_counters(measured: &mut MeasuredData, name: &str, counters: SceneCounters) {
        let observation = measured
            .observations
            .iter_mut()
            .find(|observation| observation.name == name)
            .expect("the scene observation exists");
        observation.counters = counters;
    }

    fn set_uploaded_bytes(measured: &mut MeasuredData, name: &str, uploaded: Option<u64>) {
        let record = measured
            .scenes
            .iter_mut()
            .find(|record| record.name == name)
            .expect("the scene row exists");
        record.uploaded_bytes = uploaded;
    }

    fn measured_full() -> MeasuredData {
        let mut measured = MeasuredData::empty();
        measured.s3_120_skip =
            Some("SKIP 120HZ 请求 120 Hz，但当前显示器实测 59.00 Hz（60hz）".to_owned());
        measured.e15_hw_skip = Some("SKIP E15-HW 本机没有可用的非 WARP hardware GPU".to_owned());
        measured.criterion = CRITERION_NAMES
            .iter()
            .map(|name| record(name, Some(1_000.0), Some(1_100.0)))
            .collect();
        measured.criterion_probe = CRITERION_NAMES
            .iter()
            .map(|name| record(name, Some(1_020.0), Some(1_120.0)))
            .collect();
        measured.scenes = scene_names()
            .iter()
            .map(|name| scene(name, 3_500.0, 4_000.0, 4_200.0, 40))
            .collect();
        measured.scenes.extend([
            scene("E1_single_color_1k", 2_800.0, 3_000.0, 3_200.0, 40),
            scene("E1_single_color_10k", 3_000.0, 3_300.0, 3_500.0, 40),
            scene("E1_single_color_50k", 3_100.0, 3_400.0, 3_600.0, 40),
            scene(E5_SCENE_NAME, 2_000.0, 2_500.0, 3_000.0, 40),
            scene(E7_SCENE_NAME, 600_000.0, 700_000.0, 800_000.0, 40),
            scene(E8A_SCENE_NAME, 3_000_000.0, 3_600_000.0, 3_900_000.0, 40),
            scene(E8B_SCENE_NAME, 2_200_000.0, 2_500_000.0, 2_700_000.0, 40),
            scene(E4B_SCENE_NAME, 8_000_000.0, 9_000_000.0, 9_500_000.0, 40),
            scene(E4C_SCENE_NAME, 1_500_000.0, 2_200_000.0, 2_500_000.0, 40),
            scene(S4_SCENE_NAME, 2_000.0, 4_000.0, 5_000.0, 40),
            scene(E10_SCENE_NAME, 2_960_000.0, 3_100_000.0, 3_300_000.0, 40),
            scene(E17A_SCENE_NAME, 3_000_000.0, 3_300_000.0, 3_500_000.0, 40),
            scene(E17B_SCENE_NAME, 3_200_000.0, 3_500_000.0, 3_700_000.0, 40),
            scene(S3B_MOVE_SCENE, 4_400.0, 6_100.0, 7_600.0, 1_024),
            scene(S3B_CLICK_SCENE, 3_000.0, 3_500.0, 4_500.0, 1_024),
            scene(
                S3_MOVE_60HZ_SCENE,
                9_000_000.0,
                16_600_000.0,
                16_700_000.0,
                1_000,
            ),
            scene(
                S3_CLICK_60HZ_SCENE,
                9_100_000.0,
                16_620_000.0,
                16_700_000.0,
                1_000,
            ),
            scene("W1_single_window_10k_bulk_frame", 412.0, 819.0, 1_077.0, 40),
            scene(
                "W1_window_a_4k_popup_animation",
                2_000_000.0,
                3_000_000.0,
                3_500_000.0,
                40,
            ),
            scene(
                "W1_window_a_4k_popup_repaint",
                2_100_000.0,
                3_100_000.0,
                3_600_000.0,
                40,
            ),
            scene(
                "W1_window_b_1440p_virtual_list_scroll",
                2_200_000.0,
                3_200_000.0,
                3_700_000.0,
                40,
            ),
            scene(
                "W1_gpu_two_windows_total",
                8_697_800.0,
                12_343_500.0,
                13_268_100.0,
                40,
            ),
            scene(
                "W1_gpu_two_windows_upload",
                69_200.0,
                132_900.0,
                158_000.0,
                40,
            ),
            scene(
                "W1b_four_windows_total_ui_thread",
                28_500.0,
                50_222.0,
                108_727.0,
                40,
            ),
            scene("W2_create_window_cpu", 50_000.0, 100_000.0, 150_000.0, 40),
            scene(
                "W2_second_window_first_frame",
                2_110_200.0,
                5_751_500.0,
                12_501_900.0,
                40,
            ),
            scene(
                "W2_window_a_animation_baseline",
                3_924.0,
                5_532.0,
                8_500.0,
                40,
            ),
            scene(
                "W2_window_a_frame_during_create",
                16_700.0,
                59_600.0,
                146_300.0,
                40,
            ),
            scene(
                "W2_window_a_frame_after_destroy",
                15_600.0,
                39_700.0,
                71_600.0,
                40,
            ),
            scene(
                "W2a_window_a_dpi_frame",
                83_500.0,
                202_800.0,
                1_248_400.0,
                40,
            ),
            scene("W2a_window_b_isolation", 5_800.0, 87_900.0, 1_707_200.0, 40),
            scene(
                "W3_window_a_input_submit_t",
                7_900.0,
                15_700.0,
                132_900.0,
                1_200,
            ),
            scene("W3_window_b_scroll_frame", 19_789.0, 40_614.0, 55_779.0, 40),
            scene(
                "W4_four_windows_static_round",
                1_763.0,
                2_751.0,
                4_068.0,
                40,
            ),
            scene(
                "W2_second_window_first_visible",
                6_338_600.0,
                7_768_300.0,
                7_768_300.0,
                12,
            ),
            scene(
                "W1b_gpu_four_windows_total",
                3_990_700.0,
                7_093_600.0,
                7_093_600.0,
                8,
            ),
            scene("W4_window_0_gpu_target", 55.0, 100.0, 8_700.0, 40),
            scene("W4_window_1_gpu_target", 55.0, 100.0, 100.0, 40),
            scene("W4_window_2_gpu_target", 55.0, 100.0, 100.0, 40),
            scene("W4_window_3_gpu_target", 55.0, 100.0, 100.0, 40),
            scene("W4_process_resident", 200.0, 300.0, 1_600.0, 40),
        ]);
        let mut upload = scene("E8b_upload_warp", 900_000.0, 1_000_000.0, 1_100_000.0, 8);
        upload.uploaded_bytes = Some(420_000);
        measured.scenes.push(upload);
        let mut upload_2k = scene("E8b_upload_warp_2k", 950_000.0, 1_050_000.0, 1_150_000.0, 8);
        upload_2k.uploaded_bytes = Some(800_000);
        measured.scenes.push(upload_2k);
        measured.observations = vec![
            observation(
                "E1_single_color_1k",
                Some(1),
                Some(1),
                SceneCounters::default(),
            ),
            observation(
                "E1_single_color_10k",
                Some(1),
                Some(1),
                SceneCounters::default(),
            ),
            observation(
                "E1_single_color_50k",
                Some(1),
                Some(1),
                SceneCounters::default(),
            ),
            observation(E5_SCENE_NAME, Some(2), Some(2), SceneCounters::default()),
            observation(
                E4B_SCENE_NAME,
                None,
                None,
                SceneCounters {
                    pending: Some(20),
                    complete: Some(96),
                    ..SceneCounters::default()
                },
            ),
            observation(E17A_SCENE_NAME, Some(1_000), Some(1_000), e17_counters()),
            observation(E17B_SCENE_NAME, Some(1_000), Some(1_000), e17_counters()),
            observation(
                "E8b_upload_warp",
                None,
                None,
                glyph_counters(1_000, 1_000, 19_000, 380_000),
            ),
            observation(
                "E8b_upload_warp_2k",
                None,
                None,
                glyph_counters(2_000, 2_000, 36_000, 720_000),
            ),
            observation(S3B_MOVE_SCENE, None, None, s3b_probe_counters()),
            observation(S3B_CLICK_SCENE, None, None, s3b_probe_counters()),
            observation(S3_MOVE_60HZ_SCENE, None, None, s3_counters()),
            observation(S3_CLICK_60HZ_SCENE, None, None, s3_counters()),
            observation(
                "W1_window_a_4k_popup_animation",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(0),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W1_window_a_4k_popup_repaint",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(0),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W1_window_b_1440p_virtual_list_scroll",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(0),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W2_window_a_frame_during_create",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(0),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W2_window_a_frame_after_destroy",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(0),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W2a_window_a_dpi_frame",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(63),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W2a_window_b_isolation",
                None,
                None,
                SceneCounters {
                    resubmitted_chunks: Some(0),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W1b_four_windows_total_ui_thread",
                None,
                None,
                SceneCounters {
                    deferrals: Some(2),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W4_window_0_gpu_target",
                None,
                None,
                SceneCounters {
                    gpu_bytes: Some(33_177_600),
                    gpu_budget_bytes: Some(238_550_400),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W4_window_1_gpu_target",
                None,
                None,
                SceneCounters {
                    gpu_bytes: Some(14_745_600),
                    gpu_budget_bytes: Some(164_822_400),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W4_window_2_gpu_target",
                None,
                None,
                SceneCounters {
                    gpu_bytes: Some(9_437_184),
                    gpu_budget_bytes: Some(143_588_736),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W4_window_3_gpu_target",
                None,
                None,
                SceneCounters {
                    gpu_bytes: Some(14_745_600),
                    gpu_budget_bytes: Some(164_822_400),
                    ..SceneCounters::default()
                },
            ),
            observation(
                "W4_process_resident",
                None,
                None,
                SceneCounters {
                    rss_bytes: Some(151_334_912),
                    ..SceneCounters::default()
                },
            ),
        ];
        measured.memory.text_slot_bytes = Some(104);
        measured.memory.benchmarks = vec![memory_record("containers_10k", 1_000_000, 1.25)];
        measured.text_memory = TextMemory {
            per_node_1k: Some(400.0),
            per_node_5k: Some(410.0),
            unique_per_node_1k: Some(18_000.0),
            unique_per_node_5k: Some(16_900.0),
        };
        measured.gpu.adapter = Some("warp".to_owned());
        measured.gpu.adapter_name = Some("Microsoft Basic Render Driver".to_owned());
        measured.gpu.measured_frames = Some(GPU_MIN_MEASURED_FRAMES);
        measured.gpu.fill_sweep = vec![gpu_record("quad_overdraw_1", 500_000, 600_000)];
        measured
    }

    fn meta() -> BaselineMeta {
        BaselineMeta {
            schema_version: SCHEMA_VERSION,
            commit: Some("abc".to_owned()),
            device: Some("test device".to_owned()),
            timestamp: Some("2026-01-01T00:00:00Z".to_owned()),
            notes: Vec::new(),
        }
    }

    fn overhead(change_percent: f64) -> OverheadRow {
        OverheadRow {
            anchor_ns: 1_000_000.0,
            probe_ns: 1_010_000.0,
            change_percent,
            pairs: OVERHEAD_COMPARE_PAIRS,
            minimum_percent: change_percent,
            maximum_percent: change_percent,
            standard_error_percent: 0.0,
            elapsed: Duration::from_secs(90),
        }
    }

    fn recorded_baseline() -> PerfBaseline {
        build_baseline(&previous_baseline(), &measured_full(), 3, meta(), &[])
            .expect("build the recorded baseline")
    }

    #[test]
    fn the_bench_step_runs_the_paired_criterion_builds_then_the_probe_benches_and_the_gpu_gate() {
        let commands = commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| format!("cargo {}", command.args.join(" ")))
                .collect::<Vec<_>>(),
            [
                "cargo bench -p ui_core --no-default-features --bench perf -- --save-baseline p0-anchor",
                "cargo bench -p ui_core --no-default-features --features perf-probe --bench perf -- --baseline p0-anchor",
                "cargo bench -p ui_core --no-default-features --features perf-probe --bench scenes",
                "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench input_latency",
                "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench input_present_latency",
                "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench input_present_latency -- --refresh 120",
                "cargo bench -p ui_core --no-default-features --features perf-probe --bench first_frame",
                "cargo bench -p ui_core --no-default-features --features perf-probe --bench memory",
                "cargo bench -p ui_core --no-default-features --features perf-probe,fake-second-window --bench window_bench",
                "cargo bench -p ui_core --no-default-features --features perf-probe,automation --bench multi_window",
                "cargo run --release -p ui_core --no-default-features --features perf-probe --example gpu_gate -- --warp --frames 120",
                "cargo run --release -p ui_core --no-default-features --features perf-probe --example gpu_gate",
            ]
        );
    }

    #[test]
    fn the_criterion_anchor_is_the_no_feature_build_and_the_probe_compares_against_it() {
        let commands = commands();
        assert!(
            !commands[0]
                .args
                .iter()
                .any(|argument| argument == "--features"),
            "the anchor must run without features"
        );
        assert!(
            commands[1]
                .args
                .iter()
                .any(|argument| argument == "perf-probe")
        );
        assert!(
            commands[0]
                .args
                .iter()
                .any(|argument| argument == OVERHEAD_ANCHOR)
        );
        assert!(
            commands[1]
                .args
                .iter()
                .any(|argument| argument == "--baseline")
        );
        assert_eq!(commands[0].target, BenchTarget::Criterion);
        assert_eq!(commands[1].target, BenchTarget::CriterionProbe);
    }

    #[test]
    fn criterion_output_yields_the_median_and_the_upper_bound() {
        let output = "\
Benchmarking idle_frame
Benchmarking idle_frame: Warming up for 1.0000 s
Benchmarking idle_frame: Collecting 50 samples in estimated 5.0000 s (10M iterations)
idle_frame              time:   [498.32 ns 500.12 ns 502.01 ns]
                        thrpt:  [1.9985 Gelem/s 2.0000 Gelem/s 2.0070 Gelem/s]

Benchmarking frame_full_10k: Collecting 50 samples in estimated 5.0000 s (3.3k iterations)
frame_full_10k          time:   [1.5010 ms 1.5100 ms 1.6020 ms]
";
        let parsed = parse_criterion_output(output);
        assert_eq!(
            parsed.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["idle_frame", "frame_full_10k"]
        );
        assert_eq!(parsed[0].p50_ns, Some(500.12));
        assert_eq!(parsed[0].p95_ns, Some(502.01));
        assert_eq!(parsed[1].p50_ns, Some(1_510_000.0));
        assert_eq!(parsed[1].p95_ns, Some(1_602_000.0));
        assert_eq!(parsed[0].p99_ns, None);
        assert_eq!(parsed[0].samples, None);
    }

    #[test]
    fn the_paired_criterion_change_row_is_parsed_for_the_overhead_benchmark() {
        let output = "\
frame_incremental_10k   time:   [1.0000 ms 1.1000 ms 1.2000 ms]
                        change: [−3.0000% −2.0000% −1.0000%] (p = 0.00 < 0.05)
                        Performance has improved.
frame_full_10k          time:   [1.5010 ms 1.5100 ms 1.6020 ms]
                        change: [−2.5000% +1.2345% +3.0000%] (p = 0.03 < 0.05)
                        No change in performance detected.
";
        assert_eq!(parse_change(output, OVERHEAD_BENCHMARK), Some(1.2345));
        assert_eq!(parse_change(output, "frame_incremental_10k"), Some(-2.0));
        assert_eq!(parse_change(output, "missing_benchmark"), None);
        assert_eq!(
            parse_change("no change row here\n", OVERHEAD_BENCHMARK),
            None
        );
    }

    #[test]
    fn criterion_negative_changes_are_parsed_through_its_unicode_minus() {
        assert_eq!(
            change_values(
                "                        change: [−18.470% −4.1019% +12.463%] (p = 0.63 > 0.05)"
            ),
            Some([-18.47, -4.1019, 12.463])
        );
        assert_eq!(
            change_values("                        change: [−21.747% −8.3324% +7.5327%]"),
            Some([-21.747, -8.3324, 7.5327])
        );
        assert_eq!(
            change_values("                        change: [+4.1068% +6.8232% +9.6557%]"),
            Some([4.1068, 6.8232, 9.6557])
        );
    }

    #[test]
    fn the_overhead_budget_comes_from_the_paired_median_not_from_a_single_point_estimate() {
        let within = overhead(4.5);
        assert!(!within.failed());
        assert_eq!(within.verdict(), ComparisonVerdict::Pass);
        let over = overhead(-5.5);
        assert!(over.failed());
        assert_eq!(over.verdict(), ComparisonVerdict::Fail);
        let rendered = over.render();
        assert!(rendered.contains("pairs"), "{rendered}");
        assert!(rendered.contains("standard error"), "{rendered}");
    }

    fn config(args: &[&str]) -> GatesConfig {
        crate::gates::parse_args(args.iter().map(|argument| (*argument).to_owned()))
            .expect("a parsed gate config")
    }

    fn overhead_samples(changes: &[f64]) -> Vec<OverheadSample> {
        changes
            .iter()
            .map(|change| OverheadSample {
                anchor_ns: 1_000_000.0,
                probe_ns: 1_000_000.0 * (1.0 + change / 100.0),
                change_percent: *change,
                from_criterion_change: true,
            })
            .collect()
    }

    #[test]
    fn fifteen_noisy_pairs_with_a_negative_median_pass_the_overhead_gate() {
        let changes = [
            -16.0, -12.0, -8.0, -5.5, -3.0, -2.0, -1.0, -0.1, 0.5, 1.0, 2.0, 4.0, 6.0, 9.0, 12.0,
        ];
        let samples = overhead_samples(&changes);
        let row = overhead_row(&samples, Duration::from_secs(200)).expect("a sampled overhead");
        assert_eq!(row.pairs, OVERHEAD_RECORD_PAIRS);
        assert_eq!(row.change_percent, -0.1);
        assert_eq!(row.minimum_percent, -16.0);
        assert_eq!(row.maximum_percent, 12.0);
        assert!(row.standard_error_percent > 0.0);
        assert!(!row.failed());
        assert_eq!(row.verdict(), ComparisonVerdict::Pass);
        assert_eq!(
            compare(&recorded_baseline(), &measured_full(), Some(row)).failures(),
            0
        );
    }

    #[test]
    fn a_median_over_the_budget_fails_even_when_noise_dips_below_the_budget() {
        let changes = [
            -16.0, -12.0, -8.0, -6.0, -2.0, -1.0, 0.0, 8.3, 9.0, 9.5, 10.0, 11.0, 12.0, 13.0, 14.0,
        ];
        let samples = overhead_samples(&changes);
        let row = overhead_row(&samples, Duration::from_secs(200)).expect("a sampled overhead");
        assert_eq!(row.pairs, OVERHEAD_RECORD_PAIRS);
        assert_eq!(row.change_percent, 8.3);
        assert!(row.failed());
        assert_eq!(row.verdict(), ComparisonVerdict::Fail);
        assert_eq!(
            compare(&recorded_baseline(), &measured_full(), Some(row)).failures(),
            1
        );
    }

    #[test]
    fn a_compare_run_samples_nine_dedicated_pairs_and_a_record_fifteen() {
        let compare = config(&["--platform", "win", "--scope", "ui_core", "--step", "bench"]);
        assert_eq!(overhead_pairs(&compare), OVERHEAD_COMPARE_PAIRS);
        assert_eq!(OVERHEAD_COMPARE_PAIRS, 9);
        let record = config(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--record",
        ]);
        assert_eq!(overhead_pairs(&record), OVERHEAD_RECORD_PAIRS);
        let five = config(&[
            "--platform",
            "win",
            "--scope",
            "ui_core",
            "--step",
            "bench",
            "--record",
            "--runs",
            "5",
        ]);
        assert_eq!(overhead_pairs(&five), OVERHEAD_RECORD_PAIRS);
    }

    #[test]
    fn the_median_at_the_budget_edge_still_passes() {
        let row = overhead_row(
            &overhead_samples(&[-2.1, 5.0, 6.8]),
            Duration::from_secs(45),
        )
        .expect("a median overhead");
        assert_eq!(row.change_percent, 5.0);
        assert!(!row.failed());
        assert_eq!(row.verdict(), ComparisonVerdict::Pass);
    }

    #[test]
    fn a_median_past_the_budget_fails_the_gate() {
        let row = overhead_row(&overhead_samples(&[4.0, 5.5, 6.0]), Duration::from_secs(45))
            .expect("a median overhead");
        assert_eq!(row.change_percent, 5.5);
        assert!(row.failed());
        assert_eq!(row.verdict(), ComparisonVerdict::Fail);
        assert_eq!(
            compare(&recorded_baseline(), &measured_full(), Some(row)).failures(),
            1
        );
    }

    #[test]
    fn a_pair_without_a_change_row_falls_back_to_the_p50_ratio() {
        let anchor = "frame_full_10k          time:   [1.5000 ms 1.5000 ms 1.6000 ms]\n";
        let probe = "frame_full_10k          time:   [1.5300 ms 1.5300 ms 1.6300 ms]\n";
        let sample = overhead_sample(anchor, probe).expect("a fallback ratio pair");
        assert!(!sample.from_criterion_change);
        assert_eq!(sample.anchor_ns, 1_500_000.0);
        assert_eq!(sample.probe_ns, 1_530_000.0);
        assert!((sample.change_percent - 2.0).abs() < 1e-9);
        assert!(
            overhead_pair_line(1, OVERHEAD_COMPARE_PAIRS, sample).contains("(+2.00%, p50 ratio)")
        );
    }

    #[test]
    fn a_pair_with_a_change_row_uses_criterions_point_estimate() {
        let anchor = "frame_full_10k          time:   [1.5000 ms 1.5000 ms 1.6000 ms]\n";
        let probe = "\
frame_full_10k          time:   [1.5300 ms 1.5300 ms 1.6300 ms]
                        change: [−1.0000% +2.0000% +4.0000%] (p = 0.03 < 0.05)
";
        let sample = overhead_sample(anchor, probe).expect("a criterion change pair");
        assert!(sample.from_criterion_change);
        assert_eq!(sample.change_percent, 2.0);
        assert_eq!(sample.anchor_ns, 1_500_000.0);
        assert_eq!(sample.probe_ns, 1_530_000.0);
    }

    #[test]
    fn a_pair_without_a_time_row_is_a_protocol_error() {
        assert!(matches!(
            overhead_sample(
                "no time row here\n",
                "frame_full_10k          time:   [1.0000 ms 1.0000 ms 1.0000 ms]\n"
            ),
            Err(GateError::BenchNoOutput {
                target: "criterion",
                ..
            })
        ));
        assert!(matches!(
            overhead_sample(
                "frame_full_10k          time:   [1.0000 ms 1.0000 ms 1.0000 ms]\n",
                "no time row here\n"
            ),
            Err(GateError::BenchNoOutput {
                target: "criterion_probe",
                ..
            })
        ));
    }

    #[test]
    fn the_standard_error_of_the_pair_changes_uses_the_sample_deviation() {
        assert_eq!(standard_error(&[1.0]), 0.0);
        assert_eq!(standard_error(&[2.0, 2.0, 2.0]), 0.0);
        assert!((standard_error(&[1.0, 3.0]) - 1.0).abs() < 1e-12);
        assert!(standard_error(&[6.84, 4.98, -2.06]) > 2.7);
    }

    #[test]
    fn the_overhead_row_reports_every_pair_the_median_the_range_the_error_and_the_time() {
        let samples = overhead_samples(&[6.84, 4.98, -2.06]);
        assert_eq!(
            overhead_pair_line(1, 3, samples[0]),
            "   overhead pair 1/3: 1.0000 ms -> 1.0684 ms (+6.84%, criterion change)"
        );
        assert_eq!(
            overhead_pair_line(3, 3, samples[2]),
            "   overhead pair 3/3: 1.0000 ms -> 979.400 µs (-2.06%, criterion change)"
        );
        let row = overhead_row(&samples, Duration::from_secs(45)).expect("a median overhead");
        assert_eq!(row.change_percent, 4.98);
        assert_eq!(row.minimum_percent, -2.06);
        assert_eq!(row.maximum_percent, 6.84);
        assert_eq!(row.pairs, 3);
        assert_eq!(row.anchor_ns, 1_000_000.0);
        let rendered = row.render();
        assert!(rendered.contains("3 pairs"), "{rendered}");
        assert!(rendered.contains("range -2.06%..+6.84%"), "{rendered}");
        assert!(rendered.contains("standard error 2.71%"), "{rendered}");
        assert!(rendered.contains("sampled in 45.0s"), "{rendered}");
    }

    #[test]
    fn multiple_bench_runs_keep_the_per_name_median_and_sum_the_samples() {
        let first = vec![scene("E5_fixture", 100.0, 200.0, 300.0, 40)];
        let second = vec![scene("E5_fixture", 300.0, 400.0, 500.0, 40)];
        let third = vec![scene("E5_fixture", 200.0, 300.0, 400.0, 40)];
        let merged = merge_benchmarks("scenes", &[&first, &second, &third]).expect("merge");
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].p50_ns, Some(200.0));
        assert_eq!(merged[0].p95_ns, Some(300.0));
        assert_eq!(merged[0].p99_ns, Some(400.0));
        assert_eq!(merged[0].samples, Some(120));
        assert_eq!(merged[0].frame_class.as_deref(), Some("bulk"));
    }

    #[test]
    fn three_bench_rounds_merge_every_section_by_per_name_median() {
        fn shifted(
            criterion_p50: f64,
            scene_p50: f64,
            live_bytes: u64,
            gpu_p50: u64,
        ) -> MeasuredData {
            let mut measured = measured_full();
            for record in &mut measured.criterion {
                record.p50_ns = Some(criterion_p50);
            }
            for record in &mut measured.criterion_probe {
                record.p50_ns = Some(criterion_p50 + 20.0);
            }
            for record in &mut measured.scenes {
                record.p50_ns = Some(scene_p50);
            }
            measured.memory.benchmarks[0].live_bytes = Some(live_bytes);
            measured.gpu.fill_sweep[0].gpu_ns_p50 = Some(gpu_p50);
            measured
        }
        let merged = merge_runs(&[
            shifted(100.0, 3_000.0, 900, 400),
            shifted(900.0, 7_000.0, 1_100, 600),
            shifted(200.0, 4_000.0, 1_000, 500),
        ])
        .expect("merge three rounds");
        assert_eq!(merged.criterion[0].p50_ns, Some(200.0));
        assert_eq!(merged.criterion_probe[0].p50_ns, Some(220.0));
        assert_eq!(merged.scenes[0].p50_ns, Some(4_000.0));
        assert_eq!(merged.scenes[0].samples, Some(120));
        assert_eq!(merged.memory.benchmarks[0].live_bytes, Some(1_000));
        assert_eq!(merged.gpu.fill_sweep[0].gpu_ns_p50, Some(500));
    }

    #[test]
    fn a_single_noisy_round_is_eliminated_by_the_compare_median() {
        let baseline = recorded_baseline();
        let mut noisy = measured_full();
        for record in &mut noisy.scenes {
            record.p50_ns = record.p50_ns.map(|p50| p50 * 3.0);
        }
        let noisy_only = compare(&baseline, &noisy, Some(overhead(0.0)));
        assert!(noisy_only.failures() > 0);
        let merged =
            merge_runs(&[measured_full(), noisy, measured_full()]).expect("merge three rounds");
        let report = compare(&baseline, &merged, Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert_eq!(report.explanations(), 0);
    }

    #[test]
    fn runs_that_disagree_on_a_measured_field_or_frame_class_are_rejected() {
        let first = vec![record("idle_frame", Some(100.0), Some(200.0))];
        let missing = Vec::new();
        assert!(matches!(
            merge_benchmarks("criterion", &[&first, &missing]),
            Err(GateError::BenchInconsistent {
                field: "presence",
                ..
            })
        ));
        let mut changed = record("idle_frame", Some(100.0), Some(200.0));
        changed.p50_ns = None;
        assert!(matches!(
            merge_benchmarks("criterion", &[&first, &[changed]]),
            Err(GateError::BenchInconsistent {
                field: "p50_ns",
                ..
            })
        ));
        let mut different_class = scene("E5_fixture", 100.0, 200.0, 300.0, 40);
        different_class.frame_class = Some("none".to_owned());
        let base = vec![scene("E5_fixture", 100.0, 200.0, 300.0, 40)];
        assert!(matches!(
            merge_benchmarks("scenes", &[&base, &[different_class]]),
            Err(GateError::BenchInconsistent {
                field: "frame_class",
                ..
            })
        ));
    }

    #[test]
    fn scene_lines_parse_every_field_including_samples_and_a_null_frame_class() {
        let output = "\
# build: perf-probe=true
SCENE E1_single_color_1k p50_ns=3500 p95_ns=4000 p99_ns=4200 frame_class=bulk uploaded_bytes=1024 allocs=10 scanned=1 emitted=1 samples=40
SCENE E8b_text_1k_repeat p50_ns=1500000 p95_ns=1600000 p99_ns=1700000 frame_class=null uploaded_bytes=null allocs=null scanned=null emitted=null samples=12
";
        let parsed = parse_scene_output(output, BenchTarget::Scenes).expect("parse the scenes");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].record.p50_ns, Some(3500.0));
        assert_eq!(parsed[0].record.samples, Some(40));
        assert_eq!(parsed[0].record.frame_class.as_deref(), Some("bulk"));
        assert_eq!(parsed[0].record.uploaded_bytes, Some(1024));
        assert_eq!(parsed[0].record.allocations, Some(10));
        assert_eq!(
            parsed[0].paint,
            PaintCounts {
                scanned: Some(1),
                emitted: Some(1)
            }
        );
        assert_eq!(parsed[1].record.frame_class, None);
        assert_eq!(parsed[1].record.samples, Some(12));
        assert_eq!(parsed[1].record.uploaded_bytes, None);
        assert_eq!(parsed[1].paint, PaintCounts::default());
    }

    #[test]
    fn scene_lines_parse_the_p2a_machine_fields_and_accept_missing_ones() {
        let output = "\
SCENE E4b_dpr_500_text_5frames p50_ns=8000000 p95_ns=9000000 p99_ns=9500000 frame_class=bulk uploaded_bytes=null allocs=32 scanned=null emitted=null fanout=null epochs=null pending=20 complete=96 samples=40
SCENE E17b_atlas_page_evict p50_ns=3200000 p95_ns=3300000 p99_ns=3400000 frame_class=bulk uploaded_bytes=null allocs=12 scanned=1000 emitted=1000 fanout=1000 epochs=1 pending=null complete=null samples=40
SCENE E7_text_320 p50_ns=600000 p95_ns=700000 p99_ns=800000 frame_class=text uploaded_bytes=null allocs=null samples=40
";
        let parsed =
            parse_scene_output(output, BenchTarget::Scenes).expect("parse the P2a machine fields");
        assert_eq!(parsed[0].counters.pending, Some(20));
        assert_eq!(parsed[0].counters.complete, Some(96));
        assert_eq!(parsed[0].counters.fanout, None);
        assert_eq!(parsed[1].counters.fanout, Some(1_000));
        assert_eq!(parsed[1].counters.epochs, Some(1));
        assert_eq!(parsed[1].paint.scanned, Some(1_000));
        assert_eq!(parsed[2].counters, SceneCounters::default());
        assert!(matches!(
            parse_scene_output(
                "SCENE broken p50_ns=1 p95_ns=2 p99_ns=3 frame_class=bulk uploaded_bytes=null allocs=null fanout=many samples=4\n",
                BenchTarget::Scenes
            ),
            Err(GateError::BenchValue {
                target: "scenes",
                field: "fanout",
                ..
            })
        ));
    }

    #[test]
    fn scene_lines_parse_the_window_budget_and_deferral_fields() {
        let output = "\
SCENE W4_window_0_gpu_target p50_ns=55 p95_ns=100 p99_ns=8700 frame_class=null uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=null resubmitted=null deferrals=null rss_bytes=null gpu_bytes=33177600 gpu_budget=238550400 samples=40
SCENE W4_process_resident p50_ns=200 p95_ns=300 p99_ns=1600 frame_class=null uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=null resubmitted=null deferrals=null rss_bytes=151334912 gpu_bytes=null gpu_budget=null samples=40
SCENE W1b_four_windows_total_ui_thread p50_ns=124950 p95_ns=160225 p99_ns=211250 frame_class=null uploaded_bytes=null allocs=63 scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=null resubmitted=null deferrals=329 rss_bytes=null gpu_bytes=null gpu_budget=null samples=40
";
        let parsed =
            parse_scene_output(output, BenchTarget::MultiWindow).expect("parse the W fields");
        assert_eq!(parsed[0].counters.gpu_bytes, Some(33_177_600));
        assert_eq!(parsed[0].counters.gpu_budget_bytes, Some(238_550_400));
        assert_eq!(parsed[0].counters.deferrals, None);
        assert_eq!(parsed[1].counters.rss_bytes, Some(151_334_912));
        assert_eq!(parsed[2].counters.deferrals, Some(329));
        assert_eq!(parsed[2].record.allocations, Some(63));
    }

    #[test]
    fn a_scene_line_without_the_optional_paint_counts_still_parses() {
        let output = "\
SCENE E1_single_color_1k p50_ns=2800 p95_ns=3000 p99_ns=3200 frame_class=bulk uploaded_bytes=null allocs=0 samples=40
";
        let parsed =
            parse_scene_output(output, BenchTarget::Scenes).expect("parse the legacy line");
        assert_eq!(parsed[0].paint, PaintCounts::default());
        assert_eq!(parsed[0].record.allocations, Some(0));
    }

    #[test]
    fn a_scene_line_missing_a_field_is_a_protocol_error() {
        assert!(matches!(
            parse_scene_output(
                "SCENE broken p50_ns=3500 p95_ns=4000 p99_ns=4200 frame_class=bulk\n",
                BenchTarget::Scenes
            ),
            Err(GateError::BenchField {
                target: "scenes",
                field: "samples"
            })
        ));
        assert!(matches!(
            parse_scene_output(
                "SCENE broken p50_ns=3500 p95_ns=4000 p99_ns=4200 uploaded_bytes=null allocs=null samples=4\n",
                BenchTarget::Scenes
            ),
            Err(GateError::BenchField {
                target: "scenes",
                field: "frame_class"
            })
        ));
        assert!(matches!(
            parse_scene_output(
                "SCENE broken p50_ns=3500 p95_ns=4000 p99_ns=4200 frame_class=bulk samples=0\n",
                BenchTarget::Scenes
            ),
            Err(GateError::BenchValue {
                target: "scenes",
                field: "samples",
                ..
            })
        ));
        assert!(matches!(
            parse_scene_output(
                "SCENE broken p50_ns=3500 p95_ns=4000 p99_ns=4200 frame_class=bulk samples=4 extra=1\n",
                BenchTarget::Scenes
            ),
            Err(GateError::BenchLine {
                target: "scenes",
                ..
            })
        ));
    }

    #[test]
    fn a_duplicate_scene_name_is_rejected() {
        let output = "\
SCENE scene_a p50_ns=1 p95_ns=2 p99_ns=3 frame_class=bulk uploaded_bytes=null allocs=null samples=4
SCENE scene_a p50_ns=1 p95_ns=2 p99_ns=3 frame_class=bulk uploaded_bytes=null allocs=null samples=4
";
        assert!(matches!(
            parse_scene_output(output, BenchTarget::Scenes),
            Err(GateError::BenchDuplicate { target: "scenes", name }) if name == "scene_a"
        ));
    }

    fn memory_fixture() -> String {
        json!({
            "profile": "release",
            "text_slot_bytes": 104,
            "size_of": [{"name": "TextSlot", "bytes": 104}],
            "size_of_unavailable": [],
            "notes": [],
            "scenarios": [
                {
                    "scenario": "containers_10k",
                    "nodes": 10002,
                    "nodes_basis": "NodeTree::len() 含 root：10k 夹具实测 nodes=10002（root + 窗口固定节点 + 夹具 10k）",
                    "model_bytes_per_node": 657,
                    "model_live_bytes": 6571314,
                    "live_bytes": 25382761,
                    "peak_bytes": 31597265,
                    "alloc_calls": 11130,
                    "free_calls": 407,
                    "bytes_per_node": 2537.768546290742,
                    "model_ratio": 3.8626614098793635,
                    "allocation_factor": null,
                    "build_alloc_calls": 10252,
                    "build_alloc_basis": "reset 后紧接 mount 的分配调用数（不含 App/runtime/window 创建），与 build 计时同窗口",
                    "retained_bytes": 1344,
                    "retained_basis": "全局分配器在 App/runtime drop 后的存活分配"
                },
                {
                    "scenario": "text_1k_repeat",
                    "nodes": 1002,
                    "nodes_basis": "text 夹具",
                    "model_bytes_per_node": 657,
                    "model_live_bytes": 658314,
                    "live_bytes": 4000000,
                    "peak_bytes": 5000000,
                    "alloc_calls": 9000,
                    "free_calls": 300,
                    "bytes_per_node": 3992.0,
                    "model_ratio": 6.0,
                    "allocation_factor": null,
                    "build_alloc_calls": 8000,
                    "build_alloc_basis": "text 夹具",
                    "retained_bytes": 1000,
                    "retained_basis": "text 夹具",
                    "text_nodes": 1000,
                    "text_bytes_per_node": 250.0
                },
                {
                    "scenario": "text_5k_repeat",
                    "nodes": 5002,
                    "nodes_basis": "text 夹具",
                    "model_bytes_per_node": 657,
                    "model_live_bytes": 3286314,
                    "live_bytes": 9000000,
                    "peak_bytes": 11000000,
                    "alloc_calls": 45000,
                    "free_calls": 300,
                    "bytes_per_node": 1799.0,
                    "model_ratio": 2.7,
                    "allocation_factor": null,
                    "build_alloc_calls": 40000,
                    "build_alloc_basis": "text 夹具",
                    "retained_bytes": 1000,
                    "retained_basis": "text 夹具",
                    "text_nodes": 5000,
                    "text_bytes_per_node": 245.0
                },
                {
                    "scenario": "text_1k_unique",
                    "nodes": 1002,
                    "nodes_basis": "text 夹具",
                    "model_bytes_per_node": 1492,
                    "model_live_bytes": 1494984,
                    "live_bytes": 20904899,
                    "peak_bytes": 20959395,
                    "alloc_calls": 105571,
                    "free_calls": 56544,
                    "bytes_per_node": 20863.17,
                    "model_ratio": 13.98,
                    "allocation_factor": null,
                    "build_alloc_calls": 3220,
                    "build_alloc_basis": "text 夹具",
                    "retained_bytes": 2432016,
                    "retained_basis": "text 夹具",
                    "text_nodes": 1000,
                    "text_bytes_per_node": 18000.0
                },
                {
                    "scenario": "text_5k_unique",
                    "nodes": 5002,
                    "nodes_basis": "text 夹具",
                    "model_bytes_per_node": 1492,
                    "model_live_bytes": 7462984,
                    "live_bytes": 97640204,
                    "peak_bytes": 98070764,
                    "alloc_calls": 521504,
                    "free_calls": 280498,
                    "bytes_per_node": 19520.23,
                    "model_ratio": 13.08,
                    "allocation_factor": null,
                    "build_alloc_calls": 15300,
                    "build_alloc_basis": "text 夹具",
                    "retained_bytes": 9728000,
                    "retained_basis": "text 夹具",
                    "text_nodes": 5000,
                    "text_bytes_per_node": 16900.0
                }
            ]
        })
        .to_string()
    }

    #[test]
    fn memory_output_parses_model_ratio_and_a_null_allocation_factor() {
        let (section, text_memory) =
            parse_memory_output(&format!("MEMORY {}\n", memory_fixture())).expect("parse memory");
        assert_eq!(section.text_slot_bytes, Some(104));
        assert_eq!(text_memory.per_node_1k, Some(250.0));
        assert_eq!(text_memory.per_node_5k, Some(245.0));
        assert_eq!(text_memory.unique_per_node_1k, Some(18_000.0));
        assert_eq!(text_memory.unique_per_node_5k, Some(16_900.0));
        assert_eq!(section.benchmarks.len(), 5);
        let record = &section.benchmarks[0];
        assert_eq!(record.name, "containers_10k");
        assert_eq!(record.nodes, Some(10_002));
        assert_eq!(record.live_bytes, Some(25_382_761));
        assert_eq!(record.peak_bytes, Some(31_597_265));
        assert_eq!(record.build_alloc_calls, Some(10_252));
        assert!((record.bytes_per_node.expect("bytes_per_node") - 2537.768546290742).abs() < 1e-9);
        assert!((record.model_ratio.expect("model_ratio") - 3.8626614098793635).abs() < 1e-12);
        assert_eq!(record.allocation_factor, None);
        assert_eq!(record.retained_bytes, Some(1_344));
    }

    #[test]
    fn a_missing_memory_line_is_a_protocol_error() {
        assert!(matches!(
            parse_memory_output("no machine readable line\n"),
            Err(GateError::BenchNoOutput {
                target: "memory",
                ..
            })
        ));
        assert!(matches!(
            parse_memory_output("MEMORY {\n"),
            Err(GateError::BenchJson {
                target: "memory",
                ..
            })
        ));
    }

    fn gpu_fixture() -> String {
        let records = GPU_VARIANTS
            .iter()
            .flat_map(|variant| {
                GPU_OVERDRAWS.iter().map(move |overdraw| {
                    json!({
                        "name": format!("{variant}_overdraw_{overdraw}"),
                        "variant": variant,
                        "overdraw": overdraw,
                        "clip_items": 0,
                        "coverage_px": 8_294_400,
                        "fragment_px": 8_294_400,
                        "gpu_ns_p50": 500_000,
                        "gpu_ns_p95": 600_000,
                        "draw_calls": 1,
                        "instances": overdraw,
                        "uploaded_bytes": 0,
                        "bytes_px": 128,
                        "samples": GPU_MIN_MEASURED_FRAMES
                    })
                })
            })
            .collect::<Vec<_>>();
        json!({
            "schema": GPU_GATE_SCHEMA,
            "adapter": "warp",
            "adapter_name": "Microsoft Basic Render Driver",
            "width": 3840,
            "height": 2160,
            "coverage_px": 8_294_400,
            "warmup_frames": 2,
            "measured_frames": GPU_MIN_MEASURED_FRAMES,
            "records": records,
            "notes": ["uploaded_bytes 0 是稳态上传，不是上传门禁"]
        })
        .to_string()
    }

    #[test]
    fn gpu_gate_json_parses_the_adapter_name_frame_count_and_per_record_samples() {
        let section = parse_gpu_output(&gpu_fixture()).expect("parse the gpu output");
        assert_eq!(section.adapter.as_deref(), Some("warp"));
        assert_eq!(
            section.adapter_name.as_deref(),
            Some("Microsoft Basic Render Driver")
        );
        assert_eq!(section.measured_frames, Some(GPU_MIN_MEASURED_FRAMES));
        assert_eq!(
            section.fill_sweep.len(),
            GPU_VARIANTS.len() * GPU_OVERDRAWS.len()
        );
        let record = &section.fill_sweep[0];
        assert_eq!(record.overdraw, Some(1));
        assert_eq!(record.instances, Some(1));
        assert_eq!(record.draw_calls, Some(1));
        assert_eq!(record.samples, Some(GPU_MIN_MEASURED_FRAMES));
        assert_eq!(record.gpu_ns_p50, Some(500_000));
        assert_eq!(record.bytes_px, Some(128.0));
    }

    #[test]
    fn gpu_gate_json_is_validated_against_its_static_contract() {
        let fixture: serde_json::Value = serde_json::from_str(&gpu_fixture()).expect("fixture");
        let mut wrong_instances = fixture.clone();
        wrong_instances["records"][0]["instances"] = json!(2);
        assert!(matches!(
            parse_gpu_output(&wrong_instances.to_string()),
            Err(GateError::RecordGpuRule {
                rule: "instances == overdraw",
                ..
            })
        ));
        let mut wrong_samples = fixture.clone();
        wrong_samples["records"][0]["samples"] = json!(29);
        assert!(matches!(
            parse_gpu_output(&wrong_samples.to_string()),
            Err(GateError::RecordGpuRule {
                rule: "samples == measured_frames",
                ..
            })
        ));
        let mut wrong_draw_calls = fixture.clone();
        wrong_draw_calls["records"][0]["draw_calls"] = json!(0);
        assert!(matches!(
            parse_gpu_output(&wrong_draw_calls.to_string()),
            Err(GateError::RecordGpuRule {
                rule: "draw_calls >= 1",
                ..
            })
        ));
        let mut empty_adapter_name = fixture.clone();
        empty_adapter_name["adapter_name"] = json!(" ");
        assert!(matches!(
            parse_gpu_output(&empty_adapter_name.to_string()),
            Err(GateError::RecordGpuAdapterName)
        ));
        let mut text_run_without_runs = fixture.clone();
        let mut text_records = text_run_without_runs["records"]
            .as_array()
            .expect("records")
            .clone();
        for record in &mut text_records {
            if record["variant"] == "text_run" {
                record["instances"] = json!(0);
            }
        }
        text_run_without_runs["records"] = json!(text_records);
        assert!(matches!(
            parse_gpu_output(&text_run_without_runs.to_string()),
            Err(GateError::RecordGpuRule {
                rule: "text_run instances >= overdraw",
                ..
            })
        ));
        let mut missing_variant = fixture;
        missing_variant["records"] = json!(
            missing_variant["records"]
                .as_array()
                .expect("records")
                .iter()
                .filter(|record| record["variant"] != "clip")
                .cloned()
                .collect::<Vec<_>>()
        );
        assert!(matches!(
            parse_gpu_output(&missing_variant.to_string()),
            Err(GateError::BenchValue {
                target: "gpu",
                field: "variant",
                ..
            })
        ));
        let wrong_schema = gpu_fixture().replace("gpu_gate.v1", "gpu_gate.v0");
        assert!(matches!(
            parse_gpu_output(&wrong_schema),
            Err(GateError::BenchSchema { target: "gpu", found, expected })
                if found == "gpu_gate.v0" && expected == "gpu_gate.v1"
        ));
    }

    #[test]
    fn recording_refuses_a_gpu_run_with_too_few_measured_frames() {
        let mut measured = measured_full();
        measured.gpu.measured_frames = Some(GPU_MIN_MEASURED_FRAMES - 1);
        assert!(matches!(
            record_gpu(&measured.gpu),
            Err(GateError::RecordGpuFrames {
                found: 29,
                minimum: GPU_MIN_MEASURED_FRAMES
            })
        ));
        let mut measured = measured_full();
        measured.gpu.fill_sweep[0].samples = Some(29);
        measured.gpu.fill_sweep[0].instances = Some(2);
        assert!(matches!(
            record_gpu(&measured.gpu),
            Err(GateError::RecordGpuRule { .. })
        ));
    }

    #[test]
    fn the_expected_scene_prefixes_cover_every_group_but_the_gpu_only_e15() {
        let expected = expected_scenes();
        assert!(expected.contains(&"E1_*".to_owned()));
        assert!(expected.contains(&"E14_*".to_owned()));
        assert!(expected.contains(&"E18_*".to_owned()));
        assert!(!expected.iter().any(|name| name == "E15_*"), "{expected:?}");
        assert!(expected.contains(&"G8_*".to_owned()));
        assert!(expected.contains(&"S1_*".to_owned()));
        assert!(expected.contains(&"W0_*".to_owned()));
        assert!(expected.contains(&"first_frame_window_create".to_owned()));
        assert!(expected.contains(&"absorb_10k_chunk".to_owned()));
    }

    #[test]
    fn the_scene_prefix_match_stops_at_a_digit_and_accepts_the_split_e2_names() {
        assert!(scene_matches_prefix("E1_single_color_1k", "E1"));
        assert!(scene_matches_prefix("E4a_dpr_1.0_1.5_2k", "E4"));
        assert!(scene_matches_prefix("E8b_text_1k_repeat", "E8"));
        assert!(!scene_matches_prefix("E18_popup_list_scroll", "E1"));
        assert!(scene_matches_prefix("E18_popup_list_scroll", "E18"));
        assert!(scene_matches_prefix("E2b_bulk_style_fanout_10k", "E2"));
        assert!(scene_matches_prefix("E2_criterion_style_10k", "E2"));
        assert!(!scene_matches_prefix("G1_multi_pane_switch", "G"));
    }

    #[test]
    fn recording_refuses_a_partial_scene_set() {
        let complete = measured_full();
        record_scenes(&complete.scenes).expect("the full scene set records");
        let mut partial = complete.scenes;
        partial.retain(|record| !record.name.starts_with("W0"));
        assert!(matches!(
            record_scenes(&partial),
            Err(GateError::RecordSceneMissing { target: "scenes", names })
                if names == ["W0_*"]
        ));
    }

    #[test]
    fn recording_writes_every_section_and_round_trips() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join(baseline::BASELINE_FILE);
        let previous = previous_baseline();
        let measured = measured_full();
        let baseline = build_baseline(&previous, &measured, 3, meta(), &[]).expect("build");
        baseline.save(&path).expect("save the recorded baseline");
        let loaded = PerfBaseline::load(&path).expect("load the recorded baseline");
        assert_eq!(loaded, baseline);
        assert_eq!(loaded.criterion.benchmarks.len(), CRITERION_NAMES.len());
        assert_eq!(loaded.criterion.benchmarks[0].p50_ns, Some(1_000.0));
        assert_eq!(loaded.criterion_probe.benchmarks[0].p50_ns, Some(1_020.0));
        assert_eq!(loaded.criterion.benchmarks[0].samples, None);
        assert_eq!(loaded.scenes.benchmarks[0].p99_ns, Some(4_200.0));
        assert_eq!(loaded.scenes.benchmarks[0].samples, Some(40));
        assert_eq!(loaded.memory.text_slot_bytes, Some(104));
        assert_eq!(loaded.memory.benchmarks[0].model_ratio, Some(1.25));
        assert_eq!(loaded.memory.benchmarks[0].allocation_factor, None);
        assert_eq!(loaded.gpu.adapter.as_deref(), Some("warp"));
        assert_eq!(
            loaded.gpu.adapter_name.as_deref(),
            Some("Microsoft Basic Render Driver")
        );
        assert_eq!(loaded.gpu.measured_frames, Some(GPU_MIN_MEASURED_FRAMES));
        assert_eq!(
            loaded.gpu.fill_sweep[0].samples,
            Some(GPU_MIN_MEASURED_FRAMES)
        );
        assert_eq!(loaded.meta.commit.as_deref(), Some("abc"));
        assert!(
            loaded
                .meta
                .notes
                .iter()
                .all(|note| note.starts_with(BENCH_NOTE_PREFIX))
        );
        assert!(
            loaded
                .meta
                .notes
                .iter()
                .any(|note| note.contains("model_ratio"))
        );
        assert!(
            loaded
                .meta
                .notes
                .iter()
                .any(|note| note.contains("a11y_only_update_10k"))
        );
        assert!(
            loaded
                .meta
                .notes
                .iter()
                .any(|note| note.contains("without a renderer"))
        );
        assert!(
            loaded
                .meta
                .notes
                .iter()
                .any(|note| note.contains("cold tier is n=1"))
        );
        assert!(
            loaded
                .meta
                .notes
                .iter()
                .any(|note| note.contains("paired change"))
        );
    }

    #[test]
    fn a_recorded_baseline_compares_clean_against_its_own_measurements() {
        let measured = measured_full();
        let baseline = recorded_baseline();
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert!(report.missing_startup.is_empty());
        assert!(report.static_mismatches.is_empty());
        assert!(!report.missing_overhead);
    }

    #[test]
    fn recording_keeps_the_startup_section_of_the_previous_baseline() {
        let previous = previous_baseline();
        let baseline = build_baseline(&previous, &measured_full(), 3, meta(), &[]).expect("record");
        assert_eq!(baseline.startup, previous.startup);
    }

    #[test]
    fn recording_refuses_an_empty_startup_section() {
        assert!(matches!(
            build_baseline(&PerfBaseline::skeleton(), &measured_full(), 3, meta(), &[]),
            Err(GateError::RecordStartupMissing { fields })
                if fields == [
                    "present_basis",
                    "cold",
                    "warm",
                    "first_frame_missing_glyphs",
                    "first_frame_total_glyphs",
                    "first_frame_rasterized"
                ]
        ));
    }

    #[test]
    fn recording_refuses_an_incomplete_criterion_set() {
        let mut measured = measured_full();
        measured.criterion.pop();
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordCriterionMissing { build: "no-feature", names }) if names == ["color_resolve_256"]
        ));
        let mut measured = measured_full();
        measured
            .criterion_probe
            .retain(|record| record.name != "idle_frame");
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordCriterionMissing { build: "perf-probe", names }) if names == ["idle_frame"]
        ));
    }

    #[test]
    fn recording_refuses_an_empty_section_or_a_missing_slow_field() {
        let mut measured = measured_full();
        measured.scenes.clear();
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordSceneMissing { .. })
        ));
        let mut measured = measured_full();
        measured.memory.benchmarks.clear();
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordSectionEmpty { section: "memory" })
        ));
        let mut measured = measured_full();
        measured.gpu.fill_sweep.clear();
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordSectionEmpty { section: "gpu" })
        ));
        let mut measured = measured_full();
        measured.memory.text_slot_bytes = None;
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordMissing {
                section: "memory",
                field: "text_slot_bytes"
            })
        ));
        let mut measured = measured_full();
        measured.gpu.fill_sweep[0].gpu_ns_p95 = None;
        assert!(matches!(
            build_baseline(&previous_baseline(), &measured, 3, meta(), &[]),
            Err(GateError::RecordMissing {
                section: "gpu",
                field: "gpu_ns_p95"
            })
        ));
    }

    #[test]
    fn a_regression_over_ten_percent_fails_and_a_p99_over_twenty_five_percent_fails() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E5_fixture" {
                record.p50_ns = Some(4_000.0);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(report.rows.iter().any(|row| {
            row.name == "E5_fixture"
                && row.metric == Metric::P50Ns
                && row.verdict == ComparisonVerdict::Fail
        }));

        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E5_fixture" {
                record.p99_ns = Some(5_500.0);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(report.rows.iter().any(|row| {
            row.name == "E5_fixture"
                && row.metric == Metric::P99Ns
                && row.verdict == ComparisonVerdict::Fail
        }));
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E5_fixture" {
                record.p99_ns = Some(5_000.0);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(report.rows.iter().any(|row| {
            row.name == "E5_fixture"
                && row.metric == Metric::P99Ns
                && row.verdict == ComparisonVerdict::Pass
        }));
    }

    fn absolute_row<'a>(report: &'a ComparisonReport, name: &str, metric: &str) -> &'a AbsoluteRow {
        report
            .absolute
            .iter()
            .find(|row| row.name == name && row.metric == metric)
            .expect("the absolute gate row exists")
    }

    #[test]
    fn the_s3b_input_rows_parse_into_the_scene_section() {
        let output = "SCENE S3b_g7_selector_pointer_move p50_ns=4400 p95_ns=6100 p99_ns=7600 frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=242 samples=1024 input_submit_ns=6100 input_action_ns=900\nSCENE S3b_g7_selector_pointer_click p50_ns=3000 p95_ns=3500 p99_ns=4500 frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=178 samples=1024 input_submit_ns=3500 input_action_ns=800\n";
        let lines = parse_scene_output(output, BenchTarget::Scenes).expect("the S3b rows parse");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].record.name, S3B_MOVE_SCENE);
        assert_eq!(lines[0].record.frame_class.as_deref(), Some("input"));
        assert_eq!(lines[0].record.p95_ns, Some(6_100.0));
        assert_eq!(lines[0].record.samples, Some(1_024));
        assert_eq!(lines[0].counters.input_submit_ns, Some(6_100));
        assert_eq!(lines[0].counters.input_action_ns, Some(900));
        assert_eq!(lines[0].counters.period_ns, None);
        assert_eq!(lines[1].record.name, S3B_CLICK_SCENE);
        assert_eq!(lines[1].record.p95_ns, Some(3_500.0));
        assert_eq!(lines[1].counters.input_submit_ns, Some(3_500));
    }

    #[test]
    fn a_skip_s3_output_is_a_note_instead_of_an_empty_scene_failure() {
        let captured = vec![(
            BenchTarget::Scenes,
            "SKIP S3 没有桌面会话（无真实 swapchain）\n".to_owned(),
        )];
        let measured = parse_captured(&captured).expect("SKIP S3 不得当成空输出错误");
        assert!(measured.scenes.is_empty());
        assert!(
            measured
                .s3_skip
                .as_deref()
                .is_some_and(|skip| skip.contains("没有桌面会话")),
            "{:?}",
            measured.s3_skip
        );
    }

    #[test]
    fn a_skip_120hz_output_is_parsed_as_a_note() {
        let captured = vec![(
            BenchTarget::Scenes120,
            "SKIP 120HZ 请求 120 Hz，但当前显示器实测 59.00 Hz（60hz）\n".to_owned(),
        )];
        let measured = parse_captured(&captured).expect("SKIP 120HZ 不得当成空输出错误");
        assert!(measured.scenes.is_empty());
        assert!(
            measured
                .s3_120_skip
                .as_deref()
                .is_some_and(|skip| skip.contains("59.00 Hz")),
            "{:?}",
            measured.s3_120_skip
        );
    }

    #[test]
    fn a_skip_e15_hw_output_is_parsed_as_a_note() {
        let captured = vec![(
            BenchTarget::GpuHardware,
            "SKIP E15-HW 本机没有可用的非 WARP hardware GPU\n".to_owned(),
        )];
        let measured = parse_captured(&captured).expect("SKIP E15-HW 不得当成空输出错误");
        assert!(measured.gpu_hardware.is_none());
        assert!(
            measured
                .e15_hw_skip
                .as_deref()
                .is_some_and(|skip| skip.contains("hardware GPU")),
            "{:?}",
            measured.e15_hw_skip
        );
    }

    #[test]
    fn the_absolute_p1_and_p2a_gates_pass_clean_measurements() {
        let baseline = recorded_baseline();
        let report = compare(&baseline, &measured_full(), Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert!(report.absolute_missing.is_empty());
        assert_eq!(
            report
                .absolute
                .iter()
                .filter(|row| row.verdict == ComparisonVerdict::Pass)
                .count(),
            71
        );
        assert_eq!(
            absolute_row(&report, E4C_SCENE_NAME, "p50").limit,
            E4C_P50_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, S4_SCENE_NAME, "p95").limit,
            S4_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "E1 slope (1k->50k)", "slope").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, E5_SCENE_NAME, "p50").limit,
            E5_P50_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, E7_SCENE_NAME, "p50").limit,
            E7_P50_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "E4b text completeness", "complete").limit,
            E4B_MIN_COMPLETE_PERCENT
        );
        assert_eq!(
            absolute_row(&report, "E17b p50", "p50").limit,
            2_200_000.0 * E17_P50_FACTOR
        );
        assert_eq!(
            absolute_row(&report, "E17a fanout", "fanout").limit,
            1_000.0
        );
        assert_eq!(absolute_row(&report, "TextSlot", "text_slot").limit, 104.0);
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "p95").limit,
            16_666_667.0,
            "S3 的 p95 门禁按实测 period_ns"
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "p95").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "p99").limit,
            33_333_334.0,
            "p99 门禁 = 2x 实测 period"
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "input_submit").limit,
            S3B_P95_LIMIT_NS,
            "S3b 结论门禁取真实 S3 行的 input_submit_ns"
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "residual").limit,
            S3_RESIDUAL_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, S3_CLICK_60HZ_SCENE, "samples").limit,
            S3_MIN_SAMPLES
        );
        assert!(
            !report
                .absolute
                .iter()
                .any(|row| row.name == S3B_MOVE_SCENE || row.name == S3B_CLICK_SCENE),
            "headless S3b_* 行降为分项探针，不再产生绝对门禁行"
        );
    }

    #[test]
    fn the_multi_window_absolute_gates_pass_clean_measurements_and_fail_over_limit() {
        let baseline = recorded_baseline();
        let report = compare(&baseline, &measured_full(), Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert!(report.absolute_missing.is_empty());
        assert_eq!(
            absolute_row(&report, "W1_window_a_4k_popup_animation", "p50").limit,
            W1_CPU_P50_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W1_window_a_4k_popup_repaint", "p95").limit,
            W1_CPU_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W1_window_b_1440p_virtual_list_scroll", "p50").limit,
            W1_CPU_P50_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W1b_four_windows_total_ui_thread", "p50").limit,
            W1B_P50_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W1b_four_windows_total_ui_thread", "p95").limit,
            W1B_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W2_second_window_first_frame", "p95").limit,
            W2_FIRST_FRAME_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W2_second_window_first_visible", "p95").limit,
            W2_VISIBLE_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W1b_max_windows_per_tick", "deferrals").verdict,
            ComparisonVerdict::Pass
        );
        for row in [
            "W4 window 0 gpu target",
            "W4 window 1 gpu target",
            "W4 window 2 gpu target",
            "W4 window 3 gpu target",
        ] {
            assert_eq!(
                absolute_row(&report, row, "gpu_bytes").verdict,
                ComparisonVerdict::Pass,
                "{row}"
            );
        }
        assert_eq!(
            absolute_row(&report, "W2_window_a_frame_during_create", "p95").limit,
            W2_A_REGRESSION_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W2a_window_a_dpi_frame", "p95").limit,
            W2A_DPI_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, "W1 A animation resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, "W2 create-stall A resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, "W2a A dpi resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, "W2a B isolation resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Pass
        );

        let mut over = measured_full();
        set_scene_p50(
            &mut over,
            "W1_window_a_4k_popup_animation",
            W1_CPU_P50_LIMIT_NS + 1.0,
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W1_window_a_4k_popup_animation", "p50").verdict,
            ComparisonVerdict::Fail
        );

        let mut over = measured_full();
        set_scene_p95(
            &mut over,
            "W1b_four_windows_total_ui_thread",
            W1B_P95_LIMIT_NS + 1.0,
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W1b_four_windows_total_ui_thread", "p95").verdict,
            ComparisonVerdict::Fail
        );

        let mut over = measured_full();
        set_counters(
            &mut over,
            "W1b_four_windows_total_ui_thread",
            SceneCounters {
                deferrals: Some(0),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W1b_max_windows_per_tick", "deferrals").verdict,
            ComparisonVerdict::Fail,
            "max_windows_per_tick 没有顺延计数时必须红"
        );

        let mut over = measured_full();
        set_counters(
            &mut over,
            "W4_window_0_gpu_target",
            SceneCounters {
                gpu_bytes: Some(238_550_401),
                gpu_budget_bytes: Some(238_550_400),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W4 window 0 gpu target", "gpu_bytes").verdict,
            ComparisonVerdict::Fail,
            "每窗 GPU target bytes 超 §4.3.2 预算必须红"
        );

        let mut over = measured_full();
        set_counters(
            &mut over,
            "W4_window_0_gpu_target",
            SceneCounters {
                gpu_bytes: Some(0),
                gpu_budget_bytes: Some(322_000_000),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W4 window 0 gpu target", "gpu_bytes").verdict,
            ComparisonVerdict::Fail,
            "GPU target = 0 不能以「预算内」冒充通过"
        );

        let mut over = measured_full();
        set_scene_p95(
            &mut over,
            "W2_second_window_first_frame",
            W2_FIRST_FRAME_P95_LIMIT_NS + 1.0,
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W2_second_window_first_frame", "p95").verdict,
            ComparisonVerdict::Fail
        );

        let mut over = measured_full();
        set_scene_p95(
            &mut over,
            "W2_window_a_frame_after_destroy",
            W2_A_REGRESSION_P95_LIMIT_NS + 1.0,
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W2_window_a_frame_after_destroy", "p95").verdict,
            ComparisonVerdict::Fail
        );

        let mut over = measured_full();
        set_counters(
            &mut over,
            "W2a_window_b_isolation",
            SceneCounters {
                resubmitted_chunks: Some(2),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W2a B isolation resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Fail
        );

        let mut over = measured_full();
        set_counters(
            &mut over,
            "W2a_window_a_dpi_frame",
            SceneCounters {
                resubmitted_chunks: Some(0),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W2a A dpi resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Fail
        );

        let mut over = measured_full();
        set_counters(
            &mut over,
            "W2_window_a_frame_during_create",
            SceneCounters {
                resubmitted_chunks: Some(1),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "W2 create-stall A resubmitted", "resubmitted").verdict,
            ComparisonVerdict::Fail
        );
    }

    #[test]
    fn the_multi_window_scene_line_parses_the_resubmitted_chunks() {
        let output = "SCENE W2a_window_a_dpi_frame p50_ns=83500 p95_ns=202800 p99_ns=1248400 frame_class=full uploaded_bytes=null allocs=null scanned=444 emitted=63 fanout=0 epochs=0 pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=100 resubmitted=63 samples=40\nSCENE W2a_window_b_isolation p50_ns=5800 p95_ns=87900 p99_ns=1707200 frame_class=structural uploaded_bytes=null allocs=null scanned=1 emitted=1 fanout=0 epochs=0 pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=100 resubmitted=0 samples=40\n";
        let lines =
            parse_scene_output(output, BenchTarget::MultiWindow).expect("multi-window rows parse");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].counters.resubmitted_chunks, Some(63));
        assert_eq!(lines[1].counters.resubmitted_chunks, Some(0));
        let legacy = "SCENE W1_single_window_10k_bulk_frame p50_ns=412 p95_ns=819 p99_ns=1077 frame_class=bulk uploaded_bytes=null allocs=0 scanned=null emitted=null fanout=0 epochs=0 pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=0 samples=40\n";
        let lines =
            parse_scene_output(legacy, BenchTarget::MultiWindow).expect("legacy row parses");
        assert_eq!(lines[0].counters.resubmitted_chunks, None);
    }

    #[test]
    fn the_s3b_input_submit_gate_reads_the_real_s3_rows_and_rejects_a_missing_t_field() {
        let baseline = recorded_baseline();
        let mut over = measured_full();
        set_counters(
            &mut over,
            S3_MOVE_60HZ_SCENE,
            SceneCounters {
                input_submit_ns: Some(900_000),
                ..s3_counters()
            },
        );
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "input_submit").verdict,
            ComparisonVerdict::Fail,
            "真实 S3 行的 T p95 超 0.8 ms 必须让 S3b 门禁红"
        );
        assert!(report.failures() >= 1);

        let mut missing = measured_full();
        set_counters(
            &mut missing,
            S3_CLICK_60HZ_SCENE,
            SceneCounters {
                input_submit_ns: None,
                ..s3_counters()
            },
        );
        let report = compare(&baseline, &missing, Some(overhead(0.0)));
        assert!(
            report.absolute_missing.contains(&S3_CLICK_60HZ_SCENE),
            "S3 行缺 input_submit_ns 必须记 absolute_missing：{:?}",
            report.absolute_missing
        );
        assert!(report.failures() >= 1);
    }

    #[test]
    fn the_s3_real_present_rows_parse_into_the_scene_section() {
        let output = "SCENE S3_g7_present_pointer_move_60hz p50_ns=17700000 p95_ns=16600000 p99_ns=16700000 frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=null samples=1000 period_ns=16666667 input_submit_ns=42000 input_action_ns=900 residual_ns=12000\nSCENE S3_g7_present_pointer_click_60hz p50_ns=18000000 p95_ns=16620000 p99_ns=16700000 frame_class=input uploaded_bytes=null allocs=null scanned=null emitted=null fanout=null epochs=null pending=null complete=null instances=null runs=null quads=null quadB=null geometry=null styles_ns=null samples=1000 period_ns=16666667 input_submit_ns=40000 input_action_ns=800 residual_ns=11000\n";
        let lines = parse_scene_output(output, BenchTarget::Scenes).expect("the S3 rows parse");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].record.name, S3_MOVE_60HZ_SCENE);
        assert_eq!(lines[0].record.frame_class.as_deref(), Some("input"));
        assert_eq!(lines[0].record.samples, Some(1_000));
        assert_eq!(lines[0].counters.period_ns, Some(16_666_667));
        assert_eq!(lines[0].counters.input_submit_ns, Some(42_000));
        assert_eq!(lines[0].counters.input_action_ns, Some(900));
        assert_eq!(lines[0].counters.residual_ns, Some(12_000));
        assert_eq!(lines[1].record.name, S3_CLICK_60HZ_SCENE);
        assert_eq!(lines[1].record.p99_ns, Some(16_700_000.0));
        assert_eq!(lines[1].counters.input_submit_ns, Some(40_000));
    }

    #[test]
    fn the_s3_end_to_end_gate_uses_the_measured_period_and_fails_over_budget() {
        let baseline = recorded_baseline();
        let period = 16_666_667.0;
        let report = compare(&baseline, &measured_full(), Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "p95").limit,
            period
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "p95").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "samples").verdict,
            ComparisonVerdict::Pass
        );

        let mut over = measured_full();
        set_scene_p95(&mut over, S3_MOVE_60HZ_SCENE, period + 1.0);
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "p95").verdict,
            ComparisonVerdict::Fail,
            "S3 p95 超实测 period 必须红"
        );
        assert!(report.failures() >= 1);

        let mut over_p99 = measured_full();
        set_scene_p99(&mut over_p99, S3_CLICK_60HZ_SCENE, period * 2.0 + 1.0);
        let report = compare(&baseline, &over_p99, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_CLICK_60HZ_SCENE, "p99").verdict,
            ComparisonVerdict::Fail,
            "S3 p99 超 2x 实测 period 必须红"
        );

        let mut few = measured_full();
        set_scene_samples(&mut few, S3_CLICK_60HZ_SCENE, 999);
        let report = compare(&baseline, &few, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_CLICK_60HZ_SCENE, "samples").verdict,
            ComparisonVerdict::Fail,
            "S3 必须由 >=1000 次真实注入算出"
        );

        let mut residual = measured_full();
        set_counters(
            &mut residual,
            S3_MOVE_60HZ_SCENE,
            SceneCounters {
                residual_ns: Some(250_000),
                ..s3_counters()
            },
        );
        let report = compare(&baseline, &residual, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_MOVE_60HZ_SCENE, "residual").verdict,
            ComparisonVerdict::Fail,
            "flip 相位残差超 100 µs 必须红"
        );
    }

    #[test]
    fn a_missing_s3_row_without_a_skip_is_a_hard_failure() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured
            .scenes
            .retain(|record| !record.name.starts_with(S3_SCENE_PREFIX));
        measured
            .observations
            .retain(|observation| !observation.name.starts_with(S3_SCENE_PREFIX));
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            report.absolute_missing.contains(&S3_MOVE_60HZ_SCENE)
                && report.absolute_missing.contains(&S3_CLICK_60HZ_SCENE),
            "没有 SKIP S3 时缺 60 Hz 行必须记 absolute_missing：{:?}",
            report.absolute_missing
        );
        assert!(report.failures() >= 2, "缺失行必须是失败而不是通过");
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("no `SKIP S3` was printed")),
            "缺失必须留下显式 NOTE：{:?}",
            report.stage_notes
        );
    }

    #[test]
    fn a_skipped_s3_run_is_a_note_and_never_a_pass() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured
            .scenes
            .retain(|record| !record.name.starts_with(S3_SCENE_PREFIX));
        measured
            .observations
            .retain(|observation| !observation.name.starts_with(S3_SCENE_PREFIX));
        measured.s3_skip = Some("SKIP S3 没有桌面会话".to_owned());
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            !report
                .absolute
                .iter()
                .any(|row| row.name.starts_with(S3_SCENE_PREFIX)),
            "SKIP 不得伪造绝对门禁行"
        );
        assert!(
            !report
                .absolute_missing
                .iter()
                .any(|name| name.starts_with(S3_SCENE_PREFIX)),
            "SKIP 只作 NOTE，不算失败：{:?}",
            report.absolute_missing
        );
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("SKIP S3 没有桌面会话")),
            "SKIP 必须留下显式 NOTE：{:?}",
            report.stage_notes
        );
    }

    fn s3_120_counters() -> SceneCounters {
        SceneCounters {
            period_ns: Some(8_333_333),
            input_submit_ns: Some(320_000),
            input_action_ns: Some(2_000),
            residual_ns: Some(20_000),
            ..SceneCounters::default()
        }
    }

    fn measured_120hz() -> MeasuredData {
        let mut measured = measured_full();
        measured
            .scenes
            .retain(|record| !record.name.starts_with(S3_SCENE_PREFIX));
        measured
            .observations
            .retain(|observation| !observation.name.starts_with(S3_SCENE_PREFIX));
        measured.scenes.extend([
            scene(
                S3_MOVE_120HZ_SCENE,
                3_500_000.0,
                8_300_000.0,
                9_000_000.0,
                1_024,
            ),
            scene(
                S3_CLICK_120HZ_SCENE,
                3_600_000.0,
                8_200_000.0,
                9_100_000.0,
                1_024,
            ),
        ]);
        measured.observations.extend([
            observation(S3_MOVE_120HZ_SCENE, None, None, s3_120_counters()),
            observation(S3_CLICK_120HZ_SCENE, None, None, s3_120_counters()),
        ]);
        measured
    }

    #[test]
    fn a_120hz_s3_row_is_adjudicated_with_the_120hz_limits() {
        let baseline = recorded_baseline();
        let report = compare(&baseline, &measured_120hz(), Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert_eq!(
            absolute_row(&report, S3_MOVE_120HZ_SCENE, "p95").limit,
            S3_120HZ_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, S3_MOVE_120HZ_SCENE, "p95").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, S3B_MOVE_120HZ_SCENE, "input_submit").limit,
            S3B_120HZ_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, S3B_MOVE_120HZ_SCENE, "input_submit").verdict,
            ComparisonVerdict::Pass
        );

        let mut over = measured_120hz();
        set_scene_p95(&mut over, S3_MOVE_120HZ_SCENE, S3_120HZ_P95_LIMIT_NS + 1.0);
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3_MOVE_120HZ_SCENE, "p95").verdict,
            ComparisonVerdict::Fail
        );

        let mut over_t = measured_120hz();
        set_counters(
            &mut over_t,
            S3_CLICK_120HZ_SCENE,
            SceneCounters {
                input_submit_ns: Some((S3B_120HZ_P95_LIMIT_NS as u64) + 1),
                ..s3_120_counters()
            },
        );
        let report = compare(&baseline, &over_t, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, S3B_CLICK_120HZ_SCENE, "input_submit").verdict,
            ComparisonVerdict::Fail
        );
    }

    #[test]
    fn a_skip_120hz_output_is_a_note_and_never_a_pass() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured.s3_120_skip = Some(
            "SKIP 120HZ 请求 120 Hz，但当前显示器实测 59.00 Hz（60hz）；不伪造 120hz 行".to_owned(),
        );
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert!(
            !report
                .absolute
                .iter()
                .any(|row| row.name.starts_with("S3_g7_present") && row.name.ends_with("120hz")),
            "SKIP 120HZ 不得生成 120 Hz 绝对门禁行"
        );
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("SKIP 120HZ") && note.contains("不冒充通过")),
            "{:?}",
            report.stage_notes
        );
    }

    #[test]
    fn a_skip_e15_hw_output_is_a_note_and_never_a_pass() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured.e15_hw_skip = Some("SKIP E15-HW 本机没有可用的非 WARP hardware GPU".to_owned());
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert!(
            !report.absolute.iter().any(|row| row.name == E15_HW_ROW),
            "SKIP E15-HW 不得生成 hardware 绝对门禁行"
        );
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("SKIP E15-HW") && note.contains("不冒充通过")),
            "{:?}",
            report.stage_notes
        );
    }

    #[test]
    fn e15_hardware_rows_are_gated_absolutely_not_by_the_warp_relative_rule() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured.gpu_hardware = Some(GpuSection {
            build: BaselineBuild::PerfProbe,
            features: probe_features(),
            adapter: Some("hardware".to_owned()),
            adapter_name: Some("NVIDIA GeForce RTX 5080".to_owned()),
            measured_frames: Some(GPU_MIN_MEASURED_FRAMES),
            fill_sweep: vec![
                gpu_record("solid_overdraw_1", 1_000_000, 2_000_000),
                gpu_record("quad_overdraw_8", 2_000_000, 7_900_000),
            ],
        });
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert_eq!(
            absolute_row(&report, E15_HW_ROW, "gpu p95").limit,
            E15_HW_GPU_P95_LIMIT_NS
        );
        assert_eq!(
            absolute_row(&report, E15_HW_ROW, "gpu p95").verdict,
            ComparisonVerdict::Pass
        );

        let mut over = measured;
        if let Some(gpu) = over.gpu_hardware.as_mut() {
            gpu.fill_sweep[1].gpu_ns_p95 = Some((E15_HW_GPU_P95_LIMIT_NS as u64) + 1);
        }
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, E15_HW_ROW, "gpu p95").verdict,
            ComparisonVerdict::Fail
        );
    }

    fn gpu_gate_json(adapter: &str, adapter_warp: bool, adapter_name: &str) -> String {
        let records = GPU_VARIANTS
            .iter()
            .flat_map(|variant| {
                GPU_OVERDRAWS.iter().map(move |overdraw| {
                    let text_run = *variant == "text_run" || *variant == "text_run_uber";
                    serde_json::json!({
                        "name": format!("{variant}_overdraw_{overdraw}"),
                        "variant": variant,
                        "overdraw": overdraw,
                        "instances": if text_run { overdraw * 2 } else { *overdraw },
                        "draw_calls": 1,
                        "coverage_px": 8_294_400,
                        "gpu_ns_p50": 500_000,
                        "gpu_ns_p95": 600_000,
                        "bytes_px": 8.0,
                        "uploaded_bytes": 0,
                        "samples": GPU_MIN_MEASURED_FRAMES
                    })
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "schema": GPU_GATE_SCHEMA,
            "adapter": adapter,
            "adapter_name": adapter_name,
            "adapter_warp": adapter_warp,
            "measured_frames": GPU_MIN_MEASURED_FRAMES,
            "records": records
        })
        .to_string()
    }

    #[test]
    fn a_warp_gate_report_is_never_accepted_as_e15_hardware() {
        let warp = gpu_gate_json("warp", true, "Microsoft Basic Render Driver");
        assert!(parse_hardware_gpu_output(&warp).is_err());
        assert!(parse_gpu_output(&warp).is_ok());
    }

    #[test]
    fn a_non_warp_gate_report_is_parsed_as_e15_hardware() {
        let hardware = gpu_gate_json("hardware", false, "NVIDIA GeForce RTX 5080");
        let captured = vec![(BenchTarget::GpuHardware, hardware)];
        let measured = parse_captured(&captured).expect("hardware gpu_gate JSON parses");
        assert!(measured.e15_hw_skip.is_none());
        let gpu = measured.gpu_hardware.expect("hardware section");
        assert_eq!(gpu.adapter.as_deref(), Some("hardware"));
        assert_eq!(gpu.adapter_name.as_deref(), Some("NVIDIA GeForce RTX 5080"));
        assert_eq!(
            gpu.fill_sweep.len(),
            GPU_VARIANTS.len() * GPU_OVERDRAWS.len()
        );
    }

    #[test]
    fn the_p2a_text_budgets_fail_over_budget() {
        let baseline = recorded_baseline();
        for (scene_name, p50) in [
            (E7_SCENE_NAME, E7_P50_LIMIT_NS + 1.0),
            (E8A_SCENE_NAME, E8A_P50_LIMIT_NS + 1.0),
            (E8B_SCENE_NAME, E8B_P50_LIMIT_NS + 1.0),
            (E4B_SCENE_NAME, E4B_P50_LIMIT_NS + 1.0),
        ] {
            let mut measured = measured_full();
            set_scene_p50(&mut measured, scene_name, p50);
            let report = compare(&baseline, &measured, Some(overhead(0.0)));
            assert_eq!(
                absolute_row(&report, scene_name, "p50").verdict,
                ComparisonVerdict::Fail,
                "{scene_name}"
            );
            assert!(report.failures() >= 1, "{scene_name}");
        }
        let mut measured = measured_full();
        set_counters(
            &mut measured,
            E4B_SCENE_NAME,
            SceneCounters {
                pending: Some(60),
                complete: Some(88),
                ..SceneCounters::default()
            },
        );
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E4b text completeness", "complete").verdict,
            ComparisonVerdict::Fail
        );
    }

    #[test]
    fn the_e17_p50_limit_follows_the_measured_e8b_and_both_rows_must_keep_their_counters() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        set_scene_p50(&mut measured, E8B_SCENE_NAME, 2_000_000.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(absolute_row(&report, "E17a p50", "p50").limit, 3_000_000.0);
        assert_eq!(absolute_row(&report, "E17b p50", "p50").limit, 3_000_000.0);
        assert_eq!(
            absolute_row(&report, "E17a p50", "p50").verdict,
            ComparisonVerdict::Pass
        );
        let mut over = measured.clone();
        set_scene_p50(&mut over, E17B_SCENE_NAME, 3_200_000.0);
        let report = compare(&baseline, &over, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E17b p50", "p50").verdict,
            ComparisonVerdict::Fail
        );

        for (counters, row, metric) in [
            (
                SceneCounters {
                    fanout: Some(999),
                    epochs: Some(1),
                    ..SceneCounters::default()
                },
                "E17a fanout",
                "fanout",
            ),
            (
                SceneCounters {
                    fanout: Some(1_000),
                    epochs: Some(2),
                    ..SceneCounters::default()
                },
                "E17a epochs",
                "epochs",
            ),
        ] {
            let mut measured = measured_full();
            set_counters(&mut measured, E17A_SCENE_NAME, counters);
            let report = compare(&baseline, &measured, Some(overhead(0.0)));
            assert_eq!(
                absolute_row(&report, row, metric).verdict,
                ComparisonVerdict::Fail,
                "{row}"
            );
        }

        let mut measured = measured_full();
        set_paint_scanned(&mut measured, E17B_SCENE_NAME, Some(999));
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E17b scanned", "scanned").verdict,
            ComparisonVerdict::Fail
        );

        let mut measured = measured_full();
        measured
            .observations
            .retain(|observation| observation.name != E17B_SCENE_NAME);
        measured
            .scenes
            .retain(|record| record.name != E17B_SCENE_NAME);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(report.absolute_missing.contains(&"E17b p50"));
        assert!(report.absolute_missing.contains(&"E17b fanout"));
        assert!(report.absolute_missing.contains(&"E17b epochs"));
        assert!(report.absolute_missing.contains(&"E17b scanned"));
    }

    #[test]
    fn text_memory_is_an_observation_while_the_text_slot_and_upload_budgets_fail_over_budget() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured.text_memory.per_node_1k = Some(TEXT_MEMORY_LIMIT_BYTES_PER_NODE + 1_000.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            !report
                .absolute
                .iter()
                .any(|row| row.metric == "bytes_per_node" || row.metric == "growth"),
            "文本内存目前只有观测口径，不得冒充硬门禁"
        );
        let note = report
            .stage_notes
            .iter()
            .find(|note| note.starts_with("text memory (observation"))
            .expect("the text memory observation note");
        assert!(note.contains("NOT enforced"), "{note}");
        assert!(note.contains("B/node at 1k"), "{note}");

        let mut measured = measured_full();
        measured.memory.text_slot_bytes = Some(120);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "TextSlot", "text_slot").verdict,
            ComparisonVerdict::Fail
        );

        let mut measured = measured_full();
        measured.text_memory = TextMemory::default();
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("no text-memory measurement")),
            "{:?}",
            report.stage_notes
        );
        assert_eq!(report.failures(), 0);

        let mut measured = measured_full();
        set_uploaded_bytes(&mut measured, "E8b_upload_warp", Some(5_000_000));
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "frame upload", "upload").verdict,
            ComparisonVerdict::Fail
        );

        let mut measured = measured_full();
        for record in &mut measured.scenes {
            record.uploaded_bytes = None;
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            !report.absolute.iter().any(|row| row.metric == "upload"),
            "没有 renderer 行时不得伪造 0 上传"
        );
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("no SCENE row exported uploaded_bytes")),
            "{:?}",
            report.stage_notes
        );
    }

    #[test]
    fn the_glyph_upload_identities_fail_on_instances_stride_quad_count_or_a_short_upload() {
        let baseline = recorded_baseline();
        let report = compare(&baseline, &measured_full(), Some(overhead(0.0)));
        for (row, metric, expected, measured) in [
            ("E8b upload 1k", "runs", 1_000.0, 1_000.0),
            ("E8b upload 1k", "quads", 19_000.0, 19_000.0),
            ("E8b upload 1k", "quad B", 20.0, 20.0),
            ("E8b upload 1k", "upload", 420_000.0, 420_000.0),
            ("E8b upload 2k", "runs", 2_000.0, 2_000.0),
            ("E8b upload 2k", "quads", 36_000.0, 36_000.0),
            ("E8b upload 2k", "quad B", 20.0, 20.0),
            ("E8b upload 2k", "upload", 800_000.0, 800_000.0),
        ] {
            let absolute = absolute_row(&report, row, metric);
            assert_eq!(absolute.limit, expected, "{row} {metric}");
            assert_eq!(absolute.measured, measured, "{row} {metric}");
            assert_eq!(absolute.verdict, ComparisonVerdict::Pass, "{row} {metric}");
        }
        assert_eq!(
            absolute_row(&report, "frame upload", "upload").verdict,
            ComparisonVerdict::Pass,
            "2k 行恰好 800000 B，仍在 ≤0.8 MB 门禁内"
        );

        let mut measured = measured_full();
        set_counters(
            &mut measured,
            "E8b_upload_warp",
            glyph_counters(19_000, 1_000, 19_000, 380_000),
        );
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E8b upload 1k", "instances").verdict,
            ComparisonVerdict::Fail,
            "字形进 128 B 实例（instances != runs）必须红"
        );

        let mut measured = measured_full();
        set_counters(
            &mut measured,
            "E8b_upload_warp",
            glyph_counters(1_000, 1_000, 19_000, 24 * 19_000),
        );
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E8b upload 1k", "quad B").verdict,
            ComparisonVerdict::Fail,
            "quad 步长 24 B（少一档）必须红"
        );

        let mut measured = measured_full();
        set_counters(
            &mut measured,
            "E8b_upload_warp_2k",
            glyph_counters(2_000, 2_000, 35_000, 700_000),
        );
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E8b upload 2k", "quads").verdict,
            ComparisonVerdict::Fail,
            "少画字形（quads != 36000）必须红"
        );
        assert_eq!(
            absolute_row(&report, "E8b upload 2k", "upload").verdict,
            ComparisonVerdict::Fail,
            "少 quad 后上传等式也必须红"
        );

        let mut measured = measured_full();
        set_uploaded_bytes(&mut measured, "E8b_upload_warp_2k", Some(790_000));
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E8b upload 2k", "upload").verdict,
            ComparisonVerdict::Fail,
            "上传少于 runs x 40 + quads x 20 + geometry 必须红"
        );
    }

    #[test]
    fn e10_is_hard_gated_at_three_milliseconds_next_to_its_relative_row() {
        let baseline = recorded_baseline();
        let report = compare(&baseline, &measured_full(), Some(overhead(0.0)));
        let row = absolute_row(&report, E10_SCENE_NAME, "p50");
        assert_eq!(row.limit, 3_000_000.0, "AD-024 硬门禁 <=3.0 ms");
        assert_eq!(row.verdict, ComparisonVerdict::Pass, "2.96 ms 必须过");
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains(E10_SCENE_NAME) && note.contains("AD-024")),
            "{:?}",
            report.stage_notes
        );
        assert!(report.rows.iter().any(|row| row.name == E10_SCENE_NAME));

        let mut measured = measured_full();
        set_scene_p50(&mut measured, E10_SCENE_NAME, 3_100_000.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, E10_SCENE_NAME, "p50").verdict,
            ComparisonVerdict::Fail,
            "3.1 ms 必须红"
        );

        let mut measured = measured_full();
        measured
            .scenes
            .retain(|record| record.name != E10_SCENE_NAME);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            report.absolute_missing.contains(&E10_SCENE_NAME),
            "{:?}",
            report.absolute_missing
        );
    }

    #[test]
    fn an_e1_p50_over_its_absolute_limit_fails_the_bench_step() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        set_scene_p50(&mut measured, "E1_single_color_1k", 3_200.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        let row = absolute_row(&report, "E1_single_color_1k", "p50");
        assert_eq!(row.verdict, ComparisonVerdict::Fail);
        assert_eq!(row.limit, 3_000.0);
        assert!(report.failures() >= 1);

        let mut measured = measured_full();
        set_scene_p50(&mut measured, "E1_single_color_10k", 3_600.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E1_single_color_10k", "p50").verdict,
            ComparisonVerdict::Fail
        );

        let mut measured = measured_full();
        set_scene_p50(&mut measured, "E1_single_color_50k", 4_100.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E1_single_color_50k", "p50").verdict,
            ComparisonVerdict::Fail
        );
    }

    #[test]
    fn an_e1_slope_over_the_limit_fails_even_below_the_absolute_caps() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        set_scene_p50(&mut measured, "E1_single_color_1k", 1_000.0);
        set_scene_p50(&mut measured, "E1_single_color_50k", 3_900.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E1_single_color_1k", "p50").verdict,
            ComparisonVerdict::Pass
        );
        assert_eq!(
            absolute_row(&report, "E1_single_color_50k", "p50").verdict,
            ComparisonVerdict::Pass
        );
        let slope = absolute_row(&report, "E1 slope (1k->50k)", "slope");
        assert_eq!(slope.verdict, ComparisonVerdict::Fail);
        assert!((slope.measured - (3_900.0 - 1_000.0) / 49_000.0).abs() < 1e-9);
    }

    #[test]
    fn an_e5_p50_over_ten_microseconds_fails_the_bench_step() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        set_scene_p50(&mut measured, E5_SCENE_NAME, 10_500.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, E5_SCENE_NAME, "p50").verdict,
            ComparisonVerdict::Fail
        );
        assert!(report.failures() >= 1);
    }

    #[test]
    fn a_paint_scanned_over_twice_dirty_fails_and_a_missing_count_only_notes() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        set_paint_scanned(&mut measured, "E1_single_color_10k", Some(3));
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        let row = absolute_row(&report, "E1_single_color_10k", "paint_scanned");
        assert_eq!(row.verdict, ComparisonVerdict::Fail);
        assert_eq!(row.limit, 2.0);
        assert_eq!(row.measured, 3.0);

        let mut measured = measured_full();
        set_paint_scanned(&mut measured, "E1_single_color_10k", Some(2));
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            absolute_row(&report, "E1_single_color_10k", "paint_scanned").verdict,
            ComparisonVerdict::Pass
        );

        let mut measured = measured_full();
        set_paint_scanned(&mut measured, "E1_single_color_10k", None);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(
            report
                .stage_notes
                .iter()
                .any(|note| note.contains("E1_single_color_10k")),
            "{:?}",
            report.stage_notes
        );
        assert!(
            !report
                .absolute
                .iter()
                .any(|row| row.name == "E1_single_color_10k" && row.metric == "paint_scanned")
        );
    }

    #[test]
    fn a_missing_absolute_scene_row_fails_the_bench_step() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured
            .scenes
            .retain(|record| record.name != "E1_single_color_50k");
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(report.absolute_missing.contains(&"E1_single_color_50k"));
        assert!(report.absolute_missing.contains(&"E1 slope (1k->50k)"));
        assert!(report.failures() >= 2);
    }

    #[test]
    fn merged_paint_counts_and_counters_keep_the_present_median() {
        let mut first = measured_full();
        set_paint_scanned(&mut first, "E1_single_color_1k", Some(1));
        let mut second = measured_full();
        set_paint_scanned(&mut second, "E1_single_color_1k", Some(3));
        let mut third = measured_full();
        set_paint_scanned(&mut third, "E1_single_color_1k", Some(2));
        set_counters(
            &mut third,
            E17B_SCENE_NAME,
            SceneCounters {
                fanout: Some(1_000),
                epochs: Some(1),
                pending: Some(5),
                complete: Some(98),
                ..SceneCounters::default()
            },
        );
        let merged = merge_runs(&[first, second, third]).expect("merge three rounds");
        let observation = merged
            .observations
            .iter()
            .find(|observation| observation.name == "E1_single_color_1k")
            .expect("merged paint observation");
        assert_eq!(observation.paint.scanned, Some(2));
        assert_eq!(observation.paint.emitted, Some(1));
        let e17b = merged
            .observations
            .iter()
            .find(|observation| observation.name == E17B_SCENE_NAME)
            .expect("merged E17b observation");
        assert_eq!(e17b.counters.fanout, Some(1_000));
        assert_eq!(e17b.counters.epochs, Some(1));
        assert_eq!(e17b.counters.complete, Some(98));
        assert_eq!(merged.text_memory.per_node_1k, Some(400.0));
        assert_eq!(merged.text_memory.per_node_5k, Some(410.0));
    }

    #[test]
    fn a_row_below_eight_samples_is_explained_instead_of_failed() {
        let mut baseline = recorded_baseline();
        for record in &mut baseline.scenes.benchmarks {
            if record.name == "E13_fixture" {
                record.samples = Some(4);
            }
        }
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E13_fixture" {
                record.p50_ns = Some(5_250.0);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "E13_fixture" && row.metric == Metric::P50Ns)
            .expect("the low-sample row");
        assert_eq!(row.verdict, ComparisonVerdict::Explain);
        assert!(row.downgraded);
        assert_eq!(report.low_sample_rows(), 1);
    }

    #[test]
    fn the_observation_only_scene_rows_are_explained_instead_of_failed() {
        let mut baseline = recorded_baseline();
        for record in &mut baseline.scenes.benchmarks {
            if record.name == "first_frame_window_resources" {
                record.samples = Some(12);
            }
        }
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "first_frame_window_resources" {
                record.p50_ns = Some(198_000_000.0);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "first_frame_window_resources" && row.metric == Metric::P50Ns)
            .expect("the observation-only row");
        assert_eq!(row.verdict, ComparisonVerdict::Explain);
        assert!(row.downgraded);
        assert_eq!(row.sample_floor, SCENE_OBSERVATION_SAMPLES);

        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E5_fixture" {
                record.p50_ns = Some(5_250.0);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        let full_sample_row = report
            .rows
            .iter()
            .find(|row| row.name == "E5_fixture" && row.metric == Metric::P50Ns)
            .expect("the full-sample row");
        assert_eq!(full_sample_row.verdict, ComparisonVerdict::Fail);
        assert!(!full_sample_row.downgraded);
    }

    #[test]
    fn a_scene_allocation_growth_over_twenty_percent_is_only_explained() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E5_fixture" {
                record.allocations = Some(13);
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "E5_fixture" && row.metric == Metric::Allocations)
            .expect("the allocation row");
        assert_eq!(row.verdict, ComparisonVerdict::Explain);
        assert!(!report.rows.iter().any(|row| {
            row.metric == Metric::Allocations && row.verdict == ComparisonVerdict::Fail
        }));
    }

    #[test]
    fn only_the_allocation_metric_accepts_a_zero_measurement() {
        for metric in [
            Metric::P50Ns,
            Metric::P95Ns,
            Metric::P99Ns,
            Metric::GpuNsP50,
            Metric::GpuNsP95,
            Metric::LiveBytes,
            Metric::ModelRatio,
        ] {
            assert!(metric.accepts(1.0));
            assert!(!metric.accepts(0.0), "{metric:?} must stay positive");
            assert!(!metric.accepts(-1.0));
            assert!(!metric.accepts(f64::NAN));
        }
        assert!(Metric::Allocations.accepts(0.0));
        assert!(Metric::Allocations.accepts(3.0));
        assert!(!Metric::Allocations.accepts(-1.0));
        assert!(!Metric::Allocations.accepts(f64::NAN));
    }

    #[test]
    fn zero_allocation_rows_pass_explain_and_improve_without_dividing_by_zero() {
        let mut zero_baseline = recorded_baseline();
        for record in &mut zero_baseline.scenes.benchmarks {
            if record.name == "E5_fixture" {
                record.allocations = Some(0);
            }
        }
        let mut zero_measured = measured_full();
        for record in &mut zero_measured.scenes {
            if record.name == "E5_fixture" {
                record.allocations = Some(0);
            }
        }
        let report = compare(&zero_baseline, &zero_measured, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "E5_fixture" && row.metric == Metric::Allocations)
            .expect("the zero to zero allocation row");
        assert_eq!(row.verdict, ComparisonVerdict::Pass);
        assert_eq!(row.change_percent, Some(0.0));
        assert_eq!(report.failures(), 0);

        let mut grown = zero_measured.clone();
        for record in &mut grown.scenes {
            if record.name == "E5_fixture" {
                record.allocations = Some(3);
            }
        }
        let report = compare(&zero_baseline, &grown, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "E5_fixture" && row.metric == Metric::Allocations)
            .expect("the zero to three allocation row");
        assert_eq!(row.verdict, ComparisonVerdict::Explain);
        assert_eq!(row.change_percent, None);
        assert_eq!(report.failures(), 0);
        assert_eq!(report.explanations(), 1);

        let mut dropped = measured_full();
        for record in &mut dropped.scenes {
            if record.name == "E5_fixture" {
                record.allocations = Some(0);
            }
        }
        let report = compare(&recorded_baseline(), &dropped, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "E5_fixture" && row.metric == Metric::Allocations)
            .expect("the ten to zero allocation row");
        assert_eq!(row.verdict, ComparisonVerdict::Improved);
        assert_eq!(row.change_percent, Some(-100.0));
        assert_eq!(report.failures(), 0);
    }

    #[test]
    fn a_zero_allocation_baseline_records_clean_and_renders_without_nan() {
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if matches!(record.name.as_str(), "E13_fixture" | "E14_fixture") {
                record.allocations = Some(0);
            }
        }
        let baseline = build_baseline(&previous_baseline(), &measured, 3, meta(), &[])
            .expect("record a zero allocation scene");
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert_eq!(report.explanations(), 0);
        assert!(report.invalid.is_empty());

        let output = Output::new(tempfile::tempfile().expect("temp log file"));
        output.start_capture();
        report.render(&output, Path::new("perf-baseline.json"), &baseline.meta);
        let text = output.take_capture().expect("the captured report");
        assert!(text.contains("0.000 -> 0.000 (+0.00%"), "{text}");
        assert!(!text.contains("NaN"), "{text}");
        assert!(!text.contains("inf"), "{text}");

        let mut grown = measured.clone();
        for record in &mut grown.scenes {
            if record.name == "E13_fixture" {
                record.allocations = Some(2);
            }
        }
        let report = compare(&baseline, &grown, Some(overhead(0.0)));
        let row = report
            .rows
            .iter()
            .find(|row| row.name == "E13_fixture" && row.metric == Metric::Allocations)
            .expect("the zero to two allocation row");
        assert_eq!(row.verdict, ComparisonVerdict::Explain);
        assert_eq!(row.change_percent, None);
        let output = Output::new(tempfile::tempfile().expect("temp log file"));
        output.start_capture();
        report.render(&output, Path::new("perf-baseline.json"), &baseline.meta);
        let text = output.take_capture().expect("the captured report");
        assert!(text.contains("(baseline 0"), "{text}");
        assert!(!text.contains("NaN"), "{text}");
        assert!(!text.contains("inf"), "{text}");
    }

    #[test]
    fn a_non_positive_or_non_finite_timing_value_is_still_invalid() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured.scenes[0].p50_ns = Some(0.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.invalid.len(), 1);
        assert!(report.failures() >= 1);

        let mut negative = recorded_baseline();
        negative.scenes.benchmarks[0].p50_ns = Some(-1.0);
        let report = compare(&negative, &measured_full(), Some(overhead(0.0)));
        assert!(report.invalid.iter().any(|row| row.metric == Metric::P50Ns));
        assert!(report.failures() >= 1);

        let mut nan = measured_full();
        nan.memory.benchmarks[0].model_ratio = Some(f64::NAN);
        let report = compare(&recorded_baseline(), &nan, Some(overhead(0.0)));
        assert!(
            report
                .invalid
                .iter()
                .any(|row| row.metric == Metric::ModelRatio)
        );
        assert!(report.failures() >= 1);
    }

    #[test]
    fn user_notes_follow_the_generated_bench_notes_in_the_recorded_meta() {
        let measured = measured_full();
        let user_notes = vec![
            "env load: 12% background CPU during the run".to_owned(),
            "A/B: probe overhead 2.1% on 3 of 5 rounds".to_owned(),
        ];
        let baseline = build_baseline(&previous_baseline(), &measured, 3, meta(), &user_notes)
            .expect("record with user notes");
        let generated = record_notes(&measured, 3);
        assert_eq!(
            baseline.meta.notes.len(),
            generated.len() + user_notes.len()
        );
        assert_eq!(baseline.meta.notes[..generated.len()], generated[..]);
        assert_eq!(
            baseline.meta.notes[generated.len()..],
            [
                "note: env load: 12% background CPU during the run",
                "note: A/B: probe overhead 2.1% on 3 of 5 rounds",
            ]
        );
    }

    #[test]
    fn recording_replaces_previous_user_notes_and_keeps_the_startup_notes() {
        let mut previous = previous_baseline();
        previous.meta.notes = vec![
            "startup: keep".to_owned(),
            "note: stale".to_owned(),
            "bench: stale".to_owned(),
        ];
        let mut pinned = meta();
        pinned.notes = previous.meta.notes.clone();
        let measured = measured_full();
        let baseline = build_baseline(&previous, &measured, 3, pinned, &["fresh".to_owned()])
            .expect("record with a fresh note");
        assert_eq!(
            baseline.meta.notes.first().map(String::as_str),
            Some("startup: keep")
        );
        assert!(
            baseline
                .meta
                .notes
                .iter()
                .all(|note| !note.contains("stale"))
        );
        assert_eq!(
            baseline.meta.notes.last().map(String::as_str),
            Some("note: fresh")
        );
        assert_eq!(
            baseline.meta.notes.len(),
            record_notes(&measured, 3).len() + 2
        );

        let mut pinned = meta();
        pinned.notes = previous.meta.notes.clone();
        let baseline = build_baseline(&previous, &measured, 3, pinned, &[])
            .expect("record without user notes");
        assert!(
            baseline
                .meta
                .notes
                .iter()
                .all(|note| !note.starts_with(USER_NOTE_PREFIX))
        );
    }

    #[test]
    fn the_comparison_ignores_the_recorded_meta_notes() {
        let mut baseline = recorded_baseline();
        baseline.meta.notes = vec![
            "note: a load annotation".to_owned(),
            "bench: a generated note".to_owned(),
        ];
        let report = compare(&baseline, &measured_full(), Some(overhead(0.0)));
        assert_eq!(report.failures(), 0);
        assert_eq!(report.explanations(), 0);
    }

    #[test]
    fn a_frame_class_change_or_a_missing_startup_section_fails_the_comparison() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        for record in &mut measured.scenes {
            if record.name == "E5_fixture" {
                record.frame_class = Some("none".to_owned());
            }
        }
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.frame_class_mismatches.len(), 1);
        assert!(report.failures() >= 1);

        let mut empty_startup = baseline;
        empty_startup.startup = PerfBaseline::skeleton().startup;
        let report = compare(&empty_startup, &measured_full(), Some(overhead(0.0)));
        assert_eq!(
            report.missing_startup,
            [
                "present_basis",
                "cold",
                "warm",
                "first_frame_missing_glyphs",
                "first_frame_total_glyphs",
                "first_frame_rasterized"
            ]
        );
    }

    #[test]
    fn the_gpu_section_compares_the_adapter_name_the_static_values_and_the_timings() {
        let baseline = recorded_baseline();
        let mut measured = measured_full();
        measured.gpu.adapter_name = Some("NVIDIA GeForce RTX 5080".to_owned());
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(
            report.adapter_mismatch,
            Some((
                "Microsoft Basic Render Driver".to_owned(),
                "NVIDIA GeForce RTX 5080".to_owned()
            ))
        );
        measured.gpu.adapter_name = Some("Microsoft Basic Render Driver".to_owned());
        measured.gpu.fill_sweep[0].bytes_px = Some(560.0);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert_eq!(report.static_mismatches.len(), 1);
        assert_eq!(report.static_mismatches[0].field, "bytes_px");
        measured.gpu.fill_sweep[0].bytes_px = Some(128.0);
        measured.gpu.fill_sweep[0].gpu_ns_p50 = Some(580_000);
        let report = compare(&baseline, &measured, Some(overhead(0.0)));
        assert!(report
            .rows
            .iter()
            .any(|row| row.metric == Metric::GpuNsP50 && row.verdict == ComparisonVerdict::Fail));
    }

    #[test]
    fn an_empty_baseline_section_or_a_missing_overhead_sample_fails_the_comparison() {
        let mut baseline = recorded_baseline();
        baseline.scenes.benchmarks.clear();
        baseline.memory.benchmarks.clear();
        baseline.gpu.fill_sweep.clear();
        let report = compare(&baseline, &measured_full(), None);
        assert_eq!(report.empty_sections, ["scenes", "memory", "gpu"]);
        assert!(report.missing_overhead);
        assert_eq!(report.failures(), 4);
    }

    #[test]
    fn an_unrecorded_or_invalid_metric_fails_and_a_measured_name_outside_the_baseline_is_a_note() {
        let mut measured = measured_full();
        measured
            .criterion
            .push(record("extra_benchmark", Some(10.0), Some(11.0)));
        measured.scenes[0].p50_ns = None;
        let report = compare(&recorded_baseline(), &measured, Some(overhead(0.0)));
        assert_eq!(
            report.unbaselined.len(),
            3,
            "extra_benchmark 与两条不入基线的 S3 行都只是 NOTE：{:?}",
            report.unbaselined
        );
        assert_eq!(report.invalid.len(), 1);
        let mut unrecorded = recorded_baseline();
        unrecorded.criterion.benchmarks[0].p50_ns = None;
        let report = compare(&unrecorded, &measured_full(), Some(overhead(0.0)));
        assert_eq!(report.unrecorded.len(), 1);
    }

    #[test]
    fn the_duration_and_byte_formatters_pick_a_readable_unit() {
        assert_eq!(format_duration_ns(500.12), "500.12 ns");
        assert_eq!(format_duration_ns(11_260.0), "11.260 µs");
        assert_eq!(format_duration_ns(1_510_000.0), "1.5100 ms");
        assert_eq!(format_duration_ns(1_500_000_000.0), "1.5000 s");
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_bytes(1_500_000.0), "1.50 MB");
    }

    #[test]
    fn the_overhead_args_filter_the_benchmark_and_pair_the_two_builds() {
        assert_eq!(
            overhead_args(&[], "p0-overhead-anchor-0", false),
            [
                "bench",
                "-p",
                "ui_core",
                "--no-default-features",
                "--bench",
                "perf",
                "--",
                "frame_full_10k",
                "--save-baseline",
                "p0-overhead-anchor-0"
            ]
        );
        assert_eq!(
            overhead_args(&["perf-probe"], "p0-overhead-anchor-0", true),
            [
                "bench",
                "-p",
                "ui_core",
                "--no-default-features",
                "--features",
                "perf-probe",
                "--bench",
                "perf",
                "--",
                "frame_full_10k",
                "--baseline",
                "p0-overhead-anchor-0"
            ]
        );
    }

    #[test]
    fn an_empty_sample_set_yields_no_overhead_row() {
        assert_eq!(overhead_row(&[], Duration::from_secs(1)), None);
    }

    #[test]
    fn the_medians_handle_even_and_odd_counts() {
        assert_eq!(median_f64(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median_f64(&[4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(median_f64(&[]), None);
        assert_eq!(median_u64(&[4, 1, 2, 3]), Some(2));
        assert_eq!(median_u64(&[5, 1, 3]), Some(3));
        assert_eq!(median_u32(&[10, 20, 30]), Some(20));
        assert_eq!(median_u32(&[]), None);
    }
}
