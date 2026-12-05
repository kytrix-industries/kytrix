use smallvec::SmallVec;

use super::Window;
#[cfg(feature = "test-support")]
use crate::paint::instance::InstanceBuffer;
#[cfg(feature = "test-support")]
use crate::render::compose::ComposeStats;
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use crate::render::delta::{FrameHeader, SceneDelta};
#[cfg(feature = "test-support")]
use crate::test_support::record::{DeltaRecord, PaintLog};
use crate::{
    error::EngineError,
    focus::visible::FocusPaint,
    math::{LogicalPx, LogicalRect, physical_px},
    node::id::NodeId,
    paint::{
        pass::{PaintPass, PaintReport},
        scene::{ChunkId, ChunkStore},
    },
};

pub(crate) fn paint_frame(
    window: &mut Window,
    geometry: &crate::paint::geometry_store::GeometryStore,
    atlases: Option<crate::window::canvas_text::GlyphAtlases>,
    resources: Option<&crate::resources::ResourceCache>,
) -> Result<PaintReport, EngineError> {
    #[cfg(feature = "perf-probe")]
    let mut perf_paint_cursor = std::time::Instant::now();

    window.tree.reset_paint_visited();
    window.tree.chunks.begin_frame();
    let mut removed: Vec<ChunkId> = Vec::new();
    for chunk in window.tree.drain_removed_chunks() {
        removed.push(chunk);
    }
    let scale = window.scale;
    let frame = window.frame_rect();
    window.damage.reset(scale);
    if window.tree.take_geometry_damage_escalation() {
        window.full_damage_pending = true;
    }
    let has_damage = window.full_damage_pending || window.pending_damage.is_some();
    let scroll_damage_pending = window.pending_damage.is_some();
    let full_damage = window.full_damage_pending;
    if window.full_damage_pending {
        window.damage.push_full();
        window.full_damage_pending = false;
    }
    if let Some(pending) = window.pending_damage.take() {
        window.damage.push_logical(pending, physical_px(1.0), None);
    }
    if !has_damage
        && !window.needs_node_repaint()
        && removed.is_empty()
        && !window.scroll_slides_dirty()
    {
        return Ok(PaintReport {
            rebuilt: 0,
            damage: crate::render::damage::DamageSummary::default(),
            order_rebuilt: false,
            stale_text: smallvec::SmallVec::new(),
            unresolved_canvas_text: 0,
            skipped_inline_images: smallvec::SmallVec::new(),
            #[cfg(feature = "test-support")]
            instances: 0,
            #[cfg(feature = "test-support")]
            encoded_chunks: 0,
            #[cfg(feature = "test-support")]
            reused_segments: 0,
            #[cfg(feature = "test-support")]
            uploaded_bytes: 0,
            #[cfg(feature = "test-support")]
            geometry_encoded_chunks: 0,
            #[cfg(feature = "test-support")]
            geometry_uploaded_bytes: 0,
            #[cfg(feature = "test-support")]
            scroll_slots: 0,
            #[cfg(feature = "test-support")]
            log: crate::test_support::record::PaintLog::default(),
            #[cfg(feature = "test-support")]
            delta: DeltaRecord::default(),
        });
    }
    let force_full = window.tree.take_force_full_paint();
    let structure_changed = window.tree.structure_changed();
    let order_dirty = window.tree.take_order_dirty();
    let registry_changed = window.tree.scroll_registry_changed();
    let first_paint = window.tree.paint_counters().full_frames == 0;
    let epoch_full = force_full || registry_changed || first_paint;
    let handoff_repaint = nested_handoff_repaint(window);
    let report = if !full_damage
        && !handoff_repaint
        && removed.is_empty()
        && !epoch_full
        && !structure_changed
        && !window.needs_node_repaint()
        && !window.tree.has_effect_work()
        && window.scroll_slots.len() > 1
    {
        refresh_scroll_offsets(window)
    } else {
        None
    };
    let mut full_paint = full_damage || epoch_full || handoff_repaint;
    let report = match report {
        Some(damage) => {
            window.tree.note_paint_frame(false, 0);
            PaintReport {
                rebuilt: 0,
                damage,
                order_rebuilt: false,
                stale_text: smallvec::SmallVec::new(),
                unresolved_canvas_text: 0,
                skipped_inline_images: smallvec::SmallVec::new(),
                #[cfg(feature = "test-support")]
                instances: 0,
                #[cfg(feature = "test-support")]
                encoded_chunks: 0,
                #[cfg(feature = "test-support")]
                reused_segments: 0,
                #[cfg(feature = "test-support")]
                uploaded_bytes: 0,
                #[cfg(feature = "test-support")]
                geometry_encoded_chunks: 0,
                #[cfg(feature = "test-support")]
                geometry_uploaded_bytes: 0,
                #[cfg(feature = "test-support")]
                scroll_slots: 0,
                #[cfg(feature = "test-support")]
                log: crate::test_support::record::PaintLog::default(),
                #[cfg(feature = "test-support")]
                delta: DeltaRecord::default(),
            }
        }
        None => {
            let mut full = full_paint;
            if !full && scroll_damage_pending && !sync_scroll_offsets(window) {
                full = true;
            }
            let dirty = window.tree.take_paint_work();
            let effect_work = window.tree.take_effect_work();
            let focus = FocusPaint {
                target: window.paint_target(),
                visible: window.is_active() && window.focus_record().visible(),
            };
            let canvas_text = &window.canvas_text;
            let mut pass = PaintPass {
                tree: &mut window.tree,
                geometry,
                damage: &mut window.damage,
                scale,
                frame,
                removed_chunks: &mut removed,
                focus,
                atlases,
                resources,
                canvas_text,
                scroll_slots: &mut window.scroll_slots,
                scroll_slot_nodes: &mut window.scroll_slot_nodes,
                effect_work: &effect_work,
                #[cfg(feature = "test-support")]
                log: PaintLog::default(),
            };
            let paint_report = {
                perf_mark!(PaintPrologue, perf_paint_cursor);
                perf_guard!(Paint);
                if full {
                    pass.run()?
                } else {
                    pass.run_incremental(&dirty)?
                }
            };
            window.tree.recycle(effect_work);
            window.tree.recycle(dirty);
            full_paint = full;
            paint_report
        }
    };
    #[cfg(any(test, feature = "test-support"))]
    let mut report = report;
    #[cfg(not(any(test, feature = "test-support", feature = "perf-probe")))]
    let report = report;
    if full_paint {
        perf_class!(Full);
    } else if report.order_rebuilt || structure_changed || order_dirty || !removed.is_empty() {
        perf_class!(Structural);
    }
    let palette = window.tree.chains_mut().take_palette();
    let layers = window.tree.layers_mut().snapshot();
    let motion = window.take_motion();
    let scroll_slides = crate::app::scroll_motion::take_slides(window, full_paint);
    let thumbs = scroll_thumb_overlays(window);
    let image_layers = window.image_drawable_layers;
    let motion_pending = motion.as_ref().is_some_and(|table| !table.is_empty());
    let slides_pending = scroll_slides
        .as_ref()
        .is_some_and(|slides| !slides.is_empty());
    let previous_scene = window
        .pending_scene
        .clone()
        .or_else(|| window.published_scene.clone());
    let scroll_pending = match previous_scene.as_deref() {
        None => true,
        Some(previous) => {
            previous.scroll().len() != window.scroll_slots.len()
                || previous
                    .scroll()
                    .iter()
                    .zip(window.scroll_slots.iter())
                    .any(|(before, after)| {
                        before.offset != after.offset
                            || before.parent != after.parent
                            || before.viewport != after.viewport
                    })
        }
    };
    let publish = perf_stage!(
        Encode,
        super::frame::publish_decision(
            window,
            &report,
            scroll_pending,
            motion_pending,
            slides_pending
        )
    );
    window.pending_publish = Some(publish);
    let content_changed = full_paint
        || report.rebuilt > 0
        || report.order_rebuilt
        || structure_changed
        || order_dirty
        || !removed.is_empty()
        || palette.is_some();
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    {
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        let surface = window.surface;
        let delta = {
            perf_guard!(Delta);
            let mut delta = SceneDelta::empty(FrameHeader {
                index: crate::window::FrameIndex::default(),
                plan: match publish {
                    super::frame::PublishDecision::Publish(plan) => plan,
                    _ => crate::render::compositor::Plan::Idle,
                },
                #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
                surface,
                scale,
                #[cfg(target_os = "linux")]
                surface_local: window.size(),
                #[cfg(target_os = "linux")]
                buffer_scale: window.buffer_scale,
                #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
                published_at: std::time::Instant::now(),
            });
            let full = window.delta_builder.full_for(scale);
            let scroll_start = delta.scroll.len();
            {
                let Window {
                    tree,
                    delta_builder,
                    scroll_slots,
                    ..
                } = window;
                delta_builder.collect(&mut tree.chunks, geometry, scroll_slots, full, &mut delta);
            }
            for entry in &mut delta.scroll[scroll_start..] {
                let nested = entry.slot != 0 && window.scroll_slot_has_nested(entry.slot);
                entry.clean = full_paint || !nested;
            }
            for chunk in removed.iter().copied() {
                window.delta_builder.note_removed(chunk, &mut delta);
            }
            delta.layers = layers.clone();
            delta.palette = palette.clone();
            delta.motion = motion.clone();
            delta.scroll_slides = scroll_slides.clone();
            delta.scroll_thumbs = thumbs.clone();
            delta.image_layers = image_layers;
            {
                perf_guard!(Absorb);
                if let Some(previous) = window.pending_delta.take() {
                    crate::render::delta::absorb(previous, &mut delta);
                }
            }
            delta
        };
        #[cfg(feature = "test-support")]
        {
            report.delta = DeltaRecord {
                full: delta.full,
                order_some: delta.order.is_some(),
                chunks: delta.chunks.len(),
                removed: delta.removed.len(),
                scroll: delta.scroll.len(),
            };
        }
        if let super::frame::PublishDecision::Publish(_) = publish
            && let Some(mut composed) = perf_stage!(Encode, compose_inline(window, &delta))?
        {
            if composed.plan == crate::render::compositor::Plan::Idle {
                composed.plan = crate::render::compositor::Plan::Full;
            }
            #[cfg(feature = "perf-probe")]
            crate::perf::note_instance_reencoded(composed.stats.written_bytes);
            #[cfg(feature = "perf-probe")]
            crate::perf::note_compose_counts(
                composed.stats.encoded_chunks,
                composed.stats.reused_segments,
            );
            #[cfg(feature = "test-support")]
            {
                report = annotate_report(report, composed.stats);
            }
            window.pending_payload = Some(composed);
        }
        window.pending_delta = Some(delta);
    }
    let force_full_damage = match publish {
        super::frame::PublishDecision::Publish(plan) => {
            plan == crate::render::compositor::Plan::Idle
        }
        _ => false,
    };
    let scene = crate::paint::scene::SceneBuilder {
        chunks: &window.tree.chunks,
        geometry,
        scroll: &window.scroll_slots,
        previous: previous_scene.as_deref(),
        palette: palette
            .as_ref()
            .map(|update| std::sync::Arc::clone(&update.values)),
        layers,
        motion,
        scroll_slides,
        thumbs,
        damage: crate::paint::scene::DamagePlan::from_summary(
            report.damage.full || force_full_damage,
            window.damage.rects(),
        ),
        image_layers,
        content_changed,
        meta: crate::paint::scene::SceneMeta {
            #[cfg(test)]
            window: window.id,
            #[cfg(test)]
            index: crate::window::FrameIndex::at_least_one(
                window.frame_index().get().saturating_add(1),
            ),
            surface: window.surface,
            scale,
            #[cfg(test)]
            published_at: std::time::Instant::now(),
        },
    }
    .build();
    window.pending_scene = Some(std::sync::Arc::new(scene));
    #[cfg(feature = "hud")]
    {
        window.frame_cpu = window.frame_started_at.map(|started| started.elapsed());
    }
    Ok(report)
}

#[cfg(feature = "test-support")]
fn annotate_report(mut report: PaintReport, stats: ComposeStats) -> PaintReport {
    report.instances = (stats.drawn_instances + stats.drawn_runs) as usize;
    report.encoded_chunks = stats.encoded_chunks;
    report.reused_segments = stats.reused_segments;
    report.uploaded_bytes = stats.written_bytes;
    report.geometry_encoded_chunks = stats.geometry_encoded_chunks;
    report.geometry_uploaded_bytes = stats.geometry_uploaded_bytes;
    report.scroll_slots = stats.scroll_slots;
    report
}

fn refresh_scroll_offsets(window: &mut Window) -> Option<crate::render::damage::DamageSummary> {
    if !sync_scroll_offsets(window) {
        return None;
    }
    if window.tree.has_paint_work() {
        return None;
    }
    let frame = window.frame_rect();
    Some(window.damage.finish(frame))
}

fn scroll_thumb_overlays(
    window: &Window,
) -> Option<std::sync::Arc<[crate::render::delta::ScrollThumbOverlay]>> {
    if window.scroll_thumbs.is_empty() {
        return None;
    }
    let mut overlays: Vec<crate::render::delta::ScrollThumbOverlay> =
        Vec::with_capacity(window.scroll_thumbs.len());
    for (container, thumb) in window.scroll_thumbs.iter().copied() {
        let slot = window.tree.scroll_slot_cached(container);
        if slot == 0 {
            continue;
        }
        let Some(state) = window.tree.scroll_slot(container) else {
            continue;
        };
        let Some(track) = window.tree.parent(thumb) else {
            continue;
        };
        let (Ok(track_node), Ok(thumb_node)) = (window.tree.get(track), window.tree.get(thumb))
        else {
            continue;
        };
        let Some(override_layout) = thumb_node.layout_override() else {
            continue;
        };
        let Some(chunk) = window.tree.chunk_of(thumb) else {
            continue;
        };
        let translate = window.tree.chunks.chunk_translate(chunk);
        if translate == crate::paint::scene::CHUNK_TRANSLATE_NONE {
            continue;
        }
        let Some(translate_slot) = crate::render::chain::translate_slot(translate) else {
            continue;
        };
        let Some(base) = window.tree.chains().translate_base_at(translate) else {
            continue;
        };
        let viewport = crate::interaction::scroll::viewport(window.tree(), container).size;
        let track_size = track_node.layout().bounds.size;
        let rect = override_layout.rect;
        let travel = [
            (track_size.width - rect.size.width)
                .max(LogicalPx::ZERO)
                .value(),
            (track_size.height - rect.size.height)
                .max(LogicalPx::ZERO)
                .value(),
        ];
        let limit = [
            (state.content.width - viewport.width)
                .max(LogicalPx::ZERO)
                .value(),
            (state.content.height - viewport.height)
                .max(LogicalPx::ZERO)
                .value(),
        ];
        let Some(chunk_entry) = window.tree.chunks.get(chunk) else {
            continue;
        };
        let factor = window.scale.factor();
        let local = window
            .scale
            .to_covering_device_rect(chunk_entry.bounds_local);
        let pad = [
            if limit[0] > 0.0 {
                (travel[0] * factor).ceil() as i32 + 1
            } else {
                1
            },
            if limit[1] > 0.0 {
                (travel[1] * factor).ceil() as i32 + 1
            } else {
                1
            },
        ];
        let shift = [
            (base.x.value() * factor).round() as i32,
            (base.y.value() * factor).round() as i32,
        ];
        let damage = crate::math::DeviceRect::new(
            crate::math::dp(local.x0.value() + shift[0] - pad[0]),
            crate::math::dp(local.y0.value() + shift[1] - pad[1]),
            crate::math::dp(local.x1.value() + shift[0] + pad[0]),
            crate::math::dp(local.y1.value() + shift[1] + pad[1]),
        );
        overlays.push(crate::render::delta::ScrollThumbOverlay {
            scroll_slot: slot,
            translate_slot,
            base: [base.x.value(), base.y.value()],
            position: [rect.origin.x.value(), rect.origin.y.value()],
            travel,
            limit,
            damage,
            thumb_scroll: window.tree.chunks.chunk_scroll(chunk),
        });
    }
    (!overlays.is_empty()).then(|| std::sync::Arc::from(overlays))
}

fn sync_scroll_offsets(window: &mut Window) -> bool {
    debug_assert_eq!(
        window.scroll_slots.len(),
        window.scroll_slot_nodes.len() + 1,
        "槽位表与节点表必须平行（哨兵之外一一对应）"
    );
    let mut changed: SmallVec<[NodeId; 4]> = SmallVec::new();
    for (index, node) in window.scroll_slot_nodes.iter().copied().enumerate() {
        let Some(state) = window.tree.scroll_slot(node) else {
            return false;
        };
        if window.scroll_handoff(node) {
            continue;
        }
        let Some(slot) = window.scroll_slots.get(index + 1) else {
            return false;
        };
        if slot.offset != state.offset {
            changed.push(node);
        }
    }
    if changed
        .iter()
        .any(|&container| has_nested_scroll_slot(window, container))
    {
        return false;
    }
    if !changed.is_empty() && window.tree.has_screen_baked_nodes() {
        for container in changed.iter().copied() {
            if !window.tree.scroll_layer_eligible(container, window.scale()) {
                window.tree.mark_screen_baked_subtree(container);
            }
        }
    }
    for (index, node) in window.scroll_slot_nodes.iter().copied().enumerate() {
        let Some(state) = window.tree.scroll_slot(node) else {
            return false;
        };
        if window.scroll_handoff(node) {
            continue;
        }
        if let Some(slot) = window.scroll_slots.get_mut(index + 1) {
            slot.offset = state.offset;
        }
    }
    true
}

fn nested_handoff_repaint(window: &mut Window) -> bool {
    let handoffs: SmallVec<[NodeId; 2]> = window
        .scroll_handoffs()
        .iter()
        .map(|handoff| handoff.node)
        .collect();
    if handoffs.is_empty() {
        return false;
    }
    let mut nested: SmallVec<[NodeId; 4]> = SmallVec::new();
    for container in window.tree().scroll_containers().iter().copied() {
        if handoffs
            .iter()
            .any(|handoff| window.tree().is_ancestor(*handoff, container))
        {
            nested.push(container);
        }
    }
    if nested.is_empty() {
        return false;
    }
    let dirty = window.tree_mut().paint_work_snapshot().to_vec();
    dirty.iter().any(|node| {
        nested
            .iter()
            .any(|container| *container == *node || window.tree().is_ancestor(*container, *node))
    })
}

fn has_nested_scroll_slot(window: &Window, container: NodeId) -> bool {
    window
        .scroll_slot_nodes
        .iter()
        .copied()
        .any(|other| other != container && window.tree.is_ancestor(container, other))
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
fn compose_inline(
    window: &mut Window,
    delta: &SceneDelta,
) -> Result<Option<crate::render::compose::ComposedFrame>, EngineError> {
    let resolver = window.resolver;
    let Some(composer) = window.composer.as_mut() else {
        return Ok(None);
    };
    composer.compose(delta, resolver).map(Some)
}

pub(crate) fn needs_node_repaint(window: &Window) -> bool {
    window.tree.has_paint_work() || window.tree.has_effect_work()
}

#[cfg(feature = "test-support")]
pub(crate) fn instance_buffer(window: &Window) -> Option<&InstanceBuffer> {
    window
        .composer
        .as_ref()
        .map(crate::render::compose::WindowComposer::buffer)
}

pub(crate) fn scene(window: &Window) -> &ChunkStore {
    &window.tree.chunks
}

#[cfg(test)]
pub(crate) fn encoded_geometry(window: &Window) -> &[crate::paint::instance::GeometryDrawGpu] {
    window
        .composer
        .as_ref()
        .map_or(&[], |composer| composer.buffer().geometry())
}

pub(crate) fn request_damage(window: &mut Window, rect: LogicalRect) {
    window.pending_damage = Some(match window.pending_damage {
        Some(existing) => existing.union(rect),
        None => rect,
    });
}

pub(crate) fn request_repaint(window: &mut Window) {
    window.full_damage_pending = true;
}

#[cfg(test)]
mod tests {
    use crate::{
        app::App,
        math::{LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            color::Color,
            style::{PaintSpec, StylePatch},
        },
        window::{FrameOutcome, WindowId, WindowOptions},
    };

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
    }

    fn headless_window(app: &mut App) -> WindowId {
        app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("paint-prune"),
            size: LogicalSize::new(px(1280.0), px(800.0)),
            ..WindowOptions::default()
        })
    }

    fn frame_once(app: &mut App, window: WindowId) -> FrameOutcome {
        app.frame(window).expect("窗口存在").expect("帧成功")
    }

    fn counters(app: &App, window: WindowId) -> crate::node::tree::PaintCounters {
        app.window(window)
            .expect("窗口存在")
            .tree()
            .paint_counters()
    }

    #[test]
    fn a_40k_tree_incremental_frame_visits_a_handful_of_nodes() {
        let runtime = runtime();
        let mut app = App::new(runtime.handle().clone());
        let window = headless_window(&mut app);
        let root = app.window(window).expect("窗口").tree().root();
        const LEAVES: usize = 40_000;
        let mut changed: Vec<NodeId> = Vec::with_capacity(5);
        {
            let tree = app.window_mut(window).expect("窗口").tree_mut();
            for index in 0..LEAVES {
                let node = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px((index % 40) as f32 * 32.0),
                        px((index / 40) as f32 * 8.0),
                        px(24.0),
                        px(6.0),
                    ))
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .expect("叶子节点");
                if index % (LEAVES / 5) == 0 {
                    changed.push(node);
                }
            }
        }
        let node_count = app.window(window).expect("窗口").tree().len();
        assert_eq!(node_count, LEAVES + 2, "树规模 = 根 + popup root + 叶子");

        let first = frame_once(&mut app, window);
        assert!(matches!(first, FrameOutcome::Committed(_)), "首帧必须提交");
        let counters_before = counters(&app, window);
        assert!(
            counters_before.visited_nodes > LEAVES,
            "首帧是全量遍历：{}",
            counters_before.visited_nodes
        );

        for node in &changed {
            assert!(
                app.request_node_repaint(window, *node).expect("节点级重绘"),
                "可见节点必须接受重绘请求"
            );
        }
        let outcome = frame_once(&mut app, window);
        assert!(
            matches!(outcome, FrameOutcome::Committed(_)),
            "增量帧必须提交"
        );
        let counters = counters(&app, window);
        assert!(
            counters.visited_nodes <= 256,
            "改 5 个节点的访问数必须 ≤ 256（树共 {node_count} 节点）：{}",
            counters.visited_nodes
        );
        assert!(
            counters.visited_nodes * 100 < node_count,
            "访问数必须与树大小无关：{} vs {node_count}",
            counters.visited_nodes
        );
        assert_eq!(
            counters.full_frames, counters_before.full_frames,
            "没有结构 / chunk 成员变化 ⇒ 不得退化为全量路径"
        );
        assert_eq!(
            counters.incremental_frames,
            counters_before.incremental_frames + 1,
            "本帧必须走增量路径"
        );
        assert!(
            !app.window(window).expect("窗口").tree().has_paint_work(),
            "帧结束后 PAINT 工作必须排空"
        );
    }

    #[test]
    fn writes_into_a_hidden_subtree_leave_no_paint_work_behind() {
        let runtime = runtime();
        let mut app = App::new(runtime.handle().clone());
        let window = headless_window(&mut app);
        let root = app.window(window).expect("窗口").tree().root();
        let color = app.signal(Color::WHITE);
        let visible = app.signal(true);
        {
            let tree = app.window_mut(window).expect("窗口").tree_mut();
            let container = NodeBuilder::boxed()
                .style(
                    crate::paint::style_builder::StyleBuilder::new()
                        .size(px(200.0), px(120.0))
                        .build(),
                )
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .bind_style(move |cx| StylePatch {
                    visible: Some(*cx.read(&visible)),
                    ..StylePatch::default()
                })
                .build(tree, root)
                .expect("容器");
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(10.0), px(10.0), px(40.0), px(30.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .bind_style(move |cx| StylePatch {
                    background: Some(*cx.read(&color)),
                    ..StylePatch::default()
                })
                .build(tree, container)
                .expect("子节点");
        }
        let first = frame_once(&mut app, window);
        assert!(matches!(first, FrameOutcome::Committed(_)), "首帧必须提交");

        app.write(&visible, false);
        let hidden = frame_once(&mut app, window);
        assert!(
            matches!(hidden, FrameOutcome::Committed(_)),
            "隐藏帧必须提交"
        );
        assert!(
            !app.window(window).expect("窗口").tree().has_paint_work(),
            "隐藏帧后 PAINT 必须排空"
        );

        app.write(&color, Color::from_rgba8([200, 10, 10, 255]));
        let _ = frame_once(&mut app, window);
        assert!(
            !app.window(window).expect("窗口").tree().has_paint_work(),
            "隐藏子树内的绑定写入不得残留 PAINT 工作"
        );
        let idle = frame_once(&mut app, window);
        assert!(
            matches!(idle, FrameOutcome::Idle),
            "脏位排空后窗口必须走空闲路径"
        );
    }

    #[test]
    fn a_structural_frame_splices_the_order_once() {
        let runtime = runtime();
        let mut app = App::new(runtime.handle().clone());
        let window = headless_window(&mut app);
        let root = app.window(window).expect("窗口存在").tree().root();
        let tile = |tree: &mut crate::node::tree::NodeTree, y: f32| {
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(y), px(24.0), px(6.0)))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    ..PaintSpec::default()
                })
                .build(tree, root)
                .expect("节点")
        };
        {
            let tree = app.window_mut(window).expect("窗口存在").tree_mut();
            for index in 0..4 {
                tile(tree, index as f32 * 8.0);
            }
        }
        frame_once(&mut app, window);
        assert_eq!(
            counters(&app, window).order_rebuilds,
            0,
            "全量帧不得走 order 增量重建"
        );

        let added = {
            let tree = app.window_mut(window).expect("窗口存在").tree_mut();
            tile(tree, 40.0)
        };
        let before = counters(&app, window);
        frame_once(&mut app, window);
        let after = counters(&app, window);
        assert_eq!(
            after.order_rebuilds, before.order_rebuilds,
            "新增节点的结构帧不得回退全量重建"
        );
        assert_eq!(
            after.order_splice_roots, 1,
            "新增节点的结构帧只允许一次锚点 splice"
        );

        let before = counters(&app, window);
        app.window_mut(window)
            .expect("窗口存在")
            .tree_mut()
            .remove(added)
            .expect("移除节点");
        frame_once(&mut app, window);
        let after = counters(&app, window);
        assert_eq!(
            after.order_rebuilds, before.order_rebuilds,
            "删除节点的结构帧不得回退全量重建"
        );
        assert_eq!(
            after.order_splice_roots, 1,
            "删除节点的结构帧只允许一次锚点 splice"
        );
    }

    #[cfg(feature = "test-support")]
    mod differential {
        use super::*;
        use crate::{
            interaction::ScrollConfig,
            layout::LayoutOverride,
            math::{DeviceRect, LogicalPoint, LogicalPx, LogicalRect, LogicalSize},
            node::{builder::NodeBuilder, id::NodeId, signal::Signal},
            paint::{
                color::Color,
                primitive::Primitive,
                style::{Clip, PaintSpec, Style, StylePatch},
                style_builder::StyleBuilder,
            },
            test_support::record::DeltaRecord,
            window::{FrameOutcome, WindowId},
        };

        #[derive(Clone, Copy)]
        struct SharedSignals {
            color: Signal<Color>,
            opacity: Signal<f32>,
            visible: Signal<bool>,
            text: Signal<u32>,
        }

        struct Fixture {
            window: WindowId,
            grow: NodeId,
            movable: NodeId,
            scroll: crate::interaction::ScrollHandle,
            appended: Vec<NodeId>,
        }

        fn absolute_style(
            left: LogicalPx,
            top: LogicalPx,
            width: LogicalPx,
            height: LogicalPx,
        ) -> Style {
            StyleBuilder::new()
                .absolute()
                .left(left)
                .top(top)
                .size(width, height)
                .build()
        }

        fn tile(rect: LogicalRect, color: Color) -> NodeBuilder {
            NodeBuilder::boxed().layout_override(rect).paint(PaintSpec {
                background: color,
                ..PaintSpec::default()
            })
        }

        fn build_fixture(app: &mut App, signals: &SharedSignals) -> Fixture {
            let window = headless_window(app);
            let (grow, movable, scroll_container) = {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                let root = tree.root();
                let panel = NodeBuilder::boxed()
                    .style(absolute_style(px(0.0), px(0.0), px(400.0), px(240.0)))
                    .build(tree, root)
                    .expect("panel");
                for row in 0..6u32 {
                    for column in 0..6u32 {
                        let _ = tile(
                            LogicalRect::new(
                                px(column as f32 * 40.0),
                                px(row as f32 * 30.0),
                                px(36.0),
                                px(26.0),
                            ),
                            Color::WHITE,
                        )
                        .build(tree, panel)
                        .expect("static tile");
                    }
                }
                let source = signals.color;
                for index in 0..3u32 {
                    let _ = NodeBuilder::boxed()
                        .layout_override(LogicalRect::new(
                            px(index as f32 * 60.0 + 420.0),
                            px(0.0),
                            px(50.0),
                            px(40.0),
                        ))
                        .paint(PaintSpec {
                            background: Color::WHITE,
                            ..PaintSpec::default()
                        })
                        .bind_style(move |cx| StylePatch {
                            background: Some(*cx.read(&source)),
                            ..StylePatch::default()
                        })
                        .build(tree, root)
                        .expect("colored");
                }
                let opacity = signals.opacity;
                let _ = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(700.0), px(0.0), px(80.0), px(40.0)))
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .bind_style(move |cx| StylePatch {
                        opacity: Some(*cx.read(&opacity)),
                        ..StylePatch::default()
                    })
                    .build(tree, root)
                    .expect("faded");
                let source = signals.text;
                for index in 0..3u32 {
                    let _ = NodeBuilder::text(
                        smol_str::SmolStr::new_static("0"),
                        crate::text::TextStylePatch::new(px(12.0)),
                    )
                    .layout_override(LogicalRect::new(
                        px(index as f32 * 80.0),
                        px(60.0),
                        px(72.0),
                        px(18.0),
                    ))
                    .bind_text(move |cx| smol_str::SmolStr::new(format!("v{}", *cx.read(&source))))
                    .build(tree, root)
                    .expect("label");
                }
                let visible = signals.visible;
                let _hider = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(px(0.0), px(300.0), px(120.0), px(60.0)))
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .bind_style(move |cx| StylePatch {
                        visible: Some(*cx.read(&visible)),
                        ..StylePatch::default()
                    })
                    .build(tree, root)
                    .expect("hider");
                let grow = NodeBuilder::boxed()
                    .style(absolute_style(px(140.0), px(300.0), px(400.0), px(200.0)))
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .expect("grow");
                let movable = tile(
                    LogicalRect::new(px(600.0), px(300.0), px(80.0), px(40.0)),
                    Color::WHITE,
                )
                .build(tree, root)
                .expect("movable");
                let mut scroll_style = absolute_style(px(0.0), px(400.0), px(300.0), px(120.0));
                scroll_style.clip = Clip::Bounds;
                let scroll_container = NodeBuilder::boxed()
                    .style(scroll_style)
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .expect("scroll container");
                for index in 0..12u32 {
                    let _ = tile(
                        LogicalRect::new(px(0.0), px(index as f32 * 20.0), px(280.0), px(18.0)),
                        Color::WHITE,
                    )
                    .build(tree, scroll_container)
                    .expect("scroll child");
                }
                (grow, movable, scroll_container)
            };
            let scroll = app
                .make_scroll(window, scroll_container, ScrollConfig::default())
                .expect("滚动容器");
            app.set_scroll_content(&scroll, LogicalSize::new(px(280.0), px(12.0 * 20.0)))
                .expect("滚动内容");
            Fixture {
                window,
                grow,
                movable,
                scroll,
                appended: Vec::new(),
            }
        }

        #[derive(Debug, PartialEq)]
        struct View {
            chunks: Vec<(usize, Vec<Primitive>, u32)>,
            drawn: Vec<usize>,
            scroll: Vec<crate::render::delta::ScrollSlotPaint>,
            damage: Vec<DeviceRect>,
            damage_full: bool,
            delta: DeltaRecord,
        }

        fn dfs_indices(tree: &crate::node::tree::NodeTree) -> ahash::HashMap<NodeId, usize> {
            let mut indices: ahash::HashMap<NodeId, usize> = ahash::HashMap::default();
            let mut stack: Vec<NodeId> = vec![tree.root()];
            let mut next = 0usize;
            while let Some(node) = stack.pop() {
                indices.insert(node, next);
                next += 1;
                if tree.get(node).is_ok() {
                    stack.extend(tree.children_ids(node).rev());
                }
            }
            indices
        }

        fn view(app: &App, window: WindowId) -> View {
            let window = app.window(window).expect("窗口存在");
            let tree = window.tree();
            let scene = window.scene();
            let indices = dfs_indices(tree);
            let mut chunk_nodes: ahash::HashMap<crate::paint::scene::ChunkId, usize> =
                ahash::HashMap::default();
            let mut chunks = Vec::new();
            let mut stack = vec![tree.root()];
            while let Some(node) = stack.pop() {
                if tree.get(node).is_ok() {
                    let index = indices[&node];
                    for position in 0..tree.chunk_count(node) {
                        if let Some(chunk) = tree.chunk_at(node, position) {
                            chunk_nodes.insert(chunk, index);
                            let primitives = scene
                                .chunk_primitives(chunk)
                                .map_or_else(Vec::new, <[Primitive]>::to_vec);
                            chunks.push((index, primitives, scene.chunk_scroll(chunk)));
                        }
                    }
                }
                stack.extend(tree.children_ids(node).rev());
            }
            chunks.sort_by_key(|entry| entry.0);
            let drawn: Vec<usize> = scene
                .order()
                .iter()
                .filter(|chunk| {
                    scene
                        .chunk_primitives(**chunk)
                        .is_some_and(|primitives| !primitives.is_empty())
                })
                .filter_map(|chunk| chunk_nodes.get(chunk).copied())
                .collect();
            let record = window.record().expect("提交帧必须有记录");
            View {
                chunks,
                drawn,
                scroll: window.scroll_slots().to_vec(),
                damage: record.damage.clone(),
                damage_full: record.damage_full,
                delta: record.delta,
            }
        }

        fn force_full(app: &mut App, window: WindowId) {
            app.window_mut(window)
                .expect("窗口存在")
                .tree_mut()
                .force_full_paint();
        }

        fn compare(app: &App, windows: [WindowId; 2], step: u32, label: &str) {
            let view_a = view(app, windows[0]);
            let view_b = view(app, windows[1]);
            assert_eq!(
                view_a, view_b,
                "step {step} ({label}): 增量帧与全量帧产物不一致"
            );
            for window in windows {
                assert!(
                    !app.window(window)
                        .expect("窗口存在")
                        .tree()
                        .has_paint_work(),
                    "step {step} ({label}): 帧后 PAINT 必须排空"
                );
            }
        }

        #[test]
        fn a_dropped_paint_mark_is_caught_by_the_full_paint_oracle() {
            let runtime = runtime();
            let mut app = App::new(runtime.handle().clone());
            let build = |app: &mut App| {
                let window = headless_window(app);
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                let root = tree.root();
                let left = tile(
                    LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0)),
                    Color::WHITE,
                )
                .build(tree, root)
                .expect("left");
                let right = tile(
                    LogicalRect::new(px(80.0), px(0.0), px(40.0), px(30.0)),
                    Color::WHITE,
                )
                .build(tree, root)
                .expect("right");
                (window, left, right)
            };
            let (a_window, a_left, a_right) = build(&mut app);
            let (b_window, b_left, _b_right) = build(&mut app);
            for window in [a_window, b_window] {
                let outcome = frame_once(&mut app, window);
                assert!(
                    matches!(outcome, FrameOutcome::Committed(_)),
                    "首帧必须提交"
                );
            }
            let red = StylePatch {
                background: Some(Color::from_rgba8([220, 20, 20, 255])),
                ..StylePatch::default()
            };
            {
                let tree = app.window_mut(a_window).expect("窗口").tree_mut();
                tree.set_style_patch_for_test(a_left, red.clone());
                assert!(tree.clear_paint(a_left), "故意丢掉 a_left 的 PAINT 位");
                tree.mark_paint(a_right);
            }
            {
                let tree = app.window_mut(b_window).expect("窗口").tree_mut();
                tree.set_style_patch_for_test(b_left, red);
                tree.mark_paint(b_left);
            }
            for window in [a_window, b_window] {
                let outcome = frame_once(&mut app, window);
                assert!(matches!(outcome, FrameOutcome::Committed(_)));
            }
            assert_ne!(
                view(&app, a_window),
                view(&app, b_window),
                "漏标 PAINT ⇒ 增量帧产物与全量帧不一致，像素/残影门禁必须红"
            );

            app.window_mut(a_window)
                .expect("窗口")
                .tree_mut()
                .mark_paint(a_left);
            app.window_mut(b_window)
                .expect("窗口")
                .tree_mut()
                .mark_paint(b_left);
            for window in [a_window, b_window] {
                let outcome = frame_once(&mut app, window);
                assert!(matches!(outcome, FrameOutcome::Committed(_)));
            }
            assert_eq!(
                view(&app, a_window),
                view(&app, b_window),
                "补回 PAINT 位后增量帧必须与全量帧一致"
            );
        }

        #[test]
        fn incremental_matches_forced_full_over_a_scripted_sequence() {
            let runtime = runtime();
            let mut app = App::new(runtime.handle().clone());
            let signals = SharedSignals {
                color: app.signal(Color::WHITE),
                opacity: app.signal(1.0f32),
                visible: app.signal(true),
                text: app.signal(0u32),
            };
            let a = build_fixture(&mut app, &signals);
            let b = build_fixture(&mut app, &signals);
            let windows = [a.window, b.window];
            let mut fixtures = [a, b];

            for window in windows {
                let outcome = frame_once(&mut app, window);
                assert!(matches!(outcome, FrameOutcome::Committed(_)));
            }
            compare(&app, windows, 0, "首帧");

            let mut seed = 0x5EED_1234_ABCD_9876u64;
            for step in 1..=30u32 {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let op = ((seed >> 33) as u32) % 9;
                match op {
                    0 => {
                        let channel = (step % 3) as u8;
                        app.write(
                            &signals.color,
                            Color::from_rgba8([0x20 + step as u8, 0x40 + channel * 40, 0x80, 0xFF]),
                        );
                    }
                    1 => {
                        app.write(&signals.opacity, 0.05 + 0.9 * ((step as f32 * 0.37) % 1.0));
                    }
                    2 => {
                        app.write(&signals.text, step);
                    }
                    3 => {
                        let offset =
                            LogicalPoint::new(px(0.0), px(((step as f32 * 13.0) % 120.0).max(1.0)));
                        for fixture in &fixtures {
                            app.scroll_to(&fixture.scroll, offset).expect("滚动");
                        }
                    }
                    4 => {
                        let index = (step as usize) % 36;
                        for fixture in &fixtures {
                            let root = app.window(fixture.window).expect("窗口").tree().root();
                            let panel = app
                                .window(fixture.window)
                                .expect("窗口")
                                .tree()
                                .child_at(root, 0)
                                .expect("panel 存在");
                            let target = app
                                .window(fixture.window)
                                .expect("窗口")
                                .tree()
                                .child_at(panel, index)
                                .expect("目标存在");
                            let _ = app.request_node_repaint(fixture.window, target);
                        }
                    }
                    5 => {
                        let rect = LogicalRect::new(
                            px(600.0 + (step as f32) * 3.0),
                            px(300.0 + (step % 2) as f32 * 5.0),
                            px(80.0),
                            px(40.0),
                        );
                        for fixture in &fixtures {
                            app.window_mut(fixture.window)
                                .expect("窗口")
                                .tree_mut()
                                .set_layout_override(
                                    fixture.movable,
                                    Some(LayoutOverride::new(rect)),
                                )
                                .expect("移动节点");
                        }
                    }
                    6 => {
                        for fixture in &mut fixtures {
                            let tree = app.window_mut(fixture.window).expect("窗口").tree_mut();
                            let node = tile(
                                LogicalRect::new(
                                    px(160.0 + (fixture.appended.len() as f32) * 30.0),
                                    px(420.0),
                                    px(24.0),
                                    px(24.0),
                                ),
                                Color::WHITE,
                            )
                            .build(tree, fixture.grow)
                            .expect("追加节点");
                            fixture.appended.push(node);
                        }
                    }
                    7 => {
                        let mut removed = false;
                        for fixture in &mut fixtures {
                            if let Some(node) = fixture.appended.pop() {
                                let _ = app
                                    .window_mut(fixture.window)
                                    .expect("窗口")
                                    .tree_mut()
                                    .remove(node);
                                removed = true;
                            }
                        }
                        if !removed {
                            app.write(&signals.text, step);
                        }
                    }
                    _ => {}
                }
                let blink = op == 8;
                if blink {
                    app.write(&signals.visible, false);
                }
                let outcome = frame_once(&mut app, windows[0]);
                assert!(matches!(outcome, FrameOutcome::Committed(_)), "A 必须提交");
                force_full(&mut app, windows[1]);
                let outcome = frame_once(&mut app, windows[1]);
                assert!(matches!(outcome, FrameOutcome::Committed(_)), "B 必须提交");
                compare(&app, windows, step * 2, "op");
                if blink {
                    app.write(&signals.visible, true);
                    let outcome = frame_once(&mut app, windows[0]);
                    assert!(matches!(outcome, FrameOutcome::Committed(_)), "A 重新显示");
                    force_full(&mut app, windows[1]);
                    let outcome = frame_once(&mut app, windows[1]);
                    assert!(matches!(outcome, FrameOutcome::Committed(_)), "B 重新显示");
                    compare(&app, windows, step * 2 + 1, "show");
                }
            }
        }

        #[test]
        fn a_cleared_chunk_stays_in_the_order_with_an_empty_payload() {
            let runtime = runtime();
            let mut app = App::new(runtime.handle().clone());
            let window = headless_window(&mut app);
            let root = app.window(window).expect("窗口").tree().root();
            let target = {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                tile(
                    LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0)),
                    Color::WHITE,
                )
                .build(tree, root)
                .expect("tile")
            };
            let first = frame_once(&mut app, window);
            assert!(matches!(first, FrameOutcome::Committed(_)), "首帧必须提交");
            assert_eq!(
                app.window(window).expect("窗口").scene().order().len(),
                1,
                "前置：白底 tile 必须占用一条 chunk"
            );

            {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                tree.set_style_patch_for_test(
                    target,
                    StylePatch {
                        background: Some(Color::TRANSPARENT),
                        ..StylePatch::default()
                    },
                );
                tree.mark_paint(target);
            }
            let cleared = frame_once(&mut app, window);
            assert!(
                matches!(cleared, FrameOutcome::Committed(_)),
                "清空 chunk 的帧必须提交"
            );
            let window_ref = app.window(window).expect("窗口");
            let scene = window_ref.scene();
            let chunk = window_ref
                .tree()
                .chunk_of(target)
                .expect("空 chunk 必须保留分配");
            assert!(
                scene
                    .chunk_primitives(chunk)
                    .is_some_and(<[Primitive]>::is_empty),
                "清空后的 chunk 不得留下图元"
            );
            assert_eq!(
                scene.order(),
                &[chunk],
                "空 chunk 必须留在绘制序里（隐藏/清空不改 order 成员）"
            );
            let record = window_ref.record().expect("提交帧必须有记录");
            assert_eq!(record.delta.removed, 0, "保留分配的空 chunk 不得发移除通知");
            assert_eq!(record.delta.chunks, 1, "空 payload 必须随 delta 发布一次");
        }
    }

    #[cfg(feature = "perf-probe")]
    mod perf_probe {
        use super::*;
        use crate::paint::style::StylePatch;

        fn flat_window(app: &mut App, leaves: usize) -> (WindowId, NodeId) {
            let window = headless_window(app);
            let root = app.window(window).expect("窗口").tree().root();
            let mut target = root;
            {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                for index in 0..leaves {
                    let node = NodeBuilder::boxed()
                        .layout_override(LogicalRect::new(
                            px((index % 40) as f32 * 10.0),
                            px((index / 40) as f32 * 10.0),
                            px(8.0),
                            px(6.0),
                        ))
                        .paint(PaintSpec {
                            background: Color::WHITE,
                            ..PaintSpec::default()
                        })
                        .build(tree, root)
                        .expect("leaf");
                    if index == leaves / 2 {
                        target = node;
                    }
                }
            }
            (window, target)
        }

        fn recolor(app: &mut App, window: WindowId, node: NodeId) {
            let tree = app.window_mut(window).expect("窗口").tree_mut();
            tree.set_style_patch_for_test(
                node,
                StylePatch {
                    background: Some(Color::from_rgba8([255, 0, 0, 255])),
                    ..StylePatch::default()
                },
            );
            tree.mark_paint(node);
        }

        #[test]
        fn a_single_point_color_change_reports_constant_paint_counts() {
            for leaves in [200usize, 10_000] {
                let runtime = runtime();
                let mut app = App::new(runtime.handle().clone());
                let (window, target) = flat_window(&mut app, leaves);
                let outcome = frame_once(&mut app, window);
                assert!(
                    matches!(outcome, FrameOutcome::Committed(_)),
                    "首帧必须提交"
                );

                recolor(&mut app, window, target);
                let outcome = frame_once(&mut app, window);
                assert!(
                    matches!(outcome, FrameOutcome::Committed(_)),
                    "增量帧必须提交"
                );
                let profile = *app
                    .window(window)
                    .expect("窗口")
                    .frame_profile()
                    .expect("增量帧 profile");
                assert_eq!(
                    profile.paint_scanned,
                    Some(1),
                    "{leaves} 个兄弟时 paint_scanned 必须恒为 1"
                );
                assert_eq!(profile.paint_emitted, Some(1), "只发射 1 条 chunk");
                assert!(
                    profile.paint_scanned.expect("scanned") <= 2,
                    "门禁 paint_scanned ≤ 2×dirty_chunks（dirty = 1）"
                );
            }
        }

        #[test]
        fn a_container_opacity_change_reports_one_emit_per_subtree_node() {
            let runtime = runtime();
            let mut app = App::new(runtime.handle().clone());
            let window = headless_window(&mut app);
            let root = app.window(window).expect("窗口").tree().root();
            let mut members = Vec::new();
            {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                let container = NodeBuilder::boxed()
                    .style(
                        crate::paint::style_builder::StyleBuilder::new()
                            .size(px(200.0), px(100.0))
                            .build(),
                    )
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .expect("container");
                members.push(container);
                for index in 0..4u32 {
                    let child = NodeBuilder::boxed()
                        .layout_override(LogicalRect::new(
                            px(index as f32 * 30.0),
                            px(10.0),
                            px(24.0),
                            px(18.0),
                        ))
                        .paint(PaintSpec {
                            background: Color::WHITE,
                            ..PaintSpec::default()
                        })
                        .build(tree, container)
                        .expect("child");
                    members.push(child);
                }
            }
            let outcome = frame_once(&mut app, window);
            assert!(
                matches!(outcome, FrameOutcome::Committed(_)),
                "首帧必须提交"
            );

            {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                tree.set_style_patch_for_test(
                    members[0],
                    StylePatch {
                        opacity: Some(0.5),
                        ..StylePatch::default()
                    },
                );
            }
            let outcome = frame_once(&mut app, window);
            assert!(
                matches!(outcome, FrameOutcome::Committed(_)),
                "透明度帧必须提交"
            );
            let profile = *app
                .window(window)
                .expect("窗口")
                .frame_profile()
                .expect("透明度帧 profile");
            assert_eq!(
                profile.paint_emitted,
                Some(members.len() as u32),
                "改容器 opacity ⇒ 后代重发射数 = 子树节点数"
            );
            assert_eq!(
                profile.paint_scanned,
                Some(members.len() as u32),
                "每个脏节点恰好访问一次"
            );
        }

        #[test]
        fn a_container_background_change_with_ten_thousand_children_scans_only_itself() {
            let runtime = runtime();
            let mut app = App::new(runtime.handle().clone());
            let window = headless_window(&mut app);
            let root = app.window(window).expect("窗口").tree().root();
            let container = {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                let container = NodeBuilder::boxed()
                    .style(
                        crate::paint::style_builder::StyleBuilder::new()
                            .size(px(640.0), px(480.0))
                            .build(),
                    )
                    .paint(PaintSpec {
                        background: Color::WHITE,
                        ..PaintSpec::default()
                    })
                    .build(tree, root)
                    .expect("container");
                for index in 0..10_000usize {
                    NodeBuilder::boxed()
                        .layout_override(LogicalRect::new(
                            px((index % 100) as f32 * 6.0),
                            px((index / 100) as f32 * 4.0),
                            px(4.0),
                            px(3.0),
                        ))
                        .paint(PaintSpec {
                            background: Color::WHITE,
                            ..PaintSpec::default()
                        })
                        .build(tree, container)
                        .expect("child");
                }
                container
            };
            let outcome = frame_once(&mut app, window);
            assert!(
                matches!(outcome, FrameOutcome::Committed(_)),
                "首帧必须提交"
            );

            {
                let tree = app.window_mut(window).expect("窗口").tree_mut();
                tree.set_style_patch_for_test(
                    container,
                    StylePatch {
                        background: Some(Color::from_rgba8([40, 80, 160, 255])),
                        ..StylePatch::default()
                    },
                );
                tree.mark_paint(container);
            }
            let outcome = frame_once(&mut app, window);
            assert!(
                matches!(outcome, FrameOutcome::Committed(_)),
                "改容器底色必须提交"
            );
            let profile = *app
                .window(window)
                .expect("窗口")
                .frame_profile()
                .expect("容器底色帧 profile");
            assert_eq!(
                profile.paint_scanned,
                Some(1),
                "只改容器底色 ⇒ 只访问容器自身，1 万个子节点不得纳入扫描"
            );
            assert!(
                profile.paint_scanned.expect("scanned") <= 2,
                "门禁 paint_scanned ≤ 2×dirty_chunks（dirty = 1）"
            );
            assert_eq!(profile.paint_emitted, Some(1), "只重发射容器 chunk");
        }
    }

    #[cfg(feature = "test-support")]
    mod scene_snapshot {
        use std::sync::Arc;

        use super::*;
        use crate::{
            interaction::ScrollConfig,
            math::LogicalPoint,
            paint::{
                canvas::Canvas,
                color::Color,
                primitive::{Primitive, Quad, QuadPaint},
                scene::CHUNK_FLAG_SCREEN_BAKED,
                style::{Clip, Style},
                style_builder::StyleBuilder,
            },
            popup::{Anchor, PlacementSpec, PopupAnimation, PopupSpec},
            test_support::app::TestApp,
        };

        fn white() -> PaintSpec {
            PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            }
        }

        fn scroll_style(bounds: LogicalRect) -> Style {
            let mut style = StyleBuilder::new()
                .absolute()
                .left(bounds.origin.x)
                .top(bounds.origin.y)
                .size(bounds.size.width, bounds.size.height)
                .build();
            style.clip = Clip::Bounds;
            style
        }

        fn tile(rect: LogicalRect) -> NodeBuilder {
            NodeBuilder::boxed().layout_override(rect).paint(white())
        }

        fn scene_of(app: &TestApp) -> &Arc<crate::paint::scene::Scene> {
            app.pending_scene().expect("paint 帧必须构建 Scene")
        }

        fn assert_scene_mirrors_store(app: &TestApp) {
            let window = app
                .app()
                .window(app.window_id())
                .expect("TestApp 的窗口必须存在");
            let scene = scene_of(app);
            let store = window.scene();
            assert_eq!(scene.order(), store.order(), "order 必须与 ChunkStore 一致");
            assert_eq!(scene.chunks().len(), store.slot_count());
            for id in store.order() {
                let chunk = store.get(*id).expect("order 中的 chunk 必须存活");
                let snapshot = scene.chunk(*id).expect("快照必须包含该 chunk");
                assert!(
                    Arc::ptr_eq(&snapshot.payload, &chunk.payload),
                    "payload 必须零拷贝复用 ChunkStore 的 Arc"
                );
                assert_eq!(snapshot.batch, chunk.batch);
                assert_eq!(snapshot.chain, chunk.chain);
                assert_eq!(snapshot.effect, store.chunk_effect(*id));
                assert_eq!(snapshot.scroll, chunk.scroll);
                assert_eq!(snapshot.translate, chunk.translate);
                assert_eq!(snapshot.canvas_generation, chunk.canvas_generation);
                assert_eq!(snapshot.bake, chunk.bake);
                assert_eq!(snapshot.bounds_local, chunk.bounds_local);
                assert_eq!(snapshot.painted_bounds_local, chunk.painted_bounds_local);
                assert_eq!(snapshot.baked_alpha.to_bits(), chunk.baked_alpha.to_bits());
                assert_eq!(snapshot.flags, chunk.flags);
                assert_eq!(snapshot.next, chunk.next);
                assert_eq!(snapshot.geometry_chunk, store.chunk_geometry(*id));
            }
        }

        #[test]
        fn the_pending_scene_mirrors_the_store_and_advances_only_with_content() {
            let mut app = TestApp::new();
            let window = app.window_id();
            let root = app.app().window(window).expect("窗口").tree().root();
            {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                for index in 0..6u32 {
                    tile(LogicalRect::new(
                        px(index as f32 * 24.0),
                        px(index as f32 * 18.0),
                        px(20.0),
                        px(16.0),
                    ))
                    .build(tree, root)
                    .expect("tile");
                }
            }
            app.drain().expect("首帧");
            assert_scene_mirrors_store(&app);
            let first = Arc::clone(scene_of(&app));
            assert_eq!(first.content_epoch(), 1);
            assert!(
                first
                    .chunks()
                    .iter()
                    .any(|chunk| chunk.bake != LogicalPoint::ZERO)
            );

            app.drain().expect("空闲帧");
            let idle = Arc::clone(scene_of(&app));
            assert!(Arc::ptr_eq(&first, &idle), "无重绘帧不得重建 Scene");
            assert_eq!(idle.content_epoch(), 1);

            {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                let target = tree.child_at(root, 0).expect("第一个 tile");
                tree.set_style_patch_for_test(
                    target,
                    StylePatch {
                        background: Some(Color::from_rgba8([200, 10, 10, 255])),
                        ..StylePatch::default()
                    },
                );
                tree.mark_paint(target);
            }
            app.drain().expect("内容帧");
            assert_scene_mirrors_store(&app);
            let changed = Arc::clone(scene_of(&app));
            assert!(!Arc::ptr_eq(&first, &changed), "内容变化必须产出新 Scene");
            assert_eq!(changed.content_epoch(), 2);
            {
                let record = app.frame_record();
                assert!(record.rendered, "内容帧必须提交");
                assert_eq!(
                    changed.damage().is_full(),
                    record.damage_full,
                    "Scene.damage.full 必须与公开帧的 damage 摘要一致（publish plan 输入）"
                );
                assert_eq!(
                    changed.damage().rects(),
                    record.damage.as_slice(),
                    "Scene.damage.rects 必须与公开帧的 damage 一致（publish plan 输入）"
                );
            }

            {
                let window_state = app.app_mut().window_mut(window).expect("窗口");
                window_state.tree_mut().chains_mut().alloc_effect(
                    crate::render::chain::EffectNode::new(
                        crate::render::chain::EffectId::NONE,
                        0.5,
                        0,
                    ),
                );
                window_state.request_damage(LogicalRect::new(px(0.0), px(0.0), px(1.0), px(1.0)));
            }
            app.drain().expect("palette 帧");
            assert_scene_mirrors_store(&app);
            let palette_frame = Arc::clone(scene_of(&app));
            assert!(
                !Arc::ptr_eq(&changed, &palette_frame),
                "palette 帧必须产出新 Scene"
            );
            assert_eq!(
                palette_frame.content_epoch(),
                changed.content_epoch() + 1,
                "palette 结构变化必须递增 content_epoch"
            );
            {
                let record = app.frame_record();
                assert!(
                    record.delta.chunks == 0
                        && !record.delta.order_some
                        && record.delta.scroll == 0
                        && !record.delta.full,
                    "palette-only 帧不得携带 chunk/order/scroll/full 变化：{:?}",
                    record.delta
                );
            }
        }

        #[test]
        fn a_scroll_only_frame_keeps_the_content_epoch() {
            let mut app = TestApp::new();
            let window = app.window_id();
            let root = app.app().window(window).expect("窗口").tree().root();
            let container = {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                let container = NodeBuilder::boxed()
                    .style(scroll_style(LogicalRect::new(
                        px(0.0),
                        px(0.0),
                        px(240.0),
                        px(120.0),
                    )))
                    .paint(white())
                    .build(tree, root)
                    .expect("滚动容器");
                for row in 0..10u32 {
                    tile(LogicalRect::new(
                        px(0.0),
                        px(row as f32 * 20.0),
                        px(220.0),
                        px(18.0),
                    ))
                    .build(tree, container)
                    .expect("滚动行");
                }
                container
            };
            let scroll = app
                .app_mut()
                .make_scroll(window, container, ScrollConfig::default())
                .expect("滚动");
            app.app_mut()
                .set_scroll_content(&scroll, LogicalSize::new(px(220.0), px(200.0)))
                .expect("滚动内容");
            app.drain().expect("首帧");
            assert_scene_mirrors_store(&app);
            let before = Arc::clone(scene_of(&app));

            app.app_mut()
                .scroll_to(&scroll, LogicalPoint::new(px(0.0), px(24.0)))
                .expect("滚动");
            app.drain().expect("滚动帧");
            assert_scene_mirrors_store(&app);
            let after = Arc::clone(scene_of(&app));
            assert!(
                !Arc::ptr_eq(&before, &after),
                "滚动帧必须产出新 Scene（滚动快照变化）"
            );
            assert_ne!(before.scroll(), after.scroll(), "滚动快照必须变化");
            assert_eq!(
                after.content_epoch(),
                before.content_epoch(),
                "纯滚动帧不得递增 content_epoch"
            );
            let record = app.frame_record();
            assert!(record.rendered, "滚动帧必须提交");
            assert!(
                record.delta.scroll > 0,
                "滚动帧必须发布滚动快照：{:?}",
                record.delta
            );
            assert!(
                record.delta.chunks == 0 && !record.delta.order_some && !record.delta.full,
                "纯滚动帧不得携带 chunk/order/full 内容变化：{:?}",
                record.delta
            );
        }

        #[test]
        fn nested_scroll_canvas_and_popup_keep_bake_in_the_scene_snapshot() {
            let mut app = TestApp::new();
            let window = app.window_id();
            let root = app.app().window(window).expect("窗口").tree().root();
            let (outer, inner, canvas_node, anchor) = {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                let outer = NodeBuilder::boxed()
                    .style(scroll_style(LogicalRect::new(
                        px(0.0),
                        px(0.0),
                        px(280.0),
                        px(140.0),
                    )))
                    .paint(white())
                    .build(tree, root)
                    .expect("外滚动容器");
                let inner = NodeBuilder::boxed()
                    .style(scroll_style(LogicalRect::new(
                        px(8.0),
                        px(8.0),
                        px(200.0),
                        px(100.0),
                    )))
                    .paint(white())
                    .build(tree, outer)
                    .expect("内滚动容器");
                for row in 0..8u32 {
                    tile(LogicalRect::new(
                        px(2.0),
                        px(row as f32 * 22.0),
                        px(180.0),
                        px(18.0),
                    ))
                    .build(tree, inner)
                    .expect("滚动行");
                }
                let mut canvas =
                    Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(90.0)));
                canvas.push_quad(Quad {
                    bounds: LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0)),
                    corner_radius: [px(0.0); 4],
                    paint: QuadPaint::Solid {
                        fill: Color::WHITE,
                        border: None,
                    },
                });
                let canvas_node = NodeBuilder::canvas(canvas)
                    .layout_override(LogicalRect::new(px(6.0), px(60.0), px(120.0), px(90.0)))
                    .build(tree, inner)
                    .expect("画布");
                let anchor = tile(LogicalRect::new(px(320.0), px(24.0), px(80.0), px(24.0)))
                    .build(tree, root)
                    .expect("popup 锚点");
                (outer, inner, canvas_node, anchor)
            };
            let outer_scroll = app
                .app_mut()
                .make_scroll(window, outer, ScrollConfig::default())
                .expect("外滚动");
            app.app_mut()
                .set_scroll_content(&outer_scroll, LogicalSize::new(px(280.0), px(600.0)))
                .expect("外滚动内容");
            let inner_scroll = app
                .app_mut()
                .make_scroll(window, inner, ScrollConfig::default())
                .expect("内滚动");
            app.app_mut()
                .set_scroll_content(&inner_scroll, LogicalSize::new(px(200.0), px(500.0)))
                .expect("内滚动内容");

            app.drain().expect("首帧");
            assert_scene_mirrors_store(&app);
            let baked = scene_of(&app)
                .chunks()
                .iter()
                .filter(|chunk| chunk.bake != LogicalPoint::ZERO)
                .count();
            assert!(
                baked > 0,
                "嵌套滚动/偏移节点必须产生非零 bake，否则 B5 回归没有覆盖面"
            );
            let canvas_chunk = app
                .app()
                .window(window)
                .expect("窗口")
                .tree()
                .chunk_of(canvas_node)
                .expect("画布 chunk");
            let canvas_snapshot = scene_of(&app).chunk(canvas_chunk).expect("画布快照");
            assert_eq!(
                canvas_snapshot.bake,
                app.app()
                    .window(window)
                    .expect("窗口")
                    .scene()
                    .chunk_bake(canvas_chunk)
            );
            assert_ne!(
                canvas_snapshot.flags & CHUNK_FLAG_SCREEN_BAKED,
                0,
                "裁剪 canvas 必须保留 screen-baked 标记"
            );

            app.app_mut()
                .scroll_to(&inner_scroll, LogicalPoint::new(px(0.0), px(37.0)))
                .expect("内滚动");
            app.drain().expect("内滚动帧");
            assert_scene_mirrors_store(&app);

            app.app_mut()
                .scroll_to(&outer_scroll, LogicalPoint::new(px(0.0), px(53.0)))
                .expect("外滚动");
            app.drain().expect("外滚动帧");
            assert_scene_mirrors_store(&app);

            let chunks_before_popup = scene_of(&app).chunks().len();
            let mut spec = PopupSpec::new(Anchor::Node { node: anchor }, PlacementSpec::default());
            spec.animation = PopupAnimation::None;
            let mut popup_child = None;
            app.app_mut()
                .open_popup(
                    window,
                    spec,
                    |app, window, content| {
                        let child =
                            tile(LogicalRect::new(px(4.0), px(6.0), px(160.0), px(80.0)))
                                .build(app.window_mut(window).expect("窗口").tree_mut(), content)?;
                        popup_child = Some(child);
                        Ok(())
                    },
                    None,
                )
                .expect("打开 popup");
            for _ in 0..4 {
                app.drain().expect("popup 帧");
            }
            assert_scene_mirrors_store(&app);
            let popup_child = popup_child.expect("popup 内容闭包必须创建节点");
            assert!(
                scene_of(&app).chunks().len() > chunks_before_popup,
                "popup 内容必须进入 Scene 快照"
            );
            let popup_chunk = app
                .app()
                .window(window)
                .expect("窗口")
                .tree()
                .chunk_of(popup_child)
                .expect("popup 内容节点必须分配 chunk");
            let scene = scene_of(&app);
            assert!(
                scene.order().contains(&popup_chunk),
                "popup 节点的 chunk 必须进入 Scene 绘制序"
            );
            let popup_snapshot = scene
                .chunk(popup_chunk)
                .expect("popup 节点的 chunk 必须在 Scene 快照中");
            assert!(
                !popup_snapshot.payload.is_empty(),
                "popup chunk 必须携带图元，而不是只有槽位增长"
            );
            assert_ne!(
                popup_snapshot.bake,
                LogicalPoint::ZERO,
                "popup 偏移必须体现在 Scene 快照的 bake 中（B5 语义）"
            );
            assert!(
                scene_of(&app)
                    .chunks()
                    .iter()
                    .any(|chunk| chunk.bake != LogicalPoint::ZERO),
                "popup 帧仍必须保留非零 bake"
            );
            assert!(
                scene_of(&app).chunks().iter().any(|chunk| chunk
                    .payload
                    .iter()
                    .any(|primitive| matches!(primitive, Primitive::Canvas(_)))),
                "Scene 快照必须包含 canvas 图元"
            );
        }
    }
}
