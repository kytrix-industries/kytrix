use windows::Win32::Graphics::Direct3D12::*;

use super::Persist;
use crate::{
    error::EngineError,
    math::{DeviceRect, dp},
    render::{
        compositor::{DamageRects, FramePlan, MAX_DRAW_PASSES, Plan},
        damage::MAX_DAMAGE_RECTS,
        windows::swapchain::BUFFER_COUNT,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetState {
    Fresh,
    PersistValid,
    PersistInvalid,
}

impl TargetState {
    pub(crate) fn is_fresh(self) -> bool {
        matches!(self, Self::Fresh)
    }

    pub(crate) fn is_persist_valid(self) -> bool {
        matches!(self, Self::PersistValid)
    }

    pub(crate) fn on_target_created(&mut self) {
        *self = Self::Fresh;
    }

    pub(crate) fn on_presented(&mut self) {
        if self.is_fresh() {
            *self = Self::PersistInvalid;
        }
    }

    pub(crate) fn on_present_failed(&mut self) {
        *self = Self::Fresh;
    }

    pub(crate) fn on_direct_draw(&mut self) {
        *self = Self::PersistInvalid;
    }

    pub(crate) fn on_full_persist_draw(&mut self) {
        *self = Self::PersistValid;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameDraw {
    Direct,
    Full,
    Incremental,
}

pub(crate) fn requires_full_draw(frame: FramePlan, damage: Option<&DamageRects>) -> bool {
    frame.is_full() || (matches!(frame.plan(), Plan::Partial(_)) && damage.is_none())
}

pub(crate) fn frame_draw(state: TargetState, plan: Plan, has_swapchain: bool) -> FrameDraw {
    let full_draw = plan.is_full() || matches!(plan, Plan::Idle) || state.is_fresh();
    if full_draw {
        return if has_swapchain {
            FrameDraw::Direct
        } else {
            FrameDraw::Full
        };
    }
    if state.is_persist_valid() {
        FrameDraw::Incremental
    } else {
        FrameDraw::Full
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyExtent {
    Full,
    Rects(DamageRects),
}

impl CopyExtent {
    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) fn bytes(self, size: (u32, u32)) -> u64 {
        match self {
            Self::Full => surface_bytes(size),
            Self::Rects(rects) => clamped_area(&rects, size).saturating_mul(4),
        }
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) fn rects(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Rects(rects) => u32::try_from(rects.as_slice().len()).unwrap_or(u32::MAX),
        }
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) const fn is_full(self) -> bool {
        matches!(self, Self::Full)
    }
}

#[cfg(any(test, feature = "perf-probe"))]
pub(crate) fn surface_bytes(size: (u32, u32)) -> u64 {
    u64::from(size.0)
        .saturating_mul(u64::from(size.1))
        .saturating_mul(4)
}

#[derive(Clone, Copy, Debug)]
struct BufferSyncState {
    pending: DamageRects,
    full: bool,
}

impl BufferSyncState {
    const UNSYNCED: Self = Self {
        pending: DamageRects::new(),
        full: true,
    };
}

const SYNC_SLOTS: usize = BUFFER_COUNT as usize;

pub(crate) struct BufferSyncs {
    slots: [BufferSyncState; SYNC_SLOTS],
}

impl BufferSyncs {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [BufferSyncState::UNSYNCED; SYNC_SLOTS],
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.slots = [BufferSyncState::UNSYNCED; SYNC_SLOTS];
    }

    pub(crate) fn take_copy(
        &mut self,
        index: u32,
        damage: Option<&DamageRects>,
        content: (u32, u32),
    ) -> CopyExtent {
        let slot = &mut self.slots[index as usize % SYNC_SLOTS];
        let copy = match damage {
            None => CopyExtent::Full,
            Some(_) if slot.full => CopyExtent::Full,
            Some(damage) => {
                let mut rects = slot.pending;
                merge_damage(&mut rects, damage);
                if clamped_area(&rects, content) >= u64::from(content.0) * u64::from(content.1) {
                    CopyExtent::Full
                } else {
                    CopyExtent::Rects(rects)
                }
            }
        };
        *slot = BufferSyncState {
            pending: DamageRects::new(),
            full: false,
        };
        copy
    }

    pub(crate) fn record_missed(&mut self, index: u32, damage: Option<&DamageRects>) {
        let slot = &mut self.slots[index as usize % SYNC_SLOTS];
        match damage {
            None => {
                slot.full = true;
                slot.pending = DamageRects::new();
            }
            Some(damage) if !slot.full => merge_damage(&mut slot.pending, damage),
            Some(_) => {}
        }
    }

    pub(crate) fn record_missed_others(&mut self, presented: u32, damage: Option<&DamageRects>) {
        for index in 0..SYNC_SLOTS as u32 {
            if index % SYNC_SLOTS as u32 != presented % SYNC_SLOTS as u32 {
                self.record_missed(index, damage);
            }
        }
    }
}

impl Default for BufferSyncs {
    fn default() -> Self {
        Self::new()
    }
}

fn merge_damage(pending: &mut DamageRects, damage: &DamageRects) {
    for rect in damage.as_slice() {
        if pending
            .as_slice()
            .iter()
            .any(|existing| contains(*existing, *rect))
        {
            continue;
        }
        if pending.push(*rect) {
            continue;
        }
        pending.coalesce(MAX_DAMAGE_RECTS - MAX_DRAW_PASSES);
        debug_assert!(
            pending.push(*rect),
            "a frame's damage set exceeds the draw-pass budget"
        );
    }
}

fn contains(outer: DeviceRect, inner: DeviceRect) -> bool {
    outer.x0 <= inner.x0 && outer.y0 <= inner.y0 && outer.x1 >= inner.x1 && outer.y1 >= inner.y1
}

fn clamped_area(rects: &DamageRects, content: (u32, u32)) -> u64 {
    let surface = DeviceRect::new(dp(0), dp(0), dp(content.0 as i32), dp(content.1 as i32));
    rects
        .as_slice()
        .iter()
        .map(|rect| rect.intersect(surface))
        .filter(|rect| !rect.is_empty())
        .map(|rect| {
            u64::from(rect.width().value() as u32) * u64::from(rect.height().value() as u32)
        })
        .sum()
}

pub(crate) fn clamp_damage(
    damage: Option<&DamageRects>,
    content: (u32, u32),
) -> Option<DamageRects> {
    let surface = DeviceRect::new(dp(0), dp(0), dp(content.0 as i32), dp(content.1 as i32));
    let damage = damage?;
    let mut clamped = DamageRects::new();
    let mut outside = 0usize;
    for rect in damage.as_slice() {
        let rect = rect.intersect(surface);
        if rect.is_empty() {
            outside += 1;
            continue;
        }
        if !clamped.push(rect) {
            return None;
        }
    }
    if outside > 0 && clamped.is_empty() {
        return None;
    }
    clamped.coalesce(MAX_DRAW_PASSES);
    Some(clamped)
}

pub(crate) fn copy_to_back(
    list: &ID3D12GraphicsCommandList,
    persist: &Persist,
    back: &ID3D12Resource,
    extent: CopyExtent,
) -> Result<(), EngineError> {
    transition(
        list,
        &persist.texture,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
    );
    transition(
        list,
        back,
        D3D12_RESOURCE_STATE_PRESENT,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    match extent {
        CopyExtent::Full => {
            let whole = DeviceRect::new(
                dp(0),
                dp(0),
                dp(persist.size.0 as i32),
                dp(persist.size.1 as i32),
            );
            copy_rect(list, &persist.texture, back, &whole);
        }
        CopyExtent::Rects(rects) => {
            for rect in rects.as_slice() {
                copy_rect(list, &persist.texture, back, rect);
            }
        }
    }
    transition(
        list,
        &persist.texture,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    transition(
        list,
        back,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_PRESENT,
    );
    Ok(())
}

pub(crate) fn transition(
    list: &ID3D12GraphicsCommandList,
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: core::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: core::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    unsafe { list.ResourceBarrier(core::slice::from_ref(&barrier)) };
    unsafe {
        let transition: &mut D3D12_RESOURCE_TRANSITION_BARRIER = &mut barrier.Anonymous.Transition;
        core::mem::ManuallyDrop::drop(&mut transition.pResource);
    }
}

pub(crate) fn copy_rect(
    list: &ID3D12GraphicsCommandList,
    source: &ID3D12Resource,
    destination: &ID3D12Resource,
    rect: &DeviceRect,
) {
    let mut destination_location = D3D12_TEXTURE_COPY_LOCATION {
        pResource: core::mem::ManuallyDrop::new(Some(destination.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let mut source_location = D3D12_TEXTURE_COPY_LOCATION {
        pResource: core::mem::ManuallyDrop::new(Some(source.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let region = D3D12_BOX {
        left: rect.x0.value() as u32,
        top: rect.y0.value() as u32,
        front: 0,
        right: rect.x1.value() as u32,
        bottom: rect.y1.value() as u32,
        back: 1,
    };
    unsafe {
        list.CopyTextureRegion(
            &destination_location,
            rect.x0.value() as u32,
            rect.y0.value() as u32,
            0,
            &source_location,
            Some(&region),
        )
    };
    unsafe {
        core::mem::ManuallyDrop::drop(&mut destination_location.pResource);
        core::mem::ManuallyDrop::drop(&mut source_location.pResource);
    }
}

#[cfg(test)]
mod tests {
    use super::{BufferSyncs, CopyExtent, FrameDraw, TargetState, clamp_damage, frame_draw};
    use crate::{
        math::{DeviceRect, dp},
        render::{
            compositor::{DamageRects, FramePlan, MAX_DRAW_PASSES, Plan},
            damage::MAX_DAMAGE_RECTS,
        },
    };

    fn damage(rects: &[DeviceRect]) -> DamageRects {
        let mut damage = DamageRects::new();
        for rect in rects {
            assert!(damage.push(*rect));
        }
        damage
    }

    fn partial(rects: &[DeviceRect]) -> Plan {
        Plan::Partial(damage(rects))
    }

    #[test]
    fn the_target_state_has_one_transition_table() {
        let mut state = TargetState::Fresh;
        assert!(state.is_fresh());
        state.on_presented();
        assert_eq!(state, TargetState::PersistInvalid, "present 之后不再 fresh");

        state = TargetState::PersistValid;
        state.on_presented();
        assert_eq!(state, TargetState::PersistValid, "局部帧保持有效");

        state.on_direct_draw();
        assert_eq!(state, TargetState::PersistInvalid, "直绘之后 persist 过期");
        state.on_full_persist_draw();
        assert_eq!(state, TargetState::PersistValid);

        state.on_present_failed();
        assert_eq!(state, TargetState::Fresh, "失败 ⇒ 下一帧必须整帧重来");
        state.on_target_created();
        assert_eq!(state, TargetState::Fresh, "重建目标 ⇒ Fresh");
    }

    #[test]
    fn full_frames_draw_directly_into_the_back_buffer() {
        assert_eq!(
            frame_draw(TargetState::PersistValid, Plan::Full, true),
            FrameDraw::Direct
        );
        assert_eq!(
            frame_draw(TargetState::Fresh, Plan::Full, true),
            FrameDraw::Direct
        );
        assert_eq!(
            frame_draw(
                TargetState::Fresh,
                partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]),
                true
            ),
            FrameDraw::Direct
        );
        assert_eq!(
            frame_draw(
                TargetState::PersistInvalid,
                partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]),
                true
            ),
            FrameDraw::Full
        );
        assert_eq!(
            frame_draw(
                TargetState::PersistValid,
                partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]),
                true
            ),
            FrameDraw::Incremental
        );
        assert_eq!(
            frame_draw(TargetState::PersistInvalid, Plan::Full, false),
            FrameDraw::Full
        );
        assert_eq!(
            frame_draw(
                TargetState::PersistInvalid,
                partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]),
                false
            ),
            FrameDraw::Full
        );
        assert_eq!(
            frame_draw(
                TargetState::PersistValid,
                partial(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]),
                false
            ),
            FrameDraw::Incremental
        );
    }

    #[test]
    fn the_backend_clamps_damage_to_the_current_content() {
        let content = (800, 600);
        let dirty = damage(&[DeviceRect::new(dp(700), dp(500), dp(1200), dp(900))]);
        let clamped = clamp_damage(Some(&dirty), content).expect("inside");
        assert_eq!(
            clamped.as_slice(),
            &[DeviceRect::new(dp(700), dp(500), dp(800), dp(600))]
        );

        let outside = damage(&[DeviceRect::new(dp(810), dp(10), dp(900), dp(40))]);
        assert_eq!(clamp_damage(Some(&outside), content), None);
        assert_eq!(clamp_damage(None, content), None);
        let mut many = DamageRects::new();
        for index in 0..MAX_DAMAGE_RECTS as i32 {
            assert!(many.push(DeviceRect::new(dp(index), dp(0), dp(index + 1), dp(1))));
        }
        let clamped = clamp_damage(Some(&many), content).expect("capacity fits");
        assert!(clamped.as_slice().len() <= MAX_DRAW_PASSES);
        let small = damage(&[DeviceRect::new(dp(0), dp(0), dp(4), dp(4))]);
        let clamped = clamp_damage(Some(&small), content).expect("inside");
        assert_eq!(clamped.as_slice(), small.as_slice());
        let _ = FramePlan::new(Plan::Full, false);
    }

    #[test]
    fn buffer_syncs_copy_only_what_each_buffer_missed() {
        let content = (200, 200);
        let mut syncs = BufferSyncs::new();
        assert_eq!(syncs.take_copy(0, None, content), CopyExtent::Full);

        let frame_a = damage(&[DeviceRect::new(dp(0), dp(0), dp(20), dp(20))]);
        let frame_b = damage(&[DeviceRect::new(dp(100), dp(100), dp(120), dp(120))]);
        assert_eq!(syncs.take_copy(1, None, content), CopyExtent::Full);
        assert_eq!(syncs.take_copy(2, None, content), CopyExtent::Full);
        syncs.record_missed(0, Some(&frame_a));
        syncs.record_missed(2, Some(&frame_a));
        syncs.record_missed(0, Some(&frame_b));
        syncs.record_missed(2, Some(&frame_b));

        let copy = syncs.take_copy(2, Some(&frame_b), content);
        let CopyExtent::Rects(rects) = copy else {
            panic!("expected rect copy, got {copy:?}");
        };
        for expected in [
            DeviceRect::new(dp(0), dp(0), dp(20), dp(20)),
            DeviceRect::new(dp(100), dp(100), dp(120), dp(120)),
        ] {
            assert!(
                rects.as_slice().iter().any(|rect| rect.x0 <= expected.x0
                    && rect.y0 <= expected.y0
                    && rect.x1 >= expected.x1
                    && rect.y1 >= expected.y1),
                "missing {expected:?} in {:?}",
                rects.as_slice()
            );
        }
        let copy = syncs.take_copy(2, Some(&frame_b), content);
        let CopyExtent::Rects(rects) = copy else {
            panic!("expected rect copy after syncing");
        };
        assert_eq!(rects.as_slice(), frame_b.as_slice());
    }

    #[test]
    fn a_full_frame_invalidates_every_buffer_sync() {
        let content = (200, 200);
        let mut syncs = BufferSyncs::new();
        assert_eq!(syncs.take_copy(0, None, content), CopyExtent::Full);
        syncs.record_missed_others(0, None);
        assert_eq!(
            syncs.take_copy(
                1,
                Some(&damage(&[DeviceRect::new(dp(0), dp(0), dp(4), dp(4))])),
                content
            ),
            CopyExtent::Full
        );
        syncs.invalidate();
        assert_eq!(
            syncs.take_copy(
                2,
                Some(&damage(&[DeviceRect::new(dp(0), dp(0), dp(4), dp(4))])),
                content
            ),
            CopyExtent::Full
        );
    }

    #[test]
    fn the_copy_degrades_to_full_when_the_area_reaches_the_content() {
        let content = (100, 100);
        let mut syncs = BufferSyncs::new();
        assert_eq!(syncs.take_copy(0, None, content), CopyExtent::Full);
        let mut huge = DamageRects::new();
        for index in 0..MAX_DRAW_PASSES as i32 {
            assert!(huge.push(DeviceRect::new(
                dp(0),
                dp(index * 25),
                dp(100),
                dp(index * 25 + 25)
            )));
        }
        assert_eq!(syncs.take_copy(0, Some(&huge), content), CopyExtent::Full);
    }

    #[test]
    fn a_partial_frame_without_a_visible_rect_upgrades_to_a_full_draw() {
        let content = (800, 600);
        let outside = damage(&[DeviceRect::new(dp(810), dp(10), dp(900), dp(40))]);
        let frame = FramePlan::new(Plan::Partial(outside), false);
        let clamped = clamp_damage(frame.present_dirty().as_ref(), content);
        assert_eq!(clamped, None);
        assert!(super::requires_full_draw(frame, clamped.as_ref()));
        let inside = damage(&[DeviceRect::new(dp(0), dp(0), dp(8), dp(8))]);
        let frame = FramePlan::new(Plan::Partial(inside), false);
        let clamped = clamp_damage(frame.present_dirty().as_ref(), content);
        assert!(!super::requires_full_draw(frame, clamped.as_ref()));
        assert!(super::requires_full_draw(
            FramePlan::new(Plan::Full, false),
            None
        ));
    }

    #[test]
    fn the_frame_plan_fresh_flag_is_derived_from_the_target_state() {
        assert!(FramePlan::new(Plan::Full, TargetState::Fresh.is_fresh()).is_fresh());
        assert!(!FramePlan::new(Plan::Full, TargetState::PersistValid.is_fresh()).is_fresh());
    }

    #[test]
    fn a_copy_extent_counts_the_bytes_it_writes_to_the_back_buffer() {
        let content = (800, 600);
        assert_eq!(
            CopyExtent::Full.bytes(content),
            800 * 600 * 4,
            "整面拷贝必须等于目标的全部像素"
        );
        assert_eq!(CopyExtent::Full.rects(), 1, "整面拷贝是一次 copy");
        assert!(CopyExtent::Full.is_full());
        let rects = damage(&[
            DeviceRect::new(dp(0), dp(0), dp(10), dp(20)),
            DeviceRect::new(dp(40), dp(30), dp(44), dp(34)),
        ]);
        let partial = CopyExtent::Rects(rects);
        assert_eq!(
            partial.bytes(content),
            (10 * 20 + 4 * 4) * 4,
            "多脏区拷贝只累计各矩形面积"
        );
        assert_eq!(partial.rects(), 2, "实际 copy 数必须等于矩形数");
        assert!(!partial.is_full());
        assert_eq!(super::surface_bytes((7, 5)), 7 * 5 * 4);
        assert!(
            partial.bytes(content) * 2 < CopyExtent::Full.bytes(content),
            "小改的 blit 必须远小于整帧，否则整帧削减指标没有意义"
        );
    }

    #[test]
    fn a_copy_extent_clamps_bytes_to_the_target_surface() {
        let content = (200, 200);
        let rects = damage(&[
            DeviceRect::new(dp(0), dp(0), dp(10), dp(20)),
            DeviceRect::new(dp(190), dp(190), dp(220), dp(220)),
        ]);
        assert_eq!(
            CopyExtent::Rects(rects).bytes(content),
            (10 * 20 + 10 * 10) * 4,
            "超出目标的矩形只能按目标内的面积计字节"
        );
        let outside = damage(&[DeviceRect::new(dp(1000), dp(1000), dp(1100), dp(1100))]);
        assert_eq!(
            CopyExtent::Rects(outside).bytes(content),
            0,
            "完全在目标外的拷贝不得计字节"
        );
    }

    #[test]
    fn repeated_damage_is_copied_once() {
        let content = (200, 200);
        let mut syncs = BufferSyncs::new();
        assert_eq!(syncs.take_copy(0, None, content), CopyExtent::Full);
        assert_eq!(syncs.take_copy(1, None, content), CopyExtent::Full);
        assert_eq!(syncs.take_copy(2, None, content), CopyExtent::Full);
        let repeated = damage(&[DeviceRect::new(dp(0), dp(0), dp(27), dp(10))]);
        for _ in 0..3 {
            syncs.record_missed_others(0, Some(&repeated));
        }
        let copy = syncs.take_copy(2, Some(&repeated), content);
        let CopyExtent::Rects(rects) = copy else {
            panic!("expected rect copy, got {copy:?}");
        };
        assert_eq!(
            rects.as_slice(),
            repeated.as_slice(),
            "同一个脏区跨 3 个 buffer 重复记账后只能实际 copy 一次"
        );
        assert_eq!(copy.rects(), 1, "实际 copy 数必须是去重后的矩形数");
        assert_eq!(
            copy.bytes(content),
            27 * 10 * 4,
            "重复的 270 px 脏区只计一次 1080 B（旧口径 3 × 1080 = 3240 B）"
        );
    }
}
