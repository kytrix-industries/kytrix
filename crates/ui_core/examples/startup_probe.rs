use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::{App, Application},
    error::EngineError,
    math::{LogicalPx, LogicalRect, LogicalSize, px},
    node::builder::NodeBuilder,
    paint::{color::Color, primitive::Primitive, style::PaintSpec, style_builder::StyleBuilder},
    perf::profile::FrameProfile,
    text::{TextDiagnostic, TextStylePatch},
    window::{Decorations, FramePresentation, PresentFlip, Window, WindowId, WindowOptions},
};

const WINDOW_SIZE: LogicalSize = LogicalSize::new(px(1280.0), px(800.0));
const GRID_ROWS: usize = 25;
const GRID_COLUMNS: usize = 8;
const CELL_WIDTH: LogicalPx = px(156.0);
const CELL_HEIGHT: LogicalPx = px(28.0);
const CONTENT_PADDING: LogicalPx = px(8.0);
const DECOR_PER_CELL: usize = 8;
const DECOR_ORIGIN_X: f32 = 4.0;
const DECOR_ORIGIN_Y: LogicalPx = px(18.0);
const DECOR_SIZE: LogicalPx = px(8.0);
const DECOR_STEP_X: f32 = 18.0;
const GLYPH_MIX: u64 = 0x9E37_79B9_7F4A_7C15;
const GLYPH_MASK: u64 = 0xFF_FFFF_FFFF;
const DEFAULT_FRAME_LIMIT: u32 = 8;
const MIN_SETTLED_FRAMES: u32 = 2;
const FEEDBACK_WAIT: Duration = Duration::from_secs(2);
const PRESENT_WAIT: Duration = Duration::from_millis(400);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
enum PresentBasis {
    #[serde(rename = "submit")]
    Submit,
    #[serde(rename = "present")]
    Present,
}

#[derive(Serialize)]
struct ProbeOutput {
    t0_ns: u64,
    t1_ns: u64,
    submit_ns: u64,
    t2_ns: u64,
    presented_ns: Option<u64>,
    present_basis: PresentBasis,
    first_frame_index: u32,
    first_present_index: Option<u32>,
    first_present_index_offset: Option<u32>,
    first_frame_missing_glyphs: u64,
    first_frame_total_glyphs: u64,
    first_frame_rasterized: u64,
    committed_frames: u32,
    profile: FrameProfile,
}

#[derive(Debug, thiserror::Error)]
enum ProbeError {
    #[error("invalid argument: {0}")]
    Arguments(String),
    #[error("tokio runtime: {0}")]
    Runtime(#[from] std::io::Error),
    #[error("engine: {0}")]
    Engine(#[from] EngineError),
    #[error("window is missing")]
    WindowMissing,
    #[error("the event loop exited before the probe completed")]
    PumpExited,
    #[error("first frame did not commit within {0:?}")]
    FirstFrameTimeout(Duration),
    #[error("no first-frame submission feedback was observed within {0:?}")]
    FrameFeedbackTimeout(Duration),
    #[error(
        "glyphs stayed incomplete after {frames} retry frames in {elapsed:?} \
         (first frame {first} glyphs, settled {settled})"
    )]
    GlyphIncomplete {
        frames: u32,
        elapsed: Duration,
        first: usize,
        settled: usize,
    },
    #[error("serialization: {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "presented_ns {presented_ns} is outside the first-submit window [{submit_ns}, {t2_ns}]; \
         a clamped present tick would fake the TTFP evidence"
    )]
    PresentOutOfOrder {
        presented_ns: u64,
        submit_ns: u64,
        t2_ns: u64,
    },
}

impl ProbeError {
    const fn exit_code(&self) -> u8 {
        match self {
            Self::Arguments(_) => 2,
            Self::Runtime(_) | Self::Engine(_) | Self::WindowMissing => 3,
            Self::FirstFrameTimeout(_) => 4,
            Self::FrameFeedbackTimeout(_) => 5,
            Self::GlyphIncomplete { .. } => 6,
            Self::Json(_) => 7,
            Self::PumpExited => 8,
            Self::PresentOutOfOrder { .. } => 9,
        }
    }
}

struct Args {
    t0_ns: u64,
    frame_limit: u32,
}

impl Args {
    fn parse(arguments: impl Iterator<Item = String>) -> Result<Self, ProbeError> {
        let mut t0_ns = None;
        let mut frame_limit = DEFAULT_FRAME_LIMIT;
        let mut arguments = arguments;
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--t0-ns" => {
                    let value = arguments
                        .next()
                        .ok_or_else(|| ProbeError::Arguments("--t0-ns needs a value".to_owned()))?;
                    t0_ns = Some(
                        value
                            .parse::<u64>()
                            .map_err(|error| ProbeError::Arguments(format!("--t0-ns: {error}")))?,
                    );
                }
                "--frames" => {
                    let value = arguments.next().ok_or_else(|| {
                        ProbeError::Arguments("--frames needs a value".to_owned())
                    })?;
                    let parsed = value
                        .parse::<u32>()
                        .map_err(|error| ProbeError::Arguments(format!("--frames: {error}")))?;
                    if parsed == 0 {
                        return Err(ProbeError::Arguments(
                            "--frames must be at least 1".to_owned(),
                        ));
                    }
                    frame_limit = parsed;
                }
                other => {
                    return Err(ProbeError::Arguments(format!("unknown argument: {other}")));
                }
            }
        }
        let t0_ns = t0_ns.ok_or_else(|| ProbeError::Arguments("--t0-ns is required".to_owned()))?;
        Ok(Self { t0_ns, frame_limit })
    }
}

struct FirstFrame {
    index: u32,
    glyphs: usize,
    missing: usize,
    rasterized: u64,
    profile: FrameProfile,
}

struct ProbeState {
    window: WindowId,
    t0_ns: u64,
    epoch_base: (SystemTime, Instant),
    deadline: Instant,
    frame_limit: u32,
    first: Option<FirstFrame>,
    first_seen_at: Option<Instant>,
    max_glyphs: usize,
    observed_frames: u32,
    prev_index: u32,
    prev_glyphs: usize,
    prev_rasters: u64,
    retry_frames: u32,
    committed_frames: u32,
    complete_index: Option<u32>,
    complete_at: Option<Instant>,
    first_present_index: Option<u32>,
    present_wait_started: Option<Instant>,
    present_consistent: bool,
    basis: Option<PresentBasis>,
    t1: Option<Instant>,
    t2: Option<Instant>,
    presented: Option<Instant>,
    finished: bool,
    error: Option<ProbeError>,
}

impl ProbeState {
    fn new(window: WindowId, args: &Args, epoch_base: (SystemTime, Instant)) -> Self {
        Self {
            window,
            t0_ns: args.t0_ns,
            epoch_base,
            deadline: epoch_base.1 + PROBE_TIMEOUT,
            frame_limit: args.frame_limit,
            first: None,
            first_seen_at: None,
            max_glyphs: 0,
            observed_frames: 0,
            prev_index: 0,
            prev_glyphs: 0,
            prev_rasters: 0,
            retry_frames: 0,
            committed_frames: 0,
            complete_index: None,
            complete_at: None,
            first_present_index: None,
            present_wait_started: None,
            present_consistent: true,
            basis: None,
            t1: None,
            t2: None,
            presented: None,
            finished: false,
            error: None,
        }
    }

    fn fail(&mut self, error: ProbeError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
        self.finished = true;
    }

    fn schedule(&self, app: &mut App) {
        let _ = app.after(self.window, POLL_INTERVAL, |_| {});
    }

    fn timeout_error(&self, now: Instant) -> ProbeError {
        match (&self.first, self.complete_index) {
            (None, _) => ProbeError::FirstFrameTimeout(PROBE_TIMEOUT),
            (Some(first), None) => ProbeError::GlyphIncomplete {
                frames: self.retry_frames,
                elapsed: self
                    .first_seen_at
                    .map_or(Duration::ZERO, |seen| now.saturating_duration_since(seen)),
                first: first.glyphs,
                settled: self.max_glyphs,
            },
            (Some(_), Some(_)) => ProbeError::FrameFeedbackTimeout(FEEDBACK_WAIT),
        }
    }

    fn note_presentations(
        &mut self,
        presentations: &[FramePresentation],
        from_index: u32,
        to_index: Option<u32>,
    ) {
        for presentation in presentations {
            let index = presentation.index.get();
            if index < from_index || to_index.is_some_and(|to_index| index > to_index) {
                continue;
            }
            let in_order = |at: Instant| at >= presentation.completed_at;
            let trustworthy = presentation.presented_at.is_none_or(in_order)
                && presentation.flip.is_none_or(|flip| in_order(flip.at));
            self.present_consistent &= trustworthy;
        }
    }

    fn output(&self) -> Result<ProbeOutput, ProbeError> {
        let first = self.first.as_ref().ok_or(ProbeError::PumpExited)?;
        let basis = self.basis.ok_or(ProbeError::PumpExited)?;
        let t1 = self.t1.ok_or(ProbeError::PumpExited)?;
        let t2 = self.t2.ok_or(ProbeError::PumpExited)?;
        let t1_ns = unix_nanos(t1, self.epoch_base).max(self.t0_ns);
        let t2_ns = unix_nanos(t2, self.epoch_base).max(t1_ns);
        let presented_ns = match self.presented {
            Some(presented) => {
                let presented_ns = unix_nanos(presented, self.epoch_base);
                if !(t1_ns..=t2_ns).contains(&presented_ns) {
                    return Err(ProbeError::PresentOutOfOrder {
                        presented_ns,
                        submit_ns: t1_ns,
                        t2_ns,
                    });
                }
                Some(presented_ns)
            }
            None => None,
        };
        let first_frame_index = first.index;
        let first_present_index = self.first_present_index;
        Ok(ProbeOutput {
            t0_ns: self.t0_ns,
            t1_ns,
            submit_ns: t1_ns,
            t2_ns,
            presented_ns,
            present_basis: basis,
            first_frame_index,
            first_present_index,
            first_present_index_offset: first_present_index
                .map(|present| present.saturating_sub(first_frame_index)),
            first_frame_missing_glyphs: u64::try_from(first.missing).unwrap_or(u64::MAX),
            first_frame_total_glyphs: u64::try_from(first.glyphs).unwrap_or(u64::MAX),
            first_frame_rasterized: first.rasterized,
            committed_frames: self.committed_frames,
            profile: first.profile,
        })
    }
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("startup_probe: {error}");
            std::process::ExitCode::from(error.exit_code())
        }
    }
}

fn run() -> Result<(), ProbeError> {
    let epoch_base = (SystemTime::now(), Instant::now());
    let args = Args::parse(std::env::args().skip(1))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(ProbeError::Runtime)?;
    let mut app = App::new(runtime.handle().clone());
    let window = app.create_window(WindowOptions {
        title: SmolStr::new_static("kytrix startup probe"),
        size: WINDOW_SIZE,
        decorations: Decorations::None,
        background: Color::from_rgba8([11, 14, 19, 255]),
        ..WindowOptions::default()
    });
    build_scene(&mut app, window)?;
    let state = Rc::new(RefCell::new(ProbeState::new(window, &args, epoch_base)));
    let hook_state = Rc::clone(&state);
    app.on_frame(move |app| poll(app, &hook_state));
    Application::new().run(app)?;
    let error = state.borrow_mut().error.take();
    if let Some(error) = error {
        return Err(error);
    }
    let output = state.borrow().output()?;
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}

fn build_scene(app: &mut App, window: WindowId) -> Result<(), ProbeError> {
    let root = app
        .window(window)
        .ok_or(ProbeError::WindowMissing)?
        .tree()
        .root();
    let tree = app
        .window_mut(window)
        .ok_or(ProbeError::WindowMissing)?
        .tree_mut();
    let content = NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .width_full()
                .height_full()
                .flex_col()
                .padding(CONTENT_PADDING)
                .build(),
        )
        .paint(PaintSpec {
            background: Color::from_rgba8([11, 14, 19, 255]),
            ..PaintSpec::default()
        })
        .build(tree, root)?;
    for row in 0..GRID_ROWS {
        let row_node = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .width_full()
                    .height(CELL_HEIGHT)
                    .flex_row()
                    .build(),
            )
            .build(tree, content)?;
        for column in 0..GRID_COLUMNS {
            let cell = NodeBuilder::boxed()
                .style(StyleBuilder::new().size(CELL_WIDTH, CELL_HEIGHT).build())
                .build(tree, row_node)?;
            let _ = NodeBuilder::text(
                cell_text(row, column),
                TextStylePatch::new(px(12.0)).with_color(Color::from_rgba8([230, 232, 235, 255])),
            )
            .build(tree, cell)?;
            for decor in 0..DECOR_PER_CELL {
                let rect = LogicalRect::new(
                    px(DECOR_ORIGIN_X + decor as f32 * DECOR_STEP_X),
                    DECOR_ORIGIN_Y,
                    DECOR_SIZE,
                    DECOR_SIZE,
                );
                let _ = NodeBuilder::boxed()
                    .layout_override(rect)
                    .paint(PaintSpec {
                        background: Color::from_rgba8([76, 154, 255, 255]),
                        ..PaintSpec::default()
                    })
                    .build(tree, cell)?;
            }
        }
    }
    Ok(())
}

fn cell_text(row: usize, column: usize) -> SmolStr {
    let serial = (row * GRID_COLUMNS + column) as u64;
    let value = serial.wrapping_mul(GLYPH_MIX) & GLYPH_MASK;
    format_smolstr!("{value:010X}")
}

fn poll(app: &mut App, state: &Rc<RefCell<ProbeState>>) {
    let mut probe = state.borrow_mut();
    if probe.finished {
        return;
    }
    let now = Instant::now();
    if now >= probe.deadline {
        let error = probe.timeout_error(now);
        probe.fail(error);
        let window = probe.window;
        app.close_window(window);
        return;
    }
    let Some((index, profile, glyphs, presentations)) = read_window(app, probe.window) else {
        let _ = app.request_repaint(probe.window);
        probe.schedule(app);
        return;
    };
    ui_core::perf::probe::request_atlas_snapshot();
    if index == 0 {
        let _ = app.request_repaint(probe.window);
        probe.schedule(app);
        return;
    }
    probe.committed_frames = index;
    let missing = skipped_glyphs(app);
    if probe.first.is_none() {
        let rasterized = atlas_rasters(&profile);
        probe.first = Some(FirstFrame {
            index,
            glyphs,
            missing,
            rasterized,
            profile,
        });
        probe.first_seen_at = Some(now);
        probe.max_glyphs = glyphs;
        probe.observed_frames = 1;
        probe.prev_index = index;
        probe.prev_glyphs = glyphs;
        probe.prev_rasters = rasterized;
    } else if probe.complete_index.is_none() {
        if index > probe.prev_index {
            probe.observed_frames = probe.observed_frames.saturating_add(1);
            probe.retry_frames = probe.retry_frames.saturating_add(1);
            let rasterized = atlas_rasters(&profile);
            if glyphs > probe.max_glyphs {
                probe.max_glyphs = glyphs;
            }
            let settled = glyphs > 0
                && missing == 0
                && glyphs == probe.prev_glyphs
                && rasterized == probe.prev_rasters;
            probe.prev_index = index;
            probe.prev_glyphs = glyphs;
            probe.prev_rasters = rasterized;
            if probe.observed_frames >= MIN_SETTLED_FRAMES && settled {
                probe.complete_index = Some(index);
                probe.complete_at = Some(now);
            }
        }
        if probe.complete_index.is_none() {
            if probe.retry_frames > probe.frame_limit {
                let frames = probe.retry_frames;
                let elapsed = probe
                    .first_seen_at
                    .map_or(Duration::ZERO, |seen| now.saturating_duration_since(seen));
                let first = probe.first.as_ref().map_or(0, |frame| frame.glyphs);
                let settled = probe.max_glyphs;
                probe.fail(ProbeError::GlyphIncomplete {
                    frames,
                    elapsed,
                    first,
                    settled,
                });
                let window = probe.window;
                app.close_window(window);
                return;
            }
            let _ = app.request_repaint(probe.window);
            probe.schedule(app);
            return;
        }
    }
    let Some(first_index) = probe.first.as_ref().map(|first| first.index) else {
        return;
    };
    let complete_bound = probe.complete_index;
    probe.note_presentations(&presentations, first_index, complete_bound);
    let Some(complete_index) = probe.complete_index else {
        probe.schedule(app);
        return;
    };
    let waited = probe
        .first_seen_at
        .map_or(Duration::ZERO, |seen| now.saturating_duration_since(seen));
    let first_presentation = presentations
        .iter()
        .copied()
        .filter(|presentation| presentation.index.get() >= first_index)
        .min_by_key(|presentation| presentation.index.get());
    let Some(first_presentation) = first_presentation else {
        if waited >= FEEDBACK_WAIT {
            probe.fail(ProbeError::FrameFeedbackTimeout(FEEDBACK_WAIT));
            let window = probe.window;
            app.close_window(window);
            return;
        }
        probe.schedule(app);
        return;
    };
    probe.first_present_index = Some(first_presentation.index.get());
    let complete_presentation = presentations
        .iter()
        .copied()
        .filter(|presentation| presentation.index.get() >= complete_index)
        .min_by_key(|presentation| presentation.index.get());
    let first_presented = present_instant(
        first_presentation.completed_at,
        first_presentation.presented_at,
        first_presentation.flip,
        probe.present_consistent,
    );
    if first_presented.is_none() {
        let waited_for_present = probe
            .present_wait_started
            .map_or(Duration::ZERO, |started| {
                now.saturating_duration_since(started)
            });
        if waited_for_present < PRESENT_WAIT {
            probe.present_wait_started.get_or_insert(now);
            probe.schedule(app);
            return;
        }
    }
    let complete_presented = complete_presentation.and_then(|complete_presentation| {
        present_instant(
            complete_presentation.completed_at,
            complete_presentation.presented_at,
            complete_presentation.flip,
            probe.present_consistent,
        )
    });
    let complete_published = complete_presentation.map_or_else(
        || probe.complete_at.unwrap_or(first_presentation.published_at),
        |presentation| presentation.published_at,
    );
    let (basis, t1, t2) = select_anchor(
        first_presentation.published_at,
        first_presented,
        complete_published,
        complete_presented,
    );
    probe.basis = Some(basis);
    probe.presented = first_presented;
    probe.t1 = Some(t1);
    probe.t2 = Some(first_presented.map_or(t2, |presented| t2.max(presented)));
    probe.finished = true;
    let window = probe.window;
    app.close_window(window);
}

fn present_instant(
    completed_at: Instant,
    presented_at: Option<Instant>,
    flip: Option<PresentFlip>,
    consistent: bool,
) -> Option<Instant> {
    if !consistent {
        return None;
    }
    let in_order = |at: Instant| at >= completed_at;
    presented_at
        .filter(|presented| in_order(*presented))
        .or_else(|| flip.map(|flip| flip.at).filter(|at| in_order(*at)))
}

fn select_anchor(
    first_published: Instant,
    first_presented: Option<Instant>,
    complete_published: Instant,
    complete_presented: Option<Instant>,
) -> (PresentBasis, Instant, Instant) {
    let t1 = first_published;
    let t2 = complete_presented.unwrap_or(complete_published).max(t1);
    let basis = if first_presented.is_some() {
        PresentBasis::Present
    } else {
        PresentBasis::Submit
    };
    (basis, t1, t2)
}

fn read_window(
    app: &App,
    window: WindowId,
) -> Option<(u32, FrameProfile, usize, Vec<FramePresentation>)> {
    let window = app.window(window)?;
    Some((
        window.frame_index().get(),
        *window.frame_profile()?,
        painted_glyphs(window),
        window.recent_frame_presentations().collect(),
    ))
}

fn painted_glyphs(window: &Window) -> usize {
    window
        .scene()
        .iter()
        .map(|primitive| match primitive {
            Primitive::GlyphRun(run) => run.glyphs.len(),
            _ => 0,
        })
        .sum()
}

fn atlas_rasters(profile: &FrameProfile) -> u64 {
    profile.atlas.map_or(0, |atlas| {
        u64::try_from(atlas.total_rasters).unwrap_or(u64::MAX)
    })
}

fn skipped_glyphs(app: &App) -> usize {
    app.text_diagnostics()
        .iter()
        .filter_map(|diagnostic| match diagnostic {
            TextDiagnostic::AtlasFull { skipped } => Some(*skipped),
            _ => None,
        })
        .sum()
}

fn unix_nanos(instant: Instant, epoch_base: (SystemTime, Instant)) -> u64 {
    let offset = instant.saturating_duration_since(epoch_base.1);
    let epoch = epoch_base.0.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(epoch.saturating_add(offset).as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use ui_core::{perf::profile::FrameProfile, window::PresentFlip};

    use super::{PresentBasis, ProbeOutput, present_instant, select_anchor};

    fn after(base: Instant, nanos: u64) -> Instant {
        base + Duration::from_nanos(nanos)
    }

    fn flip(at: Instant) -> PresentFlip {
        PresentFlip {
            at,
            present_count: 1,
            present_refresh_count: 2,
            sync_refresh_count: 3,
            sync_qpc_time: 4,
            sync_gpu_time: 5,
        }
    }

    #[test]
    fn a_presented_tick_after_the_gpu_completion_is_the_present_evidence() {
        let base = Instant::now();
        assert_eq!(
            present_instant(
                after(base, 1_000),
                Some(after(base, 1_100)),
                Some(flip(after(base, 1_200))),
                true
            ),
            Some(after(base, 1_100)),
            "DXGI presented_at 优先于 flip"
        );
    }

    #[test]
    fn a_resolved_flip_is_the_present_evidence_when_presented_at_is_absent() {
        let base = Instant::now();
        assert_eq!(
            present_instant(
                after(base, 1_000),
                None,
                Some(flip(after(base, 1_200))),
                true
            ),
            Some(after(base, 1_200)),
            "首帧 presented_at 缺失时以真实 flip 上屏时刻为 present 依据"
        );
    }

    #[test]
    fn evidence_that_lands_before_completion_or_is_inconsistent_is_rejected() {
        let base = Instant::now();
        assert_eq!(
            present_instant(
                after(base, 1_000),
                Some(after(base, 900)),
                Some(flip(after(base, 800))),
                true
            ),
            None,
            "早于 GPU 完成的时刻不得当成上屏证据"
        );
        assert_eq!(
            present_instant(
                after(base, 1_000),
                Some(after(base, 1_100)),
                Some(flip(after(base, 1_200))),
                false
            ),
            None,
            "presentation 序列不单调时整段 present 依据作废"
        );
    }

    #[test]
    fn a_first_frame_submit_stays_the_t1_anchor_even_when_the_presented_tick_exists() {
        let base = Instant::now();
        let (basis, t1, t2) = select_anchor(
            after(base, 1_000),
            Some(after(base, 1_500)),
            after(base, 2_000),
            Some(after(base, 2_400)),
        );
        assert_eq!(basis, PresentBasis::Present);
        assert_eq!(t1, after(base, 1_000), "t1 固定为首帧提交时刻");
        assert_eq!(t2, after(base, 2_400));
    }

    #[test]
    fn a_missing_presented_tick_keeps_the_submit_anchor_and_marks_the_basis_submit() {
        let base = Instant::now();
        let (basis, t1, t2) = select_anchor(after(base, 1_000), None, after(base, 2_000), None);
        assert_eq!(basis, PresentBasis::Submit);
        assert_eq!(t1, after(base, 1_000));
        assert_eq!(t2, after(base, 2_000));
    }

    #[test]
    fn a_fully_drawn_tick_that_trails_the_first_submit_never_inverts_the_window() {
        let base = Instant::now();
        let (basis, t1, t2) = select_anchor(
            after(base, 2_000),
            Some(after(base, 2_100)),
            after(base, 1_000),
            None,
        );
        assert_eq!(basis, PresentBasis::Present);
        assert_eq!(t1, after(base, 2_000));
        assert_eq!(t2, after(base, 2_000));
    }

    #[test]
    fn the_output_serializes_submit_and_presented_ticks_independently() {
        let output = ProbeOutput {
            t0_ns: 10,
            t1_ns: 20,
            submit_ns: 20,
            t2_ns: 30,
            presented_ns: Some(25),
            present_basis: PresentBasis::Present,
            first_frame_index: 1,
            first_present_index: Some(1),
            first_present_index_offset: Some(0),
            first_frame_missing_glyphs: 0,
            first_frame_total_glyphs: 2_000,
            first_frame_rasterized: 2_000,
            committed_frames: 3,
            profile: FrameProfile::default(),
        };
        let json = serde_json::to_value(output).expect("probe output serializes");
        assert_eq!(json["t1_ns"], 20);
        assert_eq!(json["submit_ns"], 20);
        assert_eq!(json["presented_ns"], 25);
        assert_eq!(json["present_basis"], "present");
        assert_eq!(json["first_frame_index"], 1);
        assert_eq!(json["first_present_index"], 1);
        assert_eq!(json["first_present_index_offset"], 0);
        assert_eq!(json["first_frame_rasterized"], 2_000);
        assert!(json["profile"]["draw_calls"].is_null());

        let output = ProbeOutput {
            t0_ns: 10,
            t1_ns: 20,
            submit_ns: 20,
            t2_ns: 30,
            presented_ns: None,
            present_basis: PresentBasis::Submit,
            first_frame_index: 1,
            first_present_index: None,
            first_present_index_offset: None,
            first_frame_missing_glyphs: 0,
            first_frame_total_glyphs: 2_000,
            first_frame_rasterized: 2_000,
            committed_frames: 2,
            profile: FrameProfile::default(),
        };
        let json = serde_json::to_value(output).expect("probe output serializes");
        assert_eq!(json["present_basis"], "submit");
        assert!(json["presented_ns"].is_null());
        assert!(json["first_present_index"].is_null());
        assert!(json["first_present_index_offset"].is_null());
        assert_eq!(json["submit_ns"], 20);
    }

    #[test]
    fn an_out_of_window_presented_tick_is_a_protocol_error_not_a_clamped_value() {
        let error = super::ProbeError::PresentOutOfOrder {
            presented_ns: 10,
            submit_ns: 20,
            t2_ns: 30,
        };
        assert_eq!(error.exit_code(), 9);
        assert!(error.to_string().contains("clamped"), "{error}");
    }
}
