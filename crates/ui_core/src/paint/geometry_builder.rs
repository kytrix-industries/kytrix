use bytes::Bytes;

use crate::{
    math::{LogicalPoint, LogicalPx, LogicalRect, px},
    paint::geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
};

const VERTEX_STRIDE: u32 = 12;
const FILL_INTERIOR: f32 = -1.0;
const EDGE_COVERAGE: f32 = 0.0;

#[derive(Clone, Copy, Debug)]
pub struct StrokeStyle<'a> {
    pub width: LogicalPx,
    pub dashes: Option<&'a [LogicalPx]>,
    pub phase: LogicalPx,
}

impl Default for StrokeStyle<'_> {
    fn default() -> Self {
        Self {
            width: px(1.0),
            dashes: None,
            phase: LogicalPx::ZERO,
        }
    }
}

pub struct GeometryBatch {
    mesh: MeshBuilder,
}

impl Default for GeometryBatch {
    fn default() -> Self {
        Self {
            mesh: MeshBuilder::new(),
        }
    }
}

impl GeometryBatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mesh.indices.is_empty()
    }

    pub fn stroke_polyline(
        &mut self,
        points: &[LogicalPoint],
        style: &StrokeStyle<'_>,
        scale: f32,
    ) {
        push_stroke(&mut self.mesh, points, style, scale);
    }

    pub fn fill_polygon(&mut self, points: &[LogicalPoint]) {
        push_fill(&mut self.mesh, points);
    }

    #[must_use]
    pub fn build(self) -> Option<GeometryDesc> {
        self.mesh.build()
    }
}

pub fn stroke_polyline(
    points: &[LogicalPoint],
    style: &StrokeStyle<'_>,
    scale: f32,
) -> Option<GeometryDesc> {
    let mut builder = MeshBuilder::new();
    push_stroke(&mut builder, points, style, scale);
    builder.build()
}

fn push_stroke(
    builder: &mut MeshBuilder,
    points: &[LogicalPoint],
    style: &StrokeStyle<'_>,
    scale: f32,
) {
    if !scale.is_finite() || scale <= 0.0 || style.width <= LogicalPx::ZERO {
        return;
    }
    let points: Vec<LogicalPoint> = points
        .iter()
        .copied()
        .filter(|point| point.x.is_finite() && point.y.is_finite())
        .collect();
    if points.len() < 2 {
        return;
    }
    let half = (style.width / scale) * 0.5;
    let runs = dash_runs(&points, style, scale);
    for (start, end) in runs {
        let (start, end) = (start, end);
        let dx = end.x.value() - start.x.value();
        let dy = end.y.value() - start.y.value();
        let length = dx.hypot(dy);
        if length <= 1e-5 {
            continue;
        }
        let nx = -dy / length * half.value();
        let ny = dx / length * half.value();
        let taper = half * 0.5;
        let tx = -dy / length * taper.value();
        let ty = dx / length * taper.value();
        let corners = [
            (LogicalPoint::new(start.x - nx, start.y - ny), EDGE_COVERAGE),
            (
                LogicalPoint::new(start.x - nx + tx, start.y - ny + ty),
                FILL_INTERIOR,
            ),
            (
                LogicalPoint::new(start.x + nx - tx, start.y + ny - ty),
                FILL_INTERIOR,
            ),
            (LogicalPoint::new(start.x + nx, start.y + ny), EDGE_COVERAGE),
            (LogicalPoint::new(end.x - nx, end.y - ny), EDGE_COVERAGE),
            (
                LogicalPoint::new(end.x - nx + tx, end.y - ny + ty),
                FILL_INTERIOR,
            ),
            (
                LogicalPoint::new(end.x + nx - tx, end.y + ny - ty),
                FILL_INTERIOR,
            ),
            (LogicalPoint::new(end.x + nx, end.y + ny), EDGE_COVERAGE),
        ];
        let base = builder.push_vertices(&corners);
        for column in 0..3 {
            let near = base + column;
            let far = base + 4 + column;
            builder
                .indices
                .extend_from_slice(&[near, near + 1, far, far, near + 1, far + 1]);
        }
        let aa = 1.0 / scale;
        for side in [-1.0f32, 1.0] {
            let inner = side * half.value();
            let outer = side * (half.value() + aa);
            let sx = dx / length;
            let sy = dy / length;
            let fringe = [
                (
                    LogicalPoint::new(
                        px(start.x.value() - sy * inner),
                        px(start.y.value() + sx * inner),
                    ),
                    EDGE_COVERAGE,
                ),
                (
                    LogicalPoint::new(
                        px(start.x.value() - sy * outer),
                        px(start.y.value() + sx * outer),
                    ),
                    1.0,
                ),
                (
                    LogicalPoint::new(
                        px(end.x.value() - sy * inner),
                        px(end.y.value() + sx * inner),
                    ),
                    EDGE_COVERAGE,
                ),
                (
                    LogicalPoint::new(
                        px(end.x.value() - sy * outer),
                        px(end.y.value() + sx * outer),
                    ),
                    1.0,
                ),
            ];
            let fringe_base = builder.push_vertices(&fringe);
            builder.indices.extend_from_slice(&[
                fringe_base,
                fringe_base + 1,
                fringe_base + 2,
                fringe_base + 2,
                fringe_base + 1,
                fringe_base + 3,
            ]);
        }
    }
}

pub fn fill_polygon(points: &[LogicalPoint]) -> Option<GeometryDesc> {
    let mut builder = MeshBuilder::new();
    push_fill(&mut builder, points);
    builder.build()
}

fn push_fill(builder: &mut MeshBuilder, points: &[LogicalPoint]) {
    let Some(points) = clean_polygon(points) else {
        return;
    };
    if convex(&points) {
        let center = average(&points);
        let boundary = points
            .iter()
            .map(|point| (point.x, point.y, EDGE_COVERAGE))
            .collect::<Vec<_>>();
        let base = builder.push_triples(&boundary);
        let center_index = builder.push_vertex((center.x, center.y, FILL_INTERIOR));
        for index in 0..points.len() as u32 {
            let next = (index + 1) % points.len() as u32;
            builder
                .indices
                .extend_from_slice(&[base + index, base + next, center_index]);
        }
        return;
    }
    let Some(triangles) = triangulate(&points) else {
        return;
    };
    for [a, b, c] in triangles {
        let center = LogicalPoint::new(
            px((points[a].x.value() + points[b].x.value() + points[c].x.value()) / 3.0),
            px((points[a].y.value() + points[b].y.value() + points[c].y.value()) / 3.0),
        );
        let vertices = [
            (points[a].x, points[a].y, EDGE_COVERAGE),
            (points[b].x, points[b].y, EDGE_COVERAGE),
            (points[c].x, points[c].y, EDGE_COVERAGE),
            (center.x, center.y, FILL_INTERIOR),
        ];
        let base = builder
            .push_vertices(&vertices.map(|(x, y, coverage)| (LogicalPoint::new(x, y), coverage)));
        builder.indices.extend_from_slice(&[
            base,
            base + 1,
            base + 3,
            base + 1,
            base + 2,
            base + 3,
            base + 2,
            base,
            base + 3,
        ]);
    }
}

struct MeshBuilder {
    vertices: Vec<f32>,
    indices: Vec<u32>,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    has_bounds: bool,
}

impl MeshBuilder {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
            has_bounds: false,
        }
    }

    fn push_vertex(&mut self, vertex: (LogicalPx, LogicalPx, f32)) -> u32 {
        let (x, y) = (vertex.0.value(), vertex.1.value());
        self.min_x = self.min_x.min(x);
        self.min_y = self.min_y.min(y);
        self.max_x = self.max_x.max(x);
        self.max_y = self.max_y.max(y);
        self.has_bounds = true;
        self.vertices.extend_from_slice(&[x, y, vertex.2]);
        self.vertices.len() as u32 / 3 - 1
    }

    fn push_triples(&mut self, vertices: &[(LogicalPx, LogicalPx, f32)]) -> u32 {
        let first = self.vertices.len() as u32 / 3;
        for vertex in vertices {
            self.push_vertex(*vertex);
        }
        first
    }

    fn push_vertices(&mut self, vertices: &[(LogicalPoint, f32)]) -> u32 {
        let first = self.vertices.len() as u32 / 3;
        for (point, coverage) in vertices {
            self.push_vertex((point.x, point.y, *coverage));
        }
        first
    }

    fn build(self) -> Option<GeometryDesc> {
        if self.indices.is_empty() || !self.has_bounds {
            return None;
        }
        let bounds = LogicalRect::new(
            px(self.min_x),
            px(self.min_y),
            px((self.max_x - self.min_x).max(0.0)),
            px((self.max_y - self.min_y).max(0.0)),
        );
        if !bounds.is_finite() {
            return None;
        }
        let mut vertex_bytes = Vec::with_capacity(self.vertices.len() * 4);
        for value in self.vertices {
            vertex_bytes.extend_from_slice(&value.to_ne_bytes());
        }
        let mut index_bytes = Vec::with_capacity(self.indices.len() * 4);
        for index in self.indices {
            index_bytes.extend_from_slice(&index.to_ne_bytes());
        }
        Some(GeometryDesc {
            vertex_bytes: Bytes::from(vertex_bytes),
            index_bytes: Bytes::from(index_bytes),
            vertex_stride: VERTEX_STRIDE,
            index_type: IndexType::U32,
            topology: Topology::TriangleList,
            bounds,
            pipeline: GeometryPipeline::Ui,
        })
    }
}

fn dash_runs(
    points: &[LogicalPoint],
    style: &StrokeStyle<'_>,
    scale: f32,
) -> Vec<(LogicalPoint, LogicalPoint)> {
    let Some(dashes) = style.dashes else {
        return points.windows(2).map(|pair| (pair[0], pair[1])).collect();
    };
    let pattern: Vec<f32> = dashes
        .iter()
        .map(|dash| dash.value() / scale)
        .filter(|dash| dash.is_finite() && *dash > 0.0)
        .collect();
    if pattern.is_empty() {
        return Vec::new();
    }
    let total: f32 = pattern.iter().sum();
    if total <= 0.0 {
        return Vec::new();
    }
    let mut phase = (style.phase.value() / scale).rem_euclid(total);
    let mut pattern_index = 0usize;
    let mut remaining = pattern[0];
    while phase > 0.0 {
        if phase >= remaining {
            phase -= remaining;
            pattern_index = (pattern_index + 1) % pattern.len();
            remaining = pattern[pattern_index];
        } else {
            remaining -= phase;
            phase = 0.0;
        }
    }
    let mut on = pattern_index.is_multiple_of(2);
    let mut runs: Vec<(LogicalPoint, LogicalPoint)> = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let dx = end.x.value() - start.x.value();
        let dy = end.y.value() - start.y.value();
        let length = dx.hypot(dy);
        if length <= 1e-5 {
            continue;
        }
        let mut travelled = 0.0;
        while travelled < length {
            let step = remaining.min(length - travelled);
            if on && step > 1e-5 {
                let from = point_on(start, end, travelled / length);
                let to = point_on(start, end, (travelled + step) / length);
                if let Some(last) = runs.last_mut()
                    && points_continuous(last.1, from)
                    && collinear(last.0, last.1, to)
                {
                    last.1 = to;
                } else {
                    runs.push((from, to));
                }
            }
            travelled += step;
            remaining -= step;
            if remaining <= 1e-5 {
                pattern_index = (pattern_index + 1) % pattern.len();
                remaining = pattern[pattern_index];
                on = pattern_index.is_multiple_of(2);
            }
        }
    }
    runs
}

fn points_continuous(a: LogicalPoint, b: LogicalPoint) -> bool {
    (a.x.value() - b.x.value()).abs() <= 1e-4 && (a.y.value() - b.y.value()).abs() <= 1e-4
}

fn collinear(from: LogicalPoint, corner: LogicalPoint, to: LogicalPoint) -> bool {
    let first = (
        corner.x.value() - from.x.value(),
        corner.y.value() - from.y.value(),
    );
    let second = (
        to.x.value() - corner.x.value(),
        to.y.value() - corner.y.value(),
    );
    let cross = first.0 * second.1 - first.1 * second.0;
    let scale = first.0.hypot(first.1) * second.0.hypot(second.1);
    cross.abs() <= scale * 1e-4 && first.0 * second.0 + first.1 * second.1 > 0.0
}

fn point_on(start: LogicalPoint, end: LogicalPoint, t: f32) -> LogicalPoint {
    LogicalPoint::new(
        px(start.x.value() + (end.x.value() - start.x.value()) * t),
        px(start.y.value() + (end.y.value() - start.y.value()) * t),
    )
}

fn clean_polygon(points: &[LogicalPoint]) -> Option<Vec<LogicalPoint>> {
    let mut cleaned: Vec<LogicalPoint> = Vec::with_capacity(points.len());
    for point in points {
        if !point.x.is_finite() || !point.y.is_finite() {
            return None;
        }
        if cleaned.last().is_none_or(|last| {
            (last.x.value() - point.x.value()).abs() > 1e-5
                || (last.y.value() - point.y.value()).abs() > 1e-5
        }) {
            cleaned.push(*point);
        }
    }
    if cleaned.len() > 1 {
        let first = cleaned[0];
        let last = cleaned[cleaned.len() - 1];
        if (first.x.value() - last.x.value()).abs() <= 1e-5
            && (first.y.value() - last.y.value()).abs() <= 1e-5
        {
            cleaned.pop();
        }
    }
    (cleaned.len() >= 3 && signed_area(&cleaned).abs() > 1e-5).then_some(cleaned)
}

fn signed_area(points: &[LogicalPoint]) -> f32 {
    let mut area = 0.0;
    for index in 0..points.len() {
        let current = points[index];
        let next = points[(index + 1) % points.len()];
        area += current.x.value() * next.y.value() - next.x.value() * current.y.value();
    }
    area * 0.5
}

fn convex(points: &[LogicalPoint]) -> bool {
    let sign = signed_area(points).signum();
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        let c = points[(index + 2) % points.len()];
        let cross = (b.x.value() - a.x.value()) * (c.y.value() - b.y.value())
            - (b.y.value() - a.y.value()) * (c.x.value() - b.x.value());
        if cross * sign < -1e-5 {
            return false;
        }
    }
    true
}

fn average(points: &[LogicalPoint]) -> LogicalPoint {
    let count = points.len() as f32;
    let x = points.iter().map(|point| point.x.value()).sum::<f32>() / count;
    let y = points.iter().map(|point| point.y.value()).sum::<f32>() / count;
    LogicalPoint::new(px(x), px(y))
}

fn triangulate(points: &[LogicalPoint]) -> Option<Vec<[usize; 3]>> {
    let mut order: Vec<usize> = (0..points.len()).collect();
    let sign = signed_area(points).signum();
    let mut triangles = Vec::with_capacity(points.len() - 2);
    let mut guard = 0usize;
    while order.len() > 3 {
        guard += 1;
        if guard > points.len() * points.len() {
            return None;
        }
        let mut clipped = false;
        for position in 0..order.len() {
            let previous = order[(position + order.len() - 1) % order.len()];
            let current = order[position];
            let next = order[(position + 1) % order.len()];
            let a = points[previous];
            let b = points[current];
            let c = points[next];
            let cross = (b.x.value() - a.x.value()) * (c.y.value() - a.y.value())
                - (b.y.value() - a.y.value()) * (c.x.value() - a.x.value());
            if cross * sign <= 1e-6 {
                continue;
            }
            if order.iter().copied().any(|index| {
                index != previous
                    && index != current
                    && index != next
                    && point_in_triangle(points[index], a, b, c)
            }) {
                continue;
            }
            triangles.push([previous, current, next]);
            order.remove(position);
            clipped = true;
            break;
        }
        if !clipped {
            return None;
        }
    }
    triangles.push([order[0], order[1], order[2]]);
    Some(triangles)
}

fn point_in_triangle(
    point: LogicalPoint,
    a: LogicalPoint,
    b: LogicalPoint,
    c: LogicalPoint,
) -> bool {
    let d1 = cross(point, a, b);
    let d2 = cross(point, b, c);
    let d3 = cross(point, c, a);
    let has_negative = d1 < -1e-5 || d2 < -1e-5 || d3 < -1e-5;
    let has_positive = d1 > 1e-5 || d2 > 1e-5 || d3 > 1e-5;
    !(has_negative && has_positive)
}

fn cross(point: LogicalPoint, a: LogicalPoint, b: LogicalPoint) -> f32 {
    (b.x.value() - a.x.value()) * (point.y.value() - a.y.value())
        - (b.y.value() - a.y.value()) * (point.x.value() - a.x.value())
}

#[cfg(test)]
mod tests {
    use super::{StrokeStyle, fill_polygon, stroke_polyline};
    use crate::math::{LogicalPoint, px};

    fn points(values: &[(f32, f32)]) -> Vec<LogicalPoint> {
        values
            .iter()
            .map(|(x, y)| LogicalPoint::new(px(*x), px(*y)))
            .collect()
    }

    fn coverage(desc: &crate::paint::geometry::GeometryDesc) -> Vec<f32> {
        desc.vertex_bytes
            .as_chunks::<4>()
            .0
            .as_chunks::<3>()
            .0
            .iter()
            .map(|values| f32::from_ne_bytes(values[2]))
            .collect()
    }

    #[test]
    fn stroke_polyline_has_aa_edges_and_full_interior() {
        let desc = stroke_polyline(
            &points(&[(0.0, 10.0), (40.0, 10.0)]),
            &StrokeStyle {
                width: px(4.0),
                dashes: None,
                phase: px(0.0),
            },
            1.0,
        )
        .expect("stroke");
        let coverage = coverage(&desc);
        assert!(coverage.contains(&0.0), "边界必须有 0 覆盖率");
        assert!(coverage.contains(&-1.0), "内部必须有满覆盖");
        assert_eq!(desc.vertex_stride, 12);
        assert_eq!(desc.index_type, crate::paint::geometry::IndexType::U32);
        assert_eq!(
            desc.topology,
            crate::paint::geometry::Topology::TriangleList
        );
        assert!(
            desc.bounds.size.height > px(4.0),
            "AA fringe 必须计入 bounds"
        );
    }

    #[test]
    fn dashes_split_a_polyline_into_on_off_runs() {
        let desc = stroke_polyline(
            &points(&[(0.0, 10.0), (40.0, 10.0)]),
            &StrokeStyle {
                width: px(2.0),
                dashes: Some(&[px(4.0), px(4.0)]),
                phase: px(0.0),
            },
            1.0,
        )
        .expect("dashed stroke");
        assert_eq!(
            desc.index_bytes.len() / 4,
            5 * 30,
            "40px 4/4 图案 = 5 段 on"
        );
        assert!(desc.bounds.size.width <= px(40.0));
    }

    #[test]
    fn fill_polygon_uses_a_center_fan_for_convex_shapes() {
        let desc = fill_polygon(&points(&[
            (0.0, 0.0),
            (20.0, 0.0),
            (20.0, 10.0),
            (0.0, 10.0),
        ]))
        .expect("fill");
        assert_eq!(desc.index_bytes.len() / 4, 4 * 3, "矩形 = 4 个边界三角形");
        assert_eq!(desc.bounds.size.width, px(20.0));
        let coverage = coverage(&desc);
        assert!(coverage.contains(&0.0));
        assert!(coverage.contains(&-1.0));
    }

    #[cfg(all(windows, feature = "test-support"))]
    #[test]
    fn aa_stroke_renders_a_soft_edge_and_full_interior() {
        use crate::{
            math::LogicalRect,
            node::builder::NodeBuilder,
            paint::{canvas::Canvas, color::Color, primitive::Path, style::PaintSpec},
            test_support::{app::TestApp, snapshot::gpu_guard},
        };

        let _guard = gpu_guard();
        let mut app = TestApp::new();
        let window = app.window_id();
        let size = app.app().window(window).expect("window").size();
        let root = app.app().window(window).expect("window").tree().root();
        let backdrop = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
        NodeBuilder::boxed()
            .layout_override(backdrop)
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("backdrop");
        let stroke = stroke_polyline(
            &points(&[(0.0, 1.5), (40.0, 1.5)]),
            &StrokeStyle {
                width: px(2.0),
                dashes: None,
                phase: px(0.0),
            },
            1.0,
        )
        .expect("stroke");
        let geometry = app
            .app_mut()
            .geometry_mut()
            .insert(stroke)
            .expect("geometry");
        let path_bounds = LogicalRect::new(px(-2.0), px(-2.0), px(44.0), px(6.0));
        let mut canvas = Canvas::new(path_bounds);
        canvas.push_path(Path {
            bounds: path_bounds,
            geometry,
            fill: Color::srgb(1.0, 0.0, 0.0, 1.0),
        });
        let place = LogicalRect::new(px(8.0), px(8.0), px(48.0), px(16.0));
        let root = app.app().window(window).expect("window").tree().root();
        NodeBuilder::canvas(canvas)
            .layout_override(place)
            .build(
                app.app_mut().window_mut(window).expect("window").tree_mut(),
                root,
            )
            .expect("geometry canvas");
        let _ = app.drain().expect("frame");
        let pixels = app.read_pixels().expect("WARP pixels");
        let pixel = |x: u32, y: u32| {
            let offset = ((y * pixels.width + x) * 4) as usize;
            [
                pixels.rgba8[offset],
                pixels.rgba8[offset + 1],
                pixels.rgba8[offset + 2],
                pixels.rgba8[offset + 3],
            ]
        };
        let interior = pixel(28, 9);
        assert!(
            interior[0] > 200 && interior[1] < 80 && interior[2] < 80,
            "线内部必须接近纯红：{interior:?}"
        );
        let rows: Vec<(u32, [u8; 4])> = (5..13).map(|y| (y, pixel(28, y))).collect();
        let edge = rows.iter().find(|(_, color)| {
            color[0] >= 200 && color[1] > 0 && color[1] < 255 && color[2] > 0 && color[2] < 255
        });
        assert!(
            edge.is_some(),
            "AA 边缘必须存在严格介于纯红与纯白之间的像素（排除背景/内部）：{rows:?}"
        );
        let (_, edge) = edge.expect("AA edge");
        assert!(
            (10..=240).contains(&edge[1]) && (10..=240).contains(&edge[2]),
            "边缘覆盖率必须产生可见混合通道：{edge:?}"
        );
    }

    #[test]
    fn concave_fill_polygon_triangulates_without_panicking() {
        let desc = fill_polygon(&points(&[
            (0.0, 0.0),
            (20.0, 0.0),
            (20.0, 10.0),
            (10.0, 4.0),
            (0.0, 10.0),
        ]))
        .expect("concave fill");
        assert!(!desc.index_bytes.is_empty());
        assert_eq!(desc.vertex_stride, 12);
        assert_eq!(desc.bounds.size.width, px(20.0));
    }

    #[test]
    fn dash_pattern_continues_across_collinear_polyline_vertices() {
        let desc = stroke_polyline(
            &points(&[(0.0, 0.0), (3.0, 0.0), (6.0, 0.0)]),
            &StrokeStyle {
                width: px(2.0),
                dashes: Some(&[px(4.0), px(4.0)]),
                phase: px(0.0),
            },
            1.0,
        )
        .expect("dashed polyline");
        assert_eq!(
            desc.index_bytes.len() / 4,
            30,
            "4/4 虚线跨两个共线 segment 必须连续成一个 on 段，不能每段重置"
        );
    }

    #[test]
    fn dash_state_is_not_reset_at_a_bent_vertex() {
        let desc = stroke_polyline(
            &points(&[(0.0, 0.0), (3.0, 0.0), (3.0, 3.0)]),
            &StrokeStyle {
                width: px(2.0),
                dashes: Some(&[px(4.0), px(4.0)]),
                phase: px(0.0),
            },
            1.0,
        )
        .expect("bent dashed polyline");
        assert_eq!(
            desc.index_bytes.len() / 4,
            60,
            "第二段应先继续 on 1px 再 off，不能重新 full on"
        );
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert!(stroke_polyline(&[], &StrokeStyle::default(), 1.0).is_none());
        assert!(stroke_polyline(&points(&[(0.0, 0.0)]), &StrokeStyle::default(), 1.0).is_none());
        assert!(
            stroke_polyline(
                &points(&[(0.0, 0.0), (1.0, 1.0)]),
                &StrokeStyle::default(),
                0.0
            )
            .is_none()
        );
        assert!(fill_polygon(&points(&[(0.0, 0.0), (1.0, 1.0)])).is_none());
    }

    #[test]
    fn a_batch_combines_strokes_and_fills_into_one_mesh() {
        use super::GeometryBatch;

        let stroke_points = [(0.0, 0.0), (10.0, 0.0)];
        let fill_points = [(20.0, 20.0), (30.0, 20.0), (30.0, 30.0)];
        let style = StrokeStyle {
            width: px(2.0),
            dashes: None,
            phase: px(0.0),
        };
        let mut batch = GeometryBatch::new();
        assert!(batch.is_empty(), "a fresh batch has nothing to draw");
        batch.stroke_polyline(&points(&stroke_points), &style, 1.0);
        batch.fill_polygon(&points(&fill_points));
        assert!(!batch.is_empty());
        let desc = batch.build().expect("the batch builds one mesh");
        let stroke = stroke_polyline(&points(&stroke_points), &style, 1.0).expect("stroke");
        let fill = fill_polygon(&points(&fill_points)).expect("fill");
        assert_eq!(
            desc.vertex_bytes.len(),
            stroke.vertex_bytes.len() + fill.vertex_bytes.len(),
            "the batch concatenates every mesh's vertices"
        );
        assert_eq!(
            desc.index_bytes.len(),
            stroke.index_bytes.len() + fill.index_bytes.len(),
            "the batch concatenates every mesh's indices"
        );
        assert_eq!(desc.bounds.origin.x, px(0.0));
        assert_eq!(
            desc.bounds.origin.y,
            px(-2.0),
            "the stroke's AA fringe reaches one device pixel past each side"
        );
        assert_eq!(desc.bounds.size.width, px(30.0));
        assert_eq!(desc.bounds.size.height, px(32.0));
        let first_vertices = (stroke.vertex_bytes.len() / 12) as u32;
        let stroke_indices = stroke.index_bytes.len() / 4;
        let indices: Vec<u32> = desc
            .index_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| u32::from_ne_bytes(*bytes))
            .collect();
        assert_eq!(
            indices[stroke_indices], first_vertices,
            "the fill's first index addresses its first vertex in the shared vertex buffer"
        );
        assert!(desc.vertex_stride == 12);
    }

    #[test]
    fn an_invalid_batch_builds_nothing() {
        use super::GeometryBatch;

        let mut batch = GeometryBatch::new();
        batch.stroke_polyline(&points(&[(0.0, 0.0)]), &StrokeStyle::default(), 1.0);
        batch.fill_polygon(&points(&[(0.0, 0.0), (1.0, 1.0)]));
        assert!(batch.is_empty());
        assert!(batch.build().is_none());
    }
}
