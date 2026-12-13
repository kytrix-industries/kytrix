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

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BarStyle {
    #[default]
    Solid,
    Hollow,
    Ohlc,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarInstance {
    pub style: BarStyle,
    pub x_center: f32,
    pub body_width: f32,
    pub open_y: f32,
    pub close_y: f32,
    pub wick_width: f32,
    pub wick_top: f32,
    pub wick_bottom: f32,
    pub stroke_width: f32,
    pub body_color: Color,
    pub wick_color: Color,
    pub glow: Option<(f32, f32)>,
}

impl BarInstance {
    with_glow!();
    pub fn candle(xc: f32, bw: f32, oy: f32, cy: f32, hy: f32, ly: f32, color: Color) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        Self {
            style: BarStyle::Solid,
            x_center: fin(xc),
            body_width: fin(bw).max(1.0),
            open_y: fin(oy),
            close_y: fin(cy),
            wick_width: 1.0,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            stroke_width: 1.0,
            body_color: color,
            wick_color: color,
            glow: None,
        }
    }
    pub fn hollow_candle(
        xc: f32,
        bw: f32,
        oy: f32,
        cy: f32,
        hy: f32,
        ly: f32,
        stroke_width: f32,
        color: Color,
    ) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        Self {
            style: BarStyle::Hollow,
            x_center: fin(xc),
            body_width: fin(bw).max(1.0),
            open_y: fin(oy),
            close_y: fin(cy),
            wick_width: 1.0,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            stroke_width: fin(stroke_width).max(1.0),
            body_color: color,
            wick_color: color,
            glow: None,
        }
    }
    pub fn ohlc_bar(
        xc: f32,
        bw: f32,
        oy: f32,
        cy: f32,
        hy: f32,
        ly: f32,
        stroke_width: f32,
        color: Color,
    ) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        let sw = fin(stroke_width).max(1.0);
        Self {
            style: BarStyle::Ohlc,
            x_center: fin(xc),
            body_width: fin(bw).max(1.0),
            open_y: fin(oy),
            close_y: fin(cy),
            wick_width: sw,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            stroke_width: sw,
            body_color: color,
            wick_color: color,
            glow: None,
        }
    }
    pub fn volume_bar(xc: f32, w: f32, top_y: f32, base_y: f32, color: Color) -> Self {
        let (ty, by) = (fin(top_y), fin(base_y));
        Self {
            style: BarStyle::Solid,
            x_center: fin(xc),
            body_width: fin(w).max(1.0),
            open_y: ty.min(by),
            close_y: ty.max(by),
            wick_width: 0.0,
            wick_top: 0.0,
            wick_bottom: 0.0,
            stroke_width: 1.0,
            body_color: color,
            wick_color: Color::TRANSPARENT,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ActiveBarGlowShape {
    SolidCandle {
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        wick_width: f32,
        wick_top: f32,
        wick_bottom: f32,
    },
    HollowCandle {
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        wick_width: f32,
        wick_top: f32,
        wick_bottom: f32,
        stroke_width: f32,
    },
    OhlcBar {
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        wick_top: f32,
        wick_bottom: f32,
        stroke_width: f32,
    },
    SegmentTip {
        tip: LogicalPoint,
        tip_radius: f32,
        stroke_width: f32,
        seg1_start: Option<LogicalPoint>,
        seg2_start: Option<LogicalPoint>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveBarGlow {
    pub shape: ActiveBarGlowShape,
    pub color: Color,
    pub inner_sigma: f32,
    pub outer_sigma: f32,
    pub inner_alpha: f32,
    pub outer_alpha: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChartLayer {
    Bars(Vec<BarInstance>),
    Polyline(PolylineLayer),
    Mesh(ColoredMesh),
    Discs(Vec<DiscInstance>),
    ActiveGlow(ActiveBarGlow),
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
    pub fn push_discs(&mut self, v: Vec<DiscInstance>) {
        self.push(ChartLayer::Discs(v));
    }
    pub fn push_active_glow(&mut self, g: ActiveBarGlow) {
        self.push(ChartLayer::ActiveGlow(g));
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

#[derive(Clone, Debug, Default)]
pub struct TessellatedChart {
    pub vertices: Vec<GpuChartVertex>,
    pub indices: Vec<u32>,
    pub glows: Vec<GpuChartGlow>,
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

    pub fn has_content(&self) -> bool {
        !self.indices.is_empty() || !self.glows.is_empty()
    }

    pub fn build_from_content(
        &mut self,
        content: &ChartContent,
        origin: LogicalPoint,
        scale: ScaleFactor,
    ) {
        self.vertices.clear();
        self.indices.clear();
        self.glows.clear();
        let (ox, oy, dpr) = (fin(origin.x.0), fin(origin.y.0), scale.value().max(1.0));
        for layer in &content.layers {
            match layer {
                ChartLayer::Bars(bars) => bars.iter().for_each(|b| self.push_bar(b, ox, oy, dpr)),
                ChartLayer::Polyline(line) => self.push_polyline(line, ox, oy, dpr),
                ChartLayer::Mesh(mesh) => self.push_mesh(mesh, ox, oy, dpr),
                ChartLayer::Discs(discs) => {
                    discs.iter().for_each(|d| self.push_disc(d, ox, oy, dpr))
                }
                ChartLayer::ActiveGlow(glow) => self.push_active_glow(glow, ox, oy, dpr),
            }
        }
    }

    fn push_bar(&mut self, b: &BarInstance, ox: f32, oy: f32, dpr: f32) {
        if !b.x_center.is_finite() {
            return;
        }
        let cx = (ox + b.x_center) * dpr;
        let bw = (fin(b.body_width) * dpr).round().max(1.0);
        let (open_y, close_y) = (fin(b.open_y), fin(b.close_y));
        let (bt, bb) = (open_y.min(close_y), open_y.max(close_y));
        let bx0 = (cx - bw * 0.5).round();
        let bx1 = bx0 + bw;
        let by0 = ((oy + bt) * dpr).round();
        let by1 = ((oy + bb) * dpr).round().max(by0 + 1.0);
        let (wt, wb) = (fin(b.wick_top), fin(b.wick_bottom));
        let (wt, wb) = (wt.min(wb), wt.max(wb));

        match b.style {
            BarStyle::Solid => {
                if b.body_width > 0.0
                    && b.body_color.alpha() > 0.0
                    && let Some((gw, gc)) = glow_color(b.glow, b.body_color, dpr)
                {
                    self.push_rect_glow(bx0, by0, bx1, by1, gw, gc);
                }
                if b.wick_width.is_finite()
                    && b.wick_width > 0.0
                    && b.wick_color.alpha() > 0.0
                    && wb > wt
                {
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
                    self.push_solid_rect(bx0, by0, bx1, by1, b.body_color.to_premul_linear());
                }
            }
            BarStyle::Hollow => {
                if b.wick_width.is_finite()
                    && b.wick_width > 0.0
                    && b.wick_color.alpha() > 0.0
                    && wb > wt
                {
                    let ww = snap_hairline_px(b.wick_width, dpr).max(1.0);
                    let wx0 = (cx - ww * 0.5).round();
                    let wy0 = ((oy + wt) * dpr).round();
                    let wy1 = ((oy + wb) * dpr).round().max(wy0 + 1.0);
                    let wc = b.wick_color.to_premul_linear();
                    if by0 > wy0 {
                        self.push_solid_rect(wx0, wy0, wx0 + ww, by0, wc);
                    }
                    if wy1 > by1 {
                        self.push_solid_rect(wx0, by1, wx0 + ww, wy1, wc);
                    }
                }
                if b.body_width > 0.0 && b.body_color.alpha() > 0.0 {
                    let sw = snap_hairline_px(b.stroke_width.max(1.0), dpr).max(1.0);
                    let bc = b.body_color.to_premul_linear();
                    if bw <= sw * 2.0 || (by1 - by0) <= sw * 2.0 {
                        self.push_solid_rect(bx0, by0, bx1, by1, bc);
                    } else {
                        self.push_solid_rect(bx0, by0, bx1, by0 + sw, bc);
                        self.push_solid_rect(bx0, by1 - sw, bx1, by1, bc);
                        self.push_solid_rect(bx0, by0 + sw, bx0 + sw, by1 - sw, bc);
                        self.push_solid_rect(bx1 - sw, by0 + sw, bx1, by1 - sw, bc);
                    }
                }
            }
            BarStyle::Ohlc => {
                if b.body_color.alpha() <= 0.0 && b.wick_color.alpha() <= 0.0 {
                    return;
                }
                let sw = snap_hairline_px(b.stroke_width.max(1.0), dpr).max(1.0);
                let wx0 = (cx - sw * 0.5).round();
                let wx1 = wx0 + sw;
                let wy0 = ((oy + wt) * dpr).round();
                let wy1 = ((oy + wb) * dpr).round().max(wy0 + sw);
                let col = if b.body_color.alpha() > 0.0 {
                    b.body_color.to_premul_linear()
                } else {
                    b.wick_color.to_premul_linear()
                };
                self.push_solid_rect(wx0, wy0, wx1, wy1, col);
                let max_tick_y = (wy1 - sw).max(wy0);
                if wx0 > bx0 {
                    let oy_px = ((oy + open_y) * dpr - sw * 0.5)
                        .round()
                        .clamp(wy0, max_tick_y);
                    self.push_solid_rect(bx0, oy_px, wx0, oy_px + sw, col);
                }
                if bx1 > wx1 {
                    let cy_px = ((oy + close_y) * dpr - sw * 0.5)
                        .round()
                        .clamp(wy0, max_tick_y);
                    self.push_solid_rect(wx1, cy_px, bx1, cy_px + sw, col);
                }
            }
        }
    }

    fn push_active_glow(&mut self, g: &ActiveBarGlow, ox: f32, oy: f32, dpr: f32) {
        if g.color.alpha() <= 0.0 {
            return;
        }
        let s_in = (fin(g.inner_sigma) * dpr).clamp(0.5, 64.0 * dpr);
        let s_out = (fin(g.outer_sigma) * dpr).clamp(s_in, 96.0 * dpr);
        let a_in = fin(g.inner_alpha).clamp(0.0, 1.0);
        let a_out = fin(g.outer_alpha).clamp(0.0, 1.0);
        if a_in + a_out <= 1e-4 {
            return;
        }
        let max_r = s_out * 2.8 + 4.0 * dpr;
        let color = g.color.linear_rgba();
        let falloff = [s_in, s_out, a_in, a_out];

        let (kind, geom_a, geom_b, geom_c, raw_min, raw_max) = match g.shape {
            ActiveBarGlowShape::SolidCandle {
                x_center,
                body_width,
                open_y,
                close_y,
                wick_width,
                wick_top,
                wick_bottom,
            } => {
                if !x_center.is_finite() {
                    return;
                }
                let cx = (ox + x_center) * dpr;
                let bw = (fin(body_width) * dpr).round().max(1.0);
                let (o, c) = (fin(open_y), fin(close_y));
                let bx0 = (cx - bw * 0.5).round();
                let bx1 = bx0 + bw;
                let by0 = ((oy + o.min(c)) * dpr).round();
                let by1 = ((oy + o.max(c)) * dpr).round().max(by0 + 1.0);
                let (wt, wb) = (fin(wick_top), fin(wick_bottom));
                let wy0 = ((oy + wt.min(wb)) * dpr).round();
                let wy1 = ((oy + wt.max(wb)) * dpr).round().max(wy0);
                let ww = if wick_width.is_finite() && wick_width > 0.0 {
                    snap_hairline_px(wick_width, dpr).max(1.0)
                } else {
                    0.0
                };
                let wx_center = (cx - ww.max(1.0) * 0.5).round() + ww.max(1.0) * 0.5;
                (
                    0u32,
                    [bx0, by0, bx1, by1],
                    [wx_center, wy0, wy1, ww],
                    [0.0; 4],
                    [bx0.min(wx_center), by0.min(wy0)],
                    [bx1.max(wx_center), by1.max(wy1)],
                )
            }
            ActiveBarGlowShape::HollowCandle {
                x_center,
                body_width,
                open_y,
                close_y,
                wick_width,
                wick_top,
                wick_bottom,
                stroke_width,
            } => {
                if !x_center.is_finite() {
                    return;
                }
                let cx = (ox + x_center) * dpr;
                let bw = (fin(body_width) * dpr).round().max(1.0);
                let (o, c) = (fin(open_y), fin(close_y));
                let bx0 = (cx - bw * 0.5).round();
                let bx1 = bx0 + bw;
                let by0 = ((oy + o.min(c)) * dpr).round();
                let by1 = ((oy + o.max(c)) * dpr).round().max(by0 + 1.0);
                let (wt, wb) = (fin(wick_top), fin(wick_bottom));
                let wy0 = ((oy + wt.min(wb)) * dpr).round();
                let wy1 = ((oy + wt.max(wb)) * dpr).round().max(wy0);
                let ww = if wick_width.is_finite() && wick_width > 0.0 {
                    snap_hairline_px(wick_width, dpr).max(1.0)
                } else {
                    0.0
                };
                let sw = snap_hairline_px(stroke_width.max(1.0), dpr).max(1.0);
                let wx_center = (cx - ww.max(1.0) * 0.5).round() + ww.max(1.0) * 0.5;
                (
                    1u32,
                    [bx0, by0, bx1, by1],
                    [wx_center, wy0, wy1, ww],
                    [sw, 0.0, 0.0, 0.0],
                    [bx0.min(wx_center), by0.min(wy0)],
                    [bx1.max(wx_center), by1.max(wy1)],
                )
            }
            ActiveBarGlowShape::OhlcBar {
                x_center,
                body_width,
                open_y,
                close_y,
                wick_top,
                wick_bottom,
                stroke_width,
            } => {
                if !x_center.is_finite() {
                    return;
                }
                let cx = (ox + x_center) * dpr;
                let bw = (fin(body_width) * dpr).round().max(1.0);
                let sw = snap_hairline_px(stroke_width.max(1.0), dpr).max(1.0);
                let wx0 = (cx - sw * 0.5).round();
                let stem_x = wx0 + sw * 0.5;
                let bx0 = (cx - bw * 0.5).round();
                let bx1 = bx0 + bw;
                let (wt, wb) = (fin(wick_top), fin(wick_bottom));
                let wy0 = ((oy + wt.min(wb)) * dpr).round();
                let wy1 = ((oy + wt.max(wb)) * dpr).round().max(wy0 + sw);
                let max_tick_y = (wy1 - sw).max(wy0);
                let oy_c = ((oy + fin(open_y)) * dpr - sw * 0.5)
                    .round()
                    .clamp(wy0, max_tick_y)
                    + sw * 0.5;
                let cy_c = ((oy + fin(close_y)) * dpr - sw * 0.5)
                    .round()
                    .clamp(wy0, max_tick_y)
                    + sw * 0.5;
                (
                    2u32,
                    [stem_x, wy0, wy1, sw],
                    [bx0, oy_c, bx1, cy_c],
                    [0.0; 4],
                    [bx0.min(stem_x), wy0],
                    [bx1.max(stem_x), wy1],
                )
            }
            ActiveBarGlowShape::SegmentTip {
                tip,
                tip_radius,
                stroke_width,
                seg1_start,
                seg2_start,
            } => {
                if !tip.is_finite() {
                    return;
                }
                let tx = (ox + tip.x.0) * dpr;
                let ty = (oy + tip.y.0) * dpr;
                let tr = (fin(tip_radius) * dpr).max(0.5);
                let sw = (fin(stroke_width) * dpr).max(1.0);
                let mut min_x = tx - tr;
                let mut min_y = ty - tr;
                let mut max_x = tx + tr;
                let mut max_y = ty + tr;
                let (has_s1, s1x, s1y) = match seg1_start.filter(|p| p.is_finite()) {
                    Some(p) => {
                        let px_x = (ox + p.x.0) * dpr;
                        let px_y = (oy + p.y.0) * dpr;
                        min_x = min_x.min(px_x);
                        min_y = min_y.min(px_y);
                        max_x = max_x.max(px_x);
                        max_y = max_y.max(px_y);
                        (1.0f32, px_x, px_y)
                    }
                    None => (0.0, tx, ty),
                };
                let (has_s2, s2x, s2y) = match seg2_start.filter(|p| p.is_finite() && has_s1 > 0.5)
                {
                    Some(p) => {
                        let px_x = (ox + p.x.0) * dpr;
                        let px_y = (oy + p.y.0) * dpr;
                        min_x = min_x.min(px_x);
                        min_y = min_y.min(px_y);
                        max_x = max_x.max(px_x);
                        max_y = max_y.max(px_y);
                        (1.0f32, px_x, px_y)
                    }
                    None => (0.0, s1x, s1y),
                };
                (
                    3u32,
                    [tx, ty, tr, sw],
                    [s1x, s1y, s2x, s2y],
                    [has_s1, has_s2, 0.0, 0.0],
                    [min_x, min_y],
                    [max_x, max_y],
                )
            }
        };

        let bounds = [
            raw_min[0] - max_r,
            raw_min[1] - max_r,
            raw_max[0] + max_r,
            raw_max[1] + max_r,
        ];
        if !bounds.iter().all(|v| v.is_finite()) {
            return;
        }
        self.glows.push(GpuChartGlow {
            bounds,
            color,
            geom_a,
            geom_b,
            geom_c,
            falloff,
            kind,
            clip_id: 0,
            motion_id: 0,
            max_r,
        });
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
