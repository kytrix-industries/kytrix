use std::{
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use bytes::Bytes;

#[cfg(target_os = "linux")]
use crate::math::LogicalSize;
use crate::{
    math::DeviceRect,
    paint::instance::{
        FrameOp, GeometryDrawGpu, GpuClipEntry, GpuGlyphQuad, GpuGlyphRun, GpuPrimitive,
        InstanceBuffer,
    },
    render::{chain::Palettes, compositor::Plan, stats::RenderStats, timer::GpuTimerSample},
    window::FrameIndex,
};

pub(crate) const MAX_CLIP_ENTRIES: usize = 2048;

const CLIP_KIND_RECT: u32 = 1;

const CONSERVATIVE_CLIP_RECT: [f32; 4] = [-1.0e7, -1.0e7, 2.0e7, 2.0e7];

const GLYPH_QUAD_RUN_SHIFT: u32 = 25;

const GLYPH_QUAD_RUN_MASK: u32 = 0x7F;

const MAX_RUNS_PER_GLYPH_BATCH: u32 = 0x7F;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BatchKind {
    Instances,
    GlyphRun,
    Geometry,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DrawBatch {
    pub first_op: u32,
    pub op_len: u32,
    pub kind: BatchKind,
    pub start: u32,
    pub count: u32,
    pub quad_base: u32,
    pub scroll: u32,
    pub effect: u32,
    pub bounds: DeviceRect,
}

pub(crate) struct FramePayload {
    instances: Bytes,
    runs: Bytes,
    quads: Bytes,
    instance_count: u32,
    drawn_instances: u32,
    run_count: u32,
    drawn_runs: u32,
    quad_count: u32,
    drawn_quads: u32,
    ops: Vec<FrameOp>,
    clips: Vec<GpuClipEntry>,
    geometry: Vec<GeometryDrawGpu>,
    scroll: Vec<[f32; 2]>,
    scroll_clip: Vec<[i32; 4]>,
    palette: Option<Arc<Palettes>>,
    layers: Option<Arc<[crate::render::layer::LayerOp]>>,
    bounds_reliable: bool,
    content_epoch: u32,
    clip_limit_hits: u32,
    clip_limit_dropped: u32,
    batches: Vec<DrawBatch>,
    #[cfg(feature = "perf-probe")]
    expand_ns: u64,
}

impl FramePayload {
    pub(crate) fn full(
        buffer: &InstanceBuffer,
        scroll: Vec<[f32; 2]>,
        scroll_clip: Vec<[i32; 4]>,
    ) -> Self {
        let mut buffers = pool_lock().pop().unwrap_or_default();
        buffers.ops.clear();
        buffers.ops.extend_from_slice(buffer.ops());
        buffers.clips.clear();
        buffer.write_clips_gpu(&mut buffers.clips);
        buffers.geometry.clear();
        buffers.geometry.extend_from_slice(buffer.geometry());
        buffers.scroll = scroll;
        buffers.scroll_clip = scroll_clip;
        let PayloadBuffers {
            ops,
            clips,
            geometry,
            scroll,
            scroll_clip,
        } = buffers;

        let mut payload = Self {
            instances: Bytes::copy_from_slice(buffer.as_bytes()),
            runs: Bytes::copy_from_slice(buffer.runs_as_bytes()),
            quads: Bytes::copy_from_slice(buffer.quads_as_bytes()),
            instance_count: buffer.instance_count(),
            drawn_instances: buffer.len() as u32,
            run_count: buffer.run_count(),
            drawn_runs: buffer.run_len() as u32,
            quad_count: buffer.quad_count(),
            drawn_quads: buffer.quad_len() as u32,
            ops,
            clips,
            geometry,
            scroll,
            scroll_clip,
            palette: None,
            layers: None,
            bounds_reliable: true,
            content_epoch: 0,
            clip_limit_hits: 0,
            clip_limit_dropped: 0,
            batches: Vec::new(),
            #[cfg(feature = "perf-probe")]
            expand_ns: 0,
        };
        payload.build_batches();
        payload
    }

    pub(crate) fn set_palette(&mut self, palette: Option<Arc<Palettes>>) {
        self.palette = palette;
    }

    pub(crate) fn set_bounds_reliable(&mut self, reliable: bool) {
        self.bounds_reliable = reliable;
    }

    pub(crate) fn bounds_reliable(&self) -> bool {
        self.bounds_reliable
    }

    pub(crate) fn content_epoch(&self) -> u32 {
        self.content_epoch
    }

    pub(crate) fn set_content_epoch(&mut self, epoch: u32) {
        self.content_epoch = epoch;
    }

    pub(crate) fn palette(&self) -> Option<&Arc<Palettes>> {
        self.palette.as_ref()
    }

    pub(crate) fn set_layers(&mut self, layers: Option<Arc<[crate::render::layer::LayerOp]>>) {
        self.layers = layers;
    }

    pub(crate) fn layers(&self) -> Option<&Arc<[crate::render::layer::LayerOp]>> {
        self.layers.as_ref()
    }

    pub(crate) fn instance_bytes(&self) -> &[u8] {
        &self.instances
    }

    pub(crate) fn run_bytes(&self) -> &[u8] {
        &self.runs
    }

    pub(crate) fn quad_bytes(&self) -> &[u8] {
        &self.quads
    }

    #[cfg(test)]
    pub(crate) fn clip_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.clips)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn instance_primitives(&self) -> &[GpuPrimitive] {
        bytemuck::cast_slice(&self.instances)
    }

    pub(crate) fn instance_count(&self) -> u32 {
        self.instance_count
    }

    pub(crate) fn run_count(&self) -> u32 {
        self.run_count
    }

    pub(crate) fn quad_count(&self) -> u32 {
        self.quad_count
    }

    pub(crate) fn drawn_instances(&self) -> u32 {
        self.drawn_instances
    }

    pub(crate) fn drawn_runs(&self) -> u32 {
        self.drawn_runs
    }

    pub(crate) fn drawn_quads(&self) -> u32 {
        self.drawn_quads
    }

    pub(crate) fn ops(&self) -> &[FrameOp] {
        &self.ops
    }

    pub(crate) fn clips(&self) -> &[GpuClipEntry] {
        &self.clips
    }

    pub(crate) fn geometry(&self) -> &[GeometryDrawGpu] {
        &self.geometry
    }

    pub(crate) fn scroll(&self) -> &[[f32; 2]] {
        &self.scroll
    }

    pub(crate) fn scroll_clip(&self) -> &[[i32; 4]] {
        &self.scroll_clip
    }

    pub(crate) fn empty() -> Self {
        Self {
            instances: Bytes::new(),
            runs: Bytes::new(),
            quads: Bytes::new(),
            instance_count: 0,
            drawn_instances: 0,
            run_count: 0,
            drawn_runs: 0,
            quad_count: 0,
            drawn_quads: 0,
            ops: Vec::new(),
            clips: Vec::new(),
            geometry: Vec::new(),
            scroll: Vec::new(),
            scroll_clip: Vec::new(),
            palette: None,
            layers: None,
            bounds_reliable: true,
            content_epoch: 0,
            clip_limit_hits: 0,
            clip_limit_dropped: 0,
            batches: Vec::new(),
            #[cfg(feature = "perf-probe")]
            expand_ns: 0,
        }
    }

    fn build_batches(&mut self) {
        self.build_batches_impl(true);
    }

    fn build_batches_impl(&mut self, merge_glyph_runs: bool) {
        self.batches.clear();
        self.batches.reserve(self.ops.len());
        for (position, op) in self.ops.iter().enumerate() {
            if let Some(last) = self.batches.last_mut()
                && last.merge(*op, merge_glyph_runs)
            {
                continue;
            }
            let batch = DrawBatch::of(position as u32, *op);
            self.batches.push(batch);
        }
        debug_assert_eq!(
            self.batches.iter().map(|batch| batch.op_len).sum::<u32>(),
            self.ops.len() as u32,
            "批次必须连续覆盖全部 op"
        );
        self.pack_glyph_run_ordinals();
    }

    fn pack_glyph_run_ordinals(&mut self) {
        if self.quads.is_empty()
            || !self
                .batches
                .iter()
                .any(|batch| batch.kind == BatchKind::GlyphRun && batch.op_len > 1)
        {
            return;
        }
        let stride = std::mem::size_of::<GpuGlyphQuad>();
        debug_assert_eq!(
            self.quads.len(),
            self.quad_count as usize * stride,
            "glyph quad 字节必须与 quad 数一致"
        );
        let mut quads: Vec<GpuGlyphQuad> = self
            .quads
            .chunks_exact(stride)
            .map(bytemuck::pod_read_unaligned::<GpuGlyphQuad>)
            .collect();
        for batch in &self.batches {
            if batch.kind != BatchKind::GlyphRun || batch.op_len < 2 {
                continue;
            }
            let range = batch.first_op as usize..(batch.first_op + batch.op_len) as usize;
            for (ordinal, op) in self.ops[range].iter().enumerate() {
                let FrameOp::GlyphRun {
                    quad_base,
                    quads: quad_count,
                    ..
                } = *op
                else {
                    continue;
                };
                let start = quad_base as usize;
                let end = start + quad_count as usize;
                debug_assert!(end <= quads.len());
                for quad in &mut quads[start..end] {
                    quad.wh_page_flags = (quad.wh_page_flags
                        & !(GLYPH_QUAD_RUN_MASK << GLYPH_QUAD_RUN_SHIFT))
                        | ((ordinal as u32 & GLYPH_QUAD_RUN_MASK) << GLYPH_QUAD_RUN_SHIFT);
                }
            }
        }
        self.quads = Bytes::copy_from_slice(bytemuck::cast_slice(&quads));
    }

    pub(crate) fn batches(&self) -> &[DrawBatch] {
        &self.batches
    }

    #[cfg(test)]
    pub(crate) fn rebuild_batches_without_glyph_merge(&mut self) {
        self.build_batches_impl(false);
        let stride = std::mem::size_of::<GpuGlyphQuad>();
        let mut quads: Vec<GpuGlyphQuad> = self
            .quads
            .chunks_exact(stride)
            .map(bytemuck::pod_read_unaligned::<GpuGlyphQuad>)
            .collect();
        for quad in &mut quads {
            quad.wh_page_flags &= !(GLYPH_QUAD_RUN_MASK << GLYPH_QUAD_RUN_SHIFT);
        }
        self.quads = Bytes::copy_from_slice(bytemuck::cast_slice(&quads));
    }

    pub(crate) fn clip_limit_hits(&self) -> u32 {
        self.clip_limit_hits
    }

    pub(crate) fn clip_limit_dropped(&self) -> u32 {
        self.clip_limit_dropped
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn expand_ns(&self) -> u64 {
        self.expand_ns
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn set_expand_ns(&mut self, expand_ns: u64) {
        self.expand_ns = expand_ns;
    }

    pub(crate) fn clip_bytes_bounded(&self, max_entries: usize) -> &[u8] {
        let count = self.clips.len().min(max_entries);
        bytemuck::cast_slice(&self.clips[..count])
    }

    pub(crate) fn enforce_clip_limit(&mut self, max_entries: usize) -> u32 {
        assert!(max_entries >= 2, "clip 表至少保留哨兵与溢出项");
        if self.clips.len() <= max_entries {
            debug_assert!(!self.clips.is_empty(), "clip 表必须包含哨兵项");
            return 0;
        }
        let overflow = max_entries - 1;
        let dropped = self.clips.len() - max_entries;
        self.clips.truncate(overflow);
        self.clips.push(GpuClipEntry {
            rect: CONSERVATIVE_CLIP_RECT,
            corner_radius: [0.0; 4],
            meta: [0, CLIP_KIND_RECT, 0, 0],
        });
        let redirected = |index: u32| -> bool { index != 0 && (index as usize) >= overflow };
        let remap = |index: u32| -> u32 {
            if redirected(index) {
                overflow as u32
            } else {
                index
            }
        };
        let mut hits = 0u32;
        let instance_size = std::mem::size_of::<GpuPrimitive>();
        let mut instances: Vec<GpuPrimitive> = self
            .instances
            .chunks_exact(instance_size)
            .map(bytemuck::pod_read_unaligned::<GpuPrimitive>)
            .collect();
        for instance in &mut instances {
            let index = instance.params1[0] as u32;
            if redirected(index) {
                hits = hits.saturating_add(1);
                instance.params1[0] = remap(index) as f32;
            }
        }
        self.instances = Bytes::copy_from_slice(bytemuck::cast_slice(&instances));
        let run_size = std::mem::size_of::<GpuGlyphRun>();
        let mut runs: Vec<GpuGlyphRun> = self
            .runs
            .chunks_exact(run_size)
            .map(bytemuck::pod_read_unaligned::<GpuGlyphRun>)
            .collect();
        for run in &mut runs {
            let index = run.meta[0] & crate::paint::instance::GLYPH_RUN_META_CLIP_INDEX_MASK;
            if redirected(index) {
                hits = hits.saturating_add(1);
                run.meta[0] = (run.meta[0]
                    & !crate::paint::instance::GLYPH_RUN_META_CLIP_INDEX_MASK)
                    | remap(index);
            }
        }
        self.runs = Bytes::copy_from_slice(bytemuck::cast_slice(&runs));
        for op in &mut self.ops {
            let FrameOp::Geometry { clip_index, .. } = op else {
                continue;
            };
            if redirected(*clip_index) {
                hits = hits.saturating_add(1);
                *clip_index = remap(*clip_index);
            }
        }
        debug_assert!(self.clips.len() <= max_entries);
        self.clip_limit_hits = self.clip_limit_hits.saturating_add(hits);
        self.clip_limit_dropped = self
            .clip_limit_dropped
            .saturating_add(u32::try_from(dropped).unwrap_or(u32::MAX));
        hits
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(all(test, feature = "perf-probe"))]
pub(crate) struct ExpandStats {
    pub instance_count: u32,
    pub drawn_instances: u32,
    pub drawn_runs: u32,
    pub drawn_quads: u32,
    pub clip_entries: usize,
    pub scroll_slots: usize,
    pub ops: usize,
}

pub(crate) struct ExpandedFrame {
    pub payload: FramePayload,
    pub plan: Plan,
    pub content_epoch: u32,
}

#[derive(Default)]
struct PayloadBuffers {
    ops: Vec<FrameOp>,
    clips: Vec<GpuClipEntry>,
    geometry: Vec<GeometryDrawGpu>,
    scroll: Vec<[f32; 2]>,
    scroll_clip: Vec<[i32; 4]>,
}

const POOL_LIMIT: usize = 4;

fn payload_pool() -> &'static Mutex<Vec<PayloadBuffers>> {
    static POOL: OnceLock<Mutex<Vec<PayloadBuffers>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(Vec::new()))
}

fn pool_lock() -> std::sync::MutexGuard<'static, Vec<PayloadBuffers>> {
    payload_pool()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl Drop for FramePayload {
    fn drop(&mut self) {
        if self.ops.capacity() == 0
            && self.clips.capacity() == 0
            && self.geometry.capacity() == 0
            && self.scroll.capacity() == 0
            && self.scroll_clip.capacity() == 0
        {
            return;
        }
        let mut pool = pool_lock();
        if pool.len() >= POOL_LIMIT {
            return;
        }
        pool.push(PayloadBuffers {
            ops: std::mem::take(&mut self.ops),
            clips: std::mem::take(&mut self.clips),
            geometry: std::mem::take(&mut self.geometry),
            scroll: std::mem::take(&mut self.scroll),
            scroll_clip: std::mem::take(&mut self.scroll_clip),
        });
    }
}

pub(crate) struct FrameRequest {
    pub index: FrameIndex,
    pub scene: Option<Arc<crate::paint::scene::Scene>>,
    pub present_deadline: Option<Instant>,
    pub content_epoch: u32,
    pub payload: FramePayload,
    pub plan: Plan,
    pub extra_plan: Plan,
    pub surface: (u32, u32),
    pub scale: f32,
    #[cfg(target_os = "linux")]
    pub surface_local: LogicalSize,
    #[cfg(target_os = "linux")]
    pub buffer_scale: i32,
    pub published_at: Instant,
}

impl FrameRequest {
    pub(crate) fn from_scene(
        index: FrameIndex,
        scene: Arc<crate::paint::scene::Scene>,
        present_deadline: Instant,
        surface: (u32, u32),
        scale: f32,
        #[cfg(target_os = "linux")] surface_local: LogicalSize,
        #[cfg(target_os = "linux")] buffer_scale: i32,
    ) -> Self {
        Self {
            index,
            content_epoch: scene.content_epoch(),
            scene: Some(scene),
            present_deadline: Some(present_deadline),
            payload: FramePayload::empty(),
            plan: Plan::Idle,
            extra_plan: Plan::Idle,
            surface,
            scale,
            #[cfg(target_os = "linux")]
            surface_local,
            #[cfg(target_os = "linux")]
            buffer_scale,
            published_at: Instant::now(),
        }
    }

    pub(crate) fn expand(mut self, now: Instant) -> Result<Self, crate::error::EngineError> {
        let Some(scene) = self.scene.take() else {
            return Ok(self);
        };
        let deadline = self.present_deadline.take().unwrap_or(now);
        #[cfg(feature = "perf-probe")]
        let expand_started = Instant::now();
        let expanded = crate::render::compose::expand_at(&scene, now, deadline)?;
        self.payload = expanded.payload;
        #[cfg(feature = "perf-probe")]
        self.payload
            .set_expand_ns(u64::try_from(expand_started.elapsed().as_nanos()).unwrap_or(u64::MAX));
        self.plan = expanded.plan.merge(self.extra_plan);
        self.extra_plan = Plan::Idle;
        self.content_epoch = expanded.content_epoch;
        self.payload.set_content_epoch(expanded.content_epoch);
        Ok(self)
    }

    pub(crate) fn merge_dropped(mut self, dropped: Self) -> Self {
        let at = dropped.present_deadline.unwrap_or_else(Instant::now);
        let dropped_plan = match dropped.scene.as_ref() {
            Some(scene) => crate::render::compose::scene_plan_at(scene, at),
            None => dropped.plan,
        }
        .merge(dropped.extra_plan);
        if self.scene.is_some() {
            self.extra_plan = self.extra_plan.merge(dropped_plan);
        } else {
            self.plan = dropped_plan.merge(self.plan);
        }
        self
    }
}

pub(crate) fn should_upload_instances(
    payload_epoch: u32,
    slot_epoch: u32,
    capacity_grew: bool,
) -> bool {
    capacity_grew || payload_epoch == 0 || payload_epoch != slot_epoch
}

pub(crate) trait FrameSink: Send + Sync {
    fn submit(&self, request: FrameRequest) -> bool;

    fn reset_epoch(&self) -> u64 {
        0
    }
}

pub(crate) struct FrameFeedback {
    pub index: FrameIndex,
    pub stats: RenderStats,
    pub samples: Vec<GpuTimerSample>,
    pub completed_at: Instant,
    pub presented_at: Option<Instant>,
    pub latency: Duration,
}

impl FrameFeedback {
    pub(crate) fn presentation_is_consistent(&self) -> bool {
        self.presented_at
            .is_none_or(|presented| presented >= self.completed_at)
    }
}

pub(crate) struct LatestFrame {
    pending: Option<FrameRequest>,
}

impl LatestFrame {
    pub(crate) const fn new() -> Self {
        Self { pending: None }
    }

    pub(crate) fn publish(&mut self, request: FrameRequest) {
        let Some(previous) = self.pending.take() else {
            self.pending = Some(request);
            return;
        };
        self.pending = Some(request.merge_dropped(previous));
    }

    pub(crate) fn take(&mut self) -> Option<FrameRequest> {
        self.pending.take()
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

#[derive(Debug, Default)]
pub(crate) struct ResyncGate {
    seen: Option<u64>,
}

impl ResyncGate {
    pub(crate) fn observe(&mut self, epoch: u64) -> bool {
        match self.seen {
            None => {
                self.seen = Some(epoch);
                false
            }
            Some(seen) if seen == epoch => false,
            Some(_) => {
                self.seen = Some(epoch);
                true
            }
        }
    }
}

pub(crate) const MAX_FRAMES_IN_FLIGHT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameSlot {
    pub index: usize,
    pub wait_value: u64,
    pub signal_value: u64,
}

pub(crate) struct InFlightRing {
    slot_values: [u64; MAX_FRAMES_IN_FLIGHT],
    next_slot: usize,
    next_value: u64,
}

impl InFlightRing {
    pub(crate) const fn new() -> Self {
        Self {
            slot_values: [0; MAX_FRAMES_IN_FLIGHT],
            next_slot: 0,
            next_value: 0,
        }
    }

    pub(crate) fn acquire(&mut self) -> FrameSlot {
        let index = self.next_slot;
        self.next_slot = (index + 1) % MAX_FRAMES_IN_FLIGHT;
        FrameSlot {
            index,
            wait_value: self.slot_values[index],
            signal_value: self.next_value + 1,
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn peek(&self) -> FrameSlot {
        let index = self.next_slot;
        FrameSlot {
            index,
            wait_value: self.slot_values[index],
            signal_value: self.next_value + 1,
        }
    }

    pub(crate) fn advance(&mut self, slot: FrameSlot) {
        self.slot_values[slot.index] = slot.signal_value;
        self.next_value = slot.signal_value;
    }

    pub(crate) fn last_signaled(&self) -> u64 {
        self.next_value
    }
}

impl DrawBatch {
    fn of(position: u32, op: FrameOp) -> Self {
        let bounds = op.bounds();
        match op {
            FrameOp::Instances {
                start,
                len,
                scroll,
                effect,
                ..
            } => Self {
                first_op: position,
                op_len: 1,
                kind: BatchKind::Instances,
                start,
                count: len,
                quad_base: 0,
                scroll,
                effect,
                bounds,
            },
            FrameOp::GlyphRun {
                run,
                quad_base,
                quads,
                scroll,
                effect,
                ..
            } => Self {
                first_op: position,
                op_len: 1,
                kind: BatchKind::GlyphRun,
                start: run,
                count: quads,
                quad_base,
                scroll,
                effect,
                bounds,
            },
            FrameOp::Geometry { effect, .. } => Self {
                first_op: position,
                op_len: 1,
                kind: BatchKind::Geometry,
                start: position,
                count: 1,
                quad_base: 0,
                scroll: 0,
                effect,
                bounds,
            },
        }
    }

    fn merge(&mut self, op: FrameOp, merge_glyph_runs: bool) -> bool {
        match (self.kind, op) {
            (
                BatchKind::Instances,
                FrameOp::Instances {
                    start,
                    len,
                    bounds,
                    scroll,
                    effect,
                },
            ) if self.scroll == scroll
                && self.effect == effect
                && self.start.saturating_add(self.count) == start =>
            {
                self.count = self.count.saturating_add(len);
                self.op_len += 1;
                self.bounds = self.bounds.union(bounds);
                true
            }
            (
                BatchKind::GlyphRun,
                FrameOp::GlyphRun {
                    run,
                    quad_base,
                    quads,
                    bounds,
                    scroll,
                    effect,
                },
            ) if merge_glyph_runs
                && self.scroll == scroll
                && self.effect == effect
                && self.op_len < MAX_RUNS_PER_GLYPH_BATCH
                && self.start.saturating_add(self.op_len) == run
                && self.quad_base.saturating_add(self.count) == quad_base =>
            {
                self.count = self.count.saturating_add(quads);
                self.op_len += 1;
                self.bounds = self.bounds.union(bounds);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{
        FrameFeedback, FramePayload, FrameRequest, FrameSlot, InFlightRing, LatestFrame,
        MAX_FRAMES_IN_FLIGHT, ResyncGate, pool_lock,
    };
    use crate::{
        math::{DeviceRect, dp, px},
        paint::instance::{
            FrameOp, GpuClipEntry, GpuGlyphQuad, GpuGlyphRun, GpuPrimitive, InstanceEncoder,
        },
        render::{
            compositor::{DamageRects, Plan},
            stats::RenderStats,
        },
        window::FrameIndex,
    };

    #[test]
    fn a_feedback_never_claims_a_presented_time_before_the_gpu_completed() {
        let completed_at = Instant::now();
        let feedback = |presented_at: Option<Instant>| FrameFeedback {
            index: FrameIndex::from_raw(1),
            stats: RenderStats::default(),
            samples: Vec::new(),
            completed_at,
            presented_at,
            latency: Duration::from_millis(4),
        };
        assert!(
            feedback(None).presentation_is_consistent(),
            "该端不提供上屏时刻时 `None` 是合法值"
        );
        assert!(feedback(Some(completed_at)).presentation_is_consistent());
        assert!(
            feedback(Some(completed_at + Duration::from_millis(8))).presentation_is_consistent(),
            "上屏必然晚于 GPU 完成：tick 推断值也遵守"
        );
        assert!(
            !feedback(Some(completed_at - Duration::from_millis(1))).presentation_is_consistent(),
            "早于 GPU 完成的上屏时刻不可信"
        );
    }

    #[test]
    fn a_dropped_payload_returns_its_buffers_to_the_pool() {
        let mut pool = pool_lock();
        let before = pool.len();
        let mut seeded = super::PayloadBuffers::default();
        seeded.ops.reserve(4096);
        pool.push(seeded);
        assert_eq!(pool.len(), before + 1, "入池必须成功");
        let taken = pool.pop().expect("刚种下的缓冲必须能取回");
        assert!(
            taken.ops.capacity() >= 4096,
            "池必须保留容量（capacity={}）",
            taken.ops.capacity()
        );
        drop(taken);
        drop(pool);

        let encoder = InstanceEncoder::new();
        let payload = FramePayload::full(encoder.buffer(), Vec::new(), Vec::new());
        assert_eq!(payload.instance_count(), 0);
        assert!(payload.instance_bytes().is_empty());
        drop(payload);
    }

    fn partial(rects: &[DeviceRect]) -> Plan {
        let mut plan = DamageRects::new();
        for rect in rects {
            assert!(plan.push(*rect));
        }
        Plan::Partial(plan)
    }

    fn request(index: u32, plan: Plan) -> FrameRequest {
        FrameRequest {
            index: FrameIndex::from_raw(index),
            scene: None,
            present_deadline: None,
            content_epoch: 0,
            extra_plan: Plan::Idle,
            payload: FramePayload::empty(),
            plan,
            surface: (64, 64),
            scale: 1.0,
            #[cfg(target_os = "linux")]
            surface_local: crate::math::LogicalSize::new(px(64.0), px(64.0)),
            #[cfg(target_os = "linux")]
            buffer_scale: 1,
            published_at: Instant::now(),
        }
    }

    #[test]
    fn peek_matches_the_next_acquire() {
        let mut ring = InFlightRing::new();
        for expected in [0, 1, 2, 0] {
            let peeked = ring.peek();
            assert_eq!(peeked.index, expected, "peek 不得推进轮转");
            let acquired = ring.acquire();
            assert_eq!(acquired.index, peeked.index, "peek 必须先于 acquire 一致");
            assert_eq!(
                acquired.signal_value, peeked.signal_value,
                "peek 给出的 fence 值也必须与 acquire 一致"
            );
            ring.advance(acquired);
        }
    }

    #[test]
    fn slots_cycle_through_the_ring() {
        let mut ring = InFlightRing::new();
        let slots: Vec<usize> = (0..7).map(|_| ring.acquire().index).collect();
        assert_eq!(slots, vec![0, 1, 2, 0, 1, 2, 0]);
        assert_eq!(MAX_FRAMES_IN_FLIGHT, 3);
    }

    #[test]
    fn first_use_of_each_slot_has_no_wait() {
        let mut ring = InFlightRing::new();
        for _ in 0..MAX_FRAMES_IN_FLIGHT {
            let slot = ring.acquire();
            assert_eq!(slot.wait_value, 0, "slot {} must not wait", slot.index);
            ring.advance(slot);
        }
    }

    #[test]
    fn wait_value_is_the_previous_submission_of_that_slot() {
        let mut ring = InFlightRing::new();
        let first = ring.acquire();
        ring.advance(first);
        let second = ring.acquire();
        ring.advance(second);
        let third = ring.acquire();
        ring.advance(third);

        let fourth = ring.acquire();
        assert_eq!(fourth.index, 0);
        assert_eq!(fourth.wait_value, first.signal_value);
        assert_eq!(fourth.signal_value, 4);
    }

    #[test]
    fn signal_values_are_monotonic() {
        let mut ring = InFlightRing::new();
        let mut previous = 0;
        for _ in 0..9 {
            let slot = ring.acquire();
            assert_eq!(slot.signal_value, previous + 1);
            previous = slot.signal_value;
            ring.advance(slot);
        }
        assert_eq!(ring.last_signaled(), 9);
    }

    #[test]
    fn timeline_values_track_submissions_not_ui_frame_indices() {
        let mut ring = InFlightRing::new();
        let mut signaled = Vec::new();
        for ui_index in [1u32, 4, 7] {
            let slot = ring.acquire();
            signaled.push((ui_index, slot.signal_value));
            ring.advance(slot);
        }
        assert_eq!(
            signaled,
            vec![(1, 1), (4, 2), (7, 3)],
            "UI 帧序号与提交序号是两条独立序列"
        );
        assert_eq!(
            ring.last_signaled(),
            3,
            "teardown 等的是最后一次 signal 的值（3），不是最后的 UI 帧序号（7）"
        );
        assert!(
            signaled
                .iter()
                .all(|(_, value)| *value <= ring.last_signaled())
        );
    }

    #[test]
    fn retries_never_signal_the_same_timeline_value_twice() {
        let mut ring = InFlightRing::new();
        let retried = ring.acquire();
        let submitted = ring.acquire();
        assert_eq!(
            submitted.signal_value, retried.signal_value,
            "未提交的槽不消费提交序"
        );
        ring.advance(submitted);
        let next = ring.acquire();
        assert!(next.signal_value > submitted.signal_value);
        ring.advance(next);
        assert_eq!(ring.last_signaled(), next.signal_value);
    }

    #[test]
    fn advance_only_touches_its_own_slot() {
        let mut ring = InFlightRing::new();
        let first = ring.acquire();
        ring.advance(first);
        let second = ring.acquire();
        ring.advance(FrameSlot {
            index: second.index,
            wait_value: 0,
            signal_value: 41,
        });
        let third = ring.acquire();
        assert_eq!(third.index, 2);
        assert_eq!(third.wait_value, 0);
        ring.advance(third);
        let fourth = ring.acquire();
        assert_eq!(fourth.index, 0);
        assert_eq!(fourth.wait_value, first.signal_value);
    }

    #[test]
    fn acquire_rotates_slots_by_acquisition_count() {
        let mut frame = LatestFrame::new();
        let mut ring = InFlightRing::new();
        let mut submitted = Vec::new();
        for value in 1..=10 {
            frame.publish(request(value, Plan::Full));
            if value % 3 != 1 {
                continue;
            }
            let frame = frame.take().expect("pending frame");
            assert_eq!(frame.index.get(), value, "被覆盖的序号必须被丢弃");
            let slot = ring.acquire();
            let recent = &submitted[submitted.len().saturating_sub(2)..];
            assert!(
                !recent.contains(&slot.index),
                "slot {} reused within three acquisitions (recent: {recent:?})",
                slot.index
            );
            submitted.push(slot.index);
            ring.advance(slot);
        }
        assert_eq!(submitted, vec![0, 1, 2, 0]);
    }

    #[test]
    fn the_slot_is_empty_until_a_frame_is_published() {
        let mut slot = LatestFrame::new();
        assert!(!slot.has_pending());
        assert!(slot.take().is_none());

        slot.publish(request(1, Plan::Full));
        assert!(slot.has_pending());
        let frame = slot.take().expect("published frame");
        assert_eq!(frame.index.get(), 1);
        assert_eq!(frame.surface, (64, 64));
        assert!(!slot.has_pending(), "取走后槽位必须为空");
    }

    #[test]
    fn a_newer_frame_replaces_the_pending_one() {
        let mut slot = LatestFrame::new();
        slot.publish(request(
            1,
            partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]),
        ));
        slot.publish(request(
            2,
            partial(&[DeviceRect::new(dp(8), dp(0), dp(16), dp(8))]),
        ));

        let frame = slot.take().expect("latest frame");
        assert_eq!(frame.index.get(), 2, "旧序号被丢弃（它不产生 GPU 工作）");
        assert!(!slot.has_pending());
    }

    #[test]
    fn replacing_a_frame_merges_the_dropped_damage() {
        let mut slot = LatestFrame::new();
        let first = DeviceRect::new(dp(0), dp(0), dp(8), dp(8));
        let second = DeviceRect::new(dp(0), dp(8), dp(8), dp(16));
        slot.publish(request(1, partial(&[first])));
        slot.publish(request(2, partial(&[second])));

        match slot.take().expect("latest frame").plan {
            Plan::Partial(rects) => {
                assert_eq!(rects.as_slice(), &[first, second], "两帧的 damage 取并集");
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn replacing_a_full_frame_stays_full() {
        let mut slot = LatestFrame::new();
        slot.publish(request(1, Plan::Full));
        slot.publish(request(
            2,
            partial(&[DeviceRect::new(dp(0), dp(0), dp(4), dp(4))]),
        ));
        assert_eq!(slot.take().expect("latest frame").plan, Plan::Full);
    }

    #[test]
    fn replacing_a_partial_frame_by_a_full_frame_is_full() {
        let mut slot = LatestFrame::new();
        slot.publish(request(
            1,
            partial(&[DeviceRect::new(dp(0), dp(0), dp(4), dp(4))]),
        ));
        slot.publish(request(2, Plan::Full));
        assert_eq!(slot.take().expect("latest frame").plan, Plan::Full);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacing_a_frame_keeps_surface_and_surface_local_paired() {
        use crate::math::LogicalSize;

        let mut slot = LatestFrame::new();
        slot.publish(FrameRequest {
            surface: (800, 600),
            scale: 1.0,
            surface_local: LogicalSize::new(px(800.0), px(600.0)),
            buffer_scale: 1,
            ..request(1, Plan::Full)
        });
        slot.publish(FrameRequest {
            surface: (876, 626),
            scale: 1.0,
            surface_local: LogicalSize::new(px(701.0), px(501.0)),
            buffer_scale: 2,
            ..request(2, Plan::Full)
        });

        let frame = slot.take().expect("latest frame");
        assert_eq!(frame.surface, (876, 626), "swapchain 目标来自新帧");
        assert_eq!(
            frame.surface_local,
            LogicalSize::new(px(701.0), px(501.0)),
            "destination 与 buffer 必须同帧成对"
        );
        assert_eq!(frame.buffer_scale, 2, "buffer scale 与 buffer 必须同帧成对");
    }

    #[test]
    fn the_resync_gate_reports_a_rebuild_only_once() {
        let mut gate = ResyncGate::default();
        assert!(!gate.observe(0), "首次观察只记录代际（首帧本来就全量）");
        assert!(!gate.observe(0), "代际没变不得要求整帧重发");

        assert!(gate.observe(1), "代际变化必须报告一次「本帧整帧发布」");
        assert!(!gate.observe(1), "同一个新代际只报告一次（下一帧回到增量）");

        assert!(gate.observe(2));
        assert!(!gate.observe(2));
        assert!(gate.observe(1));
        assert!(!gate.observe(1));
        let mut stateless = ResyncGate::default();
        assert!(!stateless.observe(0));
        assert!(!stateless.observe(0));
    }
    #[test]
    fn dm1_08_instance_upload_skips_only_when_the_slot_holds_the_same_content_epoch() {
        use super::should_upload_instances;
        assert!(
            should_upload_instances(7, 6, false),
            "内容 epoch 变化必须重传"
        );
        assert!(
            !should_upload_instances(7, 7, false),
            "同 slot 同 epoch 必须跳过实例上传"
        );
        assert!(
            should_upload_instances(7, 7, true),
            "槽容量重建/失效后必须重传"
        );
        assert!(
            should_upload_instances(0, 0, false),
            "旧 delta 载荷无内容 epoch，必须上传"
        );
        assert!(
            should_upload_instances(9, 9, true),
            "复用轮转槽在重建后不得误跳过"
        );
    }
    fn damage_rect(x0: f32, y0: f32, x1: f32, y1: f32) -> DeviceRect {
        DeviceRect {
            x0: dp(x0 as i32),
            y0: dp(y0 as i32),
            x1: dp(x1 as i32),
            y1: dp(y1 as i32),
        }
    }

    fn scene_with_quad() -> Arc<crate::paint::scene::Scene> {
        let mut chunks = crate::paint::scene::ChunkStore::empty();
        let chunk = chunks.new_chunk();
        assert!(chunks.push(
            chunk,
            crate::paint::primitive::Primitive::Quad(crate::paint::primitive::Quad {
                bounds: crate::math::LogicalRect::new(px(4.0), px(4.0), px(16.0), px(16.0)),
                corner_radius: [px(0.0); 4],
                paint: crate::paint::primitive::QuadPaint::Solid {
                    fill: crate::paint::color::Color::WHITE,
                    border: None,
                },
            })
        ));
        chunks.set_order(&[chunk]);
        let geometry = crate::paint::geometry_store::GeometryStore::new();
        let damage = crate::paint::scene::DamagePlan::from_summary(
            false,
            &[damage_rect(4.0, 4.0, 20.0, 20.0)],
        );
        Arc::new(
            crate::paint::scene::SceneBuilder {
                chunks: &chunks,
                geometry: &geometry,
                scroll: &[],
                previous: None,
                palette: None,
                layers: None,
                motion: None,
                scroll_slides: None,
                thumbs: None,
                damage,
                image_layers: 0,
                content_changed: true,
                meta: crate::paint::scene::SceneMeta {
                    window: crate::window::WindowId::for_test(1),
                    index: FrameIndex::from_raw(1),
                    surface: (64, 64),
                    scale: crate::math::DevicePixelRatio::ONE,
                    published_at: Instant::now(),
                },
            }
            .build(),
        )
    }

    #[test]
    fn dm1_08_expanding_the_same_scene_twice_is_byte_stable_for_the_same_content_epoch() {
        use crate::paint::instance::{GLYPH_QUAD_BYTES, GLYPH_RUN_BYTES};

        let scene = scene_with_quad();
        let first = scene_request(Arc::clone(&scene), 1)
            .expand(Instant::now())
            .expect("expand");
        let second = scene_request(Arc::clone(&scene), 2)
            .expand(Instant::now())
            .expect("expand");
        assert_eq!(
            first.content_epoch, second.content_epoch,
            "同一 Scene 的内容代际必须相同"
        );
        assert!(
            first.payload.instance_count() > 0,
            "场景必须产出实例才能验证字节稳定性"
        );
        assert_eq!(
            first.payload.instance_bytes(),
            second.payload.instance_bytes(),
            "同 epoch 的实例字节必须逐字节一致（DM1-08 跳过上传的前提）"
        );
        assert_eq!(
            first.payload.instance_primitives().len(),
            first.payload.instance_count() as usize,
            "实例的 GPU 布局必须与实例数一致"
        );
        assert_eq!(
            first.payload.run_bytes(),
            second.payload.run_bytes(),
            "同 epoch 的 glyph run 字节必须逐字节一致"
        );
        assert_eq!(
            first.payload.quad_bytes(),
            second.payload.quad_bytes(),
            "同 epoch 的 glyph quad 字节必须逐字节一致"
        );
        assert_eq!(
            first.payload.clip_bytes(),
            second.payload.clip_bytes(),
            "同 epoch 的 clip 表字节必须逐字节一致"
        );
        assert!(
            !first.payload.clip_bytes().is_empty(),
            "clip 表至少包含 0 号 sentinel"
        );
        assert_eq!(
            first.payload.instance_bytes().len(),
            first.payload.instance_count() as usize * 128,
            "实例字节必须与实例数按 128 B/实例对齐"
        );
        assert_eq!(
            first.payload.run_bytes().len(),
            first.payload.run_count() as usize * GLYPH_RUN_BYTES,
            "glyph run 字节必须与 run 数按 GPU 布局对齐"
        );
        assert_eq!(
            first.payload.quad_bytes().len(),
            first.payload.quad_count() as usize * GLYPH_QUAD_BYTES,
            "glyph quad 字节必须与 quad 数按 GPU 布局对齐"
        );
        assert_eq!(
            first.payload.clip_bytes().len(),
            first.payload.clips().len() * 48,
            "clip 字节必须与 clip 条目数按 48 B/条对齐"
        );
    }

    fn scene_with_damage(rect: DeviceRect) -> Arc<crate::paint::scene::Scene> {
        let chunks = crate::paint::scene::ChunkStore::empty();
        let geometry = crate::paint::geometry_store::GeometryStore::new();
        let damage = crate::paint::scene::DamagePlan::from_summary(false, &[rect]);
        Arc::new(
            crate::paint::scene::SceneBuilder {
                chunks: &chunks,
                geometry: &geometry,
                scroll: &[],
                previous: None,
                palette: None,
                layers: None,
                motion: None,
                scroll_slides: None,
                thumbs: None,
                damage,
                image_layers: 0,
                content_changed: true,
                meta: crate::paint::scene::SceneMeta {
                    window: crate::window::WindowId::for_test(1),
                    index: FrameIndex::from_raw(1),
                    surface: (64, 64),
                    scale: crate::math::DevicePixelRatio::ONE,
                    published_at: Instant::now(),
                },
            }
            .build(),
        )
    }

    fn scene_request(scene: Arc<crate::paint::scene::Scene>, index: u32) -> FrameRequest {
        let deadline = Instant::now();
        FrameRequest::from_scene(
            FrameIndex::from_raw(index),
            scene,
            deadline,
            (64, 64),
            1.0,
            #[cfg(target_os = "linux")]
            crate::math::LogicalSize::new(px(64.0), px(64.0)),
            #[cfg(target_os = "linux")]
            1,
        )
    }

    fn partial_rects(plan: Plan) -> Vec<DeviceRect> {
        match plan {
            Plan::Partial(rects) => rects.as_slice().to_vec(),
            Plan::Idle => Vec::new(),
            Plan::Full => panic!("期望 Partial plan"),
        }
    }

    fn scene_with_scroll(
        rect: DeviceRect,
        viewport: DeviceRect,
        slide: bool,
    ) -> Arc<crate::paint::scene::Scene> {
        let chunks = crate::paint::scene::ChunkStore::empty();
        let geometry = crate::paint::geometry_store::GeometryStore::new();
        let damage = crate::paint::scene::DamagePlan::from_summary(false, &[rect]);
        let scroll = [crate::render::delta::ScrollSlotPaint {
            offset: crate::math::LogicalPoint::ZERO,
            viewport,
            parent: 0,
        }];
        let scroll_slides = slide.then(|| {
            Arc::from([crate::render::motion::ScrollSlide::new(
                1,
                0,
                [0.0, 0.0],
                [0.0, 40.0],
                [0.0, 0.0],
                Instant::now(),
            )])
        });
        Arc::new(
            crate::paint::scene::SceneBuilder {
                chunks: &chunks,
                geometry: &geometry,
                scroll: &scroll,
                previous: None,
                palette: None,
                layers: None,
                motion: None,
                scroll_slides,
                thumbs: None,
                damage,
                image_layers: 0,
                content_changed: true,
                meta: crate::paint::scene::SceneMeta {
                    window: crate::window::WindowId::for_test(1),
                    index: FrameIndex::from_raw(1),
                    surface: (64, 64),
                    scale: crate::math::DevicePixelRatio::ONE,
                    published_at: Instant::now(),
                },
            }
            .build(),
        )
    }

    #[test]
    fn replacing_a_scrolled_scene_merges_the_dropped_scroll_and_slide_extras() {
        let viewport = damage_rect(8.0, 8.0, 40.0, 40.0);
        let dropped = scene_with_scroll(damage_rect(10.0, 10.0, 20.0, 20.0), viewport, true);
        let kept = scene_with_damage(damage_rect(40.0, 40.0, 50.0, 50.0));
        let mut latest = LatestFrame::new();
        latest.publish(scene_request(dropped, 1));
        latest.publish(scene_request(Arc::clone(&kept), 2));
        let expanded = latest
            .take()
            .expect("帧")
            .expand(Instant::now())
            .expect("expand");
        let rects = partial_rects(expanded.plan);
        assert!(rects.contains(&damage_rect(10.0, 10.0, 20.0, 20.0)));
        assert!(rects.contains(&damage_rect(40.0, 40.0, 50.0, 50.0)));
        assert!(
            rects.contains(&viewport),
            "被替换的未展开 Scene 必须把 scroll viewport/slide 额外 damage 并入下一帧：{rects:?}"
        );
    }

    #[test]
    fn replacing_scene_requests_merges_the_dropped_damage_into_the_next_expand() {
        let dropped = scene_with_damage(damage_rect(10.0, 10.0, 20.0, 20.0));
        let kept = scene_with_damage(damage_rect(40.0, 40.0, 50.0, 50.0));
        let mut latest = LatestFrame::new();
        latest.publish(scene_request(Arc::clone(&dropped), 1));
        latest.publish(scene_request(Arc::clone(&kept), 2));
        let expanded = latest
            .take()
            .expect("帧")
            .expand(Instant::now())
            .expect("expand");
        let rects = partial_rects(expanded.plan);
        assert!(rects.contains(&damage_rect(10.0, 10.0, 20.0, 20.0)));
        assert!(rects.contains(&damage_rect(40.0, 40.0, 50.0, 50.0)));
        assert!(expanded.scene.is_none());
    }

    #[test]
    fn chained_scene_replacements_keep_every_dropped_damage_rect() {
        let first = scene_with_damage(damage_rect(4.0, 4.0, 8.0, 8.0));
        let second = scene_with_damage(damage_rect(20.0, 4.0, 24.0, 8.0));
        let third = scene_with_damage(damage_rect(40.0, 40.0, 48.0, 48.0));
        let mut latest = LatestFrame::new();
        latest.publish(scene_request(Arc::clone(&first), 1));
        latest.publish(scene_request(Arc::clone(&second), 2));
        latest.publish(scene_request(Arc::clone(&third), 3));
        let expanded = latest
            .take()
            .expect("帧")
            .expand(Instant::now())
            .expect("expand");
        let rects = partial_rects(expanded.plan);
        assert!(rects.contains(&damage_rect(4.0, 4.0, 8.0, 8.0)));
        assert!(rects.contains(&damage_rect(20.0, 4.0, 24.0, 8.0)));
        assert!(rects.contains(&damage_rect(40.0, 40.0, 48.0, 48.0)));
    }

    #[test]
    fn an_expanded_replaced_frame_merges_its_plan_into_the_next_scene_expand() {
        let older = scene_request(scene_with_damage(damage_rect(6.0, 6.0, 12.0, 12.0)), 1)
            .expand(Instant::now())
            .expect("older expand");
        let newer = scene_request(scene_with_damage(damage_rect(30.0, 30.0, 36.0, 36.0)), 2);
        let expanded = newer
            .merge_dropped(older)
            .expand(Instant::now())
            .expect("expand");
        let rects = partial_rects(expanded.plan);
        assert!(rects.contains(&damage_rect(6.0, 6.0, 12.0, 12.0)));
        assert!(rects.contains(&damage_rect(30.0, 30.0, 36.0, 36.0)));
    }

    fn clip_entry(rect: [f32; 4]) -> GpuClipEntry {
        GpuClipEntry {
            rect,
            corner_radius: [0.0; 4],
            meta: [0, 1, 0, 0],
        }
    }

    fn zero_instance(clip_index: f32) -> GpuPrimitive {
        GpuPrimitive {
            bounds: [0.0; 4],
            corner_radius: [0.0; 4],
            color0: [0.0; 4],
            color1: [0.0; 4],
            params0: [0.0; 4],
            params1: [clip_index, 0.0, 0.0, 0.0],
            uv: [0.0; 4],
            clip_rect: [0.0; 4],
        }
    }

    #[test]
    fn clip_overflow_is_collapsed_to_one_conservative_entry_and_remapped() {
        let mut payload = FramePayload::empty();
        payload.clips = (0..8).map(|index| clip_entry([index as f32; 4])).collect();
        payload.instances = bytes::Bytes::from(
            bytemuck::cast_slice(&[
                zero_instance(1.0),
                zero_instance(3.0),
                zero_instance(9.0),
                zero_instance(0.0),
            ])
            .to_vec(),
        );
        payload.instance_count = 4;
        payload.drawn_instances = 4;
        payload.runs = bytes::Bytes::from(
            bytemuck::cast_slice(&[GpuGlyphRun {
                color: [1.0; 4],
                clip_rect: [0.0; 4],
                meta: [
                    6 | (3 << crate::paint::instance::GLYPH_RUN_META_CLIP_DEPTH_SHIFT),
                    2,
                ],
            }])
            .to_vec(),
        );
        payload.run_count = 1;
        payload.drawn_runs = 1;
        payload.ops = vec![FrameOp::Geometry {
            index: 0,
            clip_index: 9,
            clip_rect: [0; 4],
            bounds: damage_rect(0.0, 0.0, 1.0, 1.0),
            effect: 0,
        }];
        let max = 4;
        let hits = payload.enforce_clip_limit(max);
        assert_eq!(
            hits, 4,
            "边界项(3)、超限实例(9)、glyph run(6) 与几何(9) 都必须被计为重定向"
        );
        assert_eq!(payload.clip_limit_hits(), hits);
        assert_eq!(
            payload.clip_limit_dropped(),
            4,
            "8 条表截断到 4 条 ⇒ 丢弃 4 条"
        );
        assert_eq!(payload.clips().len(), max);
        let overflow = max - 1;
        let conservative = &payload.clips()[overflow];
        assert_eq!(conservative.meta, [0, 1, 0, 0], "溢出项是根矩形 clip");
        assert_eq!(
            conservative.rect,
            super::CONSERVATIVE_CLIP_RECT,
            "溢出项必须保守放大而不是裁剪内容"
        );
        let instances = bytemuck::cast_slice::<u8, GpuPrimitive>(payload.instance_bytes());
        assert_eq!(instances[0].params1[0], 1.0, "上限内引用保持不变");
        assert_eq!(
            instances[1].params1[0], overflow as f32,
            "边界索引 == max-1 的原始条目被保守项替换，引用同样重定向并计数"
        );
        assert_eq!(
            instances[2].params1[0], overflow as f32,
            "超限引用折叠到溢出项"
        );
        assert_eq!(instances[3].params1[0], 0.0, "哨兵引用保持不变");
        let runs = bytemuck::cast_slice::<u8, GpuGlyphRun>(payload.run_bytes());
        assert_eq!(
            runs[0].meta[0] & crate::paint::instance::GLYPH_RUN_META_CLIP_INDEX_MASK,
            overflow as u32,
            "glyph run 的 clip 引用同样折叠"
        );
        assert_eq!(
            runs[0].meta[0] >> crate::paint::instance::GLYPH_RUN_META_CLIP_DEPTH_SHIFT,
            3,
            "折叠只改索引，不改变链深字段"
        );
        let FrameOp::Geometry { clip_index, .. } = payload.ops()[0] else {
            panic!("必须是几何 op")
        };
        assert_eq!(clip_index, overflow as u32);
        for instance in bytemuck::cast_slice::<u8, GpuPrimitive>(payload.instance_bytes()) {
            assert!((instance.params1[0] as usize) < payload.clips().len());
        }
        assert_eq!(payload.enforce_clip_limit(max), 0, "第二次执行必须幂等");
        assert_eq!(payload.clip_limit_hits(), hits);
        assert_eq!(payload.clip_limit_dropped(), 4, "截断计数同样幂等");
    }

    #[test]
    fn a_clip_table_within_the_limit_is_left_untouched() {
        let mut payload = FramePayload::empty();
        payload.clips = (0..3).map(|index| clip_entry([index as f32; 4])).collect();
        let before = payload.clip_bytes().to_vec();
        payload.instances =
            bytes::Bytes::from(bytemuck::cast_slice(&[zero_instance(2.0)]).to_vec());
        payload.instance_count = 1;
        payload.drawn_instances = 1;
        assert_eq!(payload.enforce_clip_limit(super::MAX_CLIP_ENTRIES), 0);
        assert_eq!(payload.clip_limit_hits(), 0);
        assert_eq!(payload.clip_limit_dropped(), 0);
        assert_eq!(payload.clips().len(), 3);
        assert_eq!(payload.clip_bytes(), before.as_slice());
        let instances = bytemuck::cast_slice::<u8, GpuPrimitive>(payload.instance_bytes());
        assert_eq!(instances[0].params1[0], 2.0);
    }

    fn batch_instance_op(start: u32, len: u32, effect: u32) -> FrameOp {
        FrameOp::Instances {
            start,
            len,
            bounds: damage_rect(start as f32, 0.0, (start + len) as f32, 1.0),
            scroll: 0,
            effect,
        }
    }

    fn batch_glyph_op(run: u32, quad_base: u32, quads: u32, effect: u32) -> FrameOp {
        FrameOp::GlyphRun {
            run,
            quad_base,
            quads,
            bounds: damage_rect(0.0, 0.0, 1.0, 1.0),
            scroll: 0,
            effect,
        }
    }

    fn payload_with_ops(ops: Vec<FrameOp>) -> FramePayload {
        let mut payload = FramePayload::empty();
        payload.ops = ops;
        payload
    }

    #[test]
    fn continuous_instance_ops_merge_into_one_batch_across_the_old_cap() {
        let mut payload = payload_with_ops(vec![
            batch_instance_op(0, 64, 0),
            batch_instance_op(64, 64, 0),
            batch_instance_op(128, 2, 0),
        ]);
        payload.instance_count = 130;
        payload.drawn_instances = 130;
        payload.build_batches();
        assert_eq!(
            payload.batches().len(),
            1,
            "连续同 scroll/effect 的实例必须合并"
        );
        let batch = payload.batches()[0];
        assert_eq!(batch.kind, super::BatchKind::Instances);
        assert_eq!((batch.first_op, batch.op_len), (0, 3));
        assert_eq!((batch.start, batch.count), (0, 130));
    }

    #[test]
    fn effect_changes_and_geometry_ops_split_instance_batches() {
        let mut payload = payload_with_ops(vec![
            batch_instance_op(0, 2, 0),
            batch_instance_op(2, 2, 0),
            batch_instance_op(4, 2, 7),
            FrameOp::Geometry {
                index: 0,
                clip_index: 0,
                clip_rect: [0; 4],
                bounds: damage_rect(0.0, 0.0, 1.0, 1.0),
                effect: 0,
            },
            batch_instance_op(6, 2, 7),
        ]);
        payload.instance_count = 8;
        payload.drawn_instances = 8;
        payload.build_batches();
        let kinds: Vec<_> = payload
            .batches()
            .iter()
            .map(|batch| (batch.kind, batch.first_op, batch.op_len))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (super::BatchKind::Instances, 0, 2),
                (super::BatchKind::Instances, 2, 1),
                (super::BatchKind::Geometry, 3, 1),
                (super::BatchKind::Instances, 4, 1),
            ],
            "跨 effect/几何 op 必须切批"
        );
    }

    fn zero_glyph_quads(count: u32) -> bytes::Bytes {
        let quads = vec![
            GpuGlyphQuad {
                x: 0.0,
                y: 0.0,
                uv: [0; 4],
                wh_page_flags: 0,
            };
            count as usize
        ];
        bytes::Bytes::copy_from_slice(bytemuck::cast_slice(&quads))
    }

    fn quad_run_ordinals(payload: &FramePayload) -> Vec<u32> {
        bytemuck::cast_slice::<u8, GpuGlyphQuad>(payload.quad_bytes())
            .iter()
            .map(|quad| (quad.wh_page_flags >> 25) & 0x7F)
            .collect()
    }

    #[test]
    fn contiguous_glyph_runs_merge_and_pack_batch_ordinals() {
        let mut payload = payload_with_ops(vec![
            batch_glyph_op(0, 0, 2, 0),
            batch_glyph_op(1, 2, 3, 0),
            batch_glyph_op(2, 5, 1, 0),
        ]);
        payload.quads = zero_glyph_quads(6);
        payload.quad_count = 6;
        payload.run_count = 3;
        payload.drawn_runs = 3;
        payload.build_batches();
        assert_eq!(
            payload.batches().len(),
            1,
            "连续同 scroll/effect 的 run 必须合并"
        );
        let batch = payload.batches()[0];
        assert_eq!(batch.kind, super::BatchKind::GlyphRun);
        assert_eq!((batch.first_op, batch.op_len), (0, 3));
        assert_eq!((batch.start, batch.quad_base, batch.count), (0, 0, 6));
        assert_eq!(
            quad_run_ordinals(&payload),
            vec![0, 0, 1, 1, 1, 2],
            "每个 quad 必须携带批内 run 序号"
        );
    }

    #[test]
    fn glyph_run_gaps_and_effect_changes_split_glyph_batches() {
        let mut payload = payload_with_ops(vec![
            batch_glyph_op(0, 0, 1, 0),
            batch_glyph_op(1, 2, 1, 0),
            batch_glyph_op(2, 3, 1, 9),
            batch_glyph_op(3, 4, 1, 9),
        ]);
        payload.quads = zero_glyph_quads(5);
        payload.quad_count = 5;
        payload.run_count = 4;
        payload.drawn_runs = 4;
        payload.build_batches();
        let layout: Vec<_> = payload
            .batches()
            .iter()
            .map(|batch| (batch.first_op, batch.op_len))
            .collect();
        assert_eq!(
            layout,
            vec![(0, 1), (1, 1), (2, 2)],
            "quad 不连续或 effect 变化时不得合并"
        );
        assert_eq!(quad_run_ordinals(&payload), vec![0, 0, 0, 0, 1]);
    }

    #[test]
    fn glyph_batches_never_exceed_the_seven_bit_run_budget() {
        let ops = (0..130u32)
            .map(|run| batch_glyph_op(run, run, 1, 0))
            .collect();
        let mut payload = payload_with_ops(ops);
        payload.quads = zero_glyph_quads(130);
        payload.quad_count = 130;
        payload.run_count = 130;
        payload.drawn_runs = 130;
        payload.build_batches();
        let lengths: Vec<_> = payload.batches().iter().map(|batch| batch.op_len).collect();
        assert_eq!(lengths, vec![127, 3], "每批最多 127 个 run");
        for (batch_index, batch) in payload.batches().iter().enumerate() {
            assert!(batch.op_len <= 127);
            let range = batch.first_op as usize..(batch.first_op + batch.op_len) as usize;
            let expected: Vec<u32> = (0..batch.op_len).collect();
            let start = payload.ops()[range].first().map_or(0, |op| match op {
                FrameOp::GlyphRun { quad_base, .. } => *quad_base as usize,
                _ => 0,
            });
            let end = start + batch.count as usize;
            let ordinals: Vec<u32> = quad_run_ordinals(&payload)[start..end].to_vec();
            assert_eq!(
                ordinals, expected,
                "批 {batch_index} 内序号必须连续从 0 开始"
            );
        }
    }
}
