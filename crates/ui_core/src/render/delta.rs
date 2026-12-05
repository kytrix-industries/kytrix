#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use std::sync::Arc;
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use std::time::Instant;

#[cfg(all(
    any(test, feature = "test-support", feature = "perf-probe"),
    target_os = "linux"
))]
use crate::math::LogicalSize;
use crate::{
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, dp},
    render::compositor::{DamageRects, Plan},
};
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use crate::{
    paint::{
        geometry::GeometryId,
        geometry_store::GeometryStore,
        primitive::Primitive,
        scene::{Chunk, ChunkId, ChunkStore},
    },
    render::chain::PaletteUpdate,
    window::FrameIndex,
};

#[derive(Clone)]
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct ChunkDelta {
    pub chunk: ChunkId,
    pub version: u32,
    pub scroll: u32,
    pub translate: u32,
    pub chain: crate::paint::scene::ChainId,
    pub effect: u32,
    pub geometry_chunk: Option<(GeometryId, u32)>,
    pub primitives: Arc<[Primitive]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollDelta {
    pub slot: u32,
    pub parent: u32,
    pub offset: LogicalPoint,
    pub own_viewport: DeviceRect,
    pub clean: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollThumbOverlay {
    pub scroll_slot: u32,
    pub translate_slot: u32,
    pub base: [f32; 2],
    pub position: [f32; 2],
    pub travel: [f32; 2],
    pub limit: [f32; 2],
    pub damage: crate::math::DeviceRect,
    pub thumb_scroll: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollSlotPaint {
    pub offset: LogicalPoint,
    pub viewport: DeviceRect,
    pub parent: u32,
}

impl ScrollSlotPaint {
    pub(crate) fn sentinel() -> Self {
        Self {
            offset: LogicalPoint::ZERO,
            viewport: DeviceRect::default(),
            parent: 0,
        }
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
#[derive(Clone, Copy, Debug)]
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct FrameHeader {
    pub index: FrameIndex,
    pub plan: Plan,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub surface: (u32, u32),
    pub scale: DevicePixelRatio,
    #[cfg(target_os = "linux")]
    pub surface_local: LogicalSize,
    #[cfg(target_os = "linux")]
    pub buffer_scale: i32,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub published_at: Instant,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct SceneDelta {
    pub header: FrameHeader,
    pub chunks: Vec<ChunkDelta>,
    pub removed: Vec<ChunkId>,
    pub order: Option<Arc<[ChunkId]>>,
    pub scroll: Vec<ScrollDelta>,
    pub palette: Option<PaletteUpdate>,
    pub motion: Option<Arc<crate::render::motion::MotionTable>>,
    pub scroll_slides: Option<Arc<[crate::render::motion::ScrollSlide]>>,
    pub scroll_thumbs: Option<Arc<[ScrollThumbOverlay]>>,
    pub geometries: Vec<(GeometryId, Arc<crate::paint::geometry::GeometrySnapshot>)>,
    pub layers: Option<Arc<[crate::render::layer::LayerOp]>>,
    pub full: bool,
    pub image_layers: u32,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
impl SceneDelta {
    pub(crate) fn empty(header: FrameHeader) -> Self {
        Self {
            header,
            chunks: Vec::with_capacity(0),
            removed: Vec::with_capacity(0),
            order: None,
            scroll: Vec::with_capacity(0),
            palette: None,
            motion: None,
            scroll_slides: None,
            scroll_thumbs: None,
            geometries: Vec::with_capacity(0),
            layers: None,
            full: false,
            image_layers: u32::MAX,
        }
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn absorb(old: SceneDelta, new: &mut SceneDelta) {
    let SceneDelta {
        header,
        chunks,
        removed,
        order,
        scroll,
        palette,
        motion,
        scroll_slides,
        scroll_thumbs,
        geometries,
        layers,
        full,
        ..
    } = old;
    new.header.plan = header.plan.merge(new.header.plan);
    if new.scroll_thumbs.is_none() {
        new.scroll_thumbs = scroll_thumbs;
    }
    let new_was_full = new.full;
    new.full |= full;
    if new.order.is_none() {
        new.order = order;
    }
    if new.layers.is_none() {
        new.layers = layers;
    }
    new.palette = match (new.palette.take(), palette) {
        (Some(mut fresh), Some(older)) => {
            if older.delta.base_epoch > fresh.delta.base_epoch {
                fresh.values = older.values;
            }
            fresh.delta.full |= older.delta.full
                || fresh.delta.base_epoch != older.delta.base_epoch.wrapping_add(1);
            Some(fresh)
        }
        (Some(fresh), None) => Some(fresh),
        (None, older) => older,
    };
    if new.motion.is_none() {
        new.motion = motion;
    }
    if new.scroll_slides.is_none() {
        new.scroll_slides = scroll_slides;
    }
    if !new_was_full && !chunks.is_empty() {
        let mut covered: ahash::HashSet<u32> = {
            let mut set = ahash::HashSet::default();
            set.reserve(new.chunks.len() + new.removed.len());
            set
        };
        for chunk in &new.chunks {
            covered.insert(chunk.chunk.slot());
        }
        for removed in &new.removed {
            covered.insert(removed.slot());
        }
        let mut kept: Vec<ChunkDelta> = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            if !covered.contains(&chunk.chunk.slot()) {
                kept.push(chunk);
            }
        }
        new.chunks.extend(kept);
    }
    if !new_was_full && !removed.is_empty() {
        let mut covered: ahash::HashSet<u32> = {
            let mut set = ahash::HashSet::default();
            set.reserve(new.chunks.len() + new.removed.len());
            set
        };
        for chunk in &new.chunks {
            covered.insert(chunk.chunk.slot());
        }
        for removed in &new.removed {
            covered.insert(removed.slot());
        }
        let mut kept: Vec<ChunkId> = Vec::with_capacity(removed.len());
        for chunk in removed {
            if !covered.contains(&chunk.slot()) {
                kept.push(chunk);
            }
        }
        new.removed.extend(kept);
    }
    if !scroll.is_empty() {
        let mut kept: Vec<ScrollDelta> = Vec::with_capacity(scroll.len());
        for old in scroll {
            if !new.scroll.iter().any(|fresh| fresh.slot == old.slot) {
                kept.push(old);
            }
        }
        new.scroll.reserve(kept.len());
        new.scroll.extend(kept);
    }
    if !geometries.is_empty() {
        let mut kept: Vec<(GeometryId, Arc<crate::paint::geometry::GeometrySnapshot>)> =
            Vec::with_capacity(geometries.len());
        for entry in geometries {
            if !new.geometries.iter().any(|(fresh, _)| *fresh == entry.0) {
                kept.push(entry);
            }
        }
        new.geometries.reserve(kept.len());
        new.geometries.extend(kept);
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
fn chain_contains(scroll: &[ScrollSlotPaint], mut parent: u32, slot: u32) -> bool {
    let mut hops = 0;
    while parent != 0 && hops < crate::interaction::scroll::MAX_CHAIN_HOPS {
        if parent == slot {
            return true;
        }
        parent = scroll.get(parent as usize).map_or(0, |state| state.parent);
        hops += 1;
    }
    false
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
fn has_nested_slots(scroll: &[ScrollSlotPaint], slot: u32) -> bool {
    scroll
        .iter()
        .enumerate()
        .any(|(index, state)| index as u32 != slot && chain_contains(scroll, state.parent, slot))
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct DeltaBuilder {
    versions: Vec<(u32, u32)>,
    order_epoch: Option<u32>,
    scroll: Vec<ScrollSlotPaint>,
    geometries: ahash::HashMap<GeometryId, Arc<crate::paint::geometry::GeometrySnapshot>>,
    scale: Option<DevicePixelRatio>,
    force_full: bool,
    dirty: Vec<ChunkId>,
    #[cfg(test)]
    full_scans: u32,
    #[cfg(test)]
    visited_chunks: usize,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
impl DeltaBuilder {
    pub(crate) fn new() -> Self {
        Self {
            versions: Vec::new(),
            order_epoch: None,
            scroll: Vec::new(),
            geometries: ahash::HashMap::default(),
            scale: None,
            force_full: false,
            dirty: Vec::new(),
            #[cfg(test)]
            full_scans: 0,
            #[cfg(test)]
            visited_chunks: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn full_scans(&self) -> u32 {
        self.full_scans
    }

    #[cfg(test)]
    pub(crate) fn visited_chunks(&self) -> usize {
        self.visited_chunks
    }

    pub(crate) fn full_for(&mut self, scale: DevicePixelRatio) -> bool {
        let forced = std::mem::take(&mut self.force_full);
        let full = forced || self.scale != Some(scale);
        self.scale = Some(scale);
        full
    }

    pub(crate) fn force_full(&mut self) {
        self.force_full = true;
    }

    #[cfg(test)]
    pub(crate) fn forced_full(&self) -> bool {
        self.force_full
    }

    pub(crate) fn collect(
        &mut self,
        store: &mut ChunkStore,
        geometry: &GeometryStore,
        scroll: &[ScrollSlotPaint],
        full: bool,
        delta: &mut SceneDelta,
    ) {
        delta.full = full;
        if full {
            self.versions.clear();
            self.order_epoch = None;
            self.scroll.clear();
            self.geometries.clear();
        }
        let mut dirty = std::mem::take(&mut self.dirty);
        let complete = store.take_dirty_chunks(&mut dirty);
        let order = store.order();
        let order_epoch = store.order_epoch();
        if full || self.order_epoch != Some(order_epoch) {
            delta.order = Some(Arc::from(order));
            self.order_epoch = Some(order_epoch);
        }
        if self.versions.len() < store.slot_count() {
            self.versions.resize(store.slot_count(), (0, 0));
        }
        #[cfg(test)]
        {
            self.visited_chunks = 0;
        }
        if full || !complete {
            #[cfg(test)]
            {
                self.full_scans += 1;
            }
            for chunk in order.iter().copied() {
                self.collect_chunk(store, geometry, delta, chunk, full);
            }
        } else if !dirty.is_empty() {
            for chunk in dirty.iter().copied() {
                self.collect_chunk(store, geometry, delta, chunk, false);
            }
        }
        self.dirty = dirty;
        if self.scroll.len() < scroll.len() {
            self.scroll
                .resize(scroll.len(), ScrollSlotPaint::sentinel());
        }
        for (slot, state) in scroll.iter().enumerate() {
            if !full && self.scroll[slot] == *state {
                continue;
            }
            let clean = full || !has_nested_slots(scroll, slot as u32);
            delta.scroll.push(ScrollDelta {
                slot: slot as u32,
                parent: state.parent,
                offset: state.offset,
                own_viewport: state.viewport,
                clean,
            });
            self.scroll[slot] = *state;
        }
    }

    fn collect_chunk(
        &mut self,
        store: &ChunkStore,
        geometry: &GeometryStore,
        delta: &mut SceneDelta,
        chunk: ChunkId,
        full: bool,
    ) {
        let slot = chunk.slot() as usize;
        #[cfg(test)]
        {
            self.visited_chunks += 1;
        }
        let Some(chunk_state) = store.get(chunk) else {
            return;
        };
        if !full
            && slot < self.versions.len()
            && self.versions[slot] == (chunk.generation(), chunk_state.version)
        {
            return;
        }
        self.collect_geometries(&chunk_state.payload, geometry, delta);
        delta.chunks.push(ChunkDelta {
            chunk,
            version: chunk_state.version,
            scroll: chunk_state.scroll,
            translate: chunk_state.translate,
            chain: chunk_state.chain,
            effect: store.chunk_effect(chunk),
            geometry_chunk: store.chunk_geometry(chunk),
            primitives: Arc::clone(&chunk_state.payload),
        });
        if slot >= self.versions.len() {
            self.versions.resize(slot + 1, (0, 0));
        }
        self.versions[slot] = (chunk.generation(), chunk_state.version);
    }

    fn collect_geometries(
        &mut self,
        primitives: &[Primitive],
        store: &GeometryStore,
        delta: &mut SceneDelta,
    ) {
        for primitive in primitives {
            match primitive {
                Primitive::Geometry(draw) => self.note_geometry(draw.id, store, delta),
                Primitive::Path(path) => self.note_geometry(path.geometry, store, delta),
                Primitive::Canvas(canvas) => {
                    for inner in canvas.primitives() {
                        match inner {
                            Primitive::Geometry(draw) => {
                                self.note_geometry(draw.id, store, delta);
                            }
                            Primitive::Path(path) => {
                                self.note_geometry(path.geometry, store, delta);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn note_geometry(&mut self, id: GeometryId, store: &GeometryStore, delta: &mut SceneDelta) {
        let Some(snapshot) = store.snapshot_arc(id) else {
            return;
        };
        let known = self
            .geometries
            .get(&id)
            .is_some_and(|cached| Arc::ptr_eq(cached, &snapshot));
        if known {
            return;
        }
        self.geometries.insert(id, Arc::clone(&snapshot));
        delta.geometries.push((id, snapshot));
    }

    pub(crate) fn note_removed(&mut self, chunk: ChunkId, delta: &mut SceneDelta) {
        let slot = chunk.slot() as usize;
        if slot < self.versions.len() && self.versions[slot].0 == chunk.generation() {
            self.versions[slot] = (0, 0);
        }
        delta.removed.push(chunk);
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn apply_delta(store: &mut ChunkStore, delta: &SceneDelta) -> bool {
    store.begin_apply(delta.full);
    let mut changed = delta.full;
    if delta.full {
        store.clear_live();
        store.clear_order();
    }
    if let Some(order) = &delta.order
        && store.order() != order.as_ref()
    {
        store.set_order(order);
        changed = true;
        store.note_structural_change();
    }
    for removed in &delta.removed {
        if store.get(*removed).is_none() {
            continue;
        }
        store.remove_now(*removed);
        store.mark_changed(*removed);
        store.note_structural_change();
        changed = true;
    }
    for chunk in &delta.chunks {
        let existing = store.get(chunk.chunk).map(|stored| stored.version);
        if existing == Some(chunk.version) {
            continue;
        }
        if existing.is_some() {
            if let Some(stored) = store.get_mut(chunk.chunk) {
                stored.payload = Arc::clone(&chunk.primitives);
                stored.version = chunk.version;
                stored.scroll = chunk.scroll;
                stored.translate = chunk.translate;
                stored.chain = chunk.chain;
            }
        } else {
            store.install(
                chunk.chunk,
                Chunk {
                    payload: Arc::clone(&chunk.primitives),
                    version: chunk.version,
                    scroll: chunk.scroll,
                    translate: chunk.translate,
                    chain: chunk.chain,
                    ..Chunk::default()
                },
            );
            store.note_structural_change();
        }
        store.set_chunk_effect(chunk.chunk, chunk.effect);
        store.set_chunk_geometry(chunk.chunk, chunk.geometry_chunk);
        store.mark_changed(chunk.chunk);
        changed = true;
    }
    changed
}

#[derive(Default)]
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct GeometryCatalog {
    entries: ahash::HashMap<GeometryId, Arc<crate::paint::geometry::GeometrySnapshot>>,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
impl GeometryCatalog {
    pub(crate) fn new() -> Self {
        Self {
            entries: ahash::HashMap::default(),
        }
    }

    pub(crate) fn apply(&mut self, delta: &SceneDelta) {
        if delta.full {
            self.entries.clear();
        }
        for (id, desc) in &delta.geometries {
            self.entries.insert(*id, Arc::clone(desc));
        }
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
impl crate::paint::instance::GeometryLookup for GeometryCatalog {
    fn snapshot_arc(
        &self,
        id: GeometryId,
    ) -> Option<Arc<crate::paint::geometry::GeometrySnapshot>> {
        self.entries.get(&id).map(Arc::clone)
    }
}

#[derive(Default)]
pub(crate) struct ScrollTable {
    paint: Vec<LogicalPoint>,
    current: Vec<LogicalPoint>,
    viewports: Vec<DeviceRect>,
    parents: Vec<u32>,
    changed: Vec<u32>,
}

impl ScrollTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn apply(&mut self, deltas: &[ScrollDelta], scale: DevicePixelRatio) -> &[u32] {
        self.changed.clear();
        for delta in deltas {
            let index = delta.slot as usize;
            let fresh = index >= self.paint.len();
            if fresh {
                self.paint.resize(index + 1, LogicalPoint::ZERO);
                self.current.resize(index + 1, LogicalPoint::ZERO);
                self.viewports.resize(index + 1, DeviceRect::default());
                self.parents.resize(index + 1, 0);
            }
            self.viewports[index] = delta.own_viewport;
            self.parents[index] = delta.parent;
            if delta.clean || fresh {
                self.paint[index] = delta.offset;
                if self.current[index] != delta.offset {
                    self.current[index] = delta.offset;
                    self.changed.push(delta.slot);
                }
            }
            let _ = scale;
        }
        &self.changed
    }

    pub(crate) fn physical_offset(&self, slot: u32, scale: DevicePixelRatio) -> [f32; 2] {
        let offset = self.accumulated(slot);
        let factor = scale.factor();
        [(-offset.x * factor).value(), (-offset.y * factor).value()]
    }

    fn accumulated(&self, slot: u32) -> LogicalPoint {
        let index = slot as usize;
        let mut total = self
            .current
            .get(index)
            .copied()
            .unwrap_or(LogicalPoint::ZERO);
        let mut parent = self.parents.get(index).copied().unwrap_or(0);
        let mut hops = 0;
        while parent != 0 && hops < crate::interaction::scroll::MAX_CHAIN_HOPS {
            let node = parent as usize;
            total += self
                .current
                .get(node)
                .copied()
                .unwrap_or(LogicalPoint::ZERO)
                - self.paint.get(node).copied().unwrap_or(LogicalPoint::ZERO);
            parent = self.parents.get(node).copied().unwrap_or(0);
            hops += 1;
        }
        total
    }

    pub(crate) fn set_offset(&mut self, slot: u32, offset: LogicalPoint) -> bool {
        let index = slot as usize;
        if self.paint.len() <= index {
            self.paint.resize(index + 1, LogicalPoint::ZERO);
            self.current.resize(index + 1, LogicalPoint::ZERO);
            self.viewports.resize(index + 1, DeviceRect::default());
            self.parents.resize(index + 1, 0);
        }
        if self.current[index] == offset {
            return false;
        }
        self.current[index] = offset;
        true
    }

    pub(crate) fn offset(&self, slot: u32) -> LogicalPoint {
        self.current
            .get(slot as usize)
            .copied()
            .unwrap_or(LogicalPoint::ZERO)
    }

    pub(crate) fn viewport(&self, slot: u32) -> Option<DeviceRect> {
        self.viewports.get(slot as usize).copied()
    }

    pub(crate) fn to_payload(&self, scale: DevicePixelRatio, out: &mut Vec<[f32; 2]>) {
        out.clear();
        out.extend((0..self.paint.len() as u32).map(|slot| self.physical_offset(slot, scale)));
    }

    pub(crate) fn viewports_to_payload(&self, scale: DevicePixelRatio, out: &mut Vec<[i32; 4]>) {
        out.clear();
        out.extend((0..self.paint.len() as u32).map(|slot| {
            let rect = self.chained_viewport(slot, scale);
            [
                rect.x0.value(),
                rect.y0.value(),
                rect.x1.value(),
                rect.y1.value(),
            ]
        }));
    }

    fn chained_viewport(&self, slot: u32, scale: DevicePixelRatio) -> DeviceRect {
        if slot == 0 {
            return self.viewports.first().copied().unwrap_or_default();
        }
        let mut chain = smallvec::SmallVec::<[u32; 8]>::new();
        let mut cursor = slot;
        let mut hops = 0;
        while cursor != 0 && hops <= crate::interaction::scroll::MAX_CHAIN_HOPS {
            chain.push(cursor);
            cursor = self.parents.get(cursor as usize).copied().unwrap_or(0);
            hops += 1;
        }
        let mut rect = DeviceRect::default();
        let mut first = true;
        let mut above = LogicalPoint::ZERO;
        for node in chain.iter().rev().copied() {
            let shifted = self.shift_viewport(node, above, scale);
            rect = if first {
                shifted
            } else {
                rect.intersect(shifted)
            };
            first = false;
            let index = node as usize;
            above += self
                .current
                .get(index)
                .copied()
                .unwrap_or(LogicalPoint::ZERO)
                - self.paint.get(index).copied().unwrap_or(LogicalPoint::ZERO);
        }
        rect
    }

    fn shift_viewport(
        &self,
        slot: u32,
        above: LogicalPoint,
        scale: DevicePixelRatio,
    ) -> DeviceRect {
        let viewport = self
            .viewports
            .get(slot as usize)
            .copied()
            .unwrap_or_default();
        if above == LogicalPoint::ZERO {
            return viewport;
        }
        let factor = scale.factor();
        let dx = (-above.x * factor).value().round() as i32;
        let dy = (-above.y * factor).value().round() as i32;
        viewport.translate(crate::math::DevicePoint {
            x: dp(dx),
            y: dp(dy),
        })
    }
}

pub(crate) fn scroll_damage(viewport: DeviceRect) -> Option<DeviceRect> {
    let width = viewport.x1 - viewport.x0;
    let height = viewport.y1 - viewport.y0;
    (width > 0 && height > 0).then_some(viewport)
}

pub(crate) fn push_scroll_damage(plan: Plan, viewports: &[DeviceRect]) -> Plan {
    if viewports.is_empty() {
        return plan;
    }
    let base = match plan {
        Plan::Full => return Plan::Full,
        Plan::Partial(rects) => rects,
        Plan::Idle => DamageRects::new(),
    };
    let mut rects = base;
    for viewport in viewports {
        if let Some(damage) = scroll_damage(*viewport)
            && !rects.push(damage)
        {
            return Plan::Full;
        }
    }
    Plan::Partial(rects)
}

#[cfg(test)]
mod tests {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };

    use super::{
        DeltaBuilder, FrameHeader, GeometryCatalog, SceneDelta, ScrollDelta, ScrollSlotPaint,
        ScrollTable, absorb, push_scroll_damage, scroll_damage,
    };

    struct DeltaAllocator;

    static DELTA_ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

    static DELTA_MEASURING: Mutex<()> = Mutex::new(());

    thread_local! {
        static DELTA_COUNTING: Cell<bool> = const { Cell::new(false) };
    }

    unsafe impl GlobalAlloc for DeltaAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if DELTA_COUNTING.with(Cell::get) {
                DELTA_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            }
            unsafe { System.alloc(layout) }
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if DELTA_COUNTING.with(Cell::get) {
                DELTA_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            }
            unsafe { System.realloc(pointer, layout, new_size) }
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            unsafe { System.dealloc(pointer, layout) }
        }
    }

    #[global_allocator]
    static DELTA_ALLOCATOR: DeltaAllocator = DeltaAllocator;

    fn allocations_during(measure: impl FnOnce()) -> u64 {
        let _measuring = DELTA_MEASURING
            .lock()
            .expect("the measuring lock is never poisoned");
        let before = DELTA_ALLOCATIONS.load(Ordering::Relaxed);
        DELTA_COUNTING.set(true);
        measure();
        DELTA_COUNTING.set(false);
        DELTA_ALLOCATIONS.load(Ordering::Relaxed) - before
    }
    #[cfg(target_os = "linux")]
    use crate::math::LogicalSize;
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, dp, px},
        paint::{
            color::Color,
            instance::GeometryLookup,
            primitive::{CanvasDraw, Primitive, Quad, QuadPaint},
            scene::ChunkStore,
        },
        render::compositor::{DamageRects, Plan},
        window::FrameIndex,
    };

    fn header(index: u32, plan: Plan) -> FrameHeader {
        FrameHeader {
            index: FrameIndex::from_raw(index),
            plan,
            surface: (64, 64),
            scale: DevicePixelRatio::ONE,
            #[cfg(target_os = "linux")]
            surface_local: LogicalSize::new(px(64.0), px(64.0)),
            #[cfg(target_os = "linux")]
            buffer_scale: 1,
            published_at: std::time::Instant::now(),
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

    fn chunk(chunk: crate::paint::scene::ChunkId, version: u32) -> super::ChunkDelta {
        super::ChunkDelta {
            chunk,
            version,
            scroll: 0,
            translate: crate::paint::scene::CHUNK_TRANSLATE_NONE,
            chain: crate::paint::scene::ChainId::NONE,
            effect: crate::paint::scene::CHUNK_EFFECT_NONE,
            geometry_chunk: None,
            primitives: Arc::from(vec![quad()]),
        }
    }

    fn store() -> crate::paint::geometry_store::GeometryStore {
        crate::paint::geometry_store::GeometryStore::new()
    }

    fn register(
        store: &mut crate::paint::geometry_store::GeometryStore,
    ) -> crate::paint::geometry::GeometryId {
        use crate::paint::geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology};
        store
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from_static(&[0u8; 12]),
                index_bytes: bytes::Bytes::from_static(&[0u8; 6]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册几何")
    }

    #[test]
    fn only_changed_chunks_enter_the_delta() {
        let mut scene = ChunkStore::empty();
        let first = scene.new_chunk();
        let second = scene.new_chunk();
        assert!(scene.push(first, quad()));
        assert!(scene.push(second, quad()));
        scene.set_order(&[first, second]);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut delta);
        assert_eq!(delta.chunks.len(), 2, "全量帧必须带全部 chunk");

        assert!(scene.push(second, quad()));
        let mut delta = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        builder.collect(&mut scene, &geometry, &[], false, &mut delta);
        assert_eq!(delta.chunks.len(), 1);
        assert_eq!(delta.chunks[0].chunk, second);
        assert!(delta.order.is_none(), "绘制序没变 ⇒ 不携带");
    }

    #[test]
    fn a_scroll_only_delta_carries_no_chunk() {
        let mut scene = ChunkStore::empty();
        let chunk = scene.new_chunk();
        assert!(scene.push(chunk, quad()));
        scene.set_order(&[chunk]);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let mut first = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(
            &mut scene,
            &geometry,
            &[paint_slot(LogicalPoint::ZERO, viewport, 0)],
            true,
            &mut first,
        );
        let mut scrolled = SceneDelta::empty(header(2, Plan::Idle));
        builder.collect(
            &mut scene,
            &geometry,
            &[paint_slot(
                LogicalPoint::new(px(0.0), px(-12.0)),
                viewport,
                0,
            )],
            false,
            &mut scrolled,
        );
        assert!(scrolled.chunks.is_empty(), "滚动帧不得重编码任何 chunk");
        assert!(scrolled.order.is_none());
        assert_eq!(scrolled.scroll.len(), 1);
        assert_eq!(scrolled.scroll[0].offset.y, px(-12.0));
        assert!(scrolled.chunks.is_empty() && scrolled.order.is_none());
    }

    #[test]
    fn a_one_chunk_change_visits_only_the_dirty_chunk() {
        const CHUNKS: usize = 10_000;
        let mut scene = ChunkStore::empty();
        let mut order = Vec::with_capacity(CHUNKS);
        for _ in 0..CHUNKS {
            let chunk = scene.new_chunk();
            assert!(scene.push(chunk, quad()));
            order.push(chunk);
        }
        scene.set_order(&order);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut first = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut first);
        assert_eq!(
            builder.full_scans(),
            1,
            "首帧必须回退全量扫描（合成侧还没有任何 chunk）"
        );
        assert_eq!(builder.visited_chunks(), CHUNKS);

        assert!(scene.push(order[CHUNKS / 2], quad()));
        let mut delta = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        builder.collect(&mut scene, &geometry, &[], false, &mut delta);
        assert_eq!(delta.chunks.len(), 1);
        assert_eq!(
            builder.visited_chunks(),
            1,
            "脏 1 条 chunk ⇒ 只查 1 条（不得扫全部 {CHUNKS} 条）"
        );
        assert_eq!(builder.full_scans(), 1, "稳态增量帧不得回退全量扫描");
        assert!(delta.order.is_none(), "绘制序没变 ⇒ 不携带");

        scene.clear_frame();
        let mut after_reset = SceneDelta::empty(header(3, Plan::Partial(DamageRects::new())));
        builder.collect(&mut scene, &geometry, &[], false, &mut after_reset);
        assert_eq!(builder.full_scans(), 2, "脏表不完整必须回退全量扫描");
        assert_eq!(builder.visited_chunks(), CHUNKS);
        assert_eq!(
            after_reset.chunks.len(),
            CHUNKS,
            "全表复位后每条 chunk 的版本都变了，必须全部重新发布"
        );
    }

    #[test]
    fn a_one_chunk_change_does_not_snapshot_the_whole_scene() {
        const CHUNKS: usize = 10_000;
        let mut scene = ChunkStore::empty();
        let mut order = Vec::with_capacity(CHUNKS);
        for _ in 0..CHUNKS {
            let chunk = scene.new_chunk();
            assert!(scene.push(chunk, quad()));
            order.push(chunk);
        }
        scene.set_order(&order);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut first = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut first);
        assert_eq!(first.chunks.len(), CHUNKS, "全量帧带全部 chunk 快照");

        assert!(scene.push(order[CHUNKS - 1], quad()));
        let mut delta = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        builder.collect(&mut scene, &geometry, &[], false, &mut delta);
        assert_eq!(delta.chunks.len(), 1, "只有变化的 chunk 才重建快照");
        assert_eq!(delta.chunks[0].chunk, order[CHUNKS - 1]);
        assert_eq!(
            Arc::strong_count(&delta.chunks[0].primitives),
            2,
            "快照与场景共享同一个 Arc（0 字节拷贝）"
        );
        assert!(delta.order.is_none(), "绘制序没变 ⇒ 不携带");
    }

    #[test]
    fn delta_collection_allocates_at_most_dirty_chunks_plus_eight() {
        let mut scene = ChunkStore::empty();
        let mut order = Vec::new();
        for _ in 0..1_000 {
            let chunk = scene.new_chunk();
            assert!(scene.push(chunk, quad()));
            order.push(chunk);
        }
        scene.set_order(&order);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut warm = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut warm);
        drop(warm);
        for chunk in order.iter().take(100) {
            assert!(scene.push(*chunk, quad()));
        }
        let mut delta = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        let mut collect = || builder.collect(&mut scene, &geometry, &[], false, &mut delta);
        let allocated = allocations_during(&mut collect);
        assert_eq!(delta.chunks.len(), 100);
        assert!(
            allocated <= delta.chunks.len() as u64 + 8,
            "delta 分配次数 {allocated} 超过 dirty_chunks+8"
        );
    }

    #[test]
    fn absorbing_a_covered_delta_keeps_every_chunk() {
        let mut scene = ChunkStore::empty();
        let a = scene.new_chunk();
        let b = scene.new_chunk();
        let mut older = SceneDelta::empty(header(
            1,
            Plan::Partial({
                let mut rects = DamageRects::new();
                assert!(rects.push(DeviceRect::new(dp(0), dp(0), dp(8), dp(8))));
                rects
            }),
        ));
        older.chunks.push(chunk(a, 1));
        let mut newer = SceneDelta::empty(header(
            2,
            Plan::Partial({
                let mut rects = DamageRects::new();
                assert!(rects.push(DeviceRect::new(dp(8), dp(8), dp(16), dp(16))));
                rects
            }),
        ));
        newer.chunks.push(chunk(b, 1));
        absorb(older, &mut newer);
        assert_eq!(newer.chunks.len(), 2, "旧帧的 chunk 变化不能丢");
        assert!(matches!(newer.header.plan, Plan::Partial(_)));
        let Plan::Partial(rects) = newer.header.plan else {
            panic!("应保持 Partial");
        };
        assert_eq!(rects.len(), 2, "damage 取并集");
    }

    #[test]
    fn absorb_drops_an_old_generation_chunk_when_the_slot_is_reused() {
        let mut scene = ChunkStore::empty();
        let old = scene.new_chunk();
        scene.release_chunk(old);
        for _ in 0..3 {
            scene.begin_frame();
        }
        let fresh = scene.new_chunk();
        assert_eq!(old.slot(), fresh.slot());
        assert_ne!(old.generation(), fresh.generation());

        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older.chunks.push(chunk(old, 1));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer.chunks.push(chunk(fresh, 7));
        absorb(older, &mut newer);
        assert_eq!(newer.chunks.len(), 1, "同槽只保留新代际 chunk");
        assert_eq!(newer.chunks[0].chunk, fresh);

        let mut store = ChunkStore::new();
        assert!(store.apply(&newer));
        assert!(
            store.chunk_state(fresh).is_some(),
            "新代际 chunk 必须能在 ChunkStore 中查到，不能被旧代际覆盖"
        );
    }

    #[test]
    fn a_newer_chunk_supersedes_the_covered_one() {
        let mut scene = ChunkStore::empty();
        let chunk_id = scene.new_chunk();
        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older.chunks.push(chunk(chunk_id, 3));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer.chunks.push(chunk(chunk_id, 4));
        absorb(older, &mut newer);
        assert_eq!(newer.chunks.len(), 1);
        assert_eq!(newer.chunks[0].version, 4);
    }

    fn scroll_delta(slot: u32, y: f32) -> ScrollDelta {
        ScrollDelta {
            slot,
            parent: 0,
            offset: LogicalPoint::new(px(0.0), px(y)),
            own_viewport: DeviceRect::new(dp(0), dp(0), dp(64), dp(64)),
            clean: true,
        }
    }

    #[test]
    fn the_scroll_table_rewrites_offsets_for_the_compositor_slide() {
        let scale = DevicePixelRatio::ONE;
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let mut table = ScrollTable::new();
        let _ = table.apply(&[scroll_delta(1, 0.0)], scale);
        assert_eq!(
            table.viewport(1),
            Some(viewport),
            "槽位视口是逐块 damage 的来源"
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(30.0))));
        assert_eq!(
            table.physical_offset(1, scale),
            [0.0, -30.0],
            "滑轨写入的偏移必须直接成为载荷平移量"
        );
        assert!(
            !table.set_offset(1, LogicalPoint::new(px(0.0), px(30.0))),
            "同值写入必须报告未变化（damage 只覆盖真的动了的那一帧）"
        );
        assert!(
            table.set_offset(2, LogicalPoint::new(px(5.0), px(0.0))),
            "未出现过的槽位必须按需扩容再写入"
        );
        assert_eq!(
            table.viewport(2),
            Some(DeviceRect::new(dp(0), dp(0), dp(0), dp(0)))
        );
    }

    #[test]
    fn a_covered_scroll_offset_is_superseded_by_the_newer_one() {
        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older.scroll.push(scroll_delta(0, -10.0));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer.scroll.push(scroll_delta(0, -20.0));
        absorb(older, &mut newer);
        assert_eq!(newer.scroll.len(), 1, "同槽只能留一条");
        assert_eq!(newer.scroll[0].offset.y, px(-20.0), "同槽以新为准");
    }

    #[test]
    fn absorbing_a_covered_scroll_delta_matches_sequential_application() {
        let scale = DevicePixelRatio::ONE;
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let mut sequential = ScrollTable::new();
        for y in [-10.0f32, -20.0, -30.0] {
            let _ = sequential.apply(
                &[ScrollDelta {
                    slot: 0,
                    parent: 0,
                    offset: LogicalPoint::new(px(0.0), px(y)),
                    own_viewport: viewport,
                    clean: true,
                }],
                scale,
            );
        }
        let mut previous = SceneDelta::empty(header(3, Plan::Idle));
        previous.scroll.push(scroll_delta(0, -10.0));
        let mut middle = SceneDelta::empty(header(4, Plan::Idle));
        middle.scroll.push(scroll_delta(0, -20.0));
        absorb(previous, &mut middle);
        let mut latest = SceneDelta::empty(header(5, Plan::Idle));
        latest.scroll.push(scroll_delta(0, -30.0));
        absorb(middle, &mut latest);

        let mut table = ScrollTable::new();
        let _ = table.apply(&latest.scroll, scale);
        assert_eq!(
            table.physical_offset(0, scale),
            sequential.physical_offset(0, scale),
            "合并路径的最终偏移必须是**最新值**（顺序应用 = −30 ⇒ 平移 +30）"
        );
        assert_eq!(table.physical_offset(0, scale), [0.0, 30.0]);
    }

    #[test]
    fn absorbing_keeps_covered_scroll_offsets_of_other_slots() {
        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older.scroll.push(scroll_delta(0, -10.0));
        older.scroll.push(scroll_delta(3, -7.0));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer.scroll.push(scroll_delta(0, -20.0));
        absorb(older, &mut newer);
        let slots: Vec<u32> = newer.scroll.iter().map(|scroll| scroll.slot).collect();
        assert_eq!(slots, vec![0, 3], "新槽在前、旧的不同槽在后");
        assert_eq!(newer.scroll[0].offset.y, px(-20.0));
        assert_eq!(newer.scroll[1].offset.y, px(-7.0));
    }

    #[test]
    fn a_released_chunk_is_not_resurrected_by_the_covered_delta() {
        let mut scene = ChunkStore::empty();
        let released = scene.new_chunk();
        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older.chunks.push(chunk(released, 2));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer.removed.push(released);
        absorb(older, &mut newer);
        assert!(
            newer.chunks.is_empty(),
            "被新帧释放的 chunk 不得把旧内容并回来：{:?}",
            newer.chunks.len()
        );
        assert_eq!(newer.removed, vec![released]);
    }

    #[test]
    fn order_follows_the_newer_delta_and_survives_without_one() {
        let mut scene = ChunkStore::empty();
        let a = scene.new_chunk();
        let b = scene.new_chunk();
        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older.order = Some(Arc::from(vec![a, b]));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer.order = Some(Arc::from(vec![b, a]));
        absorb(older, &mut newer);
        assert_eq!(
            newer.order.as_deref(),
            Some([b, a].as_slice()),
            "新绘制序胜出"
        );
        let mut older = SceneDelta::empty(header(3, Plan::Idle));
        older.order = Some(Arc::from(vec![a, b]));
        let mut newer = SceneDelta::empty(header(4, Plan::Idle));
        absorb(older, &mut newer);
        assert_eq!(
            newer.order.as_deref(),
            Some([a, b].as_slice()),
            "顺序变化不能被覆盖丢"
        );
    }

    #[test]
    fn full_is_sticky_in_both_directions() {
        let older = {
            let mut delta = SceneDelta::empty(header(1, Plan::Idle));
            delta.full = true;
            delta
        };
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        absorb(older, &mut newer);
        assert!(newer.full, "旧帧要求整帧重建 ⇒ 合并结果仍是 Full");
        let mut fresh = SceneDelta::empty(header(3, Plan::Idle));
        fresh.full = true;
        absorb(SceneDelta::empty(header(4, Plan::Idle)), &mut fresh);
        assert!(fresh.full, "新帧自己就是 Full 时不能被旧帧降级");
    }

    #[test]
    fn geometries_follow_the_newer_delta() {
        use crate::paint::geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology};

        let desc = |seed: u8| GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vec![seed; 12]),
            index_bytes: bytes::Bytes::from_static(&[0u8; 6]),
            vertex_stride: 12,
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            pipeline: GeometryPipeline::Ui,
        };
        let mut store = store();
        let first = store.insert(desc(1)).expect("几何 1");
        let second = store.insert(desc(2)).expect("几何 2");
        let shared = store.insert(desc(3)).expect("几何 3");
        let older_shared = store.snapshot_arc(shared).expect("描述");
        store
            .update_vertices(shared, 0..12, &[9u8; 12])
            .expect("几何 3 的数据更新");
        let newer_shared = store.snapshot_arc(shared).expect("新描述");
        assert!(
            !Arc::ptr_eq(&older_shared, &newer_shared),
            "更新必须产出新的快照 Arc"
        );
        let mut older = SceneDelta::empty(header(1, Plan::Idle));
        older
            .geometries
            .push((first, store.snapshot_arc(first).expect("描述")));
        older.geometries.push((shared, older_shared));
        let mut newer = SceneDelta::empty(header(2, Plan::Idle));
        newer
            .geometries
            .push((second, store.snapshot_arc(second).expect("描述")));
        newer.geometries.push((shared, Arc::clone(&newer_shared)));
        absorb(older, &mut newer);
        assert_eq!(
            newer
                .geometries
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![second, shared, first],
            "新 delta 的描述在前，旧的未覆盖项追加在后"
        );
        assert!(
            Arc::ptr_eq(&newer.geometries[1].1, &newer_shared),
            "同 id 的描述以新为准（旧的被丢弃）"
        );
    }

    #[test]
    fn a_forced_full_frame_is_published_once_with_the_full_flag() {
        let mut scene = ChunkStore::empty();
        let first = scene.new_chunk();
        let second = scene.new_chunk();
        assert!(scene.push(first, quad()));
        assert!(scene.push(second, quad()));
        scene.set_order(&[first, second]);
        let mut builder = DeltaBuilder::new();
        let geometry = store();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert!(delta.full, "首帧必须 full");
        assert_eq!(delta.chunks.len(), 2);

        assert!(scene.push(first, quad()));
        let mut delta = SceneDelta::empty(header(2, Plan::Idle));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert!(!delta.full);
        assert_eq!(delta.chunks.len(), 1, "只有变化的 chunk");

        builder.force_full();
        assert!(builder.forced_full());
        let mut delta = SceneDelta::empty(header(3, Plan::Full));
        let full = builder.full_for(DevicePixelRatio::ONE);
        assert!(full, "force_full 必须让 full_for 返回 true");
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert!(delta.full, "重置后的第一帧必须是 full");
        assert_eq!(delta.chunks.len(), 2, "full 帧必须带全部 chunk 内容");
        let mut delta = SceneDelta::empty(header(4, Plan::Idle));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert!(!delta.full);
        assert!(delta.chunks.is_empty(), "无变化帧不带 chunk");
    }

    #[test]
    fn applying_the_same_delta_twice_is_idempotent() {
        let mut scene = ChunkStore::empty();
        let chunk = scene.new_chunk();
        assert!(scene.push(chunk, quad()));
        scene.set_order(&[chunk]);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut delta);
        let mut applied = SceneDelta::empty(header(2, Plan::Idle));
        applied.chunks = delta.chunks.clone();
        applied.order = delta.order.clone();
        applied.full = false;
        let mut store = ChunkStore::new();
        assert!(store.apply(&delta));
        assert!(!store.apply(&applied), "版本一致 ⇒ 不改变 chunk 表");
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn the_chunk_store_tracks_live_chunks_without_scanning() {
        let mut scene = ChunkStore::empty();
        let first = scene.new_chunk();
        let second = scene.new_chunk();
        let third = scene.new_chunk();
        let mut full = SceneDelta::empty(header(1, Plan::Full));
        full.full = true;
        for chunk_id in [first, second, third] {
            full.chunks.push(chunk(chunk_id, 1));
        }
        let mut store = ChunkStore::new();
        assert!(store.apply(&full));
        assert_eq!(store.len(), 3, "整帧的 chunk 全部存活");

        let mut update = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        update.chunks.push(chunk(second, 2));
        assert!(store.apply(&update));
        assert_eq!(store.len(), 3, "内容更新不得改变存活 chunk 数");

        let mut removed = SceneDelta::empty(header(3, Plan::Partial(DamageRects::new())));
        removed.removed.push(first);
        assert!(store.apply(&removed));
        assert_eq!(store.len(), 2, "移除必须同步减少存活计数");

        scene.release_chunk(second);
        for _ in 0..3 {
            scene.begin_frame();
        }
        let fresh = scene.new_chunk();
        assert_eq!(fresh.slot(), second.slot());
        let mut reused = SceneDelta::empty(header(4, Plan::Partial(DamageRects::new())));
        reused.removed.push(second);
        reused.chunks.push(chunk(fresh, 1));
        assert!(store.apply(&reused));
        assert_eq!(store.len(), 2, "同槽换代际：一进一出，存活数不变");
        assert!(store.chunk_state(fresh).is_some());
        assert!(store.chunk_state(second).is_none());

        let mut reset = SceneDelta::empty(header(5, Plan::Full));
        reset.full = true;
        assert!(store.apply(&reset));
        assert_eq!(store.len(), 0, "全量帧清空 chunk 表");
    }

    #[test]
    fn the_effect_index_travels_with_the_chunk_delta() {
        let mut scene = ChunkStore::empty();
        let chunk_id = scene.new_chunk();
        assert!(scene.push(chunk_id, quad()));
        scene.set_order(&[chunk_id]);
        assert!(scene.set_chunk_effect(chunk_id, 7));
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert_eq!(delta.chunks.len(), 1);
        assert_eq!(delta.chunks[0].effect, 7);

        let mut compositor = ChunkStore::new();
        assert!(compositor.apply(&delta));
        assert_eq!(compositor.chunk_effect(chunk_id), 7);

        let mut fresh = ChunkStore::empty();
        let other = fresh.new_chunk();
        assert!(fresh.push(other, quad()));
        assert_eq!(
            fresh.chunk_effect(other),
            crate::paint::scene::CHUNK_EFFECT_NONE,
            "未设置 effect 的 chunk 读作 NONE"
        );
    }

    #[test]
    fn an_order_change_is_published_without_comparing_the_previous_order() {
        let mut scene = ChunkStore::empty();
        let first = scene.new_chunk();
        let second = scene.new_chunk();
        assert!(scene.push(first, quad()));
        assert!(scene.push(second, quad()));
        scene.set_order(&[first, second]);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert_eq!(delta.order.as_deref(), Some([first, second].as_slice()));

        assert!(scene.push(first, quad()));
        let mut delta = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert!(delta.order.is_none(), "内容变化不得重发没变的绘制序");

        scene.set_order(&[second, first]);
        let mut delta = SceneDelta::empty(header(3, Plan::Partial(DamageRects::new())));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert_eq!(
            delta.order.as_deref(),
            Some([second, first].as_slice()),
            "绘制序变化必须发布"
        );

        scene.set_order(&[second, first]);
        let mut delta = SceneDelta::empty(header(4, Plan::Partial(DamageRects::new())));
        let full = builder.full_for(DevicePixelRatio::ONE);
        builder.collect(&mut scene, &geometry, &[], full, &mut delta);
        assert!(delta.order.is_none(), "内容相同的 set_order 不得增长 epoch");
    }

    #[test]
    fn the_scroll_table_converts_to_physical_offsets() {
        let mut table = ScrollTable::new();
        let scale = DevicePixelRatio::new(2.0).expect("scale");
        let deltas = [ScrollDelta {
            slot: 0,
            parent: 0,
            offset: LogicalPoint::new(px(0.0), px(-10.0)),
            own_viewport: DeviceRect::new(dp(0), dp(0), dp(100), dp(100)),
            clean: true,
        }];
        assert_eq!(table.apply(&deltas, scale), &[0]);
        assert_eq!(
            table.physical_offset(0, scale),
            [0.0, 20.0],
            "offset 是「内容位移」，绘制期要加的是它的相反数（−(−10)×2 = +20）"
        );
        let mut out = Vec::new();
        table.to_payload(scale, &mut out);
        assert_eq!(out, vec![[0.0, 20.0]]);
        assert!(table.apply(&deltas, scale).is_empty());
    }

    #[test]
    fn the_scroll_table_carries_the_screen_clip_of_every_slot() {
        let mut table = ScrollTable::new();
        let viewport = DeviceRect::new(dp(10), dp(20), dp(110), dp(220));
        let _ = table.apply(
            &[ScrollDelta {
                slot: 1,
                parent: 0,
                offset: LogicalPoint::new(px(0.0), px(5.0)),
                own_viewport: viewport,
                clean: true,
            }],
            DevicePixelRatio::ONE,
        );
        let mut out = Vec::new();
        table.viewports_to_payload(DevicePixelRatio::ONE, &mut out);
        assert_eq!(
            out,
            vec![[0, 0, 0, 0], [10, 20, 110, 220]],
            "槽位 0 是哨兵（零面积），槽位 1 = 容器视口"
        );
    }

    fn paint_slot(offset: LogicalPoint, viewport: DeviceRect, parent: u32) -> ScrollSlotPaint {
        ScrollSlotPaint {
            offset,
            viewport,
            parent,
        }
    }

    #[test]
    fn a_nested_slot_accumulates_every_ancestor_delta_into_one_payload_translation() {
        let scale = DevicePixelRatio::ONE;
        let outer_viewport = DeviceRect::new(dp(0), dp(0), dp(100), dp(200));
        let inner_viewport = DeviceRect::new(dp(0), dp(40), dp(100), dp(140));
        let mut table = ScrollTable::new();
        let _ = table.apply(
            &[
                ScrollDelta {
                    slot: 1,
                    parent: 0,
                    offset: LogicalPoint::ZERO,
                    own_viewport: outer_viewport,
                    clean: true,
                },
                ScrollDelta {
                    slot: 2,
                    parent: 1,
                    offset: LogicalPoint::ZERO,
                    own_viewport: inner_viewport,
                    clean: true,
                },
            ],
            scale,
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(48.0))));
        assert_eq!(
            table.physical_offset(1, scale),
            [0.0, -48.0],
            "外层自身槽位的平移是绝对偏移"
        );
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -48.0],
            "内层槽位必须叠加外层的累计偏移（一次且仅一次）"
        );
        assert!(table.set_offset(2, LogicalPoint::new(px(0.0), px(16.0))));
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -64.0],
            "内层自身偏移与外层累计偏移相加，不得丢失任何一级"
        );
        let mut clip = Vec::new();
        table.viewports_to_payload(scale, &mut clip);
        assert_eq!(clip[1], [0, 0, 100, 200], "外层裁剪区不随自身滚动移动");
        assert_eq!(
            clip[2],
            [0, 0, 100, 92],
            "内层裁剪区 = 外层视口 ∩（内层视口 − 外层累计位移）：40−48 = −8 → 收窄到 0..92"
        );

        let mut delta = SceneDelta::empty(header(7, Plan::Partial(DamageRects::new())));
        let mut builder = DeltaBuilder::new();
        let mut scene = ChunkStore::empty();
        let geometry = store();
        builder.collect(
            &mut scene,
            &geometry,
            &[
                paint_slot(LogicalPoint::ZERO, DeviceRect::default(), 0),
                paint_slot(LogicalPoint::ZERO, outer_viewport, 0),
                paint_slot(LogicalPoint::ZERO, inner_viewport, 1),
            ],
            false,
            &mut delta,
        );
        assert_eq!(delta.scroll.len(), 2);
        assert_eq!(delta.scroll[0].slot, 1);
        assert_eq!(delta.scroll[1].slot, 2);
        assert_eq!(delta.scroll[1].parent, 1, "父链必须逐槽登记");
        assert!(
            !delta.scroll[0].clean,
            "有后代槽位的祖先在增量帧里不得被当成烘焙基准（合成端只更新视觉偏移）"
        );
        assert!(delta.scroll[1].clean, "叶子槽位的偏移就是烘焙基准");
    }

    #[test]
    fn a_dirty_delta_never_moves_the_paint_baseline_of_its_descendants() {
        let scale = DevicePixelRatio::ONE;
        let outer_viewport = DeviceRect::new(dp(0), dp(0), dp(100), dp(200));
        let inner_viewport = DeviceRect::new(dp(0), dp(40), dp(100), dp(140));
        let mut table = ScrollTable::new();
        let _ = table.apply(
            &[
                ScrollDelta {
                    slot: 1,
                    parent: 0,
                    offset: LogicalPoint::ZERO,
                    own_viewport: outer_viewport,
                    clean: true,
                },
                ScrollDelta {
                    slot: 2,
                    parent: 1,
                    offset: LogicalPoint::ZERO,
                    own_viewport: inner_viewport,
                    clean: true,
                },
            ],
            scale,
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(30.0))));
        let _ = table.apply(
            &[ScrollDelta {
                slot: 1,
                parent: 0,
                offset: LogicalPoint::new(px(0.0), px(10.0)),
                own_viewport: outer_viewport,
                clean: false,
            }],
            scale,
        );
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -30.0],
            "交棒期间 UI 帧的陈旧偏移不得重设烘焙基准（否则内层会二次位移）"
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(40.0))));
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -40.0],
            "交棒继续推进时内层只跟随一次累计位移"
        );
    }

    #[test]
    fn a_viewport_change_alone_is_published() {
        let mut scene = ChunkStore::empty();
        let chunk = scene.new_chunk();
        assert!(scene.push(chunk, quad()));
        scene.set_order(&[chunk]);
        let geometry = store();
        let mut builder = DeltaBuilder::new();
        let first_viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(
            &mut scene,
            &geometry,
            &[paint_slot(LogicalPoint::ZERO, first_viewport, 0)],
            true,
            &mut delta,
        );
        let resized = DeviceRect::new(dp(0), dp(0), dp(64), dp(40));
        let mut delta = SceneDelta::empty(header(2, Plan::Idle));
        builder.collect(
            &mut scene,
            &geometry,
            &[paint_slot(LogicalPoint::ZERO, resized, 0)],
            false,
            &mut delta,
        );
        assert_eq!(delta.scroll.len(), 1, "只有视口变了，偏移没变");
        assert_eq!(delta.scroll[0].own_viewport, resized);
    }

    #[test]
    fn scrolling_down_moves_baked_content_up() {
        let mut table = ScrollTable::new();
        let scale = DevicePixelRatio::new(1.5).expect("scale");
        let _ = table.apply(
            &[ScrollDelta {
                slot: 1,
                parent: 0,
                offset: LogicalPoint::new(px(0.0), px(1.0)),
                own_viewport: DeviceRect::new(dp(0), dp(0), dp(10), dp(10)),
                clean: true,
            }],
            scale,
        );
        assert_eq!(table.physical_offset(1, scale), [0.0, -1.5]);
        assert_eq!(table.physical_offset(0, scale), [0.0, 0.0], "槽 0 = 不平移");
    }

    #[test]
    fn scroll_damage_is_the_viewport() {
        let viewport = DeviceRect::new(dp(4), dp(5), dp(60), dp(65));
        assert_eq!(scroll_damage(viewport), Some(viewport));
        assert_eq!(
            scroll_damage(DeviceRect::new(dp(4), dp(5), dp(4), dp(65))),
            None
        );
    }

    #[test]
    fn scroll_damage_is_merged_into_the_plan() {
        let viewport = DeviceRect::new(dp(0), dp(0), dp(32), dp(32));
        assert_eq!(
            push_scroll_damage(Plan::Idle, &[viewport]),
            Plan::Partial({
                let mut rects = DamageRects::new();
                assert!(rects.push(viewport));
                rects
            })
        );
        assert_eq!(push_scroll_damage(Plan::Full, &[viewport]), Plan::Full);
        let many = vec![viewport; crate::render::damage::MAX_DAMAGE_RECTS + 1];
        assert_eq!(push_scroll_damage(Plan::Idle, &many), Plan::Full);
    }

    #[test]
    fn geometry_descriptions_are_carried_once() {
        use crate::{
            math::Transform,
            paint::{
                geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
                primitive::GeometryDraw,
            },
        };
        let mut scene = ChunkStore::empty();
        let mut geometry = store();
        let id = geometry
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from_static(&[0u8; 12]),
                index_bytes: bytes::Bytes::from_static(&[0u8; 6]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册几何");
        let chunk = scene.new_chunk();
        assert!(scene.push(
            chunk,
            Primitive::Geometry(GeometryDraw::full(id, Transform::IDENTITY, Color::WHITE))
        ));
        scene.set_order(&[chunk]);
        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut delta);
        assert_eq!(delta.geometries.len(), 1);
        assert_eq!(delta.geometries[0].0, id);
        assert!(scene.push(chunk, quad()));
        let mut again = SceneDelta::empty(header(2, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], false, &mut again);
        assert!(again.geometries.is_empty(), "描述已缓存 ⇒ 不重复过线");
        let mut catalog = GeometryCatalog::new();
        catalog.apply(&delta);
        assert!(catalog.snapshot_arc(id).is_some());
    }

    #[test]
    fn canvas_contents_contribute_their_geometry_descriptions() {
        use crate::{
            math::Transform,
            paint::{
                canvas::Canvas,
                geometry::GeometryId,
                primitive::{GeometryDraw, Path},
            },
        };
        let mut scene = ChunkStore::empty();
        let mut geometry = store();
        let through_geometry = register(&mut geometry);
        let through_path = register(&mut geometry);
        let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)));
        canvas.push_geometry(GeometryDraw::full(
            through_geometry,
            Transform::IDENTITY,
            Color::WHITE,
        ));
        canvas.push_path(Path {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
            geometry: through_path,
            fill: Color::WHITE,
        });
        let chunk = scene.new_chunk();
        assert!(scene.push(chunk, Primitive::Canvas(CanvasDraw::new(Arc::new(canvas)))));
        scene.set_order(&[chunk]);

        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut delta);
        let ids: Vec<GeometryId> = delta.geometries.iter().map(|(id, _)| *id).collect();
        assert!(
            ids.contains(&through_geometry),
            "Canvas 内 `GeometryDraw` 引用的几何必须进 delta.geometries：{ids:?}"
        );
        assert!(
            ids.contains(&through_path),
            "Canvas 内 `Path` 引用的几何走同一条收集路径（也必须进 delta.geometries）：{ids:?}"
        );
        assert_eq!(delta.geometries.len(), 2, "两个不同 id 各携带一次");

        assert!(scene.push(chunk, quad()));
        let mut again = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        builder.collect(&mut scene, &geometry, &[], false, &mut again);
        assert_eq!(again.chunks.len(), 1, "chunk 内容确实变了");
        assert!(again.geometries.is_empty(), "描述已缓存 ⇒ 不重复过线");
    }

    #[test]
    fn top_level_paths_are_already_collected() {
        use crate::paint::primitive::Path;
        let mut scene = ChunkStore::empty();
        let mut geometry = store();
        let id = register(&mut geometry);
        let chunk = scene.new_chunk();
        assert!(scene.push(
            chunk,
            Primitive::Path(Path {
                bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                geometry: id,
                fill: Color::WHITE,
            })
        ));
        scene.set_order(&[chunk]);
        let mut builder = DeltaBuilder::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut delta);
        assert_eq!(
            delta
                .geometries
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![id]
        );
    }

    #[test]
    fn replacing_canvas_contents_stops_carrying_the_old_geometries() {
        use crate::{
            math::Transform,
            paint::{canvas::Canvas, primitive::GeometryDraw},
        };
        let mut scene = ChunkStore::empty();
        let mut geometry = store();
        let first = register(&mut geometry);
        let second = register(&mut geometry);
        let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)));
        canvas.push_geometry(GeometryDraw::full(first, Transform::IDENTITY, Color::WHITE));
        canvas.push_geometry(GeometryDraw::full(
            second,
            Transform::IDENTITY,
            Color::WHITE,
        ));
        let chunk = scene.new_chunk();
        assert!(scene.push(chunk, Primitive::Canvas(CanvasDraw::new(Arc::new(canvas)))));
        scene.set_order(&[chunk]);
        let mut builder = DeltaBuilder::new();
        let mut first_delta = SceneDelta::empty(header(1, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut first_delta);
        assert_eq!(first_delta.geometries.len(), 2);

        assert!(scene.clear_chunk(chunk));
        assert!(scene.push(
            chunk,
            Primitive::Canvas(CanvasDraw::new(Arc::new(Canvas::new(LogicalRect::new(
                px(0.0),
                px(0.0),
                px(8.0),
                px(8.0)
            )))))
        ));
        let mut changed = SceneDelta::empty(header(2, Plan::Partial(DamageRects::new())));
        builder.collect(&mut scene, &geometry, &[], false, &mut changed);
        assert_eq!(changed.chunks.len(), 1, "chunk 版本必须变化");
        assert!(
            changed.geometries.is_empty(),
            "新内容不引用几何 ⇒ 变化帧不得携带旧描述：{:?}",
            changed.geometries
        );

        let mut incremental = GeometryCatalog::new();
        incremental.apply(&first_delta);
        incremental.apply(&changed);
        for id in [first, second] {
            assert!(
                incremental.snapshot_arc(id).is_some(),
                "非 full 的 catalog 不驱逐旧描述（现有语义）"
            );
        }
        let mut full_delta = SceneDelta::empty(header(3, Plan::Full));
        builder.collect(&mut scene, &geometry, &[], true, &mut full_delta);
        assert!(full_delta.geometries.is_empty());
        let mut full = GeometryCatalog::new();
        full.apply(&first_delta);
        full.apply(&full_delta);
        for id in [first, second] {
            assert!(
                full.snapshot_arc(id).is_none(),
                "full 帧清空后旧描述不再被引用 ⇒ catalog 查不到"
            );
        }
    }
}
