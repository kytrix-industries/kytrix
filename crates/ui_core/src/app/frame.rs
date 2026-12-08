use std::time::Instant;

use super::App;
#[cfg(feature = "hud")]
use crate::debug_hud;
#[cfg(feature = "test-support")]
use crate::test_support::record::FrameStats;
use crate::{
    error::EngineError,
    window::{FrameOutcome, FrameTicket, Window, WindowId},
};
pub(crate) fn take_wake_request(app: &mut App) -> bool {
    let requested = app.wake_requested;
    app.wake_requested = false;
    requested
}

pub(crate) fn request_frame(app: &mut App) {
    app.wake_requested = true;
    app.dispatcher.wake();
}

pub(crate) fn frame(
    app: &mut App,
    window: WindowId,
    frame_time: Option<Instant>,
) -> Option<Result<FrameOutcome, EngineError>> {
    app.frame_time = frame_time.unwrap_or(app.clock);
    app.text_runtime.begin_frame();
    app.text_runtime.atlas_fanout = 0;
    let in_screen: ahash::HashSet<crate::paint::atlas::AtlasPageKey> = app
        .window_set
        .windows
        .values()
        .filter_map(|target| target.published_scene())
        .flat_map(|scene| scene.atlas_pages().iter().copied())
        .collect();
    app.text_runtime.plan_atlas_frame_boundary(&in_screen);
    if app.text_runtime.atlas_boundary.evicted.is_some() {
        app.repaint_text_if_atlas_changed();
        app.wake();
    }
    if let Some(error) = app
        .window_set
        .windows
        .get_mut(&window)
        .and_then(Window::take_resource_error)
    {
        return Some(Err(error));
    }
    let target = app.window_set.windows.get(&window)?;
    if !target.renderer_ready() {
        return Some(Ok(FrameOutcome::Idle));
    }
    perf_frame_begin!(window);
    let outcome = frame_impl(app, window);

    let committed = matches!(
        outcome.as_ref(),
        Some(Ok(crate::window::FrameOutcome::Committed(_)))
    );

    if !committed && let Some(target) = app.window_set.windows.get_mut(&window) {
        target.pump_scene_frame(app.clock);
    }
    #[cfg(feature = "perf-probe")]
    {
        let committed = matches!(outcome.as_ref(), Some(Ok(FrameOutcome::Committed(_))));
        let profile = crate::perf::finish(committed, app.window(window));
        if let Some(mut profile) = profile {
            let sample = crate::perf::atlas_sample_due(
                app.text_runtime.glyph_atlas.atlas_epoch(),
                app.text_runtime.glyph_atlas.color_atlas_epoch(),
            )
            .then(|| app.text_runtime.glyph_atlas.snapshot());
            crate::perf::attach_atlas(&mut profile, sample.as_ref());
            let bumps = app
                .text_runtime
                .glyph_atlas
                .epoch_bumps()
                .wrapping_sub(app.text_runtime.atlas_epoch_bumps_seen);
            app.text_runtime.atlas_epoch_bumps_seen = app.text_runtime.glyph_atlas.epoch_bumps();
            profile.atlas_fanout =
                Some(u32::try_from(app.text_runtime.atlas_fanout).unwrap_or(u32::MAX));
            profile.atlas_epoch_bumps = Some(bumps);
            if let Some(target) = app.window_mut(window) {
                profile.resubmitted_chunks = Some(target.take_resubmitted_chunks());
                target.install_frame_profile(profile, committed);
            }
        }
    }
    outcome
}

fn frame_impl(app: &mut App, window: WindowId) -> Option<Result<FrameOutcome, EngineError>> {
    let frame_started = Instant::now();
    #[cfg(feature = "perf-probe")]
    let mut perf_cursor = frame_started;
    super::timer::run_due(app);
    let ui_handoff = app
        .animation_state
        .animations
        .iter()
        .any(|slot| slot.handoff.is_some());
    let frame_time = app.frame_time;
    if ui_handoff {
        super::animation::sync_handoff_completions(app, window, frame_time);
        super::animation::catch_up_handoffs_on_scale_change(app, window);
        super::animation::refresh_handoff_motion(app, window);
        super::animation::sync_motion_visual(app, window);
    }
    super::scroll::advance_momentum(app, window, app.clock);
    super::animation::dispatch_completions(app);
    if !app.window_set.windows.contains_key(&window) {
        return None;
    }
    app.poll_resources();
    app.input_state.events.trim();
    #[cfg(feature = "hud")]
    app.prepare_debug_hud(window);
    app.normalize_scroll_offsets(window);
    crate::focus::repair::repair(app, window);
    let wake = app.take_wake_request();
    #[cfg(feature = "perf-probe")]
    let animating = app.animations_running(window);
    app.tick_animations(window);
    #[cfg(feature = "perf-probe")]
    if animating {
        crate::perf::note_animation_tick(app.frame_time);
    }
    let popup_tick = crate::popup::animation::tick(app, window, frame_time);
    note_popup_frame_work(app, window, popup_tick);
    let (has_text, has_canvas) =
        app.window_set
            .windows
            .get(&window)
            .map_or((false, false), |target| {
                let tree = target.tree();
                (
                    !tree.text_nodes().is_empty(),
                    !tree.canvas_nodes().is_empty() || !target.canvas_text().is_empty(),
                )
            });
    if has_text || has_canvas {
        perf_stage!(Text, {
            perf_guard!(TextFanout);
            app.repaint_text_if_atlas_changed()
        });
    }
    let needs_frame = app
        .window_set
        .windows
        .get(&window)
        .is_some_and(|candidate| candidate.needs_frame(wake));
    if !needs_frame {
        if let Some(target) = app.window_set.windows.get_mut(&window) {
            let _ = target.take_input_frame_pending();
        }
        note_idle_cpu(app, window, frame_started.elapsed());
        app.record_idle(window);
        return Some(Ok(FrameOutcome::Idle));
    }
    let input_pending = app
        .window_set
        .windows
        .get_mut(&window)
        .is_some_and(Window::take_input_frame_pending);
    let Some(ticket) = app
        .window_set
        .windows
        .get_mut(&window)
        .and_then(Window::begin_frame)
    else {
        if input_pending && let Some(target) = app.window_set.windows.get_mut(&window) {
            target.note_input_frame_pending();
        }
        return Some(Ok(FrameOutcome::Idle));
    };
    perf_mark!(Pre, perf_cursor);
    let Some(mut styles) = perf_stage!(Styles, app.refresh_styles(window)) else {
        app.abort_frame(window, ticket);
        return None;
    };
    if perf_stage!(Focus, crate::focus::repair::pass_focus(app, window)) {
        let Some(extra) = perf_stage!(Styles, app.refresh_styles(window)) else {
            app.abort_frame(window, ticket);
            return None;
        };
        merge_style_report(&mut styles, extra);
    }
    #[cfg(feature = "hud")]
    app.apply_debug_hud(window);
    perf_stage!(Styles, super::inherit::resolve(app, window));
    if perf_stage!(
        A11y,
        app.window_set
            .windows
            .get(&window)
            .is_some_and(Window::a11y_only_frame)
    ) && !crate::text_edit::reveal_pending(app, window)
    {
        #[cfg(feature = "perf-probe")]
        crate::perf::note_idle_reason(crate::perf::IdleReason::A11y);
        crate::text_edit::sync_ime_cursor_area(app, window);
        app.abort_frame(window, ticket);
        #[cfg(feature = "test-support")]
        if let Some(target) = app.window_set.windows.get_mut(&window) {
            target.record_a11y_only_frame();
        }
        if app
            .window_set
            .windows
            .get(&window)
            .is_some_and(|target| target.canvas_text_pending_frames() > 0)
        {
            app.wake();
        }
        return Some(Ok(FrameOutcome::Idle));
    }
    let text = if has_text {
        perf_guard!(TextShape);
        match perf_stage!(Text, app.refresh_text(window)) {
            Some(Ok(report)) => report,
            Some(Err(error)) => {
                app.abort_frame(window, ticket);
                return Some(Err(error));
            }
            None => {
                app.abort_frame(window, ticket);
                return None;
            }
        }
    } else {
        crate::text::TextPassReport::default()
    };
    app.refresh_images(window);
    let mut layout = match perf_stage!(
        Layout,
        app.window_set
            .windows
            .get_mut(&window)
            .map(Window::layout_if_dirty)
    ) {
        Some(Ok(report)) => report,
        Some(Err(error)) => {
            app.abort_frame(window, ticket);
            return Some(Err(error));
        }
        None => {
            app.abort_frame(window, ticket);
            return None;
        }
    };
    app.prepare_image_variants(window);
    let mut text_layout = if has_text {
        perf_guard!(TextRegen);
        match perf_stage!(Text, app.layout_text(window)) {
            Some(Ok(report)) => report,
            Some(Err(error)) => {
                app.abort_frame(window, ticket);
                return Some(Err(error));
            }
            None => {
                app.abort_frame(window, ticket);
                return None;
            }
        }
    } else {
        crate::text::TextLayoutReport::default()
    };
    perf_stage!(Layout, app.rewindow_virtuals(window));
    let clamped = perf_stage!(Layout, app.clamp_scroll_offsets(window));
    if clamped {
        app.wake();
    }
    if layout.is_some() {
        let marked = app.window_set.windows.get_mut(&window).map_or(0, |target| {
            target.tree_mut().mark_canvas_binds_on_bounds_change()
        });
        if marked > 0 {
            match perf_stage!(Styles, app.refresh_styles(window)) {
                Some(extra) => merge_style_report(&mut styles, extra),
                None => {
                    app.abort_frame(window, ticket);
                    return None;
                }
            }
        }
    }
    let resolution = if has_canvas {
        match perf_stage!(Text, app.resolve_canvas_text(window)) {
            Some(Ok(report)) => report,
            Some(Err(error)) => {
                app.abort_frame(window, ticket);
                return Some(Err(error));
            }
            None => {
                app.abort_frame(window, ticket);
                return None;
            }
        }
    } else {
        super::canvas_text::CanvasTextReport::default()
    };
    if resolution.pending {
        app.wake();
    }
    let placement = match perf_stage!(
        Settle,
        crate::popup::place::place(app, window, layout.is_some())
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            app.abort_frame(window, ticket);
            return Some(Err(error));
        }
    };
    let placement = match placement {
        Some(placement) => placement,
        None => crate::popup::PlacementOutcome {
            layout: None,
            text_layout: None,
        },
    };
    merge_layout_report(&mut layout, placement.layout);
    merge_text_layout_report(&mut text_layout, placement.text_layout);
    #[cfg(feature = "perf-probe")]
    crate::perf::note_text_work(
        text.shaped,
        text_layout.laid,
        text_layout.reused,
        text_layout.rasterized,
    );
    if styles.text_changed > 0
        || text.shaped > 0
        || text_layout.reruns > 0
        || text_layout.rasterized > 0
    {
        perf_class!(Text);
    }
    perf_stage!(Layout, crate::focus::reveal::flush_pending(app, window));
    if has_text {
        perf_stage!(Layout, {
            crate::text_edit::ensure_visible(app, window);
            crate::text_edit::sync_blink(app, window);
            crate::text_edit::sync_ime_cursor_area(app, window);
        });
    }
    perf_stage!(Text, {
        perf_guard!(TextUpload);
        app.upload_atlas_pages()
    });
    let painted = {
        let App {
            window_set,
            geometry,
            text_runtime,
            resources,
            ..
        } = app;
        let windows = &mut window_set.windows;
        let glyph_atlas = &mut text_runtime.glyph_atlas;
        let atlases = crate::window::canvas_text::GlyphAtlases {
            mono_epoch: glyph_atlas.atlas_epoch(),
            color_epoch: glyph_atlas.color_atlas_epoch(),
        };
        windows
            .get_mut(&window)
            .map(|target| target.paint_frame(geometry, Some(atlases), Some(&*resources)))
    };
    let mut paint = match painted {
        Some(Ok(report)) => report,
        Some(Err(error)) => {
            app.abort_frame(window, ticket);
            return Some(Err(error));
        }
        None => {
            app.abort_frame(window, ticket);
            return None;
        }
    };
    #[cfg(feature = "test-support")]
    {
        let Some(target) = app.window_set.windows.get(&window) else {
            app.abort_frame(window, ticket);
            return None;
        };
        let stats = FrameStats {
            styles,
            text: Some(text),
            text_layout: Some(text_layout),
            layout,
            painted_chunks: paint.rebuilt,
            primitives: target.scene().primitive_count(),
            popup_opening: popup_tick.opening,
            popup_closing: popup_tick.closing,
            popup_animation_records: popup_tick.records,
            frame_cpu: Some(frame_started.elapsed()),
            a11y_only_frames: target.a11y_only_frames(),
        };
        let Some(target) = app.window_set.windows.get_mut(&window) else {
            app.abort_frame(window, ticket);
            return None;
        };
        target.set_frame_stats(stats);
    }
    #[cfg(not(feature = "test-support"))]
    {
        let _ = (&styles, &text, &text_layout, &layout, popup_tick);
    }
    let Some(target) = app.window_set.windows.get_mut(&window) else {
        app.abort_frame(window, ticket);
        return None;
    };
    let stale_text = core::mem::take(&mut paint.stale_text);
    let unresolved_canvas_text = paint.unresolved_canvas_text;
    if !paint.skipped_inline_images.is_empty() {
        app.text_runtime.text.push_diagnostics(
            paint
                .skipped_inline_images
                .iter()
                .map(|id| crate::text::TextDiagnostic::InlineBoxImageMissing { id: *id })
                .collect(),
        );
    }
    let outcome = perf_stage!(Commit, target.commit_frame(ticket, paint));
    #[cfg(feature = "perf-probe")]
    let trailing_started = Instant::now();
    #[cfg(feature = "hud")]
    if matches!(outcome, FrameOutcome::Committed(_))
        && let Some(state) = app.debug_hud.get_mut(&window)
    {
        debug_hud::finish_frame(state);
    }
    if !stale_text.is_empty() {
        let requested = {
            let target = app.window_set.windows.get_mut(&window)?;
            let tree = target.tree_mut();
            let mut requested = false;
            for node in stale_text {
                requested |= tree.invalidate_text_line(node);
            }
            requested
        };
        if requested {
            app.wake();
        }
    }
    if unresolved_canvas_text > 0 {
        app.text_runtime.text.push_diagnostics(vec![
            crate::text::TextDiagnostic::CanvasTextUnresolved {
                recipes: unresolved_canvas_text,
            },
        ]);
        let follow_up = app
            .window_set
            .windows
            .get_mut(&window)
            .is_some_and(Window::note_canvas_text_skip);
        if follow_up {
            app.wake();
        }
    } else if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.reset_canvas_text_skip();
    }
    let glyph_pages = app.text_runtime.glyph_atlas.page_count();
    let glyph_spec = (glyph_pages > 0).then(|| crate::render::AtlasArraySpec {
        page: app.text_runtime.glyph_atlas.page_extent(),
        layers: u32::from(glyph_pages),
    });
    let color_glyph_spec = (app.text_runtime.glyph_atlas.color_page_count() > 0
        && app.text_runtime.glyph_atlas.has_color_records())
    .then(|| crate::render::AtlasArraySpec {
        page: app.text_runtime.glyph_atlas.color_page_extent(),
        layers: u32::from(app.text_runtime.glyph_atlas.color_page_count()),
    });
    let image_pages = app.resources.page_count();
    let image_spec = (image_pages > 0).then(|| crate::render::AtlasArraySpec {
        page: app.resources.page_extent(),
        layers: u32::try_from(image_pages).expect("image atlas page count fits u32"),
    });
    let glyph_content: Option<Vec<u64>> = glyph_spec.map(|spec| {
        (0..spec.layers as u16)
            .map(|layer| {
                app.text_runtime
                    .glyph_atlas
                    .device_page(crate::paint::atlas::AtlasKind::Glyph, layer)
                    .map_or(0, |page| page.content_epoch)
            })
            .collect()
    });
    let color_glyph_content: Option<Vec<u64>> = color_glyph_spec.map(|spec| {
        (0..spec.layers as u16)
            .map(|layer| {
                app.text_runtime
                    .glyph_atlas
                    .device_page(crate::paint::atlas::AtlasKind::ColorGlyph, layer)
                    .map_or(0, |page| page.content_epoch)
            })
            .collect()
    });
    let deferred = app.window_set.windows.get(&window).is_some_and(|target| {
        use crate::paint::atlas::AtlasKind;
        target.has_renderer()
            && (target.atlas_rects_pending()
                || glyph_spec.is_some_and(|spec| {
                    !target.atlas_page_matches(AtlasKind::Glyph, spec)
                        || (0..spec.layers as u16).any(|layer| {
                            target.glyph_layer_needs_upload(
                                AtlasKind::Glyph,
                                layer,
                                glyph_content
                                    .as_ref()
                                    .and_then(|content| content.get(usize::from(layer)))
                                    .copied()
                                    .unwrap_or(0),
                            )
                        })
                })
                || color_glyph_spec.is_some_and(|spec| {
                    !target.atlas_page_matches(AtlasKind::ColorGlyph, spec)
                        || (0..spec.layers as u16).any(|layer| {
                            target.glyph_layer_needs_upload(
                                AtlasKind::ColorGlyph,
                                layer,
                                color_glyph_content
                                    .as_ref()
                                    .and_then(|content| content.get(usize::from(layer)))
                                    .copied()
                                    .unwrap_or(0),
                            )
                        })
                })
                || image_spec.is_some_and(|spec| {
                    !target.atlas_page_matches(AtlasKind::Image, spec)
                        || (0..spec.layers as u16).any(|layer| !target.image_layer_received(layer))
                }))
    });
    if deferred {
        let retry = app
            .window_set
            .windows
            .get_mut(&window)
            .is_some_and(Window::note_atlas_deferral);
        if retry {
            if let Some(target) = app.window_set.windows.get_mut(&window) {
                target.request_full_repaint();
            }
            app.dispatcher.wake();
        }
    } else if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.reset_atlas_deferrals();
    }
    #[cfg(feature = "perf-probe")]
    crate::perf::note_stage(crate::perf::Segment::Trailing, trailing_started);
    Some(Ok(outcome))
}

fn merge_style_report(
    target: &mut crate::app::StylePassReport,
    extra: crate::app::StylePassReport,
) {
    target.evaluated += extra.evaluated;
    target.text_evaluated += extra.text_evaluated;
    target.text_changed += extra.text_changed;
    target.layout_dirty |= extra.layout_dirty;
    target.paint_dirty |= extra.paint_dirty;
    target.wake_requested = extra.wake_requested;
    target.follow_up |= extra.follow_up;
    target.canvas_evaluated += extra.canvas_evaluated;
}

fn merge_layout_report(
    target: &mut Option<crate::layout::LayoutReport>,
    extra: Option<crate::layout::LayoutReport>,
) {
    let Some(extra) = extra else {
        return;
    };
    match target {
        Some(target) => {
            target.laid_out += extra.laid_out;
            target.moved += extra.moved;
            target.cache_hits += extra.cache_hits;
            target.cache_misses += extra.cache_misses;
            target.bounds_updated += extra.bounds_updated;
        }
        None => *target = Some(extra),
    }
}

fn merge_text_layout_report(
    target: &mut crate::text::TextLayoutReport,
    extra: Option<crate::text::TextLayoutReport>,
) {
    let Some(extra) = extra else {
        return;
    };
    target.laid += extra.laid;
    target.reused += extra.reused;
    target.reruns += extra.reruns;
    target.rasterized += extra.rasterized;
    target.tiles_reused += extra.tiles_reused;
    target.atlas_rebuilds += extra.atlas_rebuilds;
    target.atlas_evictions += extra.atlas_evictions;
    target.skipped_glyphs += extra.skipped_glyphs;
    target.skipped_color_glyphs += extra.skipped_color_glyphs;
}

pub(crate) fn abort_frame(app: &mut App, window: WindowId, ticket: FrameTicket) {
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.abort_frame(ticket);
    }
}

pub(crate) fn record_idle(app: &mut App, window: WindowId) {
    #[cfg(feature = "test-support")]
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.record_idle();
    }
    #[cfg(not(feature = "test-support"))]
    let _ = (app, window);
}

fn note_idle_cpu(app: &mut App, window: WindowId, cpu: std::time::Duration) {
    #[cfg(feature = "test-support")]
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.set_frame_cpu(cpu);
    }
    #[cfg(not(feature = "test-support"))]
    let _ = (app, window, cpu);
}

fn note_popup_frame_work(
    app: &mut App,
    window: WindowId,
    tick: crate::popup::animation::PopupAnimationTick,
) {
    #[cfg(feature = "test-support")]
    if let Some(target) = app.window_set.windows.get_mut(&window) {
        target.set_popup_frame_work(tick);
    }
    #[cfg(not(feature = "test-support"))]
    let _ = (app, window, tick);
}

#[cfg(all(test, feature = "perf-probe"))]
mod perf_tests {
    use crate::{
        app::App,
        math::{LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{color::Color, style::PaintSpec},
        perf::FrameClass,
        window::{FrameOutcome, WindowId, WindowOptions},
    };

    fn app_with_node() -> (App, WindowId, NodeId) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("frame profile"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            ..WindowOptions::default()
        });
        let root = app.window(window).expect("窗口存在").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(app.window_mut(window).expect("窗口存在").tree_mut(), root)
            .expect("节点");
        (app, window, node)
    }

    #[test]
    fn a_committed_frame_stores_a_profile_for_its_window() {
        let (mut app, window, _) = app_with_node();
        let outcome = app.frame(window).expect("窗口存在").expect("帧成功");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        let profile = *app
            .window(window)
            .expect("窗口存在")
            .frame_profile()
            .expect("profile");
        assert_eq!(profile.window, window.to_bits());
        assert_eq!(profile.frame_class, FrameClass::Full);
        assert!(profile.total_ns > 0);
        assert!(profile.paint_ns > 0);
        assert!(profile.atlas.is_some());
    }

    #[test]
    fn an_idle_frame_stores_an_idle_profile() {
        let (mut app, window, _) = app_with_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let outcome = app.frame(window).expect("窗口存在").expect("空闲帧");
        assert!(matches!(outcome, FrameOutcome::Idle));
        let profile = *app
            .window(window)
            .expect("窗口存在")
            .frame_profile()
            .expect("profile");
        assert_eq!(profile.frame_class, FrameClass::Idle);
        assert!(profile.gpu_ns.is_none());
    }

    #[test]
    fn a_paint_only_frame_is_classified_incremental() {
        let (mut app, window, node) = app_with_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        assert!(
            app.request_node_repaint(window, node).expect("节点存在"),
            "可见节点必须接受重绘请求"
        );
        let outcome = app.frame(window).expect("窗口存在").expect("增量帧");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        let profile = *app
            .window(window)
            .expect("窗口存在")
            .frame_profile()
            .expect("profile");
        assert_eq!(profile.frame_class, FrameClass::Incremental);
        assert!(profile.paint_ns > 0);
    }

    #[test]
    fn the_first_visible_popup_frame_builds_its_layer_as_a_structural_frame() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("popup layer upgrade"),
            size: LogicalSize::new(px(640.0), px(480.0)),
            ..WindowOptions::default()
        });
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let mut spec = crate::popup::PopupSpec::new(
            crate::popup::Anchor::WindowRect(LogicalRect::new(
                px(100.0),
                px(100.0),
                px(60.0),
                px(20.0),
            )),
            crate::popup::PlacementSpec::default(),
        );
        spec.animation = crate::popup::PopupAnimation::FadeScale;
        spec.focus = crate::popup::FocusPolicy::None;
        app.open_popup(
            window,
            spec,
            |app, window, node| {
                let tree = app.window_mut(window).expect("窗口存在").tree_mut();
                NodeBuilder::boxed()
                    .style(
                        crate::paint::style_builder::StyleBuilder::new()
                            .size(px(120.0), px(80.0))
                            .build(),
                    )
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, node)?;
                Ok(())
            },
            None,
        )
        .expect("popup");
        app.advance_clock(std::time::Duration::from_millis(1));
        let full_frames = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .paint_counters()
            .full_frames;
        let outcome = app.frame(window).expect("窗口存在").expect("首可见帧");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        let target = app.window(window).expect("窗口存在");
        let profile = *target.frame_profile().expect("profile");
        assert_eq!(
            profile.frame_class,
            FrameClass::Structural,
            "首可见帧建层必须归入结构变化，而不是整帧"
        );
        assert_eq!(
            target.tree().paint_counters().full_frames,
            full_frames,
            "首可见帧不得整帧重绘"
        );
        let node = app
            .popup_stack(window)
            .expect("stack")
            .entries
            .last()
            .expect("entry")
            .node;
        assert!(
            target.tree().layer_scale(node).is_some(),
            "首可见帧必须建立合成槽位"
        );
        assert!(
            !target.tree().layers().is_empty(),
            "首可见帧必须把合成层写进层表"
        );
    }
}
