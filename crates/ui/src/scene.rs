use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::{
    animation::{MotionTable, NodeMotionSnapshot},
    app::Window,
    chart::{GpuChartGlow, TessellatedChart},
    color::Color,
    headless::RenderStats,
    kit::icon::{IconName, rasterize_icon},
    math::{Affine2D, CornerRadii, LogicalRect, Vec2, fin_f32, nn_f32, px, snap_hairline_px},
    resources::{DecodedImage, ImageFit, ResourceId},
    style::{CanvasBackdrop, Clip, GradientKind, NodeStateStyle, ShadowStyle, VisualStyle},
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey},
        shaper::{ShapedLine, ShapedParagraph, TextAlign, TextShaper},
    },
    tree::{Hitbox, HitboxList, NodeId, NodeKind},
};

macro_rules! gpu_structs {
    ($($name:ident { $($f:ident: $t:ty),* $(,)? })*) => {
        $(#[repr(C)] #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)] pub struct $name { $(pub $f: $t,)* })*
    };
}

gpu_structs! {
    GpuClipEntry { rect: [f32; 4], radii: [f32; 4], parent: i32, motion_id: u32, pad: [u32; 2] }
    EffectQuad { rect: [f32; 4], radii: [f32; 4], fills: [[f32; 4]; 2], border_shadow: [[f32; 4]; 2], metrics: [f32; 6], meta: [u32; 6] }
    BackdropBlurItem { rect: [f32; 4], radii: [f32; 4], blur_px: f32, clip_id: u32, motion_id: u32, pad: u32 }
    GpuAmbientBackdrop { base_color: [f32; 4], spot_color: [f32; 4], top_tint: [f32; 4], bottom_bounce: [f32; 4], spot_geom: [f32; 4], spot_curve: [f32; 4], frost_params: [f32; 4], rim_params: [f32; 4] }
    TexQuad { rect: [f32; 4], uv: [f32; 4], color: [f32; 4], radii: [f32; 4], meta: [u32; 4] }
    GpuBrandLoader { rect: [f32; 4], opacity: f32, clip_id: u32, motion_id: u32, variant: u32 }
}

const _: () = assert!(std::mem::size_of::<GpuBrandLoader>() == 32);

impl GpuAmbientBackdrop {
    pub fn from_style(backdrop: CanvasBackdrop, dpr: f32) -> Self {
        let scale = fin_f32(dpr, 1.0).max(1.0);
        let sp = backdrop.spotlight;
        let fr = backdrop.frost;
        let bounce_rgb = fr.bottom_bounce.to_premul_linear();
        let bounce_gain = nn_f32(fr.bottom_bounce_intensity).min(4.0);
        Self {
            base_color: backdrop.base.to_premul_linear(),
            spot_color: sp.color.to_premul_linear(),
            top_tint: fr.top_tint.to_premul_linear(),
            bottom_bounce: [
                bounce_rgb[0] * bounce_gain,
                bounce_rgb[1] * bounce_gain,
                bounce_rgb[2] * bounce_gain,
                nn_f32(fr.bottom_arch).min(1.0),
            ],
            spot_geom: [
                fin_f32(sp.origin_norm.x, 0.5),
                fin_f32(sp.origin_norm.y, 0.0),
                1.0 / fin_f32(sp.spread_norm.x, 1.0).max(0.05),
                1.0 / fin_f32(sp.spread_norm.y, 1.0).max(0.05),
            ],
            spot_curve: [
                nn_f32(sp.core_intensity).min(2.0),
                nn_f32(sp.glow_intensity).min(2.0),
                fin_f32(sp.falloff_power, 1.6).clamp(0.25, 8.0),
                scale,
            ],
            frost_params: [
                nn_f32(fr.top_height.0) * scale,
                nn_f32(fr.bottom_height.0) * scale,
                nn_f32(fr.top_diffusion).min(2.0),
                nn_f32(fr.grain).min(0.15),
            ],
            rim_params: [
                nn_f32(fr.top_rim).min(2.0),
                nn_f32(fr.bottom_rim).min(2.0),
                fin_f32(fr.rim_width.0, 1.8).max(0.5) * scale,
                0.0,
            ],
        }
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexSource {
    Atlas(u16),
    Image(u32),
}

#[derive(Clone, Debug)]
pub struct ChartDrawItem {
    pub clip_id: u32,
    pub motion_id: u32,
    pub tess: Arc<TessellatedChart>,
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

#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub generation: u64,
    pub viewport_px: [u32; 2],
    pub clear_color: Color,
    pub ambient_backdrop: Option<GpuAmbientBackdrop>,
    pub clips: Vec<GpuClipEntry>,
    pub quads: Vec<EffectQuad>,
    pub tex_quads: Vec<TexQuad>,
    pub charts: Vec<ChartDrawItem>,
    pub chart_glows: Vec<GpuChartGlow>,
    pub images: Vec<(ResourceId, Arc<DecodedImage>)>,
    pub backdrop_blurs: Vec<BackdropBlurItem>,
    pub brand_loaders: Vec<GpuBrandLoader>,
    pub items: Vec<RenderBatch>,
    clip_stack: Vec<u32>,
}

impl DisplayList {
    pub fn new() -> Self {
        let mut dl = Self::default();
        dl.reset([1, 1], Color::BLACK);
        dl
    }
    pub fn reset(&mut self, vp: [u32; 2], clear: Color) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.viewport_px = [vp[0].max(1), vp[1].max(1)];
        self.clear_color = clear;
        self.ambient_backdrop = None;
        self.clips.clear();
        self.quads.clear();
        self.tex_quads.clear();
        self.charts.clear();
        self.chart_glows.clear();
        self.images.clear();
        self.backdrop_blurs.clear();
        self.brand_loaders.clear();
        self.items.clear();
        self.clip_stack.clear();
        self.clips.push(GpuClipEntry {
            rect: [
                0.0,
                0.0,
                self.viewport_px[0] as f32,
                self.viewport_px[1] as f32,
            ],
            parent: -1,
            ..Default::default()
        });
        self.clip_stack.push(0);
    }
    pub fn current_clip(&self) -> u32 {
        self.clip_stack.last().copied().unwrap_or(0)
    }
    pub fn push_clip(&mut self, r: [f32; 4], radii: [f32; 4], motion_id: u32) -> u32 {
        let id = self.clips.len() as u32;
        self.clips.push(GpuClipEntry {
            rect: [
                fin_f32(r[0], 0.0),
                fin_f32(r[1], 0.0),
                nn_f32(r[2]),
                nn_f32(r[3]),
            ],
            radii: radii.map(nn_f32),
            parent: self.current_clip() as i32,
            motion_id,
            pad: [0; 2],
        });
        self.clip_stack.push(id);
        id
    }
    pub fn pop_clip(&mut self) {
        if self.clip_stack.len() > 1 {
            self.clip_stack.pop();
        }
    }
    pub fn emit_quad(&mut self, mut q: EffectQuad) {
        q.meta[1] = self.current_clip();
        let idx = self.quads.len() as u32;
        self.quads.push(q);
        if let Some(RenderBatch::Quads { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::Quads {
                start: idx,
                count: 1,
            });
        }
    }
    pub fn emit_tex_quad(&mut self, mut q: TexQuad, source: TexSource) {
        q.meta[0] = self.current_clip();
        let idx = self.tex_quads.len() as u32;
        self.tex_quads.push(q);
        if let Some(RenderBatch::TexQuads {
            start,
            count,
            source: s,
        }) = self.items.last_mut()
            && *start + *count == idx
            && *s == source
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::TexQuads {
                start: idx,
                count: 1,
                source,
            });
        }
    }
    pub fn emit_chart(&mut self, mut c: ChartDrawItem) {
        if !c.tess.is_empty() {
            c.clip_id = self.current_clip();
            self.items
                .push(RenderBatch::Chart(self.charts.len() as u32));
            self.charts.push(c);
        }
    }
    pub fn emit_chart_glow(&mut self, mut g: GpuChartGlow) {
        g.clip_id = self.current_clip();
        let idx = self.chart_glows.len() as u32;
        self.chart_glows.push(g);
        if let Some(RenderBatch::ChartGlows { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::ChartGlows {
                start: idx,
                count: 1,
            });
        }
    }
    pub fn emit_backdrop_blur(&mut self, item: BackdropBlurItem) {
        self.items
            .push(RenderBatch::BackdropBlur(self.backdrop_blurs.len() as u32));
        self.backdrop_blurs.push(item);
    }
    pub fn emit_brand_loader(&mut self, mut item: GpuBrandLoader) {
        item.clip_id = self.current_clip();
        let idx = self.brand_loaders.len() as u32;
        self.brand_loaders.push(item);
        if let Some(RenderBatch::BrandLoaders { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::BrandLoaders {
                start: idx,
                count: 1,
            });
        }
    }
    pub fn push_layer(&mut self, bounds: [f32; 4], opacity: f32, motion_id: u32) {
        let clip_id = self.current_clip();
        self.items.push(RenderBatch::PushLayer {
            bounds,
            opacity: fin_f32(opacity, 1.0).clamp(0.0, 1.0),
            clip_id,
            motion_id,
        });
    }
    pub fn pop_layer(&mut self) {
        self.items.push(RenderBatch::PopLayer);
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
    pub fn rebuild(&mut self, dl: &DisplayList, motion: Option<&MotionTable>) {
        self.quads.clear();
        self.tex_quads.clear();
        self.batches.clear();
        self.draw_call_count = 0;
        let (inv_w, inv_h) = (
            8.0 / dl.viewport_px[0].max(1) as f32,
            8.0 / dl.viewport_px[1].max(1) as f32,
        );
        let mut sc = std::mem::take(&mut self.scratch);
        sc.0.reserve(dl.quads.len());
        sc.2.nodes.reserve(dl.items.len());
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
        for &item in &dl.items {
            match item {
                RenderBatch::Quads { start, count } => {
                    for &q in &dl.quads[start as usize..(start + count) as usize] {
                        if motion.is_some_and(|m| m.is_affine_animated(q.meta[2])) {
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
                                motion,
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
                    let sl = &dl.tex_quads[start as usize..(start + count) as usize];
                    if motion.is_some_and(|m| sl.iter().any(|q| m.is_affine_animated(q.meta[1]))) {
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
                    let Some(r) = tex_bounds(sl, motion) else {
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
                            dl.tex_quads.len()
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

    pub(crate) fn stats(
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
fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn tex_bounds(sl: &[TexQuad], m: Option<&MotionTable>) -> Option<[f32; 4]> {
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
        let tr = xf_rect(g.rect, g.meta[1], m);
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
fn xf_rect(rect: [f32; 4], mid: u32, motion: Option<&MotionTable>) -> [f32; 4] {
    if mid == 0 {
        return rect;
    }
    let Some(t) = motion else {
        return rect;
    };
    let aff = t.get(mid).affine();
    if aff.is_identity() {
        return rect;
    }
    let r = aff.transform_rect(lrect(rect));
    [r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0]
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

#[inline]
fn lrect(r: [f32; 4]) -> LogicalRect {
    LogicalRect::new(px(r[0]), px(r[1]), px(r[2]), px(r[3]))
}
#[inline]
fn premul_opt(c: Color, op: f32) -> [f32; 4] {
    c.with_opacity(op).to_premul_linear()
}
#[inline]
fn hits_aabb(r: [f32; 4], a: [f32; 4]) -> bool {
    r[0] + r[2] > a[0] && r[0] < a[2] && r[1] + r[3] > a[1] && r[1] < a[3]
}

#[derive(Clone, Copy)]
struct PaintWalk {
    scroll: Vec2,
    tf: Affine2D,
    op: f32,
    inherit_slot: u32,
    hit_clip: u32,
    clip_aabb: [f32; 4],
}

struct Painter<'a> {
    w: &'a mut Window,
    shaper: &'a mut TextShaper,
    atlas: &'a mut GlyphAtlas,
    kids_buf: Vec<NodeId>,
    focused_node: Option<NodeId>,
    focus_visible: bool,
    caret_visible: bool,
    dpr: f32,
    gpu_fence: u64,
}

pub(crate) fn paint_scene(
    w: &mut Window,
    shaper: &mut TextShaper,
    atlas: &mut GlyphAtlas,
    caret_visible: bool,
    gpu_fence: u64,
) {
    let vp = w.viewport_px();
    let (focused_node, focus_visible, dpr, root, clear_color, backdrop) = (
        w.interaction().focus.focused(),
        w.interaction().focus.focus_visible(),
        w.scale().value().max(1.0),
        w.tree().root(),
        w.clear_color(),
        w.canvas_backdrop().copied(),
    );
    w.display_list_mut().reset(vp, clear_color);
    w.display_list_mut().ambient_backdrop =
        backdrop.map(|b| GpuAmbientBackdrop::from_style(b, dpr));
    w.hitboxes_mut().clear();
    w.motion_mut().clear();
    Painter {
        w,
        shaper,
        atlas,
        kids_buf: Vec::with_capacity(256),
        focused_node,
        focus_visible,
        caret_visible,
        dpr,
        gpu_fence,
    }
    .paint_node(
        root,
        PaintWalk {
            scroll: Vec2::ZERO,
            tf: Affine2D::IDENTITY,
            op: 1.0,
            inherit_slot: 0,
            hit_clip: HitboxList::NO_CLIP,
            clip_aabb: [0.0, 0.0, vp[0] as f32, vp[1] as f32],
        },
    );
}

impl Painter<'_> {
    fn emit_solid(&mut self, r: [f32; 4], radii: [f32; 4], col: [f32; 4], mid: u32) {
        let cid = self.w.display_list().current_clip();
        self.w
            .display_list_mut()
            .emit_quad(EffectQuad::solid(r, radii, col, cid, mid));
    }

    fn paint_node(&mut self, node: NodeId, w: PaintWalk) {
        if w.op <= 0.0 {
            return;
        }
        let (clip, geom, vis, kind, child_cnt, ptr_ev, enabled, cursor) = {
            let c = self.w.tree().slot(node).expect("live node");
            if c.layout_style.taffy.display == taffy::style::Display::None
                || c.geometry.overflow_hidden
                || !c.inherited_style.visible
                || c.visual_style.opacity.clamp(0.0, 1.0) <= 0.0
            {
                return;
            }
            (
                c.layout_style.clip,
                c.geometry,
                Arc::clone(&c.visual_style),
                c.kind,
                c.children.len(),
                c.inherited_style.pointer_events
                    && !c.rare.as_deref().is_some_and(|r| r.pointer_transparent),
                c.inherited_style.enabled,
                c.inherited_style.cursor,
            )
        };
        let (dpr, node_op) = (self.dpr, vis.opacity.clamp(0.0, 1.0));
        let dr = [
            geom.physical_rect[0] - (w.scroll.x * dpr).round(),
            geom.physical_rect[1] - (w.scroll.y * dpr).round(),
            geom.physical_rect[2],
            geom.physical_rect[3],
        ];
        let lr = lrect(dr.map(|v| v / dpr));
        let st = (!self.w.state_styles().is_empty())
            .then(|| self.w.state_styles().get(&node).cloned())
            .flatten();
        let static_tf = vis.transform.to_affine(lr);
        let has_static_tf = !static_tf.is_identity();
        let has_bd = vis.backdrop_blur.0 > 0.0;
        let (snap, has_binding) = match self.w.timeline().node_motion_state(node) {
            Some((s, _)) => (s, true),
            None => (NodeMotionSnapshot::IDENTITY, false),
        };
        let anim_layer = snap.opacity.is_some_and(|o| o < 0.999)
            || self.w.timeline().node_has_active_opacity(node);
        let layer = !has_bd && child_cnt > 0 && (node_op < 0.999 || anim_layer);
        let need_slot =
            has_binding || st.is_some() || has_static_tf || (layer && w.inherit_slot != 0);
        let (own_slot, inherit_slot, layer_slot) = if need_slot {
            let affine_anim = self.w.timeline().node_has_affine_track(node);
            let static_phys = if has_static_tf {
                Affine2D {
                    tx: static_tf.tx * dpr,
                    ty: static_tf.ty * dpr,
                    ..static_tf
                }
            } else {
                Affine2D::IDENTITY
            };
            self.w.motion_mut().bind_node_full(
                node,
                w.inherit_slot,
                Vec2::new(dr[0] + dr[2] * 0.5, dr[1] + dr[3] * 0.5),
                dpr,
                snap,
                affine_anim,
                dr,
                static_phys,
                layer,
            )
        } else {
            (w.inherit_slot, w.inherit_slot, w.inherit_slot)
        };
        let world_tf = if own_slot != 0 {
            self.w.motion().logical_affine(own_slot, dpr)
        } else {
            w.tf
        };
        let untr = own_slot == 0 && world_tf.is_identity();
        let on_screen = !untr || snap.rect_override().is_some() || hits_aabb(dr, w.clip_aabb);
        let has_out = vis.shadow.is_some()
            || vis.focus_ring.is_some()
            || st
                .as_ref()
                .is_some_and(|s| s.focus_ring.is_some() || s.targets().any(|t| t.shadow.is_some()));
        if untr && !on_screen && !has_out && clip != Clip::None && self.w.editors().is_empty() {
            return;
        }
        let eff_op = if layer { 1.0 } else { w.op * node_op };
        if layer {
            self.w
                .display_list_mut()
                .push_layer(dr, node_op * w.op, layer_slot);
        }
        let radii = vis.corner_radius;
        let min_half = dr[2].min(dr[3]) * 0.5;
        let dev_r = radii.to_array().map(|r| {
            if r <= 0.0 {
                0.0
            } else {
                let scaled = r * dpr;
                if scaled >= min_half {
                    scaled
                } else {
                    scaled.round().max(1.0)
                }
            }
        });
        if ptr_ev {
            let rect_ov = snap.rect_override();
            let hit_local = rect_ov.map_or(lr, lrect);
            self.w.hitboxes_mut().push(Hitbox {
                node,
                local_rect: hit_local,
                base_local_rect: lr,
                has_rect_override: rect_ov.is_some(),
                world_aabb: if world_tf.is_identity() {
                    hit_local
                } else {
                    world_tf.transform_rect(hit_local)
                },
                world_transform: world_tf,
                corner_radii: radii,
                clip_id: w.hit_clip,
                motion_id: own_slot,
                pointer_events: true,
                enabled,
                cursor,
            });
        }
        let is_image = matches!(kind, NodeKind::Image(_));
        if on_screen || has_out || has_bd {
            let active_shadow = (!is_image)
                .then(|| self.w.resolved_state_shadow(node))
                .flatten();
            self.emit_box_visual(
                &vis,
                (!is_image).then_some(st.as_ref()).flatten(),
                active_shadow,
                &snap,
                dr,
                dev_r,
                eff_op,
                if is_image { inherit_slot } else { own_slot },
                !is_image,
            );
        }
        let (clip_pushed, child_hc, child_aabb) = match clip {
            Clip::None => (
                false,
                w.hit_clip,
                if untr {
                    w.clip_aabb
                } else {
                    [-1e9, -1e9, 1e9, 1e9]
                },
            ),
            Clip::Bounds | Clip::Rounded(_) => {
                let r = match clip {
                    Clip::Rounded(cr) => cr,
                    _ => CornerRadii::ZERO,
                };
                self.w.display_list_mut().push_clip(
                    dr,
                    r.to_array().map(|v| {
                        if v <= 0.0 {
                            0.0
                        } else {
                            let scaled = v * dpr;
                            if scaled >= min_half {
                                scaled
                            } else {
                                scaled.round().max(1.0)
                            }
                        }
                    }),
                    inherit_slot,
                );
                let hc = self
                    .w
                    .hitboxes_mut()
                    .push_clip(w.hit_clip, lr, r, world_tf, inherit_slot);
                let aabb = if untr {
                    [
                        w.clip_aabb[0].max(dr[0]),
                        w.clip_aabb[1].max(dr[1]),
                        w.clip_aabb[2].min(dr[0] + dr[2]),
                        w.clip_aabb[3].min(dr[1] + dr[3]),
                    ]
                } else {
                    [-1e9, -1e9, 1e9, 1e9]
                };
                (true, hc, aabb)
            }
        };
        match kind {
            NodeKind::Text(_) if on_screen || self.w.text_to_editor().contains_key(&node) => {
                self.paint_text(
                    node,
                    geom.local_rect.size.width.0,
                    lr,
                    dr,
                    eff_op,
                    inherit_slot,
                );
            }
            NodeKind::Image(_) if on_screen => self.emit_image(node, dr, dev_r, eff_op, own_slot),
            NodeKind::Chart(_) if on_screen => {
                let scale = self.w.scale();
                if let Some(tess) = self
                    .w
                    .charts_mut()
                    .get_or_tessellate(node, lr.origin, scale)
                    && tess.has_content()
                {
                    let clip_id = self.w.display_list().current_clip();
                    if !tess.glows.is_empty() {
                        for &(mut glow) in &tess.glows {
                            glow.motion_id = inherit_slot;
                            self.w.display_list_mut().emit_chart_glow(glow);
                        }
                    }
                    if !tess.is_empty() {
                        self.w.display_list_mut().emit_chart(ChartDrawItem {
                            clip_id,
                            motion_id: inherit_slot,
                            tess,
                        });
                    }
                }
            }
            NodeKind::BrandLoader if on_screen && dr[2] > 0.5 && dr[3] > 0.5 => {
                let variant = u32::from(lr.size.width.0.min(lr.size.height.0) <= 24.0);
                self.w.display_list_mut().emit_brand_loader(GpuBrandLoader {
                    rect: dr,
                    opacity: eff_op,
                    clip_id: 0,
                    motion_id: own_slot,
                    variant,
                });
            }
            _ => {}
        }
        if child_cnt > 0 {
            let cw = PaintWalk {
                scroll: self.w.scroll().get(node).map_or(w.scroll, |s| {
                    Vec2::new(w.scroll.x + s.offset.x.0, w.scroll.y + s.offset.y.0)
                }),
                tf: world_tf,
                op: eff_op,
                inherit_slot,
                hit_clip: child_hc,
                clip_aabb: child_aabb,
            };
            let base = self.kids_buf.len();
            self.kids_buf
                .extend_from_slice(self.w.tree().children_slice(node));
            let end = self.kids_buf.len();
            if self.kids_buf[base..end]
                .iter()
                .any(|&c| self.w.tree().rare(c).is_some_and(|r| r.z_index != 0))
            {
                let tree = self.w.tree();
                self.kids_buf[base..end].sort_by_key(|&c| tree.rare(c).map_or(0, |r| r.z_index));
            }
            for i in base..end {
                let c = self.kids_buf[i];
                self.paint_node(c, cw);
            }
            self.kids_buf.truncate(base);
        }
        if clip_pushed {
            self.w.display_list_mut().pop_clip();
        }
        let ring = vis.focus_ring.or_else(|| {
            self.focus_visible
                .then_some(st.as_ref())
                .flatten()
                .filter(|s| {
                    self.focused_node.is_some_and(|f| {
                        f == node || (s.match_focus_within && self.w.tree().is_ancestor(node, f))
                    })
                })
                .and_then(|s| s.focus_ring)
        });
        if let Some(ring) = ring
            && ring.width.0 > 0.0
            && !ring.color.is_transparent()
            && dr[2] > 0.5
            && dr[3] > 0.5
        {
            let ring_w = snap_hairline_px(ring.width.0, dpr);
            let ring_o = (ring.offset.0 * dpr).round() + ring_w;
            let mut q = EffectQuad {
                rect: [
                    dr[0] - ring_o,
                    dr[1] - ring_o,
                    dr[2] + ring_o * 2.0,
                    dr[3] + ring_o * 2.0,
                ],
                radii: dev_r.map(|r| {
                    if r >= min_half && min_half > 0.0 {
                        r + ring_o
                    } else if r > 0.0 {
                        (r + ring_o).round()
                    } else {
                        ring_o
                    }
                }),
                metrics: [ring_w, 0.0, 0.0, 0.0, 0.0, 0.0],
                meta: [
                    0,
                    self.w.display_list().current_clip(),
                    inherit_slot,
                    1,
                    0,
                    0,
                ],
                ..Default::default()
            };
            q.border_shadow[0] = premul_opt(ring.color, eff_op);
            self.w.display_list_mut().emit_quad(q);
        }
        if layer {
            self.w.display_list_mut().pop_layer();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_box_visual(
        &mut self,
        vis: &VisualStyle,
        st: Option<&NodeStateStyle>,
        active_shadow: Option<ShadowStyle>,
        snap: &NodeMotionSnapshot,
        dr: [f32; 4],
        dev_r: [f32; 4],
        op: f32,
        motion_id: u32,
        allow_anim_fill: bool,
    ) {
        let (dpr, clip_id) = (self.dpr, self.w.display_list().current_clip());
        if vis.backdrop_blur.0 > 0.0 && dr[2] > 0.5 && dr[3] > 0.5 {
            self.w
                .display_list_mut()
                .emit_backdrop_blur(BackdropBlurItem {
                    rect: dr,
                    radii: dev_r,
                    blur_px: vis.backdrop_blur.0 * dpr,
                    clip_id,
                    motion_id,
                    pad: 0,
                });
        }
        let sh = active_shadow.or(vis.shadow).unwrap_or_default();
        let has_sh = !sh.color.is_transparent() && (sh.blur.0 > 0.0 || sh.spread.0 != 0.0);
        let has_bd = vis.border.width.0 > 0.0 && !vis.border.color.is_transparent();
        let anim_bd =
            snap.border_color.is_some() || st.is_some_and(NodeStateStyle::animates_border);
        let anim_fill = allow_anim_fill
            && (snap.fill.is_some() || st.is_some_and(NodeStateStyle::animates_fill));
        if !(has_sh || has_bd || vis.gradient.is_some() || anim_bd) {
            if !vis.background.is_transparent() || anim_fill {
                self.emit_solid(dr, dev_r, premul_opt(vis.background, op), motion_id);
            }
            return;
        }
        let (fills, gkind, gangle) = if let Some(g) = vis.gradient {
            let (k, a) = match g.kind {
                GradientKind::Horizontal => (1, 0.0),
                GradientKind::Vertical => (2, std::f32::consts::FRAC_PI_2),
                GradientKind::Radial => (3, 0.0),
            };
            ([premul_opt(g.start, op), premul_opt(g.end, op)], k, a)
        } else {
            let bg = if vis.background.is_transparent() {
                [0.0; 4]
            } else {
                premul_opt(vis.background, op)
            };
            ([bg, [0.0; 4]], 0, 0.0)
        };
        let bw_raw = vis.border.width.0;
        let bcol = premul_opt(vis.border.color, op);
        let bw = if bw_raw > 0.0 || anim_bd {
            snap_hairline_px(if bw_raw > 0.0 { bw_raw } else { 1.0 }, dpr)
        } else {
            0.0
        };
        self.w.display_list_mut().emit_quad(EffectQuad {
            rect: dr,
            radii: dev_r,
            fills,
            border_shadow: [bcol, premul_opt(sh.color, op)],
            metrics: [
                bw,
                sh.blur.0.max(0.0) * dpr,
                sh.spread.0 * dpr,
                gangle,
                sh.offset.x.0 * dpr,
                sh.offset.y.0 * dpr,
            ],
            meta: [gkind, clip_id, motion_id, 1, 0, 0],
        });
    }

    fn emit_image(&mut self, node: NodeId, dr: [f32; 4], dev_r: [f32; 4], op: f32, motion_id: u32) {
        if dr[2] <= 0.5 || dr[3] <= 0.5 {
            return;
        }
        let target_px = dr[2].min(dr[3]).round().clamp(1.0, 1024.0) as u32;
        let (rid, dec, fit, tint) = {
            let Some(img) = self.w.images_mut().get_mut(&node) else {
                return;
            };
            if img.image.width == 0 || img.image.height == 0 {
                return;
            }
            if (img.image.width != target_px || img.image.height != target_px)
                && let Some(icon_name) = IconName::from_resource_id(img.resource_id)
            {
                img.image = rasterize_icon(icon_name, target_px);
            }
            (
                img.resource_id,
                Arc::clone(&img.image),
                img.fit,
                premul_opt(img.tint, op),
            )
        };
        let (iw, ih, bw, bh) = (dec.width as f32, dec.height as f32, dr[2], dr[3]);
        let (rect, uv) = match fit {
            ImageFit::Fill => (dr, [0.0, 0.0, 1.0, 1.0]),
            ImageFit::Contain => {
                let s = (bw / iw).min(bh / ih);
                let (rw, rh) = (iw * s, ih * s);
                (
                    [dr[0] + (bw - rw) * 0.5, dr[1] + (bh - rh) * 0.5, rw, rh],
                    [0.0, 0.0, 1.0, 1.0],
                )
            }
            ImageFit::Cover => {
                let s = (bw / iw).max(bh / ih);
                let (us, vs) = (
                    (bw / (iw * s)).clamp(0.0, 1.0),
                    (bh / (ih * s)).clamp(0.0, 1.0),
                );
                let (u0, v0) = ((1.0 - us) * 0.5, (1.0 - vs) * 0.5);
                (dr, [u0, v0, u0 + us, v0 + vs])
            }
        };
        let dl = self.w.display_list_mut();
        let idx = if let Some(pos) = dl.images.iter().position(|(r, d)| {
            *r == rid && (Arc::ptr_eq(d, &dec) || (d.width == dec.width && d.height == dec.height))
        }) {
            pos as u32
        } else {
            let idx = dl.images.len() as u32;
            dl.images.push((rid, dec));
            idx
        };
        dl.emit_tex_quad(
            TexQuad {
                rect,
                uv,
                color: tint,
                radii: dev_r,
                meta: [0, motion_id, TexQuad::MODE_IMAGE, 0],
            },
            TexSource::Image(idx),
        );
    }

    fn paint_text(
        &mut self,
        node: NodeId,
        local_w: f32,
        lr: LogicalRect,
        dr: [f32; 4],
        op: f32,
        mid: u32,
    ) {
        let ed_opt = self.w.text_to_editor().get(&node).copied();
        let c_opt = self.w.texts().get(node);
        let text_len = c_opt.map_or(0, |c| c.text.len());
        if text_len == 0 && ed_opt.is_none() {
            return;
        }
        let mut style = Window::text_style_for(
            self.w.tree(),
            c_opt.and_then(|c| c.style_override.as_ref()),
            node,
        );
        style.color = style.color.with_opacity(op);
        let lw = local_w.max(lr.size.width.0);
        let res = if ed_opt.is_some() && style.align == TextAlign::End {
            3.0
        } else {
            0.0
        };
        let max_w = (lw > 0.0).then_some((lw - res).max(1.0) + 0.01);
        let shaped = match c_opt {
            Some(c) => self.shaper.shape(&c.text, &c.spans, &style, max_w),
            None => self.shaper.shape("", &[], &style, max_w),
        };
        let dpr = self.dpr;
        if let Some(ed_id) = ed_opt {
            let (focused, d_lo, d_hi, soff, aff, c_byte, c_col, s_col, ph_shaped) = {
                let ed = self.w.editors_mut().get_mut(&ed_id).expect("mapped editor");
                let focused = self.focused_node == Some(ed_id);
                if focused {
                    ed.ensure_caret_visible(lr.size, &shaped);
                }
                let (lo, hi) = ed.selection.range();
                let ph_shaped = ed.should_show_placeholder().then(|| {
                    let mut ps = style.clone();
                    ps.color = ed.placeholder_color.with_opacity(op);
                    self.shaper.shape(&ed.placeholder, &[], &ps, max_w)
                });
                (
                    focused,
                    ed.buffer_byte_to_display_byte(lo),
                    ed.buffer_byte_to_display_byte(hi),
                    ed.scroll_offset,
                    ed.selection.affinity,
                    ed.effective_display_caret_byte(),
                    ed.caret_color,
                    ed.selection_color,
                    ph_shaped,
                )
            };
            self.w
                .editor_layouts_mut()
                .insert(ed_id, Arc::clone(&shaped));
            let (fs, def_lh) = (
                style.font_size.0,
                (style.font_size.0 * style.line_height).max(style.font_size.0 + 2.0),
            );
            let ref_l = ph_shaped
                .as_deref()
                .and_then(|p| p.lines.first())
                .or_else(|| shaped.lines.first());
            let content_h = ref_l.map_or(def_lh, |l| (l.bottom - l.top).max(1.0));
            let mid_y = ref_l.map_or(def_lh * 0.5, |l| opt_center(l, fs));
            let tdr = [
                dr[0] - (soff.x.0 * dpr).round(),
                dr[1] + (dr[3] * 0.5 - mid_y * dpr).round(),
                dr[2],
                dr[3],
            ];
            let sl_max = (dr[3] - 4.0).max(1.0);
            let sl_h = (fs * 1.3 * dpr)
                .round()
                .clamp((fs * dpr).round().min(sl_max), sl_max);
            let sl_y = dr[1] + ((dr[3] - sl_h) * 0.5).round();
            if focused && d_lo < d_hi {
                let sc = premul_opt(s_col, op);
                for sr in shaped.selection_rects(d_lo, d_hi) {
                    let r = [
                        (tdr[0] + sr.origin.x.0 * dpr).round(),
                        sl_y,
                        (sr.size.width.0 * dpr).round().max(2.0 * dpr),
                        sl_h,
                    ];
                    self.emit_solid(r, [2.0 * dpr; 4], sc, mid);
                }
            }
            if let Some(ref ps) = ph_shaped {
                self.emit_glyphs(ps, tdr, op, mid);
            } else if text_len > 0 {
                self.emit_glyphs(&shaped, tdr, op, mid);
            }
            if focused && self.caret_visible {
                let cr = if shaped.lines.is_empty() {
                    let cx = match style.align {
                        TextAlign::End => (lr.size.width.0 - 1.5).max(0.0),
                        TextAlign::Center => (lr.size.width.0 * 0.5).max(0.0),
                        TextAlign::Start => 0.0,
                    };
                    lrect([cx, 0.0, 1.5, content_h])
                } else {
                    let mut cr = shaped.caret_rect(c_byte, aff);
                    if style.align == TextAlign::End && c_byte == text_len {
                        cr.origin.x = px(cr.origin.x.0 + 1.5);
                    }
                    cr
                };
                let cw = snap_hairline_px(1.5, dpr);
                let cx = (tdr[0] + cr.origin.x.0 * dpr)
                    .round()
                    .clamp(dr[0], (dr[0] + dr[2] - cw).max(dr[0]));
                self.emit_solid(
                    [cx, sl_y, cw, sl_h],
                    [0.5 * dpr; 4],
                    premul_opt(c_col, op),
                    mid,
                );
            }
        } else {
            let mut tr = dr;
            if let [l] = shaped.lines.as_slice()
                && (dr[3] - (l.bottom - l.top).max(1.0) * dpr).abs() <= 2.0 * dpr
            {
                tr[1] += dr[3] * 0.5 - opt_center(l, style.font_size.0) * dpr;
            }
            self.emit_glyphs(&shaped, tr, op, mid);
        }
    }

    fn emit_glyphs(&mut self, shaped: &ShapedParagraph, dr: [f32; 4], op: f32, mid: u32) {
        let (dpr, atlas_sz) = (self.dpr, self.atlas.page_size() as f32);
        for run in shaped.lines.iter().flat_map(|l| &l.runs) {
            let (col, cid, dev_fs) = (
                premul_opt(run.color, op),
                self.w.display_list().current_clip(),
                run.font_size * dpr,
            );
            for g in &run.glyphs {
                let (gx, gy) = (dr[0] + g.x * dpr, dr[1] + (run.baseline + g.y) * dpr);
                let subpx = ((gx.fract().rem_euclid(1.0) * 4.0).floor() as u8).min(3);
                let key = GlyphKey::new(run.font_key, g.glyph_id, dev_fs, subpx, run.skew_deg);
                if let Some(e) = self
                    .atlas
                    .get_or_rasterize(&run.font_data, key, self.gpu_fence)
                {
                    let q = TexQuad::glyph(
                        [
                            gx.floor() + e.bearing_x as f32,
                            gy.round() - e.bearing_y as f32,
                        ],
                        [e.x, e.y, e.width, e.height],
                        atlas_sz,
                        col,
                        cid,
                        mid,
                        e.kind == AtlasKind::Color,
                    );
                    self.w
                        .display_list_mut()
                        .emit_tex_quad(q, TexSource::Atlas(e.page));
                }
            }
            if run.advance > 0.0 && run.underline {
                let r = [
                    (dr[0] + run.x_start * dpr).round(),
                    (dr[1] + (run.baseline + run.descent * 0.35) * dpr).round(),
                    (run.advance * dpr).round().max(1.0),
                    snap_hairline_px(1.0, dpr),
                ];
                self.emit_solid(r, [0.0; 4], col, mid);
            }
        }
    }
}

fn opt_center(line: &ShapedLine, fs: f32) -> f32 {
    line.runs.first().map_or(line.baseline - fs * 0.35, |r| {
        r.baseline - r.cap_height * 0.5
    })
}
