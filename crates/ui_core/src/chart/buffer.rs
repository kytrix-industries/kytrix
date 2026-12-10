use ahash::AHashMap;

use crate::{
    chart::primitives::{
        BarInstance, ChartContent, ChartLayer, ColoredMesh, DiscInstance, LineJoin, PolylineLayer,
    },
    layout::snap_hairline_px,
    math::{LogicalPoint, ScaleFactor, Vec2},
    tree::NodeId,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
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

impl TessellatedChart {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn build_from_content(
        &mut self,
        content: &ChartContent,
        origin: LogicalPoint,
        scale: ScaleFactor,
    ) {
        self.clear();
        let ox = origin.x.value();
        let oy = origin.y.value();
        let dpr = scale.value().max(1.0);
        for layer in &content.layers {
            match layer {
                ChartLayer::Bars(bars) => {
                    for bar in bars {
                        self.push_bar(bar, ox, oy, dpr);
                    }
                }
                ChartLayer::Polyline(line) => {
                    self.push_polyline(line, ox, oy, dpr);
                }
                ChartLayer::Heatmap(grid) => {
                    if grid.cols == 0 || grid.rows == 0 {
                        continue;
                    }
                    let cw = grid.bounds.size.width.value() / grid.cols as f32;
                    let ch = grid.bounds.size.height.value() / grid.rows as f32;
                    let gx = ox + grid.bounds.origin.x.value();
                    let gy = oy + grid.bounds.origin.y.value();
                    for r in 0..grid.rows {
                        for c in 0..grid.cols {
                            let idx = (r * grid.cols + c) as usize;
                            let Some(color) = grid.cells.get(idx).copied() else {
                                break;
                            };
                            if color.alpha() <= 0.0 {
                                continue;
                            }
                            let x0 = ((gx + c as f32 * cw) * dpr).round();
                            let y0 = ((gy + r as f32 * ch) * dpr).round();
                            let x1 = ((gx + (c + 1) as f32 * cw) * dpr).round().max(x0);
                            let y1 = ((gy + (r + 1) as f32 * ch) * dpr).round().max(y0);
                            if x1 > x0 && y1 > y0 {
                                self.push_solid_rect(x0, y0, x1, y1, color.to_premul_linear().0);
                            }
                        }
                    }
                }
                ChartLayer::Mesh(mesh) => {
                    self.push_mesh(mesh, ox, oy, dpr);
                }
                ChartLayer::Discs(discs) => {
                    for disc in discs {
                        self.push_disc(disc, ox, oy, dpr);
                    }
                }
            }
        }
    }

    fn push_bar(&mut self, bar: &BarInstance, ox: f32, oy: f32, dpr: f32) {
        let cx = (ox + bar.x_center) * dpr;
        let body_w_px = (bar.body_width * dpr).round().max(1.0);
        if let Some(glow) = bar.glow
            && glow.width > 0.0
            && glow.alpha > 0.0
            && bar.body_width > 0.0
            && bar.body_color.alpha() > 0.0
        {
            let x0 = (cx - body_w_px * 0.5).round();
            let x1 = x0 + body_w_px;
            let y0 = ((oy + bar.body_top) * dpr).round();
            let y1 = ((oy + bar.body_bottom) * dpr).round().max(y0 + 1.0);
            let gcol = bar
                .body_color
                .with_opacity(bar.body_color.alpha() * glow.alpha.clamp(0.0, 1.0))
                .to_premul_linear()
                .0;
            self.push_rect_glow(x0, y0, x1, y1, glow.width * dpr, gcol);
        }
        if bar.wick_width > 0.0 && bar.wick_color.alpha() > 0.0 && bar.wick_bottom > bar.wick_top {
            let wick_w_px = snap_hairline_px(bar.wick_width, dpr).max(1.0);
            let x0 = (cx - wick_w_px * 0.5).round();
            let x1 = x0 + wick_w_px;
            let y0 = ((oy + bar.wick_top) * dpr).round();
            let y1 = ((oy + bar.wick_bottom) * dpr).round().max(y0 + 1.0);
            self.push_solid_rect(x0, y0, x1, y1, bar.wick_color.to_premul_linear().0);
        }
        if bar.body_width > 0.0 && bar.body_color.alpha() > 0.0 {
            let x0 = (cx - body_w_px * 0.5).round();
            let x1 = x0 + body_w_px;
            let y0 = ((oy + bar.body_top) * dpr).round();
            let y1 = ((oy + bar.body_bottom) * dpr).round().max(y0 + 1.0);
            self.push_solid_rect(x0, y0, x1, y1, bar.body_color.to_premul_linear().0);
        }
    }

    fn push_rect_glow(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, pad: f32, color: [f32; 4]) {
        let ox0 = x0 - pad;
        let oy0 = y0 - pad;
        let ox1 = x1 + pad;
        let oy1 = y1 + pad;
        let feather = -3.2;
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[
            GpuChartVertex {
                pos: [x0, y0],
                color,
                aa_coord: 0.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [x1, y0],
                color,
                aa_coord: 0.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [x1, y1],
                color,
                aa_coord: 0.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [x0, y1],
                color,
                aa_coord: 0.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [ox0, oy0],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [ox1, oy0],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [ox1, oy1],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [ox0, oy1],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            },
        ]);
        self.indices.extend_from_slice(&[
            base,
            base + 1,
            base + 2,
            base,
            base + 2,
            base + 3,
            base + 4,
            base + 5,
            base + 1,
            base + 4,
            base + 1,
            base,
            base + 1,
            base + 5,
            base + 6,
            base + 1,
            base + 6,
            base + 2,
            base + 3,
            base + 2,
            base + 6,
            base + 3,
            base + 6,
            base + 7,
            base + 4,
            base,
            base + 3,
            base + 4,
            base + 3,
            base + 7,
        ]);
    }

    fn push_disc(&mut self, disc: &DiscInstance, ox: f32, oy: f32, dpr: f32) {
        let cx = (ox + disc.center.x.value()) * dpr;
        let cy = (oy + disc.center.y.value()) * dpr;
        let r = (disc.radius * dpr).max(0.5);
        if let Some(glow) = disc.glow
            && glow.width > 0.0
            && glow.alpha > 0.0
            && disc.color.alpha() > 0.0
        {
            let gcol = disc
                .color
                .with_opacity(disc.color.alpha() * glow.alpha.clamp(0.0, 1.0))
                .to_premul_linear()
                .0;
            self.push_radial_fan(cx, cy, r + glow.width * dpr, gcol, -3.0, 20);
        }
        if disc.color.alpha() > 0.0 {
            let pad = 0.75;
            let outer_r = r + pad;
            let feather = (pad / outer_r).clamp(0.01, 1.0);
            self.push_radial_fan(
                cx,
                cy,
                outer_r,
                disc.color.to_premul_linear().0,
                feather,
                20,
            );
        }
    }

    fn push_radial_fan(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        color: [f32; 4],
        feather: f32,
        segments: u32,
    ) {
        let base = self.vertices.len() as u32;
        self.vertices.push(GpuChartVertex {
            pos: [cx, cy],
            color,
            aa_coord: 0.0,
            aa_feather: feather,
        });
        for i in 0..segments {
            let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
            self.vertices.push(GpuChartVertex {
                pos: [cx + radius * a.cos(), cy + radius * a.sin()],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            });
        }
        for i in 0..segments {
            let next = if i + 1 == segments { 0 } else { i + 1 };
            self.indices
                .extend_from_slice(&[base, base + 1 + i, base + 1 + next]);
        }
    }

    fn push_solid_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: [f32; 4]) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[
            GpuChartVertex {
                pos: [x0, y0],
                color,
                aa_coord: 0.0,
                aa_feather: 1.0,
            },
            GpuChartVertex {
                pos: [x1, y0],
                color,
                aa_coord: 0.0,
                aa_feather: 1.0,
            },
            GpuChartVertex {
                pos: [x1, y1],
                color,
                aa_coord: 0.0,
                aa_feather: 1.0,
            },
            GpuChartVertex {
                pos: [x0, y1],
                color,
                aa_coord: 0.0,
                aa_feather: 1.0,
            },
        ]);
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn push_polyline(&mut self, line: &PolylineLayer, ox: f32, oy: f32, dpr: f32) {
        if line.points.len() < 2 || line.stroke_width.value() <= 0.0 || line.color.alpha() <= 0.0 {
            return;
        }
        let pts: Vec<Vec2> = line
            .points
            .iter()
            .map(|p| Vec2::new((ox + p.x.value()) * dpr, (oy + p.y.value()) * dpr))
            .collect();
        if line.points.len() == 2 && line.glow.is_none() {
            let a = pts[0];
            let b = pts[1];
            let w_px = snap_hairline_px(line.stroke_width.value(), dpr);
            let color = line.color.to_premul_linear().0;
            if (a.y - b.y).abs() <= 0.01 && w_px > 0.0 {
                let y0 = (a.y - w_px * 0.5).round();
                let y1 = y0 + w_px;
                let x_min = a.x.min(b.x).round();
                let x_max = a.x.max(b.x).round();
                if let Some((dash_px, gap_px)) = line.dash
                    && dash_px > 0.0
                    && gap_px > 0.0
                {
                    let dash = (dash_px * dpr).round().max(1.0);
                    let gap = (gap_px * dpr).round().max(1.0);
                    let mut x = x_min;
                    while x < x_max {
                        let x_end = (x + dash).min(x_max);
                        if x_end > x {
                            self.push_solid_rect(x, y0, x_end, y1, color);
                        }
                        x += dash + gap;
                    }
                } else if x_max > x_min {
                    self.push_solid_rect(x_min, y0, x_max, y1, color);
                }
                return;
            }
            if (a.x - b.x).abs() <= 0.01 && w_px > 0.0 {
                let x0 = (a.x - w_px * 0.5).round();
                let x1 = x0 + w_px;
                let y_min = a.y.min(b.y).round();
                let y_max = a.y.max(b.y).round();
                if let Some((dash_px, gap_px)) = line.dash
                    && dash_px > 0.0
                    && gap_px > 0.0
                {
                    let dash = (dash_px * dpr).round().max(1.0);
                    let gap = (gap_px * dpr).round().max(1.0);
                    let mut y = y_min;
                    while y < y_max {
                        let y_end = (y + dash).min(y_max);
                        if y_end > y {
                            self.push_solid_rect(x0, y, x1, y_end, color);
                        }
                        y += dash + gap;
                    }
                } else if y_max > y_min {
                    self.push_solid_rect(x0, y_min, x1, y_max, color);
                }
                return;
            }
        }
        let half_w = (line.stroke_width.value() * dpr * 0.5).max(0.5);
        if let Some((dash_px, gap_px)) = line.dash
            && dash_px > 0.0
            && gap_px > 0.0
        {
            let segments = split_dashed_polyline(&pts, line.closed, dash_px * dpr, gap_px * dpr);
            if let Some(glow) = line.glow
                && glow.width > 0.0
                && glow.alpha > 0.0
            {
                let gcol = line
                    .color
                    .with_opacity(line.color.alpha() * glow.alpha.clamp(0.0, 1.0))
                    .to_premul_linear()
                    .0;
                for seg in &segments {
                    self.push_polyline_strip(
                        seg,
                        false,
                        line.join,
                        half_w + glow.width * dpr,
                        gcol,
                        -3.0,
                    );
                }
            }
            let color = line.color.to_premul_linear().0;
            let aa_pad = 0.75;
            let outer_hw = half_w + aa_pad;
            let feather = aa_pad / outer_hw;
            for seg in &segments {
                self.push_polyline_strip(seg, false, line.join, outer_hw, color, feather);
            }
            return;
        }
        if let Some(glow) = line.glow
            && glow.width > 0.0
            && glow.alpha > 0.0
        {
            let gcol = line
                .color
                .with_opacity(line.color.alpha() * glow.alpha.clamp(0.0, 1.0))
                .to_premul_linear()
                .0;
            self.push_polyline_strip(
                &pts,
                line.closed,
                line.join,
                half_w + glow.width * dpr,
                gcol,
                -3.0,
            );
        }
        let color = line.color.to_premul_linear().0;
        let aa_pad = 0.75;
        let outer_hw = half_w + aa_pad;
        let feather = aa_pad / outer_hw;
        self.push_polyline_strip(&pts, line.closed, line.join, outer_hw, color, feather);
    }

    fn push_polyline_strip(
        &mut self,
        pts: &[Vec2],
        closed: bool,
        join: LineJoin,
        outer_hw: f32,
        color: [f32; 4],
        feather: f32,
    ) {
        let count = pts.len();
        let seg_count = if closed { count } else { count - 1 };

        let mut prev_right_a = Vec2::ZERO;
        let mut prev_right_b = Vec2::ZERO;
        let mut has_prev = false;

        for i in 0..seg_count {
            let a = pts[i];
            let b = pts[(i + 1) % count];
            let d = b - a;
            let len = d.length();
            if len <= 1e-4 {
                continue;
            }
            let dir = Vec2::new(d.x / len, d.y / len);
            let normal = Vec2::new(-dir.y, dir.x);
            let off = Vec2::new(normal.x * outer_hw, normal.y * outer_hw);

            let p0 = a + off;
            let p1 = a - off;
            let p2 = b + off;
            let p3 = b - off;

            let base = self.vertices.len() as u32;
            self.vertices.extend_from_slice(&[
                GpuChartVertex {
                    pos: [p0.x, p0.y],
                    color,
                    aa_coord: 1.0,
                    aa_feather: feather,
                },
                GpuChartVertex {
                    pos: [p1.x, p1.y],
                    color,
                    aa_coord: -1.0,
                    aa_feather: feather,
                },
                GpuChartVertex {
                    pos: [p2.x, p2.y],
                    color,
                    aa_coord: 1.0,
                    aa_feather: feather,
                },
                GpuChartVertex {
                    pos: [p3.x, p3.y],
                    color,
                    aa_coord: -1.0,
                    aa_feather: feather,
                },
            ]);
            self.indices.extend_from_slice(&[
                base,
                base + 1,
                base + 2,
                base + 2,
                base + 1,
                base + 3,
            ]);

            if has_prev {
                self.push_join(a, prev_right_a, prev_right_b, p0, p1, join, color, feather);
            }
            prev_right_a = p2;
            prev_right_b = p3;
            has_prev = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_join(
        &mut self,
        center: Vec2,
        prev_top: Vec2,
        prev_bot: Vec2,
        next_top: Vec2,
        next_bot: Vec2,
        join: LineJoin,
        color: [f32; 4],
        feather: f32,
    ) {
        let _ = join;
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&[
            GpuChartVertex {
                pos: [center.x, center.y],
                color,
                aa_coord: 0.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [prev_top.x, prev_top.y],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [next_top.x, next_top.y],
                color,
                aa_coord: 1.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [prev_bot.x, prev_bot.y],
                color,
                aa_coord: -1.0,
                aa_feather: feather,
            },
            GpuChartVertex {
                pos: [next_bot.x, next_bot.y],
                color,
                aa_coord: -1.0,
                aa_feather: feather,
            },
        ]);
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 3, base + 4]);
    }

    fn push_mesh(&mut self, mesh: &ColoredMesh, ox: f32, oy: f32, dpr: f32) {
        if mesh.vertices.is_empty() || mesh.indices.is_empty() {
            return;
        }
        let base = self.vertices.len() as u32;
        for v in &mesh.vertices {
            self.vertices.push(GpuChartVertex {
                pos: [(ox + v.position.x) * dpr, (oy + v.position.y) * dpr],
                color: v.color.to_premul_linear().0,
                aa_coord: 0.0,
                aa_feather: 1.0,
            });
        }
        for &idx in &mesh.indices {
            if (idx as usize) < mesh.vertices.len() {
                self.indices.push(base + idx);
            }
        }
    }
}

fn split_dashed_polyline(pts: &[Vec2], closed: bool, dash: f32, gap: f32) -> Vec<Vec<Vec2>> {
    let count = pts.len();
    if count < 2 {
        return Vec::new();
    }
    let seg_count = if closed { count } else { count - 1 };
    let period = dash + gap;
    let mut out = Vec::new();
    let mut dist = 0.0f32;
    let mut current: Vec<Vec2> = Vec::new();

    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % count];
        let d = b - a;
        let len = d.length();
        if len <= 1e-4 {
            continue;
        }
        let mut cursor = 0.0f32;
        while cursor < len - 1e-4 {
            let phase = (dist + cursor) % period;
            let in_dash = phase < dash;
            let rem_phase = if in_dash {
                dash - phase
            } else {
                period - phase
            };
            let step = rem_phase.min(len - cursor);
            let t0 = cursor / len;
            let t1 = (cursor + step) / len;
            let p0 = Vec2::new(a.x + d.x * t0, a.y + d.y * t0);
            let p1 = Vec2::new(a.x + d.x * t1, a.y + d.y * t1);
            if in_dash {
                if current.is_empty() {
                    current.push(p0);
                }
                current.push(p1);
                if phase + step >= dash - 1e-4 {
                    if current.len() >= 2 {
                        out.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
            } else if current.len() >= 2 {
                out.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
            cursor += step;
        }
        dist += len;
    }
    if current.len() >= 2 {
        out.push(current);
    }
    out
}

#[derive(Default)]
pub struct ChartStore {
    entries: AHashMap<NodeId, ChartContent>,
}

impl ChartStore {
    pub fn new() -> Self {
        Self {
            entries: AHashMap::with_capacity(16),
        }
    }

    pub fn set(&mut self, node: NodeId, content: ChartContent) {
        self.entries.insert(node, content);
    }

    pub fn get(&self, node: NodeId) -> Option<&ChartContent> {
        self.entries.get(&node)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut ChartContent> {
        self.entries.get_mut(&node)
    }

    pub fn remove(&mut self, node: NodeId) {
        self.entries.remove(&node);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
