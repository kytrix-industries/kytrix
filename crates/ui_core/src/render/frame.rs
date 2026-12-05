use std::{
    mem::size_of,
    ops::Range,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
use crate::math::LogicalSize;
use crate::{
    paint::instance::{
        FrameOp, GLYPH_QUAD_BYTES, GLYPH_RUN_BYTES, GeometryDrawGpu, GpuClipEntry, GpuPrimitive,
        InstanceBuffer,
    },
    render::{chain::Palettes, compositor::Plan, stats::RenderStats, timer::GpuTimerSample},
    window::FrameIndex,
};

const INSTANCE_BYTES: usize = size_of::<GpuPrimitive>();

#[derive(Clone)]
pub(crate) struct InstanceChunk {
    start: u32,
    bytes: Arc<[u8]>,
    stride: usize,
}

impl InstanceChunk {
    pub(crate) fn range(&self) -> Range<u32> {
        self.start..self.start + (self.bytes.len() / self.stride) as u32
    }

    #[cfg(all(test, windows))]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub(crate) struct FramePayload {
    chunks: Vec<InstanceChunk>,
    run_chunks: Vec<InstanceChunk>,
    quad_chunks: Vec<InstanceChunk>,
    instance_count: u32,
    drawn_instances: u32,
    run_count: u32,
    drawn_runs: u32,
    quad_count: u32,
    drawn_quads: u32,
    ops: std::sync::Arc<[FrameOp]>,
    clips: Vec<GpuClipEntry>,
    geometry: Vec<GeometryDrawGpu>,
    scroll: Vec<[f32; 2]>,
    scroll_clip: Vec<[i32; 4]>,
    palette: Option<Arc<Palettes>>,
    layers: Option<Arc<[crate::render::layer::LayerOp]>>,
    bounds_reliable: bool,
    content_epoch: u32,
}

impl FramePayload {
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn from_buffer_delta(
        buffer: &mut InstanceBuffer,
        scroll: Vec<[f32; 2]>,
        scroll_clip: Vec<[i32; 4]>,
    ) -> Self {
        let mut buffers = pool_lock().pop().unwrap_or_default();
        buffers.chunks.clear();
        buffers.run_chunks.clear();
        buffers.quad_chunks.clear();
        let instance_count = buffer.instance_count();
        let ranges = buffer.changes().len();
        for index in 0..ranges {
            let range = buffer.changes()[index].clone();
            let bytes = &buffer.as_bytes()
                [range.start as usize * INSTANCE_BYTES..range.end as usize * INSTANCE_BYTES];
            buffers.chunks.push(InstanceChunk {
                start: range.start,
                bytes: Arc::from(bytes),
                stride: INSTANCE_BYTES,
            });
        }
        let run_count = buffer.run_count();
        if run_count > 0 {
            let run_ranges = buffer.changes_runs().len();
            for index in 0..run_ranges {
                let range = buffer.changes_runs()[index].clone();
                let bytes = &buffer.runs_as_bytes()
                    [range.start as usize * GLYPH_RUN_BYTES..range.end as usize * GLYPH_RUN_BYTES];
                buffers.run_chunks.push(InstanceChunk {
                    start: range.start,
                    bytes: Arc::from(bytes),
                    stride: GLYPH_RUN_BYTES,
                });
            }
        }
        let quad_count = buffer.quad_count();
        if quad_count > 0 {
            let quad_ranges = buffer.changes_quads().len();
            for index in 0..quad_ranges {
                let range = buffer.changes_quads()[index].clone();
                let bytes = &buffer.quads_as_bytes()[range.start as usize * GLYPH_QUAD_BYTES
                    ..range.end as usize * GLYPH_QUAD_BYTES];
                buffers.quad_chunks.push(InstanceChunk {
                    start: range.start,
                    bytes: Arc::from(bytes),
                    stride: GLYPH_QUAD_BYTES,
                });
            }
        }
        buffer.clear_changes();
        buffers.ops = buffer.ops_shared();
        buffers.clips.clear();
        buffer.write_clips_gpu(&mut buffers.clips);
        buffers.geometry.clear();
        buffers.geometry.extend_from_slice(buffer.geometry());
        buffers.scroll = scroll;
        buffers.scroll_clip = scroll_clip;
        let drawn_instances = buffer.len() as u32;
        let drawn_runs = buffer.run_len() as u32;
        let drawn_quads = buffer.quad_len() as u32;

        Self {
            chunks: buffers.chunks,
            run_chunks: buffers.run_chunks,
            quad_chunks: buffers.quad_chunks,
            instance_count,
            drawn_instances,
            run_count,
            drawn_runs,
            quad_count,
            drawn_quads,
            ops: buffers.ops,
            clips: buffers.clips,
            geometry: buffers.geometry,
            scroll: buffers.scroll,
            scroll_clip: buffers.scroll_clip,
            palette: None,
            layers: None,
            bounds_reliable: true,
            content_epoch: 0,
        }
    }

    pub(crate) fn full(
        buffer: &InstanceBuffer,
        scroll: Vec<[f32; 2]>,
        scroll_clip: Vec<[i32; 4]>,
    ) -> Self {
        let mut buffers = pool_lock().pop().unwrap_or_default();
        buffers.chunks.clear();
        let instance_count = buffer.instance_count();
        if instance_count > 0 {
            buffers.chunks.push(InstanceChunk {
                start: 0,
                bytes: Arc::from(buffer.as_bytes()),
                stride: INSTANCE_BYTES,
            });
        }
        buffers.run_chunks.clear();
        let run_count = buffer.run_count();
        if run_count > 0 {
            buffers.run_chunks.push(InstanceChunk {
                start: 0,
                bytes: Arc::from(buffer.runs_as_bytes()),
                stride: GLYPH_RUN_BYTES,
            });
        }
        buffers.quad_chunks.clear();
        let quad_count = buffer.quad_count();
        if quad_count > 0 {
            buffers.quad_chunks.push(InstanceChunk {
                start: 0,
                bytes: Arc::from(buffer.quads_as_bytes()),
                stride: GLYPH_QUAD_BYTES,
            });
        }
        buffers.ops = buffer.ops_shared();
        buffers.clips.clear();
        buffer.write_clips_gpu(&mut buffers.clips);
        buffers.geometry.clear();
        buffers.geometry.extend_from_slice(buffer.geometry());
        buffers.scroll = scroll;
        buffers.scroll_clip = scroll_clip;
        let drawn_instances = buffer.len() as u32;
        let drawn_runs = buffer.run_len() as u32;
        let drawn_quads = buffer.quad_len() as u32;

        Self {
            chunks: buffers.chunks,
            run_chunks: buffers.run_chunks,
            quad_chunks: buffers.quad_chunks,
            instance_count,
            drawn_instances,
            run_count,
            drawn_runs,
            quad_count,
            drawn_quads,
            ops: buffers.ops,
            clips: buffers.clips,
            geometry: buffers.geometry,
            scroll: buffers.scroll,
            scroll_clip: buffers.scroll_clip,
            palette: None,
            layers: None,
            bounds_reliable: true,
            content_epoch: 0,
        }
    }

    pub(crate) fn absorb(&mut self, mut dropped: Self) {
        absorb_chunks(&mut self.chunks, &mut dropped.chunks, self.instance_count);
        absorb_chunks(
            &mut self.run_chunks,
            &mut dropped.run_chunks,
            self.run_count,
        );
        absorb_chunks(
            &mut self.quad_chunks,
            &mut dropped.quad_chunks,
            self.quad_count,
        );
        {
            if self.palette.is_none() {
                self.palette = dropped.palette.take();
            }
            if self.layers.is_none() {
                self.layers = dropped.layers.take();
            }
        }
        self.bounds_reliable &= dropped.bounds_reliable;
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

    pub(crate) fn chunks(&self) -> &[InstanceChunk] {
        &self.chunks
    }

    pub(crate) fn run_chunks(&self) -> &[InstanceChunk] {
        &self.run_chunks
    }

    pub(crate) fn quad_chunks(&self) -> &[InstanceChunk] {
        &self.quad_chunks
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

    #[cfg(test)]
    pub(crate) fn instance_bytes(&self) -> &[u8] {
        self.chunks.first().map_or(&[], |chunk| &chunk.bytes)
    }

    #[cfg(test)]
    pub(crate) fn run_bytes(&self) -> &[u8] {
        self.run_chunks.first().map_or(&[], |chunk| &chunk.bytes)
    }

    #[cfg(test)]
    pub(crate) fn quad_bytes(&self) -> &[u8] {
        self.quad_chunks.first().map_or(&[], |chunk| &chunk.bytes)
    }

    #[cfg(test)]
    pub(crate) fn uploaded_bytes(&self) -> usize {
        self.chunks
            .iter()
            .chain(&self.run_chunks)
            .chain(&self.quad_chunks)
            .map(|chunk| chunk.bytes.len())
            .sum::<usize>()
    }

    pub(crate) fn empty() -> Self {
        Self {
            chunks: Vec::new(),
            run_chunks: Vec::new(),
            quad_chunks: Vec::new(),
            instance_count: 0,
            drawn_instances: 0,
            run_count: 0,
            drawn_runs: 0,
            quad_count: 0,
            drawn_quads: 0,
            ops: std::sync::Arc::from([]),
            clips: Vec::new(),
            geometry: Vec::new(),
            scroll: Vec::new(),
            scroll_clip: Vec::new(),
            palette: None,
            layers: None,
            bounds_reliable: true,
            content_epoch: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(test)]
pub(crate) struct ExpandStats {
    pub encoded_chunks: usize,
    pub encoded_geometry_chunks: usize,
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
    #[cfg(test)]
    pub motion: Option<Arc<crate::render::motion::MotionTable>>,
    #[cfg(test)]
    pub scroll_slides: Arc<[crate::render::motion::ScrollSlide]>,
    #[cfg(test)]
    pub evaluated_at: Instant,
    #[cfg(test)]
    pub stats: ExpandStats,
}

fn absorb_chunks(kept: &mut Vec<InstanceChunk>, dropped: &mut Vec<InstanceChunk>, count: u32) {
    let dropped_chunks = std::mem::take(dropped);
    if dropped_chunks.is_empty() {
        return;
    }
    let mut result: Vec<InstanceChunk> = Vec::with_capacity(dropped_chunks.len());
    let exhaustive = dropped_chunks.len().saturating_mul(kept.len()) <= 4096;
    for older in dropped_chunks {
        let range = older.range();
        if range.end > count {
            continue;
        }
        let covered = exhaustive
            && kept
                .iter()
                .any(|newer| newer.range().start <= range.start && range.end <= newer.range().end);
        if !covered {
            result.push(older);
        }
    }
    result.append(kept);
    *kept = result;
}

#[derive(Default)]
struct PayloadBuffers {
    chunks: Vec<InstanceChunk>,
    run_chunks: Vec<InstanceChunk>,
    quad_chunks: Vec<InstanceChunk>,
    ops: std::sync::Arc<[FrameOp]>,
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
        if self.chunks.capacity() == 0
            && self.run_chunks.capacity() == 0
            && self.quad_chunks.capacity() == 0
            && self.ops.is_empty()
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
            chunks: std::mem::take(&mut self.chunks),
            run_chunks: std::mem::take(&mut self.run_chunks),
            quad_chunks: std::mem::take(&mut self.quad_chunks),
            ops: std::mem::replace(&mut self.ops, std::sync::Arc::from([])),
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
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn from_header(
        header: crate::render::delta::FrameHeader,
        payload: FramePayload,
    ) -> Self {
        Self {
            index: header.index,
            scene: None,
            present_deadline: None,
            content_epoch: 0,
            payload,
            plan: header.plan,
            extra_plan: Plan::Idle,
            surface: header.surface,
            scale: header.scale.factor(),
            #[cfg(target_os = "linux")]
            surface_local: header.surface_local,
            #[cfg(target_os = "linux")]
            buffer_scale: header.buffer_scale,
            published_at: header.published_at,
        }
    }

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
        let expanded = crate::render::compose::expand_at(&scene, now, deadline)?;
        self.payload = expanded.payload;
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
            self.payload.absorb(dropped.payload);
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

const MAX_PENDING_RANGES: usize = 128;

pub(crate) struct InstanceMirror {
    instances: ArenaMirror,
    runs: ArenaMirror,
    quads: ArenaMirror,
}

impl InstanceMirror {
    pub(crate) fn new(slots: usize) -> Self {
        Self {
            instances: ArenaMirror::new(slots, INSTANCE_BYTES),
            runs: ArenaMirror::new(slots, GLYPH_RUN_BYTES),
            quads: ArenaMirror::new(slots, GLYPH_QUAD_BYTES),
        }
    }

    pub(crate) fn invalidate(&mut self, slot: usize) {
        self.instances.invalidate(slot);
        self.runs.invalidate(slot);
        self.quads.invalidate(slot);
    }

    pub(crate) fn prepare(&mut self, slot: usize, payload: &FramePayload) -> bool {
        let instances_full =
            self.instances
                .prepare(slot, payload.instance_count(), payload.chunks());
        self.runs
            .prepare(slot, payload.run_count(), payload.run_chunks());
        self.quads
            .prepare(slot, payload.quad_count(), payload.quad_chunks());
        instances_full
    }

    pub(crate) fn instances(&self) -> &ArenaMirror {
        &self.instances
    }

    pub(crate) fn runs(&self) -> &ArenaMirror {
        &self.runs
    }

    pub(crate) fn quads(&self) -> &ArenaMirror {
        &self.quads
    }

    pub(crate) fn finish(&mut self, slot: usize) {
        self.instances.finish(slot);
        self.runs.finish(slot);
        self.quads.finish(slot);
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn uploaded_bytes(&self) -> (usize, usize, usize) {
        (
            self.instances.uploaded_bytes(),
            self.runs.uploaded_bytes(),
            self.quads.uploaded_bytes(),
        )
    }
}

pub(crate) struct ArenaMirror {
    stride: usize,
    bytes: Vec<u8>,
    slots: Vec<SlotMirror>,
    writes: Vec<Range<u32>>,
    last_full: bool,
    payload_ranges: Vec<Range<u32>>,
}

struct SlotMirror {
    needs_full: bool,
    pending: Vec<Range<u32>>,
}

impl ArenaMirror {
    fn new(slots: usize, stride: usize) -> Self {
        Self {
            stride,
            bytes: Vec::new(),
            slots: (0..slots)
                .map(|_| SlotMirror {
                    needs_full: true,
                    pending: Vec::new(),
                })
                .collect(),
            writes: Vec::new(),
            last_full: false,
            payload_ranges: Vec::new(),
        }
    }

    pub(crate) fn invalidate(&mut self, slot: usize) {
        let state = &mut self.slots[slot];
        state.needs_full = true;
        state.pending.clear();
    }

    fn prepare(&mut self, slot: usize, count: u32, chunks: &[InstanceChunk]) -> bool {
        let Self {
            stride,
            bytes,
            slots,
            writes,
            last_full,
            payload_ranges,
        } = self;
        let needed = count as usize * *stride;
        if bytes.len() < needed {
            bytes.resize(needed, 0);
        } else {
            bytes.truncate(needed);
        }
        payload_ranges.clear();
        for chunk in chunks {
            let range = chunk.range();
            let start = range.start as usize * *stride;
            let end = start + chunk.bytes.len();
            assert!(end <= bytes.len(), "payload chunk escapes its arena");
            bytes[start..end].copy_from_slice(&chunk.bytes);
            payload_ranges.push(range);
        }
        normalize_ranges(payload_ranges);
        for state in slots.iter_mut() {
            state
                .pending
                .retain(|range| range.start < count && range.end <= count);
        }
        writes.clear();
        *last_full = false;
        let state = &mut slots[slot];
        let outstanding: u32 = state
            .pending
            .iter()
            .map(|range| range.end - range.start)
            .sum();
        if state.needs_full || outstanding.saturating_mul(2) >= count {
            *last_full = true;
            return true;
        }
        writes.extend(state.pending.iter().cloned());
        writes.extend(payload_ranges.iter().cloned());
        normalize_ranges(writes);
        let written: u32 = writes.iter().map(|range| range.end - range.start).sum();
        if written.saturating_mul(2) >= count {
            *last_full = true;
        }
        *last_full
    }

    #[cfg(test)]
    pub(crate) fn writes(&self) -> &[Range<u32>] {
        &self.writes
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn copy_into(&self, destination: *mut u8) {
        if self.bytes.is_empty() {
            return;
        }
        unsafe {
            if self.last_full {
                std::ptr::copy_nonoverlapping(self.bytes.as_ptr(), destination, self.bytes.len());
                return;
            }
            for range in &self.writes {
                let start = range.start as usize * self.stride;
                let end = range.end as usize * self.stride;
                if end > start {
                    std::ptr::copy_nonoverlapping(
                        self.bytes.as_ptr().add(start),
                        destination.add(start),
                        end - start,
                    );
                }
            }
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn uploaded_bytes(&self) -> usize {
        if self.last_full {
            return self.bytes.len();
        }
        self.writes
            .iter()
            .map(|range| (range.end - range.start) as usize * self.stride)
            .sum()
    }

    fn finish(&mut self, slot: usize) {
        let Self {
            slots,
            last_full,
            payload_ranges,
            writes,
            ..
        } = self;
        for (index, state) in slots.iter_mut().enumerate() {
            if index == slot {
                state.needs_full = false;
                state.pending.clear();
                continue;
            }
            for range in payload_ranges.iter() {
                push_range(&mut state.pending, range.clone());
            }
            if state.pending.len() > MAX_PENDING_RANGES {
                state.needs_full = true;
                state.pending.clear();
            }
        }
        writes.clear();
        *last_full = false;
    }
}

fn push_range(ranges: &mut Vec<Range<u32>>, range: Range<u32>) {
    if range.is_empty() {
        return;
    }
    let mut start = range.start;
    let mut end = range.end;
    let mut index = 0usize;
    while index < ranges.len() {
        let current = &ranges[index];
        if current.end < start || current.start > end {
            index += 1;
            continue;
        }
        start = start.min(current.start);
        end = end.max(current.end);
        ranges.remove(index);
    }
    ranges.push(start..end);
}

fn normalize_ranges(ranges: &mut Vec<Range<u32>>) {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut out = 0usize;
    for read in 0..ranges.len() {
        let range = ranges[read].clone();
        if out > 0 {
            let last = &mut ranges[out - 1];
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        ranges[out] = range;
        out += 1;
    }
    ranges.truncate(out);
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

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{
        FrameFeedback, FramePayload, FrameRequest, FrameSlot, InFlightRing, InstanceChunk,
        InstanceMirror, LatestFrame, MAX_FRAMES_IN_FLIGHT, ResyncGate, pool_lock,
    };
    #[cfg(target_os = "linux")]
    use crate::math::px;
    use crate::{
        math::{DeviceRect, dp},
        paint::instance::InstanceEncoder,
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
        seeded.chunks.reserve(4096);
        pool.push(seeded);
        assert_eq!(pool.len(), before + 1, "入池必须成功");
        let taken = pool.pop().expect("刚种下的缓冲必须能取回");
        assert!(
            taken.chunks.capacity() >= 4096,
            "池必须保留容量（capacity={}）",
            taken.chunks.capacity()
        );
        drop(taken);
        drop(pool);

        let encoder = InstanceEncoder::new();
        let payload = FramePayload::full(encoder.buffer(), Vec::new(), Vec::new());
        assert_eq!(payload.instance_count(), 0);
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
    fn a_dropped_frame_keeps_the_palette_of_the_older_one() {
        let older_palette = Arc::new(crate::render::chain::Palettes::default());
        let newer_palette = Arc::new(crate::render::chain::Palettes::default());
        let mut older = FramePayload::empty();
        older.set_palette(Some(Arc::clone(&older_palette)));
        let mut newer = FramePayload::empty();
        newer.absorb(older);
        assert!(
            newer
                .palette()
                .is_some_and(|palette| Arc::ptr_eq(palette, &older_palette)),
            "被吸收帧的 palette 不得丢失"
        );

        let mut fresh = FramePayload::empty();
        fresh.set_palette(Some(Arc::clone(&newer_palette)));
        let mut dropped = FramePayload::empty();
        dropped.set_palette(Some(Arc::clone(&older_palette)));
        fresh.absorb(dropped);
        assert!(
            fresh
                .palette()
                .is_some_and(|palette| Arc::ptr_eq(palette, &newer_palette)),
            "新帧自己的 palette 优先"
        );
    }

    fn manual_payload(chunks: &[(u32, &[u8])], count: u32) -> FramePayload {
        FramePayload {
            chunks: chunks
                .iter()
                .map(|(start, bytes)| InstanceChunk {
                    start: *start,
                    bytes: Arc::from(*bytes),
                    stride: super::INSTANCE_BYTES,
                })
                .collect(),
            run_chunks: Vec::new(),
            quad_chunks: Vec::new(),
            instance_count: count,
            drawn_instances: count,
            run_count: 0,
            drawn_runs: 0,
            quad_count: 0,
            drawn_quads: 0,
            ops: std::sync::Arc::from([]),
            clips: Vec::new(),
            geometry: Vec::new(),
            scroll: Vec::new(),
            scroll_clip: Vec::new(),
            palette: None,
            layers: None,
            bounds_reliable: true,
            content_epoch: 0,
        }
    }

    fn apply_mirror(mirror: &InstanceMirror, full: bool, target: &mut [u8]) {
        if full {
            target.copy_from_slice(&mirror.instances().bytes()[..target.len()]);
            return;
        }
        for range in mirror.instances().writes() {
            let start = range.start as usize * 128;
            let end = range.end as usize * 128;
            target[start..end].copy_from_slice(&mirror.instances().bytes()[start..end]);
        }
    }

    #[test]
    fn a_replaced_frame_absorbs_its_instance_chunks() {
        let mut newer = manual_payload(&[(0, &[9u8; 128])], 8);
        let older = manual_payload(&[(2, &[7u8; 256])], 8);
        newer.absorb(older);
        let starts: Vec<u32> = newer.chunks.iter().map(|chunk| chunk.start).collect();
        assert_eq!(
            starts,
            vec![2, 0],
            "应用顺序必须是「旧块在前、新块在后」（重叠时新块覆盖）"
        );
    }

    #[test]
    fn absorb_drops_chunks_fully_covered_by_newer_bytes() {
        let mut newer = manual_payload(&[(0, &[2u8; 512])], 8);
        let older = manual_payload(&[(1, &[1u8; 256])], 8);
        newer.absorb(older);
        assert_eq!(
            newer.chunks.len(),
            1,
            "被覆盖的旧块必须丢掉：{:?}",
            newer
                .chunks
                .iter()
                .map(InstanceChunk::range)
                .collect::<Vec<_>>()
        );
        assert_eq!(newer.chunks[0].start, 0);
    }

    #[test]
    fn a_dropped_frame_never_contributes_bytes_outside_a_smaller_arena() {
        let older = manual_payload(&[(0, &[7u8; 12 * 128])], 12);
        let mut newer = manual_payload(&[(0, &[9u8; 5 * 128])], 5);
        newer.absorb(older);
        let ranges: Vec<std::ops::Range<u32>> =
            newer.chunks().iter().map(InstanceChunk::range).collect();
        assert!(
            ranges
                .iter()
                .all(|range| range.end <= newer.instance_count()),
            "合并后的块必须落在实例环内（块 {ranges:?}，环 0..{}）",
            newer.instance_count()
        );
        let mut mirror = InstanceMirror::new(1);
        assert!(mirror.prepare(0, &newer), "合并后的载荷必须整块写进镜像");
        assert!(
            mirror.instances().bytes().iter().all(|byte| *byte == 9),
            "镜像里只允许出现新帧的字节"
        );
    }

    #[test]
    fn replacing_a_pending_frame_merges_its_instance_chunks() {
        let mut slot = LatestFrame::new();
        let mut first = request(1, Plan::Full);
        first.payload = manual_payload(&[(4, &[1u8; 128])], 8);
        slot.publish(first);
        let mut second = request(2, partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]));
        second.payload = manual_payload(&[(0, &[2u8; 128])], 8);
        slot.publish(second);

        let frame = slot.take().expect("latest frame");
        assert_eq!(frame.index.get(), 2, "新序号胜出");
        let starts: Vec<u32> = frame.payload.chunks().iter().map(|c| c.start).collect();
        assert_eq!(starts, vec![4, 0], "旧帧的实例块必须并进新帧");
    }

    #[test]
    fn the_instance_mirror_converges_every_slot_after_rotation() {
        let mut mirror = InstanceMirror::new(3);
        let first = manual_payload(&[(0, &[1u8; 16 * 128])], 16);
        assert!(mirror.prepare(0, &first), "从未写过的槽必须整块写");
        let mut gpu = [
            vec![0u8; 16 * 128],
            vec![0u8; 16 * 128],
            vec![0u8; 16 * 128],
        ];
        apply_mirror(&mirror, true, &mut gpu[0]);
        mirror.finish(0);
        assert_eq!(gpu[0], mirror.instances().bytes(), "槽 0 与镜像一致");

        let second = manual_payload(&[(3, &[2u8; 128])], 16);
        assert!(mirror.prepare(1, &second));
        apply_mirror(&mirror, true, &mut gpu[1]);
        mirror.finish(1);
        assert_eq!(gpu[1], mirror.instances().bytes());

        let third = manual_payload(&[(0, &[3u8; 128])], 16);
        assert!(!mirror.prepare(0, &third), "欠账 + 本帧变化不足以整块写");
        let writes: Vec<std::ops::Range<u32>> = mirror.instances().writes().to_vec();
        assert_eq!(writes, vec![0..1, 3..4], "只写「欠账 ∪ 本帧变化」的区间");
        apply_mirror(&mirror, false, &mut gpu[0]);
        mirror.finish(0);
        assert_eq!(
            gpu[0],
            mirror.instances().bytes(),
            "增量补写之后槽 0 与镜像一致"
        );

        let fourth = manual_payload(&[(8, &[4u8; 128])], 16);
        assert!(mirror.prepare(2, &fourth));
        apply_mirror(&mirror, true, &mut gpu[2]);
        mirror.finish(2);
        assert_eq!(gpu[2], mirror.instances().bytes());
        assert_eq!(mirror.instances().bytes()[0], 3);
        assert_eq!(mirror.instances().bytes()[128 * 3], 2);
        assert_eq!(mirror.instances().bytes()[128 * 8], 4);
        assert_eq!(mirror.instances().bytes()[128 * 5], 1);
    }

    #[test]
    fn an_invalidated_slot_is_rewritten_in_full() {
        let mut mirror = InstanceMirror::new(1);
        let first = manual_payload(&[(0, &[5u8; 4 * 128])], 4);
        assert!(mirror.prepare(0, &first));
        mirror.finish(0);
        let idle = manual_payload(&[], 4);
        assert!(!mirror.prepare(0, &idle));
        mirror.finish(0);
        mirror.invalidate(0);
        assert!(mirror.prepare(0, &idle), "重构过的槽必须整块重写");
        mirror.finish(0);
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
}
