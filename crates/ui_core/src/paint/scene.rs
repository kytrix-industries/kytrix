use std::sync::Arc;

use crate::{
    math::{LogicalPx, LogicalRect},
    paint::{
        geometry::GeometryId,
        primitive::{ClipOp, Primitive},
    },
};

pub(crate) const MAX_CLIP_DEPTH: u8 = 8;

pub(crate) const CHUNK_RETIRE_FRAMES: u32 = 3;

pub(crate) const CHUNK_EFFECT_NONE: u32 = u32::MAX;

pub(crate) const CHUNK_TRANSLATE_NONE: u32 = u32::MAX;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PrimitiveBuffer {
    primitives: Vec<Primitive>,
    clip_depth: u8,
}

impl PrimitiveBuffer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push(&mut self, primitive: Primitive) {
        match &primitive {
            Primitive::Clip(ClipOp::Push(_)) => {
                self.clip_depth = self.clip_depth.saturating_add(1);
            }
            Primitive::Clip(ClipOp::Pop) => {
                debug_assert!(usize::from(self.clip_depth()) > 0);
                self.clip_depth = self.clip_depth.saturating_sub(1);
            }
            _ => {}
        }
        self.primitives.push(primitive);
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.primitives.clear();
        self.clip_depth = 0;
    }

    pub(crate) fn clip_depth(&self) -> u8 {
        self.clip_depth
    }

    pub(crate) fn rounded_clip_depth(&self) -> usize {
        let mut open = 0usize;
        let mut rounded = 0usize;
        for primitive in self.primitives.iter().rev() {
            match primitive {
                Primitive::Clip(ClipOp::Pop) => open += 1,
                Primitive::Clip(ClipOp::Push(clip)) => {
                    if open > 0 {
                        open -= 1;
                    } else if clip
                        .corner_radius
                        .iter()
                        .any(|radius| *radius > LogicalPx::ZERO)
                    {
                        rounded += 1;
                    }
                }
                _ => {}
            }
        }
        rounded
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
        }
    }
}

const _: () = {
    use core::mem::size_of;
    assert!(size_of::<ChunkId>() == 8);
    assert!(size_of::<RenderSlot>() == 48);
    assert!(size_of::<Chunk>() == 112);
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
    dirty_complete: bool,
    changed: Vec<ChunkId>,
    changed_marks: Vec<u32>,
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
            dirty_complete: true,
            changed: Vec::new(),
            changed_marks: Vec::new(),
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

    pub(crate) fn clear_order(&mut self) {
        self.order.clear();
        self.order_epoch = self.order_epoch.wrapping_add(1);
    }

    pub(crate) fn order(&self) -> &[ChunkId] {
        &self.order
    }

    pub(crate) fn order_epoch(&self) -> u32 {
        self.order_epoch
    }

    pub(crate) fn len(&self) -> usize {
        self.live_count
    }

    pub(crate) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn changed_chunks(&self) -> Option<&[ChunkId]> {
        self.fast.then_some(self.changed.as_slice())
    }

    pub(crate) fn apply(&mut self, delta: &crate::render::delta::SceneDelta) -> bool {
        crate::render::delta::apply_delta(self, delta)
    }

    pub(crate) fn begin_apply(&mut self, full: bool) {
        self.changed.clear();
        self.changed_epoch = self.changed_epoch.wrapping_add(1);
        if self.changed_epoch == 0 {
            self.changed_marks.fill(0);
            self.changed_epoch = 1;
        }
        self.fast = !full;
    }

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
mod tests {
    use std::sync::Arc;

    use super::{ChunkId, ChunkStore, MAX_CLIP_DEPTH, PrimitiveBuffer, RenderSlot};
    use crate::{
        math::{LogicalPoint, LogicalRect, px},
        paint::{
            atlas::{AtlasKind, AtlasTile},
            color::Color,
            primitive::{ClipOp, ClipRect, Image, Primitive, Quad, QuadPaint, Shadow},
        },
    };

    fn clip() -> ClipRect {
        ClipRect {
            rect: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            corner_radius: [px(0.0); 4],
        }
    }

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
        assert_eq!(std::mem::size_of::<super::Chunk>(), 112);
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
    fn primitive_buffer_tracks_clip_depth() {
        let mut buffer = PrimitiveBuffer::new();
        buffer.push(quad());
        buffer.push(Primitive::Clip(ClipOp::Push(clip())));
        assert_eq!(buffer.clip_depth(), 1);
        buffer.push(Primitive::Clip(ClipOp::Pop));
        assert_eq!(buffer.clip_depth(), 0);
        assert_eq!(buffer.primitives().len(), 3);
        buffer.clear();
        assert!(buffer.is_empty());
        assert_eq!(buffer.clip_depth(), 0);
    }

    #[test]
    fn max_clip_depth_is_u8_8() {
        let depth: u8 = MAX_CLIP_DEPTH;
        assert_eq!(depth, 8);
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
