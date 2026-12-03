use crate::{
    math::{LogicalPoint, LogicalRect, LogicalSize, Transform, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
    paint::{
        canvas::Canvas,
        color::Color,
        geometry::{GeometryDesc, GeometryId, GeometryPipeline, IndexType, Topology},
        primitive::{Quad, QuadPaint},
        style::{Clip, PaintSpec, Style, StylePatch},
        style_builder::StyleBuilder,
    },
    render::layer::{LAYER_POOL_BUDGET_BYTES, LayerOp},
    test_support::{
        app::TestApp,
        pixels::{compare_pixels, pixel},
        snapshot::{SnapshotError, SnapshotImage, gpu_guard},
    },
    window::WindowOptions,
};

const WINDOW_WIDTH: f32 = 240.0;
const WINDOW_HEIGHT: f32 = 160.0;
const GROUP_ALPHA: f32 = 0.5;
const GEOMETRY_SIZE: f32 = 72.0;
const GEOMETRY_ORIGIN: [f32; 2] = [80.5, 12.25];
const CANVAS_ORIGIN: [f32; 2] = [130.0, 40.0];
const CANVAS_SIZE: f32 = 80.0;
const PRESSURE_SIZE: f32 = 8192.0;
const PRESSURE_ORIGIN: [f32; 2] = [400.0, 400.0];
const BACKDROP: [u8; 4] = [255, 255, 255, 255];
const GEOMETRY_FILL: Color = Color::srgb(0.2, 0.6, 1.0, 1.0);
const CANVAS_FILL: Color = Color::srgb(1.0, 0.55, 0.1, 1.0);
const PROBE_WINDOW: [f32; 2] = [320.0, 200.0];
const PROBE_CANVAS_ORIGIN: [f32; 2] = [80.0, 16.0];
const PROBE_CANVAS_STEP: f32 = 24.0;
const PROBE_CANVAS_SIZE: f32 = 48.0;
const PROBE_GEOMETRY_ORIGIN: [f32; 2] = [176.0, 16.0];
const PROBE_GEOMETRY_STEP: f32 = 24.0;
const PROBE_CANVAS_A: Color = Color::srgb(1.0, 0.0, 0.0, 1.0);
const PROBE_CANVAS_B: Color = Color::srgb(0.0, 1.0, 0.0, 1.0);
const PROBE_GEOMETRY_A: Color = Color::srgb(1.0, 0.4, 0.0, 1.0);
const PROBE_GEOMETRY_B: Color = Color::srgb(0.4, 0.0, 1.0, 1.0);

struct LayerContentScene {
    app: TestApp,
    geometry: NodeId,
    canvas: NodeId,
}

fn absolute(origin: [f32; 2], size: [f32; 2]) -> Style {
    StyleBuilder::new()
        .absolute()
        .left(px(origin[0]))
        .top(px(origin[1]))
        .size(px(size[0]), px(size[1]))
        .build()
}

fn backdrop(tree: &mut NodeTree, root: NodeId, size: [f32; 2]) {
    NodeBuilder::boxed()
        .layout_override(LogicalRect::from_origin_size(
            LogicalPoint::ZERO,
            LogicalSize::new(px(size[0]), px(size[1])),
        ))
        .paint(PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        })
        .build(tree, root)
        .expect("backdrop");
}

fn layer_group(tree: &mut NodeTree, root: NodeId, size: [f32; 2], opacity: Option<f32>) -> NodeId {
    let group = NodeBuilder::boxed()
        .style(absolute([0.0, 0.0], size))
        .paint(PaintSpec::default())
        .build(tree, root)
        .expect("layer group");
    if let Some(opacity) = opacity {
        assert!(tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(opacity),
                ..StylePatch::default()
            }
        ));
    }
    group
}

fn register_triangle(app: &mut TestApp) -> GeometryId {
    let points = [
        [0.0f32, 0.0, -1.0],
        [GEOMETRY_SIZE, 0.0, -1.0],
        [0.0, GEOMETRY_SIZE, -1.0],
    ];
    let vertex_bytes: Vec<u8> = points
        .iter()
        .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
        .collect();
    app.app_mut()
        .geometry_mut()
        .insert(GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
            vertex_stride: 12,
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(GEOMETRY_SIZE), px(GEOMETRY_SIZE)),
            pipeline: GeometryPipeline::Ui,
        })
        .expect("register triangle geometry")
}

fn mount_geometry(tree: &mut NodeTree, parent: NodeId, geometry: GeometryId, alpha: f32) -> NodeId {
    let node = NodeBuilder::geometry(geometry)
        .style(absolute([0.0, 0.0], [GEOMETRY_SIZE, GEOMETRY_SIZE]))
        .build(tree, parent)
        .expect("geometry child");
    assert!(tree.set_style_patch_for_test(
        node,
        StylePatch {
            foreground: Some(GEOMETRY_FILL.with_opacity(alpha)),
            ..StylePatch::default()
        }
    ));
    node
}

fn move_geometry(app: &mut TestApp, node: NodeId, origin: [f32; 2]) {
    let window = app.window_id();
    app.app_mut()
        .set_geometry_transform(
            window,
            node,
            Transform::translate(px(origin[0]), px(origin[1])),
        )
        .expect("geometry transform");
}

fn tangent_canvas(alpha: f32) -> Canvas {
    let local = LogicalRect::new(px(0.0), px(0.0), px(CANVAS_SIZE), px(CANVAS_SIZE));
    let mut canvas = Canvas::new(local);
    canvas.push_quad(Quad {
        bounds: LogicalRect::new(
            px(-32.0),
            px(-32.0),
            px(CANVAS_SIZE + 64.0),
            px(CANVAS_SIZE + 64.0),
        ),
        corner_radius: [px(0.0); 4],
        paint: QuadPaint::Solid {
            fill: CANVAS_FILL.with_opacity(alpha),
            border: None,
        },
    });
    canvas
}

fn clip_canvas_style() -> Style {
    let mut style = absolute(CANVAS_ORIGIN, [CANVAS_SIZE, CANVAS_SIZE]);
    style.clip = Clip::Rounded([px(24.0), px(4.0), px(12.0), px(32.0)]);
    style
}

fn mount_clipped_canvas(tree: &mut NodeTree, parent: NodeId, canvas: Canvas) -> (NodeId, NodeId) {
    let container = NodeBuilder::boxed()
        .style(clip_canvas_style())
        .paint(PaintSpec::default())
        .build(tree, parent)
        .expect("clipped canvas container");
    let node = NodeBuilder::canvas(canvas)
        .style(absolute([0.0, 0.0], [CANVAS_SIZE, CANVAS_SIZE]))
        .build(tree, container)
        .expect("canvas child");
    (container, node)
}

fn mount_pressure_group(tree: &mut NodeTree, root: NodeId) {
    let group = NodeBuilder::boxed()
        .style(absolute([0.0, 0.0], [PRESSURE_SIZE, PRESSURE_SIZE]))
        .paint(PaintSpec::default())
        .build(tree, root)
        .expect("pressure group");
    assert!(tree.set_style_patch_for_test(
        group,
        StylePatch {
            opacity: Some(GROUP_ALPHA),
            ..StylePatch::default()
        }
    ));
    let local = LogicalRect::new(px(0.0), px(0.0), px(PRESSURE_SIZE), px(PRESSURE_SIZE));
    let mut canvas = Canvas::new(local);
    canvas.push_quad(Quad {
        bounds: local,
        corner_radius: [px(0.0); 4],
        paint: QuadPaint::Solid {
            fill: Color::WHITE,
            border: None,
        },
    });
    NodeBuilder::canvas(canvas)
        .style(absolute(PRESSURE_ORIGIN, [PRESSURE_SIZE, PRESSURE_SIZE]))
        .build(tree, group)
        .expect("pressure canvas");
}

fn layer_content_scene(opacity: Option<f32>, alpha: f32, pressure: bool) -> LayerContentScene {
    let mut app = TestApp::with_options(WindowOptions {
        title: "kytrix layer content".into(),
        size: LogicalSize::new(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
        ..WindowOptions::default()
    });
    let geometry = register_triangle(&mut app);
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let canvas = tangent_canvas(alpha);
    let (geometry_node, canvas_node) = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        backdrop(tree, root, [WINDOW_WIDTH, WINDOW_HEIGHT]);
        let group = layer_group(tree, root, [WINDOW_WIDTH, WINDOW_HEIGHT], opacity);
        let geometry_node = mount_geometry(tree, group, geometry, alpha);
        let (_, canvas_node) = mount_clipped_canvas(tree, group, canvas);
        if pressure {
            mount_pressure_group(tree, root);
        }
        (geometry_node, canvas_node)
    };
    move_geometry(&mut app, geometry_node, GEOMETRY_ORIGIN);
    let _ = app.drain().expect("layer content frame");
    LayerContentScene {
        app,
        geometry: geometry_node,
        canvas: canvas_node,
    }
}

fn probe_canvas(alpha: f32, fill: Color) -> Canvas {
    let local = LogicalRect::new(
        px(0.0),
        px(0.0),
        px(PROBE_CANVAS_SIZE),
        px(PROBE_CANVAS_SIZE),
    );
    let mut canvas = Canvas::new(local);
    canvas.push_quad(Quad {
        bounds: local,
        corner_radius: [px(0.0); 4],
        paint: QuadPaint::Solid {
            fill: fill.with_opacity(alpha),
            border: None,
        },
    });
    canvas
}

fn probe_scene(opacity: Option<f32>, alpha: f32) -> TestApp {
    let mut app = TestApp::with_options(WindowOptions {
        title: "kytrix layer content probe".into(),
        size: LogicalSize::new(px(PROBE_WINDOW[0]), px(PROBE_WINDOW[1])),
        ..WindowOptions::default()
    });
    let geometry = register_triangle(&mut app);
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let geometry_nodes = {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        backdrop(tree, root, PROBE_WINDOW);
        let canvas_group = layer_group(tree, root, PROBE_WINDOW, opacity);
        let geometry_group = layer_group(tree, root, PROBE_WINDOW, opacity);
        for (origin, fill) in [
            (
                [PROBE_CANVAS_ORIGIN[0], PROBE_CANVAS_ORIGIN[1]],
                PROBE_CANVAS_A,
            ),
            (
                [
                    PROBE_CANVAS_ORIGIN[0] + PROBE_CANVAS_STEP,
                    PROBE_CANVAS_ORIGIN[1] + PROBE_CANVAS_STEP,
                ],
                PROBE_CANVAS_B,
            ),
        ] {
            NodeBuilder::canvas(probe_canvas(alpha, fill))
                .style(absolute(origin, [PROBE_CANVAS_SIZE, PROBE_CANVAS_SIZE]))
                .build(tree, canvas_group)
                .expect("probe canvas");
        }
        let mut geometry_nodes = Vec::with_capacity(2);
        for (origin, fill) in [
            ([0.0, 0.0], PROBE_GEOMETRY_A),
            ([PROBE_GEOMETRY_STEP, PROBE_GEOMETRY_STEP], PROBE_GEOMETRY_B),
        ] {
            let node = NodeBuilder::geometry(geometry)
                .style(absolute(origin, [GEOMETRY_SIZE, GEOMETRY_SIZE]))
                .build(tree, geometry_group)
                .expect("probe geometry");
            assert!(tree.set_style_patch_for_test(
                node,
                StylePatch {
                    foreground: Some(fill.with_opacity(alpha)),
                    ..StylePatch::default()
                }
            ));
            geometry_nodes.push(node);
        }
        geometry_nodes
    };
    for (index, node) in geometry_nodes.iter().copied().enumerate() {
        let shift = PROBE_GEOMETRY_STEP * index as f32;
        move_geometry(
            &mut app,
            node,
            [
                PROBE_GEOMETRY_ORIGIN[0] + shift,
                PROBE_GEOMETRY_ORIGIN[1] + shift,
            ],
        );
    }
    let _ = app.drain().expect("layer content probe frame");
    app
}

fn sample(image: &SnapshotImage, point: [f32; 2]) -> [u8; 4] {
    pixel(image, point[0] as u32, point[1] as u32)
}

fn published_layers(app: &TestApp) -> Vec<LayerOp> {
    app.app()
        .window(app.window_id())
        .expect("window")
        .tree()
        .layers()
        .published()
        .to_vec()
}

fn chunk_of(app: &TestApp, node: NodeId) -> crate::paint::scene::ChunkId {
    app.app()
        .window(app.window_id())
        .expect("window")
        .tree()
        .chunk_of(node)
        .expect("content chunk")
}

fn target_bytes(layer: &LayerOp) -> u64 {
    let [width, height] = layer.target.physical_size();
    u64::from(width) * u64::from(height) * 4
}

fn read_pixels(app: &TestApp) -> Option<SnapshotImage> {
    match app.read_pixels() {
        Ok(image) => Some(image),
        Err(SnapshotError::NoRenderer) => {
            eprintln!("skip layer content pixels: no render backend");
            None
        }
        Err(error) => panic!("layer content readback: {error:?}"),
    }
}

fn channel_span(left: [u8; 4], right: [u8; 4]) -> u8 {
    left.iter()
        .zip(right.iter())
        .map(|(left, right)| left.abs_diff(*right))
        .max()
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct LayerContentAudit {
    full_pixels: usize,
    content_pixels: usize,
    edge_pixels: usize,
    full_mismatched: usize,
    edge_mismatched: usize,
    edge_above_one: usize,
    max_full_span: u8,
    max_edge_span: u8,
}

fn audit(baked: &SnapshotImage, layered: &SnapshotImage) -> LayerContentAudit {
    assert_eq!(
        (baked.width, baked.height),
        (layered.width, layered.height),
        "baked and layered readbacks must share a surface size"
    );
    let mut report = LayerContentAudit::default();
    for y in 0..baked.height {
        for x in 0..baked.width {
            let center = pixel(baked, x, y);
            let mut full = true;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let nx = i64::from(x) + i64::from(dx);
                    let ny = i64::from(y) + i64::from(dy);
                    if nx < 0
                        || ny < 0
                        || nx >= i64::from(baked.width)
                        || ny >= i64::from(baked.height)
                    {
                        full = false;
                        continue;
                    }
                    if pixel(baked, nx as u32, ny as u32) != center {
                        full = false;
                    }
                }
            }
            let span = channel_span(center, pixel(layered, x, y));
            if full {
                report.full_pixels += 1;
                if center != BACKDROP {
                    report.content_pixels += 1;
                }
                report.max_full_span = report.max_full_span.max(span);
                if span > 0 {
                    report.full_mismatched += 1;
                }
            } else {
                report.edge_pixels += 1;
                report.max_edge_span = report.max_edge_span.max(span);
                if span > 1 {
                    report.edge_above_one += 1;
                }
                if span > 0 {
                    report.edge_mismatched += 1;
                }
            }
        }
    }
    report
}

#[test]
fn a_layer_group_with_geometry_and_rounded_canvas_content_matches_the_baked_alpha() {
    let _guard = gpu_guard();
    let layered = layer_content_scene(Some(GROUP_ALPHA), 1.0, false);
    let layers = published_layers(&layered.app);
    assert_eq!(
        layers.len(),
        1,
        "geometry/canvas group must take the layer pass"
    );
    let layer = &layers[0];
    assert!(
        (layer.composite - GROUP_ALPHA).abs() < 1e-6,
        "layer composite alpha must be the group opacity: {}",
        layer.composite
    );
    assert!(
        target_bytes(layer) <= LAYER_POOL_BUDGET_BYTES,
        "the parity scene must stay inside the layer budget: {} bytes",
        target_bytes(layer)
    );
    assert!(
        layer.target.physical_origin()[0] > 0,
        "the parity scene must rebase a non-zero layer target origin: {:?}",
        layer.target.physical_origin()
    );
    let geometry_chunk = chunk_of(&layered.app, layered.geometry);
    let canvas_chunk = chunk_of(&layered.app, layered.canvas);
    assert!(
        layer
            .content
            .iter()
            .any(|entry| entry.chunk == geometry_chunk),
        "layer content must include the screen-baked Geometry chunk"
    );
    assert!(
        layer
            .content
            .iter()
            .any(|entry| entry.chunk == canvas_chunk),
        "layer content must include the screen-baked Canvas chunk"
    );
    let Some(layered_pixels) = read_pixels(&layered.app) else {
        return;
    };

    let baked = layer_content_scene(None, GROUP_ALPHA, false);
    assert!(
        published_layers(&baked.app).is_empty(),
        "the per-primitive baked reference must not produce a layer"
    );
    let Some(baked_pixels) = read_pixels(&baked.app) else {
        return;
    };
    let report = audit(&baked_pixels, &layered_pixels);
    eprintln!(
        "layer content parity: full={} content={} edge={} edge_diff={} max_full={} max_edge={} full_mismatch={} edge_over_one={}",
        report.full_pixels,
        report.content_pixels,
        report.edge_pixels,
        report.edge_mismatched,
        report.max_full_span,
        report.max_edge_span,
        report.full_mismatched,
        report.edge_above_one
    );
    assert!(
        report.content_pixels > 3_000,
        "the full-coverage gate needs real shape interior pixels: {report:?}"
    );
    assert!(
        report.edge_pixels > 500,
        "the anti-aliased triangle and rounded clip must produce an edge band: {report:?}"
    );
    assert_eq!(
        report.full_mismatched, 0,
        "full coverage must be byte-identical to the baked per-primitive alpha: {report:?}"
    );
    assert_eq!(report.max_full_span, 0, "full coverage span: {report:?}");
    assert_eq!(
        report.edge_above_one, 0,
        "anti-aliased edge pixels may only differ by one LSB: {report:?}"
    );

    let geometry_inside = sample(
        &baked_pixels,
        [GEOMETRY_ORIGIN[0] + 10.0, GEOMETRY_ORIGIN[1] + 10.0],
    );
    let canvas_inside = sample(
        &baked_pixels,
        [CANVAS_ORIGIN[0] + 40.0, CANVAS_ORIGIN[1] + 40.0],
    );
    assert_ne!(
        geometry_inside, BACKDROP,
        "geometry content must be visible"
    );
    assert_ne!(canvas_inside, BACKDROP, "canvas content must be visible");
    assert_ne!(
        geometry_inside, canvas_inside,
        "geometry and canvas interiors must stay distinguishable"
    );
    assert!(
        geometry_inside[2] > geometry_inside[0].saturating_add(20),
        "the geometry interior must keep its blue tint: {geometry_inside:?}"
    );
    assert!(
        canvas_inside[0] > canvas_inside[2].saturating_add(20),
        "the canvas interior must keep its orange tint: {canvas_inside:?}"
    );
}

#[test]
fn an_over_budget_layer_content_group_falls_back_to_per_primitive_baking() {
    let _guard = gpu_guard();
    let fallback = layer_content_scene(Some(GROUP_ALPHA), 1.0, true);
    let layers = published_layers(&fallback.app);
    assert_eq!(
        layers.len(),
        2,
        "the tested group and the over-budget pressure group must both publish layers"
    );
    let canvas_chunk = chunk_of(&fallback.app, fallback.canvas);
    let tested = layers
        .iter()
        .find(|layer| {
            layer
                .content
                .iter()
                .any(|entry| entry.chunk == canvas_chunk)
        })
        .expect("the tested layer must publish its canvas content");
    assert!(
        target_bytes(tested) <= LAYER_POOL_BUDGET_BYTES,
        "the tested layer target alone must fit the budget: {} bytes",
        target_bytes(tested)
    );
    assert!(
        layers
            .iter()
            .any(|layer| target_bytes(layer) > LAYER_POOL_BUDGET_BYTES),
        "the pressure layer must exceed the layer target budget: {:?}",
        layers.iter().map(target_bytes).collect::<Vec<_>>()
    );
    assert!(
        layers.iter().map(target_bytes).sum::<u64>() > LAYER_POOL_BUDGET_BYTES,
        "the frame's layer targets must exceed the budget so the pass falls back"
    );
    let Some(fallback_pixels) = read_pixels(&fallback.app) else {
        return;
    };

    let baked = layer_content_scene(None, GROUP_ALPHA, false);
    let Some(baked_pixels) = read_pixels(&baked.app) else {
        return;
    };
    let diff = compare_pixels(&baked_pixels, &fallback_pixels, &[]);
    eprintln!(
        "over-budget layer content fallback: span={} at={:?}",
        diff.span, diff.at
    );
    assert_eq!(
        diff.span, 0,
        "the over-budget fallback must bake the per-primitive alpha exactly: span={} at={:?}",
        diff.span, diff.at
    );
}

#[test]
fn a_layer_group_composites_the_alpha_once_for_geometry_and_canvas_content() {
    let _guard = gpu_guard();
    let layered = probe_scene(Some(GROUP_ALPHA), 1.0);
    let layers = published_layers(&layered);
    assert_eq!(
        layers.len(),
        2,
        "both probe groups must take the layer pass"
    );
    assert!(
        layers
            .iter()
            .any(|layer| layer.target.physical_origin()[0] > 0),
        "the probe must exercise a non-zero layer target rebase: {:?}",
        layers
            .iter()
            .map(|layer| layer.target.physical_origin())
            .collect::<Vec<_>>()
    );
    for layer in &layers {
        assert!(
            (layer.composite - GROUP_ALPHA).abs() < 1e-6,
            "probe layer composite must be the group opacity: {}",
            layer.composite
        );
        assert_eq!(
            layer.content.len(),
            2,
            "each probe layer must own both screen-baked content chunks"
        );
    }
    let Some(layered_pixels) = read_pixels(&layered) else {
        return;
    };
    let baked = probe_scene(None, GROUP_ALPHA);
    assert!(
        published_layers(&baked).is_empty(),
        "the per-primitive probe reference must not produce a layer"
    );
    let Some(baked_pixels) = read_pixels(&baked) else {
        return;
    };

    let canvas_overlap_point = [
        PROBE_CANVAS_ORIGIN[0] + PROBE_CANVAS_STEP + 12.0,
        PROBE_CANVAS_ORIGIN[1] + PROBE_CANVAS_STEP + 12.0,
    ];
    let canvas_single_point = [
        PROBE_CANVAS_ORIGIN[0] + PROBE_CANVAS_STEP + 36.0,
        PROBE_CANVAS_ORIGIN[1] + PROBE_CANVAS_STEP + 36.0,
    ];
    let canvas_overlap = sample(&layered_pixels, canvas_overlap_point);
    let canvas_single = sample(&layered_pixels, canvas_single_point);
    let baked_canvas_overlap = sample(&baked_pixels, canvas_overlap_point);
    let baked_canvas_single = sample(&baked_pixels, canvas_single_point);
    eprintln!(
        "canvas layer probe: overlap={canvas_overlap:?} single={canvas_single:?} baked_overlap={baked_canvas_overlap:?} baked_single={baked_canvas_single:?}"
    );
    assert_eq!(
        canvas_overlap, canvas_single,
        "the canvas group alpha must be composited once: overlap={canvas_overlap:?} single={canvas_single:?}"
    );
    assert!(
        channel_span(baked_canvas_overlap, baked_canvas_single) > 16,
        "the per-primitive canvas reference must overdraw its overlap: overlap={baked_canvas_overlap:?} single={baked_canvas_single:?}"
    );
    assert!(
        channel_span(canvas_single, baked_canvas_single) <= 1,
        "the non-overlap canvas pixel must match the baked alpha: layered={canvas_single:?} baked={baked_canvas_single:?}"
    );

    let geometry_overlap_point = [
        PROBE_GEOMETRY_ORIGIN[0] + PROBE_GEOMETRY_STEP + 6.0,
        PROBE_GEOMETRY_ORIGIN[1] + PROBE_GEOMETRY_STEP + 6.0,
    ];
    let geometry_single_point = [
        PROBE_GEOMETRY_ORIGIN[0] + PROBE_GEOMETRY_STEP + 56.0,
        PROBE_GEOMETRY_ORIGIN[1] + PROBE_GEOMETRY_STEP + 6.0,
    ];
    let geometry_overlap = sample(&layered_pixels, geometry_overlap_point);
    let geometry_single = sample(&layered_pixels, geometry_single_point);
    let baked_geometry_overlap = sample(&baked_pixels, geometry_overlap_point);
    let baked_geometry_single = sample(&baked_pixels, geometry_single_point);
    eprintln!(
        "geometry layer probe: overlap={geometry_overlap:?} single={geometry_single:?} baked_overlap={baked_geometry_overlap:?} baked_single={baked_geometry_single:?}"
    );
    assert_eq!(
        geometry_overlap, geometry_single,
        "the geometry group alpha must be composited once: overlap={geometry_overlap:?} single={geometry_single:?}"
    );
    assert!(
        channel_span(baked_geometry_overlap, baked_geometry_single) > 16,
        "the per-primitive geometry reference must overdraw its overlap: overlap={baked_geometry_overlap:?} single={baked_geometry_single:?}"
    );
    assert!(
        channel_span(geometry_single, baked_geometry_single) <= 1,
        "the non-overlap geometry pixel must match the baked alpha: layered={geometry_single:?} baked={baked_geometry_single:?}"
    );
}
