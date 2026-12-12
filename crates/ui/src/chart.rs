use std::sync::Arc;

use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};

use crate::{
    color::Color,
    layout::snap_hairline_px,
    math::{LogicalPoint, LogicalPx, ScaleFactor, Vec2},
    tree::NodeId,
};

fn glow_color(g: Option<(f32, f32)>, base: Color, dpr: f32) -> Option<(f32, [f32; 4])> {
    let (w, a) = g?;
    (w.is_finite() && w > 0.0 && a.is_finite() && a > 0.0).then(|| {
        (
            w * dpr,
            base.with_opacity(a.clamp(0.0, 1.0)).to_premul_linear(),
        )
    })
}

macro_rules! with_glow {
    () => {
        pub const fn with_glow(mut self, width: f32, alpha: f32) -> Self {
            self.glow = Some((width, alpha));
            self
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarInstance {
    pub x_center: f32,
    pub body_width: f32,
    pub body_top: f32,
    pub body_bottom: f32,
    pub wick_width: f32,
    pub wick_top: f32,
    pub wick_bottom: f32,
    pub body_color: Color,
    pub wick_color: Color,
    pub corner_radius: f32,
    pub glow: Option<(f32, f32)>,
}

impl BarInstance {
    with_glow!();
    pub fn candle(xc: f32, bw: f32, oy: f32, cy: f32, hy: f32, ly: f32, color: Color) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        Self {
            wick_width: 1.0,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            wick_color: color,
            ..Self::volume_bar(xc, bw, oy, cy, color)
        }
    }
    pub fn volume_bar(xc: f32, w: f32, top_y: f32, base_y: f32, color: Color) -> Self {
        let (ty, by) = (fin(top_y), fin(base_y));
        Self {
            x_center: fin(xc),
            body_width: fin(w).max(1.0),
            body_top: ty.min(by),
            body_bottom: ty.max(by),
            wick_width: 0.0,
            wick_top: 0.0,
            wick_bottom: 0.0,
            body_color: color,
            wick_color: Color::TRANSPARENT,
            corner_radius: 0.0,
            glow: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolylineLayer {
    pub points: Vec<LogicalPoint>,
    pub stroke_width: LogicalPx,
    pub color: Color,
    pub closed: bool,
    pub glow: Option<(f32, f32)>,
    pub dash: Option<(f32, f32)>,
}

impl PolylineLayer {
    with_glow!();
    pub fn new(points: Vec<LogicalPoint>, stroke_width: LogicalPx, color: Color) -> Self {
        Self {
            points,
            stroke_width,
            color,
            closed: false,
            glow: None,
            dash: None,
        }
    }
    pub fn with_dash(mut self, d: f32, g: f32) -> Self {
        if d.is_finite() && g.is_finite() && d > 0.0 && g > 0.0 {
            self.dash = Some((d, g));
        }
        self
    }
    pub const fn closed(mut self, closed: bool) -> Self {
        self.closed = closed;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiscInstance {
    pub center: LogicalPoint,
    pub radius: f32,
    pub color: Color,
    pub glow: Option<(f32, f32)>,
}

impl DiscInstance {
    with_glow!();
    pub const fn new(center: LogicalPoint, radius: f32, color: Color) -> Self {
        Self {
            center,
            radius,
            color,
            glow: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColoredVertex {
    pub position: Vec2,
    pub color: Color,
}

impl ColoredVertex {
    pub const fn new(x: f32, y: f32, color: Color) -> Self {
        Self {
            position: Vec2::new(x, y),
            color,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColoredMesh {
    pub vertices: Vec<ColoredVertex>,
    pub indices: Vec<u32>,
}

impl ColoredMesh {
    pub fn area_strip(top: &[LogicalPoint], base_y: f32, top_col: Color, bot_col: Color) -> Self {
        if top.len() < 2 {
            return Self::default();
        }
        let (mut vertices, mut indices) = (
            Vec::with_capacity(top.len() * 2),
            Vec::with_capacity((top.len() - 1) * 6),
        );
        for p in top {
            vertices.push(ColoredVertex::new(p.x.0, p.y.0, top_col));
            vertices.push(ColoredVertex::new(p.x.0, base_y, bot_col));
        }
        for i in 0..top.len() - 1 {
            let b = (i * 2) as u32;
            indices.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
        }
        Self { vertices, indices }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChartLayer {
    Bars(Vec<BarInstance>),
    Polyline(PolylineLayer),
    Mesh(ColoredMesh),
    Discs(Vec<DiscInstance>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartContent {
    pub layers: Vec<ChartLayer>,
    pub version: u64,
}

impl ChartContent {
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            version: 1,
        }
    }
    fn push(&mut self, layer: ChartLayer) {
        self.layers.push(layer);
        self.version = self.version.wrapping_add(1);
    }
    pub fn push_bars(&mut self, v: Vec<BarInstance>) {
        self.push(ChartLayer::Bars(v));
    }
    pub fn push_polyline(&mut self, v: PolylineLayer) {
        self.push(ChartLayer::Polyline(v));
    }
    pub fn push_mesh(&mut self, v: ColoredMesh) {
        self.push(ChartLayer::Mesh(v));
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuChartVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
    pub aa_coord: f32,
    pub aa_feather: f32,
}

#[derive(Clone, Debug, Default)]
pub struct TessellatedChart {
    pub vertices: Vec<GpuChartVertex>,
    pub indices: Vec<u32>,
}

const MAX_DASH_SEGMENTS: usize = 65_536;

fn vtx(pos: [f32; 2], color: [f32; 4], aa_coord: f32, aa_feather: f32) -> GpuChartVertex {
    GpuChartVertex {
        pos,
        color,
        aa_coord,
        aa_feather,
    }
}

impl TessellatedChart {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn build_from_content(
        &mut self,
        content: &ChartContent,
        origin: LogicalPoint,
        scale: ScaleFactor,
    ) {
        self.vertices.clear();
        self.indices.clear();
        let (ox, oy, dpr) = (fin(origin.x.0), fin(origin.y.0), scale.value().max(1.0));
        for layer in &content.layers {
            match layer {
                ChartLayer::Bars(bars) => bars.iter().for_each(|b| self.push_bar(b, ox, oy, dpr)),
                ChartLayer::Polyline(line) => self.push_polyline(line, ox, oy, dpr),
                ChartLayer::Mesh(mesh) => self.push_mesh(mesh, ox, oy, dpr),
                ChartLayer::Discs(discs) => {
                    discs.iter().for_each(|d| self.push_disc(d, ox, oy, dpr))
                }
            }
        }
    }

    fn push_bar(&mut self, b: &BarInstance, ox: f32, oy: f32, dpr: f32) {
        if !b.x_center.is_finite() {
            return;
        }
        let cx = (ox + b.x_center) * dpr;
        let bw = (fin(b.body_width) * dpr).round().max(1.0);
        let (bt, bb) = (fin(b.body_top), fin(b.body_bottom));
        let (bx0, by0) = ((cx - bw * 0.5).round(), ((oy + bt.min(bb)) * dpr).round());
        let by1 = ((oy + bt.max(bb)) * dpr).round().max(by0 + 1.0);
        if b.body_width > 0.0
            && b.body_color.alpha() > 0.0
            && let Some((gw, gc)) = glow_color(b.glow, b.body_color, dpr)
        {
            self.push_rect_glow(bx0, by0, bx0 + bw, by1, gw, gc);
        }
        let (wt, wb) = (fin(b.wick_top), fin(b.wick_bottom));
        let (wt, wb) = (wt.min(wb), wt.max(wb));
        if b.wick_width.is_finite() && b.wick_width > 0.0 && b.wick_color.alpha() > 0.0 && wb > wt {
            let ww = snap_hairline_px(b.wick_width, dpr).max(1.0);
            let (wx0, wy0) = ((cx - ww * 0.5).round(), ((oy + wt) * dpr).round());
            self.push_solid_rect(
                wx0,
                wy0,
                wx0 + ww,
                ((oy + wb) * dpr).round().max(wy0 + 1.0),
                b.wick_color.to_premul_linear(),
            );
        }
        if b.body_width > 0.0 && b.body_color.alpha() > 0.0 {
            self.push_solid_rect(bx0, by0, bx0 + bw, by1, b.body_color.to_premul_linear());
        }
    }

    fn push_rect_glow(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, pad: f32, c: [f32; 4]) {
        const FEATHER: f32 = -3.2;
        const CORNER_SEGS: u32 = 6;
        let b = self.vertices.len() as u32;
        for p in [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] {
            self.vertices.push(vtx(p, c, 0.0, FEATHER));
        }
        self.indices
            .extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);

        let edges: [([f32; 2], [f32; 2], [f32; 2], [f32; 2]); 4] = [
            ([x0, y0], [x1, y0], [x1, y0 - pad], [x0, y0 - pad]),
            ([x1, y0], [x1, y1], [x1 + pad, y1], [x1 + pad, y0]),
            ([x1, y1], [x0, y1], [x0, y1 + pad], [x1, y1 + pad]),
            ([x0, y1], [x0, y0], [x0 - pad, y0], [x0 - pad, y1]),
        ];
        for (i0, i1, o1, o0) in edges {
            let eb = self.vertices.len() as u32;
            self.vertices.extend_from_slice(&[
                vtx(i0, c, 0.0, FEATHER),
                vtx(i1, c, 0.0, FEATHER),
                vtx(o1, c, 1.0, FEATHER),
                vtx(o0, c, 1.0, FEATHER),
            ]);
            self.indices
                .extend_from_slice(&[eb, eb + 1, eb + 2, eb, eb + 2, eb + 3]);
        }

        let corners: [([f32; 2], f32); 4] = [
            ([x0, y0], std::f32::consts::PI),
            ([x1, y0], std::f32::consts::FRAC_PI_2 * 3.0),
            ([x1, y1], 0.0),
            ([x0, y1], std::f32::consts::FRAC_PI_2),
        ];
        for (center, start_angle) in corners {
            let cb = self.vertices.len() as u32;
            self.vertices.push(vtx(center, c, 0.0, FEATHER));
            for step in 0..=CORNER_SEGS {
                let angle =
                    start_angle + (step as f32 / CORNER_SEGS as f32) * std::f32::consts::FRAC_PI_2;
                let (sa, ca) = angle.sin_cos();
                self.vertices.push(vtx(
                    [center[0] + pad * ca, center[1] + pad * sa],
                    c,
                    1.0,
                    FEATHER,
                ));
            }
            for step in 0..CORNER_SEGS {
                self.indices
                    .extend_from_slice(&[cb, cb + 1 + step, cb + 2 + step]);
            }
        }
    }

    fn push_disc(&mut self, d: &DiscInstance, ox: f32, oy: f32, dpr: f32) {
        if !(d.center.is_finite() && d.radius.is_finite()) || d.color.alpha() <= 0.0 {
            return;
        }
        let (cx, cy, r) = (
            (ox + d.center.x.0) * dpr,
            (oy + d.center.y.0) * dpr,
            (d.radius * dpr).max(0.5),
        );
        if let Some((gw, gc)) = glow_color(d.glow, d.color, dpr) {
            self.push_radial_fan(cx, cy, r + gw, gc, -3.0);
        }
        let outer = r + 0.75;
        self.push_radial_fan(
            cx,
            cy,
            outer,
            d.color.to_premul_linear(),
            (0.75 / outer).clamp(0.01, 1.0),
        );
    }

    fn push_radial_fan(&mut self, cx: f32, cy: f32, r: f32, c: [f32; 4], feather: f32) {
        const SEGS: u32 = 20;
        let base = self.vertices.len() as u32;
        self.vertices.push(vtx([cx, cy], c, 0.0, feather));
        for i in 0..SEGS {
            let (sa, ca) = ((i as f32 / SEGS as f32) * std::f32::consts::TAU).sin_cos();
            self.vertices
                .push(vtx([cx + r * ca, cy + r * sa], c, 1.0, feather));
            self.indices
                .extend_from_slice(&[base, base + 1 + i, base + 1 + (i + 1) % SEGS]);
        }
    }

    fn push_solid_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: [f32; 4]) {
        let b = self.vertices.len() as u32;
        for p in [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] {
            self.vertices.push(vtx(p, c, 0.0, 1.0));
        }
        self.indices
            .extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }

    fn push_polyline(&mut self, line: &PolylineLayer, ox: f32, oy: f32, dpr: f32) {
        let sw = line.stroke_width.0;
        if line.points.len() < 2 || !sw.is_finite() || sw <= 0.0 || line.color.alpha() <= 0.0 {
            return;
        }
        let pts: Vec<Vec2> = line
            .points
            .iter()
            .filter(|p| p.is_finite())
            .map(|p| Vec2::new((ox + p.x.0) * dpr, (oy + p.y.0) * dpr))
            .collect();
        if pts.len() < 2 {
            return;
        }
        let dash = line.dash.filter(|&(d, g)| {
            d.is_finite() && g.is_finite() && d > 0.0 && g > 0.0 && (d + g) * dpr >= 1e-3
        });
        let color = line.color.to_premul_linear();
        if pts.len() == 2 && line.glow.is_none() {
            let (a, b, w) = (pts[0], pts[1], snap_hairline_px(sw, dpr));
            let horiz = (a.y - b.y).abs() <= 0.01;
            if w > 0.0 && (horiz || (a.x - b.x).abs() <= 0.01) {
                let (lo, hi, c0) = if horiz {
                    (
                        a.x.min(b.x).round(),
                        a.x.max(b.x).round(),
                        (a.y - w * 0.5).round(),
                    )
                } else {
                    (
                        a.y.min(b.y).round(),
                        a.y.max(b.y).round(),
                        (a.x - w * 0.5).round(),
                    )
                };
                self.push_axis_line(lo, hi, c0, c0 + w, horiz, dash, dpr, color);
                return;
            }
        }
        let hw = (sw * dpr * 0.5).max(0.5);
        let (outer_hw, feather) = (hw + 0.75, 0.75 / (hw + 0.75));
        let glow = glow_color(line.glow, line.color, dpr).map(|(gw, gc)| (hw + gw, gc));
        let mut emit_all = |segs: &[&[Vec2]], closed: bool| {
            if let Some((ghw, gcol)) = glow {
                segs.iter()
                    .for_each(|s| self.push_strip(s, closed, ghw, gcol, -3.0));
            }
            segs.iter()
                .for_each(|s| self.push_strip(s, closed, outer_hw, color, feather));
        };
        if let Some((d, g)) = dash {
            let segs = split_dashed_polyline(&pts, line.closed, d * dpr, g * dpr);
            let refs: Vec<&[Vec2]> = segs.iter().map(Vec::as_slice).collect();
            emit_all(&refs, false);
        } else {
            emit_all(&[&pts], line.closed);
        }
    }

    fn push_axis_line(
        &mut self,
        lo: f32,
        hi: f32,
        clo: f32,
        chi: f32,
        horiz: bool,
        dash: Option<(f32, f32)>,
        dpr: f32,
        col: [f32; 4],
    ) {
        let mut emit = |a, b| {
            if b > a {
                let (x0, y0, x1, y1) = if horiz {
                    (a, clo, b, chi)
                } else {
                    (clo, a, chi, b)
                };
                self.push_solid_rect(x0, y0, x1, y1, col);
            }
        };
        let Some((dp, gp)) = dash else {
            return emit(lo, hi);
        };
        let (d, g) = ((dp * dpr).round().max(1.0), (gp * dpr).round().max(1.0));
        let step = d + g;
        for k in 0..(((hi - lo).max(0.0) / step).ceil() as usize).min(MAX_DASH_SEGMENTS) {
            let s = lo + k as f32 * step;
            emit(s, (s + d).min(hi));
        }
    }

    fn push_strip(&mut self, pts: &[Vec2], closed: bool, hw: f32, c: [f32; 4], feather: f32) {
        let (segs, mut first, mut prev) =
            (if closed { pts.len() } else { pts.len() - 1 }, None, None);
        for i in 0..segs {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            let d = b - a;
            let len = d.length();
            if !len.is_finite() || len <= 1e-4 {
                continue;
            }
            let off = Vec2::new(-d.y / len * hw, d.x / len * hw);
            let (p0, p1, p2, p3) = (a + off, a - off, b + off, b - off);
            let base = self.vertices.len() as u32;
            self.vertices.extend_from_slice(&[
                vtx([p0.x, p0.y], c, 1.0, feather),
                vtx([p1.x, p1.y], c, -1.0, feather),
                vtx([p2.x, p2.y], c, 1.0, feather),
                vtx([p3.x, p3.y], c, -1.0, feather),
            ]);
            self.indices.extend_from_slice(&[
                base,
                base + 1,
                base + 2,
                base + 2,
                base + 1,
                base + 3,
            ]);
            if let Some((pt, pb)) = prev {
                self.push_join(a, pt, pb, p0, p1, c, feather);
            } else {
                first = Some((a, p0, p1));
            }
            prev = Some((p2, p3));
        }
        if closed && let (Some((a, ft, fb)), Some((lt, lb))) = (first, prev) {
            self.push_join(a, lt, lb, ft, fb, c, feather);
        }
    }

    fn push_join(
        &mut self,
        ct: Vec2,
        pt: Vec2,
        pb: Vec2,
        nt: Vec2,
        nb: Vec2,
        c: [f32; 4],
        feather: f32,
    ) {
        let b = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[
            vtx([ct.x, ct.y], c, 0.0, feather),
            vtx([pt.x, pt.y], c, 1.0, feather),
            vtx([nt.x, nt.y], c, 1.0, feather),
            vtx([pb.x, pb.y], c, -1.0, feather),
            vtx([nb.x, nb.y], c, -1.0, feather),
        ]);
        self.indices
            .extend_from_slice(&[b, b + 1, b + 2, b, b + 3, b + 4]);
    }

    fn push_mesh(&mut self, mesh: &ColoredMesh, ox: f32, oy: f32, dpr: f32) {
        if mesh.vertices.is_empty() || mesh.indices.len() < 3 {
            return;
        }
        let (base, vlen) = (self.vertices.len() as u32, mesh.vertices.len());
        self.vertices.extend(mesh.vertices.iter().map(|v| {
            vtx(
                [
                    (ox + fin(v.position.x)) * dpr,
                    (oy + fin(v.position.y)) * dpr,
                ],
                v.color.to_premul_linear(),
                0.0,
                1.0,
            )
        }));
        for tri in mesh.indices.as_chunks::<3>().0 {
            if tri.iter().all(|&i| (i as usize) < vlen) {
                self.indices
                    .extend_from_slice(&[base + tri[0], base + tri[1], base + tri[2]]);
            }
        }
    }
}

fn split_dashed_polyline(pts: &[Vec2], closed: bool, dash: f32, gap: f32) -> Vec<Vec<Vec2>> {
    let period = (dash + gap).max(1e-3);
    let dash = dash.clamp(1e-4, period);
    let (mut out, mut cur, mut dist, mut steps) = (Vec::new(), Vec::<Vec2>::new(), 0.0f32, 0usize);
    let flush = |out: &mut Vec<Vec<Vec2>>, cur: &mut Vec<Vec2>| {
        if cur.len() >= 2 {
            out.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };
    for i in 0..if closed { pts.len() } else { pts.len() - 1 } {
        if steps >= MAX_DASH_SEGMENTS {
            break;
        }
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let d = b - a;
        let len = d.length();
        if !len.is_finite() || len <= 1e-4 {
            continue;
        }
        let mut cursor = 0.0f32;
        let lim =
            (((len / period).ceil() as usize).saturating_mul(2) + 2).min(MAX_DASH_SEGMENTS - steps);
        for _ in 0..lim {
            if cursor >= len - 1e-4 {
                break;
            }
            steps += 1;
            let phase = dist.rem_euclid(period);
            let on = phase < dash;
            let step = (if on { dash - phase } else { period - phase })
                .min(len - cursor)
                .max(1e-4);
            let (t0, t1) = (cursor / len, (cursor + step).min(len) / len);
            let p0 = Vec2::new(a.x + d.x * t0, a.y + d.y * t0);
            let p1 = Vec2::new(a.x + d.x * t1, a.y + d.y * t1);
            if on {
                if cur.last().is_none_or(|&l| (l - p0).length() > 1e-3) {
                    flush(&mut out, &mut cur);
                    cur.push(p0);
                }
                cur.push(p1);
            } else {
                flush(&mut out, &mut cur);
            }
            cursor += step;
            dist += step;
        }
    }
    flush(&mut out, &mut cur);
    out
}

#[inline]
fn fin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

type TessCacheKey = (u64, u32, u32, u32);

#[derive(Default)]
pub struct ChartStore {
    entries: AHashMap<NodeId, ChartContent>,
    cache: AHashMap<NodeId, (TessCacheKey, Arc<TessellatedChart>)>,
}

impl ChartStore {
    pub fn set(&mut self, node: NodeId, content: ChartContent) {
        self.cache.remove(&node);
        self.entries.insert(node, content);
    }
    pub fn get(&self, node: NodeId) -> Option<&ChartContent> {
        self.entries.get(&node)
    }
    pub fn remove(&mut self, node: NodeId) {
        self.entries.remove(&node);
        self.cache.remove(&node);
    }

    pub fn get_or_tessellate(
        &mut self,
        node: NodeId,
        origin: LogicalPoint,
        scale: ScaleFactor,
    ) -> Option<Arc<TessellatedChart>> {
        let content = self.entries.get(&node)?;
        let key = (
            content.version,
            fin(origin.x.0).to_bits(),
            fin(origin.y.0).to_bits(),
            scale.value().to_bits(),
        );
        if let Some((ck, cached)) = self.cache.get(&node)
            && *ck == key
        {
            return Some(Arc::clone(cached));
        }
        let mut tess = TessellatedChart::default();
        tess.build_from_content(content, origin, scale);
        let arc = Arc::new(tess);
        self.cache.insert(node, (key, Arc::clone(&arc)));
        Some(arc)
    }
}
