use ui_core::{
    chart::{ChartContent, ChartLayer, ColoredMesh, ColoredVertex, PolylineLayer},
    color::Color,
    math::{LogicalPoint, px},
};
use ui_kit::theme::Theme;

use crate::{
    model::{self, MAX_ZOOM, MIN_ZOOM, Projection, Vessel},
    palette::MapPalette,
    scene::MapScene,
};

const BORDER_DASH_PX: f32 = 6.0;
const BORDER_GAP_PX: f32 = 4.0;
const BORDER_WIDTH_PX: f32 = 1.6;
const ROAD_MAJOR_WIDTH_PX: f32 = 1.4;
const ROAD_MINOR_WIDTH_PX: f32 = 1.2;

const MARKER_LENGTH_NEAR_PX: f32 = 10.0;
const MARKER_LENGTH_FAR_PX: f32 = 12.0;
const MARKER_WIDTH_RATIO: f32 = 0.7;
const HEXAGON_RADIUS_NEAR_PX: f32 = 3.2;
const HEXAGON_RADIUS_FAR_PX: f32 = 4.2;
const HEXAGON_SIDES: usize = 6;
const HOVER_RING_RADIUS_PX: f32 = 8.5;
const HOVER_RING_STROKE_PX: f32 = 2.0;
const HOVER_RING_SEGMENTS: usize = 24;

pub fn build_map_chart(
    scene: Option<&MapScene>,
    projection: Projection,
    vessels: &[Vessel],
    hovered_mmsi: Option<u32>,
    palette: &MapPalette,
    theme: &Theme,
) -> ChartContent {
    let mut content = ChartContent::new();
    if !projection.drawable() {
        return content;
    }

    let [vw, vh] = projection.viewport;
    let visible = projection.visible_mercator();
    let cells = model::visible_cells(visible);

    if let Some(scene) = scene {
        let land_layer = scene.land(projection.metres_per_pixel());
        let mut land_mesh = ColoredMesh::default();
        for tri in land_layer.visible_triangles(cells.grown(), visible) {
            let p0 = projection.screen([tri[0], tri[1]]);
            let p1 = projection.screen([tri[2], tri[3]]);
            let p2 = projection.screen([tri[4], tri[5]]);
            let min_x = p0[0].min(p1[0]).min(p2[0]);
            let max_x = p0[0].max(p1[0]).max(p2[0]);
            let min_y = p0[1].min(p1[1]).min(p2[1]);
            let max_y = p0[1].max(p1[1]).max(p2[1]);
            if max_x < -2.0 || min_x > vw + 2.0 || max_y < -2.0 || min_y > vh + 2.0 {
                continue;
            }
            push_triangle(&mut land_mesh, p0, p1, p2, palette.land);
        }
        if !land_mesh.indices.is_empty() {
            content.push_mesh(land_mesh);
        }

        let road_filter = model::road_filter(projection.metres_per_pixel(), projection.zoom);
        let mpp = projection.metres_per_pixel();
        for piece in scene.roads.visible_pieces(cells) {
            let Some(kind_idx) = model::road_path(road_filter, piece, mpp) else {
                continue;
            };
            let raw_pts = scene.roads.piece_points(piece);
            if raw_pts.len() < 2 {
                continue;
            }
            if let Some(points) = project_visible_polyline(raw_pts, projection, 4.0) {
                let (width, color) = if kind_idx == 0 {
                    (ROAD_MAJOR_WIDTH_PX, palette.road)
                } else {
                    (ROAD_MINOR_WIDTH_PX, palette.road_minor)
                };
                content.push_polyline(PolylineLayer::new(points, px(width), color));
            }
        }

        for piece in scene.borders.visible_pieces(cells) {
            let raw_pts = scene.borders.piece_points(piece);
            if raw_pts.len() < 2 {
                continue;
            }
            if let Some(points) = project_visible_polyline(raw_pts, projection, 6.0) {
                content.push_polyline(
                    PolylineLayer::new(points, px(BORDER_WIDTH_PX), palette.border)
                        .with_dash(BORDER_DASH_PX, BORDER_GAP_PX),
                );
            }
        }
    }

    let vessel_mesh = build_vessels_mesh(vessels, projection, palette);
    if !vessel_mesh.indices.is_empty() {
        content.push_mesh(vessel_mesh);
    }

    if let Some(mmsi) = hovered_mmsi
        && let Some(vessel) = vessels.iter().find(|v| v.mmsi == mmsi)
    {
        let center = projection.screen(vessel.position);
        if projection.near_screen(center, HOVER_RING_RADIUS_PX + 8.0) {
            let mut ring_pts = Vec::with_capacity(HOVER_RING_SEGMENTS);
            for segment in 0..HOVER_RING_SEGMENTS {
                let angle = segment as f32 / HOVER_RING_SEGMENTS as f32 * std::f32::consts::TAU;
                ring_pts.push(LogicalPoint::new(
                    px(center[0] + angle.cos() * HOVER_RING_RADIUS_PX),
                    px(center[1] + angle.sin() * HOVER_RING_RADIUS_PX),
                ));
            }
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(ring_pts, px(HOVER_RING_STROKE_PX), palette.hover_ring)
                    .closed(true)
                    .with_glow(
                        theme.palette.glow.line_width * 0.75,
                        theme.palette.glow.line_alpha,
                    ),
            ));
            content.version = content.version.wrapping_add(1);
        }
    }

    content
}

pub fn build_vessels_mesh(
    vessels: &[Vessel],
    projection: Projection,
    palette: &MapPalette,
) -> ColoredMesh {
    let mut mesh = ColoredMesh::default();
    if vessels.is_empty() || !projection.drawable() {
        return mesh;
    }

    let zoom_t = ((projection.zoom - MIN_ZOOM) / (MAX_ZOOM - MIN_ZOOM)).clamp(0.0, 1.0);
    let length = MARKER_LENGTH_NEAR_PX + (MARKER_LENGTH_FAR_PX - MARKER_LENGTH_NEAR_PX) * zoom_t;
    let hex_radius =
        HEXAGON_RADIUS_NEAR_PX + (HEXAGON_RADIUS_FAR_PX - HEXAGON_RADIUS_NEAR_PX) * zoom_t;

    for vessel in vessels.iter().filter(|vessel| !vessel.is_directional()) {
        let pos = projection.screen(vessel.position);
        if !projection.near_screen(pos, hex_radius + 2.0) {
            continue;
        }
        let color = palette.ships[vessel.ship_type.index()];
        push_hexagon(&mut mesh, pos, hex_radius, color);
    }

    for vessel in vessels.iter().filter(|vessel| vessel.is_directional()) {
        let pos = projection.screen(vessel.position);
        if !projection.near_screen(pos, length) {
            continue;
        }
        let color = palette.ships[vessel.ship_type.index()];
        push_directional_triangle(&mut mesh, pos, vessel.facing(), length, color);
    }

    mesh
}

fn project_visible_polyline(
    raw_pts: &[[f32; 2]],
    projection: Projection,
    margin: f32,
) -> Option<Vec<LogicalPoint>> {
    let [vw, vh] = projection.viewport;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut points = Vec::with_capacity(raw_pts.len());
    for pt in raw_pts {
        let s = projection.screen(*pt);
        min_x = min_x.min(s[0]);
        max_x = max_x.max(s[0]);
        min_y = min_y.min(s[1]);
        max_y = max_y.max(s[1]);
        points.push(LogicalPoint::new(px(s[0]), px(s[1])));
    }
    if max_x < -margin || min_x > vw + margin || max_y < -margin || min_y > vh + margin {
        return None;
    }
    Some(points)
}

fn push_triangle(mesh: &mut ColoredMesh, a: [f32; 2], b: [f32; 2], c: [f32; 2], color: Color) {
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(ColoredVertex::new(a[0], a[1], color));
    mesh.vertices.push(ColoredVertex::new(b[0], b[1], color));
    mesh.vertices.push(ColoredVertex::new(c[0], c[1], color));
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
}

fn push_hexagon(mesh: &mut ColoredMesh, center: [f32; 2], radius: f32, color: Color) {
    let base = mesh.vertices.len() as u32;
    mesh.vertices
        .push(ColoredVertex::new(center[0], center[1], color));
    for segment in 0..HEXAGON_SIDES {
        let angle = segment as f32 / HEXAGON_SIDES as f32 * std::f32::consts::TAU;
        mesh.vertices.push(ColoredVertex::new(
            center[0] + angle.cos() * radius,
            center[1] + angle.sin() * radius,
            color,
        ));
    }
    for segment in 0..HEXAGON_SIDES as u32 {
        let next = (segment + 1) % HEXAGON_SIDES as u32;
        mesh.indices
            .extend_from_slice(&[base, base + 1 + segment, base + 1 + next]);
    }
}

fn push_directional_triangle(
    mesh: &mut ColoredMesh,
    center: [f32; 2],
    facing_degrees: f32,
    length: f32,
    color: Color,
) {
    let (sin, cos) = facing_degrees.to_radians().sin_cos();
    let direction = [sin, -cos];
    let normal = [-direction[1], direction[0]];
    let half = length * 0.5;
    let half_width = length * MARKER_WIDTH_RATIO * 0.5;
    let tip = [
        center[0] + direction[0] * half,
        center[1] + direction[1] * half,
    ];
    let back = [
        center[0] - direction[0] * half,
        center[1] - direction[1] * half,
    ];
    let left = [
        back[0] + normal[0] * half_width,
        back[1] + normal[1] * half_width,
    ];
    let right = [
        back[0] - normal[0] * half_width,
        back[1] - normal[1] * half_width,
    ];
    push_triangle(mesh, tip, left, right, color);
}
