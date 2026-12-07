use super::raster::{FontKey, GlyphRasterizer};
#[cfg(feature = "perf-probe")]
use crate::render::atlas::texel_bytes;
use crate::{
    error::EngineError,
    math::DevicePx,
    paint::atlas::{AtlasKind, AtlasTile, MAX_GLYPH_PAGES},
    render::{
        Allocation, AtlasAllocator,
        atlas::{ATLAS_PAGE_STEPS, MAX_ATLAS_PAGE, MIN_ATLAS_PAGE},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GlyphKey {
    font: FontKey,
    glyph: u32,
    ppem_q: u32,
    subpixel_x: u8,
    variation: u64,
    hinting: bool,
}

pub(crate) const PPEM_KEY_QUANTIZATION: f32 = 64.0;

fn ppem_key(ppem: f32) -> u32 {
    (ppem * PPEM_KEY_QUANTIZATION).round() as u32
}

struct GlyphRecord {
    tile: AtlasTile,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    origin: (u32, u32),
    data: Box<[u8]>,
    color_monochrome: bool,
    last_used_pass: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GlyphTile {
    pub tile: AtlasTile,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub color_monochrome: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GlyphAtlasStats {
    pub hits: usize,
    pub misses: usize,
    pub rasters: usize,
    pub rebuilds: usize,
    pub evictions: usize,
    pub skipped: usize,
    pub skipped_color: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(any(test, feature = "perf-probe"))]
pub(crate) struct GlyphFrameStats {
    pub rasters: usize,
    pub misses: usize,
    pub evictions: usize,
    pub page_opens: usize,
    pub epoch_bumps: usize,
    pub fanout: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GlyphRequest<'a> {
    pub font: &'a parley::FontData,
    pub glyph: u32,
    pub ppem: f32,
    pub subpixel_x: u8,
    pub variation: &'a crate::text::raster::GlyphVariation,
    pub hinting: bool,
}

impl GlyphRequest<'_> {
    fn key(&self, font_epoch: u32) -> GlyphKey {
        GlyphKey {
            font: FontKey::of(self.font, font_epoch),
            glyph: self.glyph,
            ppem_q: ppem_key(self.ppem),
            subpixel_x: self.subpixel_x,
            variation: crate::text::raster::GlyphVariation::hash(self.variation),
            hinting: self.hinting,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum GlyphLookup {
    Hit(GlyphTile),
    Raster,
    Missing,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RasterBudget {
    remaining: usize,
}

impl RasterBudget {
    pub(crate) const fn unlimited() -> Self {
        Self {
            remaining: usize::MAX,
        }
    }

    pub(crate) const STEADY_GLYPHS: usize = 64;
    pub(crate) const FIRST_FRAME_GLYPHS: usize = 2000;
    pub(crate) const DPR_SWITCH_FRAMES: usize = 5;

    pub(crate) const fn steady() -> Self {
        Self {
            remaining: Self::STEADY_GLYPHS,
        }
    }

    pub(crate) const fn first_frame() -> Self {
        Self {
            remaining: Self::FIRST_FRAME_GLYPHS,
        }
    }

    #[cfg(test)]
    pub(crate) const fn with_limit(limit: usize) -> Self {
        Self { remaining: limit }
    }

    pub(crate) fn take(&mut self, requested: usize) -> usize {
        let granted = requested.min(self.remaining);
        self.remaining -= granted;
        granted
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RasterFillReport {
    pub requested: usize,
    pub filled: usize,
    pub deferred: usize,
    pub failed: usize,
}

pub(crate) const ATLAS_FULL_ESCALATION_FRAMES: u32 = 3;

#[cfg(feature = "perf-probe")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GlyphAtlasSnapshot {
    pub glyph_page: (u32, u32),
    pub glyph_capacity_bytes: usize,
    pub glyph_used_bytes: usize,
    pub glyph_tiles: usize,
    pub glyph_generation: u32,
    pub total_rasters: usize,
    pub total_evictions: usize,
    pub color_page: (u32, u32),
    pub color_capacity_bytes: usize,
    pub color_used_bytes: usize,
    pub color_tiles: usize,
    pub color_generation: u32,
    pub page_count: u32,
    pub color_page_count: u32,
    pub atlas_epoch: u32,
    pub color_atlas_epoch: u32,
    pub page_epoch: u32,
    pub total_misses: usize,
    pub total_page_opens: usize,
    pub total_epoch_bumps: usize,
    pub total_fanout: usize,
    pub sample: GlyphFrameStats,
}

#[derive(Clone, Copy, Debug, Default)]
#[cfg(any(test, feature = "perf-probe"))]
struct GlyphTotals {
    rasters: usize,
    misses: usize,
    evictions: usize,
    page_opens: usize,
    epoch_bumps: usize,
    fanout: usize,
}

struct GlyphPage {
    allocator: AtlasAllocator,
    page_epoch: u32,
    last_used_pass: u32,
    last_used_frame: u64,
    content_epoch: u64,
    ppem_q: u32,
    fresh: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceAtlasPage {
    pub handle: GlyphPageRef,
    pub extent: u32,
    pub content_epoch: u64,
    pub last_used_frame: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AtlasFrameBoundaryPlan {
    pub frame: u64,
    pub demand: bool,
    pub over_watermark: bool,
    pub candidates: Vec<GlyphPageRef>,
    pub evicted: Option<GlyphPageRef>,
}

pub(crate) const ATLAS_BOUNDARY_RECORD_WATERMARK: usize = 4096;

pub(crate) const ATLAS_EVICTION_MIN_AGE_FRAMES: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GlyphPageRef {
    pub atlas: AtlasKind,
    pub page: u16,
    pub epoch: u32,
}

pub(crate) struct GlyphAtlasPages {
    records: ahash::HashMap<GlyphKey, GlyphRecord>,
    missing: ahash::HashSet<GlyphKey>,
    mono: Vec<GlyphPage>,
    color: Vec<GlyphPage>,
    mono_extent: u32,
    color_extent: u32,
    max_pages: u16,
    growth_blocked: bool,
    color_records: usize,
    pass: u32,
    atlas_epoch: u32,
    color_atlas_epoch: u32,
    page_epoch_seq: u32,
    epoch_bumps: u32,
    frame_serial: u64,
    next_content_epoch: u64,
    demand: bool,
    stats: GlyphAtlasStats,
    consecutive_soft_fail_passes: u32,
    consecutive_color_soft_fail_passes: u32,
    #[cfg(any(test, feature = "perf-probe"))]
    frame: GlyphFrameStats,
    #[cfg(any(test, feature = "perf-probe"))]
    totals: GlyphTotals,
    #[cfg(feature = "perf-probe")]
    sampled: GlyphTotals,
}

impl GlyphAtlasPages {
    pub(crate) fn new() -> Self {
        Self::from_extent(MIN_ATLAS_PAGE, MAX_GLYPH_PAGES)
    }

    fn from_extent(extent: u32, max_pages: u16) -> Self {
        debug_assert!(extent > 0 && max_pages > 0);
        Self {
            records: ahash::HashMap::default(),
            missing: ahash::HashSet::default(),
            mono: Vec::new(),
            color: Vec::new(),
            mono_extent: extent,
            color_extent: extent,
            max_pages,
            growth_blocked: false,
            color_records: 0,
            pass: 0,
            atlas_epoch: 0,
            color_atlas_epoch: 0,
            page_epoch_seq: 0,
            epoch_bumps: 0,
            frame_serial: 0,
            next_content_epoch: 1,
            demand: false,
            stats: GlyphAtlasStats::default(),
            consecutive_soft_fail_passes: 0,
            consecutive_color_soft_fail_passes: 0,
            #[cfg(any(test, feature = "perf-probe"))]
            frame: GlyphFrameStats::default(),
            #[cfg(any(test, feature = "perf-probe"))]
            totals: GlyphTotals::default(),
            #[cfg(feature = "perf-probe")]
            sampled: GlyphTotals::default(),
        }
    }

    pub(crate) fn begin_pass(&mut self) {
        self.pass = self.pass.wrapping_add(1);
    }

    pub(crate) fn begin_next_frame(&mut self) -> u64 {
        self.frame_serial = self.frame_serial.wrapping_add(1);
        self.frame_serial
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn frame_serial(&self) -> u64 {
        self.frame_serial
    }

    #[cfg(test)]
    pub(crate) fn open_page_for_test(&mut self, kind: AtlasKind, ppem_q: u32) {
        self.open_page(kind, ppem_q);
    }

    #[cfg(test)]
    pub(crate) fn request_eviction_for_test(&mut self) {
        self.demand = true;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn demand_pending_for_test(&self) -> bool {
        self.demand
    }

    #[must_use]
    pub(crate) fn device_page(&self, kind: AtlasKind, page: u16) -> Option<DeviceAtlasPage> {
        let slot = self.page_slots(kind).get(usize::from(page))?;
        Some(DeviceAtlasPage {
            handle: GlyphPageRef {
                atlas: kind,
                page,
                epoch: slot.page_epoch,
            },
            extent: self.extent(kind),
            content_epoch: slot.content_epoch,
            last_used_frame: slot.last_used_frame,
        })
    }

    #[must_use]
    pub(crate) fn protected_pages(
        &self,
        keys: &ahash::HashSet<crate::paint::atlas::AtlasPageKey>,
    ) -> ahash::HashSet<(AtlasKind, u16)> {
        keys.iter().map(|key| (key.kind(), key.page())).collect()
    }

    #[must_use]
    pub(crate) fn frame_boundary_candidates(
        &self,
        protected: &ahash::HashSet<(AtlasKind, u16)>,
    ) -> Vec<GlyphPageRef> {
        let mut candidates: Vec<(u64, GlyphPageRef)> = self
            .mono
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                (slot.last_used_frame + ATLAS_EVICTION_MIN_AGE_FRAMES <= self.frame_serial)
                    .then_some((
                        slot.last_used_frame,
                        GlyphPageRef {
                            atlas: AtlasKind::Glyph,
                            page: u16::try_from(index).unwrap_or(u16::MAX),
                            epoch: slot.page_epoch,
                        },
                    ))
            })
            .chain(self.color.iter().enumerate().filter_map(|(index, slot)| {
                (slot.last_used_frame + ATLAS_EVICTION_MIN_AGE_FRAMES <= self.frame_serial)
                    .then_some((
                        slot.last_used_frame,
                        GlyphPageRef {
                            atlas: AtlasKind::ColorGlyph,
                            page: u16::try_from(index).unwrap_or(u16::MAX),
                            epoch: slot.page_epoch,
                        },
                    ))
            }))
            .filter(|(_, page)| !protected.contains(&(page.atlas, page.page)))
            .collect();
        candidates.sort_unstable_by_key(|(last_used, _)| *last_used);
        candidates.into_iter().map(|(_, page)| page).collect()
    }

    pub(crate) fn plan_frame_boundary(
        &mut self,
        protected: &ahash::HashSet<(AtlasKind, u16)>,
    ) -> AtlasFrameBoundaryPlan {
        let demand = core::mem::take(&mut self.demand);
        let over_watermark = self.records.len() > ATLAS_BOUNDARY_RECORD_WATERMARK;
        let candidates = if demand || over_watermark {
            self.frame_boundary_candidates(protected)
        } else {
            Vec::new()
        };
        AtlasFrameBoundaryPlan {
            frame: self.frame_serial,
            demand,
            over_watermark,
            candidates,
            evicted: None,
        }
    }

    pub(crate) fn apply_frame_boundary(&mut self, plan: &mut AtlasFrameBoundaryPlan) {
        if plan.evicted.is_some() {
            return;
        }
        let Some(page) = plan.candidates.first().copied() else {
            return;
        };
        if self.evict_page(page.atlas, page.page) {
            plan.evicted = Some(page);
        }
    }

    fn touch_page(&mut self, kind: AtlasKind, page: u16) {
        let frame_serial = self.frame_serial;
        if let Some(slot) = self.pages(kind).get_mut(usize::from(page)) {
            slot.last_used_frame = frame_serial;
        }
    }

    pub(crate) fn atlas_epoch(&self) -> u32 {
        self.atlas_epoch
    }

    pub(crate) fn color_atlas_epoch(&self) -> u32 {
        self.color_atlas_epoch
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) fn epoch_bumps(&self) -> u32 {
        self.epoch_bumps
    }

    pub(crate) fn page_count(&self) -> u16 {
        u16::try_from(self.mono.len()).unwrap_or(u16::MAX)
    }

    pub(crate) fn color_page_count(&self) -> u16 {
        u16::try_from(self.color.len()).unwrap_or(u16::MAX)
    }

    pub(crate) fn page_extent(&self) -> u32 {
        self.mono_extent
    }

    pub(crate) fn color_page_extent(&self) -> u32 {
        self.color_extent
    }

    pub(crate) fn page_epoch_of(&self, atlas: AtlasKind, page: u16) -> Option<u32> {
        let pages = if atlas == AtlasKind::ColorGlyph {
            &self.color
        } else {
            &self.mono
        };
        pages.get(usize::from(page)).map(|slot| slot.page_epoch)
    }

    pub(crate) fn pages_live(&self, pages: &[GlyphPageRef]) -> bool {
        pages.iter().all(|reference| {
            self.page_epoch_of(reference.atlas, reference.page) == Some(reference.epoch)
        })
    }

    #[cfg(test)]
    pub(crate) fn take_page_dirty(&mut self, page: u16) -> Option<crate::render::DirtyRects> {
        let slot = self.mono.get_mut(usize::from(page))?;
        let fresh = core::mem::take(&mut slot.fresh);
        let mut rects = slot.allocator.take_dirty_rects();
        if fresh {
            rects = crate::render::DirtyRects::full();
        }
        Some(rects)
    }

    #[cfg(test)]
    pub(crate) fn take_color_page_dirty(&mut self, page: u16) -> Option<crate::render::DirtyRects> {
        let slot = self.color.get_mut(usize::from(page))?;
        let fresh = core::mem::take(&mut slot.fresh);
        let mut rects = slot.allocator.take_dirty_rects();
        if fresh {
            rects = crate::render::DirtyRects::full();
        }
        Some(rects)
    }

    pub(crate) fn write_page(&self, page: u16, buffer: &mut [u8], width: u32) {
        for record in self
            .records
            .values()
            .filter(|record| record.tile.atlas == AtlasKind::Glyph && record.tile.page == page)
        {
            write_record_rows(buffer, width, record, 0, record.height, 1);
        }
    }

    pub(crate) fn write_color_page(&self, page: u16, buffer: &mut [u8], width: u32) {
        for record in self
            .records
            .values()
            .filter(|record| record.tile.atlas == AtlasKind::ColorGlyph && record.tile.page == page)
        {
            write_color_record_rows(buffer, width, record, -1, record.height as i32 + 1);
        }
    }

    pub(crate) fn dirty_span_count(&self) -> usize {
        self.mono
            .iter()
            .chain(self.color.iter())
            .map(|slot| slot.allocator.dirty_rect_count())
            .sum()
    }

    pub(crate) fn has_color_records(&self) -> bool {
        self.color_records > 0
    }

    pub(crate) fn clear(&mut self) {
        self.records.clear();
        self.missing.clear();
        self.color_records = 0;
        self.mono.clear();
        self.color.clear();
        self.bump_epoch(AtlasKind::Glyph);
        self.bump_epoch(AtlasKind::ColorGlyph);
    }

    pub(crate) fn note_soft_fail(
        &mut self,
        skipped: usize,
        skipped_color: usize,
    ) -> Result<(), EngineError> {
        let escalate = |counter: &mut u32, skipped: usize, kind: AtlasKind| {
            if skipped == 0 {
                *counter = 0;
                return Ok(());
            }
            *counter = counter.saturating_add(1);
            if *counter >= ATLAS_FULL_ESCALATION_FRAMES {
                *counter = 0;
                return Err(EngineError::AtlasExhausted { kind });
            }
            Ok(())
        };
        escalate(
            &mut self.consecutive_soft_fail_passes,
            skipped,
            AtlasKind::Glyph,
        )?;
        escalate(
            &mut self.consecutive_color_soft_fail_passes,
            skipped_color,
            AtlasKind::ColorGlyph,
        )
    }

    pub(crate) fn lookup(
        &mut self,
        raster: &GlyphRasterizer,
        request: GlyphRequest<'_>,
    ) -> Result<GlyphLookup, EngineError> {
        let key = request.key(raster.font_epoch());
        let pass = self.pass;
        let mut hit = None;
        let mut absent = false;
        {
            let Self {
                records,
                mono,
                color,
                ..
            } = self;
            match records.get_mut(&key) {
                Some(record) => {
                    let tile = glyph_tile(record);
                    if record.last_used_pass == pass {
                        hit = Some(tile);
                    } else {
                        let pages = if tile.tile.atlas == AtlasKind::ColorGlyph {
                            &*color
                        } else {
                            &*mono
                        };
                        let live = pages
                            .get(usize::from(tile.tile.page))
                            .is_some_and(|slot| slot.allocator.is_alive(&tile.tile));
                        if live {
                            record.last_used_pass = pass;
                            hit = Some(tile);
                        }
                    }
                }
                None => absent = true,
            }
        }
        if let Some(tile) = hit {
            self.touch_page(tile.tile.atlas, tile.tile.page);
            self.stats.hits += 1;
            return Ok(GlyphLookup::Hit(tile));
        }
        if absent && self.missing.contains(&key) {
            return Ok(GlyphLookup::Missing);
        }
        self.stats.misses += 1;
        #[cfg(any(test, feature = "perf-probe"))]
        {
            self.frame.misses += 1;
            self.totals.misses = self.totals.misses.saturating_add(1);
        }
        Ok(GlyphLookup::Raster)
    }

    pub(crate) fn fill(
        &mut self,
        raster: &mut GlyphRasterizer,
        request: GlyphRequest<'_>,
    ) -> Result<Option<GlyphTile>, EngineError> {
        let key = request.key(raster.font_epoch());
        if self.missing.contains(&key) {
            return Ok(None);
        }
        let hit = self.records.get(&key).map(glyph_tile);
        if let Some(tile) = hit
            && self.is_live(tile.tile)
        {
            let pass = self.pass;
            if let Some(found) = self.records.get_mut(&key) {
                found.last_used_pass = pass;
            }
            self.touch_page(tile.tile.atlas, tile.tile.page);
            self.stats.hits += 1;
            return Ok(Some(tile));
        }
        self.stats.misses += 1;
        #[cfg(any(test, feature = "perf-probe"))]
        {
            self.frame.misses += 1;
            self.totals.misses = self.totals.misses.saturating_add(1);
        }
        let Some(image) = raster.rasterize_with_hinting(
            request.font,
            request.glyph,
            request.ppem,
            request.subpixel_x,
            request.variation,
            request.hinting,
        ) else {
            self.missing.insert(key);
            return Ok(None);
        };
        let (width, height) = (image.placement.width, image.placement.height);
        let texel = if image.color { 4 } else { 1 };
        debug_assert_eq!(
            image.data.len() as u32,
            width * height * texel,
            "glyph raster payload must match {texel} texel bytes"
        );
        if width == 0 || height == 0 {
            self.missing.insert(key);
            return Ok(None);
        }
        self.stats.rasters += 1;
        #[cfg(any(test, feature = "perf-probe"))]
        {
            self.frame.rasters += 1;
            self.totals.rasters = self.totals.rasters.saturating_add(1);
        }
        let kind = if image.color {
            AtlasKind::ColorGlyph
        } else {
            AtlasKind::Glyph
        };
        let Some(allocation) = self.allocate(kind, (width, height), ppem_key(request.ppem)) else {
            self.demand = true;
            if image.color {
                self.stats.skipped_color += 1;
            } else {
                self.stats.skipped += 1;
            }
            return Ok(None);
        };
        debug_assert_eq!(allocation.tile.atlas, kind);
        debug_assert_eq!(allocation.content.width().value() as u32, width);
        debug_assert_eq!(allocation.content.height().value() as u32, height);
        debug_assert!(allocation.padded.width() >= allocation.content.width());
        if kind == AtlasKind::ColorGlyph {
            self.pages(kind)[usize::from(allocation.tile.page)]
                .allocator
                .mark_written(allocation.padded);
        }
        let record = GlyphRecord {
            tile: allocation.tile,
            left: image.placement.left,
            top: image.placement.top,
            width,
            height,
            origin: (
                allocation.content.x0.max(DevicePx::ZERO).value() as u32,
                allocation.content.y0.max(DevicePx::ZERO).value() as u32,
            ),
            data: image.data.into_boxed_slice(),
            color_monochrome: image.color_monochrome,
            last_used_pass: self.pass,
        };
        let tile = glyph_tile(&record);
        if record.tile.atlas == AtlasKind::ColorGlyph {
            self.color_records += 1;
        }
        self.records.insert(key, record);
        Ok(Some(tile))
    }

    fn allocate(
        &mut self,
        kind: AtlasKind,
        content: (u32, u32),
        ppem_q: u32,
    ) -> Option<Allocation> {
        if let Some(allocation) = self.try_allocate_on(kind, content, Some(ppem_q)) {
            return Some(allocation);
        }
        let needed = content.0.max(content.1).saturating_add(2);
        if needed > self.extent(kind) && self.grow_extent(kind) {
            if let Some(allocation) = self.try_allocate_on(kind, content, Some(ppem_q)) {
                return Some(allocation);
            }
            if let Some(allocation) = self.try_allocate_on(kind, content, None) {
                return Some(allocation);
            }
        }
        let may_open = needed <= self.extent(kind) && self.page_count_of(kind) < self.max_pages;
        if may_open && !self.has_page_for(kind, ppem_q) {
            self.open_page(kind, ppem_q);
            if let Some(allocation) = self.try_allocate_on(kind, content, Some(ppem_q)) {
                return Some(allocation);
            }
        }
        if let Some(allocation) = self.try_allocate_on(kind, content, None) {
            return Some(allocation);
        }
        if may_open {
            self.open_page(kind, ppem_q);
            if let Some(allocation) = self.try_allocate_on(kind, content, Some(ppem_q)) {
                return Some(allocation);
            }
            if let Some(allocation) = self.try_allocate_on(kind, content, None) {
                return Some(allocation);
            }
        }
        None
    }

    fn pages(&mut self, kind: AtlasKind) -> &mut Vec<GlyphPage> {
        if kind == AtlasKind::ColorGlyph {
            &mut self.color
        } else {
            &mut self.mono
        }
    }

    fn page_slots(&self, kind: AtlasKind) -> &[GlyphPage] {
        if kind == AtlasKind::ColorGlyph {
            &self.color
        } else {
            &self.mono
        }
    }

    fn has_page_for(&self, kind: AtlasKind, ppem_q: u32) -> bool {
        self.page_slots(kind)
            .iter()
            .any(|slot| slot.ppem_q == ppem_q)
    }

    fn extent(&self, kind: AtlasKind) -> u32 {
        if kind == AtlasKind::ColorGlyph {
            self.color_extent
        } else {
            self.mono_extent
        }
    }

    fn page_count_of(&self, kind: AtlasKind) -> u16 {
        if kind == AtlasKind::ColorGlyph {
            u16::try_from(self.color.len()).unwrap_or(u16::MAX)
        } else {
            u16::try_from(self.mono.len()).unwrap_or(u16::MAX)
        }
    }

    fn is_live(&self, tile: AtlasTile) -> bool {
        let pages = if tile.atlas == AtlasKind::ColorGlyph {
            &self.color
        } else {
            &self.mono
        };
        pages
            .get(usize::from(tile.page))
            .is_some_and(|slot| slot.allocator.is_alive(&tile))
    }

    fn bump_epoch(&mut self, kind: AtlasKind) {
        if kind == AtlasKind::ColorGlyph {
            self.color_atlas_epoch = self.color_atlas_epoch.wrapping_add(1);
        } else {
            self.atlas_epoch = self.atlas_epoch.wrapping_add(1);
        }
        self.epoch_bumps = self.epoch_bumps.wrapping_add(1);
        #[cfg(any(test, feature = "perf-probe"))]
        {
            self.totals.epoch_bumps = self.totals.epoch_bumps.saturating_add(1);
        }
    }

    fn open_page(&mut self, kind: AtlasKind, ppem_q: u32) {
        let extent = self.extent(kind);
        let page = u16::try_from(self.pages(kind).len()).unwrap_or(u16::MAX);
        let page_epoch = self.page_epoch_seq.wrapping_add(1);
        let pass = self.pass;
        let frame_serial = self.frame_serial;
        let content_epoch = self.next_content_epoch;
        self.next_content_epoch = self.next_content_epoch.wrapping_add(1);
        let mut allocator = AtlasAllocator::with_page(kind, (extent, extent));
        allocator.set_page_index(page);
        self.page_epoch_seq = page_epoch;
        self.pages(kind).push(GlyphPage {
            allocator,
            page_epoch,
            last_used_pass: pass,
            last_used_frame: frame_serial,
            content_epoch,
            ppem_q,
            fresh: true,
        });
        #[cfg(any(test, feature = "perf-probe"))]
        {
            self.totals.page_opens = self.totals.page_opens.saturating_add(1);
            self.frame.page_opens += 1;
        }
    }

    fn try_allocate_on(
        &mut self,
        kind: AtlasKind,
        content: (u32, u32),
        requested: Option<u32>,
    ) -> Option<Allocation> {
        let pass = self.pass;
        let frame_serial = self.frame_serial;
        let content_epoch = self.next_content_epoch;
        self.next_content_epoch = self.next_content_epoch.wrapping_add(1);
        let pages = self.pages(kind);
        for (index, slot) in pages.iter_mut().enumerate() {
            if let Some(ppem_q) = requested
                && slot.ppem_q != ppem_q
                && slot.ppem_q != 0
            {
                continue;
            }
            let Some(mut allocation) = slot.allocator.allocate(content) else {
                continue;
            };
            slot.last_used_pass = pass;
            slot.last_used_frame = frame_serial;
            slot.content_epoch = content_epoch;
            allocation.tile.page = u16::try_from(index).unwrap_or(u16::MAX);
            return Some(allocation);
        }
        None
    }

    fn next_extent(current: u32) -> Option<u32> {
        ATLAS_PAGE_STEPS
            .iter()
            .copied()
            .filter(|step| *step <= MAX_ATLAS_PAGE)
            .find(|step| *step > current)
    }

    fn rebuild_with_extent(&mut self, kind: AtlasKind, next: u32) {
        let tiles_move = next != self.extent(kind);
        if kind == AtlasKind::ColorGlyph {
            self.color_extent = next;
        } else {
            self.mono_extent = next;
        }
        self.bump_epoch(kind);
        self.stats.rebuilds += 1;
        if !tiles_move {
            let mut content_epoch = self.next_content_epoch;
            for slot in self.pages(kind) {
                slot.fresh = true;
                slot.content_epoch = content_epoch;
                content_epoch = content_epoch.wrapping_add(1);
            }
            self.next_content_epoch = content_epoch;
            return;
        }
        let evicted = self.evict_records(kind, None);
        self.record_evictions(evicted);
        self.pages(kind).clear();
        self.open_page(kind, 0);
    }

    pub(crate) fn grow_extent(&mut self, kind: AtlasKind) -> bool {
        if self.growth_blocked {
            return false;
        }
        let Some(next) = Self::next_extent(self.extent(kind)) else {
            return false;
        };
        self.rebuild_with_extent(kind, next);
        true
    }

    fn evict_records(&mut self, kind: AtlasKind, page: Option<u16>) -> usize {
        let before = self.records.len();
        let mut removed_color = 0usize;
        self.records.retain(|_, record| {
            if record.tile.atlas != kind {
                return true;
            }
            if page.is_none_or(|page| record.tile.page == page) {
                if kind == AtlasKind::ColorGlyph {
                    removed_color += 1;
                }
                return false;
            }
            true
        });
        self.color_records = self.color_records.saturating_sub(removed_color);
        before - self.records.len()
    }

    fn record_evictions(&mut self, evicted: usize) {
        if evicted == 0 {
            return;
        }
        self.stats.evictions += evicted;
        #[cfg(any(test, feature = "perf-probe"))]
        {
            self.frame.evictions += evicted;
            self.totals.evictions = self.totals.evictions.saturating_add(evicted);
        }
    }

    fn rebuild_page(&mut self, kind: AtlasKind, index: usize, ppem_q: u32) {
        let page = u16::try_from(index).unwrap_or(u16::MAX);
        let evicted = self.evict_records(kind, Some(page));
        self.record_evictions(evicted);
        let extent = self.extent(kind);
        let mut allocator = AtlasAllocator::with_page(kind, (extent, extent));
        allocator.set_page_index(page);
        let page_epoch = self.page_epoch_seq.wrapping_add(1);
        self.page_epoch_seq = page_epoch;
        let content_epoch = self.next_content_epoch;
        self.next_content_epoch = self.next_content_epoch.wrapping_add(1);
        let frame_serial = self.frame_serial;
        let pass = self.pass;
        let slot = &mut self.pages(kind)[index];
        slot.allocator = allocator;
        slot.page_epoch = page_epoch;
        slot.last_used_pass = pass;
        slot.last_used_frame = frame_serial;
        slot.content_epoch = content_epoch;
        slot.ppem_q = ppem_q;
        slot.fresh = true;
        self.bump_epoch(kind);
    }

    pub(crate) fn evict_page(&mut self, kind: AtlasKind, page: u16) -> bool {
        let index = usize::from(page);
        let Some(slot) = self.page_slots(kind).get(index) else {
            return false;
        };
        let ppem_q = slot.ppem_q;
        self.rebuild_page(kind, index, ppem_q);
        true
    }

    pub(crate) fn take_stats(&mut self) -> GlyphAtlasStats {
        core::mem::take(&mut self.stats)
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) fn force_rebuild(&mut self, kind: AtlasKind) -> bool {
        let extent = self.extent(kind);
        self.rebuild_with_extent(kind, extent);
        true
    }

    #[cfg(test)]
    pub(crate) fn frame_stats(&self) -> GlyphFrameStats {
        self.frame
    }

    #[cfg(any(test, feature = "perf-probe"))]
    pub(crate) fn note_fanout(&mut self, nodes: usize) {
        self.frame.fanout = self.frame.fanout.saturating_add(nodes);
        self.totals.fanout = self.totals.fanout.saturating_add(nodes);
    }

    #[cfg(test)]
    pub(crate) fn totals(&self) -> (usize, usize, usize) {
        (
            self.totals.rasters,
            self.totals.misses,
            self.totals.evictions,
        )
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn snapshot(&mut self) -> GlyphAtlasSnapshot {
        let (glyph_used_bytes, glyph_tiles) = resident_footprint(&self.records, AtlasKind::Glyph);
        let (color_used_bytes, color_tiles) =
            resident_footprint(&self.records, AtlasKind::ColorGlyph);
        let sample = GlyphFrameStats {
            rasters: self.totals.rasters.saturating_sub(self.sampled.rasters),
            misses: self.totals.misses.saturating_sub(self.sampled.misses),
            evictions: self.totals.evictions.saturating_sub(self.sampled.evictions),
            page_opens: self
                .totals
                .page_opens
                .saturating_sub(self.sampled.page_opens),
            epoch_bumps: self
                .totals
                .epoch_bumps
                .saturating_sub(self.sampled.epoch_bumps),
            fanout: self.totals.fanout.saturating_sub(self.sampled.fanout),
        };
        self.sampled = self.totals;
        let page_epoch = self
            .mono
            .iter()
            .chain(self.color.iter())
            .map(|slot| slot.page_epoch)
            .max()
            .unwrap_or(0);
        let extent = (self.mono_extent, self.mono_extent);
        let color_extent = (self.color_extent, self.color_extent);
        GlyphAtlasSnapshot {
            glyph_page: extent,
            glyph_capacity_bytes: page_bytes(extent, AtlasKind::Glyph)
                .saturating_mul(usize::from(self.page_count())),
            glyph_used_bytes,
            glyph_tiles,
            glyph_generation: self.atlas_epoch,
            total_rasters: self.totals.rasters,
            total_evictions: self.totals.evictions,
            color_page: color_extent,
            color_capacity_bytes: page_bytes(color_extent, AtlasKind::ColorGlyph)
                .saturating_mul(usize::from(self.color_page_count())),
            color_used_bytes,
            color_tiles,
            color_generation: self.color_atlas_epoch,
            page_count: u32::from(self.page_count()),
            color_page_count: u32::from(self.color_page_count()),
            atlas_epoch: self.atlas_epoch,
            color_atlas_epoch: self.color_atlas_epoch,
            page_epoch,
            total_misses: self.totals.misses,
            total_page_opens: self.totals.page_opens,
            total_epoch_bumps: self.totals.epoch_bumps,
            total_fanout: self.totals.fanout,
            sample,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_pages(extent: u32, max_pages: u16) -> Self {
        Self::from_extent(extent, max_pages)
    }

    #[cfg(test)]
    pub(crate) fn with_extents(mono: u32, color: u32, max_pages: u16) -> Self {
        let mut pages = Self::from_extent(mono, max_pages);
        pages.color_extent = color;
        pages
    }

    #[cfg(test)]
    pub(crate) fn page_generation(&self, kind: AtlasKind, page: u16) -> Option<u32> {
        let pages = if kind == AtlasKind::ColorGlyph {
            &self.color
        } else {
            &self.mono
        };
        pages
            .get(usize::from(page))
            .map(|slot| slot.allocator.generation())
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    #[cfg(test)]
    pub(crate) fn missing_len(&self) -> usize {
        self.missing.len()
    }

    #[cfg(test)]
    pub(crate) fn max_pages(&self) -> u16 {
        self.max_pages
    }

    #[cfg(test)]
    pub(crate) fn block_growth(&mut self) {
        self.growth_blocked = true;
    }
}

impl Default for GlyphAtlasPages {
    fn default() -> Self {
        Self::new()
    }
}

fn glyph_tile(record: &GlyphRecord) -> GlyphTile {
    GlyphTile {
        tile: record.tile,
        left: record.left,
        top: record.top,
        width: record.width,
        height: record.height,
        color_monochrome: record.color_monochrome,
    }
}

#[cfg(feature = "perf-probe")]
fn resident_footprint(
    records: &ahash::HashMap<GlyphKey, GlyphRecord>,
    kind: AtlasKind,
) -> (usize, usize) {
    let texel = texel_bytes(kind) as usize;
    let mut bytes = 0usize;
    let mut tiles = 0usize;
    for record in records.values() {
        if record.tile.atlas != kind {
            continue;
        }
        bytes += (record.width as usize + 2) * (record.height as usize + 2) * texel;
        tiles += 1;
    }
    (bytes, tiles)
}

#[cfg(feature = "perf-probe")]
fn page_bytes(page: (u32, u32), kind: AtlasKind) -> usize {
    page.0 as usize * page.1 as usize * texel_bytes(kind) as usize
}

fn write_record_rows(
    page: &mut [u8],
    page_width: u32,
    record: &GlyphRecord,
    row0: u32,
    row1: u32,
    texel: u32,
) {
    let (x0, y0) = record.origin;
    let row_len = record.width as usize * texel as usize;
    let pitch = page_width as usize * texel as usize;
    for row in row0..row1 {
        let destination = (y0 + row) as usize * pitch + x0 as usize * texel as usize;
        let source = row as usize * row_len;
        if destination + row_len > page.len() || source + row_len > record.data.len() {
            continue;
        }
        page[destination..destination + row_len]
            .copy_from_slice(&record.data[source..source + row_len]);
    }
}

fn write_color_record_rows(
    page: &mut [u8],
    page_width: u32,
    record: &GlyphRecord,
    row0: i32,
    row1: i32,
) {
    let (x0, y0) = record.origin;
    let start = row0.max(-1);
    let end = row1.min(record.height as i32 + 1);
    if start >= end || record.width == 0 || record.height == 0 {
        return;
    }
    let source_pitch = record.width as usize * 4;
    let pitch = page_width as usize * 4;
    let strip_len = (record.width as usize + 2) * 4;
    let mut strip = vec![0u8; strip_len];
    for row in start..end {
        let source_row = row.clamp(0, record.height as i32 - 1) as usize;
        let source_start = source_row * source_pitch;
        let Some(source) = record.data.get(source_start..source_start + source_pitch) else {
            continue;
        };
        strip[0..4].copy_from_slice(&source[0..4]);
        strip[4..4 + source_pitch].copy_from_slice(source);
        strip[4 + source_pitch..strip_len].copy_from_slice(&source[source_pitch - 4..]);
        let destination_row = y0 as i32 + row;
        let destination_column = x0 as i32 - 1;
        if destination_row < 0 || destination_column < 0 {
            continue;
        }
        let destination = destination_row as usize * pitch + destination_column as usize * 4;
        if destination + strip_len > page.len() {
            continue;
        }
        page[destination..destination + strip_len].copy_from_slice(&strip);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ATLAS_FULL_ESCALATION_FRAMES, GlyphAtlasPages, GlyphAtlasStats, GlyphKey, GlyphLookup,
        GlyphRecord, GlyphTile, RasterBudget, ppem_key, write_color_record_rows, write_record_rows,
    };
    use crate::{
        paint::atlas::{AtlasKind, MAX_GLYPH_PAGES},
        render::AtlasAllocator,
        text::raster::{FontKey, GlyphRasterizer, GlyphVariation, probe_emoji_font, probe_font},
    };

    fn fabricated_color_record(allocator: &mut AtlasAllocator, data: &[u8]) -> GlyphRecord {
        let allocation = allocator.allocate((2, 2)).expect("2x2 tile fits");
        GlyphRecord {
            tile: allocation.tile,
            left: 0,
            top: 0,
            width: 2,
            height: 2,
            origin: (
                allocation.content.x0.value() as u32,
                allocation.content.y0.value() as u32,
            ),
            data: data.to_vec().into_boxed_slice(),
            color_monochrome: false,
            last_used_pass: 0,
        }
    }

    fn page_pixel(page: &[u8], page_width: u32, x: u32, y: u32) -> [u8; 4] {
        let offset = (y as usize * page_width as usize + x as usize) * 4;
        page[offset..offset + 4].try_into().expect("4 bytes")
    }

    fn sample_bilinear(page: &[u8], page_width: u32, x: f64, y: f64) -> [f64; 4] {
        let x = x - 0.5;
        let y = y - 0.5;
        let x0 = x.floor() as i64;
        let y0 = y.floor() as i64;
        let fx = x - x0 as f64;
        let fy = y - y0 as f64;
        let fetch = |ix: i64, iy: i64| -> [f64; 4] {
            let ix = ix.clamp(0, i64::from(page_width) - 1) as u32;
            let iy = iy.clamp(0, i64::from(page_width) - 1) as u32;
            page_pixel(page, page_width, ix, iy).map(|channel| f64::from(channel) / 255.0)
        };
        let top = [fetch(x0, y0), fetch(x0 + 1, y0)];
        let bottom = [fetch(x0, y0 + 1), fetch(x0 + 1, y0 + 1)];
        core::array::from_fn(|channel| {
            let top = top[0][channel] * (1.0 - fx) + top[1][channel] * fx;
            let bottom = bottom[0][channel] * (1.0 - fx) + bottom[1][channel] * fx;
            top * (1.0 - fy) + bottom * fy
        })
    }

    fn full_page(page_width: u32) -> Vec<u8> {
        vec![0u8; (page_width * page_width * 4) as usize]
    }

    fn variation() -> GlyphVariation {
        GlyphVariation::default()
    }

    fn glyph_ids(font: &parley::FontData, chars: &str) -> Vec<u32> {
        let Some(font_ref) = swash::FontRef::from_index(font.data.data(), font.index as usize)
        else {
            return Vec::new();
        };
        let charmap = font_ref.charmap();
        chars
            .chars()
            .filter_map(|ch| {
                let id = charmap.map(ch);
                (id != 0).then_some(u32::from(id))
            })
            .collect()
    }

    fn fill_glyph(
        pages: &mut GlyphAtlasPages,
        raster: &mut GlyphRasterizer,
        font: &parley::FontData,
        glyph: u32,
        ppem: f32,
    ) -> Option<GlyphTile> {
        let variation = variation();
        pages
            .fill(
                raster,
                super::GlyphRequest {
                    font,
                    glyph,
                    ppem,
                    subpixel_x: 0,
                    variation: &variation,
                    hinting: false,
                },
            )
            .expect("glyph fill must not fail")
    }

    fn fill_phased(
        pages: &mut GlyphAtlasPages,
        raster: &mut GlyphRasterizer,
        font: &parley::FontData,
        glyph: u32,
        ppem: f32,
        subpixel_x: u8,
    ) -> Option<GlyphTile> {
        let variation = variation();
        pages
            .fill(
                raster,
                super::GlyphRequest {
                    font,
                    glyph,
                    ppem,
                    subpixel_x,
                    variation: &variation,
                    hinting: false,
                },
            )
            .expect("glyph fill must not fail")
    }

    fn lookup_glyph(
        pages: &mut GlyphAtlasPages,
        raster: &GlyphRasterizer,
        font: &parley::FontData,
        glyph: u32,
        ppem: f32,
    ) -> GlyphLookup {
        let variation = variation();
        pages
            .lookup(
                raster,
                super::GlyphRequest {
                    font,
                    glyph,
                    ppem,
                    subpixel_x: 0,
                    variation: &variation,
                    hinting: false,
                },
            )
            .expect("glyph lookup must not fail")
    }

    fn fill_until_pages(
        pages: &mut GlyphAtlasPages,
        raster: &mut GlyphRasterizer,
        font: &parley::FontData,
        ids: &[u32],
        ppem: f32,
        target: u16,
    ) -> Vec<(u32, GlyphTile)> {
        let mut filled = Vec::new();
        for id in ids {
            let Some(tile) = fill_glyph(pages, raster, font, *id, ppem) else {
                continue;
            };
            filled.push((*id, tile));
            if pages.page_count() >= target {
                break;
            }
        }
        filled
    }

    fn tiny_pages() -> GlyphAtlasPages {
        GlyphAtlasPages::with_pages(256, MAX_GLYPH_PAGES)
    }

    #[test]
    fn color_glyph_page_writes_replicate_the_tile_edges_into_the_padding() {
        let mut allocator = AtlasAllocator::with_page(AtlasKind::ColorGlyph, (32, 32));
        let data = [
            10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let record = fabricated_color_record(&mut allocator, &data);
        let (x0, y0) = record.origin;
        let width = 32;
        let mut page = full_page(width);
        write_color_record_rows(&mut page, width, &record, -1, 3);

        assert_eq!(page_pixel(&page, width, x0, y0), [10, 20, 30, 255]);
        assert_eq!(
            page_pixel(&page, width, x0 + 1, y0 + 1),
            [100, 110, 120, 255]
        );
        assert_eq!(page_pixel(&page, width, x0 - 1, y0), [10, 20, 30, 255]);
        assert_eq!(page_pixel(&page, width, x0 + 2, y0), [40, 50, 60, 255]);
        assert_eq!(page_pixel(&page, width, x0 - 1, y0 + 1), [70, 80, 90, 255]);
        assert_eq!(
            page_pixel(&page, width, x0 + 2, y0 + 1),
            [100, 110, 120, 255]
        );
        assert_eq!(page_pixel(&page, width, x0, y0 - 1), [10, 20, 30, 255]);
        assert_eq!(page_pixel(&page, width, x0 + 1, y0 - 1), [40, 50, 60, 255]);
        assert_eq!(page_pixel(&page, width, x0, y0 + 2), [70, 80, 90, 255]);
        assert_eq!(
            page_pixel(&page, width, x0 + 1, y0 + 2),
            [100, 110, 120, 255]
        );
        assert_eq!(page_pixel(&page, width, x0 - 1, y0 - 1), [10, 20, 30, 255]);
        assert_eq!(
            page_pixel(&page, width, x0 + 2, y0 + 2),
            [100, 110, 120, 255]
        );
    }

    #[test]
    fn color_glyph_partial_row_writes_also_cover_the_padding_rows() {
        let mut allocator = AtlasAllocator::with_page(AtlasKind::ColorGlyph, (32, 32));
        let data = [
            10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let record = fabricated_color_record(&mut allocator, &data);
        let (x0, y0) = record.origin;
        let width = 32;
        let mut pages = GlyphAtlasPages::with_pages(width, MAX_GLYPH_PAGES);
        pages.open_page(AtlasKind::ColorGlyph, 1024);
        let key = GlyphKey {
            font: FontKey::of(
                &parley::FontData::new(parley::fontique::Blob::from(Vec::new()), 0),
                1,
            ),
            glyph: 0,
            ppem_q: 0,
            subpixel_x: 0,
            variation: 0,
            hinting: false,
        };
        pages.records.insert(key, record);
        pages.color_records = 1;
        let mut page = full_page(width);
        pages.write_color_page(0, &mut page, width);

        assert_eq!(page_pixel(&page, width, x0 - 1, y0 - 1), [10, 20, 30, 255]);
        assert_eq!(page_pixel(&page, width, x0 + 2, y0 - 1), [40, 50, 60, 255]);
        assert_eq!(page_pixel(&page, width, x0 - 1, y0 + 2), [70, 80, 90, 255]);
        assert_eq!(
            page_pixel(&page, width, x0 + 2, y0 + 2),
            [100, 110, 120, 255]
        );
    }

    #[test]
    fn color_glyph_padding_stops_linear_filtering_from_darkening_the_edges() {
        let mut allocator = AtlasAllocator::with_page(AtlasKind::ColorGlyph, (32, 32));
        let opaque = [200u8, 80, 40, 255];
        let data: Vec<u8> = opaque.iter().copied().cycle().take(16).collect();
        let record = fabricated_color_record(&mut allocator, &data);
        let (x0, y0) = record.origin;
        let width = 32;
        let mut padded = full_page(width);
        write_color_record_rows(&mut padded, width, &record, -1, 3);
        let mut unpadded = full_page(width);
        write_record_rows(&mut unpadded, width, &record, 0, 2, 4);

        let sample = |page: &[u8]| sample_bilinear(page, width, f64::from(x0), f64::from(y0) + 0.5);
        let premultiply = |sample: [f64; 4]| {
            [
                sample[0] * sample[3],
                sample[1] * sample[3],
                sample[2] * sample[3],
            ]
        };
        let padded_out = premultiply(sample(&padded));
        let unpadded_out = premultiply(sample(&unpadded));
        assert!(padded_out[0] > 0.7);
        assert!(unpadded_out[0] < 0.35);
        assert!(padded_out[0] > unpadded_out[0] * 2.0);
    }

    #[test]
    fn glyph_tile_is_cached_per_key() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let first = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0);
        let second = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0);
        let first = first.expect("glyph has coverage");
        let second = second.expect("cached");

        assert_eq!(first.tile, second.tile);
        let stats = pages.take_stats();
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.rasters, 1);
        assert_eq!(pages.len(), 1);
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn snapshot_reports_page_capacity_used_bytes_and_lifetime_counters() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let empty = pages.snapshot();
        assert_eq!(empty.glyph_page, (256, 256));
        assert_eq!(empty.glyph_capacity_bytes, 0, "还没有页就没有容量");
        assert_eq!(empty.glyph_used_bytes, 0);
        assert_eq!(empty.glyph_tiles, 0);
        assert_eq!(empty.glyph_generation, 0);
        assert_eq!(empty.page_count, 0);
        assert_eq!(empty.atlas_epoch, 0);
        assert_eq!(empty.total_rasters, 0);
        assert_eq!(empty.total_evictions, 0);
        assert_eq!(empty.total_fanout, 0);
        assert_eq!(empty.color_tiles, 0);

        let tile = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("coverage");
        let snapshot = pages.snapshot();
        assert_eq!(snapshot.page_count, 1);
        assert_eq!(snapshot.glyph_capacity_bytes, 256 * 256);
        assert_eq!(snapshot.glyph_tiles, 1);
        assert_eq!(
            snapshot.glyph_used_bytes,
            (tile.width as usize + 2) * (tile.height as usize + 2)
        );
        assert_eq!(snapshot.total_rasters, 1);
        assert_eq!(snapshot.total_evictions, 0);
        assert!(snapshot.page_epoch > 0, "页级 epoch 必须可见");

        let _cached = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("cached");
        let cached = pages.snapshot();
        assert_eq!(cached.total_rasters, 1);
        assert_eq!(cached.glyph_tiles, 1);
        assert_eq!(cached.sample.rasters, 0, "两次采样之间没有新光栅");
    }

    #[test]
    fn glyph_tile_differs_per_ppem() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let small = fill_glyph(&mut pages, &mut raster, &font, 36, 13.0).expect("13ppem");
        let large = fill_glyph(&mut pages, &mut raster, &font, 36, 26.0).expect("26ppem");
        assert_ne!(small.tile.uv(), large.tile.uv());
        assert!(large.width > small.width);
    }

    #[test]
    fn fractional_ppem_is_quantized_in_the_glyph_key() {
        assert_eq!(ppem_key(17.5), 1120);
        assert_eq!(ppem_key(18.0), 1152);
        assert_eq!(ppem_key(16.0), 1024);
        assert_eq!(ppem_key(17.5 + 1e-5), 1120);
        assert_eq!(ppem_key(f32::NAN), 0);
        assert_eq!(ppem_key(-1.0), 0);

        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let half = fill_glyph(&mut pages, &mut raster, &font, 36, 17.5).expect("17.5 ppem");
        let eighteen = fill_glyph(&mut pages, &mut raster, &font, 36, 18.0).expect("18 ppem");
        assert_ne!(half.tile.uv(), eighteen.tile.uv());
        let near = fill_glyph(&mut pages, &mut raster, &font, 36, 17.5 + 1e-5).expect("hit");
        assert_eq!(near.tile, half.tile);
        let stats = pages.take_stats();
        assert_eq!((stats.misses, stats.rasters, stats.hits), (2, 2, 1));
        assert_eq!(pages.len(), 2);
    }

    #[test]
    fn glyph_tile_differs_per_subpixel_phase() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let integer = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("integer");
        let half = fill_phased(&mut pages, &mut raster, &font, 36, 16.0, 2).expect("half phase");
        assert_ne!(integer.tile.uv(), half.tile.uv());
        let stats = pages.take_stats();
        assert_eq!((stats.misses, stats.rasters, stats.hits), (2, 2, 0));
        assert_eq!(pages.len(), 2);

        let integer_again = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("cached");
        assert_eq!(integer.tile, integer_again.tile);
        let stats = pages.take_stats();
        assert_eq!((stats.misses, stats.rasters, stats.hits), (0, 0, 1));
    }

    #[test]
    fn phase_carry_reuses_the_integer_phase_tile() {
        let (base, phase) = crate::text::raster::split_subpixel_x(10.999);
        assert_eq!((base, phase), (11.0, 0));

        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let integer = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("phase 0");
        let three_quarter =
            fill_phased(&mut pages, &mut raster, &font, 36, 16.0, 3).expect("phase 3");
        assert_ne!(integer.tile.uv(), three_quarter.tile.uv());
        assert_eq!(pages.len(), 2);

        let carried =
            fill_phased(&mut pages, &mut raster, &font, 36, 16.0, phase).expect("carried phase");
        assert_eq!(carried.tile, integer.tile);
        assert_eq!(pages.len(), 2);
    }

    #[test]
    fn missing_cache_is_keyed_by_quantized_ppem() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();
        let missing_glyph = u32::from(u16::MAX);

        assert!(fill_glyph(&mut pages, &mut raster, &font, missing_glyph, 17.5).is_none());
        let stats = pages.take_stats();
        assert_eq!((stats.misses, stats.rasters), (1, 0));
        assert!(fill_glyph(&mut pages, &mut raster, &font, missing_glyph, 17.5).is_none());
        assert_eq!(pages.take_stats(), GlyphAtlasStats::default());
        assert!(fill_glyph(&mut pages, &mut raster, &font, missing_glyph, 18.0).is_none());
        assert_eq!(pages.take_stats().misses, 1);
        assert_eq!(pages.missing_len(), 2);
    }

    #[test]
    fn cleared_atlas_reallocs_and_bumps_the_epoch() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        let first = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("coverage");
        let epoch = pages.atlas_epoch();
        pages.clear();
        assert!(pages.atlas_epoch() > epoch);
        assert_eq!(pages.page_count(), 0);
        pages.begin_pass();
        let second = fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("coverage");
        assert_eq!(second.tile.page, 0, "重建后页号必须回到 0");
        assert_eq!(pages.page_count(), 1);
        let _ = first;
    }

    #[test]
    fn font_epoch_is_part_of_the_glyph_key() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let first_key = GlyphKey {
            variation: 0,
            hinting: false,
            font: FontKey::of(&font, raster.font_epoch()),
            glyph: 36,
            ppem_q: ppem_key(16.0),
            subpixel_x: 0,
        };
        raster.set_font_epoch(raster.font_epoch() + 1);
        let second_key = GlyphKey {
            variation: 0,
            hinting: false,
            font: FontKey::of(&font, raster.font_epoch()),
            glyph: 36,
            ppem_q: ppem_key(16.0),
            subpixel_x: 0,
        };
        assert_ne!(first_key, second_key);
    }

    #[test]
    fn a_tiny_page_grows_to_the_next_ladder_step() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(1, MAX_GLYPH_PAGES);
        pages.begin_pass();
        let epoch = pages.atlas_epoch();

        let tile =
            fill_glyph(&mut pages, &mut raster, &font, 36, 16.0).expect("growth must rescue");
        assert_eq!(pages.page_extent(), 512, "1×1 长到阶梯的第一档");
        assert_eq!(pages.atlas_epoch(), epoch + 1, "单次扩容只 bump 一次");
        let stats = pages.take_stats();
        assert_eq!(stats.rebuilds, 1);
        assert_eq!(stats.rasters, 1);
        assert!(tile.width > 0);
    }

    #[test]
    fn zero_size_glyphs_are_negatively_cached() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let Some(space) = glyph_ids(&font, " ").into_iter().next() else {
            eprintln!("skip: the probe font has no space glyph");
            return;
        };
        let mut raster = GlyphRasterizer::new();
        let mut pages = tiny_pages();
        pages.begin_pass();

        assert!(fill_glyph(&mut pages, &mut raster, &font, space, 16.0).is_none());
        let stats = pages.take_stats();
        assert_eq!((stats.misses, stats.rasters), (1, 0));
        assert_eq!(pages.missing_len(), 1);
        assert!(fill_glyph(&mut pages, &mut raster, &font, space, 16.0).is_none());
        assert_eq!(pages.take_stats(), GlyphAtlasStats::default());
    }

    #[test]
    fn raster_budget_policy_limits_steady_first_frame_and_dpr_switch() {
        assert_eq!(RasterBudget::steady().remaining, 64);
        assert_eq!(RasterBudget::first_frame().remaining, 2000);
        let mut steady = RasterBudget::steady();
        assert_eq!(steady.take(10_000), 64);
        assert_eq!(steady.take(1), 0);
        let mut unlimited = RasterBudget::unlimited();
        assert_eq!(unlimited.take(100_000), 100_000);

        let total = 9_000usize;
        let mut filled = 0usize;
        let mut frames = 0usize;
        let mut reached = None;
        while filled < total {
            let mut budget = RasterBudget::first_frame();
            filled += budget.take(total - filled);
            frames += 1;
            if reached.is_none() && filled * 100 >= total * 90 {
                reached = Some(frames);
            }
        }
        assert_eq!(reached, Some(5));
        assert!(frames <= RasterBudget::DPR_SWITCH_FRAMES);
    }

    #[test]
    fn multi_page_atlas_opens_pages_on_demand_without_bumping_the_epoch() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789");
        if ids.len() < 8 {
            eprintln!("skip: probe font maps too few glyphs");
            return;
        }
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, MAX_GLYPH_PAGES);
        pages.begin_pass();
        let small = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 2);
        assert!(small.len() >= 4, "小页必须先被填满才会开新页");
        assert_eq!(
            pages.atlas_epoch(),
            0,
            "纯为新 tile 开页不得 bump App epoch"
        );
        assert!(pages.page_count() >= 2, "页数必须按需增长");
        assert!(pages.frame_stats().page_opens >= 1);

        let first_page_epoch = pages.page_epoch_of(AtlasKind::Glyph, 0).expect("page 0");
        pages.begin_pass();
        let large = fill_until_pages(&mut pages, &mut raster, &font, &ids, 24.0, 3);
        assert!(!large.is_empty(), "新 ppem 仍必须能分配");
        assert_eq!(pages.atlas_epoch(), 0, "新 ppem 开新页不得 bump App epoch");
        assert!(pages.page_count() >= 3);
        assert_eq!(pages.page_extent(), 32, "所有页共享同一页尺寸档");
        assert_eq!(
            pages.page_epoch_of(AtlasKind::Glyph, 0),
            Some(first_page_epoch),
            "未被重建的页 epoch 不得变化"
        );
    }

    #[test]
    fn page_eviction_bumps_epochs_and_only_invalidates_the_evicted_page() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGHIJKLMNOPQRSTUVWXYZ");
        if ids.len() < 8 {
            eprintln!("skip: probe font maps too few glyphs");
            return;
        }
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, 2);
        pages.begin_pass();
        let filled = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 2);
        assert_eq!(pages.page_count(), 2, "必须先占满两页");
        let epoch_before = pages.atlas_epoch();
        let page_epochs: Vec<u32> = (0..2)
            .map(|page| {
                pages
                    .page_epoch_of(AtlasKind::Glyph, page)
                    .expect("page epoch")
            })
            .collect();

        assert!(
            pages.evict_page(AtlasKind::Glyph, 0),
            "帧边界淘汰必须重建候选页"
        );
        assert!(
            pages.atlas_epoch() > epoch_before,
            "淘汰页必须 bump App 级 epoch"
        );
        let changed: Vec<u16> = (0..2)
            .filter(|page| {
                pages.page_epoch_of(AtlasKind::Glyph, *page)
                    != Some(page_epochs[usize::from(*page)])
            })
            .collect();
        assert_eq!(changed.len(), 1, "单次淘汰只允许重建一页：{changed:?}");
        let evicted_page = changed[0];
        let survivors: Vec<GlyphTile> = filled
            .iter()
            .filter(|(_, tile)| tile.tile.page != evicted_page)
            .map(|(_, tile)| *tile)
            .collect();
        assert!(!survivors.is_empty(), "未淘汰页上必须有存活 tile");
        for tile in &survivors {
            let glyph = ids
                .iter()
                .copied()
                .find(|id| {
                    fill_glyph(&mut pages, &mut raster, &font, *id, 16.0)
                        .is_some_and(|found| found.tile == tile.tile)
                })
                .expect("survivor glyph");
            let lookup = lookup_glyph(&mut pages, &raster, &font, glyph, 16.0);
            assert!(
                matches!(lookup, GlyphLookup::Hit(found) if found.tile == tile.tile),
                "未淘汰页上的 tile 必须仍命中"
            );
        }
    }

    #[test]
    fn colored_glyph_pages_are_independent_of_mono_pages_and_epochs() {
        let Some(emoji) = probe_emoji_font() else {
            eprintln!("skip: no color emoji font available on this device");
            return;
        };
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let emoji_ids = glyph_ids(&emoji, "\u{1F30D}\u{1F468}\u{1F469}\u{1F467}\u{1F412}");
        if emoji_ids.len() < 2 {
            eprintln!("skip: emoji font does not map enough glyphs");
            return;
        }
        let ids = glyph_ids(&font, "ABCDEFGH");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, MAX_GLYPH_PAGES);
        pages.begin_pass();
        let mono = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 1);
        assert!(!mono.is_empty());
        assert_eq!(pages.page_count(), 1);
        let mono_epoch = pages.atlas_epoch();
        let color_epoch = pages.color_atlas_epoch();

        let colored: Vec<GlyphTile> = emoji_ids
            .iter()
            .filter_map(|id| fill_glyph(&mut pages, &mut raster, &emoji, *id, 16.0))
            .collect();
        assert!(!colored.is_empty(), "彩色字形必须能进彩色页");
        assert!(pages.color_page_count() >= 1, "彩色页必须独立存在");
        assert!(
            colored
                .iter()
                .all(|tile| tile.tile.atlas == AtlasKind::ColorGlyph),
            "彩色字形不得落进单色页"
        );
        assert_eq!(
            pages.atlas_epoch(),
            mono_epoch,
            "彩色页开页不得 bump 单色 epoch"
        );
        assert_eq!(
            pages.color_atlas_epoch(),
            color_epoch,
            "彩色页开页（不淘汰/不重建）不得 bump 彩色 epoch"
        );
        assert!(pages.page_epoch_of(AtlasKind::ColorGlyph, 0).is_some());
        assert!(
            pages.take_color_page_dirty(0).expect("彩色页 0").is_full(),
            "新建彩色页必须整页首传"
        );
        let mut color_buffer = vec![0u8; 32 * 32 * 4];
        pages.write_color_page(0, &mut color_buffer, 32);
        assert!(color_buffer.iter().any(|byte| *byte != 0));

        pages.begin_pass();
        let grown = fill_glyph(&mut pages, &mut raster, &emoji, emoji_ids[0], 40.0);
        assert!(grown.is_some(), "更大的彩色字形必须触发页扩容");
        assert!(
            pages.color_atlas_epoch() > color_epoch,
            "彩色页扩容必须 bump 彩色 epoch"
        );
        assert_eq!(
            pages.atlas_epoch(),
            mono_epoch,
            "彩色页扩容不得 bump 单色 epoch"
        );
    }

    #[test]
    fn multi_page_write_and_dirty_rects_are_page_scoped() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, MAX_GLYPH_PAGES);
        pages.begin_pass();
        fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 2);
        assert!(pages.page_count() >= 2);
        let dirty = pages.take_page_dirty(0).expect("page 0");
        assert!(dirty.is_full(), "新页首次上传必须是整页");
        assert!(pages.take_page_dirty(0).expect("page 0").is_empty());
        let mut buffer = vec![0u8; 32 * 32];
        pages.write_page(0, &mut buffer, 32);
        assert!(buffer.iter().any(|byte| *byte != 0), "页内容必须可导出");
        let page_1 = pages.take_page_dirty(1).expect("page 1");
        assert!(page_1.is_full());
        assert!(pages.take_page_dirty(99).is_none());
    }

    #[test]
    fn clear_drops_every_page_and_bumps_both_epochs() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGH");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, MAX_GLYPH_PAGES);
        pages.begin_pass();
        let filled = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 1);
        assert!(!filled.is_empty());
        pages.note_fanout(3);
        assert_eq!(pages.frame_stats().fanout, 3, "fanout 必须进帧统计");
        let (rasters, _, _) = pages.totals();
        assert!(rasters > 0, "累计光栅必须可观测");
        let mono_before = pages.atlas_epoch();
        let color_before = pages.color_atlas_epoch();
        assert!(pages.page_epoch_of(AtlasKind::Glyph, 0).is_some());
        pages.clear();
        assert_eq!(pages.page_count(), 0);
        assert!(pages.atlas_epoch() > mono_before);
        assert!(pages.color_atlas_epoch() > color_before);
        assert!(
            pages.page_epoch_of(AtlasKind::Glyph, 0).is_none(),
            "清空后旧页 epoch 不得残留"
        );
        pages.begin_pass();
        let refilled = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 1);
        assert!(!refilled.is_empty());
        assert_eq!(pages.page_count(), 1);
    }

    #[test]
    fn force_rebuild_reuploads_in_place_and_keeps_every_tile() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGH");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, MAX_GLYPH_PAGES);
        pages.begin_pass();
        let filled = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, MAX_GLYPH_PAGES);
        assert!(filled.len() >= 4, "重建前必须有内容");
        let epoch = pages.atlas_epoch();
        let page_count = pages.page_count();
        let page_epochs: Vec<u32> = (0..page_count)
            .map(|page| {
                pages
                    .page_epoch_of(AtlasKind::Glyph, page)
                    .expect("page epoch")
            })
            .collect();
        let _ = pages.take_page_dirty(0);

        assert!(pages.force_rebuild(AtlasKind::Glyph));
        assert_eq!(pages.atlas_epoch(), epoch + 1, "重建只 bump 一次 epoch");
        for page in 0..page_count {
            assert_eq!(
                pages.page_epoch_of(AtlasKind::Glyph, page),
                Some(page_epochs[usize::from(page)]),
                "同尺寸重建不移动 tile：页 epoch 不得变化"
            );
        }
        assert_eq!(pages.page_count(), page_count, "重建后页表仍可用");
        assert_eq!(pages.len(), filled.len(), "tile 原位保留");
        assert_eq!(pages.page_extent(), 32, "重建保持同一页尺寸档");
        assert!(
            pages.take_page_dirty(0).expect("page 0").is_full(),
            "重建必须整页重上传"
        );
        let _ = pages.take_stats();

        pages.begin_pass();
        for (glyph, tile) in &filled {
            let lookup = lookup_glyph(&mut pages, &raster, &font, *glyph, 16.0);
            assert!(
                matches!(lookup, GlyphLookup::Hit(found) if found.tile == tile.tile),
                "重建后同一 glyph 必须原位命中"
            );
        }
        let stats = pages.take_stats();
        assert_eq!(
            (stats.rasters, stats.misses),
            (0, 0),
            "tile 原位保留 ⇒ 重建后不得重光栅"
        );
    }

    #[test]
    fn page_epochs_track_page_rebuilds_and_pages_live_validates_cached_refs() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, 2);
        pages.begin_pass();

        let filled = fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 2);
        assert!(pages.page_count() >= 2, "前置：至少两页");
        let refs: Vec<super::GlyphPageRef> = filled
            .iter()
            .map(|(_, tile)| super::GlyphPageRef {
                atlas: tile.tile.atlas,
                page: tile.tile.page,
                epoch: pages
                    .page_epoch_of(tile.tile.atlas, tile.tile.page)
                    .expect("page epoch"),
            })
            .collect();
        assert!(pages.pages_live(&refs), "未重建页的引用必须存活");

        let before: Vec<u32> = (0..pages.page_count())
            .map(|page| {
                pages
                    .page_epoch_of(AtlasKind::Glyph, page)
                    .expect("page epoch")
            })
            .collect();
        pages.begin_pass();
        assert!(pages.evict_page(AtlasKind::Glyph, 0), "淘汰页 0 必须成功");
        let moved: Vec<super::GlyphPageRef> = refs
            .iter()
            .filter(|reference| reference.page == 0)
            .copied()
            .collect();
        assert!(!moved.is_empty(), "页 0 上必须有引用");
        assert!(
            !pages.pages_live(&moved),
            "被重建页上的引用必须失效（旧 UV 不得复用）"
        );
        let survivors: Vec<super::GlyphPageRef> = refs
            .iter()
            .filter(|reference| reference.page != 0)
            .copied()
            .collect();
        assert!(pages.pages_live(&survivors), "未重建页上的引用必须仍存活");
        for page in 1..pages.page_count() {
            assert_eq!(
                pages.page_epoch_of(AtlasKind::Glyph, page),
                Some(before[usize::from(page)]),
                "只有被重建页的 epoch 变化"
            );
        }

        pages.clear();
        assert!(!pages.pages_live(&refs), "清空图集后所有缓存引用必须失效");
        assert!(pages.page_epoch_of(AtlasKind::Glyph, 0).is_none());
    }

    #[test]
    fn new_ppems_open_dedicated_pages_and_keep_existing_page_epochs() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(512, MAX_GLYPH_PAGES);
        pages.begin_pass();

        let sizes = [16.0f32, 17.0, 18.0, 19.0, 20.0, 21.0, 22.0, 23.0];
        let mut epochs = Vec::new();
        for size in sizes.iter().copied() {
            let filled = fill_until_pages(&mut pages, &mut raster, &font, &ids, size, 1);
            assert!(!filled.is_empty(), "{size} ppem 必须能分配");
            assert_eq!(
                pages.atlas_epoch(),
                0,
                "纯为新 ppem 开页不得 bump App 级 epoch"
            );
            epochs.push(
                pages
                    .page_epoch_of(AtlasKind::Glyph, pages.page_count() - 1)
                    .expect("new page epoch"),
            );
        }
        assert_eq!(pages.page_count(), 8, "8 个 ppem 必须开 8 页");
        for (page, epoch) in epochs.iter().copied().enumerate() {
            assert_eq!(
                pages.page_epoch_of(AtlasKind::Glyph, u16::try_from(page).expect("page")),
                Some(epoch),
                "开新页不得改变已有页 epoch"
            );
        }
    }

    #[test]
    fn note_soft_fail_escalates_after_consecutive_full_passes_only() {
        let mut pages = tiny_pages();
        for _ in 1..ATLAS_FULL_ESCALATION_FRAMES {
            assert!(pages.note_soft_fail(2, 0).is_ok());
        }
        assert!(pages.note_soft_fail(0, 0).is_ok());
        for _ in 1..ATLAS_FULL_ESCALATION_FRAMES {
            assert!(pages.note_soft_fail(1, 0).is_ok());
        }
        let error = pages
            .note_soft_fail(1, 0)
            .expect_err("连续软失败达到阈值必须升级");
        assert!(matches!(
            error,
            crate::error::EngineError::AtlasExhausted {
                kind: AtlasKind::Glyph
            }
        ));
        assert!(pages.note_soft_fail(1, 0).is_ok(), "升级后必须清零");
    }

    #[test]
    fn color_soft_fail_escalates_to_the_color_atlas() {
        let mut pages = tiny_pages();
        for _ in 1..ATLAS_FULL_ESCALATION_FRAMES {
            assert!(pages.note_soft_fail(0, 1).is_ok());
        }
        let error = pages
            .note_soft_fail(0, 1)
            .expect_err("彩色页软失败必须独立升级");
        assert!(matches!(
            error,
            crate::error::EngineError::AtlasExhausted {
                kind: AtlasKind::ColorGlyph
            }
        ));
    }

    #[test]
    fn max_pages_bounds_the_page_table() {
        let Some(font) = probe_font() else {
            eprintln!("skip: no system font available");
            return;
        };
        let ids = glyph_ids(&font, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789");
        let mut raster = GlyphRasterizer::new();
        let mut pages = GlyphAtlasPages::with_pages(32, 2);
        assert_eq!(pages.max_pages(), 2);
        pages.begin_pass();
        fill_until_pages(&mut pages, &mut raster, &font, &ids, 16.0, 4);
        assert!(pages.page_count() <= 2, "页数必须遵守上限");
    }

    #[test]
    fn frame_serial_tracks_page_use_and_content_epoch() {
        let mut pages = GlyphAtlasPages::with_pages(64, 2);
        pages.begin_next_frame();
        assert_eq!(pages.frame_serial(), 1);
        pages.begin_pass();
        pages.open_page(AtlasKind::Glyph, 0);
        let page = pages.device_page(AtlasKind::Glyph, 0).expect("page 0");
        assert_eq!(page.last_used_frame, 1);
        assert!(page.content_epoch > 0);
        let before = page.content_epoch;
        let _ = pages
            .try_allocate_on(AtlasKind::Glyph, (8, 8), None)
            .expect("allocation");
        let after = pages
            .device_page(AtlasKind::Glyph, 0)
            .expect("page 0")
            .content_epoch;
        assert_ne!(after, before, "页内容变化必须推进 content epoch");
        pages.begin_next_frame();
        let _ = pages
            .try_allocate_on(AtlasKind::Glyph, (8, 8), None)
            .expect("allocation");
        assert_eq!(
            pages
                .device_page(AtlasKind::Glyph, 0)
                .expect("page 0")
                .last_used_frame,
            2,
            "新帧的使用必须刷新 last_used_frame"
        );
    }

    #[test]
    fn frame_boundary_plan_protects_in_screen_pages_and_executes_once() {
        let mut pages = GlyphAtlasPages::with_pages(64, 2);
        pages.begin_next_frame();
        pages.begin_pass();
        pages.open_page(AtlasKind::Glyph, 0);
        let page = pages.device_page(AtlasKind::Glyph, 0).expect("page 0");
        pages.begin_next_frame();
        pages.begin_next_frame();
        let empty = ahash::HashSet::default();
        let candidates = pages.frame_boundary_candidates(&empty);
        assert_eq!(candidates, vec![page.handle], "旧页应成为候选");
        let mut protected = ahash::HashSet::default();
        protected.insert((AtlasKind::Glyph, 0));
        assert!(
            pages.frame_boundary_candidates(&protected).is_empty(),
            "在屏页必须受保护"
        );
        pages.demand = true;
        let plan = pages.plan_frame_boundary(&protected);
        assert!(plan.demand);
        assert!(plan.candidates.is_empty());
        pages.demand = true;
        let mut plan = pages.plan_frame_boundary(&empty);
        assert_eq!(plan.candidates, vec![page.handle]);
        pages.apply_frame_boundary(&mut plan);
        assert_eq!(plan.evicted, Some(page.handle));
        let evicted_epoch = pages
            .page_epoch_of(AtlasKind::Glyph, 0)
            .expect("evicted page");
        pages.apply_frame_boundary(&mut plan);
        assert_eq!(
            pages.page_epoch_of(AtlasKind::Glyph, 0),
            Some(evicted_epoch),
            "同一计划只能执行一次淘汰"
        );
    }

    #[test]
    fn frame_boundary_candidates_are_lru_and_skip_hot_pages() {
        let mut pages = GlyphAtlasPages::with_pages(64, 4);
        pages.begin_next_frame();
        pages.begin_pass();
        for _ in 0..3 {
            pages.open_page(AtlasKind::Glyph, 0);
        }
        pages.mono[0].last_used_frame = 1;
        pages.mono[1].last_used_frame = 2;
        pages.mono[2].last_used_frame = 4;
        for _ in 0..4 {
            pages.begin_next_frame();
        }
        let empty = ahash::HashSet::default();
        let candidates = pages.frame_boundary_candidates(&empty);
        assert_eq!(
            candidates,
            vec![
                pages
                    .device_page(AtlasKind::Glyph, 0)
                    .expect("page 0")
                    .handle,
                pages
                    .device_page(AtlasKind::Glyph, 1)
                    .expect("page 1")
                    .handle,
            ],
            "候选必须按 last_used_frame 从旧到新，热页不进入候选"
        );
        let mut protected = ahash::HashSet::default();
        protected.insert((AtlasKind::Glyph, 0));
        assert_eq!(
            pages.frame_boundary_candidates(&protected),
            vec![
                pages
                    .device_page(AtlasKind::Glyph, 1)
                    .expect("page 1")
                    .handle
            ],
            "在屏页从候选移除"
        );
    }

    #[test]
    fn a_failed_allocation_does_not_evict_inside_the_frame() {
        let mut pages = GlyphAtlasPages::with_pages(16, 1);
        pages.block_growth();
        pages.begin_next_frame();
        pages.begin_pass();
        pages.open_page(AtlasKind::Glyph, 0);
        let epoch = pages.page_epoch_of(AtlasKind::Glyph, 0);
        assert!(
            pages.allocate(AtlasKind::Glyph, (64, 64), 0).is_none(),
            "过大内容必须分配失败"
        );
        assert_eq!(
            pages.page_epoch_of(AtlasKind::Glyph, 0),
            epoch,
            "帧内分配失败不得就地淘汰页"
        );
    }

    #[test]
    fn over_watermark_plans_eviction_without_demand() {
        use crate::paint::atlas::AtlasTile;

        let mut pages = GlyphAtlasPages::with_pages(64, 2);
        pages.begin_next_frame();
        pages.begin_pass();
        pages.open_page(AtlasKind::Glyph, 0);
        let font = parley::FontData::new(parley::fontique::Blob::from(Vec::new()), 0);
        let font_key = FontKey::of(&font, 1);
        for glyph in 0..=super::ATLAS_BOUNDARY_RECORD_WATERMARK as u32 {
            pages.records.insert(
                GlyphKey {
                    font: font_key,
                    glyph,
                    ppem_q: 0,
                    subpixel_x: 0,
                    variation: 0,
                    hinting: false,
                },
                GlyphRecord {
                    tile: AtlasTile {
                        atlas: AtlasKind::Glyph,
                        page: 0,
                        u0: 0.0,
                        v0: 0.0,
                        u1: 0.0,
                        v1: 0.0,
                        generation: 0,
                        slot: 0,
                        slot_epoch: 0,
                    },
                    left: 0,
                    top: 0,
                    width: 0,
                    height: 0,
                    origin: (0, 0),
                    data: Box::new([]),
                    color_monochrome: false,
                    last_used_pass: 0,
                },
            );
        }
        pages.begin_next_frame();
        pages.begin_next_frame();
        let empty = ahash::HashSet::default();
        let plan = pages.plan_frame_boundary(&empty);
        assert!(!plan.demand);
        assert!(plan.over_watermark, "记录数超水位必须触发边界淘汰计划");
        assert_eq!(plan.candidates.len(), 1);
    }
}
