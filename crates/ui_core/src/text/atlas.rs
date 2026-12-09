use ahash::AHashMap;
use etagere::{AtlasAllocator, size2};
use parley::FontData;

use crate::{
    resources::ResourceId,
    text::raster::{GlyphKey, GlyphPixelFormat, GlyphRasterizer, RasterizedGlyph},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AtlasKind {
    Mask,
    Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AtlasEntry {
    pub page: u16,
    pub kind: AtlasKind,
    pub is_subpixel: bool,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub bearing_x: i16,
    pub bearing_y: i16,
    pub epoch: u64,
}

#[derive(Clone, Debug)]
pub struct AtlasDirtyRect {
    pub page: u16,
    pub kind: AtlasKind,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

struct AtlasPage {
    kind: AtlasKind,
    size: u16,
    allocator: AtlasAllocator,
    epoch: u64,
    last_used_frame: u64,
    backing_rgba8: Vec<u8>,
}

impl AtlasPage {
    fn new(kind: AtlasKind, size: u16, epoch: u64, frame: u64) -> Self {
        let len = (size as usize) * (size as usize) * 4;
        Self {
            kind,
            size,
            allocator: AtlasAllocator::new(size2(size as i32, size as i32)),
            epoch,
            last_used_frame: frame,
            backing_rgba8: vec![0u8; len],
        }
    }

    fn write_subrect(&mut self, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        let stride = self.size as usize * 4;
        let row_bytes = w as usize * 4;
        for row in 0..(h as usize) {
            let dst_off = (y as usize + row) * stride + x as usize * 4;
            let src_off = row * row_bytes;
            self.backing_rgba8[dst_off..dst_off + row_bytes]
                .copy_from_slice(&rgba[src_off..src_off + row_bytes]);
        }
    }
}

struct PendingEviction {
    page: u16,
    retire_fence: u64,
}

pub struct GlyphAtlas {
    page_size: u16,
    max_pages: usize,
    pages: Vec<AtlasPage>,
    glyph_map: AHashMap<GlyphKey, AtlasEntry>,
    icon_map: AHashMap<(ResourceId, u16, u16), AtlasEntry>,
    pending_uploads: Vec<AtlasDirtyRect>,
    pending_evictions: Vec<PendingEviction>,
    rasterizer: GlyphRasterizer,
    current_frame: u64,
    next_epoch: u64,
    total_upload_bytes: u64,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::new(1024, 8)
    }
}

impl GlyphAtlas {
    pub fn new(page_size: u16, max_pages: usize) -> Self {
        Self {
            page_size: page_size.clamp(256, 2048),
            max_pages: max_pages.max(2),
            pages: Vec::with_capacity(max_pages.max(2)),
            glyph_map: AHashMap::with_capacity(1024),
            icon_map: AHashMap::with_capacity(64),
            pending_uploads: Vec::with_capacity(64),
            pending_evictions: Vec::new(),
            rasterizer: GlyphRasterizer::new(),
            current_frame: 1,
            next_epoch: 1,
            total_upload_bytes: 0,
        }
    }

    pub fn page_size(&self) -> u16 {
        self.page_size
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page_pixels(&self, page: u16) -> Option<(u16, &[u8])> {
        let p = self.pages.get(page as usize)?;
        Some((p.size, &p.backing_rgba8))
    }

    pub fn page_kind(&self, page: u16) -> Option<AtlasKind> {
        self.pages.get(page as usize).map(|p| p.kind)
    }

    pub fn begin_frame(&mut self, frame: u64, completed_gpu_fence: u64) {
        self.current_frame = frame;
        self.reclaim_retired_pages(completed_gpu_fence);
    }

    pub fn get_or_rasterize(
        &mut self,
        font_data: &FontData,
        key: GlyphKey,
        current_gpu_fence: u64,
    ) -> Option<AtlasEntry> {
        if let Some(&entry) = self.glyph_map.get(&key) {
            if let Some(page) = self.pages.get_mut(entry.page as usize)
                && page.epoch == entry.epoch
            {
                page.last_used_frame = self.current_frame;
                return Some(entry);
            }
            self.glyph_map.remove(&key);
        }
        let rasterized = self.rasterizer.rasterize(font_data, key)?;
        let entry = self.insert_rasterized(rasterized, current_gpu_fence)?;
        self.glyph_map.insert(key, entry);
        Some(entry)
    }

    pub fn insert_icon(
        &mut self,
        resource: ResourceId,
        width: u16,
        height: u16,
        premul_rgba8: &[u8],
        current_gpu_fence: u64,
    ) -> Option<AtlasEntry> {
        if width == 0 || height == 0 || width > 512 || height > 512 {
            return None;
        }
        let key = (resource, width, height);
        if let Some(&entry) = self.icon_map.get(&key)
            && let Some(page) = self.pages.get_mut(entry.page as usize)
            && page.epoch == entry.epoch
        {
            page.last_used_frame = self.current_frame;
            return Some(entry);
        }
        let entry = self.allocate_and_upload(
            AtlasKind::Color,
            false,
            width,
            height,
            0,
            0,
            premul_rgba8,
            current_gpu_fence,
        )?;
        self.icon_map.insert(key, entry);
        Some(entry)
    }

    pub fn drain_dirty_uploads(&mut self) -> Vec<AtlasDirtyRect> {
        std::mem::take(&mut self.pending_uploads)
    }

    pub fn total_upload_bytes(&self) -> u64 {
        self.total_upload_bytes
    }

    pub fn cached_glyph_count(&self) -> usize {
        self.glyph_map.len()
    }

    fn insert_rasterized(
        &mut self,
        glyph: RasterizedGlyph,
        current_gpu_fence: u64,
    ) -> Option<AtlasEntry> {
        let (kind, is_subpixel, rgba) = match glyph.format {
            GlyphPixelFormat::Alpha8 => {
                let mut out = vec![0u8; glyph.pixels.len() * 4];
                for (i, &a) in glyph.pixels.iter().enumerate() {
                    let off = i * 4;
                    out[off] = a;
                    out[off + 1] = a;
                    out[off + 2] = a;
                    out[off + 3] = a;
                }
                (AtlasKind::Mask, false, out)
            }
            GlyphPixelFormat::SubpixelRgba8 => (AtlasKind::Mask, true, glyph.pixels),
            GlyphPixelFormat::ColorPremulRgba8 => (AtlasKind::Color, false, glyph.pixels),
        };
        self.allocate_and_upload(
            kind,
            is_subpixel,
            glyph.width,
            glyph.height,
            glyph.bearing_x,
            glyph.bearing_y,
            &rgba,
            current_gpu_fence,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn allocate_and_upload(
        &mut self,
        kind: AtlasKind,
        is_subpixel: bool,
        width: u16,
        height: u16,
        bearing_x: i16,
        bearing_y: i16,
        rgba8: &[u8],
        current_gpu_fence: u64,
    ) -> Option<AtlasEntry> {
        let padded_w = width.saturating_add(2);
        let padded_h = height.saturating_add(2);
        if padded_w > self.page_size || padded_h > self.page_size {
            return None;
        }
        let alloc_size = size2(padded_w as i32, padded_h as i32);

        for (idx, page) in self.pages.iter_mut().enumerate() {
            if page.kind != kind {
                continue;
            }
            if let Some(alloc) = page.allocator.allocate(alloc_size) {
                let x = alloc.rectangle.min.x as u16 + 1;
                let y = alloc.rectangle.min.y as u16 + 1;
                page.last_used_frame = self.current_frame;
                return Some(self.record_upload(
                    idx as u16,
                    kind,
                    is_subpixel,
                    x,
                    y,
                    width,
                    height,
                    bearing_x,
                    bearing_y,
                    rgba8,
                ));
            }
        }

        if self.pages.len() < self.max_pages {
            let epoch = self.next_epoch;
            self.next_epoch += 1;
            let page_idx = self.pages.len() as u16;
            self.pages.push(AtlasPage::new(
                kind,
                self.page_size,
                epoch,
                self.current_frame,
            ));
            let alloc = self.pages[page_idx as usize]
                .allocator
                .allocate(alloc_size)?;
            let x = alloc.rectangle.min.x as u16 + 1;
            let y = alloc.rectangle.min.y as u16 + 1;
            return Some(self.record_upload(
                page_idx,
                kind,
                is_subpixel,
                x,
                y,
                width,
                height,
                bearing_x,
                bearing_y,
                rgba8,
            ));
        }

        let victim = self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind == kind)
            .min_by_key(|(_, p)| p.last_used_frame)
            .map(|(i, _)| i as u16)?;
        self.evict_page(victim, current_gpu_fence);
        let alloc = self.pages[victim as usize].allocator.allocate(alloc_size)?;
        let x = alloc.rectangle.min.x as u16 + 1;
        let y = alloc.rectangle.min.y as u16 + 1;
        Some(self.record_upload(
            victim,
            kind,
            is_subpixel,
            x,
            y,
            width,
            height,
            bearing_x,
            bearing_y,
            rgba8,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_upload(
        &mut self,
        page_idx: u16,
        kind: AtlasKind,
        is_subpixel: bool,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        bearing_x: i16,
        bearing_y: i16,
        rgba8: &[u8],
    ) -> AtlasEntry {
        let padded_w = width + 2;
        let padded_h = height + 2;
        let mut padded = vec![0u8; (padded_w as usize) * (padded_h as usize) * 4];
        let src_row = width as usize * 4;
        let dst_row = padded_w as usize * 4;
        for row in 0..(height as usize) {
            let src_off = row * src_row;
            let dst_off = (row + 1) * dst_row + 4;
            padded[dst_off..dst_off + src_row].copy_from_slice(&rgba8[src_off..src_off + src_row]);
        }
        let page = &mut self.pages[page_idx as usize];
        page.write_subrect(x - 1, y - 1, padded_w, padded_h, &padded);
        let epoch = page.epoch;
        self.total_upload_bytes += padded.len() as u64;
        self.pending_uploads.push(AtlasDirtyRect {
            page: page_idx,
            kind,
            x: x - 1,
            y: y - 1,
            width: padded_w,
            height: padded_h,
            pixels: padded,
        });
        AtlasEntry {
            page: page_idx,
            kind,
            is_subpixel,
            x,
            y,
            width,
            height,
            bearing_x,
            bearing_y,
            epoch,
        }
    }

    fn evict_page(&mut self, page_idx: u16, current_gpu_fence: u64) {
        let epoch = self.next_epoch;
        self.next_epoch += 1;
        let page = &mut self.pages[page_idx as usize];
        page.allocator.clear();
        page.backing_rgba8.fill(0);
        page.epoch = epoch;
        page.last_used_frame = self.current_frame;
        self.glyph_map.retain(|_, v| v.page != page_idx);
        self.icon_map.retain(|_, v| v.page != page_idx);
        self.pending_evictions.push(PendingEviction {
            page: page_idx,
            retire_fence: current_gpu_fence,
        });
    }

    fn reclaim_retired_pages(&mut self, completed_gpu_fence: u64) {
        self.pending_evictions.retain(|e| {
            e.retire_fence > completed_gpu_fence || (e.page as usize) >= self.pages.len()
        });
    }
}
