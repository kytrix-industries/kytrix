use std::{path::Path, sync::Arc};

use bytemuck::{Pod, Zeroable};
use bytes::Bytes;

use crate::{color::premultiply_linear_srgba8, error::RenderError};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuClipEntry {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub parent: i32,
    pub motion_id: u32,
    pub pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct EffectQuad {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub fills: [[f32; 4]; 2],
    pub border_shadow: [[f32; 4]; 2],
    pub metrics: [f32; 6],
    pub meta: [u32; 6],
}

impl EffectQuad {
    pub fn solid(rect: [f32; 4], radii: [f32; 4], color: [f32; 4], clip_id: u32, mid: u32) -> Self {
        Self {
            rect,
            radii,
            fills: [color, [0.0; 4]],
            meta: [0, clip_id, mid, 0, 0, 0],
            ..Default::default()
        }
    }

    pub const fn flags(self) -> u32 {
        self.meta[3]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct BackdropBlurItem {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub blur_px: f32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuAmbientBackdrop {
    pub base_color: [f32; 4],
    pub spot_color: [f32; 4],
    pub top_tint: [f32; 4],
    pub bottom_bounce: [f32; 4],
    pub spot_geom: [f32; 4],
    pub spot_curve: [f32; 4],
    pub frost_params: [f32; 4],
    pub rim_params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TexQuad {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub radii: [f32; 4],
    pub meta: [u32; 4],
}

impl TexQuad {
    pub const MODE_MASK: u32 = 0;
    pub const MODE_COLOR: u32 = 1;
    pub const MODE_IMAGE: u32 = 2;

    pub fn glyph(
        pos: [f32; 2],
        uv_px: [u16; 4],
        atlas_sz: f32,
        color: [f32; 4],
        clip_id: u32,
        motion_id: u32,
        is_color: bool,
    ) -> Self {
        let inv = 1.0 / atlas_sz.max(1.0);
        let [ax, ay, aw, ah] = uv_px.map(f32::from);
        Self {
            rect: [pos[0], pos[1], aw, ah],
            uv: [ax * inv, ay * inv, (ax + aw) * inv, (ay + ah) * inv],
            color,
            radii: [0.0; 4],
            meta: [
                clip_id,
                motion_id,
                if is_color {
                    Self::MODE_COLOR
                } else {
                    Self::MODE_MASK
                },
                0,
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuBrandLoader {
    pub rect: [f32; 4],
    pub opacity: f32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub variant: u32,
}

const _: () = assert!(std::mem::size_of::<GpuBrandLoader>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuChartVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
    pub aa_coord: f32,
    pub aa_feather: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuChartGlow {
    pub bounds: [f32; 4],
    pub color: [f32; 4],
    pub geom_a: [f32; 4],
    pub geom_b: [f32; 4],
    pub geom_c: [f32; 4],
    pub falloff: [f32; 4],
    pub kind: u32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub max_r: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuMotionSlot {
    pub affine_row0: [f32; 4],
    pub affine_row1: [f32; 4],
    pub color_override: [f32; 4],
    pub border_override: [f32; 4],
    pub rect_override: [f32; 4],
    pub params: [f32; 4],
}

impl Default for GpuMotionSlot {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl GpuMotionSlot {
    pub const IDENTITY: Self = Self {
        affine_row0: [1.0, 0.0, 0.0, 0.0],
        affine_row1: [0.0, 1.0, 0.0, 0.0],
        color_override: [0.0; 4],
        border_override: [0.0; 4],
        rect_override: [0.0; 4],
        params: [1.0, 0.0, 0.0, 0.0],
    };

    pub fn without_paint_overrides(mut self) -> Self {
        self.affine_row0[3] = 0.0;
        (
            self.color_override,
            self.border_override,
            self.rect_override,
            self.params,
        ) = (
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [self.params[0], 0.0, 0.0, 0.0],
        );
        self
    }

    pub fn without_opacity(mut self) -> Self {
        self.params[0] = 1.0;
        self
    }

    pub fn without_opacity_and_overrides(mut self) -> Self {
        self.affine_row0[3] = 0.0;
        (
            self.color_override,
            self.border_override,
            self.rect_override,
            self.params,
        ) = ([0.0; 4], [0.0; 4], [0.0; 4], [1.0, 0.0, 0.0, 0.0]);
        self
    }

    pub fn custom_scalar(&self) -> f32 {
        self.affine_row0[3]
    }

    pub fn has_rect_override(&self) -> bool {
        self.params[3] > 0.5
    }

    pub fn opacity(&self) -> f32 {
        self.params[0]
    }

    pub fn affine_raw(&self) -> [f32; 6] {
        [
            self.affine_row0[0],
            self.affine_row0[1],
            self.affine_row0[2],
            self.affine_row1[0],
            self.affine_row1[1],
            self.affine_row1[2],
        ]
    }

    pub fn is_affine_identity_raw(m: [f32; 6]) -> bool {
        (m[0] - 1.0).abs() < 1e-6
            && m[1].abs() < 1e-6
            && m[2].abs() < 1e-6
            && m[3].abs() < 1e-6
            && (m[4] - 1.0).abs() < 1e-6
            && m[5].abs() < 1e-6
    }

    pub fn transform_rect_with_raw(rect: [f32; 4], m: [f32; 6]) -> [f32; 4] {
        let (x, y, w, h) = (rect[0], rect[1], rect[2], rect[3]);
        let corners = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)];
        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (cx, cy) in corners {
            let px = m[0] * cx + m[1] * cy + m[2];
            let py = m[3] * cx + m[4] * cy + m[5];
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        [
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Bytes,
}

impl DecodedImage {
    fn checked(width: u32, height: u32, pixels: Bytes) -> Self {
        let ok = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            == Some(pixels.len());
        if ok {
            Self {
                width,
                height,
                pixels,
            }
        } else {
            Self {
                width: 0,
                height: 0,
                pixels: Bytes::new(),
            }
        }
    }

    pub fn from_srgb_rgba8(width: u32, height: u32, mut rgba: Vec<u8>) -> Self {
        premultiply_linear_srgba8(&mut rgba);
        Self::checked(width, height, Bytes::from(rgba))
    }

    pub fn from_linear_premul_srgba8(width: u32, height: u32, pixels: Bytes) -> Self {
        Self::checked(width, height, pixels)
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }
}

#[derive(Clone, Debug, Default)]
pub struct TessellatedChart {
    pub vertices: Vec<GpuChartVertex>,
    pub indices: Vec<u32>,
    pub glows: Vec<GpuChartGlow>,
}

impl TessellatedChart {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn has_content(&self) -> bool {
        !self.indices.is_empty() || !self.glows.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct ChartDrawItem {
    pub clip_id: u32,
    pub motion_id: u32,
    pub tess: Arc<TessellatedChart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexSource {
    Atlas(u16),
    Image(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RenderBatch {
    Quads {
        start: u32,
        count: u32,
    },
    TexQuads {
        start: u32,
        count: u32,
        source: TexSource,
    },
    Chart(u32),
    ChartGlows {
        start: u32,
        count: u32,
    },
    BackdropBlur(u32),
    BrandLoaders {
        start: u32,
        count: u32,
    },
    PushLayer {
        bounds: [f32; 4],
        opacity: f32,
        clip_id: u32,
        motion_id: u32,
    },
    PopLayer,
}

#[derive(Clone, Copy, Debug)]
pub struct FramePacket<'a> {
    pub viewport_px: [u32; 2],
    pub clear_color_linear: [f32; 4],
    pub generation: u64,
    pub ambient_backdrop: Option<GpuAmbientBackdrop>,
    pub clips: &'a [GpuClipEntry],
    pub quads: &'a [EffectQuad],
    pub tex_quads: &'a [TexQuad],
    pub charts: &'a [ChartDrawItem],
    pub chart_glows: &'a [GpuChartGlow],
    pub images: &'a [(ResourceId, Arc<DecodedImage>)],
    pub backdrop_blurs: &'a [BackdropBlurItem],
    pub brand_loaders: &'a [GpuBrandLoader],
    pub items: &'a [RenderBatch],
    pub motion_slots: &'a [GpuMotionSlot],
    pub motion_affine_animated: &'a [bool],
    pub motion_generation: u64,
}

impl Default for FramePacket<'_> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<'a> FramePacket<'a> {
    pub const fn empty() -> Self {
        Self {
            viewport_px: [1, 1],
            clear_color_linear: [0.0, 0.0, 0.0, 1.0],
            generation: 0,
            ambient_backdrop: None,
            clips: &[],
            quads: &[],
            tex_quads: &[],
            charts: &[],
            chart_glows: &[],
            images: &[],
            backdrop_blurs: &[],
            brand_loaders: &[],
            items: &[],
            motion_slots: &[],
            motion_affine_animated: &[],
            motion_generation: 0,
        }
    }

    pub fn motion_slot(&self, id: u32) -> GpuMotionSlot {
        self.motion_slots
            .get(id as usize)
            .copied()
            .unwrap_or(GpuMotionSlot::IDENTITY)
    }

    pub fn is_motion_affine_animated(&self, id: u32) -> bool {
        self.motion_affine_animated
            .get(id as usize)
            .copied()
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug)]
struct TileGrid<T> {
    heads: [u32; 64],
    nodes: Vec<(T, u32)>,
    mask: u64,
}

impl<T: Copy> Default for TileGrid<T> {
    fn default() -> Self {
        Self {
            heads: [u32::MAX; 64],
            nodes: Vec::new(),
            mask: 0,
        }
    }
}

impl<T: Copy> TileGrid<T> {
    fn clear(&mut self) {
        let mut bits = self.mask;
        while bits != 0 {
            self.heads[bits.trailing_zeros() as usize] = u32::MAX;
            bits &= bits - 1;
        }
        self.nodes.clear();
        self.mask = 0;
    }

    fn push(&mut self, mask: u64, val: T) {
        let mut bits = mask;
        while bits != 0 {
            let t = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let idx = self.nodes.len() as u32;
            self.nodes.push((val, self.heads[t]));
            self.heads[t] = idx;
        }
        self.mask |= mask;
    }

    fn any(&self, mask: u64, mut f: impl FnMut(T) -> bool) -> bool {
        let mut bits = self.mask & mask;
        while bits != 0 {
            let mut cur = self.heads[bits.trailing_zeros() as usize];
            bits &= bits - 1;
            while cur != u32::MAX {
                let (v, next) = self.nodes[cur as usize];
                if f(v) {
                    return true;
                }
                cur = next;
            }
        }
        false
    }
}

type BatchScratch = (
    Vec<EffectQuad>,
    Vec<(TexSource, Vec<TexQuad>)>,
    TileGrid<([f32; 4], TexSource)>,
);

#[derive(Clone, Debug, Default)]
pub struct BatchPlan {
    pub quads: Vec<EffectQuad>,
    pub tex_quads: Vec<TexQuad>,
    pub batches: Vec<RenderBatch>,
    pub draw_call_count: usize,
    scratch: BatchScratch,
}

impl BatchPlan {
    pub fn rebuild(&mut self, packet: &FramePacket<'_>) {
        self.quads.clear();
        self.tex_quads.clear();
        self.batches.clear();
        self.draw_call_count = 0;
        let (inv_w, inv_h) = (
            8.0 / packet.viewport_px[0].max(1) as f32,
            8.0 / packet.viewport_px[1].max(1) as f32,
        );
        let mut sc = std::mem::take(&mut self.scratch);
        sc.0.reserve(packet.quads.len());
        sc.2.nodes.reserve(packet.items.len());
        fn push_vec<T>(dst: &mut Vec<T>, src: &mut Vec<T>) {
            if dst.is_empty() {
                std::mem::swap(dst, src);
            } else {
                dst.append(src);
            }
        }
        let flush = |p: &mut Self, sc: &mut BatchScratch| {
            if !sc.0.is_empty() {
                p.batches.push(RenderBatch::Quads {
                    start: p.quads.len() as u32,
                    count: sc.0.len() as u32,
                });
                push_vec(&mut p.quads, &mut sc.0);
                p.draw_call_count += 1;
            }
            for (source, mut qs) in sc.1.drain(..) {
                p.batches.push(RenderBatch::TexQuads {
                    start: p.tex_quads.len() as u32,
                    count: qs.len() as u32,
                    source,
                });
                push_vec(&mut p.tex_quads, &mut qs);
                p.draw_call_count += 1;
            }
            sc.2.clear();
        };
        for &item in packet.items {
            match item {
                RenderBatch::Quads { start, count } => {
                    for &q in &packet.quads[start as usize..(start + count) as usize] {
                        if packet.is_motion_affine_animated(q.meta[2]) {
                            if !sc.1.is_empty() {
                                flush(self, &mut sc);
                            }
                            sc.0.push(q);
                            continue;
                        }
                        if sc.2.mask != 0 {
                            let pad = if q.flags() == 0 {
                                1.0
                            } else {
                                (nn_f32(q.metrics[1]) * 2.5
                                    + fin_f32(q.metrics[2], 0.0).abs()
                                    + fin_f32(q.metrics[4], 0.0)
                                        .abs()
                                        .max(fin_f32(q.metrics[5], 0.0).abs())
                                    + 2.0)
                                    .max(2.0)
                            };
                            let r = xf_rect(
                                [
                                    q.rect[0] - pad,
                                    q.rect[1] - pad,
                                    q.rect[2] + pad * 2.0,
                                    q.rect[3] + pad * 2.0,
                                ],
                                q.meta[2],
                                packet,
                            );
                            if sc
                                .2
                                .any(tile_mask(r, inv_w, inv_h), |(g, _)| overlaps(g, r))
                            {
                                flush(self, &mut sc);
                            }
                        }
                        sc.0.push(q);
                    }
                }
                RenderBatch::TexQuads {
                    start,
                    count,
                    source,
                } => {
                    let sl = &packet.tex_quads[start as usize..(start + count) as usize];
                    if sl
                        .iter()
                        .any(|q| packet.is_motion_affine_animated(q.meta[1]))
                    {
                        flush(self, &mut sc);
                        let s0 = self.tex_quads.len() as u32;
                        self.tex_quads.extend_from_slice(sl);
                        self.batches.push(RenderBatch::TexQuads {
                            start: s0,
                            count: sl.len() as u32,
                            source,
                        });
                        self.draw_call_count += 1;
                        continue;
                    }
                    let Some(r) = tex_bounds(sl, packet) else {
                        continue;
                    };
                    let m = tile_mask(r, inv_w, inv_h);
                    if (sc.1.len() > 1 || (sc.1.len() == 1 && sc.1[0].0 != source))
                        && sc.2.any(m, |(g, s)| s != source && overlaps(g, r))
                    {
                        flush(self, &mut sc);
                    }
                    sc.2.push(m, (r, source));
                    if let Some((_, q)) = sc.1.iter_mut().find(|(s, _)| *s == source) {
                        q.extend_from_slice(sl);
                    } else {
                        let mut v = Vec::with_capacity(if sc.1.is_empty() {
                            packet.tex_quads.len()
                        } else {
                            sl.len()
                        });
                        v.extend_from_slice(sl);
                        sc.1.push((source, v));
                    }
                }
                other => {
                    flush(self, &mut sc);
                    self.batches.push(other);
                    self.draw_call_count +=
                        usize::from(!matches!(other, RenderBatch::PushLayer { .. }));
                }
            }
        }
        flush(self, &mut sc);
        self.scratch = sc;
    }

    pub fn stats(
        &self,
        chart_triangles: usize,
        atlas_upload_bytes: u64,
        frame_time_us: u64,
        backend_name: &'static str,
    ) -> RenderStats {
        let solid_quads = self.quads.iter().filter(|q| q.flags() == 0).count();
        let glyph_quads = self
            .tex_quads
            .iter()
            .filter(|q| q.meta[2] < TexQuad::MODE_IMAGE)
            .count();
        RenderStats {
            draw_calls: self.draw_call_count,
            solid_quads,
            effect_quads: self.quads.len() - solid_quads,
            glyph_quads,
            chart_triangles,
            atlas_upload_bytes,
            frame_time_us,
            backend_name,
            skipped: false,
        }
    }
}

#[inline(always)]
fn fin_f32(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

#[inline(always)]
fn nn_f32(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[inline(always)]
fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn tex_bounds(sl: &[TexQuad], packet: &FramePacket<'_>) -> Option<[f32; 4]> {
    if sl.is_empty() {
        return None;
    }
    let mut tb = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for g in sl {
        let tr = xf_rect(g.rect, g.meta[1], packet);
        tb = [
            tb[0].min(tr[0]),
            tb[1].min(tr[1]),
            tb[2].max(tr[0] + tr[2]),
            tb[3].max(tr[1] + tr[3]),
        ];
    }
    (tb[0].is_finite() && tb[1].is_finite()).then_some([
        tb[0],
        tb[1],
        (tb[2] - tb[0]).max(0.0),
        (tb[3] - tb[1]).max(0.0),
    ])
}

#[inline(always)]
fn xf_rect(rect: [f32; 4], mid: u32, packet: &FramePacket<'_>) -> [f32; 4] {
    if mid == 0 || packet.motion_slots.is_empty() {
        return rect;
    }
    let m = packet.motion_slot(mid).affine_raw();
    if GpuMotionSlot::is_affine_identity_raw(m) {
        return rect;
    }
    GpuMotionSlot::transform_rect_with_raw(rect, m)
}

#[inline(always)]
fn tile_mask(r: [f32; 4], inv_w: f32, inv_h: f32) -> u64 {
    if r[2] <= 0.0 || r[3] <= 0.0 {
        return 0;
    }
    if !r.iter().all(|v| v.is_finite()) {
        return u64::MAX;
    }
    let cl = |v: f32| (v.floor() as i32).clamp(0, 7) as u32;
    let (x0, x1, y0, y1) = (
        cl(r[0] * inv_w),
        cl((r[0] + r[2]) * inv_w),
        cl(r[1] * inv_h),
        cl((r[1] + r[3]) * inv_h),
    );
    let row = ((1u64 << (x1 - x0 + 1)) - 1) << x0;
    (y0..=y1).fold(0u64, |m, y| m | (row << (y * 8)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Copy, Debug)]
pub struct AtlasPageRef<'a> {
    pub kind: AtlasKind,
    pub size: u16,
    pub epoch: u64,
    pub revision: u64,
    pub pixels: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct AtlasDirtyRectRef<'a> {
    pub page: u16,
    pub epoch: u64,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub pixels: &'a [u8],
}

pub trait AtlasSource {
    fn current_seq(&self) -> u64;
    fn page_size(&self) -> u16;
    fn page_count(&self) -> usize;
    fn page_ref(&self, page: u16) -> Option<AtlasPageRef<'_>>;
    fn page_used_height(&self, page: u16) -> Option<u16> {
        self.page_ref(page).map(|p| p.size)
    }
    fn for_each_dirty_rect_since(
        &self,
        after_seq: u64,
        f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderDamage {
    Empty,
    Partial([u32; 4]),
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuTelemetry {
    pub command_allocators: usize,
    pub max_in_flight: usize,
    pub committed_gpu_bytes: u64,
    pub gpu_alloc_count: u64,
    pub partial_scissor_frames: u64,
    pub full_render_frames: u64,
    pub swapchain_recreate_count: u64,
    pub resize_buffers_count: u64,
    pub dirty_present_count: u64,
    pub current_max_latency: u32,
    pub last_gpu_time_us: f64,
    pub upload_arena_reallocs: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub draw_calls: usize,
    pub solid_quads: usize,
    pub effect_quads: usize,
    pub glyph_quads: usize,
    pub chart_triangles: usize,
    pub atlas_upload_bytes: u64,
    pub frame_time_us: u64,
    pub backend_name: &'static str,
    pub skipped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDiffMetrics {
    pub max_channel_diff: u8,
    pub mean_abs_diff: f32,
    pub differing_pixels: usize,
    pub total_pixels: usize,
}

impl ImageDiffMetrics {
    pub fn differing_ratio(&self) -> f32 {
        if self.total_pixels == 0 {
            0.0
        } else {
            self.differing_pixels as f32 / self.total_pixels as f32
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RegionStats {
    pub pixel_count: usize,
    pub mean_rgba: [f32; 4],
    pub non_bg_pixels: usize,
    pub min_luma: u8,
    pub max_luma: u8,
}

impl RegionStats {
    pub fn non_bg_ratio(&self) -> f32 {
        if self.pixel_count == 0 {
            0.0
        } else {
            self.non_bg_pixels as f32 / self.pixel_count as f32
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel_at(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let o = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[o..o + 4].try_into().unwrap_or([0; 4])
    }

    pub fn region_stats(
        &self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        bg: [u8; 4],
        tol: u8,
    ) -> RegionStats {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return RegionStats::default();
        }
        let (mut sum, mut count, mut non_bg) = ([0u64; 4], 0usize, 0usize);
        let (mut min_luma, mut max_luma) = (255u8, 0u8);
        for py in y0..y1 {
            for px_x in x0..x1 {
                let p = self.pixel_at(px_x, py);
                for c in 0..4 {
                    sum[c] += p[c] as u64;
                }
                let luma = ((p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8) as u8;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
                let diff = p[0]
                    .abs_diff(bg[0])
                    .max(p[1].abs_diff(bg[1]))
                    .max(p[2].abs_diff(bg[2]))
                    .max(p[3].abs_diff(bg[3]));
                non_bg += usize::from(diff > tol);
                count += 1;
            }
        }
        let denom = count as f32;
        RegionStats {
            pixel_count: count,
            mean_rgba: [
                sum[0] as f32 / denom,
                sum[1] as f32 / denom,
                sum[2] as f32 / denom,
                sum[3] as f32 / denom,
            ],
            non_bg_pixels: non_bg,
            min_luma,
            max_luma,
        }
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), RenderError> {
        self.save_png_path(path.as_ref())
    }

    fn save_png_path(&self, path: &Path) -> Result<(), RenderError> {
        if let Some(p) = path.parent()
            && !p.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(p);
        }
        image::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| RenderError::Readback("invalid image buffer size".into()))?
            .save(path)
            .map_err(|e| RenderError::Readback(e.to_string().into()))
    }

    pub fn diff(&self, other: &Self, tol: u8) -> Result<ImageDiffMetrics, RenderError> {
        if (self.width, self.height) != (other.width, other.height) {
            return Err(RenderError::Readback(
                "image dimensions do not match".into(),
            ));
        }
        let total = self.width as usize * self.height as usize;
        let (mut max_diff, mut sum_diff, mut diff_pixels) = (0u8, 0u64, 0usize);
        for (a, b) in self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(other.pixels.as_chunks::<4>().0)
        {
            let d = [0, 1, 2, 3].map(|i| a[i].abs_diff(b[i]));
            let m = d[0].max(d[1]).max(d[2]).max(d[3]);
            max_diff = max_diff.max(m);
            diff_pixels += usize::from(m > tol);
            sum_diff += d.iter().map(|&v| v as u64).sum::<u64>();
        }
        Ok(ImageDiffMetrics {
            max_channel_diff: max_diff,
            mean_abs_diff: if total > 0 {
                sum_diff as f32 / (total as f32 * 4.0)
            } else {
                0.0
            },
            differing_pixels: diff_pixels,
            total_pixels: total,
        })
    }
}
