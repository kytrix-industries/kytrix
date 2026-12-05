use std::sync::Arc;

use crate::{
    math::{LogicalPoint, LogicalRect},
    paint::{geometry::GeometryId, primitive::Primitive},
};

pub(crate) const CHUNK_RETIRE_FRAMES: u32 = 3;

pub(crate) const CHUNK_EFFECT_NONE: u32 = u32::MAX;

pub(crate) const CHUNK_TRANSLATE_NONE: u32 = u32::MAX;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PrimitiveBuffer {
    primitives: Vec<Primitive>,
}

impl PrimitiveBuffer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push(&mut self, primitive: Primitive) {
        self.primitives.push(primitive);
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.primitives.clear();
    }

    pub(crate) fn primitives(&self) -> &[Primitive] {
        &self.primitives
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChunkId {
    index: u32,
    generation: u32,
}

impl ChunkId {
    pub(crate) const NONE: Self = Self {
        index: u32::MAX,
        generation: 0,
    };

    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub(crate) const fn slot(self) -> u32 {
        self.index
    }

    pub(crate) const fn generation(self) -> u32 {
        self.generation
    }

    pub(crate) const fn is_none(self) -> bool {
        self.index == u32::MAX
    }

    #[cfg(test)]
    pub(crate) const fn for_test(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChainId {
    index: u32,
    generation: u32,
}

impl ChainId {
    pub(crate) const NONE: Self = Self {
        index: u32::MAX,
        generation: 0,
    };

    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub(crate) const fn index(self) -> u32 {
        self.index
    }

    pub(crate) const fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatchKey {
    pub kind: u8,
    pub tex_page: u8,
    pub chain_kind: u8,
    pub mutability: u8,
    pub flags: u32,
}

pub(crate) type RenderFlags = u32;

pub(crate) const CHUNK_FLAG_SCREEN_BAKED: u32 = 1 << 0;
pub(crate) const CHUNK_FLAG_HAS_GLYPHS: u32 = 1 << 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RenderSlot {
    pub chain: ChainId,
    pub chunk_head: ChunkId,
    pub bounds_local: LogicalRect,
    pub subtree_chunks: u32,
    pub flags: RenderFlags,
    pub order_pos: u32,
    pub own_chunks: u16,
    pub pad: u16,
}

impl Default for RenderSlot {
    fn default() -> Self {
        Self {
            chain: ChainId::NONE,
            chunk_head: ChunkId::NONE,
            bounds_local: LogicalRect::default(),
            subtree_chunks: 0,
            own_chunks: 0,
            flags: RenderFlags::default(),
            order_pos: 0,
            pad: 0,
        }
    }
}

impl RenderSlot {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[repr(C)]
#[derive(Clone, Debug)]
pub struct Chunk {
    pub payload: Arc<[Primitive]>,
    pub batch: BatchKey,
    pub chain: ChainId,
    pub version: u32,
    pub generation: u32,
    pub structure_epoch: u32,
    pub glyph_atlas_epoch: u32,
    pub scroll: u32,
    pub translate: u32,
    pub canvas_generation: u32,
    pub next: ChunkId,
    pub bounds_local: LogicalRect,
    pub painted_bounds_local: LogicalRect,
    pub baked_alpha: f32,
    pub flags: u32,
    pub bake: LogicalPoint,
}

impl Default for Chunk {
    fn default() -> Self {
        Self {
            payload: Arc::from([]),
            batch: BatchKey::default(),
            chain: ChainId::NONE,
            version: 0,
            generation: 0,
            structure_epoch: 0,
            glyph_atlas_epoch: 0,
            scroll: 0,
            translate: CHUNK_TRANSLATE_NONE,
            canvas_generation: 0,
            next: ChunkId::NONE,
            bounds_local: LogicalRect::default(),
            painted_bounds_local: LogicalRect::default(),
            baked_alpha: 1.0,
            flags: 0,
            bake: LogicalPoint::ZERO,
        }
    }
}

const _: () = {
    use core::mem::size_of;
    assert!(size_of::<ChunkId>() == 8);
    assert!(size_of::<RenderSlot>() == 48);
    assert!(size_of::<Chunk>() == 120);
};

#[derive(Debug)]
pub struct ChunkStore {
    slots: Vec<Chunk>,
    generations: Vec<u32>,
    live: Vec<bool>,
    effects: Vec<u32>,
    free: Vec<u32>,
    pending_free: Vec<(u32, u32)>,
    frame: u32,
    live_count: usize,
    dirty: Vec<ChunkId>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    dirty_complete: bool,
    changed: Vec<ChunkId>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    changed_marks: Vec<u32>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    changed_epoch: u32,
    fast: bool,
    order: Vec<ChunkId>,
    order_epoch: u32,
    geometry_chunks: ahash::HashMap<ChunkId, (GeometryId, u32)>,
}

impl ChunkStore {
    pub fn empty() -> Self {
        Self {
            slots: Vec::new(),
            generations: Vec::new(),
            live: Vec::new(),
            effects: Vec::new(),
            free: Vec::new(),
            pending_free: Vec::new(),
            frame: 0,
            live_count: 0,
            dirty: Vec::new(),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            dirty_complete: true,
            changed: Vec::new(),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            changed_marks: Vec::new(),
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            changed_epoch: 0,
            fast: false,
            order: Vec::new(),
            order_epoch: 0,
            geometry_chunks: ahash::HashMap::default(),
        }
    }

    pub(crate) fn new() -> Self {
        Self::empty()
    }

    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        let now = self.frame;
        let Self {
            pending_free, free, ..
        } = self;
        pending_free.retain(|(frame, slot)| {
            if now.wrapping_sub(*frame) >= CHUNK_RETIRE_FRAMES {
                free.push(*slot);
                false
            } else {
                true
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn new_chunk(&mut self) -> ChunkId {
        self.alloc_payload(
            Arc::from([]),
            0,
            LogicalRect::default(),
            LogicalRect::default(),
        )
    }

    pub(crate) fn alloc_payload(
        &mut self,
        payload: Arc<[Primitive]>,
        scroll: u32,
        bounds: LogicalRect,
        painted: LogicalRect,
    ) -> ChunkId {
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                self.slots.push(Chunk::default());
                self.generations.push(1);
                self.live.push(false);
                self.effects.push(CHUNK_EFFECT_NONE);
                (self.slots.len() - 1) as u32
            }
        };
        let index = slot as usize;
        if self.generations[index] == 0 {
            self.generations[index] = 1;
        }
        self.effects[index] = CHUNK_EFFECT_NONE;
        let generation = self.generations[index];
        let id = ChunkId::new(slot, generation);
        self.slots[index] = Chunk {
            payload,
            generation,
            version: 1,
            scroll,
            bounds_local: bounds,
            painted_bounds_local: painted,
            next: ChunkId::NONE,
            ..Chunk::default()
        };
        self.live[index] = true;
        self.live_count += 1;
        self.dirty.push(id);
        id
    }

    pub(crate) fn update_payload(
        &mut self,
        id: ChunkId,
        payload: Arc<[Primitive]>,
        scroll: u32,
        bounds: LogicalRect,
        painted: LogicalRect,
    ) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        chunk.payload = payload;
        chunk.version = chunk.version.wrapping_add(1);
        chunk.scroll = scroll;
        chunk.bounds_local = bounds;
        chunk.painted_bounds_local = painted;
        self.dirty.push(id);
        true
    }

    pub(crate) fn set_next(&mut self, id: ChunkId, next: ChunkId) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        chunk.next = next;
        true
    }

    pub(crate) fn set_structure_epoch(&mut self, id: ChunkId, epoch: u32) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.structure_epoch = epoch;
        }
    }

    pub(crate) fn set_glyph_atlas_epoch(&mut self, id: ChunkId, epoch: u32) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.glyph_atlas_epoch = epoch;
        }
    }

    pub(crate) fn set_flags(&mut self, id: ChunkId, flags: u32) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.flags = flags;
        }
    }

    pub(crate) fn set_chain(&mut self, id: ChunkId, chain: ChainId) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.chain = chain;
        }
    }

    pub(crate) fn set_bake(&mut self, id: ChunkId, bake: LogicalPoint) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.bake = bake;
        }
    }

    pub(crate) fn chunk_bake(&self, id: ChunkId) -> LogicalPoint {
        self.get(id).map_or(LogicalPoint::ZERO, |chunk| chunk.bake)
    }

    pub(crate) fn chunk_chain(&self, id: ChunkId) -> ChainId {
        self.get(id).map_or(ChainId::NONE, |chunk| chunk.chain)
    }

    pub(crate) fn set_baked_alpha(&mut self, id: ChunkId, alpha: f32) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.baked_alpha = alpha;
        }
    }

    pub(crate) fn set_canvas_generation(&mut self, id: ChunkId, generation: u32) {
        if let Some(chunk) = self.get_mut(id) {
            chunk.canvas_generation = generation;
        }
    }

    pub(crate) fn release_chunk(&mut self, id: ChunkId) {
        let Some(chunk) = self.get(id) else {
            return;
        };
        let generation = chunk.generation;
        let slot = id.slot() as usize;
        self.slots[slot] = Chunk::default();
        self.live[slot] = false;
        self.effects[slot] = CHUNK_EFFECT_NONE;
        self.generations[slot] = generation.wrapping_add(1).max(1);
        self.live_count = self.live_count.saturating_sub(1);
        self.pending_free.push((self.frame, id.slot()));
        self.geometry_chunks.remove(&id);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn remove_now(&mut self, id: ChunkId) {
        if self.get(id).is_none() {
            return;
        }
        let slot = id.slot() as usize;
        let generation = self.generations[slot];
        self.slots[slot] = Chunk::default();
        self.live[slot] = false;
        self.effects[slot] = CHUNK_EFFECT_NONE;
        self.generations[slot] = generation.wrapping_add(1).max(1);
        self.live_count = self.live_count.saturating_sub(1);
        self.geometry_chunks.remove(&id);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn install(&mut self, id: ChunkId, mut chunk: Chunk) {
        let slot = id.slot() as usize;
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, Chunk::default);
            self.generations.resize(slot + 1, 0);
            self.live.resize(slot + 1, false);
            self.effects.resize(slot + 1, CHUNK_EFFECT_NONE);
        }
        chunk.generation = id.generation;
        let was_live = self.live[slot] && self.generations[slot] == id.generation;
        self.slots[slot] = chunk;
        self.generations[slot] = id.generation;
        self.live[slot] = true;
        if !was_live {
            self.live_count += 1;
        }
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn clear_live(&mut self) {
        for index in 0..self.slots.len() {
            if self.live[index] {
                self.live[index] = false;
                self.generations[index] = self.generations[index].wrapping_add(1).max(1);
                self.slots[index] = Chunk::default();
                self.effects[index] = CHUNK_EFFECT_NONE;
            }
        }
        self.live_count = 0;
        self.free.clear();
        self.pending_free.clear();
        self.dirty.clear();
        self.dirty_complete = true;
        self.geometry_chunks.clear();
    }

    pub(crate) fn get(&self, id: ChunkId) -> Option<&Chunk> {
        if id.is_none() {
            return None;
        }
        let slot = id.slot() as usize;
        if !self.live.get(slot).copied().unwrap_or(false)
            || self.generations.get(slot).copied() != Some(id.generation)
        {
            return None;
        }
        self.slots.get(slot)
    }

    pub(crate) fn get_mut(&mut self, id: ChunkId) -> Option<&mut Chunk> {
        if id.is_none() {
            return None;
        }
        let slot = id.slot() as usize;
        if !self.live.get(slot).copied().unwrap_or(false)
            || self.generations.get(slot).copied() != Some(id.generation)
        {
            return None;
        }
        self.slots.get_mut(slot)
    }

    pub(crate) fn chain(&self, head: ChunkId) -> impl Iterator<Item = ChunkId> + '_ {
        std::iter::successors(Some(head).filter(|id| !id.is_none()), move |id| {
            let next = self.get(*id)?.next;
            (!next.is_none()).then_some(next)
        })
    }

    pub(crate) fn chunk_state(&self, id: ChunkId) -> Option<(u32, &[Primitive])> {
        self.get(id).map(|chunk| (chunk.version, &*chunk.payload))
    }

    pub fn chunk_primitives(&self, id: ChunkId) -> Option<&[Primitive]> {
        self.get(id).map(|chunk| &*chunk.payload)
    }

    pub(crate) fn chunk_scroll(&self, id: ChunkId) -> u32 {
        self.get(id).map_or(0, |chunk| chunk.scroll)
    }

    pub(crate) fn chunk_translate(&self, id: ChunkId) -> u32 {
        self.get(id)
            .map_or(CHUNK_TRANSLATE_NONE, |chunk| chunk.translate)
    }

    pub(crate) fn set_chunk_translate(&mut self, id: ChunkId, translate: u32) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        if chunk.translate == translate {
            return false;
        }
        chunk.translate = translate;
        self.dirty.push(id);
        true
    }

    pub(crate) fn chunk_effect(&self, id: ChunkId) -> u32 {
        if self.get(id).is_none() {
            return CHUNK_EFFECT_NONE;
        }
        self.effects
            .get(id.slot() as usize)
            .copied()
            .unwrap_or(CHUNK_EFFECT_NONE)
    }

    pub(crate) fn set_chunk_effect(&mut self, id: ChunkId, effect: u32) -> bool {
        let slot = id.slot() as usize;
        if self.get(id).is_none() {
            return false;
        }
        if self.effects.get(slot).copied() == Some(effect) {
            return false;
        }
        if self.effects.len() <= slot {
            self.effects.resize(slot + 1, CHUNK_EFFECT_NONE);
        }
        self.effects[slot] = effect;
        true
    }

    pub(crate) fn bump_version(&mut self, id: ChunkId) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        chunk.version = chunk.version.wrapping_add(1);
        self.dirty.push(id);
        true
    }

    #[cfg(test)]
    pub(crate) fn set_chunk_scroll(&mut self, id: ChunkId, slot: u32) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        if chunk.scroll != slot {
            chunk.scroll = slot;
            chunk.version = chunk.version.wrapping_add(1);
            self.dirty.push(id);
        }
        true
    }

    pub(crate) fn set_chunk_geometry(&mut self, id: ChunkId, chunk: Option<(GeometryId, u32)>) {
        match chunk {
            Some(chunk) => {
                self.geometry_chunks.insert(id, chunk);
            }
            None => {
                self.geometry_chunks.remove(&id);
            }
        }
    }

    pub(crate) fn chunk_geometry(&self, id: ChunkId) -> Option<(GeometryId, u32)> {
        self.geometry_chunks.get(&id).copied()
    }

    #[cfg(test)]
    pub(crate) fn push(&mut self, id: ChunkId, primitive: Primitive) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        let mut primitives = chunk.payload.to_vec();
        primitives.push(primitive);
        chunk.payload = Arc::from(primitives);
        chunk.version = chunk.version.wrapping_add(1);
        self.dirty.push(id);
        true
    }

    #[cfg(test)]
    pub(crate) fn clear_chunk(&mut self, id: ChunkId) -> bool {
        let Some(chunk) = self.get_mut(id) else {
            return false;
        };
        chunk.payload = Arc::from([]);
        chunk.version = chunk.version.wrapping_add(1);
        self.dirty.push(id);
        true
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn take_dirty_chunks(&mut self, into: &mut Vec<ChunkId>) -> bool {
        std::mem::swap(into, &mut self.dirty);
        self.dirty.clear();
        let complete = self.dirty_complete;
        self.dirty_complete = true;
        complete
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn clear_frame(&mut self) {
        self.geometry_chunks.clear();
        for index in 0..self.slots.len() {
            if self.live[index] {
                self.slots[index].payload = Arc::from([]);
                self.slots[index].version = self.slots[index].version.wrapping_add(1);
            }
        }
        self.dirty_complete = false;
    }

    pub(crate) fn set_order(&mut self, order: &[ChunkId]) {
        if self.order == order {
            return;
        }
        self.order.clear();
        self.order.extend_from_slice(order);
        self.order_epoch = self.order_epoch.wrapping_add(1);
    }

    pub(crate) fn splice_insert(&mut self, at: usize, chunks: &[ChunkId]) {
        if chunks.is_empty() {
            return;
        }
        debug_assert!(at <= self.order.len(), "splice 锚点越界");
        self.order.splice(at..at, chunks.iter().copied());
        self.order_epoch = self.order_epoch.wrapping_add(1);
    }

    pub(crate) fn splice_remove(&mut self, at: usize, len: usize) {
        if len == 0 {
            return;
        }
        debug_assert!(at + len <= self.order.len(), "splice 区间越界");
        self.order.drain(at..at + len);
        self.order_epoch = self.order_epoch.wrapping_add(1);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn clear_order(&mut self) {
        self.order.clear();
        self.order_epoch = self.order_epoch.wrapping_add(1);
    }

    pub(crate) fn order(&self) -> &[ChunkId] {
        &self.order
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn order_epoch(&self) -> u32 {
        self.order_epoch
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn len(&self) -> usize {
        self.live_count
    }

    pub(crate) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn changed_chunks(&self) -> Option<&[ChunkId]> {
        self.fast.then_some(self.changed.as_slice())
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn apply(&mut self, delta: &crate::render::delta::SceneDelta) -> bool {
        crate::render::delta::apply_delta(self, delta)
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn begin_apply(&mut self, full: bool) {
        self.changed.clear();
        self.changed_epoch = self.changed_epoch.wrapping_add(1);
        if self.changed_epoch == 0 {
            self.changed_marks.fill(0);
            self.changed_epoch = 1;
        }
        self.fast = !full;
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn mark_changed(&mut self, id: ChunkId) {
        let slot = id.slot() as usize;
        if self.changed_marks.len() <= slot {
            self.changed_marks.resize(slot + 1, 0);
        }
        if self.changed_marks[slot] == self.changed_epoch {
            return;
        }
        self.changed_marks[slot] = self.changed_epoch;
        self.changed.push(id);
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn note_structural_change(&mut self) {
        self.fast = false;
    }

    pub fn iter(&self) -> impl Iterator<Item = &Primitive> + Clone + '_ {
        self.order
            .iter()
            .filter_map(|id| self.chunk_primitives(*id))
            .flatten()
    }

    pub fn primitive_count(&self) -> usize {
        self.iter().count()
    }

    pub fn is_empty(&self) -> bool {
        self.primitive_count() == 0
    }
}

#[cfg(test)]
use std::time::Instant;

#[cfg(test)]
use crate::window::{FrameIndex, WindowId};
use crate::{
    math::{DevicePixelRatio, DeviceRect},
    paint::{geometry::GeometrySnapshot, geometry_store::GeometryStore, instance::GeometryLookup},
    render::{
        chain::Palettes,
        delta::{ScrollSlotPaint, ScrollThumbOverlay},
        layer::LayerOp,
        motion::{MotionTable, ScrollSlide},
    },
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChunkSnapshot {
    pub payload: Arc<[Primitive]>,
    pub batch: BatchKey,
    pub chain: ChainId,
    pub effect: u32,
    pub scroll: u32,
    pub translate: u32,
    pub canvas_generation: u32,
    pub bake: LogicalPoint,
    pub bounds_local: LogicalRect,
    pub painted_bounds_local: LogicalRect,
    pub baked_alpha: f32,
    pub flags: u32,
    pub next: ChunkId,
    pub geometry_chunk: Option<(GeometryId, u32)>,
}

impl Default for ChunkSnapshot {
    fn default() -> Self {
        Self {
            payload: Arc::from([]),
            batch: BatchKey::default(),
            chain: ChainId::NONE,
            effect: CHUNK_EFFECT_NONE,
            scroll: 0,
            translate: CHUNK_TRANSLATE_NONE,
            canvas_generation: 0,
            bake: LogicalPoint::ZERO,
            bounds_local: LogicalRect::default(),
            painted_bounds_local: LogicalRect::default(),
            baked_alpha: 1.0,
            flags: 0,
            next: ChunkId::NONE,
            geometry_chunk: None,
        }
    }
}

impl ChunkSnapshot {
    fn from_store(chunk: &Chunk, effect: u32, geometry_chunk: Option<(GeometryId, u32)>) -> Self {
        Self {
            payload: Arc::clone(&chunk.payload),
            batch: chunk.batch,
            chain: chunk.chain,
            effect,
            scroll: chunk.scroll,
            translate: chunk.translate,
            canvas_generation: chunk.canvas_generation,
            bake: chunk.bake,
            bounds_local: chunk.bounds_local,
            painted_bounds_local: chunk.painted_bounds_local,
            baked_alpha: chunk.baked_alpha,
            flags: chunk.flags,
            next: chunk.next,
            geometry_chunk,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SceneScrollSlot {
    pub offset: LogicalPoint,
    pub viewport: DeviceRect,
    pub parent: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DamagePlan {
    full: bool,
    rects: Vec<DeviceRect>,
}

impl DamagePlan {
    pub(crate) fn from_summary(full: bool, rects: &[DeviceRect]) -> Self {
        Self {
            full,
            rects: if full { Vec::new() } else { rects.to_vec() },
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.full
    }

    pub(crate) fn rects(&self) -> &[DeviceRect] {
        &self.rects
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GeometryTable {
    entries: ahash::HashMap<GeometryId, Arc<GeometrySnapshot>>,
}

impl GeometryTable {
    fn collect(chunks: &[ChunkSnapshot], store: &GeometryStore) -> Self {
        let mut entries: ahash::HashMap<GeometryId, Arc<GeometrySnapshot>> =
            ahash::HashMap::with_capacity_and_hasher(chunks.len(), ahash::RandomState::default());
        for chunk in chunks {
            for primitive in chunk.payload.iter() {
                match primitive {
                    Primitive::Geometry(draw) => {
                        note_geometry(draw.id, store, &mut entries);
                    }
                    Primitive::Path(path) => {
                        note_geometry(path.geometry, store, &mut entries);
                    }
                    Primitive::Canvas(canvas) => {
                        for inner in canvas.primitives() {
                            match inner {
                                Primitive::Geometry(draw) => {
                                    note_geometry(draw.id, store, &mut entries);
                                }
                                Primitive::Path(path) => {
                                    note_geometry(path.geometry, store, &mut entries);
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Self { entries }
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> impl Iterator<Item = (GeometryId, Arc<GeometrySnapshot>)> + '_ {
        self.entries
            .iter()
            .map(|(id, snapshot)| (*id, Arc::clone(snapshot)))
    }
}

fn note_geometry(
    id: GeometryId,
    store: &GeometryStore,
    entries: &mut ahash::HashMap<GeometryId, Arc<GeometrySnapshot>>,
) {
    if entries.contains_key(&id) {
        return;
    }
    if let Some(snapshot) = store.snapshot_arc(id) {
        entries.insert(id, snapshot);
    }
}

impl GeometryLookup for GeometryTable {
    fn snapshot_arc(&self, id: GeometryId) -> Option<Arc<GeometrySnapshot>> {
        self.entries.get(&id).map(Arc::clone)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SceneMeta {
    #[cfg(test)]
    pub window: WindowId,
    #[cfg(test)]
    pub index: FrameIndex,
    pub surface: (u32, u32),
    pub scale: DevicePixelRatio,
    #[cfg(test)]
    pub published_at: Instant,
}

#[derive(Debug)]
pub(crate) struct Scene {
    meta: SceneMeta,
    chunks: Arc<[ChunkSnapshot]>,
    order: Arc<[ChunkId]>,
    palette: Arc<Palettes>,
    scroll: Arc<[SceneScrollSlot]>,
    layers: Arc<[LayerOp]>,
    geometries: Arc<GeometryTable>,
    motion: Option<Arc<MotionTable>>,
    scroll_slides: Arc<[ScrollSlide]>,
    thumbs: Arc<[ScrollThumbOverlay]>,
    damage: DamagePlan,
    image_layers: u32,
    content_epoch: u32,
}

impl Scene {
    pub(crate) fn meta(&self) -> SceneMeta {
        self.meta
    }

    #[cfg(test)]
    pub(crate) fn chunks(&self) -> &[ChunkSnapshot] {
        &self.chunks
    }

    pub(crate) fn chunk(&self, id: ChunkId) -> Option<&ChunkSnapshot> {
        self.chunks.get(id.slot() as usize)
    }

    pub(crate) fn order(&self) -> &[ChunkId] {
        &self.order
    }

    pub(crate) fn palette(&self) -> &Arc<Palettes> {
        &self.palette
    }

    pub(crate) fn scroll(&self) -> &[SceneScrollSlot] {
        &self.scroll
    }

    pub(crate) fn layers(&self) -> &[LayerOp] {
        &self.layers
    }

    pub(crate) fn geometries(&self) -> &GeometryTable {
        &self.geometries
    }

    pub(crate) fn motion(&self) -> Option<&Arc<MotionTable>> {
        self.motion.as_ref()
    }

    pub(crate) fn scroll_slides(&self) -> &[ScrollSlide] {
        &self.scroll_slides
    }

    pub(crate) fn thumbs(&self) -> &[ScrollThumbOverlay] {
        &self.thumbs
    }

    pub(crate) fn damage(&self) -> &DamagePlan {
        &self.damage
    }

    pub(crate) fn image_layers(&self) -> u32 {
        self.image_layers
    }

    pub(crate) fn content_epoch(&self) -> u32 {
        self.content_epoch
    }

    #[cfg(test)]
    pub(crate) fn with_zero_bake_for_test(&self) -> Scene {
        let chunks: Vec<ChunkSnapshot> = self
            .chunks
            .iter()
            .map(|chunk| {
                let mut zeroed = chunk.clone();
                zeroed.bake = LogicalPoint::ZERO;
                zeroed
            })
            .collect();
        let mut scene = self.duplicate_for_test();
        scene.chunks = Arc::from(chunks);
        scene
    }

    #[cfg(test)]
    fn duplicate_for_test(&self) -> Scene {
        Scene {
            meta: self.meta,
            chunks: Arc::clone(&self.chunks),
            order: Arc::clone(&self.order),
            palette: Arc::clone(&self.palette),
            scroll: Arc::clone(&self.scroll),
            layers: Arc::clone(&self.layers),
            geometries: Arc::clone(&self.geometries),
            motion: self.motion.clone(),
            scroll_slides: Arc::clone(&self.scroll_slides),
            thumbs: Arc::clone(&self.thumbs),
            damage: self.damage.clone(),
            image_layers: self.image_layers,
            content_epoch: self.content_epoch,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_motion_for_test(&self, motion: Option<Arc<MotionTable>>) -> Scene {
        let mut scene = self.duplicate_for_test();
        scene.motion = motion;
        scene
    }

    #[cfg(test)]
    pub(crate) fn with_scroll_slides_for_test(&self, slides: Arc<[ScrollSlide]>) -> Scene {
        let mut scene = self.duplicate_for_test();
        scene.scroll_slides = slides;
        scene
    }

    #[cfg(test)]
    pub(crate) fn with_thumbs_for_test(&self, thumbs: Arc<[ScrollThumbOverlay]>) -> Scene {
        let mut scene = self.duplicate_for_test();
        scene.thumbs = thumbs;
        scene
    }

    #[cfg(test)]
    pub(crate) fn with_layers_for_test(&self, layers: Arc<[LayerOp]>) -> Scene {
        let mut scene = self.duplicate_for_test();
        scene.layers = layers;
        scene
    }
}

pub(crate) struct SceneBuilder<'a> {
    pub chunks: &'a ChunkStore,
    pub geometry: &'a GeometryStore,
    pub scroll: &'a [ScrollSlotPaint],
    pub previous: Option<&'a Scene>,
    pub palette: Option<Arc<Palettes>>,
    pub layers: Option<Arc<[LayerOp]>>,
    pub motion: Option<Arc<MotionTable>>,
    pub scroll_slides: Option<Arc<[ScrollSlide]>>,
    pub thumbs: Option<Arc<[ScrollThumbOverlay]>>,
    pub damage: DamagePlan,
    pub image_layers: u32,
    pub content_changed: bool,
    pub meta: SceneMeta,
}

impl<'a> SceneBuilder<'a> {
    pub(crate) fn build(self) -> Scene {
        let Self {
            chunks: store,
            geometry,
            scroll,
            previous,
            palette,
            layers,
            motion,
            scroll_slides,
            thumbs,
            damage,
            image_layers,
            content_changed,
            meta,
        } = self;
        let mut snapshots: Vec<ChunkSnapshot> = Vec::with_capacity(store.slot_count());
        for slot in 0..store.slot_count() {
            let id = ChunkId::new(slot as u32, store.generations[slot]);
            let snapshot = match store.get(id) {
                Some(chunk) => ChunkSnapshot::from_store(
                    chunk,
                    store
                        .effects
                        .get(slot)
                        .copied()
                        .unwrap_or(CHUNK_EFFECT_NONE),
                    store.geometry_chunks.get(&id).copied(),
                ),
                None => ChunkSnapshot::default(),
            };
            snapshots.push(snapshot);
        }
        let palette = match (palette, previous) {
            (Some(palette), _) => palette,
            (None, Some(previous)) => Arc::clone(&previous.palette),
            (None, None) => Arc::new(Palettes::default()),
        };
        let layers = match (layers, previous) {
            (Some(layers), _) => layers,
            (None, Some(previous)) => Arc::clone(&previous.layers),
            (None, None) => Arc::from([]),
        };
        let motion = match (motion, previous) {
            (Some(motion), _) => Some(motion),
            (None, Some(previous)) => previous.motion.clone(),
            (None, None) => None,
        };
        let scroll_slides = match (scroll_slides, previous) {
            (Some(slides), _) => slides,
            (None, Some(previous)) => Arc::clone(&previous.scroll_slides),
            (None, None) => Arc::from([]),
        };
        let thumbs = match (thumbs, previous) {
            (Some(thumbs), _) => thumbs,
            (None, Some(previous)) => Arc::clone(&previous.thumbs),
            (None, None) => Arc::from([]),
        };
        let scroll: Arc<[SceneScrollSlot]> = Arc::from(
            scroll
                .iter()
                .map(|slot| SceneScrollSlot {
                    offset: slot.offset,
                    viewport: slot.viewport,
                    parent: slot.parent,
                })
                .collect::<Vec<_>>(),
        );
        let image_layers_changed =
            previous.is_none_or(|previous| previous.image_layers != image_layers);
        let content_epoch = previous.map_or(1, |previous| {
            if content_changed || image_layers_changed {
                previous.content_epoch.wrapping_add(1).max(1)
            } else {
                previous.content_epoch
            }
        });
        let geometries = Arc::new(GeometryTable::collect(&snapshots, geometry));
        Scene {
            meta,
            chunks: Arc::from(snapshots),
            order: Arc::from(store.order.as_slice()),
            palette,
            scroll,
            layers,
            geometries,
            motion,
            scroll_slides,
            thumbs,
            damage,
            image_layers,
            content_epoch,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ChunkId, ChunkStore, PrimitiveBuffer, RenderSlot};
    use crate::{
        math::{LogicalPoint, LogicalRect, px},
        paint::{
            atlas::{AtlasKind, AtlasTile},
            color::Color,
            primitive::{Image, Primitive, Quad, QuadPaint, Shadow},
        },
    };

    fn quad() -> Primitive {
        Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        })
    }

    fn image() -> Primitive {
        Primitive::Image(Image {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            tile: AtlasTile {
                atlas: AtlasKind::Image,
                page: 0,
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                generation: 0,
                slot: 0,
                slot_epoch: 0,
            },
            modulation: Color::WHITE,
        })
    }

    fn shadow() -> Primitive {
        Primitive::Shadow(Shadow {
            rect: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            offset: LogicalPoint::new(px(0.0), px(1.0)),
            blur: px(2.0),
            color: Color::BLACK,
            corner_radius: [px(0.0); 4],
        })
    }

    #[test]
    fn render_slot_defaults_to_no_chunks() {
        let slot = RenderSlot::default();
        assert!(slot.chunk_head.is_none());
        assert_eq!(slot.own_chunks, 0);
        assert_eq!(slot.subtree_chunks, 0);
        assert_eq!(slot.order_pos, 0);
    }

    #[test]
    fn chunk_and_render_slot_sizes_match_design() {
        assert_eq!(std::mem::size_of::<super::Chunk>(), 120);
        assert_eq!(std::mem::size_of::<RenderSlot>(), 48);
        assert_eq!(std::mem::size_of::<ChunkId>(), 8);
    }

    #[test]
    fn chunk_ids_are_dense_and_generation_bumps_on_reuse() {
        let mut store = ChunkStore::empty();
        let a = store.new_chunk();
        let b = store.new_chunk();
        let c = store.new_chunk();
        assert_eq!((a.slot(), b.slot(), c.slot()), (0, 1, 2));
        assert_eq!((a.generation(), b.generation()), (1, 1));
        store.release_chunk(a);
        assert!(store.chunk_primitives(a).is_none());
        assert!(!store.push(a, quad()));
        for _ in 0..3 {
            store.begin_frame();
        }
        let fresh = store.new_chunk();
        assert_eq!(fresh.slot(), a.slot());
        assert_eq!(fresh.generation(), a.generation() + 1);
        assert!(store.push(fresh, quad()));
    }

    #[test]
    fn freed_chunks_are_not_reused_before_three_frames() {
        let mut store = ChunkStore::empty();
        let first = store.new_chunk();
        store.release_chunk(first);
        for _ in 0..2 {
            store.begin_frame();
        }
        let not_yet = store.new_chunk();
        assert_ne!(not_yet.slot(), first.slot());
        store.release_chunk(not_yet);
        store.begin_frame();
        let reused = store.new_chunk();
        assert_eq!(reused.slot(), first.slot());
    }

    #[test]
    fn push_appends_and_versions_advance() {
        let mut store = ChunkStore::empty();
        let chunk = store.new_chunk();
        let initial = store.chunk_state(chunk).expect("chunk").0;
        assert!(store.push(chunk, quad()));
        assert!(store.push(chunk, image()));
        assert!(store.push(chunk, shadow()));
        assert_eq!(
            store.chunk_primitives(chunk).map(<[Primitive]>::len),
            Some(3)
        );
        assert_ne!(store.chunk_state(chunk).expect("chunk").0, initial);
        assert!(store.set_chunk_scroll(chunk, 7));
        assert_eq!(store.chunk_scroll(chunk), 7);
        assert!(store.clear_chunk(chunk));
        assert_eq!(
            store.chunk_primitives(chunk).map(<[Primitive]>::len),
            Some(0)
        );
    }

    #[test]
    fn a_scroll_slot_beyond_u16_max_is_kept_exactly() {
        let mut store = ChunkStore::empty();
        let beyond_u16 = u32::from(u16::MAX) + 1;
        let far = beyond_u16 + 4_096;
        let first = store.new_chunk();
        let second = store.new_chunk();
        assert!(store.set_chunk_scroll(first, beyond_u16));
        assert!(store.set_chunk_scroll(second, far));
        assert_eq!(store.chunk_scroll(first), beyond_u16);
        assert_eq!(store.chunk_scroll(second), far);
        assert_ne!(
            store.chunk_scroll(first),
            store.chunk_scroll(second),
            "越过 u16 上限后不得饱和到同一槽位"
        );
    }

    #[test]
    fn an_allocated_scroll_slot_beyond_u16_max_is_kept_exactly() {
        let mut store = ChunkStore::empty();
        let slot = u32::from(u16::MAX) + 9;
        let chunk = store.alloc_payload(
            Arc::from([]),
            slot,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        assert_eq!(store.chunk_scroll(chunk), slot);
    }

    #[test]
    fn order_epoch_advances_only_when_the_order_changes() {
        let mut store = ChunkStore::empty();
        assert_eq!(store.order_epoch(), 0);
        let a = store.new_chunk();
        store.set_order(&[a]);
        assert_eq!(store.order_epoch(), 1);
        store.set_order(&[a]);
        assert_eq!(store.order_epoch(), 1);
        store.set_order(&[]);
        assert_eq!(store.order_epoch(), 2);
        store.clear_order();
        assert_eq!(store.order_epoch(), 3);
    }

    #[test]
    fn order_splices_insert_and_remove_in_place() {
        let mut store = ChunkStore::empty();
        let a = store.new_chunk();
        let b = store.new_chunk();
        let c = store.new_chunk();
        let d = store.new_chunk();
        store.set_order(&[a, b, c]);
        let epoch = store.order_epoch();

        store.splice_insert(1, &[d]);
        assert_eq!(store.order(), &[a, d, b, c]);
        assert_ne!(store.order_epoch(), epoch, "splice 必须递增 order_epoch");

        store.splice_insert(0, &[]);
        assert_eq!(store.order(), &[a, d, b, c], "空 splice 必须是 no-op");

        let epoch = store.order_epoch();
        store.splice_remove(2, 1);
        assert_eq!(store.order(), &[a, d, c]);
        assert_ne!(store.order_epoch(), epoch, "移除必须递增 order_epoch");

        store.splice_insert(3, &[b]);
        assert_eq!(store.order(), &[a, d, c, b], "尾部追加是最便宜的 splice");

        store.splice_remove(0, 4);
        assert!(store.order().is_empty());
    }

    #[test]
    fn iter_follows_order_and_skips_stale_ids() {
        let mut store = ChunkStore::empty();
        let a = store.new_chunk();
        let b = store.new_chunk();
        assert!(store.push(a, quad()));
        assert!(store.push(b, shadow()));
        store.set_order(&[b, a]);
        assert_eq!(store.primitive_count(), 2);
        let first = store.iter().next().expect("primitive");
        assert!(matches!(first, Primitive::Shadow(_)));
        store.release_chunk(a);
        store.set_order(&[b, a]);
        assert_eq!(store.primitive_count(), 1);
    }

    #[test]
    fn clear_frame_keeps_slots_and_resets_payloads() {
        let mut store = ChunkStore::empty();
        let a = store.new_chunk();
        assert!(store.push(a, quad()));
        let version = store.chunk_state(a).expect("chunk").0;
        store.clear_frame();
        assert_eq!(store.chunk_primitives(a).map(<[Primitive]>::len), Some(0));
        assert_ne!(store.chunk_state(a).expect("chunk").0, version);
        assert_eq!(store.len(), 1);
        assert!(store.push(a, quad()));
    }

    #[test]
    fn primitive_buffer_keeps_push_order_and_clears() {
        let mut buffer = PrimitiveBuffer::new();
        buffer.push(quad());
        buffer.push(shadow());
        assert_eq!(buffer.primitives().len(), 2);
        buffer.clear();
        assert!(buffer.is_empty());
    }

    #[test]
    fn chunk_payload_is_shared_zero_copy() {
        let mut store = ChunkStore::empty();
        let chunk = store.new_chunk();
        assert!(store.push(chunk, quad()));
        let payload = store.get(chunk).expect("chunk").payload.clone();
        assert_eq!(Arc::strong_count(&payload), 2);
        assert!(Arc::ptr_eq(
            &payload,
            &store.get(chunk).expect("chunk").payload
        ));
        let _ = ChunkId::for_test(0, 1);
    }
}

#[cfg(test)]
mod scene_snapshot_tests {
    use std::sync::Arc;

    use super::{DamagePlan, SceneBuilder, SceneMeta, SceneScrollSlot};
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, Transform, dp, px},
        paint::{
            canvas::Canvas,
            color::Color,
            geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
            geometry_store::GeometryStore,
            instance::GeometryLookup,
            primitive::{CanvasDraw, GeometryDraw, Path, Primitive, Quad, QuadPaint},
            scene::{CHUNK_FLAG_SCREEN_BAKED, ChunkId, ChunkStore},
        },
        render::{
            chain::Palettes,
            delta::{ScrollSlotPaint, ScrollThumbOverlay},
            layer::LayerOp,
            motion::MotionTable,
        },
        window::{FrameIndex, WindowId},
    };

    fn quad() -> Primitive {
        Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        })
    }

    fn geometry_desc() -> GeometryDesc {
        let vertices = [0.0f32, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 10.0, 0.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<u8>>();
        GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertices),
            index_bytes: bytes::Bytes::from(vec![0u8, 0, 1, 0, 2, 0]),
            vertex_stride: 12,
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            pipeline: GeometryPipeline::Ui,
        }
    }

    fn scroll_slot(offset: LogicalPoint, parent: u32) -> ScrollSlotPaint {
        ScrollSlotPaint {
            offset,
            viewport: DeviceRect::new(dp(0), dp(0), dp(100), dp(100)),
            parent,
        }
    }

    fn layer(effect_index: u32) -> LayerOp {
        LayerOp {
            effect: crate::render::chain::EffectId::new(effect_index, 1),
            base: crate::paint::scene::ChainId::NONE,
            transform: crate::render::chain::TransformId::NONE,
            pivot: [0.0; 2],
            clip: crate::render::chain::ClipId::NONE,
            target: crate::render::layer::LayerTarget::NONE,
            scroll: 0,
            composite: 1.0,
            alpha_animated: false,
            transform_animated: false,
            depth: 1,
            nested: 0,
            parent: 0,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0)),
            content_epoch: 1,
            structure_epoch: 1,
            cache: false,
            content: smallvec::SmallVec::new(),
        }
    }

    fn meta() -> SceneMeta {
        SceneMeta {
            window: WindowId::from_raw(1),
            index: FrameIndex::from_raw(1),
            surface: (320, 240),
            scale: DevicePixelRatio::ONE,
            published_at: std::time::Instant::now(),
        }
    }

    fn palette() -> Arc<Palettes> {
        Arc::new(Palettes::default())
    }

    fn build<'a>(
        store: &'a ChunkStore,
        geometry: &'a GeometryStore,
        scroll: &'a [ScrollSlotPaint],
        previous: Option<&'a super::Scene>,
        palette: Option<Arc<Palettes>>,
        layers: Option<Arc<[LayerOp]>>,
        content_changed: bool,
    ) -> super::Scene {
        SceneBuilder {
            chunks: store,
            geometry,
            scroll,
            previous,
            palette,
            layers,
            motion: None,
            scroll_slides: None,
            thumbs: None,
            damage: DamagePlan::from_summary(false, &[DeviceRect::new(dp(1), dp(2), dp(3), dp(4))]),
            image_layers: 2,
            content_changed,
            meta: meta(),
        }
        .build()
    }

    #[test]
    fn scene_chunks_mirror_every_store_slot() {
        let mut store = ChunkStore::empty();
        let payload: Arc<[Primitive]> = Arc::from([quad()]);
        let first = store.alloc_payload(
            Arc::clone(&payload),
            3,
            LogicalRect::new(px(1.0), px(2.0), px(3.0), px(4.0)),
            LogicalRect::new(px(5.0), px(6.0), px(7.0), px(8.0)),
        );
        let second = store.alloc_payload(
            Arc::from([quad()]),
            0,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        let third = store.alloc_payload(
            Arc::from([]),
            9,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        store.release_chunk(second);
        store.set_chain(first, crate::paint::scene::ChainId::new(2, 3));
        store.set_bake(first, LogicalPoint::new(px(4.0), px(5.0)));
        store.set_baked_alpha(first, 0.5);
        store.set_canvas_generation(third, 7);
        store.set_next(first, third);
        store.set_flags(first, CHUNK_FLAG_SCREEN_BAKED);
        store.set_chunk_translate(first, 5);
        store.set_chunk_effect(first, 9);
        let mut geometry = GeometryStore::new();
        let geometry_id = geometry.insert(geometry_desc()).expect("geometry");
        store.set_chunk_geometry(first, Some((geometry_id, 2)));
        store.set_order(&[first, third]);

        let scroll = [scroll_slot(LogicalPoint::new(px(0.0), px(12.0)), 0)];
        let scene = build(
            &store,
            &geometry,
            &scroll,
            None,
            Some(palette()),
            None,
            true,
        );

        assert_eq!(scene.chunks().len(), store.slot_count());
        assert_eq!(scene.order(), store.order());
        for slot in 0..store.slot_count() {
            let id = ChunkId::new(slot as u32, store.generations[slot]);
            let snapshot = &scene.chunks()[slot];
            match store.get(id) {
                Some(chunk) => {
                    assert!(Arc::ptr_eq(&snapshot.payload, &chunk.payload));
                    assert_eq!(snapshot.batch, chunk.batch);
                    assert_eq!(snapshot.chain, chunk.chain);
                    assert_eq!(snapshot.effect, store.chunk_effect(id));
                    assert_eq!(snapshot.scroll, chunk.scroll);
                    assert_eq!(snapshot.translate, chunk.translate);
                    assert_eq!(snapshot.canvas_generation, chunk.canvas_generation);
                    assert_eq!(snapshot.bake, chunk.bake);
                    assert_eq!(snapshot.bounds_local, chunk.bounds_local);
                    assert_eq!(snapshot.painted_bounds_local, chunk.painted_bounds_local);
                    assert_eq!(snapshot.baked_alpha, chunk.baked_alpha);
                    assert_eq!(snapshot.flags, chunk.flags);
                    assert_eq!(snapshot.next, chunk.next);
                    assert_eq!(snapshot.geometry_chunk, store.chunk_geometry(id));
                }
                None => {
                    assert_eq!(snapshot.payload.len(), 0);
                    assert_eq!(snapshot.effect, crate::paint::scene::CHUNK_EFFECT_NONE);
                    assert_eq!(
                        snapshot.translate,
                        crate::paint::scene::CHUNK_TRANSLATE_NONE
                    );
                    assert_eq!(snapshot.baked_alpha, 1.0);
                }
            }
        }
        let first_snapshot = scene.chunk(first).expect("live chunk snapshot");
        assert_eq!(first_snapshot.bake, LogicalPoint::new(px(4.0), px(5.0)));
        let released = scene
            .chunk(second)
            .expect("released slot stays addressable");
        assert_eq!(released, &super::ChunkSnapshot::default());
        assert!(Arc::ptr_eq(&payload, &first_snapshot.payload));
    }

    #[test]
    fn scene_keeps_palette_scroll_layers_and_geometries() {
        let mut store = ChunkStore::empty();
        let mut geometry = GeometryStore::new();
        let geometry_id = geometry.insert(geometry_desc()).expect("geometry");
        let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)));
        canvas.push_geometry(GeometryDraw::full(
            geometry_id,
            Transform::IDENTITY,
            Color::WHITE,
        ));
        let payload: Arc<[Primitive]> = Arc::from([
            Primitive::Geometry(GeometryDraw::full(
                geometry_id,
                Transform::IDENTITY,
                Color::WHITE,
            )),
            Primitive::Canvas(CanvasDraw::new(Arc::new(canvas))),
        ]);
        let chunk = store.alloc_payload(
            Arc::clone(&payload),
            2,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        store.set_order(&[chunk]);

        let palette = palette();
        let layers: Arc<[LayerOp]> = Arc::from([layer(3)]);
        let scroll = [
            scroll_slot(LogicalPoint::ZERO, 0),
            scroll_slot(LogicalPoint::new(px(0.0), px(9.0)), 1),
        ];
        let meta = meta();
        let motion = Arc::new(MotionTable::default());
        let scene = SceneBuilder {
            chunks: &store,
            geometry: &geometry,
            scroll: &scroll,
            previous: None,
            palette: Some(Arc::clone(&palette)),
            layers: Some(Arc::clone(&layers)),
            motion: Some(Arc::clone(&motion)),
            scroll_slides: None,
            thumbs: None,
            damage: DamagePlan::from_summary(false, &[]),
            image_layers: 3,
            content_changed: true,
            meta,
        }
        .build();

        assert!(Arc::ptr_eq(scene.palette(), &palette));
        assert_eq!(
            scene.scroll(),
            &[
                SceneScrollSlot {
                    offset: LogicalPoint::ZERO,
                    viewport: DeviceRect::new(dp(0), dp(0), dp(100), dp(100)),
                    parent: 0,
                },
                SceneScrollSlot {
                    offset: LogicalPoint::new(px(0.0), px(9.0)),
                    viewport: DeviceRect::new(dp(0), dp(0), dp(100), dp(100)),
                    parent: 1,
                },
            ]
        );
        assert_eq!(scene.layers().as_ptr(), layers.as_ptr());
        assert!(
            scene
                .motion()
                .is_some_and(|scene_motion| Arc::ptr_eq(scene_motion, &motion))
        );
        assert_eq!(scene.image_layers(), 3);
        assert_eq!(scene.meta().window, meta.window);
        assert_eq!(scene.meta().index, meta.index);
        assert_eq!(scene.meta().surface, meta.surface);
        assert_eq!(scene.meta().scale, meta.scale);
        assert!(scene.meta().published_at <= std::time::Instant::now());
        assert_eq!(scene.content_epoch(), 1);

        let expected = geometry.snapshot_arc(geometry_id).expect("snapshot");
        let actual = scene
            .geometries()
            .snapshot_arc(geometry_id)
            .expect("scene geometry snapshot");
        assert!(Arc::ptr_eq(&actual, &expected));

        let stored = store.get(chunk).expect("chunk");
        assert!(Arc::ptr_eq(
            &scene.chunk(chunk).expect("snapshot").payload,
            &stored.payload
        ));
    }

    #[test]
    fn path_primitives_contribute_geometry_snapshots() {
        let mut store = ChunkStore::empty();
        let mut geometry = GeometryStore::new();
        let geometry_id = geometry.insert(geometry_desc()).expect("geometry");
        let chunk = store.alloc_payload(
            Arc::from([Primitive::Path(Path {
                bounds: LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
                geometry: geometry_id,
                fill: Color::WHITE,
            })]),
            0,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        store.set_order(&[chunk]);
        let scene = build(&store, &geometry, &[], None, None, None, true);
        let expected = geometry.snapshot_arc(geometry_id).expect("snapshot");
        let actual = scene
            .geometries()
            .snapshot_arc(geometry_id)
            .expect("path 图元必须把 geometry snapshot 收入 Scene");
        assert!(Arc::ptr_eq(&actual, &expected));
    }

    #[test]
    fn content_epoch_changes_only_when_declared_content_changes() {
        let mut store = ChunkStore::empty();
        let chunk = store.alloc_payload(
            Arc::from([quad()]),
            0,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        store.set_order(&[chunk]);
        let geometry = GeometryStore::new();
        let scroll = [scroll_slot(LogicalPoint::ZERO, 0)];
        let first = build(
            &store,
            &geometry,
            &scroll,
            None,
            Some(palette()),
            None,
            true,
        );
        assert_eq!(first.content_epoch(), 1);

        let scroll_only = build(&store, &geometry, &scroll, Some(&first), None, None, false);
        assert_eq!(scroll_only.content_epoch(), 1);
        let layer_only = build(
            &store,
            &geometry,
            &scroll,
            Some(&scroll_only),
            None,
            Some(Arc::from([layer(4)])),
            false,
        );
        assert_eq!(layer_only.content_epoch(), 1);

        let content = build(
            &store,
            &geometry,
            &scroll,
            Some(&layer_only),
            None,
            None,
            true,
        );
        assert_eq!(content.content_epoch(), 2);
    }

    #[test]
    fn a_scene_snapshot_is_not_invalidated_by_later_store_mutation() {
        let mut store = ChunkStore::empty();
        let chunk = store.alloc_payload(
            Arc::from([quad()]),
            1,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        store.set_bake(chunk, LogicalPoint::new(px(3.0), px(4.0)));
        store.set_order(&[chunk]);
        let geometry = GeometryStore::new();
        let scroll = [scroll_slot(LogicalPoint::ZERO, 0)];
        let scene = build(
            &store,
            &geometry,
            &scroll,
            None,
            Some(palette()),
            None,
            true,
        );
        let payload = Arc::clone(&scene.chunk(chunk).expect("chunk").payload);

        store.update_payload(
            chunk,
            Arc::from([quad(), quad()]),
            0,
            LogicalRect::default(),
            LogicalRect::default(),
        );
        store.set_bake(chunk, LogicalPoint::ZERO);
        assert_eq!(scene.chunk(chunk).expect("snapshot").payload.len(), 1);
        assert_eq!(
            scene.chunk(chunk).expect("snapshot").bake,
            LogicalPoint::new(px(3.0), px(4.0))
        );
        assert_eq!(Arc::strong_count(&payload), 2);
    }

    #[test]
    fn scene_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<super::Scene>();
        assert_send_sync::<Arc<super::Scene>>();
        assert_send_sync::<super::ChunkSnapshot>();
        assert_send_sync::<super::GeometryTable>();
    }

    #[test]
    fn scroll_thumb_overlays_are_snapshotted() {
        let store = ChunkStore::empty();
        let geometry = GeometryStore::new();
        let thumbs: Arc<[ScrollThumbOverlay]> = Arc::from([ScrollThumbOverlay {
            scroll_slot: 1,
            translate_slot: 2,
            base: [1.0, 2.0],
            position: [3.0, 4.0],
            travel: [5.0, 6.0],
            limit: [7.0, 8.0],
            damage: DeviceRect::new(dp(0), dp(0), dp(10), dp(10)),
            thumb_scroll: 3,
        }]);
        let scene = SceneBuilder {
            chunks: &store,
            geometry: &geometry,
            scroll: &[],
            previous: None,
            palette: None,
            layers: None,
            motion: None,
            scroll_slides: None,
            thumbs: Some(Arc::clone(&thumbs)),
            damage: DamagePlan::from_summary(true, &[DeviceRect::new(dp(1), dp(1), dp(2), dp(2))]),
            image_layers: u32::MAX,
            content_changed: true,
            meta: meta(),
        }
        .build();
        assert_eq!(scene.thumbs(), &*thumbs);
        assert!(scene.damage().is_full());
        assert!(scene.damage().rects().is_empty());
        assert!(scene.scroll().is_empty());
        assert!(scene.layers().is_empty());
        assert_eq!(Arc::strong_count(scene.palette()), 1);
        assert!(scene.motion().is_none());
        assert!(scene.scroll_slides().is_empty());
        assert_eq!(scene.content_epoch(), 1);
    }
}
