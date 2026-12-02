use std::time::{Duration, Instant};

use ui_core::{
    app::App,
    perf::profile::{FrameClass, FrameProfile},
    window::{Window, WindowId},
};

use super::{alloc, fixture::Fixture};

const TARGET_SAMPLE_NS: u64 = 1_000_000;
const MIN_REPS: u32 = 8;
const MAX_REPS: u32 = 8192;
const FULL_SAMPLE_COUNT: usize = 40;

pub fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn format_nanos(value: u64) -> String {
    let value = value as f64;
    if value >= 1_000_000.0 {
        format!("{:.2} ms", value / 1_000_000.0)
    } else if value >= 1_000.0 {
        format!("{:.2} µs", value / 1_000.0)
    } else {
        format!("{value:.0} ns")
    }
}

fn format_segment(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.1}ms", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}us", value as f64 / 1_000.0)
    } else {
        format!("{value}ns")
    }
}

fn format_optional_segment(value: Option<u64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), format_segment)
}

fn format_optional_count(value: Option<u64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| value.to_string())
}

fn format_optional_flag(value: Option<bool>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| value.to_string())
}

fn format_machine_option(value: Option<u64>) -> String {
    value.map_or_else(|| "null".to_owned(), |value| value.to_string())
}

fn format_machine_class(class: Option<FrameClass>) -> &'static str {
    class.map_or("null", frame_class_name)
}

fn format_human_class(class: Option<FrameClass>) -> &'static str {
    class.map_or("n/a", frame_class_name)
}

fn frame_class_name(class: FrameClass) -> &'static str {
    match class {
        FrameClass::Idle => "idle",
        FrameClass::Input => "input",
        FrameClass::Incremental => "incremental",
        FrameClass::Text => "text",
        FrameClass::Structural => "structural",
        FrameClass::Full => "full",
        FrameClass::Bulk => "bulk",
        FrameClass::A11y => "a11y",
        FrameClass::Deferred => "deferred",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub samples: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Samples {
    values: Vec<u64>,
    alloc_calls: Option<u64>,
    alloc_bytes: Option<u64>,
}

impl Samples {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            values: Vec::with_capacity(capacity),
            alloc_calls: None,
            alloc_bytes: None,
        }
    }

    pub fn add_ns(&mut self, ns: u64) {
        self.values.push(ns);
    }

    pub fn set_allocs(&mut self, calls: u64, bytes: u64) {
        self.alloc_calls = Some(calls);
        self.alloc_bytes = Some(bytes);
    }

    pub fn summary(&self) -> Summary {
        let mut sorted = self.values.clone();
        sorted.sort_unstable();
        Summary {
            p50_ns: percentile(&sorted, 0.50),
            p95_ns: percentile(&sorted, 0.95),
            p99_ns: percentile(&sorted, 0.99),
            samples: sorted.len(),
        }
    }
}

fn percentile(sorted: &[u64], fraction: f64) -> u64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0;
    };
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, last + 1) - 1]
}

fn reps_for(single_ns: u64) -> u32 {
    if single_ns >= TARGET_SAMPLE_NS {
        return 1;
    }
    let needed = TARGET_SAMPLE_NS.div_ceil(single_ns.max(1));
    u32::try_from(needed)
        .unwrap_or(u32::MAX)
        .clamp(MIN_REPS, MAX_REPS)
}

pub struct Meter {
    pub warmup: usize,
    pub measured: usize,
}

impl Meter {
    pub fn new() -> Self {
        Self {
            warmup: 8,
            measured: 40,
        }
    }

    pub fn measure(&self, mut round: impl FnMut()) -> Samples {
        for _ in 0..self.warmup {
            round();
        }
        let probe = Instant::now();
        round();
        let reps = reps_for(nanos(probe.elapsed()));
        let mut samples = Samples::with_capacity(self.measured);
        let baseline = alloc::snapshot();
        for _ in 0..self.measured {
            let started = Instant::now();
            for _ in 0..reps {
                round();
            }
            samples.add_ns(nanos(started.elapsed()) / u64::from(reps));
        }
        if let Some(baseline) = baseline
            && let Some(current) = alloc::snapshot()
        {
            let rounds =
                u64::from(reps).saturating_mul(u64::try_from(self.measured).unwrap_or(u64::MAX));
            let (calls, bytes) = current.delta(baseline).per(rounds);
            samples.set_allocs(calls, bytes);
        }
        samples
    }
}

impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameMetrics {
    pub frame_class: Option<FrameClass>,
    pub uploaded_bytes: Option<u64>,
    pub paint_scanned: Option<u32>,
    pub paint_emitted: Option<u32>,
    pub atlas_fanout: Option<u32>,
    pub atlas_epoch_bumps: Option<u32>,
    pub text_pending: Option<u32>,
    pub text_complete: Option<u32>,
    pub instances: Option<u32>,
    pub glyph_runs: Option<u32>,
    pub glyph_quads: Option<u32>,
    pub glyph_quad_bytes: Option<u64>,
    pub geometry_bytes: Option<u64>,
    pub styles_ns: Option<u64>,
    pub resubmitted_chunks: Option<u32>,
    pub deferrals: Option<u64>,
    pub rss_bytes: Option<u64>,
    pub gpu_bytes: Option<u64>,
    pub gpu_budget_bytes: Option<u64>,
}

impl FrameMetrics {
    pub fn from_profile(profile: Option<&FrameProfile>) -> Self {
        let Some(profile) = profile else {
            return Self::default();
        };
        Self {
            frame_class: Some(profile.frame_class),
            uploaded_bytes: profile
                .instance_bytes_uploaded
                .zip(profile.geometry_uploaded_bytes)
                .map(|(instances, geometry)| instances.saturating_add(geometry)),
            paint_scanned: profile.paint_scanned,
            paint_emitted: profile.paint_emitted,
            atlas_fanout: profile.atlas_fanout,
            atlas_epoch_bumps: profile.atlas_epoch_bumps,
            instances: profile.instances,
            glyph_runs: profile.glyph_runs,
            glyph_quads: profile.glyph_quads,
            glyph_quad_bytes: profile.glyph_quad_bytes_uploaded,
            geometry_bytes: profile.geometry_uploaded_bytes,
            styles_ns: Some(profile.styles_ns),
            resubmitted_chunks: profile.resubmitted_chunks,
            ..Self::default()
        }
    }
}

pub fn window_profile(fixture: &Fixture) -> Option<FrameProfile> {
    profile_for(&fixture.app, fixture.window)
}

pub fn profile_for(app: &App, window: WindowId) -> Option<FrameProfile> {
    app.window(window).and_then(Window::frame_profile).cloned()
}

pub fn profile_metrics(fixture: &Fixture) -> FrameMetrics {
    FrameMetrics::from_profile(window_profile(fixture).as_ref())
}

struct Row {
    label: String,
    summary: Summary,
    metrics: FrameMetrics,
    alloc_calls: Option<u64>,
    alloc_bytes: Option<u64>,
    note: String,
}

pub struct Reporter {
    rows: Vec<Row>,
}

impl Reporter {
    pub fn new() -> Self {
        alloc::activate();
        Self { rows: Vec::new() }
    }

    pub fn add_frame(&mut self, label: &str, samples: &Samples, metrics: FrameMetrics, note: &str) {
        self.rows.push(Row {
            label: label.to_owned(),
            summary: samples.summary(),
            metrics,
            alloc_calls: samples.alloc_calls,
            alloc_bytes: samples.alloc_bytes,
            note: note.to_owned(),
        });
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn print(&self) {
        println!(
            "# build: perf-probe={} fake-second-window={} warmup=8 measured=40 reps=auto(>=1ms total or >=8)",
            cfg!(feature = "perf-probe"),
            cfg!(feature = "fake-second-window"),
        );
        println!(
            "# 口径: 无 renderer 的帧 upload/gpu/draw/inst/clip_ops 一律 null(n/a)，不得当 0 读；SCENE 的 allocs = 被计时帧窗口的分配调用数/字节（不含 mount/warmup/backing runtime 创建）；samples<{FULL_SAMPLE_COUNT} 的行只在 note 标 n 小、不作统计推断"
        );
        println!(
            "# profile: frame_profile() 为 None 时 frame_class/uploaded_bytes 输出 null（无帧/首帧前），reencoded=null 表示 feedback 未回填；atlas 是最近一次采样（默认每 16 帧或 generation 变化），精确当帧需 ui_core::perf::probe::request_atlas_snapshot()"
        );
        println!(
            "# SCENE 机器字段：fanout/epochs 是场景窗口内的图集换代扇出与 epoch bump（E17 传最坏值），pending/complete 是文本未完成节点数与完整度百分比（E4b 传最坏值），styles_ns 是被计时帧的 resolve 段（refresh_styles + inherit::resolve，来自 FrameProfile.styles_ns），无生产者时为 null；uploaded_bytes 仅在有 renderer 的上传探针行非 null，无 renderer 的计时行恒 null 而不是 0"
        );
        println!(
            "# 无生产者字段（P1/P4b 前恒 null，见 perf::profile::DEFERRED_FIELDS）：{}",
            ui_core::perf::profile::DEFERRED_FIELDS.join(",")
        );
        println!(
            "# {:<40} {:<9} {:>12} {:>12} {:>12}",
            "scenario", "samples", "p50", "p95", "p99"
        );
        for row in &self.rows {
            println!(
                "{:<44} p50={} p95={} p99={} n={} class={} upload={} fanout={} epochs={} allocs={}/{}B {}{}",
                row.label,
                format_nanos(row.summary.p50_ns),
                format_nanos(row.summary.p95_ns),
                format_nanos(row.summary.p99_ns),
                row.summary.samples,
                format_human_class(row.metrics.frame_class),
                format_optional_count(row.metrics.uploaded_bytes),
                format_optional_count(row.metrics.atlas_fanout.map(u64::from)),
                format_optional_count(row.metrics.atlas_epoch_bumps.map(u64::from)),
                format_optional_count(row.alloc_calls),
                format_optional_count(row.alloc_bytes),
                row.note,
                if row.summary.samples < FULL_SAMPLE_COUNT {
                    " [samples<40：仅作观测]"
                } else {
                    ""
                },
            );
            println!(
                "SCENE {} p50_ns={} p95_ns={} p99_ns={} frame_class={} uploaded_bytes={} allocs={} scanned={} emitted={} fanout={} epochs={} pending={} complete={} instances={} runs={} quads={} quadB={} geometry={} styles_ns={} resubmitted={} deferrals={} rss_bytes={} gpu_bytes={} gpu_budget={} samples={}",
                row.label,
                row.summary.p50_ns,
                row.summary.p95_ns,
                row.summary.p99_ns,
                format_machine_class(row.metrics.frame_class),
                format_machine_option(row.metrics.uploaded_bytes),
                format_machine_option(row.alloc_calls),
                format_machine_option(row.metrics.paint_scanned.map(u64::from)),
                format_machine_option(row.metrics.paint_emitted.map(u64::from)),
                format_machine_option(row.metrics.atlas_fanout.map(u64::from)),
                format_machine_option(row.metrics.atlas_epoch_bumps.map(u64::from)),
                format_machine_option(row.metrics.text_pending.map(u64::from)),
                format_machine_option(row.metrics.text_complete.map(u64::from)),
                format_machine_option(row.metrics.instances.map(u64::from)),
                format_machine_option(row.metrics.glyph_runs.map(u64::from)),
                format_machine_option(row.metrics.glyph_quads.map(u64::from)),
                format_machine_option(row.metrics.glyph_quad_bytes),
                format_machine_option(row.metrics.geometry_bytes),
                format_machine_option(row.metrics.styles_ns),
                format_machine_option(row.metrics.resubmitted_chunks.map(u64::from)),
                format_machine_option(row.metrics.deferrals),
                format_machine_option(row.metrics.rss_bytes),
                format_machine_option(row.metrics.gpu_bytes),
                format_machine_option(row.metrics.gpu_budget_bytes),
                row.summary.samples,
            );
        }
    }
}

impl Default for Reporter {
    fn default() -> Self {
        Self::new()
    }
}

pub fn format_profile(profile: &FrameProfile) -> String {
    format!(
        "profile: window={} class={} total={} input_submit={} input_dispatch={} input_events={} pre={} styles={} text={} layout={} paint={} order={} delta={} absorb={} encode={} compose={} submit={} a11y={} settle={} commit={} trailing={} other={} gpu={} upload_cpu={} present_cpu={} draw={} inst={} runs={} quads={} quadB={}B upload={}B geometry={}B clip_ops={} scanned={} emitted={} reencoded={} color_patch={}B instance_patch={}B channel={} fast={}/{} atlas_fanout={} atlas_epochs={} splice_roots={} touched={} released={} order_rebuild={} enc_chunks={} reused_seg={} t_shaped={} t_laid={} t_reused={} t_rast={} t_stale={} chunks_new={} chunks_clear={} t_fanout={} t_shape={} t_regen={} t_upload={} damage_rects={} copy_rects={} blit={}B full_blit={} present_full={}",
        profile.window,
        frame_class_name(profile.frame_class),
        format_segment(profile.total_ns),
        format_segment(profile.input_submit_ns),
        format_segment(profile.input_dispatch_ns),
        profile.input_events,
        format_segment(profile.pre_ns),
        format_segment(profile.styles_ns),
        format_segment(profile.text_ns),
        format_segment(profile.layout_ns),
        format_segment(profile.paint_ns),
        format_segment(profile.order_ns),
        format_segment(profile.delta_ns),
        format_segment(profile.absorb_ns),
        format_segment(profile.encode_ns),
        format_segment(profile.compose_ns),
        format_segment(profile.submit_ns),
        format_segment(profile.a11y_ns),
        format_segment(profile.settle_ns),
        format_segment(profile.commit_ns),
        format_segment(profile.trailing_ns),
        format_segment(profile.other_ns),
        format_optional_segment(profile.gpu_ns),
        format_optional_segment(profile.upload_cpu_ns),
        format_optional_segment(profile.present_cpu_ns),
        format_optional_count(profile.draw_calls.map(u64::from)),
        format_optional_count(profile.instances.map(u64::from)),
        format_optional_count(profile.glyph_runs.map(u64::from)),
        format_optional_count(profile.glyph_quads.map(u64::from)),
        format_optional_count(profile.glyph_quad_bytes_uploaded),
        format_optional_count(profile.instance_bytes_uploaded),
        format_optional_count(profile.geometry_uploaded_bytes),
        format_optional_count(profile.clip_ops.map(u64::from)),
        format_optional_count(profile.paint_scanned.map(u64::from)),
        format_optional_count(profile.paint_emitted.map(u64::from)),
        format_optional_count(profile.instance_reencoded),
        format_optional_count(profile.color_patch_bytes),
        format_optional_count(profile.instance_bytes_patched),
        format_optional_count(profile.channel_redecided.map(u64::from)),
        format_optional_count(profile.fast_path_hits.map(u64::from)),
        format_optional_count(profile.fast_path_candidates.map(u64::from)),
        format_optional_count(profile.atlas_fanout.map(u64::from)),
        format_optional_count(profile.atlas_epoch_bumps.map(u64::from)),
        format_optional_count(profile.paint_order_splice_roots.map(u64::from)),
        format_optional_count(profile.paint_order_touched.map(u64::from)),
        format_optional_count(profile.paint_order_released.map(u64::from)),
        format_optional_count(profile.paint_order_rebuild.map(u64::from)),
        format_optional_count(profile.encoded_chunks.map(u64::from)),
        format_optional_count(profile.reused_segments.map(u64::from)),
        format_optional_count(profile.text_shaped.map(u64::from)),
        format_optional_count(profile.text_laid.map(u64::from)),
        format_optional_count(profile.text_reused.map(u64::from)),
        format_optional_count(profile.text_rasterized.map(u64::from)),
        format_optional_count(profile.text_stale.map(u64::from)),
        format_optional_count(profile.paint_chunks_created.map(u64::from)),
        format_optional_count(profile.paint_chunks_cleared.map(u64::from)),
        format_segment(profile.text_fanout_ns),
        format_segment(profile.text_shape_ns),
        format_segment(profile.text_regen_ns),
        format_segment(profile.text_upload_ns),
        format_optional_count(profile.damage_rects.map(u64::from)),
        format_optional_count(profile.copy_rects.map(u64::from)),
        format_optional_count(profile.blit_bytes),
        format_optional_flag(profile.full_blit),
        format_optional_flag(profile.present_full),
    )
}

pub fn capture_profile(fixture: &Fixture) -> String {
    window_profile(fixture).map_or_else(
        || "profile: n/a（无帧或 renderer 未回填）".to_owned(),
        |profile| format_profile(&profile),
    )
}
