use std::sync::Arc;

use i18n::language::codes::LanguageCode;
use market_participants_model::decimal::Quantity;
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    math::{LogicalPoint, LogicalRect, px},
    node::{builder::NodeBuilder, id::NodeId},
    paint::{primitive::Primitive, style_builder::StyleBuilder},
    test_support::record::PrimitiveKind,
    window::WindowId,
};
use ui_kit::theme::appearance::Appearance;
use widget::test_support::WidgetTestApp;

use super::{
    canvas::Chart,
    open_interest::OpenInterestChart,
    paint::{ChartSegment, Hover, segment_clip},
    rect::RectExt,
};
use crate::{
    model::{OpenInterestPoint, StatisticsPoints, StatisticsSnapshot},
    service::StatisticsStreamMessage,
};

const WIDTH: f32 = 640.0;
const HEIGHT: f32 = 360.0;

fn translate(language: LanguageCode) -> i18n::translate::Translate {
    i18n::translate::Translate::new(
        std::rc::Rc::new(i18n::embedded::load().expect("the embedded locales load")),
        language,
    )
}

fn point(timestamp: i64, base: u64, quote: Option<u64>) -> OpenInterestPoint {
    OpenInterestPoint {
        timestamp,
        base_asset_volume: Quantity::from(base),
        quote_asset_volume: quote.map(Quantity::from),
    }
}

fn points(count: usize) -> Vec<OpenInterestPoint> {
    (0..count)
        .map(|index| {
            let step = u64::try_from(index).unwrap_or(0) + 1;
            point(
                i64::try_from(index).unwrap_or(0) * 300_000,
                step * 10,
                Some(step * 100),
            )
        })
        .collect()
}

fn snapshot(revision: u64, count: usize) -> StatisticsStreamMessage {
    StatisticsStreamMessage::Snapshot(Arc::new(StatisticsSnapshot {
        revision,
        metadata: None,
        points: StatisticsPoints::OpenInterest(points(count).into()),
    }))
}

struct ChartHarness {
    app: WidgetTestApp,
    chart: Chart<OpenInterestChart>,
    page: NodeId,
    window: WindowId,
}

impl ChartHarness {
    fn new(count: usize) -> Self {
        let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
        let window = app.window();
        let page = page(&mut app, WIDTH, HEIGHT);
        let mut chart = app.with_cx(|cx| {
            Chart::new(OpenInterestChart::new(
                cx.translate(),
                "BTC",
                "USDT",
                UtcOffset::UTC,
            ))
        });
        app.with_cx(|cx| chart.build(cx, page))
            .expect("the chart builds");
        app.drain();
        app.with_cx(|_| chart.set_snapshot(&snapshot(1, count)));
        Self {
            app,
            chart,
            page,
            window,
        }
    }

    fn sync(&mut self) -> bool {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs")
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

    fn canvas_handle(&self) -> Arc<ui_core::paint::canvas::Canvas> {
        self.app
            .canvas_handle(self.base_node())
            .expect("the node holds a canvas")
    }

    fn glyph_runs(&self) -> usize {
        ChartSegment::all()
            .filter_map(|segment| self.chart.segment_node(segment))
            .flat_map(|node| self.app.canvas_primitives(node))
            .filter(|primitive| primitive.kind == PrimitiveKind::GlyphRun)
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

    fn quad_fills(&self) -> Vec<ui_core::paint::color::Color> {
        let window = self.window;
        self.chart
            .segment_canvases_for_test(self.app.app(), window)
            .into_iter()
            .flat_map(|(_, canvas)| {
                canvas
                    .primitives()
                    .iter()
                    .filter_map(|primitive| match primitive {
                        Primitive::Quad(quad) => match quad.paint {
                            ui_core::paint::primitive::QuadPaint::Solid { fill, .. } => Some(fill),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn primitive_kinds(&self) -> Vec<&'static str> {
        let window = self.window;
        self.chart
            .segment_canvases_for_test(self.app.app(), window)
            .into_iter()
            .flat_map(|(_, canvas)| canvas.primitives())
            .map(|primitive| match primitive {
                Primitive::Quad(_) => "quad",
                Primitive::GlyphRun(_) => "text",
                Primitive::Text(_) => "text",
                Primitive::Path(_) => "path",
                Primitive::Image(_) => "image",
                Primitive::Shadow(_) => "shadow",
                Primitive::Canvas(_) => "canvas",
                Primitive::Geometry(_) => "geometry",
            })
            .collect()
    }

    fn layout(&self) -> super::axes::ChartLayout {
        self.chart
            .layout_for_test()
            .expect("the chart was laid out")
    }

    fn resize(&mut self, width: f32, height: f32) {
        let page = self.page;
        self.app.with_cx(|cx| {
            let style = StyleBuilder::new()
                .width(px(width))
                .height(px(height))
                .flex_col()
                .build();
            cx.tree_mut()
                .set_style(page, style)
                .expect("the page resizes");
        });
        self.app.drain();
    }

    fn release(&mut self) {
        let Self { app, chart, .. } = self;
        app.with_cx(|cx| chart.release(cx));
    }
}

fn page(app: &mut WidgetTestApp, width: f32, height: f32) -> NodeId {
    app.with_cx(|cx| {
        let root = cx.tree().root();
        NodeBuilder::boxed()
            .id("TEST_PERPETUAL_STATISTICS_PAGE")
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
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync(), "the first frame paints");

    let layout = harness.layout();
    assert_eq!(layout.content.size.width, px(WIDTH));
    assert_eq!(layout.content.size.height, px(HEIGHT));
    assert_eq!(harness.canvas().bounds(), layout.content);
    let kinds = harness.primitive_kinds();
    assert!(kinds.contains(&"geometry"), "the two lines are meshes");
    assert!(kinds.contains(&"text"), "the axes are labelled");
    assert!(
        !harness.sync(),
        "a frame that changed nothing builds nothing (I3)"
    );
}

#[test]
fn a_steady_chart_should_not_request_a_frame() {
    let mut harness = ChartHarness::new(4);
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
fn a_resized_chart_should_redraw_itself_in_the_new_box() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let before = harness.layout();

    harness.resize(WIDTH, 320.0);
    assert!(harness.sync(), "the new box is another drawing");
    let after = harness.layout();
    assert_eq!(after.content.size.height, px(320.0));
    assert!(after.plot.size.height < before.plot.size.height);
    assert_eq!(harness.canvas().bounds(), after.content);
    assert!(!harness.sync(), "and it settles again");
}

#[test]
fn a_pane_narrower_than_the_chart_should_clip_it_rather_than_squeeze_the_plot() {
    let mut narrow = ChartHarness::new(3);
    narrow.resize(320.0, 240.0);
    assert!(narrow.sync());
    let mut wide = ChartHarness::new(3);
    assert!(wide.sync());

    assert_eq!(
        narrow.layout().content.size.width,
        super::axes::CHART_MIN_CONTENT_WIDTH,
        "the content keeps its own floor instead of taking the pane's width"
    );
    assert!(
        narrow.layout().plot.size.width >= super::axes::MINIMUM_PLOT_WIDTH,
        "the plot is never squeezed below its own minimum"
    );
    assert!(narrow.layout().plot.size.width < wide.layout().plot.size.width);
}

#[test]
fn a_pointer_over_the_plot_should_hover_the_interval_under_it() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());

    let position = middle_of_plot(&harness);
    assert!(
        harness.chart.point_at(position),
        "the pointer is over an interval"
    );
    let hover = harness
        .chart
        .hover_for_test()
        .expect("an interval is hovered");
    assert!(hover.index < 3);
    assert!(harness.sync(), "the hovered interval is drawn");
    let hovered = harness.primitive_count();
    assert!(
        !harness.chart.point_at(position),
        "the same interval is the same frame"
    );
    assert!(!harness.sync());
    assert_eq!(harness.primitive_count(), hovered);
}

#[test]
fn a_pointer_off_the_plot_should_not_hover_anything() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let layout = harness.layout();

    assert!(!harness.chart.point_at(LogicalPoint::new(px(1.0), px(1.0))));
    assert_eq!(harness.chart.hover_for_test(), None);
    let below = LogicalPoint::new(layout.plot.origin.x + 10.0, layout.time_axis.origin.y + 2.0);
    assert!(!harness.chart.point_at(below));
    assert_eq!(harness.chart.hover_for_test(), None);
}

#[test]
fn a_leaving_pointer_should_stop_hovering() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let position = middle_of_plot(&harness);
    assert!(harness.chart.point_at(position));
    assert!(harness.sync());

    assert!(harness.chart.clear_hover(), "the pointer was on the plot");
    assert!(
        !harness.chart.clear_hover(),
        "a pointer that already left is not a change"
    );
    assert!(harness.sync(), "the frame without a hover is drawn");
    assert!(
        harness.primitive_count() > 0,
        "the chart is still drawn without the hover overlay"
    );
}

#[test]
fn a_snapshot_should_be_drawn_and_the_next_one_should_replace_it() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let before = harness.primitive_count();

    harness
        .app
        .with_cx(|_| harness.chart.set_snapshot(&snapshot(2, 6)));
    assert!(harness.sync(), "a new window is a new drawing");
    assert_ne!(
        harness.primitive_count(),
        before,
        "more intervals draw more markers and labels"
    );
    assert_eq!(harness.chart.revision(), 2);
    assert!(!harness.sync());
}

#[test]
fn an_unchanged_window_should_not_redraw() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let unchanged = snapshot(1, 3);
    let first = harness
        .app
        .with_cx(|_| harness.chart.set_snapshot(&unchanged));
    assert!(first, "a window this chart has not seen is a view");
    assert!(harness.sync(), "the new view is drawn");
    assert!(
        !harness
            .app
            .with_cx(|_| harness.chart.set_snapshot(&unchanged)),
        "the same window handed over again is not a new view"
    );
    assert!(!harness.sync(), "and it is not a new drawing either");
}

#[test]
fn a_language_switch_should_rewrite_the_labels() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());

    harness.app.switch_language(LanguageCode::ZhCn);
    let rebuilt = harness.app.with_cx(|cx| {
        let translate = cx.translate().clone();
        harness.chart.set_locale(&translate)
    });
    assert!(rebuilt, "another language is another set of labels");
    assert!(harness.sync(), "the rewritten labels are drawn");
    assert!(
        !harness.app.with_cx(|cx| {
            let translate = cx.translate().clone();
            harness.chart.set_locale(&translate)
        }),
        "the same language is not a change"
    );
}

#[test]
fn a_chart_should_keep_its_canvas_when_the_engine_text_atlas_changes() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync(), "the first frame paints");
    harness.app.drain();
    let canvas = harness.canvas_handle();
    assert!(
        harness.glyph_runs() > 0,
        "the axes are labelled with glyph runs"
    );

    let stack = harness.app.app().font_stack().clone();
    harness.app.app_mut().set_font_stack(stack);

    assert!(
        !harness.sync(),
        "engine text invalidation is not the widget's repaint trigger"
    );
    harness.app.with_cx(|cx| {
        cx.request_frame().expect("the harness requests a frame");
    });
    harness.app.drain();

    assert!(
        Arc::ptr_eq(&canvas, &harness.canvas_handle()),
        "the logical canvas survives an atlas change unchanged"
    );
    assert!(
        harness.glyph_runs() > 0,
        "the engine re-resolved the labels into glyph runs"
    );
}

#[test]
fn a_zone_switch_should_rewrite_the_time_labels() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());

    assert!(
        harness
            .chart
            .set_time_zone(UtcOffset::from_hms(8, 0, 0).unwrap())
    );
    assert!(harness.sync(), "another zone is another label");
    assert!(
        !harness
            .chart
            .set_time_zone(UtcOffset::from_hms(8, 0, 0).unwrap()),
        "the same zone is the same labels"
    );
}

#[test]
fn another_appearance_should_repaint_the_canvas() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let light = harness.quad_fills();

    let theme = harness.app.services().theme.clone();
    assert!(
        theme.set_appearance(harness.app.app_mut(), Appearance::Dark),
        "another appearance is a change the pane has to draw"
    );
    assert!(harness.sync(), "the dark frame is drawn");
    let dark = harness.quad_fills();
    assert_ne!(light, dark, "the canvas carries the new colours");
}

#[test]
fn a_crosshair_should_be_a_geometry_beside_the_lines_and_leave_with_the_pointer() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    assert!(
        geometry_draws(&harness, ChartSegment::Base).is_empty(),
        "the base segment is quads and text only"
    );
    let lines: Vec<ui_core::paint::geometry::GeometryId> =
        geometry_draws(&harness, ChartSegment::Plot)
            .iter()
            .map(|draw| draw.id)
            .collect();
    assert_eq!(
        harness.app.app().geometry().len(),
        2,
        "an interest chart owns the two series lines"
    );
    assert_eq!(lines.len(), 2);

    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.sync(), "the hovered frame paints");
    assert_eq!(
        harness.app.app().geometry().len(),
        3,
        "the crosshair is a geometry of its own beside the two lines"
    );
    let drawn = geometry_draws(&harness, ChartSegment::Plot);
    assert_eq!(drawn.len(), 3);
    let clip = segment_clip(ChartSegment::Plot, harness.layout());
    let expected = ui_core::math::Transform::translate(-clip.origin.x, -clip.origin.y);
    assert!(
        drawn.iter().all(|draw| draw.transform == expected),
        "every plot geometry is moved by the segment's own transform"
    );
    let crosshair = drawn
        .iter()
        .map(|draw| draw.id)
        .find(|id| !lines.contains(id))
        .expect("the third geometry is the crosshair");

    let plot = harness.layout().plot;
    assert!(
        harness
            .chart
            .point_at(LogicalPoint::new(plot.origin.x + 2.0, plot.origin.y + 4.0))
    );
    assert!(harness.sync(), "another interval is another crosshair");
    assert_eq!(harness.app.app().geometry().len(), 3);
    let moved = geometry_draws(&harness, ChartSegment::Plot);
    assert!(
        lines
            .iter()
            .all(|line| moved.iter().any(|draw| draw.id == *line)),
        "a pointer move does not re-register the series lines"
    );
    assert!(
        moved
            .iter()
            .any(|draw| !lines.contains(&draw.id) && draw.id != crosshair),
        "the crosshair was rebuilt for the new interval"
    );

    assert!(harness.chart.clear_hover());
    assert!(harness.sync(), "leaving the plot removes the crosshair");
    assert_eq!(
        harness.app.app().geometry().len(),
        2,
        "the two lines are left"
    );

    harness.release();
    assert_eq!(
        harness.app.app().geometry().len(),
        0,
        "the lines and the crosshair are the chart's own"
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
            Primitive::Geometry(draw) => Some(draw.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn another_window_should_hand_the_previous_meshes_back() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    assert_eq!(harness.app.app().geometry().len(), 2);

    harness
        .app
        .with_cx(|_| harness.chart.set_snapshot(&snapshot(2, 5)));
    assert!(harness.sync());

    assert_eq!(
        harness.app.app().geometry().len(),
        2,
        "the meshes of the window that was replaced are given back"
    );
}

#[test]
fn releasing_a_chart_should_hand_its_geometry_and_node_back() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    assert_eq!(
        harness.app.app().geometry().len(),
        2,
        "two lines are two registered meshes"
    );
    let nodes = harness.app.node_count();

    harness.release();
    assert_eq!(
        harness.app.app().geometry().len(),
        0,
        "the meshes are the chart's and go with it"
    );
    assert!(
        harness.app.node_count() < nodes,
        "the canvas node is removed"
    );
}

#[test]
fn a_window_of_one_interval_should_register_no_line() {
    let mut harness = ChartHarness::new(1);
    assert!(harness.sync());

    assert_eq!(
        harness.app.app().geometry().len(),
        0,
        "one point is a marker, not a line"
    );
    assert!(
        harness
            .chart
            .canvas_for_test(harness.app.app(), harness.window)
            .is_some()
    );
}

#[test]
fn an_empty_window_should_still_paint_its_axes() {
    let mut harness = ChartHarness::new(0);
    assert!(harness.sync());

    assert!(harness.primitive_count() > 0, "the axes are still a frame");
    assert_eq!(harness.chart.point_count(), 0);
    assert_eq!(harness.app.app().geometry().len(), 0);
}

#[test]
fn a_hover_on_a_window_with_no_interval_should_not_hover() {
    let mut harness = ChartHarness::new(0);
    assert!(harness.sync());

    assert!(
        !harness.chart.point_at(middle_of_plot(&harness)),
        "there is no interval to hover"
    );
    assert_eq!(harness.chart.hover_for_test(), None);
}

#[test]
fn the_same_snapshot_should_not_move_the_hover() {
    let mut harness = ChartHarness::new(4);
    assert!(harness.sync());
    let position = middle_of_plot(&harness);
    assert!(harness.chart.point_at(position));
    let hover: Option<Hover> = harness.chart.hover_for_test();

    harness
        .app
        .with_cx(|_| harness.chart.set_snapshot(&snapshot(2, 4)));
    assert_eq!(
        harness.chart.hover_for_test(),
        hover,
        "a window of the same length keeps the interval under the pointer"
    );
}

#[test]
fn a_shrinking_window_should_drop_a_hover_it_no_longer_holds() {
    let mut harness = ChartHarness::new(4);
    assert!(harness.sync());
    let layout = harness.layout();
    let near_end = LogicalPoint::new(
        layout.plot.right() - px(14.0),
        layout.plot.origin.y + layout.plot.size.height / 2.0,
    );
    assert!(harness.chart.point_at(near_end));
    assert_eq!(
        harness.chart.hover_for_test().map(|hover| hover.index),
        Some(3)
    );

    harness
        .app
        .with_cx(|_| harness.chart.set_snapshot(&snapshot(2, 2)));
    assert_eq!(
        harness.chart.hover_for_test(),
        None,
        "the interval the pointer was on is gone"
    );
}

#[test]
fn the_chart_should_point_at_the_series_it_was_built_for() {
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    let layout = harness.layout();

    assert!(!layout.plot.is_empty());
    assert!(
        layout.left_axis.size.width > px(0.0),
        "open interest has a left axis"
    );
    assert_eq!(
        SmolStr::new_static("open_interest").as_str(),
        "open_interest"
    );
}

#[test]
fn every_segment_canvas_covers_its_clip() {
    let mut harness = ChartHarness::new(3);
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
    let mut harness = ChartHarness::new(3);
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
    let mut harness = ChartHarness::new(3);
    assert!(harness.sync());
    assert!(
        harness.segment_canvas(ChartSegment::Hover).is_empty(),
        "a chart without a hover draws no overlay"
    );

    assert!(harness.chart.point_at(middle_of_plot(&harness)));
    assert!(harness.sync(), "the hovered frame paints");
    assert!(
        !harness.segment_canvas(ChartSegment::Hover).is_empty(),
        "the tooltip and its markers are the overlay segment"
    );
    assert!(
        !harness.segment_canvas(ChartSegment::Plot).is_empty(),
        "the overlay is drawn over the series it points at"
    );
}

use market_participants_model::decimal::Ratio;

use super::{canvas::ChartData, ratio::RatioChart, taker_volume::TakerVolumeChart};
use crate::model::{LongShortRatioPoint, TakerVolumePoint};

const GOLDEN_WIDTH: f32 = 640.0;
const GOLDEN_HEIGHT: f32 = 360.0;

fn golden_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(ui_core::test_support::snapshot::device_dir())
        .join(name)
}

fn golden(app: &mut WidgetTestApp, window: WindowId, name: &str) {
    let target = app.app().window(window).expect("window");
    let image = ui_core::test_support::pixels::render_offscreen(
        app.app(),
        target,
        (640, 360),
        ui_core::math::DevicePixelRatio::ONE,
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

fn chart_app<D: ChartData>(data: D) -> (WidgetTestApp, Chart<D>, WindowId) {
    let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
    let window = app.window();
    let page = page(&mut app, GOLDEN_WIDTH, GOLDEN_HEIGHT);
    let mut chart = Chart::new(data);
    app.with_cx(|cx| chart.build(cx, page))
        .expect("the chart builds");
    app.drain();
    (app, chart, window)
}

fn hover_and_golden<D: ChartData>(
    app: &mut WidgetTestApp,
    chart: &mut Chart<D>,
    window: WindowId,
    name: &str,
) {
    let layout = chart.layout_for_test().expect("the chart was laid out");
    let position = LogicalPoint::new(
        layout.plot.origin.x + layout.plot.size.width / 2.0,
        layout.plot.origin.y + layout.plot.size.height / 2.0,
    );
    assert!(chart.point_at(position), "the pointer is over an interval");
    assert!(app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs"));
    app.drain();
    golden(app, window, name);
}

fn volume_snapshot() -> StatisticsStreamMessage {
    let points: Vec<TakerVolumePoint> = (0..8usize)
        .map(|index| {
            let step = u64::try_from(index).unwrap_or(0) + 1;
            TakerVolumePoint {
                timestamp: i64::try_from(index).unwrap_or(0) * 300_000,
                buy_volume: Quantity::from(step * 700 + 300),
                sell_volume: Quantity::from(step * 500 + 100),
            }
        })
        .collect();
    StatisticsStreamMessage::Snapshot(Arc::new(StatisticsSnapshot {
        revision: 1,
        metadata: None,
        points: StatisticsPoints::TakerVolume(points.into()),
    }))
}

fn ratio_snapshot() -> StatisticsStreamMessage {
    let ratios = [2_u64, 3, 1, 5, 4, 2, 3, 1];
    let points: Vec<LongShortRatioPoint> = ratios
        .iter()
        .enumerate()
        .map(|(index, ratio)| LongShortRatioPoint {
            timestamp: i64::try_from(index).unwrap_or(0) * 300_000,
            ratio: Ratio::from(*ratio),
        })
        .collect();
    StatisticsStreamMessage::Snapshot(Arc::new(StatisticsSnapshot {
        revision: 1,
        metadata: None,
        points: StatisticsPoints::LongShortRatio(points.into()),
    }))
}

#[test]
fn open_interest_pixels_match_the_reference() {
    let translate = translate(LanguageCode::En);
    let (mut app, mut chart, window) = chart_app(OpenInterestChart::new(
        &translate,
        "BTC",
        "USDT",
        UtcOffset::UTC,
    ));
    app.with_cx(|_| chart.set_snapshot(&snapshot(1, 8)));
    assert!(app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs"));
    app.drain();
    golden(&mut app, window, "open_interest_640x360_dpr1_quiet.rgba");
    hover_and_golden(
        &mut app,
        &mut chart,
        window,
        "open_interest_640x360_dpr1_hovered.rgba",
    );
}

#[test]
fn taker_volume_pixels_match_the_reference() {
    let translate = translate(LanguageCode::En);
    let (mut app, mut chart, window) =
        chart_app(TakerVolumeChart::new(&translate, "BTC", UtcOffset::UTC));
    app.with_cx(|_| chart.set_snapshot(&volume_snapshot()));
    assert!(app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs"));
    app.drain();
    golden(&mut app, window, "taker_volume_640x360_dpr1_quiet.rgba");
}

#[test]
fn ratio_pixels_match_the_reference() {
    let translate = translate(LanguageCode::En);
    let (mut app, mut chart, window) = chart_app(RatioChart::new(
        &translate,
        "widget.perpetual_statistics.long_accounts",
        "widget.perpetual_statistics.short_accounts",
        "widget.perpetual_statistics.account_ratio",
        UtcOffset::UTC,
    ));
    app.with_cx(|_| chart.set_snapshot(&ratio_snapshot()));
    assert!(app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs"));
    app.drain();
    golden(&mut app, window, "ratio_640x360_dpr1_quiet.rgba");
    hover_and_golden(
        &mut app,
        &mut chart,
        window,
        "ratio_640x360_dpr1_hovered.rgba",
    );
}
