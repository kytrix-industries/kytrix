use std::{ops::Range, sync::Arc};

use bytes::Bytes;
use smallvec::SmallVec;

use crate::paint::{
    geometry::{
        GEOMETRY_PAGE_BYTES, GeometryId, GeometryPipeline, GeometrySnapshot, IndexType, Topology,
    },
    instance::GeometryDrawGpu,
};

pub(crate) const GEOMETRY_ARENA_PAGE_BYTES: u32 = GEOMETRY_PAGE_BYTES as u32;

const GEOMETRY_ARENA_ALIGN_BYTES: u32 = GEOMETRY_ARENA_PAGE_BYTES;

#[derive(Clone, Debug)]
pub(crate) struct GeometryPageUpload {
    pub offset: u32,
    pub bytes: Bytes,
}

#[derive(Clone, Debug)]
pub(crate) struct GeometryPlacement {
    pub id: GeometryId,
    pub generation: u32,
    pub vertex_offset: u32,
    pub vertex_len: u32,
    pub vertex_stride: u32,
    pub index_offset: u32,
    pub index_len: u32,
    pub index_type: IndexType,
    pub topology: Topology,
    pub pipeline: GeometryPipeline,
}

impl GeometryPlacement {
    #[must_use]
    pub(crate) fn index_count(&self) -> u32 {
        self.index_len / self.index_type.size()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GeometryArenaPlan {
    pub vertex_capacity: u32,
    pub index_capacity: u32,
    pub placements: SmallVec<[GeometryPlacement; 8]>,
    pub vertex_uploads: SmallVec<[GeometryPageUpload; 8]>,
    pub index_uploads: SmallVec<[GeometryPageUpload; 8]>,
}

impl GeometryArenaPlan {
    #[cfg(test)]
    #[must_use]
    pub(crate) fn uploaded_bytes(&self) -> usize {
        self.vertex_uploads
            .iter()
            .chain(self.index_uploads.iter())
            .map(|upload| upload.bytes.len())
            .sum()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.placements.is_empty()
            && self.vertex_uploads.is_empty()
            && self.index_uploads.is_empty()
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GeometryArenaStats {
    pub allocations: u64,
    pub releases: u64,
    pub reallocations: u64,
    pub vertex_pages: u32,
    pub index_pages: u32,
    pub live_geometries: usize,
}

#[derive(Clone, Copy, Debug)]
struct ArenaBlock {
    start_page: u32,
    pages: u32,
}

#[derive(Debug, Default)]
struct PageAllocator {
    free: Vec<Range<u32>>,
    next_page: u32,
    capacity_pages: u32,
    growths: u64,
    reuses: u64,
}

impl PageAllocator {
    fn allocate(&mut self, pages: u32) -> ArenaBlock {
        let pages = pages.max(1);
        for (index, free) in self.free.iter().enumerate() {
            if free.len() >= pages as usize {
                let start_page = free.start;
                if free.end > start_page + pages {
                    self.free[index] = (start_page + pages)..free.end;
                } else {
                    self.free.remove(index);
                }
                self.reuses += 1;
                self.capacity_pages = self.capacity_pages.max(self.next_page);
                return ArenaBlock { start_page, pages };
            }
        }
        let start_page = self.next_page;
        self.next_page += pages;
        self.growths += 1;
        self.capacity_pages = self.capacity_pages.max(self.next_page);
        ArenaBlock { start_page, pages }
    }

    fn release(&mut self, block: ArenaBlock) {
        let start_page = block.start_page;
        let end_page = block.start_page + block.pages;
        let mut insert_at = 0usize;
        while insert_at < self.free.len() && self.free[insert_at].start < start_page {
            insert_at += 1;
        }
        self.free.insert(insert_at, start_page..end_page);
        let mut index = 0usize;
        while index + 1 < self.free.len() {
            if self.free[index].end == self.free[index + 1].start {
                let next = self.free.remove(index + 1);
                self.free[index].end = next.end;
            } else {
                index += 1;
            }
        }
    }

    fn clear(&mut self) {
        self.free.clear();
        self.next_page = 0;
        self.capacity_pages = 0;
    }

    fn capacity_bytes(&self) -> u32 {
        self.capacity_pages
            .saturating_mul(GEOMETRY_ARENA_PAGE_BYTES)
    }
}

struct ArenaState {
    snapshot: Arc<GeometrySnapshot>,
    vertex: ArenaBlock,
    vertex_capacity: u32,
    index: ArenaBlock,
    index_capacity: u32,
}

pub(crate) struct GeometryArenaPlanner {
    vertex: PageAllocator,
    index: PageAllocator,
    states: ahash::HashMap<GeometryId, ArenaState>,
    best: ahash::HashMap<GeometryId, usize>,
    allocations: u64,
    releases: u64,
    reallocations: u64,
}

impl Default for GeometryArenaPlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl GeometryArenaPlanner {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            vertex: PageAllocator::default(),
            index: PageAllocator::default(),
            states: ahash::HashMap::default(),
            best: ahash::HashMap::default(),
            allocations: 0,
            releases: 0,
            reallocations: 0,
        }
    }

    pub(crate) fn plan(&mut self, geometry_table: &[GeometryDrawGpu]) -> GeometryArenaPlan {
        self.best.clear();
        for (index, draw) in geometry_table.iter().enumerate() {
            match self.best.get(&draw.id) {
                Some(existing)
                    if draw.snapshot.revision()
                        <= geometry_table[*existing].snapshot.revision() => {}
                _ => {
                    self.best.insert(draw.id, index);
                }
            }
        }
        let removed: SmallVec<[GeometryId; 8]> = self
            .states
            .keys()
            .copied()
            .filter(|id| !self.best.contains_key(id))
            .collect();
        for id in removed {
            if let Some(state) = self.states.remove(&id) {
                self.vertex.release(state.vertex);
                self.index.release(state.index);
                self.releases += 1;
            }
        }
        let ids: SmallVec<[GeometryId; 8]> = self.best.keys().copied().collect();
        let mut plan = GeometryArenaPlan {
            vertex_capacity: self.vertex.capacity_bytes(),
            index_capacity: self.index.capacity_bytes(),
            ..GeometryArenaPlan::default()
        };
        for id in ids {
            let index = self.best[&id];
            let snapshot = Arc::clone(&geometry_table[index].snapshot);
            self.plan_one(id, snapshot, &mut plan);
        }
        plan.vertex_capacity = self.vertex.capacity_bytes();
        plan.index_capacity = self.index.capacity_bytes();
        plan
    }

    fn plan_one(
        &mut self,
        id: GeometryId,
        snapshot: Arc<GeometrySnapshot>,
        plan: &mut GeometryArenaPlan,
    ) {
        let vertex_pages = snapshot.vertex_pages().len() as u32;
        let index_pages = snapshot.index_pages().len() as u32;
        if let Some(state) = self.states.get_mut(&id) {
            let vertex_capacity = aligned_pages(snapshot.vertex_len());
            let index_capacity = aligned_pages(snapshot.index_len());
            let reallocate =
                vertex_capacity > state.vertex_capacity || index_capacity > state.index_capacity;
            if reallocate {
                self.reallocations += 1;
                let old_vertex = state.vertex;
                let old_index = state.index;
                self.vertex.release(old_vertex);
                self.index.release(old_index);
                let vertex = self
                    .vertex
                    .allocate(vertex_capacity / GEOMETRY_ARENA_PAGE_BYTES);
                let index = self
                    .index
                    .allocate(index_capacity / GEOMETRY_ARENA_PAGE_BYTES);
                state.vertex = vertex;
                state.vertex_capacity = vertex_capacity;
                state.index = index;
                state.index_capacity = index_capacity;
                state.snapshot = Arc::clone(&snapshot);
                plan.placements.push(placement(id, &snapshot, state));
                Self::upload_all(&snapshot, state, plan);
                return;
            }
            let revision_changed = snapshot.revision() > state.snapshot.revision();
            if revision_changed {
                Self::upload_changed(&snapshot, &state.snapshot, state, plan);
                state.snapshot = Arc::clone(&snapshot);
            }
            plan.placements.push(placement(id, &snapshot, state));
            return;
        }
        let vertex_capacity = aligned_pages(snapshot.vertex_len());
        let index_capacity = aligned_pages(snapshot.index_len());
        let vertex = self.vertex.allocate(vertex_pages);
        let index = self.index.allocate(index_pages);
        self.allocations += 1;
        let state = ArenaState {
            snapshot: Arc::clone(&snapshot),
            vertex,
            vertex_capacity,
            index,
            index_capacity,
        };
        plan.placements.push(placement(id, &snapshot, &state));
        Self::upload_all(&snapshot, &state, plan);
        self.states.insert(id, state);
    }

    fn upload_all(snapshot: &GeometrySnapshot, state: &ArenaState, plan: &mut GeometryArenaPlan) {
        for (page, bytes) in snapshot.vertex_pages().iter().enumerate() {
            plan.vertex_uploads.push(GeometryPageUpload {
                offset: state.vertex.start_page * GEOMETRY_ARENA_PAGE_BYTES
                    + page as u32 * GEOMETRY_ARENA_PAGE_BYTES,
                bytes: Bytes::clone(bytes),
            });
        }
        for (page, bytes) in snapshot.index_pages().iter().enumerate() {
            plan.index_uploads.push(GeometryPageUpload {
                offset: state.index.start_page * GEOMETRY_ARENA_PAGE_BYTES
                    + page as u32 * GEOMETRY_ARENA_PAGE_BYTES,
                bytes: Bytes::clone(bytes),
            });
        }
    }

    fn upload_changed(
        snapshot: &GeometrySnapshot,
        old: &GeometrySnapshot,
        state: &ArenaState,
        plan: &mut GeometryArenaPlan,
    ) {
        for (page, bytes) in snapshot.vertex_pages().iter().enumerate() {
            let changed = old
                .vertex_pages()
                .get(page)
                .is_none_or(|previous| !same_page(previous, bytes));
            if changed {
                plan.vertex_uploads.push(GeometryPageUpload {
                    offset: state.vertex.start_page * GEOMETRY_ARENA_PAGE_BYTES
                        + page as u32 * GEOMETRY_ARENA_PAGE_BYTES,
                    bytes: Bytes::clone(bytes),
                });
            }
        }
        for (page, bytes) in snapshot.index_pages().iter().enumerate() {
            let changed = old
                .index_pages()
                .get(page)
                .is_none_or(|previous| !same_page(previous, bytes));
            if changed {
                plan.index_uploads.push(GeometryPageUpload {
                    offset: state.index.start_page * GEOMETRY_ARENA_PAGE_BYTES
                        + page as u32 * GEOMETRY_ARENA_PAGE_BYTES,
                    bytes: Bytes::clone(bytes),
                });
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        self.states.clear();
        self.best.clear();
        self.vertex.clear();
        self.index.clear();
        self.allocations = 0;
        self.releases = 0;
        self.reallocations = 0;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn stats(&self) -> GeometryArenaStats {
        GeometryArenaStats {
            allocations: self.allocations,
            releases: self.releases,
            reallocations: self.reallocations,
            vertex_pages: self.vertex.capacity_pages,
            index_pages: self.index.capacity_pages,
            live_geometries: self.states.len(),
        }
    }

    #[cfg(test)]
    fn allocator_debug(&self) -> (u64, u64) {
        (self.vertex.growths, self.vertex.reuses)
    }
}

fn placement(id: GeometryId, snapshot: &GeometrySnapshot, state: &ArenaState) -> GeometryPlacement {
    GeometryPlacement {
        id,
        generation: id.generation(),
        vertex_offset: state.vertex.start_page * GEOMETRY_ARENA_PAGE_BYTES,
        vertex_len: snapshot.vertex_len(),
        vertex_stride: snapshot.vertex_stride(),
        index_offset: state.index.start_page * GEOMETRY_ARENA_PAGE_BYTES,
        index_len: snapshot.index_len(),
        index_type: snapshot.index_type(),
        topology: snapshot.topology(),
        pipeline: snapshot.pipeline(),
    }
}

fn aligned_pages(len: u32) -> u32 {
    len.max(1).div_ceil(GEOMETRY_ARENA_ALIGN_BYTES) * GEOMETRY_ARENA_ALIGN_BYTES
}

fn same_page(a: &Bytes, b: &Bytes) -> bool {
    a.len() == b.len() && (a.is_empty() || a.as_ptr() == b.as_ptr())
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagingLayout {
    pub total_bytes: usize,
    pub offsets: Vec<usize>,
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(crate) const STAGING_ALIGN: usize = 512;

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
pub(crate) fn staging_layout(page_lens: impl IntoIterator<Item = usize>) -> StagingLayout {
    let mut total_bytes = 0usize;
    let mut offsets = Vec::new();
    for len in page_lens {
        offsets.push(total_bytes);
        total_bytes += aligned_page_len(len);
    }
    StagingLayout {
        total_bytes,
        offsets,
    }
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
impl StagingLayout {
    #[must_use]
    pub(crate) fn fits(&self, page: usize, len: usize) -> bool {
        self.offsets
            .get(page)
            .is_some_and(|offset| offset + len <= self.total_bytes)
    }
}

#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn aligned_page_len(len: usize) -> usize {
    len.div_ceil(STAGING_ALIGN) * STAGING_ALIGN
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bytes::Bytes;

    use super::{GEOMETRY_ARENA_PAGE_BYTES, GeometryArenaPlanner, STAGING_ALIGN, staging_layout};
    use crate::{
        math::{LogicalRect, Transform, px},
        paint::{
            geometry::{GeometryDesc, GeometryId, GeometryPipeline, IndexType, Topology},
            geometry_store::GeometryStore,
            instance::GeometryDrawGpu,
        },
    };

    fn fixture(triangles: u32, stride: u32) -> (GeometryStore, GeometryId) {
        let vertex_len = triangles as usize * 3 * stride as usize;
        let index_len = triangles as usize * 6;
        let mut vertices = vec![0u8; vertex_len];
        let mut indices = Vec::with_capacity(index_len);
        for triangle in 0..triangles {
            let base = (triangle * 3) as u16;
            for index in [base, base + 1, base + 2] {
                indices.extend_from_slice(&index.to_ne_bytes());
            }
            for offset in 0..3 {
                let at = (triangle as usize * 3 + offset) * stride as usize;
                vertices[at..at + 4].copy_from_slice(&((triangle % 64) as f32).to_ne_bytes());
                vertices[at + 4..at + 8]
                    .copy_from_slice(&((triangle / 64) as f32 + offset as f32).to_ne_bytes());
                vertices[at + 8..at + 12].copy_from_slice(&(-1.0f32).to_ne_bytes());
            }
        }
        let mut store = GeometryStore::new();
        let id = store
            .insert(GeometryDesc {
                vertex_bytes: Bytes::from(vertices),
                index_bytes: Bytes::from(indices),
                vertex_stride: stride,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(64.0), px(100.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册几何");
        (store, id)
    }

    fn draw(
        id: GeometryId,
        snapshot: Arc<crate::paint::geometry::GeometrySnapshot>,
    ) -> GeometryDrawGpu {
        let range = 0..snapshot.index_count();
        GeometryDrawGpu {
            id,
            range,
            transform: Transform::IDENTITY,
            color: [1.0; 4],
            snapshot,
        }
    }

    #[test]
    fn first_plan_places_geometry_in_shared_arena_and_uploads_every_page() {
        let (store, id) = fixture(1, 12);
        let snapshot = store.snapshot_arc(id).expect("快照");
        let mut planner = GeometryArenaPlanner::new();
        let plan = planner.plan(&[draw(id, Arc::clone(&snapshot))]);
        assert_eq!(plan.placements.len(), 1);
        assert_eq!(plan.vertex_capacity, GEOMETRY_ARENA_PAGE_BYTES);
        assert_eq!(plan.index_capacity, GEOMETRY_ARENA_PAGE_BYTES);
        assert_eq!(plan.vertex_uploads.len(), 1);
        assert_eq!(plan.index_uploads.len(), 1);
        assert_eq!(plan.vertex_uploads[0].offset, 0);
        assert_eq!(plan.index_uploads[0].offset, 0);
        assert_eq!(
            plan.uploaded_bytes(),
            snapshot.vertex_len() as usize + snapshot.index_len() as usize
        );
        let placement = &plan.placements[0];
        assert_eq!(placement.vertex_offset, 0);
        assert_eq!(placement.index_offset, 0);
        assert_eq!(placement.index_count(), 3);
        assert_eq!(planner.stats().allocations, 1);
        assert_eq!(planner.stats().live_geometries, 1);

        let plan = planner.plan(&[draw(id, snapshot)]);
        assert!(plan.vertex_uploads.is_empty(), "同版本不得重复上传");
        assert!(plan.index_uploads.is_empty());
    }

    #[test]
    fn two_geometries_share_one_arena_and_grow_together() {
        let (mut store, first) = fixture(1, 12);
        let second = store
            .insert(GeometryDesc {
                vertex_bytes: Bytes::from(vec![0u8; 36]),
                index_bytes: Bytes::from(vec![0u8; 6]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("第二份");
        let first_snapshot = store.snapshot_arc(first).expect("快照");
        let second_snapshot = store.snapshot_arc(second).expect("快照");
        let mut planner = GeometryArenaPlanner::new();
        let plan = planner.plan(&[
            draw(first, Arc::clone(&first_snapshot)),
            draw(second, Arc::clone(&second_snapshot)),
        ]);
        assert_eq!(plan.placements.len(), 2);
        assert_eq!(plan.vertex_uploads.len(), 2);
        assert_eq!(plan.vertex_capacity, GEOMETRY_ARENA_PAGE_BYTES * 2);
        assert_eq!(plan.placements[0].vertex_offset, 0);
        assert_eq!(
            plan.placements[1].vertex_offset, GEOMETRY_ARENA_PAGE_BYTES,
            "两份几何共享同一 buffer 的不同页"
        );
        assert_ne!(plan.vertex_uploads[0].offset, plan.vertex_uploads[1].offset);
    }

    #[test]
    fn changed_page_uploads_absolute_arena_offsets() {
        let (mut store, id) = fixture(2, 12);
        let snapshot = store.snapshot_arc(id).expect("快照");
        let mut planner = GeometryArenaPlanner::new();
        let plan = planner.plan(&[draw(id, Arc::clone(&snapshot))]);
        assert_eq!(plan.vertex_uploads.len(), 1);
        let base = plan.vertex_uploads[0].offset;
        store.update_vertices(id, 0..12, &[7u8; 12]).expect("更新");
        let updated = store.snapshot_arc(id).expect("新快照");
        let plan = planner.plan(&[draw(id, updated)]);
        assert_eq!(plan.vertex_uploads.len(), 1, "只上传改动页");
        assert_eq!(plan.vertex_uploads[0].offset, base);
        assert_eq!(plan.vertex_uploads[0].bytes.len(), 72);
        assert!(plan.index_uploads.is_empty());
    }

    #[test]
    fn growth_moves_geometry_and_uploads_full_range() {
        let (mut store, id) = fixture(1, 12);
        let snapshot = store.snapshot_arc(id).expect("快照");
        let mut planner = GeometryArenaPlanner::new();
        planner.plan(&[draw(id, Arc::clone(&snapshot))]);
        let snapshot = store.snapshot_arc(id).expect("快照");
        let vertex_at = snapshot.vertex_len();
        let big = vec![0u8; 8196];
        store
            .update_vertices(id, vertex_at..vertex_at + big.len() as u32, &big)
            .expect("增长");
        let grown = store.snapshot_arc(id).expect("快照");
        let plan = planner.plan(&[draw(id, grown)]);
        assert_eq!(plan.vertex_uploads.len(), 3);
        assert_eq!(planner.stats().reallocations, 1);
        assert!(plan.vertex_capacity >= GEOMETRY_ARENA_PAGE_BYTES * 3);
    }

    #[test]
    fn released_geometry_returns_its_pages_to_the_shared_arena() {
        let (mut store, first) = fixture(1, 12);
        let second = store
            .insert(GeometryDesc {
                vertex_bytes: Bytes::from(vec![1u8; 36]),
                index_bytes: Bytes::from(vec![2u8; 6]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("第二份");
        let first_snapshot = store.snapshot_arc(first).expect("快照");
        let second_snapshot = store.snapshot_arc(second).expect("快照");
        let mut planner = GeometryArenaPlanner::new();
        planner.plan(&[
            draw(first, Arc::clone(&first_snapshot)),
            draw(second, Arc::clone(&second_snapshot)),
        ]);
        let plan = planner.plan(&[draw(second, Arc::clone(&second_snapshot))]);
        assert_eq!(plan.placements.len(), 1);
        assert_eq!(planner.stats().releases, 1);
        let (_, reuses) = planner.allocator_debug();
        let plan = planner.plan(&[draw(first, first_snapshot)]);
        assert!(plan.vertex_uploads.len() == 1);
        assert_eq!(planner.allocator_debug().1, reuses + 1, "释放的页必须复用");
    }

    #[test]
    fn many_geometries_share_one_arena_and_one_buffer_growth() {
        let mut store = GeometryStore::new();
        let mut ids = Vec::new();
        for _ in 0..64 {
            ids.push(
                store
                    .insert(GeometryDesc {
                        vertex_bytes: Bytes::from(vec![0u8; 36]),
                        index_bytes: Bytes::from(vec![0u8; 6]),
                        vertex_stride: 12,
                        index_type: IndexType::U16,
                        topology: Topology::TriangleList,
                        bounds: LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
                        pipeline: GeometryPipeline::Ui,
                    })
                    .expect("geometry"),
            );
        }
        let draws: Vec<_> = ids
            .iter()
            .map(|id| draw(*id, store.snapshot_arc(*id).expect("snapshot")))
            .collect();
        let mut planner = GeometryArenaPlanner::new();
        let plan = planner.plan(&draws);
        assert_eq!(plan.placements.len(), 64);
        assert_eq!(plan.vertex_capacity, 64 * GEOMETRY_ARENA_PAGE_BYTES);
        assert_eq!(plan.index_capacity, 64 * GEOMETRY_ARENA_PAGE_BYTES);
        assert_eq!(plan.vertex_uploads.len(), 64);
        assert_eq!(plan.uploaded_bytes(), 64 * (36 + 6));
        assert_eq!(planner.stats().allocations, 64);
        let next = planner.plan(&draws);
        assert!(next.vertex_uploads.is_empty(), "复用 arena 后不得重复上传");
        assert_eq!(next.vertex_capacity, plan.vertex_capacity);
    }

    #[test]
    fn empty_table_releases_everything_without_uploads() {
        let (store, id) = fixture(1, 12);
        let snapshot = store.snapshot_arc(id).expect("快照");
        let mut planner = GeometryArenaPlanner::new();
        planner.plan(&[draw(id, snapshot)]);
        let plan = planner.plan(&[]);
        assert!(plan.is_empty());
        assert_eq!(planner.stats().live_geometries, 0);
        planner.reset();
        assert_eq!(planner.stats().allocations, 0);
    }

    #[test]
    fn duplicate_id_uses_the_newest_snapshot_once() {
        let (mut store, id) = fixture(1, 12);
        let old = store.snapshot_arc(id).expect("旧快照");
        let mut planner = GeometryArenaPlanner::new();
        planner.plan(&[draw(id, Arc::clone(&old))]);
        store.update_vertices(id, 0..12, &[3u8; 12]).expect("更新");
        let new = store.snapshot_arc(id).expect("新快照");
        let plan = planner.plan(&[draw(id, old), draw(id, Arc::clone(&new))]);
        assert_eq!(plan.placements.len(), 1);
        assert_eq!(plan.vertex_uploads.len(), 1);
    }

    #[test]
    fn staging_layout_fits_unaligned_pages_across_plan_boundaries() {
        let layout = staging_layout([36, 6]);
        assert_eq!(layout.total_bytes, 1024);
        assert_eq!(layout.offsets, vec![0, 512]);
        assert!(layout.fits(0, 36));
        assert!(layout.fits(1, 6));
        assert!(layout.total_bytes >= 512 + 6);
        assert!(!layout.fits(1, 513));
    }

    #[test]
    fn staging_layout_single_unaligned_page() {
        let layout = staging_layout([36]);
        assert_eq!(layout.total_bytes, STAGING_ALIGN);
        assert_eq!(layout.offsets, vec![0]);
        assert!(layout.fits(0, 36));
    }

    #[test]
    fn staging_layout_mixed_pages_respect_offset_and_length() {
        let layout = staging_layout([4096, 768, 744]);
        assert_eq!(layout.offsets, vec![0, 4096, 5120]);
        assert_eq!(layout.total_bytes, 4096 + 1024 + 1024);
        for (page, len) in [4096, 768, 744].into_iter().enumerate() {
            assert!(layout.fits(page, len));
            assert_eq!(layout.offsets[page] % STAGING_ALIGN, 0);
        }
        assert!(staging_layout(Vec::<usize>::new()).offsets.is_empty());
    }
}
