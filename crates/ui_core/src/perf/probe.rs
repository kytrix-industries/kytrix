use std::{cell::RefCell, time::Instant};

use super::profile::{AtlasPageProfile, AtlasProfile, FrameClass, FrameProfile, Segment};
use crate::{
    render::timer::GpuTimings,
    text::atlas::GlyphAtlasSnapshot,
    window::{FrameIndex, WindowId},
};

const INSTANCE_BYTES: u64 = size_of::<crate::paint::instance::GpuPrimitive>() as u64;
const ATLAS_SAMPLE_FRAMES: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleReason {
    A11y,
    Deferred,
}

impl IdleReason {
    const fn class(self) -> FrameClass {
        match self {
            Self::A11y => FrameClass::A11y,
            Self::Deferred => FrameClass::Deferred,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PendingInput {
    dispatch_ns: u64,
    action_ns: u64,
    events: u32,
}

struct ProbeState {
    open: bool,
    tagged: bool,
    started: Option<Instant>,
    profile: FrameProfile,
    pending_classes: ahash::HashMap<u32, FrameClass>,
    pending_input: ahash::HashMap<u32, PendingInput>,
    idle_reason: Option<IdleReason>,
    atlas: Option<AtlasProfile>,
    atlas_frames: u32,
    atlas_generation: Option<(u32, u32)>,
    atlas_forced: bool,
}

thread_local! {
    static PROBE: RefCell<ProbeState> = RefCell::new(ProbeState {
        open: false,
        tagged: false,
        started: None,
        profile: FrameProfile::default(),
        pending_classes: ahash::HashMap::default(),
        pending_input: ahash::HashMap::default(),
        idle_reason: None,
        atlas: None,
        atlas_frames: 0,
        atlas_generation: None,
        atlas_forced: false,
    });
    static ACTION_SCOPES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

fn elapsed_ns(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

pub(crate) fn tag_next_frame_class(window: WindowId, class: FrameClass) {
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        probe.pending_classes.insert(window.to_bits(), class);
    });
}

pub(crate) fn forget_window(window: WindowId) {
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        let _ = probe.pending_classes.remove(&window.to_bits());
        let _ = probe.pending_input.remove(&window.to_bits());
    });
}

pub(crate) fn note_input_dispatch(
    window: WindowId,
    dispatch: std::time::Duration,
    action: std::time::Duration,
) {
    let dispatch = u64::try_from(dispatch.as_nanos()).unwrap_or(u64::MAX);
    let action = u64::try_from(action.as_nanos()).unwrap_or(u64::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        let pending = probe.pending_input.entry(window.to_bits()).or_default();
        pending.dispatch_ns = pending.dispatch_ns.saturating_add(dispatch);
        pending.action_ns = pending.action_ns.saturating_add(action);
        pending.events = pending.events.saturating_add(1);
    });
}

pub(crate) fn begin_input_action_scope() {
    ACTION_SCOPES.with(|scopes| {
        let Ok(mut scopes) = scopes.try_borrow_mut() else {
            return;
        };
        scopes.push(0);
    });
}

pub(crate) fn note_input_action(elapsed: std::time::Duration) {
    let elapsed = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
    ACTION_SCOPES.with(|scopes| {
        let Ok(mut scopes) = scopes.try_borrow_mut() else {
            return;
        };
        if let Some(scope) = scopes.last_mut() {
            *scope = scope.saturating_add(elapsed);
        }
    });
}

pub(crate) fn end_input_action_scope() -> std::time::Duration {
    ACTION_SCOPES.with(|scopes| {
        let Ok(mut scopes) = scopes.try_borrow_mut() else {
            return std::time::Duration::ZERO;
        };
        scopes
            .pop()
            .map_or(std::time::Duration::ZERO, std::time::Duration::from_nanos)
    })
}

pub(crate) fn note_idle_reason(reason: IdleReason) {
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        probe.idle_reason = Some(reason);
    });
}

pub fn request_atlas_snapshot() {
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        probe.atlas_forced = true;
    });
}

pub(crate) fn atlas_sample_due(glyph_generation: u32, color_generation: u32) -> bool {
    let generation = (glyph_generation, color_generation);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return false;
        };
        probe.atlas_frames = probe.atlas_frames.saturating_add(1);
        let due = probe.atlas_forced
            || probe.atlas_generation != Some(generation)
            || probe.atlas_frames >= ATLAS_SAMPLE_FRAMES;
        if due {
            probe.atlas_forced = false;
            probe.atlas_frames = 0;
            probe.atlas_generation = Some(generation);
        }
        due
    })
}

pub(crate) fn begin_frame(window: WindowId) {
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        let tagged = probe.pending_classes.remove(&window.to_bits());
        let input = probe
            .pending_input
            .remove(&window.to_bits())
            .unwrap_or_default();
        probe.profile = FrameProfile {
            window: window.to_bits(),
            frame_class: tagged.unwrap_or(if input.events > 0 {
                FrameClass::Input
            } else {
                FrameClass::Incremental
            }),
            input_dispatch_ns: input.dispatch_ns,
            input_action_ns: input.action_ns,
            input_events: input.events,
            ..FrameProfile::default()
        };
        probe.tagged = tagged.is_some();
        probe.idle_reason = None;
        probe.started = Some(Instant::now());
        probe.open = true;
    });
}

pub(crate) fn note_stage(segment: Segment, started: Instant) {
    note_elapsed(segment, started.elapsed());
}

pub(crate) fn note_elapsed(segment: Segment, elapsed: std::time::Duration) {
    let elapsed = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        let slot = match segment {
            Segment::Pre => &mut profile.pre_ns,
            Segment::Styles => &mut profile.styles_ns,
            Segment::Text => &mut profile.text_ns,
            Segment::TextFanout => &mut profile.text_fanout_ns,
            Segment::TextShape => &mut profile.text_shape_ns,
            Segment::TextRegen => &mut profile.text_regen_ns,
            Segment::TextUpload => &mut profile.text_upload_ns,
            Segment::Layout => &mut profile.layout_ns,
            Segment::Paint => &mut profile.paint_ns,
            Segment::Order => &mut profile.order_ns,
            Segment::Delta => &mut profile.delta_ns,
            Segment::Absorb => &mut profile.absorb_ns,
            Segment::Encode => &mut profile.encode_ns,
            Segment::Compose => &mut profile.compose_ns,
            Segment::Submit => &mut profile.submit_ns,
            Segment::A11y => &mut profile.a11y_ns,
            Segment::Focus => &mut profile.focus_ns,
            Segment::PaintPrologue => &mut profile.paint_prologue_ns,
            Segment::Settle => &mut profile.settle_ns,
            Segment::Commit => &mut profile.commit_ns,
            Segment::Trailing => &mut profile.trailing_ns,
        };
        *slot = slot.saturating_add(elapsed);
    });
}

pub(crate) fn mark(segment: Segment, cursor: &mut Instant) {
    let now = Instant::now();
    note_elapsed(segment, now.saturating_duration_since(*cursor));
    *cursor = now;
}

pub(crate) fn note_instance_reencoded(written_bytes: usize) {
    let bytes = u64::try_from(written_bytes).unwrap_or(u64::MAX);
    let count = bytes / INSTANCE_BYTES;
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.instance_reencoded = Some(
            profile
                .instance_reencoded
                .unwrap_or(0)
                .saturating_add(count),
        );
        profile.instance_bytes_patched = Some(
            profile
                .instance_bytes_patched
                .unwrap_or(0)
                .saturating_add(bytes),
        );
    });
}

pub(crate) fn note_effect_work(updates: usize, repaints: usize) {
    let updates = u32::try_from(updates).unwrap_or(u32::MAX);
    let repaints = u32::try_from(repaints).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.effect_updates = Some(profile.effect_updates.unwrap_or(0).saturating_add(updates));
        profile.effect_repaints = Some(
            profile
                .effect_repaints
                .unwrap_or(0)
                .saturating_add(repaints),
        );
    });
}

pub(crate) fn note_cache_invalidations(count: usize) {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        if count > 0 {
            profile.cache_invalidations = Some(
                profile
                    .cache_invalidations
                    .unwrap_or(0)
                    .saturating_add(count),
            );
        }
    });
}

pub(crate) fn note_paint_counts(scanned: usize, emitted: usize) {
    let scanned = u32::try_from(scanned).unwrap_or(u32::MAX);
    let emitted = u32::try_from(emitted).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.paint_scanned = Some(profile.paint_scanned.unwrap_or(0).saturating_add(scanned));
        profile.paint_emitted = Some(profile.paint_emitted.unwrap_or(0).saturating_add(emitted));
    });
}

pub(crate) fn note_order_work(splice_roots: usize, touched: usize, released: usize, rebuilt: bool) {
    let splice_roots = u32::try_from(splice_roots).unwrap_or(u32::MAX);
    let touched = u32::try_from(touched).unwrap_or(u32::MAX);
    let released = u32::try_from(released).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.paint_order_splice_roots = Some(splice_roots);
        profile.paint_order_touched = Some(touched);
        profile.paint_order_released = Some(released);
        profile.paint_order_rebuild = Some(profile.paint_order_rebuild.unwrap_or(false) || rebuilt);
    });
}

pub(crate) fn note_compose_counts(encoded_chunks: usize, reused_segments: usize) {
    let encoded = u32::try_from(encoded_chunks).unwrap_or(u32::MAX);
    let reused = u32::try_from(reused_segments).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.encoded_chunks = Some(encoded);
        profile.reused_segments = Some(reused);
    });
}

pub(crate) fn note_paint_chunks(created: usize, cleared: usize) {
    let created = u32::try_from(created).unwrap_or(u32::MAX);
    let cleared = u32::try_from(cleared).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.paint_chunks_created = Some(
            profile
                .paint_chunks_created
                .unwrap_or(0)
                .saturating_add(created),
        );
        profile.paint_chunks_cleared = Some(
            profile
                .paint_chunks_cleared
                .unwrap_or(0)
                .saturating_add(cleared),
        );
    });
}

pub(crate) fn note_text_work(shaped: usize, laid: usize, reused: usize, rasterized: usize) {
    let shaped = u32::try_from(shaped).unwrap_or(u32::MAX);
    let laid = u32::try_from(laid).unwrap_or(u32::MAX);
    let reused = u32::try_from(reused).unwrap_or(u32::MAX);
    let rasterized = u32::try_from(rasterized).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.text_shaped = Some(profile.text_shaped.unwrap_or(0).saturating_add(shaped));
        profile.text_laid = Some(profile.text_laid.unwrap_or(0).saturating_add(laid));
        profile.text_reused = Some(profile.text_reused.unwrap_or(0).saturating_add(reused));
        profile.text_rasterized = Some(
            profile
                .text_rasterized
                .unwrap_or(0)
                .saturating_add(rasterized),
        );
    });
}

pub(crate) fn note_text_stale(stale: usize) {
    let stale = u32::try_from(stale).unwrap_or(u32::MAX);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        let profile = &mut probe.profile;
        profile.text_stale = Some(profile.text_stale.unwrap_or(0).saturating_add(stale));
    });
}

pub(crate) fn promote_class(class: FrameClass) {
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if !probe.open {
            return;
        }
        if class.rank() > probe.profile.frame_class.rank() {
            probe.profile.frame_class = class;
        }
    });
}

pub(crate) fn finish(
    committed: bool,
    window: Option<&crate::window::Window>,
) -> Option<FrameProfile> {
    let mut profile = PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return None;
        };
        if !probe.open {
            return None;
        }
        probe.open = false;
        let started = probe.started.take()?;
        let mut profile = probe.profile;
        profile.total_ns = elapsed_ns(started);
        profile.input_submit_ns = if profile.input_events == 0 {
            profile.input_action_ns = 0;
            0
        } else {
            profile.input_dispatch_ns
                + profile.styles_ns
                + profile.text_ns
                + profile.layout_ns
                + profile.paint_ns
                + profile.delta_ns
                + profile.absorb_ns
                + profile.encode_ns
        };
        profile.other_ns = profile.total_ns.saturating_sub(profile.summed_segment_ns());
        let idle_reason = probe.idle_reason.take();
        if !committed {
            profile.frame_class = idle_reason.map_or_else(
                || {
                    if probe.tagged {
                        profile.frame_class
                    } else {
                        FrameClass::Idle
                    }
                },
                IdleReason::class,
            );
        }
        Some(profile)
    })?;
    if committed && let Some(window) = window {
        let frame = window.frame_index();
        apply_observation(
            &mut profile,
            crate::window::record::render_stats(window),
            frame,
        );
        apply_timings(
            &mut profile,
            crate::window::record::gpu_timings(window),
            frame,
        );
    }
    Some(profile)
}

pub(crate) fn attach_atlas(profile: &mut FrameProfile, sample: Option<&GlyphAtlasSnapshot>) {
    let sampled = sample.map(atlas_profile);
    PROBE.with(|probe| {
        let Ok(mut probe) = probe.try_borrow_mut() else {
            return;
        };
        if let Some(atlas) = sampled {
            probe.atlas = Some(atlas);
        }
        profile.atlas = probe.atlas;
    });
}

fn atlas_profile(atlas: &GlyphAtlasSnapshot) -> AtlasProfile {
    AtlasProfile {
        glyph: AtlasPageProfile {
            width: atlas.glyph_page.0,
            height: atlas.glyph_page.1,
            capacity_bytes: atlas.glyph_capacity_bytes,
            used_bytes: atlas.glyph_used_bytes,
            tiles: atlas.glyph_tiles,
            generation: atlas.glyph_generation,
        },
        color: AtlasPageProfile {
            width: atlas.color_page.0,
            height: atlas.color_page.1,
            capacity_bytes: atlas.color_capacity_bytes,
            used_bytes: atlas.color_used_bytes,
            tiles: atlas.color_tiles,
            generation: atlas.color_generation,
        },
        eviction_epoch: atlas.eviction_epoch,
        total_rasters: atlas.total_rasters,
        total_evictions: atlas.total_evictions,
        pages: atlas.page_count,
        color_pages: atlas.color_page_count,
        atlas_epoch: atlas.atlas_epoch,
        color_atlas_epoch: atlas.color_atlas_epoch,
        page_epoch: atlas.page_epoch,
        total_misses: atlas.total_misses,
        total_page_opens: atlas.total_page_opens,
        total_epoch_bumps: atlas.total_epoch_bumps,
        total_fanout: atlas.total_fanout,
        sample_rasters: atlas.sample.rasters,
        sample_misses: atlas.sample.misses,
        sample_evictions: atlas.sample.evictions,
        sample_fanout: atlas.sample.fanout,
    }
}

pub(crate) fn apply_observation(
    profile: &mut FrameProfile,
    stats: crate::render::RenderStats,
    frame: FrameIndex,
) {
    if stats.frame != Some(frame) {
        return;
    }
    profile.draw_calls = Some(stats.draw_calls);
    profile.instances = Some(stats.instances);
    profile.solid_draws = Some(stats.solid_draws);
    profile.rounded_draws = Some(stats.rounded_draws);
    profile.shadow_draws = Some(stats.shadow_draws);
    profile.clip_interp_draws = Some(stats.clip_interp_draws);
    profile.text_run_draws = Some(stats.text_run_draws);
    profile.clip_draws = Some(stats.clip_draws);
    profile.clip_baked_draws = Some(stats.clip_baked_draws);
    profile.clipped_px = Some(stats.clipped_px);
    profile.approximate_clips = Some(stats.approximate_clips);
    profile.glyph_runs = Some(stats.glyph_runs);
    profile.glyph_quads = Some(stats.glyph_quads);
    profile.glyph_run_bytes_uploaded =
        Some(u64::try_from(stats.glyph_run_bytes_uploaded).unwrap_or(u64::MAX));
    profile.glyph_quad_bytes_uploaded =
        Some(u64::try_from(stats.glyph_quad_bytes_uploaded).unwrap_or(u64::MAX));
    profile.instance_bytes_uploaded =
        Some(u64::try_from(stats.instance_bytes_uploaded).unwrap_or(u64::MAX));
    profile.geometry_uploaded_bytes =
        Some(u64::try_from(stats.geometry_uploaded_bytes).unwrap_or(u64::MAX));
    profile.clip_ops = Some(stats.clip_ops);
    profile.cache_hits = Some(stats.cache_hits);
    profile.cache_misses = Some(stats.cache_misses);
    profile.damage_rects = stats.damage_rects;
    profile.copy_rects = stats.copy_rects;
    profile.blit_bytes = stats.blit_bytes;
    profile.full_blit = stats.full_blit;
    profile.present_full = stats.present_full;
}

pub(crate) fn apply_timings(
    profile: &mut FrameProfile,
    timings: Option<GpuTimings>,
    frame: FrameIndex,
) {
    let Some(timings) = timings else {
        return;
    };
    if timings.frame != frame {
        return;
    }
    profile.gpu_ns = timings.gpu_ns;
    profile.upload_cpu_ns = timings.upload_cpu_ns;
    profile.present_cpu_ns = timings.present_cpu_ns;
}

#[must_use]
pub(crate) struct StageGuard {
    segment: Segment,
    started: Instant,
}

impl StageGuard {
    pub(crate) fn new(segment: Segment) -> Self {
        Self {
            segment,
            started: Instant::now(),
        }
    }
}

impl Drop for StageGuard {
    fn drop(&mut self) {
        note_stage(self.segment, self.started);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        ATLAS_SAMPLE_FRAMES, IdleReason, StageGuard, apply_observation, apply_timings,
        atlas_sample_due, attach_atlas, begin_frame, begin_input_action_scope,
        end_input_action_scope, finish, forget_window, mark, note_effect_work, note_elapsed,
        note_idle_reason, note_input_action, note_input_dispatch, note_instance_reencoded,
        note_paint_counts, note_stage, promote_class, request_atlas_snapshot, tag_next_frame_class,
    };
    use crate::{
        app::App,
        math::{LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{color::Color, style::PaintSpec},
        perf::profile::{FrameClass, FrameProfile, Segment},
        render::{RenderStats, timer::GpuTimings},
        text::atlas::GlyphAtlasSnapshot,
        window::{FrameIndex, FrameOutcome, WindowId, WindowOptions},
    };

    fn window(bits: u32) -> WindowId {
        WindowId::from_raw(bits)
    }

    fn app_with_painted_node() -> (App, WindowId, NodeId) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let mut app = App::new(runtime.handle().clone());
        let window = app.create_window(WindowOptions {
            title: smol_str::SmolStr::new_static("tagged frame"),
            size: LogicalSize::new(px(160.0), px(120.0)),
            ..WindowOptions::default()
        });
        let root = app.window(window).expect("窗口存在").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(16.0), px(16.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(app.window_mut(window).expect("窗口存在").tree_mut(), root)
            .expect("节点");
        (app, window, node)
    }

    fn atlas_snapshot() -> GlyphAtlasSnapshot {
        GlyphAtlasSnapshot {
            glyph_page: (256, 256),
            glyph_capacity_bytes: 65_536,
            glyph_used_bytes: 1_024,
            glyph_tiles: 4,
            glyph_generation: 2,
            eviction_epoch: 3,
            total_rasters: 10,
            total_evictions: 1,
            color_page: (0, 0),
            color_capacity_bytes: 0,
            color_used_bytes: 0,
            color_tiles: 0,
            color_generation: 0,
            page_count: 1,
            color_page_count: 1,
            atlas_epoch: 2,
            color_atlas_epoch: 0,
            page_epoch: 2,
            total_misses: 3,
            total_page_opens: 0,
            total_epoch_bumps: 0,
            total_fanout: 0,
            sample: crate::text::atlas::GlyphFrameStats {
                rasters: 6,
                misses: 2,
                evictions: 1,
                page_opens: 0,
                epoch_bumps: 0,
                fanout: 0,
            },
        }
    }

    #[test]
    fn a_frame_accumulates_stages_counters_and_its_window() {
        begin_frame(window(1));
        note_instance_reencoded(384);
        let started = Instant::now()
            .checked_sub(Duration::from_millis(2))
            .expect("instant subtraction");
        note_stage(Segment::Text, started);
        let profile = finish(true, None).expect("open frame");
        assert_eq!(profile.window, 1);
        assert_eq!(profile.frame_class, FrameClass::Incremental);
        assert_eq!(profile.instance_reencoded, Some(3));
        assert_eq!(profile.instance_bytes_patched, Some(384));
        assert!(profile.text_ns >= 2_000_000);
        assert!(profile.total_ns > 0);
    }

    #[test]
    fn an_unmeasured_reencoded_count_and_byte_count_stay_absent() {
        begin_frame(window(1));
        let profile = finish(true, None).expect("open frame");
        assert_eq!(profile.instance_reencoded, None);
        assert_eq!(profile.instance_bytes_patched, None);
    }

    #[test]
    fn effect_updates_and_repaints_are_counted_separately() {
        begin_frame(window(1));
        let untouched = finish(true, None).expect("frame without effect work");
        assert_eq!(untouched.effect_updates, None);
        assert_eq!(untouched.effect_repaints, None);

        begin_frame(window(1));
        note_effect_work(3, 1);
        note_effect_work(2, 0);
        let profile = finish(true, None).expect("open frame");
        assert_eq!(profile.effect_updates, Some(5));
        assert_eq!(profile.effect_repaints, Some(1));
        assert_eq!(profile.instance_reencoded, None);
    }

    #[test]
    fn paint_counts_accumulate_and_stay_absent_without_a_producer() {
        begin_frame(window(1));
        let untouched = finish(true, None).expect("frame without paint counts");
        assert_eq!(untouched.paint_scanned, None);
        assert_eq!(untouched.paint_emitted, None);

        begin_frame(window(1));
        note_paint_counts(7, 3);
        note_paint_counts(2, 1);
        let profile = finish(true, None).expect("frame with paint counts");
        assert_eq!(profile.paint_scanned, Some(9));
        assert_eq!(profile.paint_emitted, Some(4));
    }

    #[test]
    fn a_second_frame_resets_every_counter_and_segment() {
        begin_frame(window(1));
        note_instance_reencoded(640);
        promote_class(FrameClass::Full);
        let first = finish(true, None).expect("first frame");
        assert_eq!(first.frame_class, FrameClass::Full);

        begin_frame(window(2));
        let second = finish(true, None).expect("second frame");
        assert_eq!(second.window, 2);
        assert_eq!(second.instance_reencoded, None);
        assert_eq!(second.instance_bytes_patched, None);
        assert_eq!(second.paint_scanned, None);
        assert_eq!(second.paint_emitted, None);
        assert_eq!(second.text_ns, 0);
        assert_eq!(second.pre_ns, 0);
        assert_eq!(second.focus_ns, 0);
        assert_eq!(second.paint_prologue_ns, 0);
        assert_eq!(second.settle_ns, 0);
        assert_eq!(second.commit_ns, 0);
        assert_eq!(second.trailing_ns, 0);
        assert_eq!(
            second.other_ns, second.total_ns,
            "没有分段的一帧，残余必须等于整帧"
        );
        assert_eq!(second.frame_class, FrameClass::Incremental);
        assert!(second.gpu_ns.is_none());
    }

    #[test]
    fn a_cursor_mark_accumulates_into_its_segment_and_the_residual_is_other() {
        begin_frame(window(1));
        let mut cursor = Instant::now()
            .checked_sub(Duration::from_millis(2))
            .expect("instant subtraction");
        mark(Segment::Pre, &mut cursor);
        mark(Segment::Focus, &mut cursor);
        let profile = finish(true, None).expect("open frame");
        assert!(profile.pre_ns >= 2_000_000, "第一次打点必须归入 pre");
        assert!(profile.focus_ns > 0, "第二次打点从游标续算，必须非零");
        assert_eq!(
            profile.other_ns,
            profile.total_ns.saturating_sub(profile.summed_segment_ns())
        );
        assert!(profile.other_ns < profile.total_ns);
        assert_eq!(profile.commit_ns, 0);
    }

    #[test]
    fn nested_stages_are_recorded_but_never_inflate_the_residual() {
        begin_frame(window(1));
        note_elapsed(Segment::Commit, Duration::from_micros(300));
        note_elapsed(Segment::Compose, Duration::from_micros(100));
        note_elapsed(Segment::Submit, Duration::from_micros(150));
        note_elapsed(Segment::Paint, Duration::from_micros(200));
        note_elapsed(Segment::Order, Duration::from_micros(50));
        std::thread::sleep(Duration::from_millis(1));
        let profile = finish(true, None).expect("open frame");
        assert_eq!(profile.commit_ns, 300_000);
        assert_eq!(profile.order_ns, 50_000);
        assert_eq!(
            profile.summed_segment_ns(),
            450_000,
            "commit 包 compose/submit、order 在 paint 内，两者只作为嵌套诊断字段"
        );
        assert!(profile.summed_segment_ns() <= profile.total_ns);
        assert_eq!(
            profile.other_ns,
            profile.total_ns - profile.summed_segment_ns()
        );
    }

    #[test]
    fn a_tagged_class_applies_to_exactly_one_frame() {
        tag_next_frame_class(window(1), FrameClass::Bulk);
        begin_frame(window(1));
        let tagged = finish(true, None).expect("tagged frame");
        assert_eq!(tagged.frame_class, FrameClass::Bulk);

        begin_frame(window(1));
        let untagged = finish(true, None).expect("next frame");
        assert_eq!(untagged.frame_class, FrameClass::Incremental);
    }

    #[test]
    fn a_tag_waits_for_its_own_window() {
        tag_next_frame_class(window(2), FrameClass::Bulk);
        begin_frame(window(1));
        let other = finish(true, None).expect("other window frame");
        assert_eq!(other.frame_class, FrameClass::Incremental);

        begin_frame(window(2));
        let tagged = finish(true, None).expect("tagged window frame");
        assert_eq!(tagged.frame_class, FrameClass::Bulk);
    }

    #[test]
    fn an_idle_outcome_does_not_override_a_tagged_class() {
        tag_next_frame_class(window(1), FrameClass::Bulk);
        begin_frame(window(1));
        let tagged_idle = finish(false, None).expect("tagged idle frame");
        assert_eq!(tagged_idle.frame_class, FrameClass::Bulk);

        begin_frame(window(1));
        let idle = finish(false, None).expect("untagged idle frame");
        assert_eq!(idle.frame_class, FrameClass::Idle);
    }

    #[test]
    fn an_input_tag_applies_to_the_next_begun_frame_only() {
        tag_next_frame_class(window(1), FrameClass::Input);
        begin_frame(window(1));
        let idle = finish(false, None).expect("tagged idle frame");
        assert_eq!(idle.frame_class, FrameClass::Input);

        begin_frame(window(1));
        let committed = finish(true, None).expect("next committed frame");
        assert_eq!(committed.frame_class, FrameClass::Incremental);
    }

    #[test]
    fn a_latched_input_turn_is_the_next_frame_submit_cost_and_nothing_else() {
        note_input_dispatch(
            window(1),
            Duration::from_micros(40),
            Duration::from_micros(15),
        );
        note_input_dispatch(
            window(1),
            Duration::from_micros(20),
            Duration::from_micros(5),
        );
        begin_frame(window(1));
        note_elapsed(Segment::Pre, Duration::from_micros(900));
        note_elapsed(Segment::Styles, Duration::from_micros(100));
        note_elapsed(Segment::Layout, Duration::from_micros(60));
        note_elapsed(Segment::Paint, Duration::from_micros(200));
        note_elapsed(Segment::Order, Duration::from_micros(70));
        note_elapsed(Segment::Delta, Duration::from_micros(80));
        note_elapsed(Segment::Encode, Duration::from_micros(20));
        note_elapsed(Segment::Commit, Duration::from_micros(500));
        let profile = finish(true, None).expect("open frame");
        assert_eq!(profile.frame_class, FrameClass::Input);
        assert_eq!(profile.input_events, 2);
        assert_eq!(profile.input_dispatch_ns, 60_000);
        assert_eq!(
            profile.input_action_ns, 20_000,
            "应用逻辑（action 回调 + focus repair）单独记账"
        );
        assert_eq!(
            profile.input_submit_ns,
            60_000 + 100_000 + 60_000 + 200_000 + 80_000 + 20_000,
            "T 只含 dispatch 与帧构建段（action 应用逻辑不进 T，order 嵌套在 paint 内、pre/commit 不进 T）"
        );

        begin_frame(window(1));
        let plain = finish(true, None).expect("frame without input");
        assert_eq!(plain.frame_class, FrameClass::Incremental);
        assert_eq!(plain.input_events, 0);
        assert_eq!(plain.input_dispatch_ns, 0);
        assert_eq!(plain.input_action_ns, 0);
        assert_eq!(
            plain.input_submit_ns, 0,
            "latch 只属于一帧，无输入帧 T 为 0"
        );
    }

    #[test]
    fn the_action_scope_accumulates_nested_application_work() {
        begin_input_action_scope();
        note_input_action(Duration::from_micros(10));
        begin_input_action_scope();
        note_input_action(Duration::from_micros(7));
        assert_eq!(end_input_action_scope(), Duration::from_micros(7));
        note_input_action(Duration::from_micros(3));
        assert_eq!(end_input_action_scope(), Duration::from_micros(13));
        note_input_action(Duration::from_micros(9));
        assert_eq!(end_input_action_scope(), Duration::ZERO, "作用域外忽略");
    }

    #[test]
    fn a_window_class_tag_wins_over_the_input_latch_but_keeps_its_cost() {
        tag_next_frame_class(window(1), FrameClass::Bulk);
        note_input_dispatch(window(1), Duration::from_micros(25), Duration::ZERO);
        begin_frame(window(1));
        note_elapsed(Segment::Styles, Duration::from_micros(50));
        let profile = finish(true, None).expect("tagged input frame");
        assert_eq!(profile.frame_class, FrameClass::Bulk);
        assert_eq!(profile.input_events, 1);
        assert_eq!(profile.input_submit_ns, 25_000 + 50_000);
    }

    #[test]
    fn a_forgotten_window_drops_its_pending_input_latch() {
        note_input_dispatch(window(7), Duration::from_micros(25), Duration::ZERO);
        forget_window(window(7));
        begin_frame(window(7));
        let profile = finish(true, None).expect("frame without input");
        assert_eq!(profile.frame_class, FrameClass::Incremental);
        assert_eq!(profile.input_events, 0);
        assert_eq!(profile.input_submit_ns, 0);
    }

    #[test]
    fn an_a11y_only_attempt_is_classified_as_a11y() {
        begin_frame(window(1));
        promote_class(FrameClass::Incremental);
        note_idle_reason(IdleReason::A11y);
        let profile = finish(false, None).expect("a11y-only frame");
        assert_eq!(profile.frame_class, FrameClass::A11y);
    }

    #[test]
    fn a_budget_deferred_attempt_is_classified_as_deferred() {
        begin_frame(window(1));
        note_idle_reason(IdleReason::Deferred);
        let profile = finish(false, None).expect("deferred frame");
        assert_eq!(profile.frame_class, FrameClass::Deferred);
    }

    #[test]
    fn an_idle_reason_does_not_leak_into_the_next_committed_frame() {
        begin_frame(window(1));
        note_idle_reason(IdleReason::Deferred);
        let _ = finish(false, None).expect("deferred frame");

        begin_frame(window(1));
        let committed = finish(true, None).expect("committed frame");
        assert_eq!(committed.frame_class, FrameClass::Incremental);
    }

    #[test]
    fn a_forgotten_window_drops_its_pending_tag() {
        tag_next_frame_class(window(7), FrameClass::Bulk);
        forget_window(window(7));
        begin_frame(window(7));
        let profile = finish(true, None).expect("untagged frame");
        assert_eq!(profile.frame_class, FrameClass::Incremental);
    }

    #[test]
    fn a_window_tag_reaches_the_next_begun_frame_only() {
        let (mut app, window, node) = app_with_painted_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");

        app.window_mut(window)
            .expect("窗口存在")
            .tag_next_frame_class(FrameClass::Bulk);
        assert!(app.request_node_repaint(window, node).expect("节点存在"));
        let outcome = app.frame(window).expect("窗口存在").expect("标记帧");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("标记帧 profile")
                .frame_class,
            FrameClass::Bulk
        );

        assert!(app.request_node_repaint(window, node).expect("节点存在"));
        let _ = app.frame(window).expect("窗口存在").expect("未标记帧");
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("未标记帧 profile")
                .frame_class,
            FrameClass::Incremental
        );
    }

    #[test]
    fn a_window_tag_survives_an_idle_frame() {
        let (mut app, window, _) = app_with_painted_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");

        app.window_mut(window)
            .expect("窗口存在")
            .tag_next_frame_class(FrameClass::Bulk);
        let outcome = app.frame(window).expect("窗口存在").expect("标记空闲帧");
        assert!(matches!(outcome, FrameOutcome::Idle));
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("标记空闲帧 profile")
                .frame_class,
            FrameClass::Bulk
        );

        let outcome = app.frame(window).expect("窗口存在").expect("下一个空闲帧");
        assert!(matches!(outcome, FrameOutcome::Idle));
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("下一个空闲帧 profile")
                .frame_class,
            FrameClass::Idle
        );
    }

    #[test]
    fn an_a11y_only_window_frame_is_classified_in_its_profile() {
        let (mut app, window, _) = app_with_painted_node();
        let outcome = app.frame(window).expect("窗口存在").expect("首帧");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        app.window_mut(window).expect("窗口存在").a11y_force_full();
        app.request_frame();
        let outcome = app.frame(window).expect("窗口存在").expect("a11y 帧");
        assert!(matches!(outcome, FrameOutcome::Idle));
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("a11y 帧 profile")
                .frame_class,
            FrameClass::A11y
        );
    }

    #[test]
    fn a_budget_deferred_window_frame_is_classified_in_its_profile() {
        let (mut app, window, node) = app_with_painted_node();
        app.window_mut(window)
            .expect("窗口存在")
            .set_frame_refresh_hz(60.0);
        let _ = app.frame(window).expect("窗口存在").expect("首帧");

        assert!(app.request_node_repaint(window, node).expect("节点存在"));
        let outcome = app.frame(window).expect("窗口存在").expect("推迟帧");
        assert!(matches!(outcome, FrameOutcome::Idle));
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("推迟帧 profile")
                .frame_class,
            FrameClass::Deferred
        );
    }

    #[test]
    fn promotion_never_downgrades_and_an_idle_outcome_overrides_it() {
        begin_frame(window(1));
        promote_class(FrameClass::Text);
        promote_class(FrameClass::Incremental);
        promote_class(FrameClass::Structural);
        let profile = finish(true, None).expect("committed frame");
        assert_eq!(profile.frame_class, FrameClass::Structural);

        begin_frame(window(1));
        promote_class(FrameClass::Full);
        let idle = finish(false, None).expect("idle frame");
        assert_eq!(idle.frame_class, FrameClass::Idle);
    }

    #[test]
    fn a_stage_guard_marks_its_segment_on_drop() {
        begin_frame(window(1));
        {
            let _guard = StageGuard::new(Segment::Paint);
            std::thread::sleep(Duration::from_millis(1));
        }
        let profile = finish(true, None).expect("open frame");
        assert!(profile.paint_ns >= 1_000_000);
        assert_eq!(profile.order_ns, 0);
    }

    #[test]
    fn marks_outside_a_frame_are_ignored() {
        let profile = finish(true, None);
        assert!(profile.is_none());
        note_instance_reencoded(9);
        begin_frame(window(3));
        note_stage(
            Segment::Layout,
            Instant::now()
                .checked_sub(Duration::from_millis(1))
                .expect("instant subtraction"),
        );
        let profile = finish(true, None).expect("open frame");
        assert_eq!(profile.window, 3);
        assert_eq!(profile.instance_reencoded, None);
        assert!(profile.layout_ns >= 1_000_000);
    }

    #[test]
    fn attaching_an_atlas_snapshot_never_extends_the_measured_segments() {
        begin_frame(window(1));
        let profile = finish(false, None).expect("open frame");
        assert!(profile.atlas.is_none());
        let mut decorated = profile;
        let snapshot = atlas_snapshot();
        attach_atlas(&mut decorated, Some(&snapshot));
        assert_eq!(decorated.total_ns, profile.total_ns);
        assert_eq!(decorated.frame_class, profile.frame_class);
        let atlas = decorated.atlas.expect("snapshot attached");
        assert_eq!(atlas.glyph.used_bytes, 1_024);
        assert_eq!(atlas.glyph.generation, 2);
        assert_eq!(atlas.total_rasters, 10);
    }

    #[test]
    fn a_frame_reuses_the_last_sampled_atlas_snapshot() {
        let mut sampled = FrameProfile::default();
        attach_atlas(&mut sampled, Some(&atlas_snapshot()));
        let expected = sampled.atlas.expect("sampled atlas");

        let mut unsampled = FrameProfile::default();
        attach_atlas(&mut unsampled, None);
        assert_eq!(unsampled.atlas, Some(expected), "未采样帧沿用最近一次采样");
    }

    #[test]
    fn an_atlas_snapshot_is_sampled_every_sixteen_frames_or_on_a_generation_change() {
        assert!(atlas_sample_due(1, 1), "第一帧必须采样");
        for _ in 0..ATLAS_SAMPLE_FRAMES - 1 {
            assert!(!atlas_sample_due(1, 1), "16 帧窗口内不得重复采样");
        }
        assert!(atlas_sample_due(1, 1), "满 16 帧必须重新采样");
        assert!(atlas_sample_due(2, 1), "generation 变化必须重新采样");
        assert!(!atlas_sample_due(2, 1));
    }

    #[test]
    fn a_forced_atlas_snapshot_is_sampled_on_the_next_frame() {
        let _ = atlas_sample_due(7, 7);
        assert!(!atlas_sample_due(7, 7));
        request_atlas_snapshot();
        assert!(atlas_sample_due(7, 7), "强制请求必须让下一帧采样");
        assert!(!atlas_sample_due(7, 7), "强制只生效一次");
    }

    #[test]
    fn an_observation_from_another_frame_is_not_attributed() {
        let mut profile = FrameProfile::default();
        let current = FrameIndex::from_raw(5);
        apply_observation(
            &mut profile,
            RenderStats {
                draw_calls: 7,
                instances: 9,
                ..RenderStats::default()
            },
            current,
        );
        assert_eq!(profile.draw_calls, None);
        assert_eq!(profile.instances, None);
        assert_eq!(profile.instance_bytes_uploaded, None);

        apply_observation(
            &mut profile,
            RenderStats {
                draw_calls: 7,
                instances: 9,
                solid_draws: 1,
                clip_draws: 1,
                clip_baked_draws: 0,
                clipped_px: 64,
                approximate_clips: 0,
                glyph_runs: 4,
                glyph_quads: 40,
                glyph_run_bytes_uploaded: 160,
                glyph_quad_bytes_uploaded: 960,
                instance_bytes_uploaded: 1_280,
                geometry_uploaded_bytes: 256,
                cache_hits: 0,
                cache_misses: 0,
                cache_content_draws: 0,
                cache_evictions: 0,
                clip_ops: 2,
                rounded_draws: 0,
                shadow_draws: 0,
                clip_interp_draws: 0,
                text_run_draws: 0,
                damage_rects: Some(2),
                copy_rects: Some(2),
                blit_bytes: Some(4_608),
                full_blit: Some(false),
                present_full: Some(false),
                frame: Some(current),
            },
            current,
        );
        assert_eq!(profile.draw_calls, Some(7));
        assert_eq!(profile.instances, Some(9));
        assert_eq!(profile.glyph_run_bytes_uploaded, Some(160));
        assert_eq!(profile.instance_bytes_uploaded, Some(1_280));
        assert_eq!(profile.geometry_uploaded_bytes, Some(256));
        assert_eq!(profile.clip_ops, Some(2));
        assert_eq!(profile.damage_rects, Some(2));
        assert_eq!(profile.copy_rects, Some(2));
        assert_eq!(profile.blit_bytes, Some(4_608));
        assert_eq!(profile.full_blit, Some(false));
        assert_eq!(profile.present_full, Some(false));
    }

    #[test]
    fn gpu_timings_from_another_frame_are_not_attributed() {
        let mut profile = FrameProfile::default();
        let current = FrameIndex::from_raw(5);
        apply_timings(
            &mut profile,
            Some(GpuTimings {
                frame: FrameIndex::from_raw(4),
                upload_cpu_ns: Some(1),
                gpu_ns: Some(2),
                present_cpu_ns: Some(3),
            }),
            current,
        );
        assert_eq!(profile.gpu_ns, None);
        assert_eq!(profile.upload_cpu_ns, None);
        assert_eq!(profile.present_cpu_ns, None);

        apply_timings(
            &mut profile,
            Some(GpuTimings {
                frame: current,
                upload_cpu_ns: Some(10),
                gpu_ns: Some(20),
                present_cpu_ns: Some(30),
            }),
            current,
        );
        assert_eq!(profile.gpu_ns, Some(20));
        assert_eq!(profile.upload_cpu_ns, Some(10));
        assert_eq!(profile.present_cpu_ns, Some(30));
    }

    #[test]
    fn a_window_without_a_renderer_reports_no_render_observation() {
        let (mut app, window, _) = app_with_painted_node();
        let outcome = app.frame(window).expect("窗口存在").expect("帧");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        let profile = *app
            .window(window)
            .expect("窗口存在")
            .frame_profile()
            .expect("profile");
        assert_eq!(profile.draw_calls, None);
        assert_eq!(profile.instances, None);
        assert_eq!(profile.instance_bytes_uploaded, None);
        assert_eq!(profile.geometry_uploaded_bytes, None);
        assert_eq!(profile.clip_ops, None);
        assert_eq!(profile.gpu_ns, None);
        assert_eq!(profile.damage_rects, None, "离屏无 damage");
        assert_eq!(profile.copy_rects, None, "离屏无 copy");
        assert_eq!(profile.blit_bytes, None, "离屏无 blit");
        assert_eq!(profile.full_blit, None, "离屏无 full_blit");
        assert_eq!(profile.present_full, None, "离屏无 present_full");
    }

    #[test]
    fn a_synchronous_renderer_observation_names_the_committed_frame() {
        let (mut app, window, _) = app_with_painted_node();
        app.window_mut(window)
            .expect("窗口存在")
            .enable_offscreen_renderer()
            .expect("离屏渲染器");
        let outcome = app.frame(window).expect("窗口存在").expect("帧");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        let profile = *app
            .window(window)
            .expect("窗口存在")
            .frame_profile()
            .expect("profile");
        assert!(profile.draw_calls.is_some_and(|calls| calls > 0));
        assert!(profile.instances.is_some_and(|instances| instances > 0));
        assert!(profile.instance_bytes_uploaded.is_some());
        assert!(profile.geometry_uploaded_bytes.is_some());
        assert!(profile.clip_ops.is_some());
        assert_eq!(profile.damage_rects, None);
        assert_eq!(profile.copy_rects, None);
        assert_eq!(profile.blit_bytes, None);
        assert_eq!(profile.full_blit, None);
        assert_eq!(profile.present_full, None);
    }

    #[test]
    fn a_render_feedback_backfills_the_profile_of_its_own_frame() {
        let (mut app, window, _) = app_with_painted_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let index = app.window(window).expect("窗口存在").frame_index();
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile_at(index)
                .expect("committed profile")
                .draw_calls,
            None
        );

        let stats = RenderStats {
            draw_calls: 7,
            instances: 9,
            solid_draws: 1,
            clip_draws: 1,
            clip_baked_draws: 0,
            clipped_px: 64,
            approximate_clips: 0,
            glyph_runs: 4,
            glyph_quads: 40,
            glyph_run_bytes_uploaded: 160,
            glyph_quad_bytes_uploaded: 960,
            instance_bytes_uploaded: 1_280,
            geometry_uploaded_bytes: 256,
            cache_hits: 0,
            cache_misses: 0,
            cache_content_draws: 0,
            cache_evictions: 0,
            clip_ops: 2,
            rounded_draws: 0,
            shadow_draws: 0,
            clip_interp_draws: 0,
            text_run_draws: 0,
            damage_rects: Some(0),
            copy_rects: Some(0),
            blit_bytes: Some(33_177_600),
            full_blit: Some(true),
            present_full: Some(true),
            frame: Some(index),
        };
        let timings = GpuTimings {
            frame: index,
            upload_cpu_ns: Some(10),
            gpu_ns: Some(20_000),
            present_cpu_ns: Some(30),
        };
        app.window_mut(window)
            .expect("窗口存在")
            .apply_frame_feedback(index, stats, Some(timings));

        let profile = app
            .window(window)
            .expect("窗口存在")
            .frame_profile_at(index)
            .expect("backfilled profile");
        assert_eq!(profile.draw_calls, Some(7));
        assert_eq!(profile.instances, Some(9));
        assert_eq!(profile.glyph_run_bytes_uploaded, Some(160));
        assert_eq!(profile.instance_bytes_uploaded, Some(1_280));
        assert_eq!(profile.geometry_uploaded_bytes, Some(256));
        assert_eq!(profile.clip_ops, Some(2));
        assert_eq!(profile.gpu_ns, Some(20_000));
        assert_eq!(profile.upload_cpu_ns, Some(10));
        assert_eq!(profile.present_cpu_ns, Some(30));
        assert_eq!(profile.damage_rects, Some(0));
        assert_eq!(profile.copy_rects, Some(0));
        assert_eq!(profile.blit_bytes, Some(33_177_600));
        assert_eq!(profile.full_blit, Some(true));
        assert_eq!(profile.present_full, Some(true));
    }

    #[test]
    fn a_raw_render_feedback_is_tagged_with_its_frame_before_backfilling() {
        let (mut app, window, _) = app_with_painted_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let index = app.window(window).expect("窗口存在").frame_index();
        let feedback = crate::render::frame::FrameFeedback {
            index,
            stats: RenderStats {
                draw_calls: 7,
                instances: 9,
                ..RenderStats::default()
            },
            samples: Vec::new(),
            completed_at: Instant::now(),
            presented_at: None,
            latency: Duration::ZERO,
        };
        let target = app.window_mut(window).expect("窗口存在");
        crate::window::record::note_frame_feedback(target, &feedback);
        let profile = app
            .window(window)
            .expect("窗口存在")
            .frame_profile_at(index)
            .expect("backfilled profile");
        assert_eq!(
            profile.draw_calls,
            Some(7),
            "renderer 交出的 feedback.stats 不带帧号，回填前必须按 feedback.index 标记"
        );
        assert_eq!(profile.instances, Some(9));
    }

    #[test]
    fn an_idle_frame_keeps_the_backfill_target_of_the_last_committed_frame() {
        let (mut app, window, _) = app_with_painted_node();
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let index = app.window(window).expect("窗口存在").frame_index();
        let outcome = app.frame(window).expect("窗口存在").expect("空闲帧");
        assert!(matches!(outcome, FrameOutcome::Idle));
        assert_eq!(
            app.window(window)
                .expect("窗口存在")
                .frame_profile()
                .expect("idle profile")
                .frame_class,
            FrameClass::Idle
        );

        let stats = RenderStats {
            draw_calls: 5,
            frame: Some(index),
            ..RenderStats::default()
        };
        app.window_mut(window)
            .expect("窗口存在")
            .apply_frame_feedback(index, stats, None);
        let committed = app
            .window(window)
            .expect("窗口存在")
            .frame_profile_at(index)
            .expect("committed profile");
        assert_eq!(
            committed.draw_calls,
            Some(5),
            "空闲帧不得覆盖已提交帧的回填目标"
        );
    }
}
