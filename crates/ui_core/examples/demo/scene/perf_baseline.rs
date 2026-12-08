use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use ui_core::{
    app::{App, AppHandle, Application},
    interaction::ScrollHandle,
    math::{LogicalPoint, LogicalSize, px},
    node::signal::Signal,
    perf::diagnostics::{DiagnosticsSampler, RuntimeDiagnostics},
    window::WindowId,
};

use super::{Scene, ime::ImeField, window_size};

const SCHEMA_VERSION: u32 = 1;
const DEFAULT_WARMUP_S: f64 = 2.0;
const DEFAULT_DURATION_S: f64 = 5.0;
const DEFAULT_REFRESH_HZ: u32 = 60;
const MAX_SECONDS: f64 = 3600.0;
const MIN_DURATION_S: f64 = 0.001;
const MAX_REFRESH_HZ: u32 = 1000;
const REFRESH_MISMATCH_HZ: f64 = 0.5;
const STARTUP_PRESENT_GRACE: Duration = Duration::from_millis(500);
const STARTUP_RETRY: Duration = Duration::from_millis(500);
#[cfg(not(test))]
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(test)]
const STARTUP_TIMEOUT: Duration = Duration::from_millis(700);
const TEXT_LOAD_INTERVAL: Duration = Duration::from_millis(100);
const TEXT_LOAD_CHUNK: &str = "行情更新，价格波动";
const TEXT_DIGITS_CHUNK: &str =
    "12345678901234567890 98765432109876543210 31415926535897932384626433832795";
const TEXT_EDIT10K_LINES: usize = 10_000;
const TEXT_EDIT10K_LINE: &str = "第{index}行行情数据价格波动测试文本";
#[cfg(not(test))]
const DRAIN_LIMIT: Duration = Duration::from_millis(500);
#[cfg(test)]
const DRAIN_LIMIT: Duration = Duration::from_millis(100);
const SETTLE_PERIODS: u32 = 3;
const SCROLL_STEP: f32 = 6.0;
const SCROLL_WRAP_Y: f32 = 300.0;
const SWATCH_COUNT: u8 = 3;
const PRESENTATION_SCAN: usize = 64;
const NANOSECONDS_PER_MILLISECOND: f64 = 1.0e-6;
const SOURCE_FRAME_CPU: &str = "perf-probe FrameProfile.total_ns";
const SOURCE_FRAME_PRESENT_INTERVAL: &str =
    "FramePresentation.presented_at; completed_at when a frame has no presented evidence";
const SOURCE_FRAME_GPU: &str = "perf-probe FrameProfile.gpu_ns";
const SOURCE_DRAW_CALLS: &str = "perf-probe FrameProfile.draw_calls";
const SOURCE_STARTUP: &str = "main entry Instant to the earliest observed committed frame: FramePresentation.published_at, or the observation instant when a committed frame is seen before any presentation evidence; first_presented_frame_ms uses the earliest presented_at evidence and falls back to completed_at (presented_source says which); the startup phase arms a timer check at most every 500ms and finishes at most 500ms after the first committed observation; timeout=true means no committed frame was observed within the startup limit and waited_ms then records the timeout wait, otherwise waited_ms is main-entry to first-committed-observation; checks counts startup timer checks";
const SOURCE_DRIVES_FRAMES: &str = "true only for animation/scroll, which arm the frame ticker during measurement; static/text/idle keep the ticker disarmed and arm no per-frame timer (ticker_armed=false)";
const SOURCE_DROP_RATE: &str = "drop_rate = dropped_frames / (presented_frames - 1), where intervals count = presented_frames - 1 and an interval counts as dropped when it exceeds 1.5x requested_refresh_hz period; dropped_frames/drop_rate are null unless drives_frames (continuous scenarios only)";
const SOURCE_EXPECTED_FRAMES: &str = "round(duration_s x requested_refresh_hz) when drives_frames, null otherwise; presented_frames counts frames with presentation evidence in the measurement window";
const SOURCE_REFRESH_HZ: &str = "requested_refresh_hz is the CLI value used for drop threshold and expected_frames; measured_refresh_hz is the window display refresh used by the frame ticker. They may differ slightly; warnings lists mismatches >= 0.5 Hz, and when measured_refresh_hz is unavailable the ticker falls back to requested_refresh_hz";
const SOURCE_IDLE: &str = "idle waits at least duration_s with the frame ticker disarmed and no frame requests; frames_committed/drives_frames=false/ticker_armed=false/frame_hook_invocations are deltas over the measurement window; wake_reason is not exposed by the public API";
const SOURCE_RUNTIME_DIAGNOSTICS: &str = "ui_core perf::diagnostics snapshot sampled during the run (last sample): compositor clock counters come from the Windows renderer diagnostics (cumulative since process start; zero on non-Windows), animation counts from the engine animation tick probe, begin_frames from the per-window FrameClock token counters, frames.presented/present intervals from observed FramePresentation.presented_at timestamps";
const SOURCE_BATCHES: &str = "perf-probe FrameProfile.batches: RenderStats.batches = payload DrawBatch count for the presented frame (recorded batch/payload count that drives draw calls, not a GPU submission count)";
const SOURCE_DRAWN_RUNS: &str = "perf-probe FrameProfile.drawn_runs: payload.drawn_runs() glyph run count after glyph-run batching (recorded payload count, not a submitted-command count)";
const SOURCE_DRAWN_QUADS: &str = "perf-probe FrameProfile.drawn_quads: payload.drawn_quads() glyph quad payload count (recorded payload count, not a submitted-command count)";
const SOURCE_CLIP_LIMIT_HITS: &str = "FramePayload::clip_limit_hits(): clip table references redirected to the conservative overflow entry when the rebuilt table exceeds MAX_CLIP_ENTRIES";
const SOURCE_CLIP_LIMIT_DROPPED: &str = "FramePayload::clip_limit_dropped(): original clip table entries truncated when the rebuilt table exceeds MAX_CLIP_ENTRIES";
const SOURCE_EXPAND_MS: &str = "render-thread RenderRequest::expand compose cost incl. clip-table rebuild/limit enforcement; timed on the render thread and carried via FramePayload/RenderStats.expand_ns (not a UI-thread segment, not part of submit_ns)";
const SOURCE_UPLOAD_BYTES: &str = "perf-probe FrameProfile.instance_bytes_uploaded/glyph_run_bytes_uploaded/glyph_quad_bytes_uploaded/geometry_uploaded_bytes for the presented frame";
const SOURCE_TEXT_PASS_MS: &str =
    "perf-probe FrameProfile.text_ns (text pass total) for the presented frame";
const SOURCE_TEXT_FANOUT_MS: &str = "perf-probe FrameProfile.text_fanout_ns";
const SOURCE_TEXT_SHAPE_MS: &str = "perf-probe FrameProfile.text_shape_ns";
const SOURCE_TEXT_REGEN_MS: &str = "perf-probe FrameProfile.text_regen_ns";
const SOURCE_TEXT_UPLOAD_MS: &str = "perf-probe FrameProfile.text_upload_ns";
const SOURCE_TEXT_COUNTS: &str = "perf-probe FrameProfile.text_shaped/text_laid/text_reused/text_rasterized/text_stale counters for the presented frame";
const SCHEMA_NOTES: &[&str] = &[
    "schema_version stays 1: M2 metric blocks are additive optional fields, so M0/M1 readers that ignore unknown fields keep working",
    "M2 blocks per load scenario: batches, drawn_runs, drawn_quads, instances, clip_limit_hits, clip_limit_dropped, expand_ms, instance_bytes_uploaded, glyph_run_bytes_uploaded, glyph_quad_bytes_uploaded, geometry_uploaded_bytes",
    "every metric block is an object with p50/p95/p99/max over the measurement window; *_ms values are milliseconds, *_bytes values are bytes, expand_ms is render-thread RenderRequest::expand timing carried via FramePayload/RenderStats.expand_ns (not a UI-thread segment)",
    "static/idle stay cadence-free (null cadence blocks) while draw/batch/upload blocks remain available for static frames when present",
    "text blocks are additive: text_pass_ms/text_fanout_ms/text_shape_ms/text_regen_ms/text_upload_ms plus text_shaped/laid/reused/rasterized/stale counters; --text-load selects cjk/digits/edit10k/scroll load for the text scenario",
    "diagnostics is an additive C-track observability block: compositor clock / animation tick / begin-frame token counters and present-interval stats sampled once more at run end; its counters are cumulative for the process (see sources.runtime_diagnostics)",
];
const PRESENTED_SOURCE: &str = "presented_at";
const COMPLETED_SOURCE: &str = "completed_at_fallback";
const UNAVAILABLE_SOURCE: &str = "unavailable_timeout";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScenarioSelection {
    Static,
    Text,
    Animation,
    Scroll,
    Idle,
    Startup,
    All,
}

impl ScenarioSelection {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "static" => Ok(Self::Static),
            "text" => Ok(Self::Text),
            "animation" => Ok(Self::Animation),
            "scroll" => Ok(Self::Scroll),
            "idle" => Ok(Self::Idle),
            "startup" => Ok(Self::Startup),
            "all" => Ok(Self::All),
            other => Err(format!("未知场景：{other}")),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Text => "text",
            Self::Animation => "animation",
            Self::Scroll => "scroll",
            Self::Idle => "idle",
            Self::Startup => "startup",
            Self::All => "all",
        }
    }

    fn scenarios(self) -> Vec<ScenarioKind> {
        match self {
            Self::Static => vec![ScenarioKind::Static],
            Self::Text => vec![ScenarioKind::Text],
            Self::Animation => vec![ScenarioKind::Animation],
            Self::Scroll => vec![ScenarioKind::Scroll],
            Self::Idle => vec![ScenarioKind::Idle],
            Self::Startup => Vec::new(),
            Self::All => vec![
                ScenarioKind::Static,
                ScenarioKind::Text,
                ScenarioKind::Animation,
                ScenarioKind::Scroll,
                ScenarioKind::Idle,
            ],
        }
    }

    fn measures_startup(self) -> bool {
        matches!(self, Self::Startup | Self::All)
    }

    fn includes_text(self) -> bool {
        matches!(self, Self::Text | Self::All)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextLoad {
    Cjk,
    Digits,
    Edit10k,
    Scroll,
}

impl TextLoad {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "cjk" => Ok(Self::Cjk),
            "digits" => Ok(Self::Digits),
            "edit10k" => Ok(Self::Edit10k),
            "scroll" => Ok(Self::Scroll),
            other => Err(format!("未知文本负载：{other}")),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cjk => "cjk",
            Self::Digits => "digits",
            Self::Edit10k => "edit10k",
            Self::Scroll => "scroll",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScenarioKind {
    Static,
    Text,
    Animation,
    Scroll,
    Idle,
}

impl ScenarioKind {
    fn drives_frames(self) -> bool {
        matches!(self, Self::Animation | Self::Scroll)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Options {
    scenario: ScenarioSelection,
    warmup_s: f64,
    duration_s: f64,
    refresh_hz: u32,
    text_load: TextLoad,
    window_size: Option<LogicalSize>,
    out: PathBuf,
}

impl Options {
    fn refresh_period(&self) -> Duration {
        Duration::from_secs_f64(1.0 / f64::from(self.refresh_hz))
    }
}

pub(crate) fn options_from_args() -> Option<Options> {
    let mut args = Vec::new();
    for argument in std::env::args_os().skip(1) {
        let Some(text) = argument.to_str() else {
            eprintln!("demo --perf-baseline: 参数必须是 UTF-8 文本");
            std::process::exit(2);
        };
        args.push(text.to_owned());
    }
    match parse_args(&args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("demo --perf-baseline: {message}");
            eprintln!(
                "用法：--perf-baseline --scenario <static|text|animation|scroll|idle|startup|all> [--text-load <cjk|digits|edit10k|scroll>] [--window-size <WxH>] --warmup-s <秒> --duration-s <秒> --refresh-hz <Hz> --out <路径>"
            );
            std::process::exit(2);
        }
    }
}

fn parse_args(args: &[String]) -> Result<Option<Options>, String> {
    if !args.iter().any(|argument| argument == "--perf-baseline") {
        return Ok(None);
    }
    let mut scenario = ScenarioSelection::All;
    let mut warmup_s = DEFAULT_WARMUP_S;
    let mut duration_s = DEFAULT_DURATION_S;
    let mut refresh_hz = DEFAULT_REFRESH_HZ;
    let mut text_load = TextLoad::Cjk;
    let mut window_size = None;
    let mut out: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        match argument {
            "--perf-baseline" => index += 1,
            "--scenario" => {
                scenario = ScenarioSelection::parse(value_of(args, index, argument)?)?;
                index += 2;
            }
            "--warmup-s" => {
                warmup_s = parse_seconds(value_of(args, index, argument)?, argument)?;
                index += 2;
            }
            "--duration-s" => {
                duration_s = parse_seconds(value_of(args, index, argument)?, argument)?;
                index += 2;
            }
            "--refresh-hz" => {
                refresh_hz = value_of(args, index, argument)?
                    .parse::<u32>()
                    .map_err(|_| format!("{argument} 不是合法的刷新率"))?;
                index += 2;
            }
            "--text-load" => {
                text_load = TextLoad::parse(value_of(args, index, argument)?)?;
                index += 2;
            }
            "--window-size" => {
                window_size = Some(parse_window_size(value_of(args, index, argument)?)?);
                index += 2;
            }
            "--out" => {
                out = Some(PathBuf::from(value_of(args, index, argument)?));
                index += 2;
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    if !warmup_s.is_finite() || !(0.0..=MAX_SECONDS).contains(&warmup_s) {
        return Err(format!("--warmup-s 必须是 0..={MAX_SECONDS} 的有限秒数"));
    }
    if !duration_s.is_finite() || !(MIN_DURATION_S..=MAX_SECONDS).contains(&duration_s) {
        return Err(format!(
            "--duration-s 必须是 {MIN_DURATION_S}..={MAX_SECONDS} 的有限秒数"
        ));
    }
    if refresh_hz == 0 || refresh_hz > MAX_REFRESH_HZ {
        return Err(format!("--refresh-hz 必须在 1..={MAX_REFRESH_HZ} 之间"));
    }
    let out = out.ok_or_else(|| String::from("缺少 --out <路径>"))?;
    Ok(Some(Options {
        scenario,
        warmup_s,
        duration_s,
        refresh_hz,
        text_load,
        window_size,
        out,
    }))
}

fn value_of<'a>(args: &'a [String], index: usize, flag: &str) -> Result<&'a str, String> {
    args.get(index + 1)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} 缺少取值"))
}

fn parse_seconds(value: &str, flag: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .map_err(|_| format!("{flag} 不是合法的秒数：{value}"))
}

fn parse_window_size(value: &str) -> Result<LogicalSize, String> {
    let (width, height) = value
        .split_once('x')
        .ok_or_else(|| format!("--window-size 不是合法的 WxH：{value}"))?;
    let width = width
        .parse::<f32>()
        .map_err(|_| format!("--window-size 宽度不是合法数字：{width}"))?;
    let height = height
        .parse::<f32>()
        .map_err(|_| format!("--window-size 高度不是合法数字：{height}"))?;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(format!("--window-size 必须是正数：{value}"));
    }
    Ok(LogicalSize::new(px(width), px(height)))
}

#[derive(Clone, Debug, Serialize)]
struct BaselineReport {
    schema_version: u32,
    generated_at: String,
    platform: &'static str,
    profile: &'static str,
    features: Vec<&'static str>,
    requested_refresh_hz: u32,
    measured_refresh_hz: Option<f64>,
    warnings: Vec<String>,
    scenario: &'static str,
    text_load: Option<&'static str>,
    window: WindowJson,
    scenarios: ScenariosReport,
    diagnostics: Option<RuntimeDiagnostics>,
    sources: SourcesJson,
    schema_notes: Vec<&'static str>,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct WindowJson {
    width: f64,
    height: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct SourcesJson {
    frame_cpu_ms: &'static str,
    frame_present_interval_ms: &'static str,
    frame_gpu_ms: &'static str,
    draw_calls: &'static str,
    batches: &'static str,
    drawn_runs: &'static str,
    drawn_quads: &'static str,
    clip_limit_hits: &'static str,
    clip_limit_dropped: &'static str,
    expand_ms: &'static str,
    upload_bytes: &'static str,
    text_pass_ms: &'static str,
    text_fanout_ms: &'static str,
    text_shape_ms: &'static str,
    text_regen_ms: &'static str,
    text_upload_ms: &'static str,
    text_counts: &'static str,
    drives_frames: &'static str,
    drop_rate: &'static str,
    expected_frames: &'static str,
    refresh_hz: &'static str,
    startup: &'static str,
    idle: &'static str,
    runtime_diagnostics: &'static str,
}

#[derive(Clone, Debug, Default, Serialize)]
struct ScenariosReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    startup: Option<StartupReport>,
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    static_scene: Option<LoadReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<LoadReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    animation: Option<LoadReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scroll: Option<LoadReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idle: Option<IdleReport>,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct StartupReport {
    first_committed_frame_ms: Option<f64>,
    first_presented_frame_ms: Option<f64>,
    presented_source: &'static str,
    observed_frames: u64,
    timeout: bool,
    waited_ms: f64,
    checks: u32,
}

#[derive(Clone, Debug, Serialize)]
struct LoadReport {
    duration_s: f64,
    warmup_s: f64,
    frames: u64,
    drives_frames: bool,
    ticker_armed: bool,
    expected_frames: Option<u64>,
    presented_frames: u64,
    #[serde(flatten)]
    metrics: FrameMetrics,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct IdleReport {
    duration_s: f64,
    warmup_s: f64,
    frames: u64,
    frames_committed: u64,
    drives_frames: bool,
    ticker_armed: bool,
    frame_hook_invocations: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
struct FrameMetrics {
    frame_cpu_ms: Option<MetricStats>,
    frame_present_interval_ms: Option<MetricStats>,
    presentation_source: &'static str,
    frame_gpu_ms: Option<MetricStats>,
    frame_upload_cpu_ms: Option<MetricStats>,
    frame_present_cpu_ms: Option<MetricStats>,
    dropped_frames: Option<u64>,
    drop_rate: Option<f64>,
    draw_calls: Option<MetricStats>,
    batches: Option<MetricStats>,
    instances: Option<MetricStats>,
    drawn_runs: Option<MetricStats>,
    drawn_quads: Option<MetricStats>,
    clip_limit_hits: Option<MetricStats>,
    clip_limit_dropped: Option<MetricStats>,
    expand_ms: Option<MetricStats>,
    instance_bytes_uploaded: Option<MetricStats>,
    glyph_run_bytes_uploaded: Option<MetricStats>,
    glyph_quad_bytes_uploaded: Option<MetricStats>,
    geometry_uploaded_bytes: Option<MetricStats>,
    text_pass_ms: Option<MetricStats>,
    text_fanout_ms: Option<MetricStats>,
    text_shape_ms: Option<MetricStats>,
    text_regen_ms: Option<MetricStats>,
    text_upload_ms: Option<MetricStats>,
    text_shaped: Option<MetricStats>,
    text_laid: Option<MetricStats>,
    text_reused: Option<MetricStats>,
    text_rasterized: Option<MetricStats>,
    text_stale: Option<MetricStats>,
    damage_rects_p50: Option<f64>,
    full_blit_frames: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct MetricStats {
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
}

#[derive(Clone, Copy, Debug)]
struct FrameSample {
    index: u32,
    completed_at: Instant,
    presented_at: Option<Instant>,
    cpu_ns: Option<u64>,
    gpu_ns: Option<u64>,
    upload_cpu_ns: Option<u64>,
    present_cpu_ns: Option<u64>,
    draw_calls: Option<u32>,
    batches: Option<u32>,
    instances: Option<u32>,
    drawn_runs: Option<u32>,
    drawn_quads: Option<u32>,
    clip_limit_hits: Option<u32>,
    clip_limit_dropped: Option<u32>,
    expand_ns: Option<u64>,
    instance_bytes_uploaded: Option<u64>,
    glyph_run_bytes_uploaded: Option<u64>,
    glyph_quad_bytes_uploaded: Option<u64>,
    geometry_uploaded_bytes: Option<u64>,
    text_ns: Option<u64>,
    text_fanout_ns: Option<u64>,
    text_shape_ns: Option<u64>,
    text_regen_ns: Option<u64>,
    text_upload_ns: Option<u64>,
    text_shaped: Option<u32>,
    text_laid: Option<u32>,
    text_reused: Option<u32>,
    text_rasterized: Option<u32>,
    text_stale: Option<u32>,
    damage_rects: Option<u32>,
    full_blit: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default)]
struct StartupAccum {
    committed_frame_ms: Option<f64>,
    presented_frame_ms: Option<f64>,
    completed_frame_ms: Option<f64>,
    observed_frames: u64,
}

#[derive(Clone)]
struct FrameTicker {
    stopped: Arc<AtomicBool>,
    driving: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
}

impl FrameTicker {
    fn new() -> Self {
        Self {
            stopped: Arc::new(AtomicBool::new(false)),
            driving: Arc::new(AtomicBool::new(true)),
            wake: Arc::new(tokio::sync::Notify::new()),
        }
    }

    fn spawn(&self, handle: &AppHandle, period: Duration, window: WindowId) {
        let stopped = Arc::clone(&self.stopped);
        let driving = Arc::clone(&self.driving);
        let wake = Arc::clone(&self.wake);
        let handle = handle.clone();
        let runner = handle.clone();
        runner.spawn(async move {
            let mut next = tokio::time::Instant::now() + period;
            loop {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                if !driving.load(Ordering::Acquire) {
                    wake.notified().await;
                    next = tokio::time::Instant::now() + period;
                    continue;
                }
                tokio::time::sleep_until(next).await;
                next += period;
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                if driving.load(Ordering::Acquire) {
                    let handle = handle.clone();
                    handle.send(move |app| {
                        let _ = app.request_frame(window);
                    });
                }
            }
        });
    }

    fn set_driving(&self, driving: bool) {
        self.driving.store(driving, Ordering::Release);
        if driving {
            self.wake.notify_one();
        }
    }

    fn stop(&self) {
        self.driving.store(false, Ordering::Release);
        self.stopped.store(true, Ordering::Release);
        self.wake.notify_one();
    }
}

fn percentile(sorted: &[f64], quantile: f64) -> f64 {
    let last = sorted.len() - 1;
    if last == 0 {
        return sorted[0];
    }
    let position = quantile * last as f64;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    let weight = position - lower as f64;
    sorted[lower] + (sorted[upper] - sorted[lower]) * weight
}

fn metric_stats(samples: &[f64]) -> Option<MetricStats> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let max = sorted.last().copied().unwrap_or_default();
    Some(MetricStats {
        p50: percentile(&sorted, 0.50),
        p95: percentile(&sorted, 0.95),
        p99: percentile(&sorted, 0.99),
        max,
    })
}

fn stats_from_milliseconds<'a>(values: impl Iterator<Item = &'a u64>) -> Option<MetricStats> {
    let samples: Vec<f64> = values
        .map(|nanoseconds| *nanoseconds as f64 * NANOSECONDS_PER_MILLISECOND)
        .collect();
    metric_stats(&samples)
}

fn stats_from_counts<'a>(values: impl Iterator<Item = &'a u32>) -> Option<MetricStats> {
    let samples: Vec<f64> = values.map(|value| f64::from(*value)).collect();
    metric_stats(&samples)
}

fn stats_from_u64_counts<'a>(values: impl Iterator<Item = &'a u64>) -> Option<MetricStats> {
    let samples: Vec<f64> = values.map(|value| *value as f64).collect();
    metric_stats(&samples)
}

fn is_dropped(interval: Duration, refresh_hz: u32) -> bool {
    interval.as_secs_f64() > 1.5 / f64::from(refresh_hz)
}

fn load_metrics(
    samples: &[FrameSample],
    measure_start: u32,
    measure_end: u32,
    refresh_hz: u32,
    drives_frames: bool,
) -> FrameMetrics {
    let mut measured: Vec<&FrameSample> = samples
        .iter()
        .filter(|sample| sample.index > measure_start && sample.index <= measure_end)
        .collect();
    measured.sort_by_key(|sample| sample.index);
    let all_presented = measured.iter().all(|sample| sample.presented_at.is_some());
    let presentation_source = if all_presented {
        PRESENTED_SOURCE
    } else {
        COMPLETED_SOURCE
    };
    let timestamps: Vec<Instant> = measured
        .iter()
        .map(|sample| match sample.presented_at {
            Some(presented_at) if all_presented => presented_at,
            _ => sample.completed_at,
        })
        .collect();
    let intervals: Vec<Duration> = timestamps
        .windows(2)
        .map(|pair| pair[1].saturating_duration_since(pair[0]))
        .collect();
    let dropped = intervals
        .iter()
        .filter(|interval| is_dropped(**interval, refresh_hz))
        .count();
    let drop_rate = if intervals.is_empty() {
        0.0
    } else {
        dropped as f64 / intervals.len() as f64
    };
    let interval_samples: Vec<f64> = intervals
        .iter()
        .map(|interval| interval.as_secs_f64() * 1000.0)
        .collect();
    FrameMetrics {
        frame_cpu_ms: stats_from_milliseconds(
            measured.iter().filter_map(|sample| sample.cpu_ns.as_ref()),
        ),
        frame_present_interval_ms: drives_frames
            .then(|| metric_stats(&interval_samples))
            .flatten(),
        presentation_source,
        frame_gpu_ms: stats_from_milliseconds(
            measured.iter().filter_map(|sample| sample.gpu_ns.as_ref()),
        ),
        frame_upload_cpu_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.upload_cpu_ns.as_ref()),
        ),
        frame_present_cpu_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.present_cpu_ns.as_ref()),
        ),
        dropped_frames: drives_frames.then_some(dropped as u64),
        drop_rate: drives_frames.then_some(drop_rate),
        draw_calls: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.draw_calls.as_ref()),
        ),
        batches: stats_from_counts(measured.iter().filter_map(|sample| sample.batches.as_ref())),
        instances: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.instances.as_ref()),
        ),
        drawn_runs: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.drawn_runs.as_ref()),
        ),
        drawn_quads: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.drawn_quads.as_ref()),
        ),
        clip_limit_hits: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.clip_limit_hits.as_ref()),
        ),
        clip_limit_dropped: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.clip_limit_dropped.as_ref()),
        ),
        expand_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.expand_ns.as_ref()),
        ),
        instance_bytes_uploaded: stats_from_u64_counts(
            measured
                .iter()
                .filter_map(|sample| sample.instance_bytes_uploaded.as_ref()),
        ),
        glyph_run_bytes_uploaded: stats_from_u64_counts(
            measured
                .iter()
                .filter_map(|sample| sample.glyph_run_bytes_uploaded.as_ref()),
        ),
        glyph_quad_bytes_uploaded: stats_from_u64_counts(
            measured
                .iter()
                .filter_map(|sample| sample.glyph_quad_bytes_uploaded.as_ref()),
        ),
        geometry_uploaded_bytes: stats_from_u64_counts(
            measured
                .iter()
                .filter_map(|sample| sample.geometry_uploaded_bytes.as_ref()),
        ),
        text_pass_ms: stats_from_milliseconds(
            measured.iter().filter_map(|sample| sample.text_ns.as_ref()),
        ),
        text_fanout_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.text_fanout_ns.as_ref()),
        ),
        text_shape_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.text_shape_ns.as_ref()),
        ),
        text_regen_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.text_regen_ns.as_ref()),
        ),
        text_upload_ms: stats_from_milliseconds(
            measured
                .iter()
                .filter_map(|sample| sample.text_upload_ns.as_ref()),
        ),
        text_shaped: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.text_shaped.as_ref()),
        ),
        text_laid: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.text_laid.as_ref()),
        ),
        text_reused: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.text_reused.as_ref()),
        ),
        text_rasterized: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.text_rasterized.as_ref()),
        ),
        text_stale: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.text_stale.as_ref()),
        ),
        damage_rects_p50: stats_from_counts(
            measured
                .iter()
                .filter_map(|sample| sample.damage_rects.as_ref()),
        )
        .map(|stats| stats.p50),
        full_blit_frames: measured
            .iter()
            .filter(|sample| sample.full_blit == Some(true))
            .count() as u64,
    }
}

fn reported_features() -> Vec<&'static str> {
    let mut features = Vec::with_capacity(3);
    features.push("perf-probe");
    if cfg!(feature = "hud") {
        features.push("hud");
    }
    if cfg!(feature = "test-support") {
        features.push("test-support");
    }
    features
}

fn refresh_warnings(requested: u32, measured: Option<f32>) -> Vec<String> {
    let mut warnings = Vec::new();
    match measured.filter(|hz| hz.is_finite() && *hz > 1.0) {
        Some(measured) => {
            let delta = (f64::from(measured) - f64::from(requested)).abs();
            if delta >= REFRESH_MISMATCH_HZ {
                warnings.push(format!(
                    "requested_refresh_hz={requested} differs from measured_refresh_hz={measured:.3} by {delta:.3} Hz; drop_rate/expected_frames use requested_refresh_hz while the frame ticker paces at measured_refresh_hz"
                ));
            }
        }
        None => warnings.push(String::from(
            "measured_refresh_hz is unavailable; the frame ticker falls back to requested_refresh_hz",
        )),
    }
    warnings
}

fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

fn utc_timestamp(unix_ms: i64) -> String {
    let seconds = unix_ms.div_euclid(1000);
    let millis = unix_ms.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let within_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = within_day / 3600;
    let minute = (within_day % 3600) / 60;
    let second = within_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let shifted = days_since_epoch + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

fn millis_since(start: Instant, later: Instant) -> f64 {
    later.saturating_duration_since(start).as_secs_f64() * 1000.0
}

fn remaining_until(deadline: Instant, now: Instant) -> Duration {
    deadline
        .saturating_duration_since(now)
        .max(Duration::from_millis(1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    IdleStart,
    Startup,
    Warmup,
    Settle,
    Measure,
    Drain,
    Done,
}

struct RunState {
    window_size: LogicalSize,
    options: Options,
    window: WindowId,
    active: Signal<u8>,
    ime: Signal<ImeField>,
    scroll: Option<ScrollHandle>,
    process_started: Instant,
    refresh_period: Duration,
    scenarios: Vec<ScenarioKind>,
    scenario_index: usize,
    phase: Phase,
    phase_end: Instant,
    records: Vec<FrameSample>,
    startup: StartupAccum,
    results: ScenariosReport,
    last_driven_frame: u32,
    last_presentation_index: u32,
    measure_start_index: u32,
    measure_end_index: u32,
    measure_start_hook: u64,
    idle_hook_invocations: u64,
    idle_start_pending: bool,
    startup_started: Instant,
    startup_next_check: Instant,
    startup_observed_ms: Option<f64>,
    startup_timed_out_ms: f64,
    startup_timed_out: bool,
    startup_checks: u32,
    text_load: TextLoad,
    text_initialized: bool,
    edit_cursor: usize,
    next_text_write: Instant,
    animation_step: u8,
    scroll_y: f32,
    finished: bool,
    ticker: FrameTicker,
    ticker_started: bool,
    measured_refresh_hz: Option<f32>,
    sampler: DiagnosticsSampler,
    diagnostics: Option<RuntimeDiagnostics>,
}

impl RunState {
    fn new(
        options: Options,
        window_size: LogicalSize,
        window: WindowId,
        active: Signal<u8>,
        ime: Signal<ImeField>,
        scroll: Option<ScrollHandle>,
        process_started: Instant,
        refresh_period: Duration,
    ) -> Self {
        let scenarios = options.scenario.scenarios();
        let text_load = options.text_load;
        let now = Instant::now();
        Self {
            window_size,
            options,
            window,
            active,
            ime,
            scroll,
            process_started,
            refresh_period,
            scenarios,
            scenario_index: 0,
            phase: Phase::IdleStart,
            phase_end: now,
            records: Vec::new(),
            startup: StartupAccum::default(),
            results: ScenariosReport::default(),
            last_driven_frame: 0,
            last_presentation_index: 0,
            measure_start_index: 0,
            measure_end_index: 0,
            measure_start_hook: 0,
            idle_hook_invocations: 0,
            idle_start_pending: false,
            startup_started: now,
            startup_next_check: now,
            startup_observed_ms: None,
            startup_timed_out_ms: 0.0,
            startup_timed_out: false,
            startup_checks: 0,
            text_load,
            text_initialized: false,
            edit_cursor: 0,
            next_text_write: now,
            animation_step: 0,
            scroll_y: 0.0,
            finished: false,
            ticker: FrameTicker::new(),
            ticker_started: false,
            measured_refresh_hz: None,
            sampler: DiagnosticsSampler::new(),
            diagnostics: None,
        }
    }

    fn on_frame(&mut self, app: &mut App) {
        if self.finished {
            return;
        }
        if self.idle_start_pending && self.phase == Phase::Measure {
            self.idle_start_pending = false;
            self.measure_start_hook = app.frame_hook_invocations();
        }
        self.capture(app);
        if !matches!(self.phase, Phase::Warmup | Phase::Measure) {
            return;
        }
        let frame = frame_index(app, self.window);
        if frame <= self.last_driven_frame {
            return;
        }
        self.last_driven_frame = frame;
        match self.current_scenario() {
            Some(ScenarioKind::Animation) => {
                self.animation_step = (self.animation_step + 1) % SWATCH_COUNT;
                let _ = app.write(&self.active, self.animation_step);
            }
            Some(ScenarioKind::Scroll) => self.drive_scroll(app),
            _ => {}
        }
    }

    fn advance(&mut self, app: &mut App) {
        self.advance_at(app, Instant::now());
    }

    fn advance_at(&mut self, app: &mut App, now: Instant) {
        if self.finished {
            return;
        }
        self.capture(app);
        match self.phase {
            Phase::IdleStart => self.start(app, now),
            Phase::Startup => {
                self.startup_checks = self.startup_checks.saturating_add(1);
                let committed = self.startup.committed_frame_ms.is_some();
                let presented = self.startup.presented_frame_ms.is_some();
                let grace_passed = committed
                    && now.saturating_duration_since(self.startup_started) >= STARTUP_PRESENT_GRACE;
                if committed && (presented || grace_passed) {
                    self.begin_drain(app, now);
                } else if !committed && now >= self.phase_end {
                    self.startup_timed_out = true;
                    self.startup_timed_out_ms = millis_since(self.process_started, now);
                    self.begin_drain(app, now);
                } else {
                    self.startup_next_check = (self.startup_next_check + STARTUP_RETRY)
                        .min(self.phase_end)
                        .max(now + Duration::from_millis(1));
                }
            }
            Phase::Warmup => {
                if now >= self.phase_end {
                    self.begin_settle(now);
                } else if self.current_scenario() == Some(ScenarioKind::Text) {
                    self.drive_text(app, now);
                }
            }
            Phase::Settle => {
                if now >= self.phase_end {
                    self.begin_measure(app, now);
                }
            }
            Phase::Measure => {
                if now >= self.phase_end {
                    self.begin_drain(app, now);
                } else if self.current_scenario() == Some(ScenarioKind::Text) {
                    self.drive_text(app, now);
                }
            }
            Phase::Drain => {
                let caught_up = self.last_presentation_index >= self.measure_end_index;
                if caught_up || now >= self.phase_end {
                    self.finish_scenario(app);
                }
            }
            Phase::Done => {}
        }
        if !self.finished {
            self.ticker.set_driving(self.drives_frames());
        }
    }

    fn drives_frames(&self) -> bool {
        match self.phase {
            Phase::IdleStart | Phase::Startup | Phase::Warmup | Phase::Drain => true,
            Phase::Settle => false,
            Phase::Measure => self
                .current_scenario()
                .is_some_and(ScenarioKind::drives_frames),
            Phase::Done => false,
        }
    }

    fn next_delay(&self) -> Option<Duration> {
        let now = Instant::now();
        match self.phase {
            Phase::Done => None,
            Phase::Startup => Some(remaining_until(self.startup_next_check, now)),
            Phase::Warmup | Phase::Measure
                if self.current_scenario() == Some(ScenarioKind::Text) =>
            {
                Some(remaining_until(
                    self.next_text_write.min(self.phase_end),
                    now,
                ))
            }
            Phase::Warmup | Phase::Settle | Phase::Measure => {
                Some(remaining_until(self.phase_end, now))
            }
            Phase::Drain => Some(remaining_until(
                self.phase_end.min(now + self.refresh_period),
                now,
            )),
            Phase::IdleStart => Some(remaining_until(now + self.refresh_period, now)),
        }
    }

    fn start(&mut self, app: &mut App, now: Instant) {
        self.start_ticker(app);
        self.startup_started = now;
        if self.options.scenario == ScenarioSelection::Startup {
            self.phase = Phase::Startup;
            self.phase_end = now + STARTUP_TIMEOUT;
            self.startup_next_check = (now + STARTUP_RETRY).min(self.phase_end);
            return;
        }
        self.begin_warmup(app, now);
    }

    fn start_ticker(&mut self, app: &mut App) {
        if self.ticker_started {
            return;
        }
        self.ticker_started = true;
        let measured_hz = app.frame_refresh_hz(self.window);
        self.measured_refresh_hz = measured_hz;
        let period = measured_hz
            .filter(|hz| hz.is_finite() && *hz > 1.0)
            .map_or(self.refresh_period, |hz| {
                Duration::from_secs_f64(1.0 / f64::from(hz))
            });
        let handle = app.handle();
        self.ticker.spawn(&handle, period, self.window);
    }

    fn begin_warmup(&mut self, app: &mut App, now: Instant) {
        self.phase = Phase::Warmup;
        self.phase_end = now + Duration::from_secs_f64(self.options.warmup_s);
        self.next_text_write = now + TEXT_LOAD_INTERVAL;
        self.last_driven_frame = frame_index(app, self.window);
        match self.current_scenario() {
            Some(ScenarioKind::Animation) => {
                self.animation_step = (self.animation_step + 1) % SWATCH_COUNT;
                let _ = app.write(&self.active, self.animation_step);
            }
            Some(ScenarioKind::Scroll) => self.drive_scroll(app),
            _ => {}
        }
    }

    fn begin_settle(&mut self, now: Instant) {
        self.phase = Phase::Settle;
        self.phase_end = now + self.refresh_period * SETTLE_PERIODS;
    }

    fn begin_measure(&mut self, app: &mut App, now: Instant) {
        self.phase = Phase::Measure;
        self.phase_end = now + Duration::from_secs_f64(self.options.duration_s);
        self.measure_start_index = frame_index(app, self.window);
        self.measure_start_hook = app.frame_hook_invocations();
        self.idle_start_pending = self.current_scenario() == Some(ScenarioKind::Idle);
        self.next_text_write = now + TEXT_LOAD_INTERVAL;
    }

    fn begin_drain(&mut self, app: &mut App, now: Instant) {
        self.phase = Phase::Drain;
        self.phase_end = now + DRAIN_LIMIT;
        self.measure_end_index = frame_index(app, self.window);
        self.idle_hook_invocations = app
            .frame_hook_invocations()
            .saturating_sub(self.measure_start_hook);
    }

    fn finish_scenario(&mut self, app: &mut App) {
        if self.options.scenario == ScenarioSelection::Startup {
            self.finish_run(app);
            return;
        }
        let Some(kind) = self.current_scenario() else {
            self.finish_run(app);
            return;
        };
        match kind {
            ScenarioKind::Static => {
                let report = self.load_report();
                self.results.static_scene = Some(report);
            }
            ScenarioKind::Text => {
                let report = self.load_report();
                self.results.text = Some(report);
            }
            ScenarioKind::Animation => {
                let report = self.load_report();
                self.results.animation = Some(report);
            }
            ScenarioKind::Scroll => {
                let report = self.load_report();
                self.results.scroll = Some(report);
            }
            ScenarioKind::Idle => {
                let report = self.idle_report();
                self.results.idle = Some(report);
            }
        }
        if self.scenario_index + 1 < self.scenarios.len() {
            self.scenario_index += 1;
            let now = Instant::now();
            self.begin_warmup(app, now);
        } else {
            self.finish_run(app);
        }
    }

    fn finish_run(&mut self, app: &mut App) {
        self.capture(app);
        if self.options.scenario.measures_startup() {
            let presented_source = if self.startup.presented_frame_ms.is_some() {
                PRESENTED_SOURCE
            } else if self.startup.completed_frame_ms.is_some() {
                COMPLETED_SOURCE
            } else {
                UNAVAILABLE_SOURCE
            };
            self.results.startup = Some(StartupReport {
                first_committed_frame_ms: self.startup.committed_frame_ms,
                first_presented_frame_ms: self
                    .startup
                    .presented_frame_ms
                    .or(self.startup.completed_frame_ms),
                presented_source,
                observed_frames: self.startup.observed_frames,
                timeout: self.startup_timed_out,
                waited_ms: if self.startup_timed_out {
                    self.startup_timed_out_ms
                } else {
                    self.startup_observed_ms
                        .or(self.startup.committed_frame_ms)
                        .unwrap_or_default()
                },
                checks: self.startup_checks,
            });
        }
        self.diagnostics = self.sampler.sample(app, self.window);
        self.phase = Phase::Done;
        self.finished = true;
        self.ticker.stop();
        let _ = app.close_window(self.window);
    }

    fn load_report(&self) -> LoadReport {
        let frames = u64::from(
            self.measure_end_index
                .saturating_sub(self.measure_start_index),
        );
        let drives_frames = self
            .current_scenario()
            .is_some_and(ScenarioKind::drives_frames);
        let expected_frames = drives_frames
            .then(|| (self.options.duration_s * f64::from(self.options.refresh_hz)).round() as u64);
        LoadReport {
            duration_s: self.options.duration_s,
            warmup_s: self.options.warmup_s,
            frames,
            drives_frames,
            ticker_armed: drives_frames,
            expected_frames,
            presented_frames: u64::try_from(
                self.records
                    .iter()
                    .filter(|sample| {
                        sample.index > self.measure_start_index
                            && sample.index <= self.measure_end_index
                    })
                    .count(),
            )
            .unwrap_or(u64::MAX),
            metrics: load_metrics(
                &self.records,
                self.measure_start_index,
                self.measure_end_index,
                self.options.refresh_hz,
                drives_frames,
            ),
        }
    }

    fn idle_report(&self) -> IdleReport {
        let committed = u64::from(
            self.measure_end_index
                .saturating_sub(self.measure_start_index),
        );
        IdleReport {
            duration_s: self.options.duration_s,
            warmup_s: self.options.warmup_s,
            frames: committed,
            frames_committed: committed,
            drives_frames: false,
            ticker_armed: false,
            frame_hook_invocations: self.idle_hook_invocations,
        }
    }

    fn report(&self) -> BaselineReport {
        let size = self.window_size;
        let measured_refresh_hz = self.measured_refresh_hz;
        BaselineReport {
            schema_version: SCHEMA_VERSION,
            generated_at: utc_timestamp(unix_millis()),
            platform: std::env::consts::OS,
            profile: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            features: reported_features(),
            requested_refresh_hz: self.options.refresh_hz,
            measured_refresh_hz: measured_refresh_hz.map(f64::from),
            warnings: refresh_warnings(self.options.refresh_hz, measured_refresh_hz),
            scenario: self.options.scenario.label(),
            text_load: self
                .options
                .scenario
                .includes_text()
                .then_some(self.options.text_load.label()),
            window: WindowJson {
                width: f64::from(size.width.value()),
                height: f64::from(size.height.value()),
            },
            scenarios: self.results.clone(),
            diagnostics: self.diagnostics,
            sources: SourcesJson {
                frame_cpu_ms: SOURCE_FRAME_CPU,
                frame_present_interval_ms: SOURCE_FRAME_PRESENT_INTERVAL,
                frame_gpu_ms: SOURCE_FRAME_GPU,
                draw_calls: SOURCE_DRAW_CALLS,
                batches: SOURCE_BATCHES,
                drawn_runs: SOURCE_DRAWN_RUNS,
                drawn_quads: SOURCE_DRAWN_QUADS,
                clip_limit_hits: SOURCE_CLIP_LIMIT_HITS,
                clip_limit_dropped: SOURCE_CLIP_LIMIT_DROPPED,
                expand_ms: SOURCE_EXPAND_MS,
                upload_bytes: SOURCE_UPLOAD_BYTES,
                text_pass_ms: SOURCE_TEXT_PASS_MS,
                text_fanout_ms: SOURCE_TEXT_FANOUT_MS,
                text_shape_ms: SOURCE_TEXT_SHAPE_MS,
                text_regen_ms: SOURCE_TEXT_REGEN_MS,
                text_upload_ms: SOURCE_TEXT_UPLOAD_MS,
                text_counts: SOURCE_TEXT_COUNTS,
                drives_frames: SOURCE_DRIVES_FRAMES,
                drop_rate: SOURCE_DROP_RATE,
                expected_frames: SOURCE_EXPECTED_FRAMES,
                refresh_hz: SOURCE_REFRESH_HZ,
                startup: SOURCE_STARTUP,
                idle: SOURCE_IDLE,
                runtime_diagnostics: SOURCE_RUNTIME_DIAGNOSTICS,
            },
            schema_notes: SCHEMA_NOTES.to_vec(),
        }
    }

    fn capture(&mut self, app: &App) {
        let Some(window) = app.window(self.window) else {
            return;
        };
        self.diagnostics = self.sampler.sample(app, self.window);
        let process_started = self.process_started;
        if self.startup_observed_ms.is_none() && window.frame_index().get() > 0 {
            let observed_ms = millis_since(process_started, Instant::now());
            self.startup_observed_ms = Some(observed_ms);
            if self.startup.committed_frame_ms.is_none() {
                self.startup.committed_frame_ms = Some(observed_ms);
            }
        }
        for presentation in window.recent_frame_presentations() {
            let index = presentation.index.get();
            self.last_presentation_index = self.last_presentation_index.max(index);
            let published_ms = millis_since(process_started, presentation.published_at);
            let completed_ms = millis_since(process_started, presentation.completed_at);
            self.startup.committed_frame_ms = Some(
                self.startup
                    .committed_frame_ms
                    .map_or(published_ms, |current| current.min(published_ms)),
            );
            self.startup.completed_frame_ms = Some(
                self.startup
                    .completed_frame_ms
                    .map_or(completed_ms, |current| current.min(completed_ms)),
            );
            if let Some(presented_at) = presentation.presented_at {
                let presented_ms = millis_since(process_started, presented_at);
                self.startup.presented_frame_ms = Some(
                    self.startup
                        .presented_frame_ms
                        .map_or(presented_ms, |current| current.min(presented_ms)),
                );
            }
            if let Some(record) = self
                .records
                .iter_mut()
                .rev()
                .take(PRESENTATION_SCAN)
                .find(|record| record.index == index)
            {
                if record.presented_at.is_none() {
                    record.presented_at = presentation.presented_at;
                }
                continue;
            }
            self.startup.observed_frames = self.startup.observed_frames.saturating_add(1);
            let profile = window.frame_profile_at(presentation.index);
            self.records.push(FrameSample {
                index,
                completed_at: presentation.completed_at,
                presented_at: presentation.presented_at,
                cpu_ns: profile.map(|profile| profile.total_ns),
                gpu_ns: profile.and_then(|profile| profile.gpu_ns),
                upload_cpu_ns: profile.and_then(|profile| profile.upload_cpu_ns),
                present_cpu_ns: profile.and_then(|profile| profile.present_cpu_ns),
                draw_calls: profile.and_then(|profile| profile.draw_calls),
                batches: profile.and_then(|profile| profile.batches),
                instances: profile.and_then(|profile| profile.instances),
                drawn_runs: profile.and_then(|profile| profile.drawn_runs),
                drawn_quads: profile.and_then(|profile| profile.drawn_quads),
                clip_limit_hits: profile.and_then(|profile| profile.clip_limit_hits),
                clip_limit_dropped: profile.and_then(|profile| profile.clip_limit_dropped),
                expand_ns: profile.map(|profile| profile.expand_ns),
                instance_bytes_uploaded: profile
                    .and_then(|profile| profile.instance_bytes_uploaded),
                glyph_run_bytes_uploaded: profile
                    .and_then(|profile| profile.glyph_run_bytes_uploaded),
                glyph_quad_bytes_uploaded: profile
                    .and_then(|profile| profile.glyph_quad_bytes_uploaded),
                geometry_uploaded_bytes: profile
                    .and_then(|profile| profile.geometry_uploaded_bytes),
                text_ns: profile.map(|profile| profile.text_ns),
                text_fanout_ns: profile.map(|profile| profile.text_fanout_ns),
                text_shape_ns: profile.map(|profile| profile.text_shape_ns),
                text_regen_ns: profile.map(|profile| profile.text_regen_ns),
                text_upload_ns: profile.map(|profile| profile.text_upload_ns),
                text_shaped: profile.and_then(|profile| profile.text_shaped),
                text_laid: profile.and_then(|profile| profile.text_laid),
                text_reused: profile.and_then(|profile| profile.text_reused),
                text_rasterized: profile.and_then(|profile| profile.text_rasterized),
                text_stale: profile.and_then(|profile| profile.text_stale),
                damage_rects: profile.and_then(|profile| profile.damage_rects),
                full_blit: profile.and_then(|profile| profile.full_blit),
            });
        }
    }

    fn drive_text(&mut self, app: &mut App, now: Instant) {
        if self.current_scenario() != Some(ScenarioKind::Text) || now < self.next_text_write {
            return;
        }
        self.next_text_write = now + TEXT_LOAD_INTERVAL;
        let mut field = (*app.read(&self.ime)).clone();
        match self.text_load {
            TextLoad::Cjk => {
                if field.committed().is_empty() {
                    field.insert(TEXT_LOAD_CHUNK);
                } else {
                    field.set_text("");
                }
            }
            TextLoad::Digits => {
                if field.committed().is_empty() {
                    field.insert(TEXT_DIGITS_CHUNK);
                } else {
                    field.set_text("");
                }
            }
            TextLoad::Edit10k => {
                if self.text_initialized {
                    if self.edit_cursor.is_multiple_of(2) {
                        field.insert("触");
                        self.edit_cursor += 1;
                    } else {
                        field.backspace();
                        self.edit_cursor = self.edit_cursor.saturating_sub(1);
                    }
                } else {
                    field.set_text(&edit10k_base());
                    self.text_initialized = true;
                    self.edit_cursor = 1;
                }
            }
            TextLoad::Scroll => {
                if field.committed().is_empty() {
                    field.insert(TEXT_LOAD_CHUNK);
                } else {
                    field.set_text("");
                }
                self.drive_scroll(app);
            }
        }
        let _ = app.write(&self.ime, field);
    }

    fn drive_scroll(&mut self, app: &mut App) {
        let Some(handle) = self.scroll else {
            return;
        };
        self.scroll_y += SCROLL_STEP;
        if self.scroll_y > SCROLL_WRAP_Y {
            self.scroll_y = 0.0;
        }
        let _ = app.scroll_to(&handle, LogicalPoint::new(px(0.0), px(self.scroll_y)));
    }

    fn current_scenario(&self) -> Option<ScenarioKind> {
        self.scenarios.get(self.scenario_index).copied()
    }
}

fn edit10k_base() -> String {
    let mut text = String::with_capacity(TEXT_EDIT10K_LINES * TEXT_EDIT10K_LINE.len());
    for index in 1..=TEXT_EDIT10K_LINES {
        text.push_str(&TEXT_EDIT10K_LINE.replace("{index}", &index.to_string()));
        text.push('\n');
    }
    text
}

fn frame_index(app: &App, window: WindowId) -> u32 {
    app.window(window)
        .map_or(0, |target| target.frame_index().get())
}

fn schedule_tick(app: &mut App, window: WindowId, state: &Rc<RefCell<RunState>>, delay: Duration) {
    let state = Rc::clone(state);
    let _ = app.after(window, delay, move |app| {
        let mut run = state.borrow_mut();
        run.advance(app);
        let next = run.next_delay();
        drop(run);
        if let Some(delay) = next {
            schedule_tick(app, window, &state, delay);
        }
    });
}

fn write_report(path: &Path, report: &BaselineReport) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut data = serde_json::to_vec_pretty(report)?;
    data.push(b'\n');
    std::fs::write(path, data)?;
    Ok(())
}

pub(crate) fn run(
    mut app: App,
    options: Options,
    process_started: Instant,
) -> Result<(), Box<dyn std::error::Error>> {
    let out = options.out.clone();
    let refresh_period = options.refresh_period();
    let window_size = options.window_size.unwrap_or_else(window_size);
    let scene = Scene::open_sized(&mut app, window_size);
    scene.wire(&mut app);
    let state = Rc::new(RefCell::new(RunState::new(
        options,
        window_size,
        scene.window,
        scene.active,
        scene.ime,
        scene.scroll,
        process_started,
        refresh_period,
    )));
    let hook_state = Rc::clone(&state);
    app.on_frame(move |app| {
        let mut run = hook_state.borrow_mut();
        run.on_frame(app);
    });
    schedule_tick(&mut app, scene.window, &state, refresh_period);
    let run_result = Application::new().run(app);
    state.borrow().ticker.stop();
    run_result?;
    let (finished, report) = {
        let state = state.borrow();
        (state.finished, state.report())
    };
    if !finished {
        return Err(std::io::Error::other("基线窗口在场景完成前关闭").into());
    }
    write_report(&out, &report)?;
    println!(
        "perf-baseline: wrote {} ({} scenarios)",
        out.display(),
        report.scenarios.count()
    );
    Ok(())
}

impl ScenariosReport {
    fn count(&self) -> usize {
        usize::from(self.startup.is_some())
            + usize::from(self.static_scene.is_some())
            + usize::from(self.text.is_some())
            + usize::from(self.animation.is_some())
            + usize::from(self.scroll.is_some())
            + usize::from(self.idle.is_some())
    }
}

#[cfg(test)]
mod tests {
    use ui_core::{test_support::app::TestApp, window::WindowOptions};

    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn sample(index: u32, base: Instant, presented_ms: Option<u64>, cpu_ms: u64) -> FrameSample {
        let completed_at = base + Duration::from_millis(presented_ms.unwrap_or(index.into()));
        FrameSample {
            index,
            completed_at,
            presented_at: presented_ms.map(|offset| base + Duration::from_millis(offset)),
            cpu_ns: Some(cpu_ms * 1_000_000),
            gpu_ns: None,
            upload_cpu_ns: Some(cpu_ms * 100_000),
            present_cpu_ns: Some(cpu_ms * 200_000),
            draw_calls: Some(index),
            batches: Some(index / 2),
            instances: Some(index * 2),
            drawn_runs: Some(index / 3),
            drawn_quads: Some(index / 4),
            clip_limit_hits: Some(0),
            clip_limit_dropped: Some(0),
            expand_ns: Some(cpu_ms * 10_000),
            instance_bytes_uploaded: Some(index as u64 * 100),
            glyph_run_bytes_uploaded: Some(index as u64 * 10),
            glyph_quad_bytes_uploaded: Some(index as u64 * 20),
            geometry_uploaded_bytes: Some(index as u64 * 4),
            text_ns: Some(cpu_ms * 1_000_000),
            text_fanout_ns: Some(cpu_ms * 100_000),
            text_shape_ns: Some(cpu_ms * 200_000),
            text_regen_ns: Some(cpu_ms * 300_000),
            text_upload_ns: Some(cpu_ms * 400_000),
            text_shaped: Some(index),
            text_laid: Some(index * 2),
            text_reused: Some(0),
            text_rasterized: Some(index * 3),
            text_stale: Some(index / 2),
            damage_rects: Some(index * 3),
            full_blit: Some(index.is_multiple_of(2)),
        }
    }

    #[test]
    fn percentile_interpolates_linearly() {
        let sorted = [1.0, 2.0, 3.0, 4.0];

        assert_eq!(percentile(&sorted, 0.50), 2.5);
        assert!((percentile(&sorted, 0.95) - 3.85).abs() < 1e-9);
        assert!((percentile(&sorted, 0.99) - 3.97).abs() < 1e-9);
        assert_eq!(percentile(&sorted, 1.0), 4.0);
        assert_eq!(percentile(&[7.0], 0.5), 7.0);
        assert_eq!(percentile(&[2.0, 4.0], 0.5), 3.0);
    }

    #[test]
    fn stats_max_and_empty_handling() {
        assert!(metric_stats(&[]).is_none());

        let stats = metric_stats(&[4.0, 1.0, 3.0, 2.0]).expect("四个样本");
        assert_eq!(stats.p50, 2.5);
        assert_eq!(stats.max, 4.0);
    }

    #[test]
    fn drop_threshold_is_one_and_a_half_refresh_periods() {
        assert!(!is_dropped(Duration::from_millis(16), 60));
        assert!(!is_dropped(Duration::from_millis(25), 60));
        assert!(is_dropped(Duration::from_millis(26), 60));
        assert!(is_dropped(Duration::from_micros(25_001), 60));
        assert!(!is_dropped(Duration::from_millis(8), 120));
        assert!(is_dropped(Duration::from_millis(13), 120));
    }

    #[test]
    fn parse_args_accepts_the_documented_flags() {
        let parsed = parse_args(&args(&[
            "--perf-baseline",
            "--scenario",
            "scroll",
            "--warmup-s",
            "1.5",
            "--duration-s",
            "2",
            "--refresh-hz",
            "144",
            "--text-load",
            "digits",
            "--out",
            "target/perf.json",
        ]))
        .expect("合法参数")
        .expect("基线模式");

        assert_eq!(parsed.scenario, ScenarioSelection::Scroll);
        assert_eq!(parsed.warmup_s, 1.5);
        assert_eq!(parsed.duration_s, 2.0);
        assert_eq!(parsed.refresh_hz, 144);
        assert_eq!(parsed.text_load, TextLoad::Digits);
        assert_eq!(parsed.out, PathBuf::from("target/perf.json"));
    }

    #[test]
    fn parse_args_applies_defaults_and_requires_an_output() {
        let parsed = parse_args(&args(&["--perf-baseline", "--out", "perf.json"]))
            .expect("合法参数")
            .expect("基线模式");

        assert_eq!(parsed.scenario, ScenarioSelection::All);
        assert_eq!(parsed.warmup_s, DEFAULT_WARMUP_S);
        assert_eq!(parsed.duration_s, DEFAULT_DURATION_S);
        assert_eq!(parsed.refresh_hz, DEFAULT_REFRESH_HZ);
        assert!(parse_args(&args(&["--perf-baseline"])).is_err());
    }

    #[test]
    fn parse_args_ignores_the_demo_without_the_baseline_switch() {
        assert!(
            parse_args(&args(&["--scenario", "static"]))
                .expect("非基线参数不报错")
                .is_none()
        );
    }

    #[test]
    fn parse_args_rejects_invalid_values() {
        for invalid in [
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--scenario",
                "soak",
            ]),
            args(&["--perf-baseline", "--out", "perf.json", "--duration-s", "0"]),
            args(&["--perf-baseline", "--out", "perf.json", "--warmup-s", "-1"]),
            args(&["--perf-baseline", "--out", "perf.json", "--refresh-hz", "0"]),
            args(&["--perf-baseline", "--out"]),
            args(&["--perf-baseline", "--out", "perf.json", "--unknown"]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--warmup-s",
                "1e300",
            ]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--duration-s",
                "1e300",
            ]),
            args(&["--perf-baseline", "--out", "perf.json", "--warmup-s", "inf"]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--duration-s",
                "NaN",
            ]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--duration-s",
                "-0.5",
            ]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--warmup-s",
                "3600.1",
            ]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--duration-s",
                "3600.1",
            ]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--refresh-hz",
                "1001",
            ]),
            args(&[
                "--perf-baseline",
                "--out",
                "perf.json",
                "--text-load",
                "soak",
            ]),
        ] {
            assert!(parse_args(&invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn refresh_warnings_flag_a_measured_mismatch() {
        assert!(refresh_warnings(60, Some(59.999_996)).is_empty());
        assert!(refresh_warnings(60, Some(60.2)).is_empty());

        let mismatched = refresh_warnings(60, Some(75.0));
        assert_eq!(mismatched.len(), 1);
        assert!(mismatched[0].contains("requested_refresh_hz=60"));
        assert!(mismatched[0].contains("measured_refresh_hz=75.000"));

        let missing = refresh_warnings(60, None);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("unavailable"));
    }

    #[test]
    fn reported_features_include_perf_probe() {
        let features = reported_features();
        assert!(features.contains(&"perf-probe"));
        assert!(features.len() <= 3);
    }

    #[test]
    fn load_metrics_reports_percentiles_drops_and_profile_fields() {
        let base = Instant::now();
        let samples = vec![
            sample(1, base, Some(0), 6),
            sample(2, base, Some(20), 1),
            sample(3, base, Some(40), 4),
            sample(4, base, Some(70), 2),
        ];

        let metrics = load_metrics(&samples, 0, 4, 60, true);

        assert_eq!(metrics.presentation_source, PRESENTED_SOURCE);
        let cpu = metrics.frame_cpu_ms.expect("CPU 样本");
        assert!((cpu.p50 - 3.0).abs() < 1e-9);
        assert_eq!(cpu.max, 6.0);
        let interval = metrics.frame_present_interval_ms.expect("间隔样本");
        assert!((interval.p50 - 20.0).abs() < 1e-9);
        assert_eq!(interval.max, 30.0);
        assert_eq!(metrics.dropped_frames, Some(1));
        assert!((metrics.drop_rate.expect("drop_rate") - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(metrics.draw_calls.expect("draw call 样本").p50, 2.5);
        assert_eq!(metrics.batches.expect("batches 样本").p50, 1.0);
        assert_eq!(metrics.instances.expect("实例样本").p50, 5.0);
        assert_eq!(metrics.drawn_runs.expect("drawn_runs 样本").p50, 0.5);
        assert_eq!(metrics.drawn_quads.expect("drawn_quads 样本").p50, 0.0);
        assert_eq!(
            metrics.clip_limit_hits.expect("clip_limit_hits 样本").p50,
            0.0
        );
        assert_eq!(
            metrics
                .clip_limit_dropped
                .expect("clip_limit_dropped 样本")
                .p50,
            0.0
        );
        assert!((metrics.expand_ms.expect("expand_ms 样本").p50 - 0.03).abs() < 1e-12);
        assert_eq!(
            metrics.instance_bytes_uploaded.expect("实例字节样本").p50,
            250.0
        );
        assert_eq!(
            metrics.glyph_run_bytes_uploaded.expect("run 字节样本").p50,
            25.0
        );
        assert_eq!(
            metrics
                .glyph_quad_bytes_uploaded
                .expect("quad 字节样本")
                .p50,
            50.0
        );
        assert_eq!(
            metrics
                .geometry_uploaded_bytes
                .expect("geometry 字节样本")
                .p50,
            10.0
        );
        assert_eq!(metrics.damage_rects_p50, Some(7.5));
        assert!((metrics.text_pass_ms.expect("text_pass 样本").p50 - 3.0).abs() < 1e-12);
        assert!((metrics.text_fanout_ms.expect("text_fanout 样本").p50 - 0.3).abs() < 1e-12);
        assert!((metrics.text_shape_ms.expect("text_shape 样本").p50 - 0.6).abs() < 1e-12);
        assert!((metrics.text_regen_ms.expect("text_regen 样本").p50 - 0.9).abs() < 1e-12);
        assert!((metrics.text_upload_ms.expect("text_upload 样本").p50 - 1.2).abs() < 1e-12);
        assert_eq!(metrics.text_shaped.expect("text_shaped 样本").p50, 2.5);
        assert_eq!(metrics.text_laid.expect("text_laid 样本").p50, 5.0);
        assert_eq!(metrics.text_reused.expect("text_reused 样本").p50, 0.0);
        assert_eq!(
            metrics.text_rasterized.expect("text_rasterized 样本").p50,
            7.5
        );
        assert_eq!(metrics.text_stale.expect("text_stale 样本").p50, 1.0);
        assert_eq!(metrics.full_blit_frames, 2);
        assert!(metrics.frame_gpu_ms.is_none());
        assert_eq!(metrics.frame_upload_cpu_ms.expect("upload 样本").max, 0.6);
    }

    #[test]
    fn sparse_scenarios_keep_per_frame_cost_but_null_cadence_metrics() {
        let base = Instant::now();
        let samples = vec![sample(1, base, Some(0), 2), sample(2, base, Some(100), 3)];

        let metrics = load_metrics(&samples, 0, 2, 60, false);

        assert!(metrics.frame_present_interval_ms.is_none());
        assert!(metrics.dropped_frames.is_none());
        assert!(metrics.drop_rate.is_none());
        assert_eq!(metrics.frame_cpu_ms.expect("CPU 样本").max, 3.0);
        assert_eq!(metrics.draw_calls.expect("draw call 样本").p50, 1.5);
    }

    #[test]
    fn load_metrics_falls_back_to_completed_at_without_presented_evidence() {
        let base = Instant::now();
        let samples = vec![
            sample(1, base, Some(0), 1),
            sample(2, base, None, 1),
            sample(3, base, Some(40), 1),
        ];

        let metrics = load_metrics(&samples, 0, 3, 60, true);

        assert_eq!(metrics.presentation_source, COMPLETED_SOURCE);
        let interval = metrics.frame_present_interval_ms.expect("间隔样本");
        assert_eq!(interval.max, 38.0);
        assert_eq!(metrics.dropped_frames, Some(1));
    }

    #[test]
    fn load_metrics_only_counts_the_measurement_window() {
        let base = Instant::now();
        let samples = vec![
            sample(1, base, Some(0), 1),
            sample(2, base, Some(20), 2),
            sample(3, base, Some(40), 3),
            sample(4, base, Some(60), 4),
        ];

        let metrics = load_metrics(&samples, 1, 3, 60, true);

        assert_eq!(metrics.frame_cpu_ms.expect("CPU 样本").p50, 2.5);
        assert_eq!(metrics.draw_calls.expect("draw call 样本").max, 3.0);
    }

    #[test]
    fn utc_timestamp_matches_known_instants() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc_timestamp(1_704_067_200_000), "2024-01-01T00:00:00.000Z");
        assert_eq!(utc_timestamp(1_709_164_800_123), "2024-02-29T00:00:00.123Z");
        assert_eq!(utc_timestamp(1_722_488_400_000), "2024-08-01T05:00:00.000Z");
    }

    #[test]
    fn scenario_selection_schedules_the_documented_order() {
        assert_eq!(
            ScenarioSelection::All.scenarios(),
            vec![
                ScenarioKind::Static,
                ScenarioKind::Text,
                ScenarioKind::Animation,
                ScenarioKind::Scroll,
                ScenarioKind::Idle,
            ]
        );
        assert_eq!(
            ScenarioSelection::Static.scenarios(),
            vec![ScenarioKind::Static]
        );
        assert_eq!(
            ScenarioSelection::Idle.scenarios(),
            vec![ScenarioKind::Idle]
        );
        assert_eq!(ScenarioSelection::Startup.scenarios(), Vec::new());
        assert!(ScenarioSelection::All.measures_startup());
        assert!(ScenarioSelection::Startup.measures_startup());
        assert!(!ScenarioSelection::Static.measures_startup());
    }

    #[test]
    fn window_size_argument_drives_the_demo_surface_and_report() {
        let options = parse_args(&args(&[
            "--perf-baseline",
            "--scenario",
            "idle",
            "--window-size",
            "3840x2160",
            "--warmup-s",
            "0",
            "--duration-s",
            "0.001",
            "--refresh-hz",
            "60",
            "--out",
            "unused.json",
        ]))
        .expect("parse")
        .expect("baseline");
        let size = options.window_size.expect("window size override");
        assert_eq!((size.width.value(), size.height.value()), (3840.0, 2160.0));
        assert!(
            parse_args(&args(&[
                "--perf-baseline",
                "--window-size",
                "0x100",
                "--out",
                "unused.json",
            ]))
            .is_err()
        );
    }

    fn options_for(scenario: ScenarioSelection) -> Options {
        Options {
            scenario,
            warmup_s: 0.0,
            duration_s: 0.001,
            refresh_hz: 60,
            text_load: TextLoad::Cjk,
            window_size: None,
            out: PathBuf::from("unused.json"),
        }
    }

    fn harness(scenario: ScenarioSelection) -> (tokio::runtime::Runtime, App, WindowId, RunState) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let mut app = App::new(runtime.handle().clone());
        let scene = Scene::open(&mut app);
        let run = RunState::new(
            options_for(scenario),
            window_size(),
            scene.window,
            scene.active,
            scene.ime,
            scene.scroll,
            Instant::now(),
            Duration::from_millis(1),
        );
        (runtime, app, scene.window, run)
    }

    fn scheduler_harness(
        scenario: ScenarioSelection,
    ) -> (TestApp, WindowId, Rc<RefCell<RunState>>) {
        let mut test = TestApp::with_options(WindowOptions {
            size: window_size(),
            ..WindowOptions::default()
        });
        let window = test.window_id();
        let scene = Scene::build_into(test.app_mut(), window);
        scene.wire(test.app_mut());
        let state = Rc::new(RefCell::new(RunState::new(
            options_for(scenario),
            window_size(),
            window,
            scene.active,
            scene.ime,
            scene.scroll,
            Instant::now(),
            Duration::from_millis(1),
        )));
        let hook_state = Rc::clone(&state);
        test.app_mut().on_frame(move |app| {
            let mut run = hook_state.borrow_mut();
            run.on_frame(app);
        });
        schedule_tick(test.app_mut(), window, &state, Duration::from_millis(1));
        (test, window, state)
    }

    fn drive_scheduler(
        test: &mut TestApp,
        window: WindowId,
        state: &Rc<RefCell<RunState>>,
        commit_frames: bool,
        limit: Duration,
    ) -> Duration {
        let started = Instant::now();
        while started.elapsed() < limit {
            if state.borrow().finished {
                break;
            }
            test.advance(Duration::from_millis(2));
            if commit_frames {
                let app = test.app_mut();
                let _ = app.request_frame(window);
                let _ = app.frame(window);
            } else {
                test.app_mut().run_frame_hook_for_probe();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        started.elapsed()
    }

    fn startup_contract_harness() -> (TestApp, WindowId, Rc<RefCell<RunState>>, Instant) {
        let (test, window, state) = scheduler_harness(ScenarioSelection::Startup);
        let base = Instant::now();
        {
            let mut run = state.borrow_mut();
            run.startup_started = base;
            run.startup_next_check = base + Duration::from_millis(1);
            run.phase_end = base + STARTUP_TIMEOUT;
            run.phase = Phase::Startup;
        }
        (test, window, state, base)
    }

    #[test]
    fn startup_scheduler_completes_once_frames_commit() {
        let (mut test, window, state) = scheduler_harness(ScenarioSelection::Startup);
        let _ = drive_scheduler(&mut test, window, &state, true, Duration::from_secs(3));
        let run = state.borrow();
        assert!(run.finished, "startup 场景必须在调度器驱动下自行收尾");
        let startup = run.results.startup.expect("startup 场景");
        assert!(!startup.timeout, "有 committed 帧时不得走超时路径");
        assert!(startup.first_committed_frame_ms.is_some());
        assert!(startup.checks >= 1);
        assert!(test.app().window(window).is_none());
    }

    #[test]
    fn startup_scheduler_times_out_without_committed_frames() {
        let (mut test, window, state) = scheduler_harness(ScenarioSelection::Startup);
        let _ = drive_scheduler(&mut test, window, &state, false, Duration::from_secs(3));
        let run = state.borrow();
        assert!(run.finished, "无 committed 帧时必须按超时收尾");
        let startup = run.results.startup.expect("startup 场景");
        assert!(startup.timeout);
        assert!(startup.first_committed_frame_ms.is_none());
        assert!(startup.checks >= 1, "至少必须 arm 一次启动检查");
        assert!(startup.waited_ms >= 600.0);
        assert!(test.app().window(window).is_none());
    }

    #[test]
    fn startup_retry_and_timeout_follow_the_contract_in_controlled_time() {
        let (mut test, window, state, base) = startup_contract_harness();
        let app = test.app_mut();
        let mut run = state.borrow_mut();
        run.advance_at(app, base + Duration::from_millis(1));
        assert_eq!(run.startup_checks, 1, "首个检查点必须 arm 一次");
        assert_eq!(run.phase, Phase::Startup, "未到超时不得提前收尾");
        assert_eq!(
            run.startup_next_check,
            base + Duration::from_millis(1) + STARTUP_RETRY,
            "重试点必须是 上一次 + STARTUP_RETRY"
        );
        run.advance_at(app, base + Duration::from_millis(1) + STARTUP_RETRY);
        assert_eq!(run.startup_checks, 2, "必须按 STARTUP_RETRY 重新 arm");
        assert_eq!(run.startup_next_check, base + STARTUP_TIMEOUT);
        assert_eq!(run.phase, Phase::Startup);
        run.advance_at(app, base + STARTUP_TIMEOUT);
        assert_eq!(run.startup_checks, 3);
        assert!(run.startup_timed_out, "到达 STARTUP_TIMEOUT 必须判超时");
        assert_eq!(run.phase, Phase::Drain);
        run.advance_at(app, base + STARTUP_TIMEOUT + Duration::from_millis(1));
        assert!(run.finished, "超时收尾后必须完成场景");
        let startup = run.results.startup.expect("startup 场景");
        assert!(startup.timeout);
        assert!(startup.first_committed_frame_ms.is_none());
        assert!(startup.waited_ms >= 600.0);
        assert_eq!(run.startup_checks, 3);
        assert!(test.app().window(window).is_none());
    }

    #[test]
    fn startup_completion_after_commit_follows_the_contract_in_controlled_time() {
        let (mut test, window, state, base) = startup_contract_harness();
        {
            let app = test.app_mut();
            let _ = app.request_frame(window);
            let _ = app.frame(window);
        }
        let app = test.app_mut();
        let mut run = state.borrow_mut();
        run.advance_at(app, base + Duration::from_millis(1));
        assert_eq!(run.startup_checks, 1);
        assert!(
            run.startup.committed_frame_ms.is_some(),
            "已提交帧必须被 startup 观测记录"
        );
        assert!(!run.finished, "present grace 未过时不得提前收尾");
        assert_eq!(run.phase, Phase::Startup);
        run.advance_at(app, base + STARTUP_PRESENT_GRACE + Duration::from_millis(1));
        assert_eq!(run.startup_checks, 2);
        assert!(!run.startup_timed_out);
        assert_eq!(run.phase, Phase::Drain, "present grace 过后必须进入收尾");
        run.advance_at(
            app,
            base + STARTUP_PRESENT_GRACE + DRAIN_LIMIT + Duration::from_millis(1),
        );
        assert!(run.finished, "drain 到期限后必须完成场景");
        let startup = run.results.startup.expect("startup 场景");
        assert!(!startup.timeout);
        assert!(startup.first_committed_frame_ms.is_some());
        assert!(test.app().window(window).is_none());
    }

    #[test]
    fn all_selection_runs_every_scenario_in_order_then_closes_the_window() {
        let (_runtime, mut app, window, mut run) = harness(ScenarioSelection::All);
        run.start(&mut app, Instant::now());
        assert_eq!(run.phase, Phase::Warmup);
        let expected = [
            ScenarioKind::Static,
            ScenarioKind::Text,
            ScenarioKind::Animation,
            ScenarioKind::Scroll,
            ScenarioKind::Idle,
        ];
        for (index, kind) in expected.iter().enumerate() {
            assert_eq!(run.current_scenario(), Some(*kind));
            run.phase_end = Instant::now() - Duration::from_millis(1);
            run.advance(&mut app);
            assert_eq!(run.phase, Phase::Settle, "warmup 后必须先静默收尾");
            run.phase_end = Instant::now() - Duration::from_millis(1);
            run.advance(&mut app);
            assert_eq!(run.phase, Phase::Measure);
            run.phase_end = Instant::now() - Duration::from_millis(1);
            run.advance(&mut app);
            assert_eq!(run.phase, Phase::Drain);
            run.last_presentation_index = run.measure_end_index;
            run.advance(&mut app);
            if index + 1 == expected.len() {
                assert!(run.finished, "最后一个场景结束后必须收尾退出");
                assert_eq!(run.phase, Phase::Done);
                assert!(run.next_delay().is_none());
            } else {
                assert_eq!(run.phase, Phase::Warmup, "场景之间必须重新 warmup");
                assert_eq!(run.scenario_index, index + 1);
            }
        }
        assert!(run.results.static_scene.is_some());
        assert!(run.results.text.is_some());
        assert!(run.results.animation.is_some());
        assert!(run.results.scroll.is_some());
        assert!(run.results.idle.is_some());
        assert!(run.results.startup.is_some(), "all 必须测量启动");
        assert!(
            !run.results
                .static_scene
                .as_ref()
                .is_some_and(|report| report.drives_frames),
            "static 不得声明连续帧驱动"
        );
        assert!(
            run.results
                .animation
                .as_ref()
                .is_some_and(|report| report.drives_frames),
            "animation 必须声明连续帧驱动"
        );
        assert_eq!(run.results.count(), 6);
        assert!(
            app.window(window).is_none(),
            "基线结束必须关闭窗口让 Application::run 返回"
        );
    }

    #[test]
    fn startup_selection_finishes_after_the_first_presentation() {
        let (_runtime, mut app, window, mut run) = harness(ScenarioSelection::Startup);
        run.start(&mut app, Instant::now());
        assert_eq!(run.phase, Phase::Startup);
        let first_wake = run.next_delay().expect("启动测量期间必须有唤醒");
        assert!(
            first_wake <= STARTUP_RETRY,
            "startup 首次唤醒必须 ≤500ms（实际 {first_wake:?}），不得直接排到 10s 超时"
        );
        assert_eq!(run.startup_checks, 0);
        run.startup.committed_frame_ms = Some(10.0);
        run.startup.completed_frame_ms = Some(11.0);
        run.startup.presented_frame_ms = Some(12.5);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Drain);
        run.last_presentation_index = run.measure_end_index;
        run.advance(&mut app);
        assert!(run.finished);
        assert!(run.next_delay().is_none());
        let startup = run.results.startup.expect("startup 场景");
        assert_eq!(startup.first_presented_frame_ms, Some(12.5));
        assert_eq!(startup.presented_source, PRESENTED_SOURCE);
        assert!(!startup.timeout);
        assert!(startup.waited_ms >= 0.0);
        assert_eq!(run.results.count(), 1);
        assert!(app.window(window).is_none());
    }

    #[test]
    fn startup_without_presented_evidence_falls_back_and_flags_a_timeout() {
        let (_runtime, mut app, _window, mut run) = harness(ScenarioSelection::Startup);
        run.start(&mut app, Instant::now());
        run.startup.committed_frame_ms = Some(10.0);
        run.startup.completed_frame_ms = Some(11.0);
        run.startup_started = Instant::now() - STARTUP_PRESENT_GRACE;
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Drain);
        run.last_presentation_index = run.measure_end_index;
        run.advance(&mut app);
        let startup = run.results.startup.expect("startup 场景");
        assert_eq!(startup.first_presented_frame_ms, Some(11.0));
        assert_eq!(startup.presented_source, COMPLETED_SOURCE);
        assert!(!startup.timeout);

        let (_runtime, mut app, _window, mut run) = harness(ScenarioSelection::Startup);
        run.start(&mut app, Instant::now());
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert!(run.startup_timed_out);
        assert_eq!(run.phase, Phase::Drain);
        run.last_presentation_index = run.measure_end_index;
        run.advance(&mut app);
        let startup = run.results.startup.expect("startup 场景");
        assert!(startup.timeout);
        assert_eq!(startup.presented_source, UNAVAILABLE_SOURCE);
        assert!(startup.first_committed_frame_ms.is_none());
        assert!(startup.waited_ms >= 0.0);
    }

    #[test]
    fn idle_measurement_arms_one_long_wake_instead_of_refresh_polls() {
        let (_runtime, mut app, window, mut run) = harness(ScenarioSelection::Idle);
        run.options.duration_s = 3.0;
        run.start(&mut app, Instant::now());
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Settle);
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Measure);
        assert!(!run.drives_frames(), "idle 测量期 ticker 必须 disarm");
        let delay = run.next_delay().expect("空闲测量结束时仍要有一个唤醒");
        assert!(
            delay > Duration::from_secs(2),
            "空闲测量只允许一次临近结束的唤醒，实际 {delay:?}"
        );
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Drain);
        run.last_presentation_index = run.measure_end_index;
        run.advance(&mut app);
        assert!(run.finished);
        let idle = run.results.idle.expect("idle 场景");
        assert!(!idle.drives_frames);
        assert!(!idle.ticker_armed);
        assert!(app.window(window).is_none());
    }

    #[test]
    fn static_measurement_disarms_the_ticker_and_arms_only_the_boundary_wake() {
        let (_runtime, mut app, _window, mut run) = harness(ScenarioSelection::Static);
        run.options.duration_s = 3.0;
        run.start(&mut app, Instant::now());
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Settle);
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Measure);
        assert!(!run.drives_frames(), "static 测量期 ticker 必须 disarm");
        let delay = run.next_delay().expect("测量结束边界唤醒");
        assert!(
            delay > Duration::from_secs(2),
            "static 测量期不得按刷新率轮询，实际 {delay:?}"
        );
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        run.last_presentation_index = run.measure_end_index;
        run.advance(&mut app);
        let report = run.results.static_scene.expect("static 场景");
        assert!(!report.ticker_armed);
        assert!(report.expected_frames.is_none());
        assert!(report.metrics.drop_rate.is_none());
    }

    #[test]
    fn animation_measurement_keeps_the_ticker_armed() {
        let (_runtime, mut app, _window, mut run) = harness(ScenarioSelection::Animation);
        run.start(&mut app, Instant::now());
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Settle);
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Measure);
        assert!(run.drives_frames());
        run.phase_end = Instant::now() - Duration::from_millis(1);
        run.advance(&mut app);
        assert_eq!(run.phase, Phase::Drain);
        run.last_presentation_index = run.measure_end_index;
        run.advance(&mut app);
        let report = run.results.animation.expect("animation 场景");
        assert!(report.drives_frames);
        assert!(report.ticker_armed);
        assert_eq!(report.expected_frames, Some(0));
    }

    #[test]
    fn report_serializes_the_recon_fragment_keys() {
        let report = BaselineReport {
            schema_version: SCHEMA_VERSION,
            generated_at: String::from("1970-01-01T00:00:00.000Z"),
            platform: "windows",
            profile: "debug",
            features: reported_features(),
            requested_refresh_hz: 60,
            measured_refresh_hz: Some(59.94),
            warnings: Vec::new(),
            scenario: "all",
            text_load: Some("digits"),
            window: WindowJson {
                width: 960.0,
                height: 740.0,
            },
            scenarios: ScenariosReport {
                startup: Some(StartupReport {
                    first_committed_frame_ms: Some(12.0),
                    first_presented_frame_ms: Some(20.0),
                    presented_source: PRESENTED_SOURCE,
                    observed_frames: 3,
                    timeout: false,
                    waited_ms: 18.0,
                    checks: 1,
                }),
                static_scene: Some(LoadReport {
                    duration_s: 5.0,
                    warmup_s: 2.0,
                    frames: 0,
                    drives_frames: false,
                    ticker_armed: false,
                    expected_frames: None,
                    presented_frames: 0,
                    metrics: FrameMetrics {
                        presentation_source: PRESENTED_SOURCE,
                        ..FrameMetrics::default()
                    },
                }),
                animation: Some(LoadReport {
                    duration_s: 5.0,
                    warmup_s: 2.0,
                    frames: 300,
                    drives_frames: true,
                    ticker_armed: true,
                    expected_frames: Some(300),
                    presented_frames: 300,
                    metrics: FrameMetrics {
                        presentation_source: PRESENTED_SOURCE,
                        drop_rate: Some(0.0),
                        ..FrameMetrics::default()
                    },
                }),
                idle: Some(IdleReport {
                    duration_s: 5.0,
                    warmup_s: 2.0,
                    frames: 0,
                    frames_committed: 0,
                    drives_frames: false,
                    ticker_armed: false,
                    frame_hook_invocations: 0,
                }),
                ..ScenariosReport::default()
            },
            diagnostics: None,
            sources: SourcesJson {
                frame_cpu_ms: SOURCE_FRAME_CPU,
                frame_present_interval_ms: SOURCE_FRAME_PRESENT_INTERVAL,
                frame_gpu_ms: SOURCE_FRAME_GPU,
                draw_calls: SOURCE_DRAW_CALLS,
                batches: SOURCE_BATCHES,
                drawn_runs: SOURCE_DRAWN_RUNS,
                drawn_quads: SOURCE_DRAWN_QUADS,
                clip_limit_hits: SOURCE_CLIP_LIMIT_HITS,
                clip_limit_dropped: SOURCE_CLIP_LIMIT_DROPPED,
                expand_ms: SOURCE_EXPAND_MS,
                upload_bytes: SOURCE_UPLOAD_BYTES,
                text_pass_ms: SOURCE_TEXT_PASS_MS,
                text_fanout_ms: SOURCE_TEXT_FANOUT_MS,
                text_shape_ms: SOURCE_TEXT_SHAPE_MS,
                text_regen_ms: SOURCE_TEXT_REGEN_MS,
                text_upload_ms: SOURCE_TEXT_UPLOAD_MS,
                text_counts: SOURCE_TEXT_COUNTS,
                drives_frames: SOURCE_DRIVES_FRAMES,
                drop_rate: SOURCE_DROP_RATE,
                expected_frames: SOURCE_EXPECTED_FRAMES,
                refresh_hz: SOURCE_REFRESH_HZ,
                startup: SOURCE_STARTUP,
                idle: SOURCE_IDLE,
                runtime_diagnostics: SOURCE_RUNTIME_DIAGNOSTICS,
            },
            schema_notes: SCHEMA_NOTES.to_vec(),
        };

        let value = serde_json::to_value(&report).expect("序列化");
        for key in [
            "schema_version",
            "generated_at",
            "platform",
            "profile",
            "features",
            "requested_refresh_hz",
            "measured_refresh_hz",
            "warnings",
            "scenario",
            "text_load",
            "window",
            "scenarios",
            "sources",
            "schema_notes",
        ] {
            assert!(value.get(key).is_some(), "缺少顶层字段 {key}");
        }
        assert_eq!(value["text_load"], "digits");
        assert!(
            value["features"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == "perf-probe")),
            "features 必须包含 perf-probe"
        );
        assert!(value["warnings"].as_array().is_some_and(Vec::is_empty));
        assert_eq!(value["window"]["width"], 960.0);
        assert_eq!(value["window"]["height"], 740.0);
        let scenarios = value["scenarios"].as_object().expect("scenarios 对象");
        for key in ["startup", "static", "animation", "idle"] {
            assert!(scenarios.contains_key(key), "缺少场景 {key}");
        }
        assert!(!scenarios.contains_key("text"), "未选中的场景必须省略");
        for key in [
            "first_committed_frame_ms",
            "first_presented_frame_ms",
            "presented_source",
            "observed_frames",
            "timeout",
            "waited_ms",
            "checks",
        ] {
            assert!(
                value["scenarios"]["startup"].get(key).is_some(),
                "startup 缺少 {key}"
            );
        }
        assert!(value["scenarios"]["startup"]["first_committed_frame_ms"].is_number());
        assert_eq!(value["scenarios"]["startup"]["timeout"], false);
        for key in [
            "duration_s",
            "warmup_s",
            "frames",
            "drives_frames",
            "ticker_armed",
            "expected_frames",
            "presented_frames",
        ] {
            assert!(
                value["scenarios"]["static"].get(key).is_some(),
                "static 缺少 {key}"
            );
        }
        assert_eq!(value["scenarios"]["static"]["drives_frames"], false);
        assert_eq!(value["scenarios"]["static"]["ticker_armed"], false);
        assert!(value["scenarios"]["static"]["expected_frames"].is_null());
        assert_eq!(value["scenarios"]["animation"]["drives_frames"], true);
        assert_eq!(value["scenarios"]["animation"]["ticker_armed"], true);
        assert_eq!(value["scenarios"]["animation"]["expected_frames"], 300);
        assert!(value["scenarios"]["animation"]["drop_rate"].is_number());
        for key in [
            "frames_committed",
            "drives_frames",
            "ticker_armed",
            "frame_hook_invocations",
        ] {
            assert!(
                value["scenarios"]["idle"].get(key).is_some(),
                "idle 缺少 {key}"
            );
        }
        assert_eq!(value["scenarios"]["idle"]["drives_frames"], false);
        assert_eq!(value["scenarios"]["idle"]["ticker_armed"], false);
        for key in [
            "frame_cpu_ms",
            "frame_present_interval_ms",
            "frame_gpu_ms",
            "draw_calls",
            "batches",
            "drawn_runs",
            "drawn_quads",
            "clip_limit_hits",
            "clip_limit_dropped",
            "expand_ms",
            "upload_bytes",
            "text_pass_ms",
            "text_fanout_ms",
            "text_shape_ms",
            "text_regen_ms",
            "text_upload_ms",
            "text_counts",
            "drives_frames",
            "drop_rate",
            "expected_frames",
            "refresh_hz",
            "startup",
            "idle",
        ] {
            assert!(value["sources"].get(key).is_some(), "sources 缺少 {key}");
        }
    }

    #[test]
    fn load_report_serializes_the_documented_fields() {
        let report = LoadReport {
            duration_s: 5.0,
            warmup_s: 2.0,
            frames: 3,
            drives_frames: true,
            ticker_armed: true,
            expected_frames: Some(300),
            presented_frames: 3,
            metrics: FrameMetrics {
                presentation_source: PRESENTED_SOURCE,
                ..FrameMetrics::default()
            },
        };

        let value = serde_json::to_value(&report).expect("序列化");
        for key in [
            "duration_s",
            "warmup_s",
            "frames",
            "drives_frames",
            "ticker_armed",
            "expected_frames",
            "presented_frames",
            "frame_cpu_ms",
            "frame_present_interval_ms",
            "presentation_source",
            "frame_gpu_ms",
            "frame_upload_cpu_ms",
            "frame_present_cpu_ms",
            "dropped_frames",
            "drop_rate",
            "draw_calls",
            "batches",
            "instances",
            "drawn_runs",
            "drawn_quads",
            "clip_limit_hits",
            "clip_limit_dropped",
            "expand_ms",
            "instance_bytes_uploaded",
            "glyph_run_bytes_uploaded",
            "glyph_quad_bytes_uploaded",
            "geometry_uploaded_bytes",
            "text_pass_ms",
            "text_fanout_ms",
            "text_shape_ms",
            "text_regen_ms",
            "text_upload_ms",
            "text_shaped",
            "text_laid",
            "text_reused",
            "text_rasterized",
            "text_stale",
            "damage_rects_p50",
            "full_blit_frames",
        ] {
            assert!(value.get(key).is_some(), "缺少字段 {key}");
        }
        assert!(value["frame_gpu_ms"].is_null());
        assert!(value["dropped_frames"].is_null());
        assert!(value["drop_rate"].is_null());
    }
}
