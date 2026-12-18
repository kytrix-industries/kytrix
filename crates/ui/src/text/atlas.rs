use std::sync::LazyLock;

use ahash::AHashMap;
use etagere::{AtlasAllocator, size2};
use parley::FontData;
use platform_desktop_render::color::premultiply_linear_srgba8;
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::{Angle, Format, Transform, Vector},
};

use crate::{math::fin_f32, text::shaper::FontKey};

static DARKEN_LUT: LazyLock<[u8; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| match i {
        0 | 255 => i as u8,
        _ => ((i as f32 / 255.0).powf(0.86) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    })
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font_key: FontKey,
    pub glyph_id: u16,
    pub size_q: u16,
    pub subpx_x: u8,
    pub slant_q: i8,
}

impl GlyphKey {
    pub fn new(
        font_key: FontKey,
        glyph_id: u16,
        device_font_size: f32,
        subpx_x: u8,
        skew_deg: f32,
    ) -> Self {
        Self {
            font_key,
            glyph_id,
            size_q: (fin_f32(device_font_size, 14.0).clamp(1.0, 1024.0) * 4.0).round() as u16,
            subpx_x: subpx_x & 3,
            slant_q: (fin_f32(skew_deg, 0.0).clamp(-30.0, 30.0) * 2.0).round() as i8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AtlasKind {
    Mask,
    Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AtlasEntry {
    pub page: u16,
    pub kind: AtlasKind,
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
    pub epoch: u64,
    pub seq: u64,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

struct AtlasPage {
    kind: AtlasKind,
    size: u16,
    used_height: u16,
    allocator: AtlasAllocator,
    epoch: u64,
    revision: u64,
    last_used_frame: u64,
    backing_rgba8: Vec<u8>,
}

pub struct GlyphAtlas {
    page_size: u16,
    max_pages: usize,
    pages: Vec<AtlasPage>,
    glyph_map: AHashMap<GlyphKey, Option<AtlasEntry>>,
    pending_uploads: Vec<AtlasDirtyRect>,
    scale_cx: ScaleContext,
    current_frame: u64,
    next_epoch: u64,
    next_seq: u64,
    min_seq: u64,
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
            pending_uploads: Vec::with_capacity(64),
            scale_cx: ScaleContext::new(),
            current_frame: 1,
            next_epoch: 1,
            next_seq: 0,
            min_seq: 0,
            total_upload_bytes: 0,
        }
    }

    pub fn page_size(&self) -> u16 {
        self.page_size
    }
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }
    pub fn page_info(&self, p: u16) -> Option<(AtlasKind, u16, u64, u64, &[u8])> {
        self.pages.get(p as usize).map(|pg| {
            (
                pg.kind,
                pg.size,
                pg.epoch,
                pg.revision,
                pg.backing_rgba8.as_slice(),
            )
        })
    }
    pub fn page_used_height(&self, p: u16) -> Option<u16> {
        self.pages.get(p as usize).map(|pg| pg.used_height)
    }
    pub fn current_seq(&self) -> u64 {
        self.next_seq
    }
    pub fn dirty_since(&self, after_seq: u64) -> Option<&[AtlasDirtyRect]> {
        if after_seq < self.min_seq {
            return None;
        }
        let pos = self.pending_uploads.partition_point(|r| r.seq <= after_seq);
        Some(&self.pending_uploads[pos..])
    }
    pub fn drain_dirty_uploads(&mut self) -> Vec<AtlasDirtyRect> {
        self.min_seq = self.next_seq;
        std::mem::take(&mut self.pending_uploads)
    }
    pub fn total_upload_bytes(&self) -> u64 {
        self.total_upload_bytes
    }
    pub fn begin_frame(&mut self, frame: u64, _completed_gpu_fence: u64) {
        self.current_frame = frame;
    }

    pub fn get_or_rasterize(
        &mut self,
        font_data: &FontData,
        key: GlyphKey,
        _gpu_fence: u64,
    ) -> Option<AtlasEntry> {
        if let Some(&opt) = self.glyph_map.get(&key) {
            let entry = opt?;
            self.pages[entry.page as usize].last_used_frame = self.current_frame;
            return Some(entry);
        }
        let fref = FontRef::from_index(font_data.data.as_ref(), font_data.index as usize)?;
        let size = (key.size_q as f32 * 0.25).max(0.25);
        let mut scaler = self
            .scale_cx
            .builder(fref)
            .size(size)
            .hint(size <= 48.0)
            .normalized_coords([0i16; 0])
            .build();
        let mut render = Render::new(&[
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
            Source::Bitmap(StrikeWith::BestFit),
        ]);
        render.format(Format::Alpha);
        render.offset(Vector::new(key.subpx_x as f32 * 0.25, 0.0));
        if key.slant_q != 0 {
            render.transform(Some(Transform::skew(
                Angle::from_radians(-(key.slant_q as f32 * 0.5).to_radians()),
                Angle::ZERO,
            )));
        }
        let Some(img) = render.render(&mut scaler, key.glyph_id) else {
            self.glyph_map.insert(key, None);
            return None;
        };
        let (w, h) = (img.placement.width, img.placement.height);
        if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
            self.glyph_map.insert(key, None);
            return None;
        }
        let (bx, by) = (
            img.placement.left.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            img.placement.top.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        );
        let (kind, rgba) = if img.content == Content::Color {
            let mut px = img.data;
            premultiply_linear_srgba8(&mut px);
            (AtlasKind::Color, px)
        } else {
            let (lut, darken) = (&*DARKEN_LUT, size <= 28.0);
            let mut out = vec![0u8; img.data.len() * 4];
            for (dst, &a) in out.as_chunks_mut::<4>().0.iter_mut().zip(&img.data) {
                *dst = [if darken { lut[a as usize] } else { a }; 4];
            }
            (AtlasKind::Mask, out)
        };
        let entry = self.alloc_upload(kind, w as u16, h as u16, bx, by, &rgba)?;
        self.glyph_map.insert(key, Some(entry));
        Some(entry)
    }

    pub(crate) fn alloc_upload(
        &mut self,
        kind: AtlasKind,
        w: u16,
        h: u16,
        bx: i16,
        by: i16,
        rgba8: &[u8],
    ) -> Option<AtlasEntry> {
        let (pw, ph) = (w.saturating_add(2), h.saturating_add(2));
        if rgba8.len() < w as usize * h as usize * 4 || pw > self.page_size || ph > self.page_size {
            return None;
        }
        let sz = size2(pw as i32, ph as i32);
        let (page_idx, rect) = if let Some(hit) =
            self.pages.iter_mut().enumerate().find_map(|(i, p)| {
                (p.kind == kind)
                    .then(|| p.allocator.allocate(sz).map(|a| (i as u16, a.rectangle)))
                    .flatten()
            }) {
            self.pages[hit.0 as usize].last_used_frame = self.current_frame;
            hit
        } else {
            let epoch = self.next_epoch;
            self.next_epoch += 1;
            let idx = if self.pages.len() < self.max_pages {
                let (i, s) = (self.pages.len() as u16, self.page_size);
                self.pages.push(AtlasPage {
                    kind,
                    size: s,
                    used_height: 0,
                    allocator: AtlasAllocator::new(size2(s as i32, s as i32)),
                    epoch,
                    revision: 0,
                    last_used_frame: self.current_frame,
                    backing_rgba8: vec![0u8; s as usize * s as usize * 4],
                });
                i
            } else {
                let v = self
                    .pages
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, p)| (p.kind != kind, p.last_used_frame))
                    .expect("max_pages >= 1")
                    .0 as u16;
                let p = &mut self.pages[v as usize];
                p.kind = kind;
                p.used_height = 0;
                p.allocator.clear();
                p.backing_rgba8.fill(0);
                (p.epoch, p.last_used_frame) = (epoch, self.current_frame);
                self.glyph_map.retain(|_, e| e.is_none_or(|e| e.page != v));
                self.pending_uploads.retain(|u| u.page != v);
                v
            };
            (
                idx,
                self.pages[idx as usize]
                    .allocator
                    .allocate(sz)
                    .expect("fresh atlas page fits glyph")
                    .rectangle,
            )
        };
        let (x, y, sr, dr) = (
            rect.min.x as u16 + 1,
            rect.min.y as u16 + 1,
            w as usize * 4,
            pw as usize * 4,
        );
        let mut padded = vec![0u8; pw as usize * ph as usize * 4];
        for row in 0..h as usize {
            let (so, doff) = (row * sr, (row + 1) * dr + 4);
            padded[doff..doff + sr].copy_from_slice(&rgba8[so..so + sr]);
            if kind == AtlasKind::Color {
                padded[doff - 4..doff].copy_from_slice(&rgba8[so..so + 4]);
                padded[doff + sr..doff + sr + 4].copy_from_slice(&rgba8[so + sr - 4..so + sr]);
            }
        }
        if kind == AtlasKind::Color && h > 0 {
            padded.copy_within(dr..dr * 2, 0);
            padded.copy_within(
                h as usize * dr..(h as usize + 1) * dr,
                (h as usize + 1) * dr,
            );
        }
        let page = &mut self.pages[page_idx as usize];
        let stride = page.size as usize * 4;
        for row in 0..ph as usize {
            let doff = ((y - 1) as usize + row) * stride + (x - 1) as usize * 4;
            page.backing_rgba8[doff..doff + dr].copy_from_slice(&padded[row * dr..(row + 1) * dr]);
        }
        let epoch = page.epoch;
        page.used_height = page.used_height.max((y - 1).saturating_add(ph));
        page.revision += 1;
        self.next_seq += 1;
        self.total_upload_bytes += padded.len() as u64;
        if self.pending_uploads.len() >= 512 {
            self.pending_uploads.drain(..256);
            self.min_seq = self
                .pending_uploads
                .first()
                .map_or(self.next_seq, |r| r.seq);
        }
        self.pending_uploads.push(AtlasDirtyRect {
            page: page_idx,
            epoch,
            seq: self.next_seq,
            x: x - 1,
            y: y - 1,
            width: pw,
            height: ph,
            pixels: padded,
        });
        Some(AtlasEntry {
            page: page_idx,
            kind,
            x,
            y,
            width: w,
            height: h,
            bearing_x: bx,
            bearing_y: by,
            epoch,
        })
    }
}

impl platform_desktop_render::packet::AtlasSource for GlyphAtlas {
    fn current_seq(&self) -> u64 {
        GlyphAtlas::current_seq(self)
    }

    fn page_size(&self) -> u16 {
        GlyphAtlas::page_size(self)
    }

    fn page_count(&self) -> usize {
        GlyphAtlas::page_count(self)
    }

    fn page_ref(&self, page: u16) -> Option<platform_desktop_render::packet::AtlasPageRef<'_>> {
        let (kind, size, epoch, revision, pixels) = self.page_info(page)?;
        Some(platform_desktop_render::packet::AtlasPageRef {
            kind: match kind {
                AtlasKind::Mask => platform_desktop_render::packet::AtlasKind::Mask,
                AtlasKind::Color => platform_desktop_render::packet::AtlasKind::Color,
            },
            size,
            epoch,
            revision,
            pixels,
        })
    }

    fn page_used_height(&self, page: u16) -> Option<u16> {
        GlyphAtlas::page_used_height(self, page)
    }

    fn for_each_dirty_rect_since(
        &self,
        after_seq: u64,
        f: &mut dyn FnMut(platform_desktop_render::packet::AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        let dirty = self.dirty_since(after_seq)?;
        for r in dirty {
            f(platform_desktop_render::packet::AtlasDirtyRectRef {
                page: r.page,
                epoch: r.epoch,
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                pixels: &r.pixels,
            });
        }
        Some(())
    }
}
