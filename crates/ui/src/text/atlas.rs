use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use ahash::{AHashMap, AHasher};
use etagere::{AtlasAllocator, size2};
use parley::FontData;
use platform_desktop_render::color::premultiply_linear_srgba8;
use platform_font::{
    api::{
        FontBlobRef, GlyphRasterRequest, GlyphRasterizer, RasterizedGlyphMetrics, RetainFontBlobFn,
    },
    native::NativeGlyphRasterizer,
};
use skrifa::{
    FontRef as SkrifaFontRef, GlyphId, MetadataProvider, OutlineGlyphCollection, Tag,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
    },
    raw::{TableProvider, tables::avar::Avar, types::F2Dot14},
};
use smallvec::SmallVec;
use swash::{
    FontRef as SwashFontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::{Angle, Format, Transform, Vector},
};

use crate::{math::fin_f32, text::shaper::FontKey};

#[inline]
fn hash_coords(coords: &[i16]) -> u64 {
    if coords.iter().all(|&c| c == 0) {
        return 0;
    }
    let mut h = AHasher::default();
    coords.hash(&mut h);
    h.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphKey {
    pub font_key: FontKey,
    pub glyph_id: u16,
    pub size_q: u16,
    pub subpx_x: u8,
    pub slant_q: i8,
    pub flags: u8,
    pub var_hash: u64,
}

impl Hash for GlyphKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let packed0 = (self.font_key.1 as u64)
            | ((self.glyph_id as u64) << 32)
            | ((self.size_q as u64) << 48);
        let packed1 = (self.subpx_x as u64)
            | (((self.slant_q as u8) as u64) << 8)
            | ((self.flags as u64) << 16);
        self.font_key.0.hash(state);
        packed0.hash(state);
        packed1.hash(state);
        if self.var_hash != 0 {
            self.var_hash.hash(state);
        }
    }
}

impl GlyphKey {
    pub const FLAG_EMBOLDEN: u8 = 1 << 0;
    pub const FLAG_HINT_GRID: u8 = 1 << 1;

    #[inline]
    pub fn new(
        font_key: FontKey,
        glyph_id: u16,
        device_font_size: f32,
        subpx_x: u8,
        skew_deg: f32,
        embolden: bool,
        hint_grid: bool,
        normalized_coords: &[i16],
    ) -> Self {
        let flags = u8::from(embolden) | (u8::from(hint_grid) << 1);
        Self {
            font_key,
            glyph_id,
            size_q: (fin_f32(device_font_size, 14.0).clamp(1.0, 1024.0) * 4.0).round() as u16,
            subpx_x: if hint_grid { 0 } else { subpx_x & 3 },
            slant_q: (fin_f32(skew_deg, 0.0).clamp(-30.0, 30.0) * 2.0).round() as i8,
            flags,
            var_hash: if normalized_coords.is_empty() {
                0
            } else {
                hash_coords(normalized_coords)
            },
        }
    }

    pub const fn embolden(self) -> bool {
        (self.flags & Self::FLAG_EMBOLDEN) != 0
    }

    pub const fn hint_grid(self) -> bool {
        (self.flags & Self::FLAG_HINT_GRID) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AtlasKind {
    Mask,
    Color,
}

impl AtlasKind {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Mask => 1,
            Self::Color => 4,
        }
    }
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
    backing: Vec<u8>,
}

struct ZenoOutlinePen<'a> {
    commands: &'a mut Vec<zeno::Command>,
    skew_tan: f32,
}

impl OutlinePen for ZenoOutlinePen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(zeno::Command::MoveTo(zeno::Vector::new(
            x + y * self.skew_tan,
            -y,
        )));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(zeno::Command::LineTo(zeno::Vector::new(
            x + y * self.skew_tan,
            -y,
        )));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.commands.push(zeno::Command::QuadTo(
            zeno::Vector::new(cx0 + cy0 * self.skew_tan, -cy0),
            zeno::Vector::new(x + y * self.skew_tan, -y),
        ));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.commands.push(zeno::Command::CurveTo(
            zeno::Vector::new(cx0 + cy0 * self.skew_tan, -cy0),
            zeno::Vector::new(cx1 + cy1 * self.skew_tan, -cy1),
            zeno::Vector::new(x + y * self.skew_tan, -y),
        ));
    }

    fn close(&mut self) {
        self.commands.push(zeno::Command::Close);
    }
}

#[derive(Default)]
pub(crate) struct SkrifaGlyphRasterizer {
    hinter_cache: AHashMap<(u64, u32, u16, u64), HintingInstance>,
    coords_scratch: SmallVec<[NormalizedCoord; 8]>,
    commands: Vec<zeno::Command>,
    scratch: zeno::Scratch,
    embolden_scratch: Vec<u8>,
}

impl SkrifaGlyphRasterizer {
    pub(crate) fn rasterize(
        &mut self,
        font_id: u64,
        face_index: u32,
        font_bytes: &[u8],
        glyph_id: u16,
        size_px: f32,
        subpx_x: u8,
        skew_deg: f32,
        embolden: bool,
        hint_grid: bool,
        normalized_coords: &[i16],
        out_alpha: &mut Vec<u8>,
    ) -> Option<RasterizedGlyphMetrics> {
        let font = SkrifaFontRef::from_index(font_bytes, face_index).ok()?;
        let outlines = OutlineGlyphCollection::new(&font);
        let outline = outlines.get(GlyphId::from(glyph_id))?;
        self.coords_scratch.clear();
        self.coords_scratch.extend(
            normalized_coords
                .iter()
                .copied()
                .map(NormalizedCoord::from_bits),
        );
        let ppem = fin_f32(size_px, 14.0).clamp(0.25, 1024.0);
        let size_q = (ppem * 4.0).round() as u16;
        let var_hash = hash_coords(normalized_coords);
        self.commands.clear();
        let skew_tan = if skew_deg.abs() > 1e-4 {
            skew_deg.clamp(-30.0, 30.0).to_radians().tan()
        } else {
            0.0
        };
        let mut pen = ZenoOutlinePen {
            commands: &mut self.commands,
            skew_tan,
        };
        if hint_grid {
            let key = (font_id, face_index, size_q, var_hash);
            if !self.hinter_cache.contains_key(&key) {
                if self.hinter_cache.len() >= 64 {
                    self.hinter_cache.clear();
                }
                let target = Target::Smooth {
                    mode: SmoothMode::Normal,
                    symmetric_rendering: false,
                    preserve_linear_metrics: true,
                };
                if let Ok(hinter) = HintingInstance::new(
                    &outlines,
                    Size::new(ppem),
                    LocationRef::new(&self.coords_scratch),
                    HintingOptions {
                        engine: Engine::AutoFallback,
                        target,
                    },
                ) {
                    self.hinter_cache.insert(key, hinter);
                }
            }
            if let Some(hinter) = self.hinter_cache.get(&key) {
                outline
                    .draw(DrawSettings::hinted(hinter, false), &mut pen)
                    .ok()?;
            } else {
                outline
                    .draw(
                        DrawSettings::unhinted(
                            Size::new(ppem),
                            LocationRef::new(&self.coords_scratch),
                        ),
                        &mut pen,
                    )
                    .ok()?;
            }
        } else {
            outline
                .draw(
                    DrawSettings::unhinted(Size::new(ppem), LocationRef::new(&self.coords_scratch)),
                    &mut pen,
                )
                .ok()?;
        }
        if self.commands.is_empty() {
            out_alpha.clear();
            return Some(RasterizedGlyphMetrics {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
            });
        }
        let subpx_vec = zeno::Vector::new(
            if hint_grid {
                0.0
            } else {
                f32::from(subpx_x & 3) * 0.25
            },
            0.0,
        );
        let placement = if embolden {
            let stroke_w = (ppem * 0.045).max(0.5);
            let placement = zeno::Mask::with_scratch(&self.commands, &mut self.scratch)
                .format(zeno::Format::Alpha)
                .origin(zeno::Origin::TopLeft)
                .style(zeno::Style::Stroke(
                    *zeno::Stroke::new(stroke_w).join(zeno::Join::Round),
                ))
                .offset(subpx_vec)
                .render_offset(subpx_vec)
                .inspect(|_, w, h| {
                    let len = w as usize * h as usize;
                    self.embolden_scratch.clear();
                    self.embolden_scratch.resize(len, 0);
                })
                .render_into(&mut self.embolden_scratch, None);
            if placement.width == 0
                || placement.height == 0
                || placement.width > u16::MAX as u32
                || placement.height > u16::MAX as u32
            {
                out_alpha.clear();
                return Some(RasterizedGlyphMetrics {
                    width: 0,
                    height: 0,
                    bearing_x: 0,
                    bearing_y: 0,
                });
            }
            let len = placement.width as usize * placement.height as usize;
            out_alpha.clear();
            out_alpha.resize(len, 0);
            zeno::Mask::with_scratch(&self.commands, &mut self.scratch)
                .format(zeno::Format::Alpha)
                .origin(zeno::Origin::TopLeft)
                .style(zeno::Style::Fill(zeno::Fill::NonZero))
                .size(placement.width, placement.height)
                .offset(zeno::Vector::new(
                    -placement.left as f32,
                    -placement.top as f32,
                ))
                .render_offset(subpx_vec)
                .render_into(out_alpha, None);
            for (dst, &src) in out_alpha.iter_mut().zip(&self.embolden_scratch) {
                *dst = (*dst).max(src);
            }
            placement
        } else {
            zeno::Mask::with_scratch(&self.commands, &mut self.scratch)
                .format(zeno::Format::Alpha)
                .origin(zeno::Origin::TopLeft)
                .style(zeno::Style::Fill(zeno::Fill::NonZero))
                .offset(subpx_vec)
                .render_offset(subpx_vec)
                .inspect(|_, w, h| {
                    let len = w as usize * h as usize;
                    out_alpha.clear();
                    out_alpha.resize(len, 0);
                })
                .render_into(out_alpha, None)
        };
        if placement.width == 0
            || placement.height == 0
            || placement.width > u16::MAX as u32
            || placement.height > u16::MAX as u32
        {
            out_alpha.clear();
            return Some(RasterizedGlyphMetrics {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
            });
        }
        Some(RasterizedGlyphMetrics {
            width: placement.width as u16,
            height: placement.height as u16,
            bearing_x: placement.left.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            bearing_y: (-placement.top).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        })
    }
}

fn invert_avar_segment(avar: Option<&Avar<'_>>, axis_idx: usize, mapped: f32) -> f32 {
    let Some(avar) = avar else {
        return mapped;
    };
    let Some(Ok(seg)) = avar.axis_segment_maps().get(axis_idx) else {
        return mapped;
    };
    let maps = seg.axis_value_maps();
    if maps.len() < 2 {
        return mapped;
    }
    let first_to = maps[0].to_coordinate().to_f32();
    let first_from = maps[0].from_coordinate().to_f32();
    if mapped <= first_to {
        return (first_from + (mapped - first_to)).clamp(-1.0, 1.0);
    }
    for pair in maps.windows(2) {
        let f0 = pair[0].from_coordinate().to_f32();
        let t0 = pair[0].to_coordinate().to_f32();
        let f1 = pair[1].from_coordinate().to_f32();
        let t1 = pair[1].to_coordinate().to_f32();
        if mapped <= t1 {
            let denom = t1 - t0;
            if denom.abs() <= 1e-6 {
                return f0;
            }
            return (f0 + (f1 - f0) * ((mapped - t0) / denom)).clamp(-1.0, 1.0);
        }
    }
    let last = &maps[maps.len() - 1];
    (last.from_coordinate().to_f32() + (mapped - last.to_coordinate().to_f32())).clamp(-1.0, 1.0)
}

fn normalized_to_user_axes(
    font_bytes: &[u8],
    face_index: u32,
    normalized_coords: &[i16],
    out: &mut SmallVec<[(u32, f32); 4]>,
) {
    out.clear();
    if normalized_coords.is_empty() || normalized_coords.iter().all(|&c| c == 0) {
        return;
    }
    let Ok(font) = SkrifaFontRef::from_index(font_bytes, face_index) else {
        return;
    };
    let Ok(fvar) = font.fvar() else {
        return;
    };
    let Ok(axes) = fvar.axes() else {
        return;
    };
    let avar = font.avar().ok();
    for (idx, axis) in axes.iter().enumerate() {
        let norm_i16 = normalized_coords.get(idx).copied().unwrap_or(0);
        let mapped = F2Dot14::from_bits(norm_i16).to_f32();
        let fvar_norm = invert_avar_segment(avar.as_ref(), idx, mapped);
        let min_v = axis.min_value().to_f64() as f32;
        let def_v = axis.default_value().to_f64() as f32;
        let max_v = axis.max_value().to_f64() as f32;
        let user_v = if fvar_norm < 0.0 {
            (def_v + fvar_norm * (def_v - min_v)).clamp(min_v, def_v)
        } else if fvar_norm > 0.0 {
            (def_v + fvar_norm * (max_v - def_v)).clamp(def_v, max_v)
        } else {
            def_v
        };
        let tag_be = u32::from_be_bytes(axis.axis_tag().into_bytes());
        out.push((tag_be, user_v));
    }
}

pub struct GlyphAtlas {
    page_size: u16,
    max_pages: usize,
    pages: Vec<AtlasPage>,
    glyph_map: AHashMap<GlyphKey, Option<AtlasEntry>>,
    pending_uploads: Vec<AtlasDirtyRect>,
    native_rasterizer: Box<dyn GlyphRasterizer>,
    skrifa: SkrifaGlyphRasterizer,
    scale_cx: ScaleContext,
    has_color_tables: AHashMap<FontKey, bool>,
    scratch_alpha: Vec<u8>,
    axis_scratch: SmallVec<[(u32, f32); 4]>,
    cap_mid_cache: [(u64, f32); 8],
    cap_mid_cursor: usize,
    last_cap: (u64, f32),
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
        Self::with_rasterizer(
            page_size,
            max_pages,
            Box::new(NativeGlyphRasterizer::default()),
        )
    }

    pub(crate) fn with_rasterizer(
        page_size: u16,
        max_pages: usize,
        rasterizer: Box<dyn GlyphRasterizer>,
    ) -> Self {
        Self {
            page_size: page_size.clamp(256, 2048),
            max_pages: max_pages.max(2),
            pages: Vec::with_capacity(max_pages.max(2)),
            glyph_map: AHashMap::with_capacity(1024),
            pending_uploads: Vec::with_capacity(64),
            native_rasterizer: rasterizer,
            skrifa: SkrifaGlyphRasterizer::default(),
            scale_cx: ScaleContext::new(),
            has_color_tables: AHashMap::with_capacity(16),
            scratch_alpha: Vec::with_capacity(4096),
            axis_scratch: SmallVec::new(),
            cap_mid_cache: [(0, 0.0); 8],
            cap_mid_cursor: 0,
            last_cap: (0, 0.0),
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
                pg.backing.as_slice(),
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

    fn font_has_color_tables(
        &mut self,
        font_key: FontKey,
        font_bytes: &[u8],
        face_index: u32,
    ) -> bool {
        if let Some(&cached) = self.has_color_tables.get(&font_key) {
            return cached;
        }
        if self.has_color_tables.len() >= 256 {
            self.has_color_tables.clear();
        }
        let has_color = SkrifaFontRef::from_index(font_bytes, face_index).is_ok_and(|f| {
            f.table_data(Tag::new(b"COLR")).is_some()
                || f.table_data(Tag::new(b"CBDT")).is_some()
                || f.table_data(Tag::new(b"sbix")).is_some()
                || f.table_data(Tag::new(b"SVG ")).is_some()
        });
        self.has_color_tables.insert(font_key, has_color);
        has_color
    }

    pub(crate) fn ink_y_bounds(&self, e: AtlasEntry) -> (i32, i32) {
        let top_rel = -(e.bearing_y as i32);
        let bot_rel = top_rel + e.height as i32;
        if e.kind == AtlasKind::Mask
            && let Some((AtlasKind::Mask, size, _, _, pixels)) = self.page_info(e.page)
        {
            let stride = size as usize;
            let x0 = e.x as usize;
            let x1 = x0 + e.width as usize;
            let mut min_row = None;
            let mut max_row = 0usize;
            for row in 0..e.height as usize {
                let off = (e.y as usize + row) * stride;
                if pixels[off + x0..off + x1].iter().any(|&a| a > 24) {
                    if min_row.is_none() {
                        min_row = Some(row);
                    }
                    max_row = row;
                }
            }
            if let Some(first) = min_row {
                return (top_rel + first as i32, top_rel + max_row as i32 + 1);
            }
        }
        (top_rel, bot_rel)
    }

    #[inline]
    pub(crate) fn latin_cap_mid_px(
        &mut self,
        font: &FontData,
        font_key: FontKey,
        dev_fs: f32,
        skew_deg: f32,
        embolden: bool,
        hint_grid: bool,
        normalized_coords: &[i16],
        gpu_fence: u64,
    ) -> Option<f32> {
        let size_q = (fin_f32(dev_fs, 14.0).clamp(1.0, 1024.0) * 4.0).round() as u16;
        let slant_q = (fin_f32(skew_deg, 0.0).clamp(-30.0, 30.0) * 2.0).round() as i8;
        let flags = u8::from(embolden) | (u8::from(hint_grid) << 1);
        let var_hash = if normalized_coords.is_empty() {
            0
        } else {
            hash_coords(normalized_coords)
        };
        let packed = (font_key.1 as u64)
            | ((size_q as u64) << 32)
            | (((slant_q as u8) as u64) << 48)
            | ((flags as u64) << 56);
        let ck = (font_key.0.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ packed.wrapping_mul(0xBF58_476D_1CE4_E5B9)
            ^ var_hash)
            .max(1);
        if self.last_cap.0 == ck {
            return self.last_cap.1.is_finite().then_some(self.last_cap.1);
        }
        self.lookup_or_compute_latin_cap_mid_px(
            font,
            font_key,
            size_q,
            slant_q,
            flags,
            var_hash,
            ck,
            normalized_coords,
            gpu_fence,
        )
    }

    #[inline(never)]
    fn lookup_or_compute_latin_cap_mid_px(
        &mut self,
        font: &FontData,
        font_key: FontKey,
        size_q: u16,
        slant_q: i8,
        flags: u8,
        var_hash: u64,
        ck: u64,
        normalized_coords: &[i16],
        gpu_fence: u64,
    ) -> Option<f32> {
        for &(k, v) in &self.cap_mid_cache {
            if k == ck {
                self.last_cap = (ck, v);
                return v.is_finite().then_some(v);
            }
        }
        let mut probe = GlyphKey {
            font_key,
            glyph_id: 0,
            size_q,
            subpx_x: 0,
            slant_q,
            flags,
            var_hash,
        };
        self.compute_latin_cap_mid_px(font, &mut probe, ck, normalized_coords, gpu_fence)
    }

    fn ink_y_centroid(&self, e: AtlasEntry) -> f32 {
        if e.kind == AtlasKind::Mask
            && let Some((AtlasKind::Mask, size, _, _, pixels)) = self.page_info(e.page)
        {
            let stride = size as usize;
            let x0 = e.x as usize;
            let x1 = x0 + e.width as usize;
            let bearing_y = e.bearing_y as f64;
            let mut w_sum = 0.0f64;
            let mut wy_sum = 0.0f64;
            for row in 0..e.height as usize {
                let off = (e.y as usize + row) * stride;
                let row_sum: u32 = pixels[off + x0..off + x1]
                    .iter()
                    .map(|&a| u32::from(a))
                    .sum();
                if row_sum > 0 {
                    let row_w = row_sum as f64;
                    let y_up = bearing_y - (row as f64 + 0.5);
                    w_sum += row_w;
                    wy_sum += row_w * y_up;
                }
            }
            if w_sum > 0.0 {
                return (wy_sum / w_sum) as f32;
            }
        }
        e.bearing_y as f32 - e.height as f32 * 0.5
    }

    #[cold]
    #[inline(never)]
    fn compute_latin_cap_mid_px(
        &mut self,
        font: &FontData,
        probe: &mut GlyphKey,
        ck: u64,
        normalized_coords: &[i16],
        gpu_fence: u64,
    ) -> Option<f32> {
        let gid = SkrifaFontRef::from_index(font.data.as_ref(), font.index)
            .ok()
            .and_then(|f| f.charmap().map('I').or_else(|| f.charmap().map('H')))
            .and_then(|g| u16::try_from(g.to_u32()).ok())
            .filter(|&g| g != 0);
        let mid = if let Some(gid) = gid {
            probe.glyph_id = gid;
            match self.get_or_rasterize(font, *probe, normalized_coords, gpu_fence) {
                Some(e) if e.width > 0 && e.height > 0 => self.ink_y_centroid(e),
                _ => f32::NAN,
            }
        } else {
            f32::NAN
        };
        self.cap_mid_cache[self.cap_mid_cursor] = (ck, mid);
        self.cap_mid_cursor = (self.cap_mid_cursor + 1) & 7;
        self.last_cap = (ck, mid);
        mid.is_finite().then_some(mid)
    }

    #[inline]
    pub fn get_or_rasterize(
        &mut self,
        font_data: &FontData,
        key: GlyphKey,
        normalized_coords: &[i16],
        _gpu_fence: u64,
    ) -> Option<AtlasEntry> {
        if let Some(&opt) = self.glyph_map.get(&key) {
            let entry = opt?;
            self.pages[entry.page as usize].last_used_frame = self.current_frame;
            return Some(entry);
        }
        self.rasterize_miss_with_font(font_data, key, normalized_coords)
    }

    #[cold]
    #[inline(never)]
    fn rasterize_miss_with_font(
        &mut self,
        font_data: &FontData,
        key: GlyphKey,
        normalized_coords: &[i16],
    ) -> Option<AtlasEntry> {
        let blob = &font_data.data;
        let retain_fn = || -> Arc<dyn AsRef<[u8]> + Send + Sync> { Arc::new(blob.clone()) };
        self.rasterize_with_key(
            key,
            blob.id(),
            font_data.index,
            blob.as_ref(),
            Some(&retain_fn),
            normalized_coords,
        )
    }

    pub fn rasterize_or_cache(
        &mut self,
        font_id: u64,
        face_index: u32,
        font_bytes: &[u8],
        font_arc_retain: Option<RetainFontBlobFn<'_>>,
        glyph_id: u16,
        size_px: f32,
        subpx_x: u8,
        skew_deg: f32,
        embolden: bool,
        hint_grid: bool,
        normalized_coords: &[i16],
    ) -> Option<AtlasEntry> {
        let key = GlyphKey::new(
            (font_id, face_index),
            glyph_id,
            size_px,
            subpx_x,
            skew_deg,
            embolden,
            hint_grid,
            normalized_coords,
        );
        self.rasterize_with_key(
            key,
            font_id,
            face_index,
            font_bytes,
            font_arc_retain,
            normalized_coords,
        )
    }

    fn rasterize_with_key(
        &mut self,
        key: GlyphKey,
        font_id: u64,
        face_index: u32,
        font_bytes: &[u8],
        font_arc_retain: Option<RetainFontBlobFn<'_>>,
        normalized_coords: &[i16],
    ) -> Option<AtlasEntry> {
        if let Some(&opt) = self.glyph_map.get(&key) {
            let entry = opt?;
            self.pages[entry.page as usize].last_used_frame = self.current_frame;
            return Some(entry);
        }
        let size = (key.size_q as f32 * 0.25).max(0.25);
        let skew_deg = key.slant_q as f32 * 0.5;
        let hint_grid = key.hint_grid();
        let embolden = key.embolden();
        if self.font_has_color_tables(key.font_key, font_bytes, face_index)
            && let Some(fref) = SwashFontRef::from_index(font_bytes, face_index as usize)
        {
            let mut scaler = self
                .scale_cx
                .builder(fref)
                .size(size)
                .hint(hint_grid)
                .normalized_coords(normalized_coords)
                .build();
            let mut render = Render::new(&[
                Source::ColorOutline(0),
                Source::ColorBitmap(StrikeWith::BestFit),
            ]);
            render.format(Format::Alpha);
            render.offset(Vector::new(key.subpx_x as f32 * 0.25, 0.0));
            if key.slant_q != 0 {
                render.transform(Some(Transform::skew(
                    Angle::from_radians(-skew_deg.to_radians()),
                    Angle::ZERO,
                )));
            }
            if let Some(img) = render.render(&mut scaler, key.glyph_id)
                && img.content == Content::Color
            {
                let (w, h) = (img.placement.width, img.placement.height);
                if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
                    self.glyph_map.insert(key, None);
                    return None;
                }
                let bx = img.placement.left.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                let by = img.placement.top.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                let mut px = img.data;
                premultiply_linear_srgba8(&mut px);
                let entry = self.alloc_upload(AtlasKind::Color, w as u16, h as u16, bx, by, &px)?;
                self.glyph_map.insert(key, Some(entry));
                return Some(entry);
            }
        }
        normalized_to_user_axes(
            font_bytes,
            face_index,
            normalized_coords,
            &mut self.axis_scratch,
        );
        let req = GlyphRasterRequest {
            font: FontBlobRef {
                id: font_id,
                face_index,
                bytes: font_bytes,
                retain: font_arc_retain,
            },
            glyph_id: key.glyph_id,
            size_px: size,
            subpx_x: key.subpx_x,
            skew_deg,
            embolden,
            hint_grid,
            axis_values: &self.axis_scratch,
        };
        let metrics = match self
            .native_rasterizer
            .rasterize(&req, &mut self.scratch_alpha)
        {
            Some(m) => Some(m),
            None => self.skrifa.rasterize(
                font_id,
                face_index,
                font_bytes,
                key.glyph_id,
                size,
                key.subpx_x,
                skew_deg,
                embolden,
                hint_grid,
                normalized_coords,
                &mut self.scratch_alpha,
            ),
        };
        let Some(m) = metrics else {
            self.glyph_map.insert(key, None);
            return None;
        };
        if m.width == 0 || m.height == 0 {
            self.glyph_map.insert(key, None);
            return None;
        }
        let alpha = std::mem::take(&mut self.scratch_alpha);
        let entry = self.alloc_upload(
            AtlasKind::Mask,
            m.width,
            m.height,
            m.bearing_x,
            m.bearing_y,
            &alpha,
        );
        self.scratch_alpha = alpha;
        let entry = entry?;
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
        pixels: &[u8],
    ) -> Option<AtlasEntry> {
        let bpp = kind.bytes_per_pixel();
        let (pw, ph) = (w.saturating_add(2), h.saturating_add(2));
        if w == 0
            || h == 0
            || pixels.len() < w as usize * h as usize * bpp
            || pw > self.page_size
            || ph > self.page_size
        {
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
                    backing: vec![0u8; s as usize * s as usize * bpp],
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
                let need_len = p.size as usize * p.size as usize * bpp;
                p.kind = kind;
                p.used_height = 0;
                p.allocator.clear();
                p.backing.resize(need_len, 0);
                p.backing.fill(0);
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
            w as usize * bpp,
            pw as usize * bpp,
        );
        let mut padded = vec![0u8; pw as usize * ph as usize * bpp];
        for row in 0..h as usize {
            let (so, doff) = (row * sr, (row + 1) * dr + bpp);
            padded[doff..doff + sr].copy_from_slice(&pixels[so..so + sr]);
            if kind == AtlasKind::Color {
                padded[doff - 4..doff].copy_from_slice(&pixels[so..so + 4]);
                padded[doff + sr..doff + sr + 4].copy_from_slice(&pixels[so + sr - 4..so + sr]);
            }
        }
        if kind == AtlasKind::Color {
            padded.copy_within(dr..dr * 2, 0);
            padded.copy_within(
                h as usize * dr..(h as usize + 1) * dr,
                (h as usize + 1) * dr,
            );
        }
        let page = &mut self.pages[page_idx as usize];
        let stride = page.size as usize * bpp;
        for row in 0..ph as usize {
            let doff = ((y - 1) as usize + row) * stride + (x - 1) as usize * bpp;
            page.backing[doff..doff + dr].copy_from_slice(&padded[row * dr..(row + 1) * dr]);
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
