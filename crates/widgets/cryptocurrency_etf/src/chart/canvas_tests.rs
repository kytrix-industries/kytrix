use std::sync::Arc;

use i18n::language::codes::LanguageCode;
use ui_core::{
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, Transform, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::style_builder::StyleBuilder,
    test_support::record::PrimitiveKind,
    window::WindowId,
};
use widget::test_support::WidgetTestApp;

use super::{
    axes::nearest_index,
    canvas::CryptocurrencyEtfChart,
    paint::{ChartSegment, Hover, segment_clip},
    test_support::{dataset, translate},
};
use crate::model::{CryptocurrencyEtfFundSelection, CryptocurrencyEtfWindow};

const WIDTH: f32 = 640.0;
const HEIGHT: f32 = 360.0;

struct ChartHarness {
    app: WidgetTestApp,
    chart: CryptocurrencyEtfChart,
    window: WindowId,
}

impl ChartHarness {
    fn sync(&mut self) -> bool {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs")
    }

    fn sync_locale(&mut self) -> bool {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| chart.sync_locale(cx))
    }

    fn set_view(&mut self) -> bool {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| {
            chart.set_view(
                cx,
                dataset(&[500.0, -250.0, 1_500.0, 3_000.0]),
                CryptocurrencyEtfFundSelection::All,
                CryptocurrencyEtfWindow::All,
            )
        })
    }

    fn canvas(&self) -> &ui_core::paint::canvas::Canvas {
        self.chart
            .canvas_for_test(self.app.app(), self.window)
            .expect("the chart drew a canvas")
    }

    fn segment_canvas(&self, segment: ChartSegment) -> Arc<ui_core::paint::canvas::Canvas> {
        let node = self
            .chart
            .segment_node(segment)
            .unwrap_or_else(|| panic!("the chart built the {segment:?} segment"));
        self.app
            .canvas_handle(node)
            .unwrap_or_else(|| panic!("the {segment:?} segment holds a canvas"))
    }

    fn base_node(&self) -> NodeId {
        self.chart
            .segment_node(ChartSegment::Base)
            .expect("the chart built its base segment")
    }

    fn painted_segments(&self) -> usize {
        let window = self.window;
        self.chart
            .segment_canvases_for_test(self.app.app(), window)
            .into_iter()
            .filter(|(_, canvas)| !canvas.is_empty())
            .count()
    }

    fn primitive_count(&self) -> usize {
        let window = self.window;
        self.chart
            .segment_canvases_for_test(self.app.app(), window)
            .into_iter()
            .map(|(_, canvas)| canvas.primitives().len())
            .sum()
    }

    fn all_segment_canvases(&self) -> Vec<Arc<ui_core::paint::canvas::Canvas>> {
        ChartSegment::all()
            .map(|segment| self.segment_canvas(segment))
            .collect()
    }

    fn primitives(&self) -> Vec<widget::test_support::CanvasPrimitive> {
        ChartSegment::all()
            .filter_map(|segment| self.chart.segment_node(segment))
            .flat_map(|node| self.app.canvas_primitives(node))
            .collect()
    }

    fn layout(&self) -> super::axes::ChartLayout {
        self.chart
            .layout_for_test()
            .expect("the chart was laid out")
    }

    fn release(&mut self) {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| chart.release(cx));
    }
}

fn harness_in(width: f32, height: f32, flows: &[f64]) -> ChartHarness {
    let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
    let window = app.window();
    let page = page(&mut app, width, height);
    let mut chart = app.with_cx(|cx| {
        CryptocurrencyEtfChart::new(
            cx,
            dataset(flows),
            CryptocurrencyEtfFundSelection::All,
            CryptocurrencyEtfWindow::All,
        )
    });
    app.with_cx(|cx| chart.build(cx, page))
        .expect("the chart builds");
    app.drain();
    ChartHarness { app, chart, window }
}

fn harness() -> ChartHarness {
    harness_in(WIDTH, HEIGHT, &[1_000.0, -500.0, 2_000.0])
}

fn page(app: &mut WidgetTestApp, width: f32, height: f32) -> NodeId {
    app.with_cx(|cx| {
        let root = cx.tree().root();
        NodeBuilder::boxed()
            .id("TEST_ETF_PAGE")
            .style(
                StyleBuilder::new()
                    .width(px(width))
                    .height(px(height))
                    .flex_col()
                    .build(),
            )
            .build(cx.tree_mut(), root)
            .expect("the page builds")
    })
}

fn middle_of_plot(harness: &ChartHarness) -> LogicalPoint {
    let plot = harness.layout().plot;
    LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )
}

#[test]
fn a_chart_should_fill_the_box_it_is_given() {
    let mut harness = harness();
    assert!(harness.sync(), "the first frame paints");

    let layout = harness.layout();
    assert_eq!(
        layout.content.size.width,
        px(WIDTH),
        "the content box is the pane's, when the labels fit it"
    );
    assert_eq!(layout.content.size.height, px(HEIGHT));
    assert_eq!(
        harness.canvas().bounds(),
        layout.content,
        "the canvas covers what the frame drew"
    );
    assert!(
        !harness.canvas().is_empty(),
        "a chart of three days draws axes, a grid and three bars"
    );
    assert_eq!(
        harness.painted_segments(),
        2,
        "a chart without a hover paints its axes and its series"
    );
    assert!(
        !harness.sync(),
        "a frame that changed nothing builds nothing (I3)"
    );
}

#[test]
fn a_chart_in_a_roomy_box_should_fill_it_rather_than_stay_at_its_floor() {
    let mut harness = harness_in(760.0, 560.0, &[1_000.0, -500.0, 2_000.0]);
    assert!(harness.sync());

    let layout = harness.layout();
    assert_eq!(
        layout.content.size.width,
        px(760.0),
        "the content follows the box it is given"
    );
    assert_eq!(layout.content.size.height, px(560.0));
    assert_eq!(
        harness.canvas().bounds(),
        layout.content,
        "the canvas covers what the frame drew"
    );
}

#[test]
fn a_pane_narrower_than_the_chart_should_clip_it_rather_than_squeeze_the_plot() {
    let mut small = harness_in(320.0, 240.0, &[1_000.0, 2_000.0]);
    assert!(small.sync());
    let mut wide = harness_in(WIDTH, HEIGHT, &[1_000.0, 2_000.0]);
    assert!(wide.sync());

    assert_eq!(
        small.layout().content.size.width,
        px(WIDTH),
        "the content keeps its own floor, so the labels are never crushed"
    );
    assert_eq!(
        small.layout().content.size.height,
        px(HEIGHT),
        "and so does its height"
    );
    assert_eq!(
        small.layout().plot.size.width,
        wide.layout().plot.size.width,
        "a pane narrower than the chart's floor clips it rather than squeezing the plot"
    );
}

#[test]
fn a_pointer_over_the_plot_should_hover_the_day_under_it() {
    let mut harness = harness();
    assert!(harness.sync());

    let position = middle_of_plot(&harness);
    assert!(
        harness.chart.point_at(position),
        "the pointer is over a day"
    );
    let hover = harness.chart.hover_for_test().expect("the day is hovered");
    assert_eq!(
        Some(hover.index),
        nearest_index(harness.layout().plot, 3, position.x),
        "the reading the pointer is nearest to"
    );
    assert!(
        !harness.chart.point_at(position),
        "the same day is the same frame"
    );
    assert!(harness.sync(), "the hovered day is drawn");
}

#[test]
fn a_pointer_off_the_plot_should_not_hover_anything() {
    let mut harness = harness();
    assert!(harness.sync());
    let layout = harness.layout();

    assert!(!harness.chart.point_at(LogicalPoint::new(px(1.0), px(1.0))));
    assert_eq!(harness.chart.hover_for_test(), None);
    let below = LogicalPoint::new(layout.plot.origin.x + 10.0, layout.time_axis.origin.y + 2.0);
    assert!(
        !harness.chart.point_at(below),
        "the time axis is not the plot"
    );
    assert_eq!(harness.chart.hover_for_test(), None);
}

#[test]
fn a_leaving_pointer_should_stop_hovering() {
    let mut harness = harness();
    assert!(harness.sync());
    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.chart.hover_for_test().is_some());

    assert!(harness.chart.clear_hover(), "the pointer left the plot");
    assert!(!harness.chart.clear_hover(), "and leaving twice is no news");
    assert_eq!(harness.chart.hover_for_test(), None);
}

#[test]
fn a_hover_should_draw_a_crosshair_and_a_tooltip_on_the_canvas() {
    let mut harness = harness();
    assert!(harness.sync());
    let quiet = harness.primitive_count();

    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.sync(), "the hovered frame paints");
    let hovered = harness.primitive_count();
    assert!(
        hovered > quiet,
        "a hover adds a crosshair, a marker and a tooltip ({quiet} → {hovered})"
    );
}

#[test]
fn a_crosshair_should_be_registered_as_a_dashed_geometry_that_follows_the_hover() {
    let mut harness = harness();
    assert!(harness.sync());
    assert_eq!(
        harness.app.app().geometry().len(),
        1,
        "the net-asset line is the only geometry a quiet chart owns"
    );
    assert!(
        geometry_draws(&harness, ChartSegment::Base).is_empty(),
        "the base segment is quads and text only"
    );
    let quiet = geometry_draws(&harness, ChartSegment::Plot);
    assert_eq!(quiet.len(), 1, "the quiet plot draws the net-asset line");
    let line = quiet[0].id;

    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.sync(), "the hovered frame paints");
    assert_eq!(
        harness.app.app().geometry().len(),
        2,
        "the crosshair is a geometry of its own beside the line"
    );
    let drawn = geometry_draws(&harness, ChartSegment::Plot);
    assert_eq!(
        drawn.len(),
        2,
        "the plot segment draws the net-asset line and the crosshair"
    );
    let clip = segment_clip(ChartSegment::Plot, harness.layout());
    let expected = Transform::translate(-clip.origin.x, -clip.origin.y);
    assert!(
        drawn.iter().all(|draw| draw.transform == expected),
        "both the line and the crosshair are moved by the segment's own transform"
    );
    let crosshair = drawn
        .iter()
        .map(|draw| draw.id)
        .find(|id| *id != line)
        .expect("the second geometry is the crosshair");
    assert_ne!(crosshair, line, "the crosshair has an identity of its own");

    let plot = harness.layout().plot;
    let before = harness.app.app().geometry().len();
    assert!(
        harness
            .chart
            .point_at(LogicalPoint::new(plot.origin.x + 2.0, plot.origin.y + 4.0))
    );
    assert!(harness.sync(), "another day is another crosshair");
    assert_eq!(
        harness.app.app().geometry().len(),
        before,
        "the crosshair of the frame before it was handed back"
    );
    let moved = geometry_draws(&harness, ChartSegment::Plot);
    assert!(
        moved.iter().any(|draw| draw.id == line),
        "the line is not re-registered by a pointer move"
    );
    assert!(
        moved
            .iter()
            .any(|draw| draw.id != line && draw.id != crosshair),
        "the crosshair was rebuilt for the new day"
    );

    assert!(harness.chart.clear_hover());
    assert!(harness.sync(), "leaving the plot removes the crosshair");
    assert_eq!(
        harness.app.app().geometry().len(),
        1,
        "only the line is left"
    );
    assert_eq!(
        geometry_draws(&harness, ChartSegment::Plot)[0].id,
        line,
        "the line survived the hover"
    );

    harness.release();
    assert_eq!(
        harness.app.app().geometry().len(),
        0,
        "the line and the crosshair are the chart's own"
    );
}

fn geometry_draws(
    harness: &ChartHarness,
    segment: ChartSegment,
) -> Vec<ui_core::paint::primitive::GeometryDraw> {
    harness
        .segment_canvas(segment)
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            ui_core::paint::primitive::Primitive::Geometry(draw) => Some(draw.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_pointers_height_should_be_kept_at_whole_pixels() {
    let mut harness = harness();
    assert!(harness.sync());
    let plot = harness.layout().plot;
    let y = plot.origin.y + 10.4;

    assert!(
        harness
            .chart
            .point_at(LogicalPoint::new(plot.origin.x + plot.size.width / 2.0, y))
    );
    let hover = harness.chart.hover_for_test().expect("the day is hovered");
    assert_eq!(
        hover,
        Hover {
            index: hover.index,
            cursor_y: px(y.value().round()),
        },
        "a pointer that moved less than a pixel is not a change worth a frame"
    );
}

#[test]
fn a_language_change_should_rewrite_the_labels_a_chart_is_already_showing() {
    let mut harness = harness();
    assert!(harness.sync());
    let english_primitives = harness.primitive_count();

    harness.app.switch_language(LanguageCode::ZhCn);
    assert!(
        harness.sync_locale(),
        "another language is another set of labels"
    );
    assert!(
        !harness.sync_locale(),
        "and it is resolved once, not every frame"
    );
    assert!(harness.sync(), "the new labels are drawn");
    assert!(
        harness.primitive_count() > 0,
        "the same chart says the same things in another language ({english_primitives} primitives before)"
    );
}

#[test]
fn a_font_stack_or_dpi_change_should_not_rewrite_a_charts_canvas() {
    let mut harness = harness();
    assert!(harness.sync(), "the first frame paints");
    harness.app.drain();
    let node = harness.base_node();
    let drawn = harness
        .app
        .canvas_handle(node)
        .expect("the node holds a canvas");
    let labels = harness.primitive_count();

    let window = harness.window;
    let stack = harness.app.app().font_stack().clone();
    harness.app.app_mut().set_font_stack(stack);
    harness
        .app
        .app_mut()
        .request_frame(window)
        .expect("the host repaints after a font stack change");
    harness.app.drain();

    assert!(
        !harness.sync(),
        "the engine re-rasterizes canvas text; the chart owes no frame"
    );
    assert!(
        Arc::ptr_eq(
            &drawn,
            &harness
                .app
                .canvas_handle(node)
                .expect("the node holds a canvas")
        ),
        "the canvas value must survive a font stack change"
    );
    assert_eq!(
        harness.primitive_count(),
        labels,
        "the labels are the recipe the chart already recorded"
    );
    assert!(
        harness
            .primitives()
            .iter()
            .any(|primitive| primitive.kind == PrimitiveKind::GlyphRun),
        "the rendered frame still draws the labels"
    );

    harness
        .app
        .app_mut()
        .window_mut(window)
        .expect("the host's window exists")
        .set_device_pixel_ratio(DevicePixelRatio::new(2.0).expect("2x is a valid ratio"));
    harness.app.drain();
    assert!(
        !harness.sync(),
        "the engine rasterizes canvas text per window DPR; the chart owes no frame"
    );
    assert!(
        Arc::ptr_eq(
            &drawn,
            &harness
                .app
                .canvas_handle(node)
                .expect("the node holds a canvas")
        ),
        "the canvas value must survive a DPI change"
    );
    assert!(
        harness
            .primitives()
            .iter()
            .any(|primitive| primitive.kind == PrimitiveKind::GlyphRun),
        "the rendered frame still draws the labels at the new DPR"
    );
}

#[test]
fn a_chart_should_keep_the_readings_it_was_given() {
    let harness = harness();
    let metrics = harness
        .chart
        .metrics()
        .expect("a window with days has a reading");

    assert_eq!(metrics.date.as_str(), "2024-01-03");
    assert_eq!(metrics.flow.as_str(), "+$2.00B");
    assert_eq!(metrics.net_assets.as_deref(), Some("$2.50B"));
}

#[test]
fn releasing_a_chart_should_leave_no_geometry_behind() {
    let mut harness = harness();
    assert!(harness.sync());
    assert_eq!(
        harness.app.app().geometry().len(),
        1,
        "the net-asset line is a registered mesh"
    );

    harness.release();
    assert_eq!(
        harness.app.app().geometry().len(),
        0,
        "the mesh is the chart's own, so it goes with it"
    );
}

#[test]
fn preparing_another_frame_should_hand_the_previous_geometry_back() {
    let mut harness = harness();
    assert!(harness.sync());
    assert_eq!(
        harness.app.app().geometry().len(),
        1,
        "the net-asset line is one registered mesh"
    );

    assert!(harness.set_view(), "another answer is a new view");
    assert!(harness.sync(), "and a new frame");
    assert_eq!(
        harness.app.app().geometry().len(),
        1,
        "the mesh of the frame before it was released, not kept beside it"
    );
}

#[test]
fn a_chart_should_not_draw_before_it_is_laid_out() {
    let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
    let page = page(&mut app, WIDTH, HEIGHT);
    let mut chart = app.with_cx(|cx| {
        CryptocurrencyEtfChart::new(
            cx,
            dataset(&[1_000.0]),
            CryptocurrencyEtfFundSelection::All,
            CryptocurrencyEtfWindow::All,
        )
    });
    app.with_cx(|cx| chart.build(cx, page))
        .expect("the chart builds");

    assert!(
        !app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs"),
        "a chart that was not laid out draws nothing"
    );
}

#[test]
fn the_plot_should_be_a_rectangle_inside_the_content() {
    let mut harness = harness();
    assert!(harness.sync());
    let layout = harness.layout();

    assert!(layout.plot.size.width > px(0.0) && layout.plot.size.height > px(0.0));
    assert!(
        layout.plot.origin.x >= layout.content.origin.x
            && layout.plot.origin.x + layout.plot.size.width
                <= layout.content.origin.x + layout.content.size.width,
        "the plot is inside the content box"
    );
    assert_eq!(
        layout.left_axis.origin.y, layout.plot.origin.y,
        "both axes share the plot's rows"
    );
    assert_eq!(
        layout.right_axis.origin.x,
        layout.plot.origin.x + layout.plot.size.width,
        "the right axis starts where the plot ends"
    );
}

#[test]
fn every_segment_canvas_covers_its_clip() {
    let mut harness = harness();
    assert!(harness.sync(), "the first frame paints");
    let window = harness.window;
    let layout = harness.layout();
    let segments = harness
        .chart
        .segment_canvases_for_test(harness.app.app(), window);
    assert_eq!(
        segments.len(),
        ChartSegment::all().count(),
        "every segment draws into a canvas of its own"
    );
    for (segment, canvas) in segments {
        let clip = segment_clip(segment, layout);
        assert_eq!(
            canvas.bounds(),
            LogicalRect::from_origin_size(LogicalPoint::ZERO, clip.size),
            "the {segment:?} canvas is the size of its clip"
        );
    }
}

#[test]
fn a_steady_frame_should_keep_every_segment_canvas() {
    let mut harness = harness();
    assert!(harness.sync());
    harness.app.drain();
    let drawn = harness.all_segment_canvases();

    assert!(!harness.sync(), "a steady frame paints nothing");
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
fn a_hover_should_fill_the_overlay_segment_only() {
    let mut harness = harness();
    assert!(harness.sync());
    assert!(
        harness.segment_canvas(ChartSegment::Hover).is_empty(),
        "a chart without a hover draws no overlay"
    );

    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.sync(), "the hovered frame paints");
    assert!(
        !harness.segment_canvas(ChartSegment::Hover).is_empty(),
        "the crosshair and the tooltip are the overlay segment"
    );
    assert!(
        !harness.segment_canvas(ChartSegment::Plot).is_empty(),
        "the overlay is drawn over the series it points at"
    );
}

fn golden_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(ui_core::test_support::snapshot::device_dir())
        .join(name)
}

fn golden(harness: &ChartHarness, name: &str) {
    let window = harness.window;
    let target = harness.app.app().window(window).expect("window");
    let image = ui_core::test_support::pixels::render_offscreen(
        harness.app.app(),
        target,
        (640, 360),
        DevicePixelRatio::ONE,
        &[],
    )
    .expect("offscreen render");
    let path = golden_path(name);
    if std::env::var("KYTRIX_CAPTURE_GOLDEN").is_ok() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("golden dir");
        std::fs::write(&path, &image.rgba8).expect("golden write");
    }
    let expected = std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{name}: no golden for device `{}` at {}: {error} (capture it with KYTRIX_CAPTURE_GOLDEN=1 on that device)",
            ui_core::test_support::snapshot::device_dir(),
            path.display()
        )
    });
    assert_eq!(image.rgba8.len(), expected.len(), "golden size");
    let differing = image
        .rgba8
        .iter()
        .zip(expected.iter())
        .filter(|(drawn, reference)| drawn != reference)
        .count();
    eprintln!(
        "{name}: compared {} bytes, differing {differing}",
        expected.len()
    );
    assert_eq!(differing, 0, "{name} differs from the reference");
}

#[test]
fn chart_pixels_match_the_reference() {
    let mut harness = harness_in(WIDTH, HEIGHT, &[1_000.0, -500.0, 2_000.0, 750.0, -250.0]);
    assert!(harness.sync());
    harness.app.drain();
    golden(&harness, "chart_640x360_dpr1_quiet.rgba");

    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.sync());
    harness.app.drain();
    golden(&harness, "chart_640x360_dpr1_hovered.rgba");
}
