#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use std::time::Duration;
use std::{cell::Cell, rc::Rc, time::Instant};

use super::{FrameIndex, FrameOutcome, FrameTicket, Window};
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
const MOTION_PUMP_STEP: Duration = Duration::from_micros(2_000);
use crate::{
    error::EngineError,
    layout::LayoutReport,
    paint::pass::PaintReport,
    render::{
        backend::Renderer,
        compose::WindowComposer,
        compositor::{Plan, plan},
        frame::FrameRequest,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameState {
    Idle,
    Pending,
    Draining,
}

pub(crate) struct FrameScheduler {
    state: Rc<Cell<FrameState>>,
    committed: u32,
}

impl FrameScheduler {
    pub(crate) fn new() -> Self {
        Self {
            state: Rc::new(Cell::new(FrameState::Idle)),
            committed: 0,
        }
    }

    pub(crate) fn request_frame(&mut self) -> bool {
        if self.state.get() == FrameState::Idle {
            self.state.set(FrameState::Pending);
            true
        } else {
            false
        }
    }

    pub(crate) fn begin(&mut self) -> Option<FrameTicket> {
        if self.state.get() == FrameState::Pending {
            self.state.set(FrameState::Draining);
            Some(FrameTicket {
                state: Rc::clone(&self.state),
                consumed: false,
            })
        } else {
            None
        }
    }

    pub(crate) fn commit(&mut self, mut ticket: FrameTicket) -> FrameIndex {
        ticket.consumed = true;
        self.state.set(FrameState::Idle);
        let next = self.committed.checked_add(1);
        debug_assert!(next.is_some(), "FrameIndex overflow (u32::MAX frames)");
        self.committed = next.unwrap_or(u32::MAX);
        let index = FrameIndex(self.committed);
        debug_assert!(index.get() >= 1, "提交序号必须 >= 1");
        index
    }

    pub(crate) fn abort(&mut self, mut ticket: FrameTicket) {
        ticket.consumed = true;
        self.state.set(FrameState::Idle);
    }

    pub(crate) fn committed(&self) -> u32 {
        self.committed
    }
}

pub(crate) fn needs_frame(window: &Window, wake: bool) -> bool {
    wake || window.full_damage_pending
        || window.pending_damage.is_some()
        || window.scroll_slides_dirty()
        || window.a11y_binding_work()
        || window.tree.has_bind_work()
        || window.tree.has_layout_work()
        || window.tree.has_paint_work()
        || window.tree.has_effect_work()
        || window.popups.dirty().any()
        || window.popups.animating()
}

pub(crate) fn begin_frame(window: &mut Window) -> Option<FrameTicket> {
    if !window.scheduler.request_frame() {
        return None;
    }
    let ticket = window.scheduler.begin()?;
    if let Some(epoch) = window
        .renderer
        .as_ref()
        .and_then(Renderer::frame_sink)
        .map(|sink| sink.reset_epoch())
    {
        let _ = note_reset_epoch(window, epoch);
    }
    let gpu_motion = window.frame_sink().is_some_and(|sink| sink.gpu_motion());
    if window
        .composer
        .as_ref()
        .is_some_and(|composer| composer.gpu_motion() != gpu_motion)
    {
        window.composer = Some(WindowComposer::with_gpu_motion(gpu_motion));
        window.delta_builder.force_full();
        window.full_damage_pending = true;
    }
    #[cfg(feature = "test-support")]
    window.tree.reset_scanned_nodes();
    #[cfg(feature = "hud")]
    {
        window.frame_started_at = Some(std::time::Instant::now());
    }
    Some(ticket)
}

pub(crate) fn note_reset_epoch(window: &mut Window, epoch: u64) -> bool {
    if !window.resync.observe(epoch) {
        return false;
    }
    window.delta_builder.force_full();
    window.full_damage_pending = true;
    true
}

pub(crate) fn force_full_republish(window: &mut Window) {
    window.delta_builder.force_full();
    window.full_damage_pending = true;
    window.request_repaint();
}

pub(crate) fn layout_if_dirty(window: &mut Window) -> Result<Option<LayoutReport>, EngineError> {
    if !window.tree.has_layout_work() {
        return Ok(None);
    }
    window.compute_layout().map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PublishDecision {
    NoPixels,
    NoGpuWork,
    Publish(Plan),
}

pub(crate) fn publish_decision(
    window: &Window,
    report: &PaintReport,
    scroll_pending: bool,
    motion_pending: bool,
    slides_pending: bool,
) -> PublishDecision {
    if motion_pending {
        return PublishDecision::Publish(Plan::Full);
    }
    let has_pixels = report.rebuilt > 0
        || report.damage.full
        || report.damage.rects > 0
        || scroll_pending
        || slides_pending;
    if !has_pixels {
        return PublishDecision::NoPixels;
    }
    let frame = window.frame_rect();
    let renderer_surface = window.renderer.as_ref().map(Renderer::surface);
    let plan = plan(report.damage, window.damage.rects(), frame);
    #[cfg(windows)]
    let plan = surface_change_plan(plan, renderer_surface, window.surface);
    if scroll_pending || slides_pending || frame_reaches_gpu(plan, renderer_surface, window.surface)
    {
        PublishDecision::Publish(plan)
    } else {
        PublishDecision::NoGpuWork
    }
}

pub(crate) fn commit_frame(
    window: &mut Window,
    ticket: FrameTicket,
    report: PaintReport,
) -> FrameOutcome {
    debug_assert_eq!(
        report.damage.rects,
        window.damage.rects().len(),
        "damage summary and accumulator disagree"
    );
    let decision = match window.pending_publish.take() {
        Some(decision) => decision,
        None => {
            let scroll_pending = window
                .pending_delta
                .as_ref()
                .is_some_and(|delta| !delta.scroll.is_empty());
            let motion_pending = window
                .pending_delta
                .as_ref()
                .is_some_and(|delta| delta.motion.is_some());
            let slides_pending = window.pending_delta.as_ref().is_some_and(|delta| {
                delta
                    .scroll_slides
                    .as_ref()
                    .is_some_and(|slides| !slides.is_empty())
            });
            publish_decision(
                window,
                &report,
                scroll_pending,
                motion_pending,
                slides_pending,
            )
        }
    };
    match decision {
        PublishDecision::NoPixels => {
            window.scheduler.abort(ticket);
            release_unpublished(window);
            #[cfg(feature = "hud")]
            {
                window.frame_started_at = None;
                window.frame_cpu = None;
            }
            #[cfg(feature = "test-support")]
            window.record_idle();
            return FrameOutcome::Idle;
        }
        PublishDecision::NoGpuWork => {
            window.tree.settle_frame();
            window.scheduler.abort(ticket);
            release_unpublished(window);
            #[cfg(feature = "hud")]
            {
                window.frame_started_at = None;
                window.frame_cpu = None;
            }
            #[cfg(feature = "test-support")]
            window.record_idle();
            return FrameOutcome::Idle;
        }
        PublishDecision::Publish(_) => {}
    };
    #[cfg(feature = "test-support")]
    let frame = window.frame_rect();
    let index = window.scheduler.commit(ticket);
    window.tree.settle_frame();
    if let Some(mut renderer) = window.renderer.take() {
        let stats = window.submit_gpu(&mut renderer, index);
        window.renderer = Some(renderer);
        #[cfg(feature = "hud")]
        record_render_stats(window, stats);
        #[cfg(not(feature = "hud"))]
        {
            let _ = stats;
        }
    }
    window.pending_delta = None;
    release_unpublished(window);
    #[cfg(feature = "test-support")]
    {
        if window.renderer.is_none() {
            window.stats.encoded_chunks = report.encoded_chunks;
            window.stats.reused_segments = report.reused_segments;
            window.stats.uploaded_bytes = report.uploaded_bytes;
            window.stats.instances = report.instances;
            window.stats.scroll_offset_frames = report.scroll_slots;
        }
        let stats = std::mem::take(&mut window.stats);
        let record = crate::test_support::record::capture(
            &window.tree,
            &window.resolver,
            report,
            window.damage.rects(),
            frame,
            index,
            stats,
            window.tree.scanned_nodes(),
        );
        window.record = Some(record);
    }
    FrameOutcome::Committed(index)
}

fn release_unpublished(window: &mut Window) {
    window.pending_payload = None;
}

pub(crate) fn submit_gpu(
    window: &mut Window,
    renderer: &mut Renderer,
    index: FrameIndex,
) -> Option<crate::render::RenderStats> {
    let surface = window.surface;
    #[cfg(target_os = "macos")]
    renderer.set_layer_scale(surface, window.scale.factor());
    window.timings.reset(index);
    let Some(composed) = window.pending_payload.take() else {
        window.request_repaint();
        return None;
    };
    debug_assert!(
        composed.plan != Plan::Idle,
        "a committed frame with a pending payload must carry damage"
    );
    if let Plan::Partial(rects) = composed.plan {
        for rect in rects.as_slice() {
            debug_assert!(
                rect.x0 >= 0
                    && rect.x0 <= rect.x1
                    && rect.x1 <= surface.0 as i32
                    && rect.y0 >= 0
                    && rect.y0 <= rect.y1
                    && rect.y1 <= surface.1 as i32,
                "damage rect {rect:?} escapes the surface {surface:?}"
            );
        }
    }
    #[cfg(feature = "test-support")]
    {
        window.stats.encoded_chunks = composed.stats.encoded_chunks;
        window.stats.reused_segments = composed.stats.reused_segments;
        window.stats.instances =
            (composed.stats.drawn_instances + composed.stats.drawn_runs) as usize;
        window.stats.scroll_offset_frames = composed.stats.scroll_slots;
    }
    let request = FrameRequest {
        index,
        payload: composed.payload,
        plan: composed.plan,
        surface,
        scale: window.scale.factor(),
        #[cfg(target_os = "linux")]
        surface_local: window.size(),
        #[cfg(target_os = "linux")]
        buffer_scale: window.buffer_scale,
        published_at: Instant::now(),
    };
    #[cfg(any(test, feature = "test-support"))]
    let sink = renderer.frame_sink().or_else(|| window.test_frame_sink());
    #[cfg(not(any(test, feature = "test-support")))]
    let sink = renderer.frame_sink();
    if let Some(sink) = sink {
        if !sink.submit(request) {
            window.request_repaint();
        }
        renderer.note_published_surface(surface);
        return None;
    }
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    {
        #[cfg(feature = "test-support")]
        {
            window.stats.uploaded_bytes = request.payload.uploaded_bytes();
        }
        Some(perf_stage!(Submit, renderer.publish(request)))
    }
    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    {
        let _ = request;
        None
    }
}

pub(crate) fn pump_motion_frame(window: &mut Window) {
    if !window
        .composer
        .as_ref()
        .is_some_and(WindowComposer::motion_active)
    {
        return;
    }
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    let window_id = window.id();
    let Some(renderer) = window.renderer.take() else {
        return;
    };
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    let mut renderer = renderer;
    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    let renderer = renderer;
    #[cfg(any(test, feature = "test-support"))]
    let sink = renderer.frame_sink().or_else(|| window.test_frame_sink());
    #[cfg(not(any(test, feature = "test-support")))]
    let sink = renderer.frame_sink();
    let gpu_motion = sink.as_ref().is_some_and(|sink| sink.gpu_motion());
    let now = if gpu_motion {
        Instant::now()
    } else {
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        {
            next_motion_pump_instant(window)
        }
        #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
        {
            Instant::now()
        }
    };
    let Some(composer) = window.composer.as_mut() else {
        window.renderer = Some(renderer);
        return;
    };
    let Some(frame) = composer.motion_frame(now) else {
        window.renderer = Some(renderer);
        return;
    };
    let scrolls = frame.scrolls.clone();
    let scroll_revision = frame.scroll_revision;
    let request = FrameRequest::from_header(frame.header, frame.payload);
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    let (done, values, translates, scales) =
        (frame.done, frame.values, frame.translates, frame.scales);
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    let reported_scrolls = scrolls.clone();
    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    let reported_scrolls = scrolls;
    if gpu_motion {
        crate::render::motion_state::store_scroll_report(
            window.id(),
            reported_scrolls,
            scroll_revision,
        );
    }
    let submitted = match sink {
        Some(sink) => sink.submit(request),
        None => {
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            {
                let _ = renderer.publish(request);
                true
            }
            #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
            {
                let _ = request;
                false
            }
        }
    };
    window.renderer = Some(renderer);
    if !submitted {
        window.request_repaint();
    }
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    if submitted && !gpu_motion {
        let Some(composer) = window.composer.as_mut() else {
            return;
        };
        crate::render::motion_state::note_cpu_evaluations(composer.take_cpu_evaluations());
        crate::render::motion_state::store_cpu_report(
            window_id,
            crate::render::motion_state::MotionReport {
                done,
                generation: composer.motion_generation(),
                values,
                layers: smallvec::SmallVec::new(),
                translates,
                scales,
                scrolls,
                scroll_revision,
            },
        );
        crate::render::motion_state::note_motion_frame();
        if done {
            composer.set_motion(std::sync::Arc::new(
                crate::render::motion::MotionTable::default(),
            ));
            composer.set_scroll_slides(std::sync::Arc::from([]));
            crate::render::motion_state::complete_motion(window_id);
            window.motion_pump_at = None;
        }
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
fn next_motion_pump_instant(window: &mut Window) -> Instant {
    let cursor = window.motion_pump_at.get_or_insert_with(Instant::now);
    let now = *cursor;
    *cursor += MOTION_PUMP_STEP;
    now
}

#[cfg(feature = "hud")]
fn record_render_stats(window: &mut Window, stats: Option<crate::render::RenderStats>) {
    if let Some(stats) = stats {
        window.render_stats = stats;
    }
}

pub(crate) fn abort_frame(window: &mut Window, ticket: FrameTicket) {
    window.scheduler.abort(ticket);
    #[cfg(feature = "hud")]
    {
        window.frame_started_at = None;
        window.frame_cpu = None;
    }
    #[cfg(feature = "test-support")]
    window.record_idle();
}

pub(crate) fn frame(window: &mut Window) -> Result<FrameOutcome, EngineError> {
    perf_frame_begin!(window.id());
    let outcome = frame_impl(window);
    perf_frame_finish!(
        matches!(outcome.as_ref(), Ok(FrameOutcome::Committed(_))),
        Some(&mut *window)
    );
    outcome
}

fn frame_impl(window: &mut Window) -> Result<FrameOutcome, EngineError> {
    if !window.needs_frame(false) {
        #[cfg(feature = "test-support")]
        window.record_idle();
        return Ok(FrameOutcome::Idle);
    }
    debug_assert!(
        !window.tree.has_bound_nodes(),
        "Window::frame does not run style/text passes; use App::frame for bound nodes"
    );
    let Some(ticket) = window.begin_frame() else {
        return Ok(FrameOutcome::Idle);
    };
    match window.layout_if_dirty() {
        Ok(_) => {}
        Err(error) => {
            window.abort_frame(ticket);
            return Err(error);
        }
    }
    static NO_GEOMETRY: std::sync::OnceLock<crate::paint::geometry_store::GeometryStore> =
        std::sync::OnceLock::new();
    let geometry = NO_GEOMETRY.get_or_init(crate::paint::geometry_store::GeometryStore::new);
    let report = match window.paint_frame(geometry, None, None) {
        Ok(report) => report,
        Err(error) => {
            window.abort_frame(ticket);
            return Err(error);
        }
    };
    window.note_skipped_inline_images(&report.skipped_inline_images);
    Ok(window.commit_frame(ticket, report))
}

pub(crate) fn frame_index(window: &Window) -> FrameIndex {
    FrameIndex(window.scheduler.committed())
}

pub(crate) fn compute_layout(window: &mut Window) -> Result<LayoutReport, EngineError> {
    let report = window.tree.compute_layout(taffy::geometry::Size {
        width: Some(window.options.size.width.value()),
        height: Some(window.options.size.height.value()),
    })?;
    window.tree.mark_moved_a11y();
    Ok(report)
}

pub(crate) fn frame_reaches_gpu(
    plan: Plan,
    renderer_surface: Option<(u32, u32)>,
    surface: (u32, u32),
) -> bool {
    match renderer_surface {
        None => true,
        Some(published) => plan != Plan::Idle || published != surface,
    }
}

#[cfg(windows)]
pub(crate) fn surface_change_plan(
    plan: Plan,
    renderer_surface: Option<(u32, u32)>,
    surface: (u32, u32),
) -> Plan {
    if renderer_surface.is_some_and(|published| published != surface) {
        Plan::Full
    } else {
        plan
    }
}

#[cfg(test)]
mod tests {
    use smol_str::SmolStr;

    use super::FrameOutcome;
    #[cfg(feature = "test-support")]
    use super::note_reset_epoch;
    use crate::{
        app::App,
        math::{LogicalRect, LogicalSize, px},
        node::builder::NodeBuilder,
        window::{WindowId, WindowOptions},
    };

    #[test]
    fn a_committed_headless_frame_does_not_retain_its_intermediates() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut app = App::new(runtime.handle().clone());
        let window: WindowId = app.create_window(WindowOptions {
            title: SmolStr::new_static("frame-release"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        let root = app.window(window).expect("window").tree().root();
        let _ = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)))
            .build(app.window_mut(window).expect("window").tree_mut(), root)
            .expect("box");

        let outcome = app.frame(window).expect("window").expect("frame");
        assert!(
            matches!(outcome, FrameOutcome::Committed(_)),
            "headless 帧必须提交（没有渲染器时 `frame_reaches_gpu` 恒真）"
        );
        let view = app.window(window).expect("window");
        assert!(view.pending_delta.is_none(), "帧末必须释放 SceneDelta");
        assert!(view.pending_payload.is_none(), "帧末必须释放载荷");
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_renderer_rebuild_forces_the_next_frame_full() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut app = App::new(runtime.handle().clone());
        let window: WindowId = app.create_window(WindowOptions {
            title: SmolStr::new_static("resync"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        let root = app.window(window).expect("window").tree().root();
        let mut nodes = Vec::new();
        for index in 0..3 {
            let node = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(
                    px(0.0),
                    px(index as f32 * 24.0),
                    px(32.0),
                    px(20.0),
                ))
                .paint(crate::paint::style::PaintSpec {
                    background: crate::paint::color::Color::WHITE,
                    ..crate::paint::style::PaintSpec::default()
                })
                .build(app.window_mut(window).expect("window").tree_mut(), root)
                .expect("box");
            nodes.push(node);
        }
        let _ = app.frame(window).expect("window").expect("full frame");
        let view = app.window(window).expect("window");
        assert_eq!(
            view.record().expect("record").stats.encoded_chunks,
            3,
            "首帧必须全量编码"
        );
        let _ = app
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(nodes[0]);
        let _ = app
            .frame(window)
            .expect("window")
            .expect("incremental frame");
        let view = app.window(window).expect("window");
        assert_eq!(
            view.record().expect("record").stats.encoded_chunks,
            1,
            "前置条件：稳态帧是增量（只重编码 1 条 chunk）"
        );
        let view = app.window_mut(window).expect("window");
        assert!(
            !note_reset_epoch(view, 1),
            "首次观察只记录代际（首帧本来就整帧发布）"
        );
        assert!(note_reset_epoch(view, 2), "代际变化必须强制整帧重发");
        let outcome = app.frame(window).expect("window").expect("resync frame");
        assert!(
            matches!(outcome, FrameOutcome::Committed(_)),
            "整帧重发必须真的提交"
        );
        let view = app.window(window).expect("window");
        let record = view.record().expect("record");
        assert!(
            record.damage_full,
            "重建后的第一帧必须是 Plan::Full（持久目标也是新的）"
        );
        assert_eq!(
            record.stats.encoded_chunks, 3,
            "重建后的第一帧必须重编码全部 chunk（只发变化 chunk ⇒ 镜像里其余段是 0）"
        );
        let _ = app
            .window_mut(window)
            .expect("window")
            .tree_mut()
            .mark_paint(nodes[1]);
        let _ = app
            .frame(window)
            .expect("window")
            .expect("incremental frame");
        let view = app.window(window).expect("window");
        assert_eq!(
            view.record().expect("record").stats.encoded_chunks,
            1,
            "整帧重发只发生一次，之后回到增量"
        );
    }

    #[cfg(feature = "hud")]
    #[test]
    fn a_threaded_commit_keeps_the_last_completed_draw_stats() {
        use crate::render::RenderStats;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut app = App::new(runtime.handle().clone());
        let window: WindowId = app.create_window(WindowOptions {
            title: SmolStr::new_static("render-stats"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        let view = app.window_mut(window).expect("window");
        super::record_render_stats(
            view,
            Some(RenderStats {
                draw_calls: 7,
                instances: 9,
                ..Default::default()
            }),
        );
        super::record_render_stats(view, None);
        let metrics = view.debug_hud_metrics();
        assert_eq!((metrics.draw_calls, metrics.instances), (7, 9));

        super::record_render_stats(
            view,
            Some(RenderStats {
                draw_calls: 3,
                instances: 4,
                ..Default::default()
            }),
        );
        let metrics = view.debug_hud_metrics();
        assert_eq!((metrics.draw_calls, metrics.instances), (3, 4));
    }

    #[cfg(all(windows, feature = "test-support"))]
    mod paint_plan_tests {
        use std::sync::{Arc, Mutex, PoisonError};

        use crate::{
            math::{LogicalRect, px},
            node::builder::NodeBuilder,
            paint::{color::Color, style::PaintSpec},
            render::{
                compositor::{DamageRects, Plan},
                frame::{FrameRequest, FrameSink},
            },
            test_support::app::TestApp,
        };

        #[derive(Default)]
        struct PlanSink {
            plans: Mutex<Vec<Plan>>,
        }

        impl PlanSink {
            fn plans(&self) -> Vec<Plan> {
                self.plans
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            }
        }

        impl FrameSink for PlanSink {
            fn submit(&self, request: FrameRequest) -> bool {
                self.plans
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(request.plan);
                true
            }
        }

        fn covers(rects: &DamageRects, target: crate::math::DeviceRect) -> bool {
            rects.as_slice().iter().any(|rect| {
                rect.x0 <= target.x0
                    && rect.y0 <= target.y0
                    && rect.x1 >= target.x1
                    && rect.y1 >= target.y1
            })
        }

        #[test]
        fn a_paint_frame_submits_its_paint_damage_plan() {
            let _guard = crate::render::windows::device::gpu_test_lock();
            let mut app = TestApp::new();
            let window = app.window_id();
            app.app_mut()
                .window_mut(window)
                .expect("window")
                .enable_offscreen_renderer()
                .expect("offscreen renderer");
            let sink = Arc::new(PlanSink::default());
            app.app_mut()
                .window_mut(window)
                .expect("window")
                .attach_frame_sink(sink.clone());
            let root = app.app().window(window).expect("window").tree().root();
            let node = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(10.0), px(10.0), px(40.0), px(30.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(
                    app.app_mut().window_mut(window).expect("window").tree_mut(),
                    root,
                )
                .expect("node");
            let first = app.drain().expect("first frame").clone();
            assert!(first.rendered, "首帧必须提交");
            let first_plan = *sink.plans().last().expect("首帧必须提交到 sink");
            assert!(
                !matches!(first_plan, Plan::Idle),
                "首帧不得以 Idle plan 提交：{first_plan:?}"
            );

            assert!(
                app.app_mut()
                    .request_node_repaint(window, node)
                    .expect("node exists"),
                "可见节点必须接受重绘请求"
            );
            let second = app.drain().expect("paint frame").clone();
            assert!(second.rendered, "普通 paint 帧必须提交");
            let plans = sink.plans();
            let plan = *plans.last().expect("paint frame was submitted");
            let Plan::Partial(rects) = plan else {
                panic!("普通 paint 帧的提交 plan 必须是局部 damage，而不是 Idle：{plan:?}");
            };
            assert!(
                !second.damage.is_empty(),
                "普通 paint 帧必须有 paint damage"
            );
            for rect in &second.damage {
                assert!(
                    covers(&rects, *rect),
                    "提交 plan 必须覆盖本帧 paint damage {rect:?}：{rects:?}"
                );
            }

            app.invalidate_all_chunks();
            let third = app.drain().expect("full frame").clone();
            assert!(third.rendered, "force_full 帧必须提交");
            assert!(third.damage_full, "force_full 帧必须报告整帧 damage");
            assert_eq!(
                sink.plans().last().copied(),
                Some(Plan::Full),
                "force_full 帧必须是 Full"
            );
        }
    }
}
