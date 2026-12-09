use crate::{
    color::Color,
    math::{LogicalPoint, LogicalPx, LogicalRect, Vec2},
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChartGlow {
    pub width: f32,
    pub alpha: f32,
}

impl ChartGlow {
    pub const fn new(width: f32, alpha: f32) -> Self {
        Self { width, alpha }
    }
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
    pub glow: Option<ChartGlow>,
}

impl BarInstance {
    pub fn candle(
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        high_y: f32,
        low_y: f32,
        color: Color,
    ) -> Self {
        Self {
            x_center,
            body_width: body_width.max(1.0),
            body_top: open_y.min(close_y),
            body_bottom: open_y.max(close_y),
            wick_width: 1.0,
            wick_top: high_y.min(low_y),
            wick_bottom: high_y.max(low_y),
            body_color: color,
            wick_color: color,
            corner_radius: 0.0,
            glow: None,
        }
    }

    pub fn volume_bar(
        x_center: f32,
        width: f32,
        top_y: f32,
        baseline_y: f32,
        color: Color,
    ) -> Self {
        Self {
            x_center,
            body_width: width.max(1.0),
            body_top: top_y.min(baseline_y),
            body_bottom: top_y.max(baseline_y),
            wick_width: 0.0,
            wick_top: 0.0,
            wick_bottom: 0.0,
            body_color: color,
            wick_color: Color::TRANSPARENT,
            corner_radius: 0.0,
            glow: None,
        }
    }

    pub const fn with_glow(mut self, width: f32, alpha: f32) -> Self {
        self.glow = Some(ChartGlow::new(width, alpha));
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineJoin {
    #[default]
    Miter,
    Bevel,
    Round,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolylineLayer {
    pub points: Vec<LogicalPoint>,
    pub stroke_width: LogicalPx,
    pub color: Color,
    pub join: LineJoin,
    pub cap: LineCap,
    pub miter_limit: f32,
    pub closed: bool,
    pub glow: Option<ChartGlow>,
    pub dash: Option<(f32, f32)>,
}

impl PolylineLayer {
    pub fn new(points: Vec<LogicalPoint>, stroke_width: LogicalPx, color: Color) -> Self {
        Self {
            points,
            stroke_width,
            color,
            join: LineJoin::Miter,
            cap: LineCap::Round,
            miter_limit: 4.0,
            closed: false,
            glow: None,
            dash: None,
        }
    }

    pub fn with_glow(mut self, width: f32, alpha: f32) -> Self {
        self.glow = Some(ChartGlow::new(width, alpha));
        self
    }

    pub fn with_dash(mut self, dash_px: f32, gap_px: f32) -> Self {
        if dash_px > 0.0 && gap_px > 0.0 {
            self.dash = Some((dash_px, gap_px));
        }
        self
    }

    pub fn closed(mut self, closed: bool) -> Self {
        self.closed = closed;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiscInstance {
    pub center: LogicalPoint,
    pub radius: f32,
    pub color: Color,
    pub glow: Option<ChartGlow>,
}

impl DiscInstance {
    pub const fn new(center: LogicalPoint, radius: f32, color: Color) -> Self {
        Self {
            center,
            radius,
            color,
            glow: None,
        }
    }

    pub const fn with_glow(mut self, width: f32, alpha: f32) -> Self {
        self.glow = Some(ChartGlow::new(width, alpha));
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeatmapGrid {
    pub bounds: LogicalRect,
    pub cols: u32,
    pub rows: u32,
    pub cells: Vec<Color>,
}

impl HeatmapGrid {
    pub fn new(bounds: LogicalRect, cols: u32, rows: u32, cells: Vec<Color>) -> Self {
        Self {
            bounds,
            cols,
            rows,
            cells,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColoredVertex {
    pub position: Vec2,
    pub color: Color,
    pub aa_distance: f32,
}

impl ColoredVertex {
    pub const fn new(x: f32, y: f32, color: Color) -> Self {
        Self {
            position: Vec2::new(x, y),
            color,
            aa_distance: 1.0,
        }
    }

    pub const fn with_aa(x: f32, y: f32, color: Color, aa_distance: f32) -> Self {
        Self {
            position: Vec2::new(x, y),
            color,
            aa_distance,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColoredMesh {
    pub vertices: Vec<ColoredVertex>,
    pub indices: Vec<u32>,
}

impl ColoredMesh {
    pub fn area_strip(
        top_points: &[LogicalPoint],
        baseline_y: f32,
        top_color: Color,
        bottom_color: Color,
    ) -> Self {
        if top_points.len() < 2 {
            return Self::default();
        }
        let n = top_points.len();
        let mut vertices = Vec::with_capacity(n * 2);
        let mut indices = Vec::with_capacity((n - 1) * 6);
        for p in top_points {
            vertices.push(ColoredVertex::with_aa(
                p.x.value(),
                p.y.value(),
                top_color,
                1.0,
            ));
            vertices.push(ColoredVertex::with_aa(
                p.x.value(),
                baseline_y,
                bottom_color,
                1.0,
            ));
        }
        for i in 0..(n - 1) {
            let base = (i * 2) as u32;
            indices.extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
        }
        Self { vertices, indices }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChartLayer {
    Bars(Vec<BarInstance>),
    Polyline(PolylineLayer),
    Heatmap(HeatmapGrid),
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

    pub fn clear(&mut self) {
        self.layers.clear();
        self.version = self.version.wrapping_add(1);
    }

    pub fn push_bars(&mut self, bars: Vec<BarInstance>) {
        self.layers.push(ChartLayer::Bars(bars));
        self.version = self.version.wrapping_add(1);
    }

    pub fn push_polyline(&mut self, line: PolylineLayer) {
        self.layers.push(ChartLayer::Polyline(line));
        self.version = self.version.wrapping_add(1);
    }

    pub fn push_heatmap(&mut self, grid: HeatmapGrid) {
        self.layers.push(ChartLayer::Heatmap(grid));
        self.version = self.version.wrapping_add(1);
    }

    pub fn push_mesh(&mut self, mesh: ColoredMesh) {
        self.layers.push(ChartLayer::Mesh(mesh));
        self.version = self.version.wrapping_add(1);
    }
}
