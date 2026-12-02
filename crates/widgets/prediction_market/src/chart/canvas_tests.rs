use std::{rc::Rc, sync::Arc};

use i18n::{embedded, language::codes::LanguageCode, translate::Translate};
use market_participants_model::{
    decimal::{Fraction, Ratio},
    prediction::{PredictionPricePoint, PredictionRange, PredictionSeries},
};
use ui_core::{
    interaction::{ScrollAxes, ScrollConfig},
    math::{DevicePixelRatio, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{canvas::Canvas, style_builder::StyleBuilder},
    test_support::record::PrimitiveKind,
    window::WindowId,
};
use ui_kit::theme::{appearance::Appearance, role::Role};
use widget::test_support::WidgetTestApp;

use super::{
    canvas::ChartCanvas,
    geometry::ChartLayout,
    paint::{ChartSegment, segment_clip},
};
use crate::{
    model::PredictionMarketSnapshot,
    test_support::{charted_market, event_ref, event_with},
};

const WIDTH: LogicalPx = px(760.0);
const HEIGHT: LogicalPx = px(248.0);

fn translate(language: LanguageCode) -> Translate {
    Translate::new(
        Rc::new(embedded::load().expect("the embedded locales should load")),
        language,
    )
}

fn snapshot() -> Arc<PredictionMarketSnapshot> {
    let event = event_ref();
    let (market, legs) = charted_market(&event, "charted");
    let view = event_with(vec![market.clone()]);
    let line = |end: f64| -> Vec<PredictionPricePoint> {
        (0..=60)
            .map(|minute| PredictionPricePoint {
                timestamp: minute * 60_000,
                probability: Fraction::new(Ratio::from_inner(
                    ((20.0 + (end - 20.0) * minute as f64 / 60.0) * 1e16).round() as u128,
                ))
                .expect("the fixture probability is in range"),
            })
            .collect()
    };
    let series = vec![
        PredictionSeries {
            leg: legs[0].clone(),
            points: line(26.0),
        },
        PredictionSeries {
            leg: legs[1].clone(),
            points: line(27.0),
        },
    ];
    Arc::new(PredictionMarketSnapshot::new(
        1,
        PredictionRange::All,
        view,
        market,
        series,
    ))
}

fn empty_snapshot() -> Arc<PredictionMarketSnapshot> {
    let event = event_ref();
    let (market, _) = charted_market(&event, "charted");
    let view = event_with(vec![market.clone()]);
    Arc::new(PredictionMarketSnapshot::new(
        1,
        PredictionRange::All,
        view,
        market,
        Vec::new(),
    ))
}

struct ChartHarness {
    app: WidgetTestApp,
    chart: ChartCanvas,
    page: NodeId,
    node: NodeId,
    window: WindowId,
    snapshot: Arc<PredictionMarketSnapshot>,
}

impl ChartHarness {
    fn new(snapshot: Arc<PredictionMarketSnapshot>) -> Self {
        let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
        let window = app.window();
        let page = page(&mut app, WIDTH, HEIGHT);
        let mut chart = app.with_cx(|_| ChartCanvas::new());
        let node = app
            .with_cx(|cx| chart.build(cx, page))
            .expect("the chart builds");
        app.drain();
        Self {
            app,
            chart,
            page,
            node,
            window,
            snapshot,
        }
    }

    fn sync(&mut self) -> bool {
        let Self {
            app,
            chart,
            snapshot,
            ..
        } = self;
        app.with_cx(|cx| chart.sync(cx, snapshot, None, None))
            .expect("the chart syncs")
    }

    fn sync_at(&mut self, pointer: LogicalPoint) -> bool {
        let Self {
            app,
            chart,
            snapshot,
            ..
        } = self;
        app.with_cx(|cx| chart.sync(cx, snapshot, Some(pointer), None))
            .expect("the chart syncs")
    }

    fn primitives(&self) -> Vec<widget::test_support::CanvasPrimitive> {
        ChartSegment::all()
            .filter_map(|segment| self.chart.segment_node(segment))
            .flat_map(|node| self.app.canvas_primitives(node))
            .collect()
    }

    fn paint(&mut self) -> Vec<widget::test_support::CanvasPrimitive> {
        let _ = self.sync();
        self.app.drain();
        self.primitives()
    }

    fn segment_canvas(&self, segment: ChartSegment) -> Arc<Canvas> {
        let node = self
            .chart
            .segment_node(segment)
            .unwrap_or_else(|| panic!("the chart built the {segment:?} segment"));
        self.app
            .canvas_handle(node)
            .unwrap_or_else(|| panic!("the {segment:?} segment holds a canvas"))
    }

    fn painted_segments(&self) -> usize {
        let window = self.window;
        self.chart
            .segment_canvases_for_test(self.app.app(), window)
            .into_iter()
            .filter(|(_, canvas)| !canvas.is_empty())
            .count()
    }

    fn all_segment_canvases(&self) -> Vec<Arc<Canvas>> {
        ChartSegment::all()
            .map(|segment| self.segment_canvas(segment))
            .collect()
    }

    fn box_of(&self) -> LogicalRect {
        let bounds = self
            .app
            .tree()
            .get(self.node)
            .expect("the chart node exists")
            .layout()
            .bounds;
        LogicalRect::from_origin_size(
            bounds.origin,
            LogicalSize::new(
                px(bounds.size.width.value().round()),
                px(bounds.size.height.value().round()),
            ),
        )
    }

    fn resize(&mut self, width: LogicalPx, height: LogicalPx) {
        let page = self.page;
        self.app.with_cx(|cx| {
            let style = ui_core::paint::style_builder::StyleBuilder::new()
                .width(width)
                .height(height)
                .flex_col()
                .build();
            cx.tree_mut()
                .set_style(page, style)
                .expect("the page restyles");
        });
        self.app.drain();
    }

    fn change_appearance(&mut self, appearance: Appearance) {
        let theme = self.app.services().theme.clone();
        assert!(
            theme.set_appearance(self.app.app_mut(), appearance),
            "another appearance is a change the pane has to draw"
        );
    }

    fn release(&mut self) {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| chart.release(cx));
    }
}

fn page(app: &mut WidgetTestApp, width: LogicalPx, height: LogicalPx) -> NodeId {
    app.with_cx(|cx| {
        let root = cx.tree().root();
        NodeBuilder::boxed()
            .id("TEST_PREDICTION_MARKET_CANVAS_PAGE")
            .style(
                ui_core::paint::style_builder::StyleBuilder::new()
                    .width(width)
                    .height(height)
                    .flex_col()
                    .build(),
            )
            .build(cx.tree_mut(), root)
            .expect("the page builds")
    })
}

fn kinds(primitives: &[widget::test_support::CanvasPrimitive]) -> Vec<PrimitiveKind> {
    primitives.iter().map(|primitive| primitive.kind).collect()
}

fn golden_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(ui_core::test_support::snapshot::device_dir())
        .join(name)
}

#[test]
fn chart_pixels_match_the_reference() {
    let mut harness = ChartHarness::new(snapshot());
    let _ = harness.sync();
    harness.app.drain();
    let window = harness.window;
    let target = harness.app.app().window(window).expect("window");
    let image = ui_core::test_support::pixels::render_offscreen(
        harness.app.app(),
        target,
        (760, 248),
        DevicePixelRatio::ONE,
        &[],
    )
    .expect("offscreen render");
    let path = golden_path("chart_760x248_dpr1.rgba");
    if std::env::var("KYTRIX_CAPTURE_GOLDEN").is_ok() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("golden dir");
        std::fs::write(&path, &image.rgba8).expect("golden write");
    }
    let expected = std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "chart_760x248_dpr1.rgba: no golden for device `{}` at {}: {error} (capture it with KYTRIX_CAPTURE_GOLDEN=1 on that device)",
            ui_core::test_support::snapshot::device_dir(),
            path.display()
        )
    });
    assert_eq!(
        image.rgba8.len(),
        expected.len(),
        "golden size must match the readback"
    );
    let differing = image
        .rgba8
        .iter()
        .zip(expected.iter())
        .filter(|(drawn, reference)| drawn != reference)
        .count();
    eprintln!(
        "chart golden: compared {} bytes, differing {differing}",
        expected.len()
    );
    if differing > 0 {
        let width = 760usize;
        let mut shown = 0usize;
        for pixel in 0..expected.len() / 4 {
            let range = pixel * 4..pixel * 4 + 4;
            let drawn = &image.rgba8[range.clone()];
            let golden = &expected[range];
            if drawn == golden {
                continue;
            }
            eprintln!(
                "differing pixel ({}, {}): drawn {drawn:?}, golden {golden:?}",
                pixel % width,
                pixel / width
            );
            shown += 1;
            if shown == 20 {
                break;
            }
        }
    }
    assert_eq!(
        differing, 0,
        "chart pixels differ from the golden in {differing} bytes"
    );
}

#[test]
fn a_chart_should_fill_the_box_it_is_given() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync(), "the first frame paints");

    assert_eq!(
        harness.box_of(),
        LogicalRect::new(px(0.0), px(0.0), WIDTH, HEIGHT),
        "the canvas covers the box the node was given"
    );
    assert!(
        harness.painted_segments() > 0,
        "a chart of two lines draws a grid, axes, meshes and labels"
    );
    let kinds = kinds(&harness.paint());
    assert!(
        kinds.contains(&PrimitiveKind::Geometry),
        "the lines are meshes"
    );
    assert!(
        kinds.contains(&PrimitiveKind::GlyphRun),
        "the axes are labelled"
    );
    assert!(
        !harness.sync(),
        "a frame that changed nothing builds nothing (I3)"
    );
}

#[test]
fn every_segment_canvas_covers_its_clip() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync(), "the first frame paints");
    let window = harness.window;
    let layout = ChartLayout::new(harness.box_of());
    let segments = harness
        .chart
        .segment_canvases_for_test(harness.app.app(), window);
    assert_eq!(
        segments.len(),
        ChartSegment::all().count(),
        "every segment draws into a canvas of its own"
    );
    for (segment, canvas) in segments {
        let clip = segment_clip(segment, layout, None);
        assert_eq!(
            canvas.bounds(),
            LogicalRect::from_origin_size(LogicalPoint::ZERO, clip.size),
            "the {segment:?} canvas is the size of its clip"
        );
    }
    let axis = harness
        .chart
        .canvas_for_test(harness.app.app(), window, ChartSegment::AxisLabels)
        .expect("the axis labels draw into a canvas");
    assert_eq!(
        axis.bounds(),
        layout.bounds,
        "the unclipped axis segment spans the whole chart"
    );
}

#[test]
fn a_steady_chart_should_not_request_a_frame() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    let requests = harness.app.frame_requests();

    assert!(!harness.sync(), "the second frame draws nothing");
    assert!(!harness.sync());
    assert_eq!(
        harness.app.frame_requests(),
        requests,
        "a steady chart asks for no frame (I3)"
    );
}

#[test]
fn a_steady_canvas_should_be_kept() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    harness.app.drain();
    let drawn = harness.all_segment_canvases();

    assert!(!harness.sync(), "a steady frame paints nothing");
    assert!(!harness.sync(), "and keeps on painting nothing");
    let kept = harness.all_segment_canvases();
    assert_eq!(
        drawn.len(),
        kept.len(),
        "a steady frame keeps every segment canvas"
    );
    assert!(
        drawn
            .iter()
            .zip(&kept)
            .all(|(drawn, kept)| Arc::ptr_eq(drawn, kept)),
        "a steady frame keeps the segment canvases it is drawn from"
    );
}

#[test]
fn a_chart_should_not_draw_before_it_is_laid_out() {
    let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
    let mut chart = app.with_cx(|_| ChartCanvas::new());
    let root = app.with_cx(|cx| cx.tree().root());
    app.with_cx(|cx| chart.build(cx, root))
        .expect("the chart builds");

    assert!(
        !app.with_cx(|cx| chart.sync(cx, &snapshot(), None, None))
            .expect("the chart syncs"),
        "a chart that was not laid out draws nothing"
    );
    assert_eq!(
        chart.prepared_builds(),
        0,
        "and it prepares nothing it cannot place"
    );
}

#[test]
fn another_appearance_should_repaint_the_chart_in_the_dark_roles() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    let light = harness.segment_canvas(ChartSegment::GridPlot);
    let light_primitives = harness.paint();
    let light_theme = harness.app.services().theme.theme_for(Appearance::Light);
    assert!(
        light_primitives.iter().any(|primitive| {
            primitive.kind == PrimitiveKind::Quad
                && primitive.color == Some(light_theme.role(Role::ChartGrid))
        }),
        "the grid is drawn in the light theme's colour"
    );

    harness.change_appearance(Appearance::Dark);
    assert!(
        harness.sync(),
        "another appearance is a change the pane has to draw"
    );
    let dark = harness.segment_canvas(ChartSegment::GridPlot);
    assert!(
        !Arc::ptr_eq(&light, &dark),
        "the redraw prepared segment canvases of its own"
    );
    let band = harness.paint();
    let dark_theme = harness.app.services().theme.theme_for(Appearance::Dark);
    let dark_grid = band
        .iter()
        .find(|primitive| {
            primitive.kind == PrimitiveKind::Quad
                && primitive.color == Some(dark_theme.role(Role::ChartGrid))
        })
        .expect("the grid is drawn in the dark theme's colour");
    assert_eq!(
        dark_grid.color,
        Some(dark_theme.role(Role::ChartGrid)),
        "the dark appearance repaints the grid in the dark role"
    );
    let dark_line = band
        .iter()
        .find(|primitive| {
            primitive.kind == PrimitiveKind::Geometry
                && primitive.color == Some(dark_theme.role(Role::ChartSeries0))
        })
        .expect("a line is drawn in the dark theme's series colour");
    assert_eq!(
        dark_line.color,
        Some(dark_theme.role(Role::ChartSeries0)),
        "and every line in the dark series palette"
    );
}

#[test]
fn a_chart_that_was_never_written_paints_no_primitives() {
    let harness = ChartHarness::new(snapshot());
    assert!(
        ChartSegment::all().all(|segment| harness.segment_canvas(segment).is_empty()),
        "no sync means no content inside the segment canvases"
    );
    assert!(
        harness.app.paint_entries(harness.node).is_empty(),
        "the chart root holds no canvas of its own"
    );
}

#[test]
fn releasing_a_chart_should_hand_its_geometry_and_node_back() {
    let mut harness = ChartHarness::new(snapshot());
    let baseline = harness.app.app().geometry().len();
    assert!(harness.sync());
    let primitives = harness.paint();
    let mesh = primitives
        .iter()
        .find(|primitive| primitive.kind == PrimitiveKind::Geometry)
        .expect("the canvas draws its meshes");
    assert!(
        mesh.geometry.is_some(),
        "the draw names the geometry it draws: {mesh:?}"
    );
    assert_eq!(
        harness.app.app().geometry().len(),
        baseline + 4,
        "two lines with a halo each are four registered meshes"
    );

    harness.release();
    assert_eq!(
        harness.app.app().geometry().len(),
        baseline,
        "releasing the chart returns its geometry"
    );
    assert!(
        harness.app.tree().get(harness.node).is_err(),
        "the released chart's node and its segment canvases are gone"
    );
}

#[test]
fn another_snapshot_should_repaint_and_hand_the_previous_meshes_back() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    harness.paint();
    let baseline = harness.app.app().geometry().len();
    let builds = harness.chart.prepared_builds();

    harness.snapshot = Arc::new((*harness.snapshot).clone());
    assert!(harness.sync(), "a new snapshot is a new drawing");
    assert_eq!(
        harness.chart.prepared_builds(),
        builds + 1,
        "the prepared frame is rebuilt for the new reading"
    );
    assert_eq!(
        harness.app.app().geometry().len(),
        baseline,
        "the meshes of the frame that was replaced are given back"
    );
    assert!(!harness.sync(), "and the frame settles again");
}

#[test]
fn a_pointer_should_resolve_to_a_sample_without_preparing_again() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    let builds = harness.chart.prepared_builds();
    let plot = ChartLayout::new(harness.box_of()).plot;
    let pointer = LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    );

    let changed = harness
        .app
        .with_cx(|cx| {
            harness
                .chart
                .sync(cx, &harness.snapshot, Some(pointer), None)
        })
        .expect("the chart syncs");

    assert!(changed, "the hovered sample is another drawing");
    assert_eq!(
        harness.chart.prepared_builds(),
        builds,
        "a pointer that moved does not rebuild the prepared frame"
    );
    let hovered = harness
        .chart
        .hovered_sample()
        .expect("the pointer is over the plot");
    assert_eq!(
        hovered.timestamp, 1_800_000,
        "the middle of the window is the half-hour sample"
    );
    assert!(
        !harness
            .app
            .with_cx(|cx| harness
                .chart
                .sync(cx, &harness.snapshot, Some(pointer), None))
            .expect("the chart syncs"),
        "a pointer that did not move is a steady frame"
    );
}

#[test]
fn a_font_stack_change_should_not_rewrite_the_chart_canvas() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync(), "the first frame paints");
    harness.app.drain();
    let drawn = harness.segment_canvas(ChartSegment::AxisLabels);

    let window = harness.app.window();
    let stack = harness.app.app().font_stack().clone();
    harness.app.app_mut().set_font_stack(stack);
    harness
        .app
        .app_mut()
        .request_repaint(window)
        .expect("the host repaints after a font stack change");
    harness.app.drain();

    assert!(
        !harness.sync(),
        "the engine re-rasterizes canvas text; the chart owes no frame"
    );
    assert!(
        Arc::ptr_eq(&drawn, &harness.segment_canvas(ChartSegment::AxisLabels)),
        "the canvas values must survive a font stack change"
    );
    assert!(
        kinds(&harness.primitives()).contains(&PrimitiveKind::GlyphRun),
        "the rendered frame still draws the labels"
    );
}

#[test]
fn a_dpi_change_should_not_rewrite_a_hovered_chart_canvas() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync(), "the first frame paints");
    let plot = ChartLayout::new(harness.box_of()).plot;
    let pointer = LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    );
    assert!(harness.sync_at(pointer), "the hovered frame paints");
    harness.app.drain();
    let drawn = harness.segment_canvas(ChartSegment::AxisLabels);

    let window = harness.app.window();
    harness
        .app
        .app_mut()
        .window_mut(window)
        .expect("the host's window exists")
        .set_device_pixel_ratio(DevicePixelRatio::new(2.0).expect("2x is a valid ratio"));
    harness.app.drain();

    assert!(
        !harness.sync_at(pointer),
        "the engine rasterizes canvas text per window DPR; the chart owes no frame"
    );
    assert!(
        Arc::ptr_eq(&drawn, &harness.segment_canvas(ChartSegment::AxisLabels)),
        "the canvas values must survive a DPI change"
    );
    assert!(
        kinds(&harness.primitives()).contains(&PrimitiveKind::GlyphRun),
        "the rendered frame still draws the labels at the new DPR"
    );
}

#[test]
fn clearing_the_chart_should_draw_the_next_frame_from_scratch() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    harness.paint();
    let builds = harness.chart.prepared_builds();
    assert!(!harness.sync(), "the drawn frame is steady");

    harness.chart.clear_for_test();
    assert!(harness.sync(), "a cleared chart owes a frame");
    assert_eq!(
        harness.chart.prepared_builds(),
        builds + 1,
        "the cleared frame is prepared again"
    );
    assert_eq!(
        harness.app.app().geometry().len(),
        4,
        "and its meshes were replaced, not leaked"
    );
}

#[test]
fn a_language_switch_should_rewrite_the_labels() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    harness.paint();
    let builds = harness.chart.prepared_builds();

    harness.app.switch_language(LanguageCode::ZhCn);
    assert!(harness.sync(), "another language is another set of labels");
    assert_eq!(
        harness.chart.prepared_builds(),
        builds + 1,
        "the axis labels are written in the language showing"
    );
    assert!(
        kinds(&harness.paint()).contains(&PrimitiveKind::GlyphRun),
        "the rewritten labels are drawn"
    );
    assert!(!harness.sync(), "and the frame settles");
}

#[test]
fn an_empty_snapshot_should_draw_no_series_meshes() {
    let mut harness = ChartHarness::new(empty_snapshot());
    let baseline = harness.app.app().geometry().len();
    assert!(
        harness.sync(),
        "the empty frame is still a drawing of its own"
    );

    assert_eq!(
        harness.app.app().geometry().len(),
        baseline,
        "a snapshot with no samples draws no lines and registers no meshes"
    );
    assert_eq!(
        harness.painted_segments(),
        0,
        "a snapshot with no samples leaves every segment canvas empty"
    );
    assert!(
        harness.app.tree().get(harness.node).is_ok(),
        "the chart node is still built"
    );
    assert!(!harness.sync(), "an empty reading is a steady frame too");
}

#[test]
fn a_resize_should_prepare_the_new_box() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    harness.paint();
    let builds = harness.chart.prepared_builds();
    let before = ChartLayout::new(harness.box_of()).plot;

    harness.resize(WIDTH, HEIGHT + px(100.0));
    assert!(harness.sync(), "the new box is another drawing");
    let after = ChartLayout::new(harness.box_of()).plot;

    assert_eq!(
        harness.chart.prepared_builds(),
        builds + 1,
        "a box of another size is a prepared frame of another size"
    );
    assert!(after.size.height > before.size.height, "the plot grew");
    assert!(!harness.sync(), "and it settles again");
}

#[test]
fn a_fractional_resize_should_not_prepare_again() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    harness.paint();
    let builds = harness.chart.prepared_builds();
    let box_before = harness.box_of();

    harness.resize(WIDTH + px(0.3), HEIGHT + px(0.3));

    assert_eq!(
        harness.box_of(),
        box_before,
        "the rounded box is the same box"
    );
    assert!(
        !harness.sync(),
        "a fractional resize is not a drawing (the layout is rounded to whole pixels)"
    );
    assert_eq!(
        harness.chart.prepared_builds(),
        builds,
        "and it prepared nothing"
    );
}

fn scroll_horizontally(harness: &mut ChartHarness, extra_width: LogicalPx, offset: LogicalPx) {
    let window = harness.window;
    let page = harness.page;
    let container = harness.app.with_cx(|cx| {
        let root = cx.tree().root();
        let container = NodeBuilder::boxed()
            .id("TEST_PREDICTION_MARKET_SCROLL")
            .style(
                StyleBuilder::new()
                    .width(WIDTH)
                    .height(HEIGHT)
                    .flex_col()
                    .overflow_hidden()
                    .build(),
            )
            .build(cx.tree_mut(), root)
            .expect("the scroll container builds");
        cx.tree_mut()
            .append_child(container, page)
            .expect("the page moves under the scroll container");
        cx.tree_mut()
            .set_style(
                page,
                StyleBuilder::new()
                    .width(WIDTH + extra_width)
                    .height(HEIGHT)
                    .flex_none()
                    .flex_col()
                    .build(),
            )
            .expect("the page takes the wider content box");
        container
    });
    harness.app.drain();
    let handle = harness
        .app
        .app_mut()
        .make_scroll(
            window,
            container,
            ScrollConfig {
                axes: ScrollAxes::Horizontal,
                line_height: px(48.0),
            },
        )
        .expect("the container scrolls");
    harness
        .app
        .app_mut()
        .set_scroll_content(&handle, LogicalSize::new(WIDTH + extra_width, HEIGHT))
        .expect("the content size is valid");
    harness
        .app
        .app_mut()
        .scroll_to(&handle, LogicalPoint::new(offset, px(0.0)))
        .expect("the offset is valid");
    harness.app.drain();
}

#[test]
fn a_pointer_in_a_scrolled_ancestor_should_still_resolve_to_the_same_sample() {
    let mut harness = ChartHarness::new(snapshot());
    assert!(harness.sync());
    let offset = px(120.0);
    scroll_horizontally(&mut harness, offset, offset);
    assert!(harness.sync(), "the widened chart paints again");
    let plot = ChartLayout::new(harness.box_of()).plot;
    let local = LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    );
    let bounds = harness.box_of();
    let window = LogicalPoint::new(local.x - offset, local.y);
    assert_ne!(
        window,
        LogicalPoint::new(local.x + bounds.origin.x, local.y + bounds.origin.y),
        "滚动祖先必须让窗口坐标与图表局部坐标不同"
    );

    assert!(
        harness
            .app
            .with_cx(|cx| harness
                .chart
                .sync(cx, &harness.snapshot, Some(window), None))
            .expect("the chart syncs"),
        "hovering after the scroll is a new drawing"
    );
    let hovered = harness
        .chart
        .hovered_sample()
        .expect("the pointer is over the plot");
    assert_eq!(
        hovered.timestamp, 1_800_000,
        "指针必须换算到图表局部坐标（不再整体偏移 scroll offset）"
    );
}
