use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    a11y::{A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    interaction::{AnimationHandle, AnimationId, AnimationSpec, Easing},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope},
        tree::HitFocusSkip,
    },
    paint::{
        canvas::Canvas,
        geometry::GeometryId,
        style::{Clip, Style, StylePatch},
        style_builder::StyleBuilder,
    },
};
use widget::cx::WidgetCx;

use super::{
    geometry::{
        ChartLayout, Sample, ScreenPoint, TimeDomain, ValueAxis, decimate, percent, time_domain,
        time_ticks, visible_max_percent, x_for_time,
    },
    hover::{HoveredSample, nearest_timestamp},
    paint::{
        ChartColors, ChartSegment, EndpointDot, EndpointOverlay, PULSE_DURATION, SEGMENT_COUNT,
        SERIES_HALO_WIDTH, SERIES_STROKE_WIDTH, endpoint_canvas as paint_endpoint_canvas,
        endpoint_clip, line_geometry, paint, segment_clip,
    },
    text::{ChartTextCache, format_axis_labels, format_percent_integer},
};
use crate::model::{MAX_LINES, PredictionMarketSeries, PredictionMarketSnapshot};

const CHART_SELECTOR: &str = "TEST_PREDICTION_MARKET_CHART";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TimeTick {
    pub timestamp: i64,
    pub x: LogicalPx,
    pub label: SmolStr,
}

pub(crate) struct PreparedSeries {
    pub label: SmolStr,
    pub color: usize,
    pub samples: Arc<[Sample]>,
    pub screen: Arc<[ScreenPoint]>,
    pub last: Option<ScreenPoint>,
}

impl PreparedSeries {
    pub(crate) fn covers(&self, timestamp: i64) -> bool {
        self.samples
            .last()
            .is_some_and(|last| timestamp <= last.timestamp)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SeriesMeshes {
    pub line: Option<GeometryId>,
    pub halo: Option<GeometryId>,
}

pub(crate) struct PreparedChart {
    pub layout: ChartLayout,
    pub domain: Option<TimeDomain>,
    pub axis: ValueAxis,
    pub axis_labels: Arc<[SmolStr]>,
    pub time_ticks: Arc<[TimeTick]>,
    pub series: Arc<[PreparedSeries]>,
    pub hover_times: Arc<[i64]>,
    pub time_zone: UtcOffset,
}

impl PreparedChart {
    fn new(
        snapshot: &PredictionMarketSnapshot,
        bounds: LogicalRect,
        time_zone: UtcOffset,
        translate: &Translate,
    ) -> Self {
        let layout = ChartLayout::new(bounds);
        let Some(newest) = snapshot.latest_timestamp() else {
            return Self {
                layout,
                domain: None,
                axis: ValueAxis::new(0.0),
                axis_labels: Arc::default(),
                time_ticks: Arc::default(),
                series: Arc::default(),
                hover_times: Arc::default(),
                time_zone,
            };
        };
        let mut oldest = i64::MAX;
        for series in snapshot.series.iter() {
            for sample in series.points.iter() {
                oldest = oldest.min(sample.timestamp);
            }
        }

        let domain = time_domain(oldest, newest, snapshot.range);
        let samples: Vec<Arc<[Sample]>> = snapshot
            .series
            .iter()
            .map(|series| Arc::<[Sample]>::from(samples_of(series)))
            .collect();
        let highest = samples
            .iter()
            .map(|samples| visible_max_percent(samples, domain))
            .fold(0.0, f64::max);
        let axis = ValueAxis::new(highest);
        let axis_labels: Arc<[SmolStr]> = axis
            .ticks
            .iter()
            .map(|tick| format_percent_integer(*tick))
            .collect();
        let chosen = time_ticks(domain, layout.plot.size.width, time_zone);
        let labels = format_axis_labels(&chosen.timestamps, chosen.label, time_zone, translate);
        let time_ticks: Vec<TimeTick> = chosen
            .timestamps
            .into_iter()
            .zip(labels)
            .map(|(timestamp, label)| TimeTick {
                timestamp,
                x: x_for_time(domain, layout.plot, timestamp),
                label,
            })
            .collect();

        let mut hover_times: Vec<i64> = Vec::new();
        let series: Arc<[PreparedSeries]> = snapshot
            .series
            .iter()
            .zip(samples.iter())
            .map(|(line, samples)| {
                let folded = decimate(samples, domain, &axis, layout.plot);
                hover_times.extend(
                    samples
                        .iter()
                        .filter(|sample| domain.contains(sample.timestamp))
                        .map(|sample| sample.timestamp),
                );
                PreparedSeries {
                    label: line.label.clone(),
                    color: line.color,
                    samples: Arc::clone(samples),
                    screen: folded.screen.into(),
                    last: folded.last,
                }
            })
            .collect();
        hover_times.sort_unstable();
        hover_times.dedup();

        Self {
            layout,
            domain: Some(domain),
            axis,
            axis_labels,
            time_ticks: time_ticks.into(),
            series,
            hover_times: hover_times.into(),
            time_zone,
        }
    }

    pub(crate) fn hover_at(&self, pointer: LogicalPoint) -> Option<HoveredSample> {
        let domain = self.domain?;
        if !self.layout.plot.contains(pointer) {
            return None;
        }
        let fraction = (pointer.x - self.layout.plot.origin.x) / self.layout.plot.size.width;
        let time = domain.start as f64 + f64::from(fraction) * domain.span() as f64;
        let timestamp = nearest_timestamp(&self.hover_times, time as i64)?;
        Some(HoveredSample {
            timestamp,
            x: x_for_time(domain, self.layout.plot, timestamp),
        })
    }
}

fn samples_of(series: &PredictionMarketSeries) -> Vec<Sample> {
    let mut samples: Vec<Sample> = series
        .points
        .iter()
        .map(|point| Sample {
            timestamp: point.timestamp,
            percent: percent(point.probability),
        })
        .collect();
    samples.sort_by_key(|sample| sample.timestamp);
    samples
}

struct PreparedKey {
    snapshot: Arc<PredictionMarketSnapshot>,
    size: LogicalSize,
    time_zone: UtcOffset,
    language: LanguageCode,
}

impl PreparedKey {
    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.snapshot, &other.snapshot)
            && self.size == other.size
            && self.time_zone == other.time_zone
            && self.language == other.language
    }
}

#[derive(Clone, Debug)]
struct PaintedKey {
    snapshot: Arc<PredictionMarketSnapshot>,
    size: LogicalSize,
    time_zone: UtcOffset,
    language: LanguageCode,
    colors: ChartColors,
    hovered: Option<HoveredSample>,
    meshes: [SeriesMeshes; MAX_LINES],
}

impl PartialEq for PaintedKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.snapshot, &other.snapshot)
            && self.size == other.size
            && self.time_zone == other.time_zone
            && self.language == other.language
            && self.colors == other.colors
            && self.hovered == other.hovered
            && self.meshes == other.meshes
    }
}

#[derive(Clone, Copy, Debug)]
struct SegmentNodes {
    container: NodeId,
    canvas: NodeId,
}

pub(crate) struct ChartCanvas {
    node: Option<NodeId>,
    segments: Vec<SegmentNodes>,
    rects: Vec<LogicalRect>,
    parent_bounds: LogicalRect,
    endpoint_container: Option<NodeId>,
    endpoint_canvas: Option<NodeId>,
    endpoint_rect: LogicalRect,
    endpoint_data: Option<Signal<Arc<EndpointOverlay>>>,
    pulse_handle: Option<Rc<RefCell<Option<AnimationHandle>>>>,
    pulse_epoch: Option<Signal<u64>>,
    pulse_animation: Option<AnimationId>,
    pulse_active: bool,
    scope: Option<SignalScope>,
    prepared: Option<(PreparedKey, PreparedChart)>,
    painted: Option<PaintedKey>,
    text: ChartTextCache,
    meshes: [SeriesMeshes; MAX_LINES],
    #[cfg(test)]
    builds: usize,
    #[cfg(test)]
    hovered: Option<HoveredSample>,
}

impl ChartCanvas {
    pub(crate) fn new() -> Self {
        Self {
            node: None,
            segments: Vec::with_capacity(SEGMENT_COUNT),
            rects: vec![LogicalRect::default(); SEGMENT_COUNT],
            parent_bounds: LogicalRect::default(),
            endpoint_container: None,
            endpoint_canvas: None,
            endpoint_rect: LogicalRect::default(),
            endpoint_data: None,
            pulse_handle: None,
            pulse_epoch: None,
            pulse_animation: None,
            pulse_active: false,
            scope: None,
            prepared: None,
            painted: None,
            text: ChartTextCache::default(),
            meshes: [SeriesMeshes::default(); MAX_LINES],
            #[cfg(test)]
            builds: 0,
            #[cfg(test)]
            hovered: None,
        }
    }

    pub(crate) fn build(
        &mut self,
        cx: &mut WidgetCx<'_>,
        parent: NodeId,
    ) -> Result<NodeId, EngineError> {
        let language = cx.language();
        let translate = cx.translate().clone();
        let theme = cx.theme().clone();
        let label = t_smol!(translate, "widget.names.prediction_market");
        let node = NodeBuilder::boxed()
            .id(CHART_SELECTOR)
            .style(
                StyleBuilder::new()
                    .flex_1()
                    .min_width_0()
                    .min_height_0()
                    .relative()
                    .build(),
            )
            .a11y(A11yOverride {
                role: Some(A11yRole::Group),
                label: Some(label),
                ..A11yOverride::default()
            })
            .bind_a11y(move |read| {
                let _language = read.read(&language);
                A11yPatch {
                    label: Some(t_smol!(translate, "widget.names.prediction_market")),
                    ..A11yPatch::default()
                }
            })
            .bind_style(move |read| {
                let _appearance = theme.appearance(read);
                StylePatch::default()
            })
            .build(cx.tree_mut(), parent)?;
        self.segments.clear();
        for segment in ChartSegment::all() {
            let container = NodeBuilder::boxed()
                .id(format_smolstr!(
                    "{CHART_SELECTOR}.segment.{}",
                    segment.index()
                ))
                .style(segment_style(
                    LogicalRect::default(),
                    segment_clips(segment),
                ))
                .hit_focus_skip(HitFocusSkip::Container)
                .a11y(A11yOverride {
                    hidden: true,
                    ..A11yOverride::default()
                })
                .build(cx.tree_mut(), node)?;
            let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
                .style(StyleBuilder::new().size_full().build())
                .hit_focus_skip(HitFocusSkip::Container)
                .a11y(A11yOverride {
                    hidden: true,
                    ..A11yOverride::default()
                })
                .build(cx.tree_mut(), container)?;
            self.segments.push(SegmentNodes { container, canvas });
        }
        let scope = cx.app_mut().signal_scope();
        let endpoint_data: Signal<Arc<EndpointOverlay>> = cx
            .app_mut()
            .signal_scoped(scope, Arc::new(EndpointOverlay::default()));
        let pulse_handle: Rc<RefCell<Option<AnimationHandle>>> = Rc::new(RefCell::new(None));
        let pulse_epoch: Signal<u64> = cx.app_mut().signal_scoped(scope, 0_u64);
        let endpoint_container = NodeBuilder::boxed()
            .id(format_smolstr!("{CHART_SELECTOR}.endpoints"))
            .style(segment_style(LogicalRect::default(), true))
            .hit_focus_skip(HitFocusSkip::Container)
            .a11y(A11yOverride {
                hidden: true,
                ..A11yOverride::default()
            })
            .build(cx.tree_mut(), node)?;
        let read_data = endpoint_data;
        let read_handle = Rc::clone(&pulse_handle);
        let read_epoch = pulse_epoch;
        let endpoint_canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
            .style(StyleBuilder::new().size_full().build())
            .hit_focus_skip(HitFocusSkip::Container)
            .a11y(A11yOverride {
                hidden: true,
                ..A11yOverride::default()
            })
            .bind_canvas(move |read| {
                let _epoch = *read.read(&read_epoch);
                let overlay = read.read(&read_data);
                let handle = {
                    let handle = read_handle.borrow();
                    handle.clone()
                };
                let phase = handle.map_or(1.0, |handle| read.read_animation(handle));
                paint_endpoint_canvas(&overlay, phase)
            })
            .build(cx.tree_mut(), endpoint_container)?;
        self.endpoint_container = Some(endpoint_container);
        self.endpoint_canvas = Some(endpoint_canvas);
        self.endpoint_data = Some(endpoint_data);
        self.pulse_handle = Some(pulse_handle);
        self.pulse_epoch = Some(pulse_epoch);
        self.scope = Some(scope);
        self.node = Some(node);
        Ok(node)
    }

    #[cfg(test)]
    pub(crate) fn node(&self) -> Option<NodeId> {
        self.node
    }

    #[cfg(test)]
    pub(crate) fn segment_node(&self, segment: ChartSegment) -> Option<NodeId> {
        self.segments.get(segment.index()).map(|nodes| nodes.canvas)
    }

    pub(crate) fn clear(&mut self) {
        self.prepared = None;
        self.painted = None;
    }

    pub(crate) fn sync(
        &mut self,
        cx: &mut WidgetCx<'_>,
        snapshot: &Arc<PredictionMarketSnapshot>,
        pointer: Option<LogicalPoint>,
    ) -> Result<bool, EngineError> {
        let Some(node) = self.node else {
            return Ok(false);
        };
        let Ok(target) = cx.tree().get(node) else {
            return Ok(false);
        };
        let size = whole_pixel_size(target.layout().bounds.size);
        if size.width <= px(0.0) || size.height <= px(0.0) {
            return Ok(false);
        }

        let time_zone = cx.data_time_zone();
        let language = *cx.read(&cx.language());
        let key = PreparedKey {
            snapshot: Arc::clone(snapshot),
            size,
            time_zone,
            language,
        };
        if !self
            .prepared
            .as_ref()
            .is_some_and(|(cached, _)| cached.matches(&key))
        {
            let translate = cx.translate().clone();
            let local = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
            let prepared = PreparedChart::new(snapshot, local, time_zone, &translate);
            self.replace_meshes(cx, &prepared);
            #[cfg(test)]
            {
                self.builds += 1;
            }
            self.prepared = Some((key, prepared));
        }
        let Some((_, prepared)) = self.prepared.as_ref() else {
            return Ok(false);
        };

        let pointer = pointer.and_then(|pointer| {
            let hit = cx.tree().hit_test(pointer)?;
            (hit.node == node).then_some(hit.local_point)
        });
        let appearance = cx.theme().current(cx.app());
        let colors = ChartColors::resolve(cx.theme().theme_for(appearance));
        let hovered = pointer.and_then(|pointer| prepared.hover_at(pointer));
        let overlay = endpoint_overlay(prepared, &colors, hovered);
        let layout = prepared.layout;
        let mut changed = self.apply_endpoint_overlay(cx, overlay)?;
        let painted = PaintedKey {
            snapshot: Arc::clone(snapshot),
            size,
            time_zone,
            language,
            colors,
            hovered,
            meshes: self.meshes,
        };
        if self.painted.as_ref() == Some(&painted) {
            self.settle_pulse(cx);
            return Ok(changed);
        }

        let translate = cx.translate().clone();
        let Some((_, prepared)) = self.prepared.as_ref() else {
            return Ok(changed);
        };
        let segments = paint(
            cx.app_mut(),
            &mut self.text,
            &translate,
            prepared,
            &self.meshes,
            &colors,
            hovered,
        );
        self.parent_bounds = layout.bounds;
        for (segment, canvas) in segments {
            let clip = segment_clip(segment, layout, hovered);
            if self.rects[segment.index()] != clip {
                self.rects[segment.index()] = clip;
                let Some(nodes) = self.segments.get(segment.index()).copied() else {
                    continue;
                };
                cx.tree_mut()
                    .set_style(nodes.container, segment_style(clip, segment_clips(segment)))?;
                changed = true;
            }
            let Some(nodes) = self.segments.get(segment.index()).copied() else {
                continue;
            };
            changed |= cx.set_canvas(nodes.canvas, canvas)?;
        }
        #[cfg(test)]
        {
            self.hovered = hovered;
        }
        self.painted = Some(painted);
        self.settle_pulse(cx);
        Ok(changed)
    }

    fn apply_endpoint_overlay(
        &mut self,
        cx: &mut WidgetCx<'_>,
        overlay: EndpointOverlay,
    ) -> Result<bool, EngineError> {
        let Some(container) = self.endpoint_container else {
            return Ok(false);
        };
        let clip = overlay.clip;
        let mut changed = false;
        if self.endpoint_rect != clip {
            self.endpoint_rect = clip;
            cx.tree_mut()
                .set_style(container, segment_style(clip, true))?;
            changed = true;
        }
        let changed_data = match self.endpoint_data {
            Some(signal) => cx.write(&signal, Arc::new(overlay)),
            None => false,
        };
        Ok(changed || changed_data)
    }

    fn settle_pulse(&mut self, cx: &mut WidgetCx<'_>) {
        if !self.pulse_active {
            return;
        }
        let finished = self.pulse_phase().is_some_and(|phase| phase >= 1.0);
        if finished || cx.app().reduce_motion() {
            self.cancel_pulse_animation(cx.app_mut());
            self.clear_pulse_handle();
            self.pulse_active = false;
            self.bump_pulse_epoch(cx);
        }
    }

    pub(crate) fn start_pulse(&mut self, cx: &mut WidgetCx<'_>) -> bool {
        if self.pulse_active || cx.app().reduce_motion() {
            return false;
        }
        let Some(canvas) = self.endpoint_canvas else {
            return false;
        };
        let Some(handle_cell) = self.pulse_handle.as_ref().cloned() else {
            return false;
        };
        self.cancel_pulse_animation(cx.app_mut());
        self.bump_pulse_epoch(cx);
        let scope = cx.scope();
        let window = cx.window();
        let spec = AnimationSpec::tween(PULSE_DURATION, Easing::Linear);
        match cx
            .app_mut()
            .animate_progress_scoped(scope, window, &[canvas], spec)
        {
            Ok((animation, handle)) => {
                self.pulse_animation = Some(animation);
                *handle_cell.borrow_mut() = Some(handle);
                self.pulse_active = true;
                true
            }
            Err(error) => {
                log::error!("the prediction market endpoint pulse could not run: {error}");
                false
            }
        }
    }

    pub(crate) fn cancel_pulse(&mut self, cx: &mut WidgetCx<'_>) {
        self.cancel_pulse_animation(cx.app_mut());
        self.clear_pulse_handle();
        self.pulse_active = false;
        self.bump_pulse_epoch(cx);
    }

    fn clear_pulse_handle(&mut self) {
        if let Some(handle) = self.pulse_handle.as_ref() {
            *handle.borrow_mut() = None;
        }
    }

    fn pulse_phase(&self) -> Option<f32> {
        self.pulse_handle
            .as_ref()
            .and_then(|handle| handle.borrow().clone())
            .map(|handle| handle.value())
    }

    fn bump_pulse_epoch(&mut self, cx: &mut WidgetCx<'_>) {
        if let Some(epoch) = self.pulse_epoch {
            let next = *cx.app().read(&epoch) + 1;
            cx.app_mut().write(&epoch, next);
        }
    }

    fn cancel_pulse_animation(&mut self, app: &mut App) -> bool {
        self.pulse_animation
            .take()
            .is_some_and(|animation| app.cancel_animation(&animation))
    }

    pub(crate) fn pulse_active(&self) -> bool {
        self.pulse_active
    }

    fn replace_meshes(&mut self, cx: &mut WidgetCx<'_>, prepared: &PreparedChart) {
        for pair in self.meshes.iter_mut() {
            let previous = std::mem::take(pair);
            for mesh in [previous.line, previous.halo].into_iter().flatten() {
                cx.app_mut().geometry_mut().release(mesh);
            }
        }
        for (index, series) in prepared.series.iter().enumerate().take(MAX_LINES) {
            self.meshes[index] = SeriesMeshes {
                halo: register_line(cx, &series.screen, SERIES_HALO_WIDTH),
                line: register_line(cx, &series.screen, SERIES_STROKE_WIDTH),
            };
        }
    }

    pub(crate) fn release(&mut self, cx: &mut WidgetCx<'_>) {
        self.cancel_pulse_animation(cx.app_mut());
        self.pulse_active = false;
        for pair in self.meshes.iter_mut() {
            let previous = std::mem::take(pair);
            for mesh in [previous.line, previous.halo].into_iter().flatten() {
                cx.app_mut().geometry_mut().release(mesh);
            }
        }
        if let Some(node) = self.node.take()
            && cx.tree().get(node).is_ok()
        {
            let window = cx.window();
            let _ = cx.app_mut().remove_node(window, node);
        }
        if let Some(scope) = self.scope.take() {
            cx.app_mut().release_scope(scope);
        }
        self.segments.clear();
        self.endpoint_container = None;
        self.endpoint_canvas = None;
        self.endpoint_data = None;
        self.pulse_handle = None;
        self.pulse_epoch = None;
        self.clear();
    }

    #[cfg(test)]
    pub(crate) fn endpoint_canvas_for_test(&self) -> Option<NodeId> {
        self.endpoint_canvas
    }

    #[cfg(test)]
    pub(crate) fn endpoint_clip_for_test(&self) -> LogicalRect {
        self.endpoint_rect
    }

    #[cfg(test)]
    pub(crate) fn pulse_phase_for_test(&self) -> f32 {
        self.pulse_phase().unwrap_or(1.0)
    }

    #[cfg(test)]
    pub(crate) fn prepared_builds(&self) -> usize {
        self.builds
    }

    #[cfg(test)]
    pub(crate) fn hovered_sample(&self) -> Option<HoveredSample> {
        self.hovered
    }

    #[cfg(test)]
    pub(crate) fn canvas_for_test<'a>(
        &self,
        app: &'a ui_core::app::App,
        window: ui_core::window::WindowId,
        segment: ChartSegment,
    ) -> Option<&'a Canvas> {
        let node = self.segment_node(segment)?;
        let target = app.window(window)?.tree().get(node).ok()?;
        match target.kind() {
            ui_core::node::tree::NodeKind::Canvas(canvas) => Some(canvas),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn segment_canvases_for_test<'a>(
        &self,
        app: &'a ui_core::app::App,
        window: ui_core::window::WindowId,
    ) -> Vec<(ChartSegment, &'a Canvas)> {
        ChartSegment::all()
            .filter_map(|segment| {
                self.canvas_for_test(app, window, segment)
                    .map(|canvas| (segment, canvas))
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn clear_for_test(&mut self) {
        self.clear();
    }
}

fn segment_clips(segment: ChartSegment) -> bool {
    !matches!(segment, ChartSegment::AxisLabels | ChartSegment::HoverTime)
}

fn segment_style(rect: LogicalRect, clips: bool) -> Style {
    let mut style = StyleBuilder::new()
        .absolute()
        .left(rect.origin.x)
        .top(rect.origin.y)
        .width(rect.size.width)
        .height(rect.size.height);
    if clips {
        style = style.overflow_hidden();
    }
    let mut style = style.build();
    style.clip = if clips { Clip::Bounds } else { Clip::None };
    style
}

fn register_line(
    cx: &mut WidgetCx<'_>,
    screen: &[ScreenPoint],
    width: LogicalPx,
) -> Option<GeometryId> {
    let desc = line_geometry(screen, width)?;
    match cx.app_mut().geometry_mut().insert(desc) {
        Ok(id) => Some(id),
        Err(error) => {
            log::warn!("the prediction chart could not register a series line: {error}");
            None
        }
    }
}

fn whole_pixel_size(size: LogicalSize) -> LogicalSize {
    LogicalSize::new(
        px(size.width.value().round()),
        px(size.height.value().round()),
    )
}

fn endpoint_overlay(
    prepared: &PreparedChart,
    colors: &ChartColors,
    hovered: Option<HoveredSample>,
) -> EndpointOverlay {
    let clip = endpoint_clip(prepared.layout.plot);
    let mut dots = Vec::with_capacity(prepared.series.len());
    for series in prepared.series.iter() {
        let Some(last) = series.last else {
            continue;
        };
        dots.push(EndpointDot {
            center: ScreenPoint {
                x: last.x - clip.origin.x,
                y: last.y - clip.origin.y,
            },
            color: colors.series(series.color),
            dimmed: hovered.is_some_and(|hovered| last.x > hovered.x),
        });
    }
    EndpointOverlay { clip, dots }
}
