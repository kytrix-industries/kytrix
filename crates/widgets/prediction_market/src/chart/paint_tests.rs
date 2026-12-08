use std::{rc::Rc, sync::Arc};

use i18n::{embedded, language::codes::LanguageCode, translate::Translate};
use market_participants_model::{
    decimal::{Fraction, Ratio},
    prediction::{PredictionPricePoint, PredictionRange, PredictionSeries},
};
use ui_core::{
    math::{LogicalPoint, LogicalPx, LogicalRect, px},
    paint::color::Color,
    test_support::record::PrimitiveKind,
};
use ui_kit::theme::{appearance::Appearance, resolved::Theme, role::Role};
use widget::test_support::{CanvasPrimitive, WidgetTestApp};

use super::{
    canvas::ChartCanvas,
    geometry::{ChartLayout, RectExt, ValueAxis, y_for_percent},
    hover::LABEL_HEIGHT,
    paint::{
        ChartSegment, PULSE_DURATION, SEGMENT_COUNT, TextRecord, reset_text_log, segment_clip,
        take_text_log,
    },
};
use crate::{
    model::PredictionMarketSnapshot,
    test_support::{charted_market, event_ref, event_with},
};

const WINDOW_WIDTH: LogicalPx = px(760.0);
const WINDOW_HEIGHT: LogicalPx = px(248.0);

const SAMPLE_COUNT: i64 = 60;
const MINUTE: i64 = 60_000;
const LABEL_GAP: LogicalPx = px(1.0);

fn translate(language: LanguageCode) -> Translate {
    Translate::new(
        Rc::new(embedded::load().expect("the embedded locales should load")),
        language,
    )
}

struct ChartHarness {
    app: WidgetTestApp,
    chart: ChartCanvas,
    page: ui_core::node::id::NodeId,
    snapshot: Arc<PredictionMarketSnapshot>,
    pointer: Option<LogicalPoint>,
}

impl ChartHarness {
    fn new(snapshot: Arc<PredictionMarketSnapshot>) -> Self {
        Self::sized(snapshot, WINDOW_WIDTH, WINDOW_HEIGHT)
    }

    fn sized(snapshot: Arc<PredictionMarketSnapshot>, width: LogicalPx, height: LogicalPx) -> Self {
        let mut app = WidgetTestApp::with_translate(translate(LanguageCode::En));
        let page = page(&mut app, width, height);
        let chart = app.with_cx(|_| ChartCanvas::new());
        let mut harness = Self {
            app,
            chart,
            page,
            snapshot,
            pointer: None,
        };
        let page = harness.page;
        let node = harness
            .app
            .with_cx(|cx| harness.chart.build(cx, page))
            .expect("the chart builds");
        assert!(harness.app.has_canvas(node), "the body built a canvas node");
        harness.app.drain();
        harness
    }

    fn sync(&mut self) -> bool {
        let Self {
            app,
            chart,
            snapshot,
            pointer,
            ..
        } = self;
        app.with_cx(|cx| chart.sync(cx, snapshot, *pointer))
            .expect("the chart syncs")
    }

    fn node(&self) -> ui_core::node::id::NodeId {
        self.chart.node().expect("the chart built a canvas node")
    }

    fn draw(&mut self) -> Frame {
        reset_text_log();
        let _ = self.sync();
        self.app.drain();
        let node = self.node();
        let bounds = self
            .app
            .tree()
            .get(node)
            .expect("the chart node exists")
            .layout()
            .bounds;
        let layout = ChartLayout::new(bounds);
        let hovered = self.chart.hovered_sample();
        let mut segments = Vec::with_capacity(SEGMENT_COUNT + 1);
        let mut primitives = Vec::new();
        for segment in ChartSegment::all() {
            let Some(node) = self.chart.segment_node(segment) else {
                continue;
            };
            let clip = segment_clip(segment, layout, hovered);
            let local: Vec<CanvasPrimitive> = self
                .app
                .canvas_primitives(node)
                .into_iter()
                .map(|primitive| CanvasPrimitive {
                    bounds: primitive.bounds.map(|bounds| bounds.translate(clip.origin)),
                    ..primitive
                })
                .collect();
            primitives.extend(local.iter().copied());
            segments.push(SegmentFrame {
                segment: Some(segment),
                clip,
                primitives: local,
            });
        }
        if let Some(node) = self.chart.endpoint_canvas_for_test() {
            let clip = self.chart.endpoint_clip_for_test();
            let local: Vec<CanvasPrimitive> = self
                .app
                .canvas_primitives(node)
                .into_iter()
                .map(|primitive| CanvasPrimitive {
                    bounds: primitive.bounds.map(|bounds| bounds.translate(clip.origin)),
                    ..primitive
                })
                .collect();
            primitives.extend(local.iter().copied());
            segments.push(SegmentFrame {
                segment: None,
                clip,
                primitives: local,
            });
        }
        Frame {
            bounds,
            primitives,
            segments,
            texts: take_text_log(),
        }
    }

    fn pulse(&mut self, phase: f32) {
        let chart = &mut self.chart;
        self.app.with_cx(|cx| {
            chart.cancel_pulse(cx);
            chart.start_pulse(cx);
        });
        self.app
            .advance(PULSE_DURATION.mul_f32(phase.clamp(0.0, 1.0)));
        self.app.drain();
    }

    fn set_pointer(&mut self, pointer: Option<LogicalPoint>) {
        self.pointer = pointer;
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
}

fn page(app: &mut WidgetTestApp, width: LogicalPx, height: LogicalPx) -> ui_core::node::id::NodeId {
    app.with_cx(|cx| {
        let root = cx.tree().root();
        ui_core::node::builder::NodeBuilder::boxed()
            .id("TEST_PREDICTION_MARKET_PAGE")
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

struct SegmentFrame {
    segment: Option<ChartSegment>,
    clip: LogicalRect,
    primitives: Vec<CanvasPrimitive>,
}

struct Frame {
    bounds: LogicalRect,
    primitives: Vec<CanvasPrimitive>,
    segments: Vec<SegmentFrame>,
    texts: Vec<TextRecord>,
}

impl Frame {
    fn segment(&self, segment: ChartSegment) -> Option<&SegmentFrame> {
        self.segments
            .iter()
            .find(|frame| frame.segment == Some(segment))
    }

    fn endpoints(&self) -> Option<&SegmentFrame> {
        self.segments.iter().find(|frame| frame.segment.is_none())
    }

    fn plot(&self) -> LogicalRect {
        ChartLayout::new(self.bounds).plot
    }

    fn quads(&self) -> Vec<CanvasPrimitive> {
        self.primitives
            .iter()
            .copied()
            .filter(|primitive| primitive.kind == PrimitiveKind::Quad)
            .collect()
    }

    fn quads_indexed(&self) -> Vec<(usize, CanvasPrimitive)> {
        self.primitives
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, primitive)| primitive.kind == PrimitiveKind::Quad)
            .collect()
    }

    fn label_boxes(&self) -> Vec<CanvasPrimitive> {
        self.quads()
            .into_iter()
            .filter(|quad| {
                let bounds = bounds_of(*quad);
                (bounds.size.height - LABEL_HEIGHT).abs() <= px(2.0)
                    && bounds.size.width > px(20.0)
                    && quad.border.is_some()
            })
            .collect()
    }

    fn label_box(&self, text: &str) -> CanvasPrimitive {
        let record = self
            .text(text)
            .unwrap_or_else(|| panic!("the frame should draw the label {text:?}"));
        let left = record.origin.x - px(12.0);
        let top = record.origin.y;
        self.quads()
            .into_iter()
            .find(|quad| {
                let bounds = bounds_of(*quad);
                (bounds.origin.x - left).abs() <= px(2.0)
                    && (bounds.origin.y - top).abs() <= px(2.0)
                    && (bounds.size.height - LABEL_HEIGHT).abs() <= px(2.0)
            })
            .expect("every drawn label has its box")
    }

    fn text(&self, text: &str) -> Option<&TextRecord> {
        self.texts.iter().find(|record| record.text == text)
    }

    fn geometry_draws(&self) -> Vec<(usize, CanvasPrimitive)> {
        self.primitives
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, primitive)| primitive.kind == PrimitiveKind::Geometry)
            .collect()
    }

    fn series_lines(&self) -> Vec<CanvasPrimitive> {
        let palette = palette();
        self.geometry_draws()
            .into_iter()
            .filter(|(_, primitive)| {
                primitive
                    .color
                    .is_some_and(|color| palette.contains(&color))
            })
            .map(|(_, primitive)| primitive)
            .collect()
    }

    fn enclosing_clip(&self, index: usize) -> Option<LogicalRect> {
        let mut start = 0;
        for segment in &self.segments {
            let end = start + segment.primitives.len();
            if index < end {
                return Some(segment.clip);
            }
            start = end;
        }
        None
    }
}

const CLIP_SLACK: LogicalPx = px(1.0);

fn contains(outer: LogicalRect, inner: LogicalRect, slack: LogicalPx) -> bool {
    inner.origin.x >= outer.origin.x - slack
        && inner.origin.y >= outer.origin.y - slack
        && inner.right() <= outer.right() + slack
        && inner.bottom() <= outer.bottom() + slack
}

fn bounds_of(primitive: CanvasPrimitive) -> LogicalRect {
    primitive.bounds.expect("a quad has bounds")
}

fn is_faded(quad: CanvasPrimitive, alpha: f32) -> bool {
    palette()
        .iter()
        .any(|role| quad.color == Some(role.with_opacity(alpha)))
}

fn ring_alpha(phase: f32) -> f32 {
    0.4 * (1.0 - phase)
}

fn palette() -> [Color; 6] {
    let theme = Theme::of(Appearance::Light);
    [
        theme.role(Role::ChartSeries0),
        theme.role(Role::ChartSeries1),
        theme.role(Role::ChartSeries2),
        theme.role(Role::ChartSeries3),
        theme.role(Role::ChartSeries4),
        theme.role(Role::ChartSeries5),
    ]
}

fn role(role: Role) -> Color {
    Theme::of(Appearance::Light).role(role)
}

fn assert_close(actual: LogicalPx, expected: LogicalPx, tolerance: f32, what: &str) {
    assert!(
        (actual - expected).abs() <= px(tolerance),
        "{what}: expected {expected}, got {actual} (tolerance {tolerance})"
    );
}

fn point_at(timestamp: i64, percent: f64) -> PredictionPricePoint {
    PredictionPricePoint {
        timestamp,
        probability: Fraction::new(Ratio::from_inner((percent * 1e16).round() as u128))
            .expect("the fixture probability is in range"),
    }
}

fn two_series(yes_end: f64, no_end: f64) -> Arc<PredictionMarketSnapshot> {
    let event = event_ref();
    let (market, legs) = charted_market(&event, "charted");
    let view = event_with(vec![market.clone()]);
    let line = |end: f64| -> Vec<PredictionPricePoint> {
        (0..=SAMPLE_COUNT)
            .map(|minute| {
                let percent = 20.0 + (end - 20.0) * minute as f64 / SAMPLE_COUNT as f64;
                point_at(minute * MINUTE, percent)
            })
            .collect()
    };
    let series = vec![
        PredictionSeries {
            leg: legs[0].clone(),
            points: line(yes_end),
        },
        PredictionSeries {
            leg: legs[1].clone(),
            points: line(no_end),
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

fn snapshot() -> Arc<PredictionMarketSnapshot> {
    two_series(26.0, 27.0)
}

fn mid_values() -> (f64, f64) {
    (23.0, 23.5)
}

fn snapshot_with_an_ended_line() -> Arc<PredictionMarketSnapshot> {
    let event = event_ref();
    let (market, legs) = charted_market(&event, "charted");
    let view = event_with(vec![market.clone()]);
    let line = |end: f64, last_minute: i64| -> Vec<PredictionPricePoint> {
        (0..=last_minute)
            .map(|minute| {
                let percent = 20.0 + (end - 20.0) * minute as f64 / SAMPLE_COUNT as f64;
                point_at(minute * MINUTE, percent)
            })
            .collect()
    };
    let series = vec![
        PredictionSeries {
            leg: legs[0].clone(),
            points: line(26.0, SAMPLE_COUNT),
        },
        PredictionSeries {
            leg: legs[1].clone(),
            points: line(27.0, SAMPLE_COUNT / 2),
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

fn twelve_series() -> Arc<PredictionMarketSnapshot> {
    let event = event_ref();
    let (market, legs) = charted_market(&event, "charted");
    let view = event_with(vec![market.clone()]);
    let series = (0..12)
        .map(|index| {
            let end = 20.0 + index as f64 * 5.0;
            PredictionSeries {
                leg: legs[0].clone(),
                points: (0..=SAMPLE_COUNT)
                    .map(|minute| {
                        let percent = 20.0 + (end - 20.0) * minute as f64 / SAMPLE_COUNT as f64;
                        point_at(minute * MINUTE, percent)
                    })
                    .collect(),
            }
        })
        .collect();
    Arc::new(PredictionMarketSnapshot::new(
        1,
        PredictionRange::All,
        view,
        market,
        series,
    ))
}

#[test]
fn a_chart_without_a_hover_draws_no_hover_furniture() {
    let mut harness = ChartHarness::new(snapshot());
    let frame = harness.draw();

    assert!(
        frame
            .quads()
            .iter()
            .all(|quad| !(bounds_of(*quad).size.height > px(100.0)
                && bounds_of(*quad).size.width < px(3.0))),
        "no crosshair is drawn without a pointer"
    );
    assert!(
        frame
            .quads()
            .iter()
            .all(|quad| !(px(11.0)..=px(13.0)).contains(&bounds_of(*quad).size.width)),
        "no hover wash is drawn without a pointer; the static endpoint dot is still drawn"
    );
    assert!(frame.label_boxes().is_empty(), "no label column either");
    assert!(
        frame.texts.iter().all(|record| !record.text.contains(", ")),
        "no hovered time is drawn without a pointer"
    );
    assert!(
        frame
            .texts
            .iter()
            .all(|record| !record.text.starts_with("Yes ") && !record.text.starts_with("No ")),
        "no series label is drawn without a pointer"
    );
    assert!(
        frame
            .series_lines()
            .iter()
            .all(|line| line.color == Some(palette()[0]) || line.color == Some(palette()[1])),
        "a line without a hover is at full colour"
    );
}

#[test]
fn a_language_change_relabels_the_axis_and_the_hover() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let english = harness.draw();
    assert!(
        english.text("Jan 1, 12:30 AM").is_some(),
        "the English hovered time is drawn"
    );
    let builds = harness.chart.prepared_builds();

    harness.app.switch_language(LanguageCode::ZhCn);
    let chinese = harness.draw();
    assert!(
        chinese.text("1月1日 00:30").is_some(),
        "the hovered time follows the language"
    );
    assert!(
        chinese.text("00:30").is_some(),
        "the x axis follows the language too"
    );
    assert_eq!(
        harness.chart.prepared_builds(),
        builds + 1,
        "the prepared labels are rebuilt when the language changes"
    );
}

#[test]
fn a_hover_at_either_end_keeps_its_labels_inside_the_plot() {
    let mut harness = ChartHarness::new(two_series(0.0, 100.0));
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.right() - px(1.0),
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let boxes = frame.label_boxes();
    assert_eq!(boxes.len(), 2, "the 0% and 100% labels are both drawn");
    for label in boxes {
        let bounds = bounds_of(label);
        assert!(
            bounds.origin.y >= plot.origin.y - 0.01,
            "a label at the top stays inside the plot: {bounds:?}"
        );
        assert!(
            bounds.bottom() <= plot.bottom() + 0.01,
            "a label at the bottom is not pushed below 0%: {bounds:?}"
        );
    }
}

#[test]
fn the_endpoint_dot_is_as_large_as_a_hovered_intersection() {
    let mut harness = ChartHarness::new(snapshot());
    let frame = harness.draw();
    let plot = frame.plot();
    let endpoints: Vec<CanvasPrimitive> = frame
        .quads()
        .into_iter()
        .filter(|quad| {
            let bounds = bounds_of(*quad);
            (bounds.size.width - 8.0).abs() < px(0.01)
                && (bounds.origin.x + bounds.size.width / 2.0 - plot.right()).abs() < px(1.0)
        })
        .collect();

    assert_eq!(endpoints.len(), 2, "one dot per line at the right edge");
}

#[test]
fn the_hover_crosshair_stops_at_the_zero_line() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();
    let crosshair = frame
        .quads()
        .into_iter()
        .find(|quad| {
            let bounds = bounds_of(*quad);
            (bounds.size.width - 1.5).abs() < px(0.01) && bounds.size.height > plot.size.height
        })
        .expect("a hover draws the vertical indicator");

    assert!(
        bounds_of(crosshair).bottom() <= plot.bottom() + 0.01,
        "the indicator does not run through the x axis: bottom {} vs 0% {}",
        bounds_of(crosshair).bottom(),
        plot.bottom()
    );
}

#[test]
fn a_mid_chart_hover_stacks_its_labels_on_the_right() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let (lower, higher) = mid_values();
    let axis = ValueAxis::new(27.0);
    let crosshair_x = plot.origin.x + plot.size.width / 2.0;
    let lower_y = y_for_percent(lower, &axis, plot);
    let higher_y = y_for_percent(higher, &axis, plot);

    let boxes = frame.label_boxes();
    assert_eq!(boxes.len(), 2, "one box per line");
    assert!(
        boxes
            .iter()
            .all(|quad| (bounds_of(*quad).origin.x - (crosshair_x + 8.0)).abs() <= px(2.0)),
        "a label column that fits opens to the right, at the crosshair plus eight"
    );

    let mut sorted = boxes;
    sorted.sort_by(|left, right| {
        bounds_of(*left)
            .origin
            .y
            .value()
            .total_cmp(&bounds_of(*right).origin.y.value())
    });
    let uppermost = bounds_of(sorted[0]);
    let lower_box = bounds_of(sorted[1]);

    assert_close(
        lower_box.bottom(),
        lower_y,
        2.0,
        "the lowest box's bottom sits on its own point",
    );
    assert_close(
        uppermost.bottom(),
        lower_box.origin.y - LABEL_GAP,
        2.0,
        "the box above is pushed up to a one-pixel gap",
    );
    assert!(
        uppermost.bottom() < higher_y,
        "a collided box is above its natural point: {} vs {higher_y}",
        uppermost.bottom()
    );

    let lower_label = frame
        .text("Yes 23.0%")
        .expect("the lower line's label names it");
    assert_close(
        bounds_of(frame.label_box("Yes 23.0%")).size.width,
        lower_label.shaped_width + px(18.0),
        2.0,
        "the box is its text plus its padding, bar and gap",
    );
    assert!(
        frame.text("No 23.5%").is_some(),
        "every line with a value at the sample is named"
    );
}

#[test]
fn a_twelve_series_column_keeps_every_label_at_a_distinct_top() {
    let mut harness = ChartHarness::sized(twelve_series(), WINDOW_WIDTH, WINDOW_HEIGHT + px(100.0));
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let mut tops: Vec<LogicalPx> = frame
        .label_boxes()
        .iter()
        .map(|quad| bounds_of(*quad).origin.y)
        .collect();
    assert_eq!(tops.len(), 12, "one box per line");
    tops.sort_by(|left, right| left.value().total_cmp(&right.value()));
    assert!(
        tops.windows(2).all(|pair| pair[1] > pair[0]),
        "twelve boxes keep twelve distinct tops: {tops:?}"
    );
    assert!(
        tops[0] < plot.origin.y,
        "the overflow leaves the plot above 100%: {tops:?}"
    );
    assert!(
        tops[tops.len() - 1] + LABEL_HEIGHT <= plot.bottom(),
        "the lowest box stays inside the plot: {tops:?}"
    );
}

#[test]
fn a_hover_near_the_right_edge_flips_the_label_column_left() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    let last_sample_x = plot.origin.x + plot.size.width * 59.0 / 60.0;
    harness.set_pointer(Some(LogicalPoint::new(
        last_sample_x,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let boxes = frame.label_boxes();
    assert_eq!(boxes.len(), 2);
    for quad in boxes {
        let bounds = bounds_of(quad);
        assert_close(
            bounds.right(),
            last_sample_x - px(8.0),
            2.0,
            "a flipped column keeps its right edge eight pixels left of the crosshair",
        );
        assert!(
            bounds.origin.x >= plot.origin.x,
            "a flipped box stays inside the plot"
        );
    }
}

#[test]
fn hovering_fades_every_line_to_the_right_of_the_sample() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();
    let crosshair_x = plot.origin.x + plot.size.width / 2.0;

    for (index, color) in palette().iter().enumerate().take(2) {
        let mut strokes: Vec<(usize, CanvasPrimitive)> = frame
            .geometry_draws()
            .into_iter()
            .filter(|(_, primitive)| {
                primitive.color == Some(*color) || primitive.color == Some(color.with_opacity(0.25))
            })
            .collect();
        assert_eq!(
            strokes.len(),
            2,
            "each line is painted once per side (line {index})"
        );
        strokes.sort_by_key(|(_, primitive)| primitive.color == Some(*color));
        let (faded_index, faded) = strokes[0];
        let (full_index, full) = strokes[1];
        assert_eq!(
            faded.color,
            Some(color.with_opacity(0.25)),
            "the right side is faded to a quarter"
        );
        assert_eq!(full.color, Some(*color), "the left side is at full colour");
        let faded_clip = frame
            .enclosing_clip(faded_index)
            .expect("the faded stroke is clipped");
        let full_clip = frame
            .enclosing_clip(full_index)
            .expect("the full stroke is clipped");
        assert!(
            faded_clip.origin.x >= crosshair_x - px(1.0),
            "the faded mesh is clipped to the right of the crosshair"
        );
        assert!(
            full_clip.right() <= crosshair_x + px(1.0),
            "the full mesh is clipped to the left of the crosshair"
        );
    }
}

#[test]
fn a_pulse_starts_outside_the_endpoint_dot() {
    let mut harness = ChartHarness::new(snapshot());
    harness.draw();

    harness.pulse(0.0);
    let frame = harness.draw();
    let ring = frame
        .quads()
        .into_iter()
        .find(|quad| {
            quad.color == Some(palette()[0].with_opacity(ring_alpha(0.0)))
                && (bounds_of(*quad).size.width - 12.0).abs() < px(0.01)
        })
        .expect("the pulse starts as a ring wider than the endpoint dot");

    assert_eq!(
        bounds_of(ring).size.width,
        px(12.0),
        "a six-pixel radius around a four-pixel dot"
    );
}

#[test]
fn a_pulse_phase_draws_the_expanding_ring() {
    let mut harness = ChartHarness::new(snapshot());
    harness.draw();

    harness.pulse(0.25);
    let early = harness.draw();
    let early_ring = early
        .quads()
        .into_iter()
        .filter(|quad| {
            (bounds_of(*quad).size.width - 14.0).abs() < px(0.01)
                && is_faded(*quad, ring_alpha(0.25))
        })
        .count();
    assert_eq!(early_ring, 2, "one ring around each line's endpoint");

    harness.pulse(0.75);
    let late = harness.draw();
    let widest = late
        .quads()
        .into_iter()
        .filter(|quad| is_faded(*quad, ring_alpha(0.75)))
        .map(|quad| bounds_of(quad).size.width)
        .fold(px(0.0), LogicalPx::max);
    assert!(
        widest > px(13.0),
        "the ring expands as the phase advances: {widest}"
    );
}

#[test]
fn no_pulse_phase_draws_no_ring() {
    let mut harness = ChartHarness::new(snapshot());
    let frame = harness.draw();

    assert!(
        frame
            .quads()
            .iter()
            .all(|quad| !is_faded(*quad, ring_alpha(0.0))),
        "without a phase the endpoint is a plain dot"
    );
}

#[test]
fn the_hovered_time_sits_in_the_top_strip() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();
    let crosshair_x = plot.origin.x + plot.size.width / 2.0;

    let label = frame
        .text("Jan 1, 12:30 AM")
        .expect("the hovered sample's time is drawn");
    assert_close(
        label.origin.x,
        crosshair_x + px(8.0),
        2.0,
        "the time is left-aligned eight pixels right of the crosshair",
    );
    assert!(
        label.origin.y < plot.origin.y,
        "the time is drawn above the plot"
    );
    assert_eq!(label.font_size, px(12.0));
}

#[test]
fn a_hover_near_the_right_edge_flips_the_time_label_left() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    let last_sample_x = plot.origin.x + plot.size.width * 59.0 / 60.0;
    harness.set_pointer(Some(LogicalPoint::new(
        last_sample_x,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let label = frame
        .text("Jan 1, 12:59 AM")
        .expect("the hovered sample's time is drawn");
    assert!(
        label.origin.x + label.shaped_width <= last_sample_x - px(8.0) + px(2.0),
        "the time flips to the left of the crosshair when it would overflow"
    );
    assert!(label.origin.x >= px(0.0), "and it stays inside the element");
}

#[test]
fn a_pointer_only_frame_reuses_the_prepared_chart() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    let prepared = harness.chart.prepared_builds();
    assert!(prepared >= 1, "a drawn chart has prepared a frame");

    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    harness.draw();
    assert_eq!(
        harness.chart.prepared_builds(),
        prepared,
        "a pointer that moved does not rebuild the geometry"
    );

    harness.snapshot = Arc::new((*harness.snapshot).clone());
    harness.draw();
    assert_eq!(
        harness.chart.prepared_builds(),
        prepared + 1,
        "a new snapshot does rebuild it"
    );
}

#[test]
fn the_vertical_grid_starts_below_the_time_strip_and_reaches_the_bottom_band() {
    let mut harness = ChartHarness::new(snapshot());
    let frame = harness.draw();
    let plot = frame.plot();
    let grid = role(Role::ChartGrid);
    let dots: Vec<CanvasPrimitive> = frame
        .quads()
        .into_iter()
        .filter(|quad| {
            let bounds = bounds_of(*quad);
            quad.color == Some(grid)
                && bounds.size.width <= px(1.5)
                && bounds.size.height <= px(1.5)
        })
        .collect();
    assert!(!dots.is_empty(), "the grid is drawn");

    let top = dots
        .iter()
        .map(|dot| bounds_of(*dot).origin.y)
        .fold(px(f32::INFINITY), LogicalPx::min);
    assert!(
        top >= plot.origin.y - px(0.01),
        "the vertical grid stops at the plot's top instead of running through the time \
         strip: top {top} vs plot top {}",
        plot.origin.y
    );

    let bottom = dots
        .iter()
        .map(|dot| bounds_of(*dot).bottom())
        .fold(px(f32::NEG_INFINITY), LogicalPx::max);
    assert!(
        bottom > plot.bottom(),
        "the vertical grid still runs through the x-label band: bottom {bottom}"
    );
}

#[test]
fn a_hover_dot_on_the_left_plot_edge_is_not_cut_by_the_plot_mask() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + 0.5,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let (index, dot) = frame
        .quads_indexed()
        .into_iter()
        .find(|(_, quad)| {
            (bounds_of(*quad).size.width - 12.0).abs() <= px(0.01) && is_faded(*quad, 0.1)
        })
        .expect("the hover dot's wash is drawn at the first sample");
    let left = bounds_of(dot).origin.x;
    let plot_left = plot.origin.x;

    assert_close(
        left,
        plot_left - px(6.0),
        0.01,
        "the wash around a dot centred on the plot's left edge reaches six pixels past it",
    );
    let mask = frame
        .enclosing_clip(index)
        .expect("the dot is drawn in a mask");
    assert!(
        mask.origin.x <= left + px(0.01),
        "the dot mask keeps the whole wash visible: mask left {} vs dot left {left}",
        mask.origin.x
    );
}

#[test]
fn a_hover_dot_on_the_plot_edge_is_not_cut_by_the_plot_mask() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.right() - px(1.0),
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    let (index, dot) = frame
        .quads_indexed()
        .into_iter()
        .find(|(_, quad)| {
            (bounds_of(*quad).size.width - 12.0).abs() <= px(0.01) && is_faded(*quad, 0.1)
        })
        .expect("the hover dot's wash is drawn at the last sample");
    let right = bounds_of(dot).right();
    let plot_right = plot.right();

    assert!(
        right > plot_right,
        "the dot is centred on the plot's right edge, so its wash reaches past it: \
         {right} vs {plot_right}"
    );
    let mask = frame
        .enclosing_clip(index)
        .expect("the dot is drawn in a mask");
    assert!(
        mask.right() >= right - px(0.01),
        "the dot mask keeps the whole wash visible: mask right {} vs dot right {right}",
        mask.right()
    );
    let label = frame.text("10%").expect("the axis labels a tick");
    assert!(
        mask.right() < label.origin.x,
        "the dot mask stays left of the y-label column"
    );
}

#[test]
fn the_endpoint_pulse_reaches_past_the_plot_edge_without_touching_the_labels() {
    let mut harness = ChartHarness::new(snapshot());
    let initial = harness.draw();
    let plot = initial.plot();
    let label_left = initial
        .text("30%")
        .expect("the axis labels its top tick")
        .origin
        .x;
    harness.pulse(0.95);
    let frame = harness.draw();

    let (index, ring_quad) = frame
        .quads_indexed()
        .into_iter()
        .filter(|(_, quad)| is_faded(*quad, ring_alpha(0.95)))
        .max_by(|left, right| {
            bounds_of(left.1)
                .size
                .width
                .value()
                .total_cmp(&bounds_of(right.1).size.width.value())
        })
        .expect("the pulse ring is drawn");
    let ring = bounds_of(ring_quad);
    assert!(
        ring.size.width > px(16.0),
        "a late phase draws the widest ring: {}",
        ring.size.width
    );

    let plot_right = plot.right();
    assert!(
        ring.right() > plot_right,
        "the pulse is centred on the plot's right edge, so it reaches past it: \
         {} vs {plot_right}",
        ring.right()
    );
    let mask = frame
        .enclosing_clip(index)
        .expect("the pulse is drawn in a mask");
    assert!(
        mask.right() >= ring.right() - px(0.01),
        "the dot mask keeps the whole pulse visible: mask right {} vs ring right {}",
        mask.right(),
        ring.right()
    );

    assert!(
        ring.right() <= label_left,
        "the pulse stays left of the y-label column: {} vs {label_left}",
        ring.right()
    );
}

#[test]
fn an_endpoint_pulse_at_the_axis_top_is_not_cut_by_its_mask() {
    let mut harness = ChartHarness::new(two_series(100.0, 50.0));
    let plot = harness.draw().plot();
    harness.pulse(0.95);
    let frame = harness.draw();

    let (index, ring_quad) = frame
        .quads_indexed()
        .into_iter()
        .filter(|(_, quad)| {
            is_faded(*quad, ring_alpha(0.95)) && bounds_of(*quad).origin.y < plot.origin.y
        })
        .max_by(|left, right| {
            bounds_of(left.1)
                .size
                .width
                .value()
                .total_cmp(&bounds_of(right.1).size.width.value())
        })
        .expect("the pulse ring at the axis top is drawn");
    let ring = bounds_of(ring_quad);
    let plot_top = plot.origin.y;

    assert!(
        ring.origin.y < plot_top - px(6.0),
        "the ring reaches past the hover dot's wash at the axis top: {} vs {plot_top}",
        ring.origin.y
    );
    let mask = frame
        .enclosing_clip(index)
        .expect("the pulse is drawn in a mask");
    assert!(
        mask.origin.y <= ring.origin.y + px(0.01),
        "the endpoint mask keeps the ring's top visible: mask top {} vs ring top {}",
        mask.origin.y,
        ring.origin.y
    );
}

#[test]
fn the_y_labels_fit_the_narrowed_gutter() {
    let mut harness = ChartHarness::new(two_series(100.0, 50.0));
    let frame = harness.draw();
    let plot = frame.plot();

    let label = frame
        .text("100%")
        .expect("a chart at certainty labels its hundred-percent tick");
    let right = label.origin.x + label.shaped_width;
    assert!(
        right <= frame.bounds.right() + px(0.01),
        "the widest y label still fits the gutter: text right {right}, bounds right {}",
        frame.bounds.right()
    );
    assert!(
        label.origin.x >= plot.right() + px(9.0),
        "the y labels start clear of the dot mask"
    );
}

#[test]
fn a_line_that_ended_before_the_hover_grows_no_dot_or_label() {
    let mut harness = ChartHarness::new(snapshot_with_an_ended_line());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.right() - px(1.0),
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    assert_eq!(
        frame.label_boxes().len(),
        1,
        "only the line that reaches the hovered sample is named"
    );
    assert!(
        frame
            .texts
            .iter()
            .all(|record| !record.text.starts_with("No ")),
        "the line that stopped halfway grows no label at a later x"
    );
    assert!(
        frame.text("Yes 26.0%").is_some(),
        "the line that still covers the sample keeps its label"
    );

    let washes = frame
        .quads()
        .into_iter()
        .filter(|quad| {
            (bounds_of(*quad).size.width - 12.0).abs() <= px(0.01) && is_faded(*quad, 0.1)
        })
        .count();
    assert_eq!(
        washes, 1,
        "only the line that covers the sample grows a hover dot"
    );
}

#[test]
fn the_frame_draws_one_mesh_per_line_and_a_halo_under_it() {
    let mut harness = ChartHarness::new(snapshot());
    let frame = harness.draw();

    let meshes = frame.geometry_draws();
    assert_eq!(meshes.len(), 4, "two lines, each with its halo: {meshes:?}");
    let halo = role(Role::SurfaceSunken);
    assert_eq!(
        meshes
            .iter()
            .filter(|(_, primitive)| primitive.color == Some(halo))
            .count(),
        2,
        "one halo per line, in the pane body's colour"
    );
    assert!(
        meshes
            .iter()
            .all(|(_, primitive)| primitive.geometry.is_some()),
        "each draw names a registered mesh"
    );
}

#[test]
fn every_clipped_segment_keeps_its_primitives_inside_its_clip() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    harness.pulse(0.5);
    let frame = harness.draw();

    let unclipped = [ChartSegment::AxisLabels, ChartSegment::HoverTime];
    let mut verified = 0usize;
    for segment in ChartSegment::all() {
        let entry = frame
            .segment(segment)
            .unwrap_or_else(|| panic!("{segment:?} draws into a canvas of its own"));
        if unclipped.contains(&segment) {
            assert_eq!(
                entry.clip, frame.bounds,
                "the unclipped {segment:?} segment spans the whole chart"
            );
            continue;
        }
        assert!(
            entry.clip.size.width >= px(0.0) && entry.clip.size.height >= px(0.0),
            "a clipped segment has a well-formed clip: {:?}",
            entry.clip
        );
        for primitive in &entry.primitives {
            let Some(bounds) = primitive.bounds else {
                continue;
            };
            assert!(
                contains(entry.clip, bounds, CLIP_SLACK),
                "a {segment:?} primitive left its clip: {bounds:?} outside {:?}",
                entry.clip
            );
            verified += 1;
        }
    }
    assert!(
        verified > 0,
        "the frame draws primitives through a segment clip"
    );

    let endpoints = frame
        .endpoints()
        .expect("the endpoint overlay draws into its own canvas");
    for primitive in &endpoints.primitives {
        let Some(bounds) = primitive.bounds else {
            continue;
        };
        assert!(
            contains(endpoints.clip, bounds, CLIP_SLACK),
            "an endpoint primitive left the mask: {bounds:?} outside {:?}",
            endpoints.clip
        );
    }
}

#[test]
fn the_data_canvas_should_not_paint_the_endpoints_a_second_time() {
    let mut harness = ChartHarness::new(snapshot());
    let frame = harness.draw();
    let plot = frame.plot();
    let endpoints = frame
        .endpoints()
        .expect("the endpoints have their own canvas");

    let dots = |primitives: &[CanvasPrimitive]| {
        primitives
            .iter()
            .filter(|primitive| primitive.kind == PrimitiveKind::Quad)
            .filter(|primitive| {
                let bounds = bounds_of(**primitive);
                (bounds.size.width - 8.0).abs() < px(0.01)
                    && (bounds.origin.x + bounds.size.width / 2.0 - plot.right()).abs() < px(1.0)
            })
            .count()
    };
    assert_eq!(dots(&endpoints.primitives), 2, "one dot per line");
    let data = frame.primitives.len() - endpoints.primitives.len();
    assert_eq!(
        dots(&frame.primitives[..data]),
        0,
        "the text-bearing data canvas must not paint the endpoints"
    );
}

#[test]
fn hovering_dims_the_endpoint_dots_to_the_right_of_the_pointer() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();
    let endpoints = frame
        .endpoints()
        .expect("the endpoints have their own canvas");
    let faded = endpoints
        .primitives
        .iter()
        .filter(|primitive| {
            palette()
                .iter()
                .any(|color| primitive.color == Some(color.with_opacity(0.25)))
        })
        .count();

    assert_eq!(
        faded, 2,
        "every endpoint to the right of the pointer fades with the hover"
    );
}

#[test]
fn an_ended_pulse_draws_only_the_static_endpoint_dots() {
    let mut harness = ChartHarness::new(snapshot());
    harness.pulse(1.0);
    let frame = harness.draw();
    let endpoints = frame
        .endpoints()
        .expect("the endpoints have their own canvas");

    assert!(
        endpoints
            .primitives
            .iter()
            .all(|primitive| !is_faded(*primitive, ring_alpha(0.0))),
        "a phase at the end of the cycle draws no ring"
    );
    assert_eq!(
        endpoints.primitives.len(),
        2,
        "the static endpoint dot stays drawn after the pulse"
    );
}

#[test]
fn reduce_motion_lands_a_running_pulse_at_its_end_state() {
    let mut harness = ChartHarness::new(snapshot());
    harness.draw();
    harness.pulse(0.25);
    let running = harness.draw();
    let endpoints = running
        .endpoints()
        .expect("the endpoints have their own canvas");
    assert!(
        endpoints
            .primitives
            .iter()
            .any(|primitive| is_faded(*primitive, ring_alpha(0.25))),
        "the pulse ring is drawn mid-cycle"
    );

    let reduce = harness.app.services().reduce_motion;
    harness.app.app_mut().write(&reduce, true);
    let landed = harness.draw();
    let endpoints = landed
        .endpoints()
        .expect("the endpoints have their own canvas");

    assert!(
        endpoints
            .primitives
            .iter()
            .all(|primitive| !is_faded(*primitive, ring_alpha(0.0))),
        "reduce_motion cancels the ring instead of leaving a stale frame"
    );
    assert_eq!(
        endpoints.primitives.len(),
        2,
        "the endpoint dots stay at their final state"
    );
    assert!(!harness.chart.pulse_active());
}

#[test]
fn a_resize_redraws_the_chart_in_the_new_box() {
    let mut harness = ChartHarness::new(snapshot());
    let before = harness.draw().bounds;

    harness.resize(WINDOW_WIDTH, WINDOW_HEIGHT + px(100.0));
    let frame = harness.draw();

    assert_eq!(
        frame.bounds.size.height,
        before.size.height + 100.0,
        "the canvas covers the box the node was given"
    );
    assert!(
        frame.plot().size.height > ChartLayout::new(before).plot.size.height,
        "the plot grew with the box"
    );
}

#[test]
fn a_pointer_move_keeps_the_meshes_the_canvas_names() {
    let mut harness = ChartHarness::new(snapshot());
    let plot = harness.draw().plot();
    let registered = harness.app.app().geometry().len();
    assert_eq!(registered, 4, "two lines and their halos");

    harness.set_pointer(Some(LogicalPoint::new(
        plot.origin.x + plot.size.width / 2.0,
        plot.origin.y + plot.size.height / 2.0,
    )));
    let frame = harness.draw();

    assert_eq!(
        harness.app.app().geometry().len(),
        registered,
        "a pointer-only frame registers no geometry"
    );
    assert_eq!(
        frame.geometry_draws().len(),
        6,
        "a hovered frame draws each line in two halves plus its halo"
    );
}
