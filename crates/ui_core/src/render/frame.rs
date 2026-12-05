use std::{
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use bytes::Bytes;

#[cfg(target_os = "linux")]
use crate::math::LogicalSize;
#[cfg(any(test, feature = "test-support"))]
use crate::paint::instance::GpuPrimitive;
use crate::{
    paint::instance::{FrameOp, GeometryDrawGpu, GpuClipEntry, InstanceBuffer},
    render::{chain::Palettes, compositor::Plan, stats::RenderStats, timer::GpuTimerSample},
    window::FrameIndex,
};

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

        Self {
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
        }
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
        }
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
}
