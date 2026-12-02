use std::process::ExitCode;

use serde::Serialize;
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui_core::{
    app::App,
    error::EngineError,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{ClipRect, Quad, QuadPaint},
        style::{Clip, PaintSpec, ShadowSpec, Shadows},
        style_builder::StyleBuilder,
    },
    text::TextStylePatch,
    window::{FrameOutcome, Window, WindowId, WindowOptions},
};

const SCHEMA: &str = "gpu_gate.v1";
const WIDTH: u32 = 3840;
const HEIGHT: u32 = 2160;
const VIEWPORT: LogicalSize = LogicalSize::new(px(3840.0), px(2160.0));
const OVERDRAWS: [u32; 4] = [1, 2, 4, 8];
const WARMUP_FRAMES: u32 = 2;
const DEFAULT_MEASURED_FRAMES: u32 = 30;
const MAX_MEASURED_FRAMES: u32 = 600;
const INSTANCE_BYTES: u32 = 128;
const CLIP_ENTRY_BYTES: u32 = 48;
const MAX_CLIP_ITEMS: u32 = 9;
const CLIP_SINGLE_ITEMS: u32 = 1;
const CLIP_SENTINEL_ENTRIES: u32 = 1;
const SOLID_BYTES_PX: u32 = 8;
const ROUNDED_BYTES_PX: u32 = 8;
const SHADOW_BYTES_PX: u32 = 8;
const CLIP_INTERP_BYTES_PX: u32 = 56;
const TEXT_RUN_BYTES_PX: u32 = 64;
const TEXT_RUN_UBER_BYTES_PX: u32 = 108;
const TEXT_FILL_SIZE: f32 = 160.0;
const TEXT_FILL: &str = "Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; Kytrix text run fill 0123456789 ABC abc ; ";
const CLIP_SINGLE_BYTES_PX: u32 = 176;
const SOLID_REGRESSION_PERMILLE: u64 = 1100;
const ROUND_RADIUS: f32 = 24.0;
const SHADOW_BLUR: f32 = 24.0;

pub(super) fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gpu_gate: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), GateError> {
    let config = parse_args()?;
    match execute(config) {
        Ok(report) => {
            let line = serde_json::to_string(&report).map_err(GateError::Serialize)?;
            println!("{line}");
            Ok(())
        }
        Err(error) => match hardware_skip_message(config.adapter, &error) {
            Some(reason) => {
                println!("SKIP E15-HW {reason}");
                Ok(())
            }
            None => Err(error),
        },
    }
}

fn hardware_skip_message(adapter: Adapter, error: &GateError) -> Option<String> {
    if adapter != Adapter::Hardware {
        return None;
    }
    match error {
        GateError::Engine(EngineError::UnsupportedGpu { actual, .. }) => Some(format!(
            "本机没有可用的非 WARP hardware GPU（{actual}）；E15 hardware GPU 时间门禁跳过，不伪造绝对时间"
        )),
        GateError::MissingGpuTiming { scenario, samples } => Some(format!(
            "hardware GPU 没有可用的 D3D12 timestamp（场景 `{scenario}` 只有 {samples} 个带时间戳样本）；E15 hardware GPU 时间门禁跳过，不伪造"
        )),
        GateError::SampleCountMismatch {
            scenario,
            samples,
            expected,
        } => Some(format!(
            "hardware GPU 的 timestamp 采集不完整（场景 `{scenario}` 样本 {samples}/{expected}）；E15 hardware GPU 时间门禁跳过，不伪造"
        )),
        GateError::AdapterMismatch { .. } => {
            Some(format!("{error}；E15 hardware GPU 时间门禁跳过"))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Adapter {
    Hardware,
    Warp,
}

impl Adapter {
    const fn name(self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::Warp => "warp",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Config {
    adapter: Adapter,
    measured_frames: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateVariant {
    Solid,
    Quad,
    Rounded,
    Shadow,
    RoundedUber,
    ShadowUber,
    Clip,
    ClipSingle,
    ClipInterp,
    TextRun,
    TextRunUber,
}

impl GateVariant {
    const ALL: [Self; 11] = [
        Self::Solid,
        Self::Quad,
        Self::Rounded,
        Self::Shadow,
        Self::RoundedUber,
        Self::ShadowUber,
        Self::Clip,
        Self::ClipSingle,
        Self::ClipInterp,
        Self::TextRun,
        Self::TextRunUber,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Quad => "quad",
            Self::Rounded => "rounded",
            Self::Shadow => "shadow",
            Self::RoundedUber => "rounded_uber",
            Self::ShadowUber => "shadow_uber",
            Self::Clip => "clip",
            Self::ClipSingle => "clip_single",
            Self::ClipInterp => "clip_interp",
            Self::TextRun => "text_run",
            Self::TextRunUber => "text_run_uber",
        }
    }

    const fn is_text_run(self) -> bool {
        matches!(self, Self::TextRun | Self::TextRunUber)
    }

    const fn clip_items(self) -> u32 {
        match self {
            Self::Clip => MAX_CLIP_ITEMS,
            Self::ClipSingle | Self::ClipInterp => CLIP_SINGLE_ITEMS,
            Self::TextRun | Self::TextRunUber => CLIP_SINGLE_ITEMS,
            Self::Solid
            | Self::Quad
            | Self::Rounded
            | Self::Shadow
            | Self::RoundedUber
            | Self::ShadowUber => 0,
        }
    }

    const fn fast_paths(self) -> [bool; 6] {
        match self {
            Self::Solid
            | Self::Rounded
            | Self::Shadow
            | Self::Clip
            | Self::ClipInterp
            | Self::TextRun => [true, true, true, true, true, true],
            Self::Quad | Self::TextRunUber => [false, false, false, false, false, false],
            Self::RoundedUber => [true, false, true, false, true, false],
            Self::ShadowUber => [true, true, false, false, true, false],
            Self::ClipSingle => [true, true, true, true, false, false],
        }
    }

    const fn draws(self) -> [u32; 5] {
        match self {
            Self::Solid => [1, 0, 0, 0, 0],
            Self::Rounded => [0, 1, 0, 0, 0],
            Self::Shadow => [0, 0, 1, 0, 0],
            Self::ClipInterp => [0, 0, 0, 1, 0],
            Self::TextRun => [0, 0, 0, 0, 1],
            Self::Quad
            | Self::RoundedUber
            | Self::ShadowUber
            | Self::Clip
            | Self::ClipSingle
            | Self::TextRunUber => [0, 0, 0, 0, 0],
        }
    }

    const fn bytes_px(self) -> u32 {
        match self {
            Self::Solid => SOLID_BYTES_PX,
            Self::Rounded => ROUNDED_BYTES_PX,
            Self::Shadow => SHADOW_BYTES_PX,
            Self::ClipInterp => CLIP_INTERP_BYTES_PX,
            Self::ClipSingle => CLIP_SINGLE_BYTES_PX,
            Self::TextRun => TEXT_RUN_BYTES_PX,
            Self::TextRunUber => TEXT_RUN_UBER_BYTES_PX,
            Self::Quad | Self::RoundedUber | Self::ShadowUber | Self::Clip => {
                INSTANCE_BYTES + self.clip_items() * CLIP_ENTRY_BYTES
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Observation {
    gpu_ns: Option<u64>,
    draw_calls: Option<u32>,
    instances: Option<u32>,
    solid_draws: Option<u32>,
    rounded_draws: Option<u32>,
    shadow_draws: Option<u32>,
    clip_interp_draws: Option<u32>,
    text_run_draws: Option<u32>,
    glyph_runs: Option<u32>,
    clip_draws: Option<u32>,
    clip_baked_draws: Option<u32>,
    uploaded_bytes: Option<u64>,
    clip_entries: Option<u32>,
}

#[derive(Debug, Serialize)]
struct GateRecord {
    name: String,
    variant: &'static str,
    overdraw: u32,
    clip_items: u32,
    coverage_px: u64,
    fragment_px: u64,
    gpu_ns_p50: u64,
    gpu_ns_p95: u64,
    draw_calls: Option<u32>,
    instances: Option<u32>,
    solid_draws: Option<u32>,
    rounded_draws: Option<u32>,
    shadow_draws: Option<u32>,
    clip_interp_draws: Option<u32>,
    text_run_draws: Option<u32>,
    glyph_runs: Option<u32>,
    uploaded_bytes: Option<u64>,
    bytes_px: u32,
    samples: u32,
}

#[derive(Debug, Serialize)]
struct GateReport {
    schema: &'static str,
    adapter: &'static str,
    adapter_name: Option<String>,
    adapter_warp: Option<bool>,
    width: u32,
    height: u32,
    coverage_px: u64,
    warmup_frames: u32,
    measured_frames: u32,
    records: Vec<GateRecord>,
    notes: Vec<String>,
}

#[derive(Debug, Error)]
enum GateError {
    #[error("窗口在测量过程中消失")]
    WindowMissing,
    #[error("帧失败：{0}")]
    Engine(#[from] EngineError),
    #[error("tokio 运行时初始化失败：{0}")]
    Runtime(#[from] std::io::Error),
    #[error("JSON 序列化失败：{0}")]
    Serialize(serde_json::Error),
    #[error("离屏窗口的 DPR 必须是 1.0（当前 {factor}）：4K sweep 不接受缩放")]
    UnexpectedScale { factor: f32 },
    #[error(
        "离屏 surface 必须是 {WIDTH}x{HEIGHT}（实际 {width}x{height}）：coverage_px 不得来自常量"
    )]
    UnexpectedSurface { width: u32, height: u32 },
    #[error("请求重绘后帧仍返回 Idle，无法测量")]
    IdleFrame,
    #[error(
        "场景 `{scenario}` 没有 GPU timestamp（{samples} 个测量帧）：perf-probe 必须拿到 GPU 时间才叫门禁"
    )]
    MissingGpuTiming { scenario: SmolStr, samples: usize },
    #[error(
        "场景 `{scenario}` 的 samples={samples} 必须等于 measured_frames={expected}（缺 GPU timestamp 的帧不许算样本）"
    )]
    SampleCountMismatch {
        scenario: SmolStr,
        samples: usize,
        expected: u32,
    },
    #[error(
        "场景 `{scenario}` 的 instances={observed:?} 必须等于 overdraw={expected}（instances 是真实实例数）"
    )]
    InstancesMismatch {
        scenario: SmolStr,
        observed: Option<u32>,
        expected: u32,
    },
    #[error("场景 `{scenario}` 的 draw_calls={observed:?} 必须 >= 1（render 统计未回填不算门禁）")]
    MissingDrawCalls {
        scenario: SmolStr,
        observed: Option<u32>,
    },
    #[error(
        "clip 变体的上传 clip 条目是 {observed}，真实链需要 {expected} 项 + sentinel {sentinel} = {total} 项"
    )]
    ClipChainMismatch {
        observed: u32,
        expected: u32,
        sentinel: u32,
        total: u32,
    },
    #[error("clip 变体拿不到 clip 条目观测（render 统计为 null）：无法断言真实链 {expected} 项")]
    ClipObservationUnavailable { expected: u32 },
    #[error(
        "场景 `{scenario}` 的 clip 路径统计不符：期望 {expected}，实测 clip_draws={clip_draws:?} clip_baked_draws={clip_baked_draws:?}"
    )]
    ClipPathMismatch {
        scenario: SmolStr,
        expected: &'static str,
        clip_draws: Option<u32>,
        clip_baked_draws: Option<u32>,
    },
    #[error(
        "场景 `{scenario}` 的 text_run_draws={observed:?} 必须是 {expected}（run 插值器 PSO 命中证据）"
    )]
    TextRunDrawsMismatch {
        scenario: SmolStr,
        observed: Option<u32>,
        expected: u32,
    },
    #[error("场景 `{scenario}` 的 glyph_runs 观测为 null，无法断言 text run 的 run 数")]
    MissingGlyphRuns { scenario: SmolStr },
    #[error(
        "场景 `{scenario}` 的 text run 观测不符：instances={instances:?} glyph_runs={glyph_runs}，每层至少 {expected} 条 run 且 instances 必须等于 run 数"
    )]
    TextRunInstancesMismatch {
        scenario: SmolStr,
        instances: Option<u32>,
        glyph_runs: u32,
        expected: u32,
    },
    #[error("Canvas 拒绝了第 {depth} 层圆角 clip")]
    ClipPushRejected { depth: u32 },
    #[error(
        "场景 `{scenario}` 的 solid_draws={observed:?} 必须是 {expected}（solid 快路径命中证据）"
    )]
    SolidDrawsMismatch {
        scenario: SmolStr,
        observed: Option<u32>,
        expected: u32,
    },
    #[error(
        "场景 `{scenario}` 的 rounded_draws={observed:?} 必须是 {expected}（rounded 插值器 PSO 命中证据）"
    )]
    RoundedDrawsMismatch {
        scenario: SmolStr,
        observed: Option<u32>,
        expected: u32,
    },
    #[error(
        "场景 `{scenario}` 的 clip_interp_draws={observed:?} 必须是 {expected}（clip 插值器 PSO 命中证据）"
    )]
    ClipInterpDrawsMismatch {
        scenario: SmolStr,
        observed: Option<u32>,
        expected: u32,
    },
    #[error(
        "场景 `{scenario}` 的 shadow_draws={observed:?} 必须是 {expected}（shadow 插值器 PSO 命中证据）"
    )]
    ShadowDrawsMismatch {
        scenario: SmolStr,
        observed: Option<u32>,
        expected: u32,
    },
    #[error(
        "WARP 相对回归：{variant} overdraw={overdraw} 的 p50={fast_ns}ns 超过 {reference}（同场景 uber 路径）p50={reference_ns}ns 的 1.1×"
    )]
    FastPathRegression {
        variant: &'static str,
        reference: &'static str,
        overdraw: u32,
        fast_ns: u64,
        reference_ns: u64,
    },
    #[error("gpu_gate 记录里缺少 `{name}`：solid 变体的 WARP 相对回归无法判定")]
    MissingRecord { name: SmolStr },
    #[error(
        "请求的 adapter 模式是 `{requested}`，但实际设备是 WARP={actual:?}（`{adapter_name}`）：不得把 WARP 当 hardware"
    )]
    AdapterMismatch {
        requested: &'static str,
        actual: Option<bool>,
        adapter_name: String,
    },
    #[error("未知参数 `{argument}`（只支持 --warp 与 --frames <n>）")]
    UnknownArgument { argument: String },
    #[error("--frames 需要 1..={MAX_MEASURED_FRAMES} 的整数，收到 `{value}`")]
    InvalidFrames { value: String },
}

fn parse_args() -> Result<Config, GateError> {
    let mut adapter = Adapter::Hardware;
    let mut measured_frames = DEFAULT_MEASURED_FRAMES;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--warp" => adapter = Adapter::Warp,
            "--frames" => {
                let value = arguments.next().ok_or_else(|| GateError::InvalidFrames {
                    value: "<缺失>".to_owned(),
                })?;
                measured_frames = value
                    .parse::<u32>()
                    .ok()
                    .filter(|frames| (1..=MAX_MEASURED_FRAMES).contains(frames))
                    .ok_or(GateError::InvalidFrames { value })?;
            }
            other => {
                return Err(GateError::UnknownArgument {
                    argument: other.to_owned(),
                });
            }
        }
    }
    Ok(Config {
        adapter,
        measured_frames,
    })
}

fn execute(config: Config) -> Result<GateReport, GateError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(GateError::Runtime)?;
    let mut app = App::new(runtime.handle().clone());
    let window = app.create_window(WindowOptions {
        title: SmolStr::new_static("kytrix gpu gate"),
        size: VIEWPORT,
        ..WindowOptions::default()
    });
    let (width, height, adapter_name, adapter_warp) = {
        let view = app.window_mut(window).ok_or(GateError::WindowMissing)?;
        check_scale(view)?;
        attach_renderer(view, config.adapter)?;
        let (width, height) = surface_extent(view);
        if (width, height) != (WIDTH, HEIGHT) {
            return Err(GateError::UnexpectedSurface { width, height });
        }
        let adapter_name = view
            .offscreen_gpu_adapter_name()
            .map(|name| name.to_string());
        let adapter_warp = view.offscreen_gpu_adapter_warp();
        let matches = match config.adapter {
            Adapter::Hardware => adapter_warp == Some(false),
            Adapter::Warp => adapter_warp == Some(true),
        };
        if !matches {
            return Err(GateError::AdapterMismatch {
                requested: config.adapter.name(),
                actual: adapter_warp,
                adapter_name: adapter_name.as_deref().unwrap_or_default().to_owned(),
            });
        }
        (width, height, adapter_name, adapter_warp)
    };
    let coverage_px = u64::from(width) * u64::from(height);
    let mut records = Vec::with_capacity(GateVariant::ALL.len() * OVERDRAWS.len());
    for variant in GateVariant::ALL {
        for overdraw in OVERDRAWS {
            records.push(measure(
                &mut app,
                window,
                variant,
                overdraw,
                coverage_px,
                config.measured_frames,
            )?);
        }
    }
    check_solid_regression(&config, &records)?;
    Ok(GateReport {
        schema: SCHEMA,
        adapter: config.adapter.name(),
        adapter_name,
        adapter_warp,
        width,
        height,
        coverage_px,
        warmup_frames: WARMUP_FRAMES,
        measured_frames: config.measured_frames,
        records,
        notes: notes(),
    })
}

fn check_solid_regression(config: &Config, records: &[GateRecord]) -> Result<(), GateError> {
    if config.adapter != Adapter::Warp {
        return Ok(());
    }
    for overdraw in OVERDRAWS {
        let find = |variant: &str| {
            records
                .iter()
                .find(|record| record.variant == variant && record.overdraw == overdraw)
                .map(|record| record.gpu_ns_p50)
                .ok_or_else(|| GateError::MissingRecord {
                    name: format_smolstr!("{variant}_overdraw_{overdraw}"),
                })
        };
        for (variant, reference) in [
            ("solid", "quad"),
            ("rounded", "rounded_uber"),
            ("shadow", "shadow_uber"),
            ("clip_interp", "clip_single"),
            ("text_run", "text_run_uber"),
        ] {
            let fast_ns = find(variant)?;
            let reference_ns = find(reference)?;
            if u128::from(fast_ns) * 1000
                > u128::from(reference_ns) * u128::from(SOLID_REGRESSION_PERMILLE)
            {
                return Err(GateError::FastPathRegression {
                    variant,
                    reference,
                    overdraw,
                    fast_ns,
                    reference_ns,
                });
            }
        }
    }
    Ok(())
}

fn notes() -> Vec<String> {
    vec![
        "uploaded_bytes 是稳态帧的增量上传：warmup 之后通常为 0；0 只表示稳态没有新上传，不冒充上传门禁（P0 未建持久实例镜像口径）"
            .to_owned(),
        "bytes_px 由本 example 的 INSTANCE_BYTES / CLIP_ENTRY_BYTES / MAX_CLIP_ITEMS / SOLID_BYTES_PX / ROUNDED_BYTES_PX / SHADOW_BYTES_PX / CLIP_INTERP_BYTES_PX / CLIP_SINGLE_BYTES_PX / TEXT_RUN_BYTES_PX / TEXT_RUN_UBER_BYTES_PX 计算（render 模块私有，example 无法运行时读 shader_contract）；shader_contract 的单测 the_gpu_gate_constants_match_the_shader_model 用 include_str! 解析本文件常量，并与 P3c 账本当前值 / P0 取数基线逐变体比对，两处漂移会红"
            .to_owned(),
        "solid 变体启用 P3c solid 快路径 PSO（片元 0 次实例 SRV 读、0 次 clip 读，bytes_px=8）；quad 变体用 perf-probe 的 set_solid_fast_path/set_rounded_fast_path/set_shadow_fast_path/set_clip_single_item(false) 强制回退 uber-quad（bytes_px=128）。两者是同一场景、同一覆盖面积下的「新 PSO vs 现有 PSO」对照"
            .to_owned(),
        "rounded / shadow 档走 P5 的插值器 PSO（ps_quad_rounded / ps_quad_shadow，片元 0 次实例 SRV 读、0 次 clip 读，bytes_px=8）；rounded_uber / shadow_uber 是同场景的 uber-quad 对照（只关掉对应插值器变体与单条 clip 通道，bytes_px=128）"
            .to_owned(),
        "solid_draws / rounded_draws / shadow_draws 断言：solid 档每格恰好 1 条 solid draw、rounded 档恰好 1 条 rounded draw、shadow 档恰好 1 条 shadow draw，其余档全 0——这是快路径真的命中/未命中的实测证据，不只看时间"
            .to_owned(),
        "E15 WARP 相对门禁：每个 overdraw 档 solid ≤1.1× quad、rounded ≤1.1× rounded_uber、shadow ≤1.1× shadow_uber、clip_interp ≤1.1× clip_single、text_run ≤1.1× text_run_uber（SOLID_REGRESSION_PERMILLE=1100）；hardware 不做相对门禁，hardware 绝对 GPU 时间由 xtask 按同一份记录判定（无非 WARP 设备或无 timestamp 时打印 `SKIP E15-HW`，绝不把 WARP 当 hardware）"
            .to_owned(),
        "fill sweep 变体集为 11 个有限变体（solid / quad / rounded / shadow / rounded_uber / shadow_uber / clip / clip_single / clip_interp / text_run / text_run_uber）× 4 overdraw = 44 组；P5 把 rounded/shadow/clip 的计时档补上对照，P0 基线 JSON 的 gpu 段需要整体重录后才能由 --step bench 逐记录比较"
            .to_owned(),
        "coverage_px 由 window.size() 经 DPR(断言 1.0) 的 covering surface 推出，等于离屏 renderer 的 surface extent（physical_surface 只在 test-support 暴露）"
            .to_owned(),
        "clip 变体断言上传 clip 条目 == sentinel 1 + 真实链 9（container clip 1 + canvas clip 8）= 10；clip_single 变体断言 == sentinel 1 + 单条预合成 1 = 2。两者都是精确相等（!= 即红），不再接受额外驻留条目（P1-2 删除了 push_clip 的 eager 孤儿条目）"
            .to_owned(),
        "clip 路径统计与条目数联合断言：clip 变体必须 clip_draws=0 且 clip_baked_draws>=1（多圆角嵌套走 ClipBaked 逐条链），clip_single 必须 clip_draws>=1 且 clip_baked_draws=0（单条预合成走 quad_clip PSO）"
            .to_owned(),
        "clip_single 是单条预合成 clip 的旧 PSO 计时档（插值器关闭，走 quad_clip：128 实例 + 48）；clip_interp 是同一场景、同一覆盖面积的 clip 插值器档（quad_clip_interp：0 实例 + 48 + 8 = 56 B/px）；clip 档是 9 链 ClipBaked（最坏 560 B/px）".to_owned(),
        "text_run / text_run_uber 是同一份 4K 全屏文本场景（container Bounds clip + 每层一条 160px 段落，run 数按行数出现）：text_run 开 run 插值器（quad_run_interp：0 run 头 + 0 quad + 48 单条 ClipEntry + 16 = 64 B/px），text_run_uber 关插值器（quad_run：40 run 头 + 20 quad + 48 单条 = 108 B/px）；instances 在文本场景里 = glyph run 数（每层至少 1 条），text_run_draws 必须等于 glyph_runs"
            .to_owned(),
        "平台轴：P3c-1/P5 的 solid、quad_clip、quad_clip_interp、quad_rounded、quad_shadow、quad_run_interp PSO 自 P6a 起三端同批（Windows/D3D12、macOS/Metal、Linux/Vulkan 共用 render/batch.rs 的批次分类）。本 example 在 Windows/D3D12 上对 WARP 做相对回归、对非 WARP hardware 采集 GPU timestamp 供 xtask 做绝对门禁"
            .to_owned(),
        "adapter_name 取自 ui_core 离屏 renderer 的 GpuCaps.adapter（DXGI_ADAPTER_DESC1 字符串，与 ui_core 设备选择同规则）；adapter_warp 取自同一 GpuCaps.warp（枚举 WARP 适配器时为 true），拿不到时为 null；两者一起证明 hardware/warp 模式与实际设备一致（WARP 不得冒充 hardware）"
            .to_owned(),
        "实例档 instances 断言 == overdraw、文本档 instances 断言 == glyph_runs 且 >= overdraw、draw_calls 断言 >= 1、samples 断言 == measured_frames：都来自同一被计时帧的 render 反馈，缺一个就不是门禁"
            .to_owned(),
        "--frames 默认 30；WARP 上 44 组 4K sweep 会比硬件慢一个量级，录制基线与正式门禁时才跑满 30 帧"
            .to_owned(),
        "adapter=warp 的 gpu_ns 只作同一 WARP 适配器/同一机器上的相对自比：跨机器、跨驱动不可比，P0 不对 WARP 绝对值设 ±10% 门禁（绝对值只对 hardware 适配器有意义）"
            .to_owned(),
    ]
}

fn surface_extent(window: &Window) -> (u32, u32) {
    let size = window.size();
    let rect = window
        .device_pixel_ratio()
        .to_covering_device_rect(LogicalRect::new(px(0.0), px(0.0), size.width, size.height));
    (
        rect.width().value().max(1) as u32,
        rect.height().value().max(1) as u32,
    )
}

fn attach_renderer(view: &mut Window, adapter: Adapter) -> Result<(), GateError> {
    match adapter {
        Adapter::Hardware => view.enable_offscreen_renderer().map_err(GateError::Engine),
        Adapter::Warp => view
            .enable_warp_offscreen_renderer()
            .map_err(GateError::Engine),
    }
}

fn check_scale(view: &Window) -> Result<(), GateError> {
    let factor = view.device_pixel_ratio().factor();
    if (factor - 1.0).abs() > f32::EPSILON {
        return Err(GateError::UnexpectedScale { factor });
    }
    Ok(())
}

fn measure(
    app: &mut App,
    window: WindowId,
    variant: GateVariant,
    overdraw: u32,
    coverage_px: u64,
    measured_frames: u32,
) -> Result<GateRecord, GateError> {
    let [
        solid_path,
        rounded_path,
        shadow_path,
        single_clip_path,
        clip_interp_path,
        text_run_path,
    ] = variant.fast_paths();
    ui_core::perf::gate::set_solid_fast_path(solid_path);
    ui_core::perf::gate::set_rounded_fast_path(rounded_path);
    ui_core::perf::gate::set_shadow_fast_path(shadow_path);
    ui_core::perf::gate::set_clip_single_item(single_clip_path);
    ui_core::perf::gate::set_clip_interp(clip_interp_path);
    ui_core::perf::gate::set_text_run_interp(text_run_path);
    ui_core::perf::gate::request_clip_table_reset();
    build_scene(app, window, variant, overdraw)?;
    for _ in 0..WARMUP_FRAMES {
        commit_frame(app, window)?;
    }
    let name = format_smolstr!("{}_overdraw_{}", variant.name(), overdraw);
    let mut timings = Vec::with_capacity(measured_frames as usize);
    let mut last = Observation::default();
    for _ in 0..measured_frames {
        commit_frame(app, window)?;
        last = observe(app, window);
        if let Some(ns) = last.gpu_ns {
            timings.push(ns);
        }
    }
    if timings.is_empty() {
        return Err(GateError::MissingGpuTiming {
            scenario: name,
            samples: 0,
        });
    }
    if timings.len() != measured_frames as usize {
        return Err(GateError::SampleCountMismatch {
            scenario: name,
            samples: timings.len(),
            expected: measured_frames,
        });
    }
    let samples = u32::try_from(timings.len()).unwrap_or(u32::MAX);
    let gpu_ns_p50 = percentile(&timings, 0.50).ok_or_else(|| GateError::MissingGpuTiming {
        scenario: name.clone(),
        samples: timings.len(),
    })?;
    let gpu_ns_p95 = percentile(&timings, 0.95).ok_or_else(|| GateError::MissingGpuTiming {
        scenario: name.clone(),
        samples: timings.len(),
    })?;
    if variant.is_text_run() {
        let glyph_runs = last.glyph_runs.ok_or(GateError::MissingGlyphRuns {
            scenario: name.clone(),
        })?;
        if last.instances != Some(glyph_runs) || glyph_runs < overdraw {
            return Err(GateError::TextRunInstancesMismatch {
                scenario: name,
                instances: last.instances,
                glyph_runs,
                expected: overdraw,
            });
        }
    } else if last.instances != Some(overdraw) {
        return Err(GateError::InstancesMismatch {
            scenario: name,
            observed: last.instances,
            expected: overdraw,
        });
    }
    let [
        expected_solid_draws,
        expected_rounded_draws,
        expected_shadow_draws,
        expected_clip_interp_draws,
        expected_text_run_draws,
    ] = variant.draws();
    if last.solid_draws != Some(expected_solid_draws) {
        return Err(GateError::SolidDrawsMismatch {
            scenario: name,
            observed: last.solid_draws,
            expected: expected_solid_draws,
        });
    }
    if last.rounded_draws != Some(expected_rounded_draws) {
        return Err(GateError::RoundedDrawsMismatch {
            scenario: name,
            observed: last.rounded_draws,
            expected: expected_rounded_draws,
        });
    }
    if last.shadow_draws != Some(expected_shadow_draws) {
        return Err(GateError::ShadowDrawsMismatch {
            scenario: name,
            observed: last.shadow_draws,
            expected: expected_shadow_draws,
        });
    }
    if last.clip_interp_draws != Some(expected_clip_interp_draws) {
        return Err(GateError::ClipInterpDrawsMismatch {
            scenario: name,
            observed: last.clip_interp_draws,
            expected: expected_clip_interp_draws,
        });
    }
    if expected_text_run_draws != 0 {
        let glyph_runs = last.glyph_runs.unwrap_or(0);
        if last.text_run_draws != Some(glyph_runs) {
            return Err(GateError::TextRunDrawsMismatch {
                scenario: name,
                observed: last.text_run_draws,
                expected: glyph_runs,
            });
        }
    } else if last.text_run_draws != Some(0) {
        return Err(GateError::TextRunDrawsMismatch {
            scenario: name,
            observed: last.text_run_draws,
            expected: 0,
        });
    }
    if last.draw_calls.is_none_or(|calls| calls == 0) {
        return Err(GateError::MissingDrawCalls {
            scenario: name,
            observed: last.draw_calls,
        });
    }
    if matches!(
        variant,
        GateVariant::Clip
            | GateVariant::ClipSingle
            | GateVariant::ClipInterp
            | GateVariant::TextRun
            | GateVariant::TextRunUber
    ) {
        let expected = variant.clip_items();
        let total = expected + CLIP_SENTINEL_ENTRIES;
        let observed = last
            .clip_entries
            .ok_or(GateError::ClipObservationUnavailable { expected })?;
        if observed != total {
            return Err(GateError::ClipChainMismatch {
                observed,
                expected,
                sentinel: CLIP_SENTINEL_ENTRIES,
                total,
            });
        }
        let (expected_path, path_ok) = match variant {
            GateVariant::ClipInterp => (
                "单条预合成 + 插值器（clip_interp_draws=1、clip_baked_draws=0）",
                last.clip_interp_draws.is_some_and(|draws| draws >= 1)
                    && last.clip_baked_draws == Some(0),
            ),
            GateVariant::Clip => (
                "ClipBaked 逐条链（clip_draws=0、clip_baked_draws>=1）",
                last.clip_draws == Some(0) && last.clip_baked_draws.is_some_and(|baked| baked >= 1),
            ),
            GateVariant::ClipSingle => (
                "单条预合成（clip_draws>=1、clip_baked_draws=0）",
                last.clip_draws.is_some_and(|draws| draws >= 1) && last.clip_baked_draws == Some(0),
            ),
            GateVariant::TextRun | GateVariant::TextRunUber => (
                "文本 run + 单条 clip（quad 侧 clip_draws=0、clip_baked_draws=0、text_run_draws 已单独断言）",
                last.clip_draws == Some(0) && last.clip_baked_draws == Some(0),
            ),
            _ => unreachable!("非 clip 变体不进入路径断言"),
        };
        if !path_ok {
            return Err(GateError::ClipPathMismatch {
                scenario: name,
                expected: expected_path,
                clip_draws: last.clip_draws,
                clip_baked_draws: last.clip_baked_draws,
            });
        }
    }
    Ok(GateRecord {
        name: name.to_string(),
        variant: variant.name(),
        overdraw,
        clip_items: variant.clip_items(),
        coverage_px,
        fragment_px: coverage_px.saturating_mul(u64::from(overdraw)),
        gpu_ns_p50,
        gpu_ns_p95,
        draw_calls: last.draw_calls,
        instances: last.instances,
        solid_draws: last.solid_draws,
        rounded_draws: last.rounded_draws,
        shadow_draws: last.shadow_draws,
        clip_interp_draws: last.clip_interp_draws,
        text_run_draws: last.text_run_draws,
        glyph_runs: last.glyph_runs,
        uploaded_bytes: last.uploaded_bytes,
        bytes_px: variant.bytes_px(),
        samples,
    })
}

fn percentile(values: &[u64], fraction: f64) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let last = sorted.len() - 1;
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, last + 1) - 1])
}

fn commit_frame(app: &mut App, window: WindowId) -> Result<(), GateError> {
    app.request_repaint(window).map_err(GateError::Engine)?;
    let outcome = app
        .frame(window)
        .ok_or(GateError::WindowMissing)?
        .map_err(GateError::Engine)?;
    match outcome {
        FrameOutcome::Committed(_) => Ok(()),
        FrameOutcome::Idle => Err(GateError::IdleFrame),
    }
}

fn observe(app: &App, window: WindowId) -> Observation {
    let Some(profile) = app.window(window).and_then(Window::frame_profile) else {
        return Observation::default();
    };
    Observation {
        gpu_ns: profile.gpu_ns,
        draw_calls: profile.draw_calls,
        instances: profile.instances,
        solid_draws: profile.solid_draws,
        rounded_draws: profile.rounded_draws,
        shadow_draws: profile.shadow_draws,
        clip_interp_draws: profile.clip_interp_draws,
        text_run_draws: profile.text_run_draws,
        glyph_runs: profile.glyph_runs,
        clip_draws: profile.clip_draws,
        clip_baked_draws: profile.clip_baked_draws,
        uploaded_bytes: profile
            .instance_bytes_uploaded
            .zip(profile.geometry_uploaded_bytes)
            .map(|(instances, geometry)| instances.saturating_add(geometry)),
        clip_entries: profile.clip_ops,
    }
}

fn build_scene(
    app: &mut App,
    window: WindowId,
    variant: GateVariant,
    overdraw: u32,
) -> Result<(), GateError> {
    let root = app
        .window(window)
        .ok_or(GateError::WindowMissing)?
        .tree()
        .root();
    clear_children(app, window, root)?;
    let full = LogicalRect::new(px(0.0), px(0.0), VIEWPORT.width, VIEWPORT.height);
    let tree = app
        .window_mut(window)
        .ok_or(GateError::WindowMissing)?
        .tree_mut();
    match variant {
        GateVariant::Solid | GateVariant::Quad => {
            for _ in 0..overdraw {
                NodeBuilder::boxed()
                    .layout_override(full)
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .map_err(GateError::Engine)?;
            }
        }
        GateVariant::Rounded | GateVariant::RoundedUber => {
            for _ in 0..overdraw {
                NodeBuilder::boxed()
                    .layout_override(full)
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        corner_radius: [px(ROUND_RADIUS); 4],
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .map_err(GateError::Engine)?;
            }
        }
        GateVariant::Shadow | GateVariant::ShadowUber => {
            for _ in 0..overdraw {
                NodeBuilder::boxed()
                    .layout_override(full)
                    .paint(PaintSpec {
                        shadows: Shadows::from(ShadowSpec {
                            offset: LogicalPoint::ZERO,
                            blur: px(SHADOW_BLUR),
                            spread: px(0.0),
                            color: Color::BLACK,
                        }),
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .map_err(GateError::Engine)?;
            }
        }
        GateVariant::Clip => {
            let mut style = StyleBuilder::new()
                .size(VIEWPORT.width, VIEWPORT.height)
                .build();
            style.clip = Clip::Bounds;
            let container = NodeBuilder::boxed()
                .style(style)
                .build(tree, root)
                .map_err(GateError::Engine)?;
            let inner = MAX_CLIP_ITEMS - 1;
            for _ in 0..overdraw {
                let mut canvas = Canvas::new(full);
                for depth in 0..inner {
                    let pushed = canvas.push_clip(ClipRect {
                        rect: full,
                        corner_radius: [px(ROUND_RADIUS + depth as f32); 4],
                    });
                    if !pushed {
                        return Err(GateError::ClipPushRejected { depth });
                    }
                }
                canvas.push_quad(Quad {
                    bounds: full,
                    corner_radius: [px(ROUND_RADIUS); 4],
                    paint: QuadPaint::Solid {
                        fill: Color::WHITE,
                        border: None,
                    },
                });
                for _ in 0..inner {
                    let _ = canvas.pop_clip();
                }
                NodeBuilder::canvas(canvas)
                    .layout_override(full)
                    .build(tree, container)
                    .map_err(GateError::Engine)?;
            }
        }

        GateVariant::ClipSingle | GateVariant::ClipInterp => {
            let mut style = StyleBuilder::new()
                .size(VIEWPORT.width, VIEWPORT.height)
                .build();
            style.clip = Clip::Bounds;
            let container = NodeBuilder::boxed()
                .style(style)
                .build(tree, root)
                .map_err(GateError::Engine)?;
            for _ in 0..overdraw {
                let mut canvas = Canvas::new(full);
                if !canvas.push_clip(ClipRect {
                    rect: full,
                    corner_radius: [px(ROUND_RADIUS); 4],
                }) {
                    return Err(GateError::ClipPushRejected { depth: 0 });
                }
                canvas.push_quad(Quad {
                    bounds: full,
                    corner_radius: [px(ROUND_RADIUS); 4],
                    paint: QuadPaint::Solid {
                        fill: Color::WHITE,
                        border: None,
                    },
                });
                let _ = canvas.pop_clip();
                NodeBuilder::canvas(canvas)
                    .layout_override(full)
                    .build(tree, container)
                    .map_err(GateError::Engine)?;
            }
        }
        GateVariant::TextRun | GateVariant::TextRunUber => {
            let mut style = StyleBuilder::new()
                .size(VIEWPORT.width, VIEWPORT.height)
                .build();
            style.clip = Clip::Bounds;
            let container = NodeBuilder::boxed()
                .style(style)
                .build(tree, root)
                .map_err(GateError::Engine)?;
            let text_style = TextStylePatch::new(px(TEXT_FILL_SIZE)).with_color(Color::WHITE);
            for _ in 0..overdraw {
                NodeBuilder::text(TEXT_FILL, text_style.clone())
                    .layout_override(full)
                    .build(tree, container)
                    .map_err(GateError::Engine)?;
            }
        }
    }
    Ok(())
}

fn clear_children(app: &mut App, window: WindowId, root: NodeId) -> Result<(), GateError> {
    loop {
        let child = app
            .window(window)
            .and_then(|view| view.tree().child_at(root, 0));
        let Some(child) = child else {
            return Ok(());
        };
        app.remove_node(window, child).map_err(GateError::Engine)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_hardware_adapter_is_an_e15_skip_instead_of_a_failure() {
        let error = GateError::Engine(EngineError::UnsupportedGpu {
            os: "windows",
            required: "hardware DXGI adapter",
            actual: SmolStr::new_static("no hardware DXGI adapter"),
        });
        let reason = hardware_skip_message(Adapter::Hardware, &error).expect("hardware skip");
        assert!(reason.contains("SKIP") || reason.contains("跳过"));
        assert!(hardware_skip_message(Adapter::Warp, &error).is_none());
    }

    #[test]
    fn missing_hardware_timestamps_are_an_e15_skip_but_warp_timestamps_stay_mandatory() {
        let error = GateError::MissingGpuTiming {
            scenario: SmolStr::new_static("solid_overdraw_1"),
            samples: 0,
        };
        assert!(hardware_skip_message(Adapter::Hardware, &error).is_some());
        assert!(hardware_skip_message(Adapter::Warp, &error).is_none());
    }

    #[test]
    fn a_warp_device_is_never_reported_as_hardware() {
        let error = GateError::AdapterMismatch {
            requested: "hardware",
            actual: Some(true),
            adapter_name: "Microsoft Basic Render Driver".to_owned(),
        };
        assert!(hardware_skip_message(Adapter::Hardware, &error).is_some());
        assert!(hardware_skip_message(Adapter::Warp, &error).is_none());
    }
}
