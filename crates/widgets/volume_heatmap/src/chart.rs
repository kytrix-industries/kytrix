use std::sync::Arc;

use i18n::t_smol;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, tree::HitFocusSkip},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Border, Quad, QuadPaint},
        style::{Style, StylePatch},
        style_builder::StyleBuilder,
    },
    text::{TextAlign, TextContent, TextStylePatch},
};
use ui_kit::theme::{resolved::Theme, role::Role};
use widget::cx::WidgetCx;

use crate::model::{HeatMapEntry, PriceDirection, TILE_LIMIT};

const TILE_TEXT_INSET: LogicalPx = px(4.0);
const TILE_MIN_FONT_SIZE: LogicalPx = px(10.0);
const TILE_MAX_FONT_SIZE: LogicalPx = px(30.0);
const TILE_LINE_HEIGHT_EXTRA: LogicalPx = px(3.0);
const TILE_BORDER_WIDTH: LogicalPx = px(1.0);
const TILE_CORNER_RADIUS: LogicalPx = px(4.0);
const TILE_GUTTER: LogicalPx = px(1.0);
const TEXT_CACHE_CAPACITY: usize = TILE_LIMIT * 2;

pub(crate) const HEATMAP_SELECTOR: &str = "TEST_VOLUME_HEATMAP_CANVAS";
const FIXED_SEGMENTS: usize = 1;
pub(crate) const SEGMENT_COUNT: usize = FIXED_SEGMENTS + TILE_LIMIT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeatMapSegment {
    Blocks,
    Labels(usize),
}

impl HeatMapSegment {
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Self::Blocks).chain((0..TILE_LIMIT).map(Self::Labels))
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Blocks => 0,
            Self::Labels(index) => 1 + index,
        }
    }

    fn clips(self) -> bool {
        matches!(self, Self::Labels(_))
    }
}

#[derive(Clone, Debug)]
struct PreparedTile {
    base_asset_label: SmolStr,
    notional_label: SmolStr,
    direction: PriceDirection,
}

#[derive(Clone, Copy, Debug)]
struct LayoutItem {
    index: usize,
    weight: f64,
}

struct PreparedHeatMap {
    entries: Arc<[HeatMapEntry]>,
    tiles: Box<[PreparedTile]>,
    layout_items: Box<[LayoutItem]>,
}

impl PreparedHeatMap {
    fn new(entries: Arc<[HeatMapEntry]>) -> Self {
        let maximum = entries
            .iter()
            .map(|entry| entry.notional.inner())
            .max()
            .unwrap_or_default();
        let maximum = maximum as f64;
        let mut tiles = Vec::with_capacity(entries.len());
        let mut layout_items = Vec::with_capacity(entries.len());

        for (index, entry) in entries.iter().enumerate() {
            let weight = if maximum > 0.0 {
                entry.notional.inner() as f64 / maximum
            } else {
                0.0
            };
            tiles.push(PreparedTile {
                base_asset_label: entry.base_asset_label.clone(),
                notional_label: entry.notional_label.clone(),
                direction: entry.direction,
            });
            if weight.is_finite() && weight > 0.0 {
                layout_items.push(LayoutItem { index, weight });
            }
        }

        Self {
            entries,
            tiles: tiles.into_boxed_slice(),
            layout_items: layout_items.into_boxed_slice(),
        }
    }
}

struct CachedText {
    text: SmolStr,
    style: TextStylePatch,
    width: LogicalPx,
}

struct ChartTextCache {
    entries: Vec<CachedText>,
}

impl ChartTextCache {
    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(TEXT_CACHE_CAPACITY),
        }
    }

    fn content(&mut self, app: &mut App, text: &str, style: &TextStylePatch) -> TextContent {
        self.width(app, text, style);
        TextContent::new(text, style.clone())
    }

    fn width(&mut self, app: &mut App, text: &str, style: &TextStylePatch) -> LogicalPx {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.text == text && entry.style == *style)
        {
            let entry = self.entries.remove(index);
            let width = entry.width;
            self.entries.push(entry);
            return width;
        }
        let width = app
            .measure_text(&TextContent::new(text, style.clone()), None)
            .width;
        if self.entries.len() == TEXT_CACHE_CAPACITY {
            self.entries.remove(0);
        }
        self.entries.push(CachedText {
            text: SmolStr::new(text),
            style: style.clone(),
            width,
        });
        width
    }
}

struct Layout {
    bounds: LogicalRect,
    revision: u64,
    tiles: Box<[LogicalRect]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ChartColors {
    bullish: Color,
    bearish: Color,
    flat: Color,
    border: Color,
    hover: Color,
    on_brand: Color,
    on_surface: Color,
}

impl ChartColors {
    fn resolve(theme: &Theme) -> Self {
        Self {
            bullish: theme.components().chart.bullish,
            bearish: theme.components().chart.bearish,
            flat: theme.role(Role::SurfaceRaised),
            border: theme.role(Role::LineDivider),
            hover: theme.role(Role::VeilHover),
            on_brand: theme.role(Role::FgOnBrand),
            on_surface: theme.role(Role::FgDefault),
        }
    }

    fn tile(self, direction: PriceDirection) -> Color {
        match direction {
            PriceDirection::Up => self.bullish,
            PriceDirection::Down => self.bearish,
            PriceDirection::Flat => self.flat,
        }
    }

    fn label(self, direction: PriceDirection) -> Color {
        match direction {
            PriceDirection::Up | PriceDirection::Down => self.on_brand,
            PriceDirection::Flat => self.on_surface,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PaintedKey {
    size: LogicalSize,
    revision: u64,
    hover: Option<usize>,
    colors: ChartColors,
}

#[derive(Clone, Copy)]
struct SegmentNodes {
    container: NodeId,
    canvas: NodeId,
}

pub(crate) struct VolumeHeatMapChart {
    node: Option<NodeId>,
    frame: Option<NodeId>,
    frame_rect: Option<LogicalRect>,
    segments: Vec<SegmentNodes>,
    rects: Vec<LogicalRect>,
    data: PreparedHeatMap,
    revision: u64,
    layout: Option<Layout>,
    painted: Option<PaintedKey>,
    text: ChartTextCache,
    hover: Option<usize>,
}

impl VolumeHeatMapChart {
    pub(crate) fn new() -> Self {
        Self {
            node: None,
            frame: None,
            frame_rect: None,
            segments: Vec::with_capacity(SEGMENT_COUNT),
            rects: vec![LogicalRect::default(); SEGMENT_COUNT],
            data: PreparedHeatMap::new(Arc::from([])),
            revision: 0,
            layout: None,
            painted: None,
            text: ChartTextCache::new(),
            hover: None,
        }
    }

    pub(crate) fn set_entries(&mut self, entries: Arc<[HeatMapEntry]>) -> bool {
        if Arc::ptr_eq(&self.data.entries, &entries) {
            return false;
        }
        self.data = PreparedHeatMap::new(entries);
        self.revision = self.revision.wrapping_add(1);
        self.painted = None;
        self.layout = None;
        self.hover = None;
        true
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.data.entries.is_empty()
    }

    pub(crate) fn node(&self) -> Option<NodeId> {
        self.node
    }

    pub(crate) fn build(
        &mut self,
        cx: &mut WidgetCx<'_>,
        parent: NodeId,
    ) -> Result<(), EngineError> {
        let language = cx.language();
        let translate = cx.translate().clone();
        let theme = cx.theme().clone();
        let label = t_smol!(translate, "widget.names.volume_heatmap");
        let node = NodeBuilder::boxed()
            .id(HEATMAP_SELECTOR)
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
                    label: Some(t_smol!(translate, "widget.names.volume_heatmap")),
                    ..A11yPatch::default()
                }
            })
            .bind_style(move |read| {
                let _appearance = theme.appearance(read);
                StylePatch::default()
            })
            .build(cx.tree_mut(), parent)?;
        let frame = NodeBuilder::boxed()
            .style(frame_style(LogicalRect::default()))
            .hit_focus_skip(HitFocusSkip::Container)
            .a11y(hidden_a11y())
            .build(cx.tree_mut(), node)?;
        self.segments.clear();
        for segment in HeatMapSegment::all() {
            let container = NodeBuilder::boxed()
                .id(format_smolstr!(
                    "{HEATMAP_SELECTOR}.segment.{}",
                    segment.index()
                ))
                .style(segment_style(LogicalRect::default(), segment.clips()))
                .hit_focus_skip(HitFocusSkip::Container)
                .a11y(hidden_a11y())
                .build(cx.tree_mut(), frame)?;
            let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
                .style(StyleBuilder::new().size_full().build())
                .hit_focus_skip(HitFocusSkip::Container)
                .a11y(hidden_a11y())
                .build(cx.tree_mut(), container)?;
            self.segments.push(SegmentNodes { container, canvas });
        }
        self.frame = Some(frame);
        self.node = Some(node);
        Ok(())
    }

    pub(crate) fn sync(&mut self, cx: &mut WidgetCx<'_>) -> Result<bool, EngineError> {
        let Some(node) = self.node else {
            return Ok(false);
        };
        let Ok(target) = cx.tree().get(node) else {
            return Ok(false);
        };
        let size = target.layout().bounds.size;
        if size.width <= px(0.0) || size.height <= px(0.0) {
            return Ok(false);
        }

        if self.ensure_layout(size) {
            self.hover = None;
        }

        let appearance = cx.theme().current(cx.app());
        let colors = ChartColors::resolve(cx.theme().theme_for(appearance));
        let key = PaintedKey {
            size,
            revision: self.revision,
            hover: self.hover,
            colors,
        };
        if self.painted == Some(key) {
            return Ok(false);
        }

        let Self {
            data,
            layout,
            text,
            hover,
            ..
        } = self;
        let Some(layout) = layout.as_ref() else {
            return Ok(false);
        };
        let chart_bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
        let segments = paint(cx.app_mut(), data, layout, *hover, colors, text);
        let mut changed = false;
        if let Some(frame_node) = self.frame
            && self.frame_rect != Some(chart_bounds)
        {
            cx.tree_mut()
                .set_style(frame_node, frame_style(chart_bounds))?;
            self.frame_rect = Some(chart_bounds);
            changed = true;
        }
        for (segment, rect, canvas) in segments {
            let index = segment.index();
            if self.rects[index] != rect {
                self.rects[index] = rect;
                cx.tree_mut().set_style(
                    self.segments[index].container,
                    segment_style(rect, segment.clips()),
                )?;
                changed = true;
            }
            changed |= cx.set_canvas(self.segments[index].canvas, canvas)?;
        }
        self.painted = Some(key);
        Ok(changed)
    }

    fn ensure_layout(&mut self, size: LogicalSize) -> bool {
        if let Some(layout) = self.layout.as_mut()
            && layout.bounds.size == size
            && layout.revision == self.revision
        {
            return false;
        }
        let tiles =
            layout_tiles(&self.data.layout_items, self.data.tiles.len(), size).into_boxed_slice();
        self.layout = Some(Layout {
            bounds: LogicalRect::from_origin_size(LogicalPoint::ZERO, size),
            revision: self.revision,
            tiles,
        });
        true
    }

    fn hit_test(&self, position: LogicalPoint) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        if !position.x.is_finite() || !position.y.is_finite() {
            return None;
        }
        layout
            .tiles
            .iter()
            .position(|bounds| contains_half_open(*bounds, position))
    }

    pub(crate) fn point_at(&mut self, position: LogicalPoint) -> bool {
        let next = self.hit_test(position);
        if self.hover == next {
            return false;
        }
        self.hover = next;
        true
    }

    pub(crate) fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    #[cfg(test)]
    pub(crate) fn segment_node(&self, segment: HeatMapSegment) -> Option<NodeId> {
        self.segments.get(segment.index()).map(|nodes| nodes.canvas)
    }

    #[cfg(test)]
    pub(crate) fn segment_container(&self, segment: HeatMapSegment) -> Option<NodeId> {
        self.segments
            .get(segment.index())
            .map(|nodes| nodes.container)
    }

    #[cfg(test)]
    pub(crate) fn segment_rect(&self, segment: HeatMapSegment) -> Option<LogicalRect> {
        self.rects.get(segment.index()).copied()
    }

    pub(crate) fn release(&mut self, cx: &mut WidgetCx<'_>) {
        if let Some(node) = self.node.take()
            && cx.tree().get(node).is_ok()
        {
            let window = cx.window();
            let _ = cx.app_mut().remove_node(window, node);
        }
        self.frame = None;
        self.frame_rect = None;
        self.segments.clear();
        self.rects.fill(LogicalRect::default());
        self.layout = None;
        self.painted = None;
        self.hover = None;
    }

    #[cfg(test)]
    pub(crate) fn hovered(&self) -> Option<usize> {
        self.hover
    }

    #[cfg(test)]
    pub(crate) fn tile_bounds(&self) -> Vec<LogicalRect> {
        self.layout
            .as_ref()
            .map(|layout| layout.tiles.to_vec())
            .unwrap_or_default()
    }
}

type PaintedSegment = (HeatMapSegment, LogicalRect, Canvas);

struct SegmentCanvas {
    rect: LogicalRect,
    canvas: Canvas,
}

fn hidden_a11y() -> A11yOverride {
    A11yOverride {
        hidden: true,
        ..A11yOverride::default()
    }
}

fn frame_style(bounds: LogicalRect) -> Style {
    StyleBuilder::new()
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .width(bounds.size.width.max(px(0.0)))
        .height(bounds.size.height.max(px(0.0)))
        .overflow_hidden()
        .build()
}

fn segment_style(rect: LogicalRect, clips: bool) -> Style {
    let style = StyleBuilder::new()
        .absolute()
        .left(rect.origin.x)
        .top(rect.origin.y)
        .width(rect.size.width.max(px(0.0)))
        .height(rect.size.height.max(px(0.0)));
    if clips {
        style.overflow_hidden().build()
    } else {
        style.build()
    }
}

fn collect_segments(mut slots: Vec<Option<SegmentCanvas>>) -> Vec<PaintedSegment> {
    HeatMapSegment::all()
        .map(|segment| {
            let painted = slots[segment.index()]
                .take()
                .unwrap_or_else(|| SegmentCanvas {
                    rect: LogicalRect::default(),
                    canvas: Canvas::new(LogicalRect::default()),
                });
            (segment, painted.rect, painted.canvas)
        })
        .collect()
}

fn paint(
    app: &mut App,
    data: &PreparedHeatMap,
    layout: &Layout,
    hover: Option<usize>,
    colors: ChartColors,
    text: &mut ChartTextCache,
) -> Vec<PaintedSegment> {
    let mut painter = HeatMapPainter {
        app,
        text,
        colors,
        hover,
        layout,
        segments: (0..SEGMENT_COUNT).map(|_| None).collect(),
    };
    painter.paint(data);
    collect_segments(painter.segments)
}

struct HeatMapPainter<'a> {
    app: &'a mut App,
    text: &'a mut ChartTextCache,
    colors: ChartColors,
    hover: Option<usize>,
    layout: &'a Layout,
    segments: Vec<Option<SegmentCanvas>>,
}

impl HeatMapPainter<'_> {
    fn paint(&mut self, data: &PreparedHeatMap) {
        let bounds = self.layout.bounds;
        for (index, (tile, tile_bounds)) in
            data.tiles.iter().zip(self.layout.tiles.iter()).enumerate()
        {
            let Some(block) = tile_block_bounds(*tile_bounds) else {
                continue;
            };
            let corner_radius = tile_corner_radii(block);
            self.push_quad(
                HeatMapSegment::Blocks,
                bounds,
                Quad {
                    bounds: block,
                    corner_radius,
                    paint: QuadPaint::Solid {
                        fill: self.colors.tile(tile.direction),
                        border: Some(Border {
                            width: TILE_BORDER_WIDTH,
                            color: self.colors.border,
                        }),
                    },
                },
            );
            if self.hover == Some(index) {
                self.push_quad(
                    HeatMapSegment::Blocks,
                    bounds,
                    Quad {
                        bounds: block,
                        corner_radius,
                        paint: QuadPaint::Solid {
                            fill: self.colors.hover,
                            border: None,
                        },
                    },
                );
            }
        }

        for (index, (tile, tile_bounds)) in
            data.tiles.iter().zip(self.layout.tiles.iter()).enumerate()
        {
            let Some(block) = tile_block_bounds(*tile_bounds) else {
                continue;
            };
            let font_size = tile_font_size(block, bounds);
            let line_height = tile_line_height(font_size);
            let available_width = (block.size.width - TILE_TEXT_INSET * 2.0).max(px(0.0));
            if available_width <= px(0.0) || block.size.height <= px(0.0) {
                continue;
            }
            let style = label_style(font_size, line_height, self.colors.label(tile.direction));
            let origin = LogicalPoint::new(
                block.origin.x + TILE_TEXT_INSET,
                block.origin.y + TILE_TEXT_INSET,
            );
            let base_asset = self.text.content(self.app, &tile.base_asset_label, &style);
            self.push_content(HeatMapSegment::Labels(index), block, base_asset, origin);
            let notional = self.text.content(self.app, &tile.notional_label, &style);
            self.push_content(
                HeatMapSegment::Labels(index),
                block,
                notional,
                LogicalPoint::new(origin.x, origin.y + line_height),
            );
        }
    }

    fn canvas(&mut self, segment: HeatMapSegment, clip: LogicalRect) -> &mut Canvas {
        let slot = &mut self.segments[segment.index()];
        let slot = slot.get_or_insert_with(|| SegmentCanvas {
            rect: clip,
            canvas: Canvas::new(LogicalRect::from_origin_size(LogicalPoint::ZERO, clip.size)),
        });
        debug_assert_eq!(
            slot.rect, clip,
            "a map segment is drawn into one clip per frame"
        );
        &mut slot.canvas
    }

    fn push_quad(&mut self, segment: HeatMapSegment, clip: LogicalRect, quad: Quad) {
        let local = LogicalRect::new(
            quad.bounds.origin.x - clip.origin.x,
            quad.bounds.origin.y - clip.origin.y,
            quad.bounds.size.width,
            quad.bounds.size.height,
        );
        let quad = Quad {
            bounds: local,
            ..quad
        };
        self.canvas(segment, clip).push_quad(quad);
    }

    fn push_content(
        &mut self,
        segment: HeatMapSegment,
        clip: LogicalRect,
        content: TextContent,
        origin: LogicalPoint,
    ) -> bool {
        let local = LogicalPoint::new(origin.x - clip.origin.x, origin.y - clip.origin.y);
        self.canvas(segment, clip).push_text(content, local)
    }
}

fn tile_block_bounds(bounds: LogicalRect) -> Option<LogicalRect> {
    let block = LogicalRect::new(
        bounds.origin.x + TILE_GUTTER,
        bounds.origin.y + TILE_GUTTER,
        (bounds.size.width - TILE_GUTTER * 2.0).max(px(0.0)),
        (bounds.size.height - TILE_GUTTER * 2.0).max(px(0.0)),
    );
    has_positive_area(block).then_some(block)
}

fn tile_corner_radii(block: LogicalRect) -> [LogicalPx; 4] {
    let limit = block.size.width.min(block.size.height) / 2.0;
    [TILE_CORNER_RADIUS.min(limit); 4]
}

fn tile_font_size(block: LogicalRect, chart_bounds: LogicalRect) -> LogicalPx {
    let chart_area = bounds_area(chart_bounds);
    let area_ratio = if chart_area > 0.0 {
        bounds_area(block) / chart_area
    } else {
        0.0
    };
    font_size_for_area_ratio(area_ratio)
}

fn font_size_for_area_ratio(area_ratio: f32) -> LogicalPx {
    let ratio = if area_ratio.is_finite() {
        area_ratio.clamp(0.0, 1.0).sqrt()
    } else {
        0.0
    };
    TILE_MIN_FONT_SIZE + (TILE_MAX_FONT_SIZE - TILE_MIN_FONT_SIZE) * ratio
}

fn tile_line_height(font_size: LogicalPx) -> LogicalPx {
    font_size + TILE_LINE_HEIGHT_EXTRA
}

fn label_style(font_size: LogicalPx, line_height: LogicalPx, color: Color) -> TextStylePatch {
    let mut style = TextStylePatch::new(font_size);
    style.color = Some(color);
    style.line_height = Some(line_height / font_size);
    style.alignment = Some(TextAlign::Left);
    style
}

fn layout_tiles(
    items: &[LayoutItem],
    tile_count: usize,
    canvas_size: LogicalSize,
) -> Vec<LogicalRect> {
    let empty = LogicalRect::new(px(0.0), px(0.0), px(0.0), px(0.0));
    let mut result = vec![empty; tile_count];
    if items.is_empty() || !valid_size(canvas_size) {
        return result;
    }
    let total = items.iter().map(|item| item.weight).sum::<f64>();
    if !total.is_finite() || total <= 0.0 {
        return result;
    }

    layout_binary(
        items,
        total,
        LogicalRect::new(px(0.0), px(0.0), canvas_size.width, canvas_size.height),
        &mut result,
    );
    result
}

fn layout_binary(
    items: &[LayoutItem],
    total: f64,
    bounds: LogicalRect,
    result: &mut [LogicalRect],
) {
    let Some(first) = items.first() else {
        return;
    };
    if items.len() == 1 {
        if let Some(slot) = result.get_mut(first.index) {
            *slot = bounds;
        }
        return;
    }

    let (split, first_total) = balanced_split(items, total);
    if split == 0 || split >= items.len() || first_total <= 0.0 || first_total >= total {
        if let Some(slot) = result.get_mut(first.index) {
            *slot = bounds;
        }
        return;
    }
    let ratio = (first_total / total).clamp(0.0, 1.0) as f32;
    let (first_bounds, second_bounds) = if bounds.size.width >= bounds.size.height {
        let first_width = bounds.size.width * ratio;
        (
            LogicalRect::new(
                bounds.origin.x,
                bounds.origin.y,
                first_width,
                bounds.size.height,
            ),
            LogicalRect::new(
                bounds.origin.x + first_width,
                bounds.origin.y,
                bounds.size.width - first_width,
                bounds.size.height,
            ),
        )
    } else {
        let first_height = bounds.size.height * ratio;
        (
            LogicalRect::new(
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                first_height,
            ),
            LogicalRect::new(
                bounds.origin.x,
                bounds.origin.y + first_height,
                bounds.size.width,
                bounds.size.height - first_height,
            ),
        )
    };

    layout_binary(&items[..split], first_total, first_bounds, result);
    layout_binary(&items[split..], total - first_total, second_bounds, result);
}

fn balanced_split(items: &[LayoutItem], total: f64) -> (usize, f64) {
    let target = total / 2.0;
    let mut prefix = 0.0;
    let mut best_split = 1;
    let mut best_total = items.first().map_or(0.0, |item| item.weight);
    let mut best_distance = (best_total - target).abs();

    for split in 1..items.len() {
        prefix += items[split - 1].weight;
        let distance = (prefix - target).abs();
        if distance < best_distance {
            best_split = split;
            best_total = prefix;
            best_distance = distance;
        }
    }
    (best_split, best_total)
}

fn valid_size(value: LogicalSize) -> bool {
    value.width.is_finite()
        && value.height.is_finite()
        && value.width > px(0.0)
        && value.height > px(0.0)
}

fn has_positive_area(bounds: LogicalRect) -> bool {
    bounds.is_finite() && valid_size(bounds.size)
}

fn bounds_area(bounds: LogicalRect) -> f32 {
    if !has_positive_area(bounds) {
        return 0.0;
    }
    bounds.size.area()
}

fn contains_half_open(bounds: LogicalRect, position: LogicalPoint) -> bool {
    has_positive_area(bounds)
        && position.x >= bounds.origin.x
        && position.x < bounds.origin.x + bounds.size.width
        && position.y >= bounds.origin.y
        && position.y < bounds.origin.y + bounds.size.height
}

#[cfg(test)]
mod tests {
    use market_participants_model::decimal::Quantity;
    use ui_core::{
        math::{DevicePixelRatio, LogicalPoint},
        node::builder::NodeBuilder,
        paint::primitive::Primitive,
        test_support::record::PrimitiveKind,
    };
    use ui_kit::theme::appearance::Appearance;
    use widget::test_support::WidgetTestApp;

    use super::*;

    const WIDTH: f32 = 480.0;
    const HEIGHT: f32 = 320.0;

    fn entry(base: &str, volume: u64, label: &str) -> HeatMapEntry {
        HeatMapEntry {
            instrument: market_participants_connector::catalog::test_support::spot_token(
                "fixture", base, "USDT",
            ),
            base_asset_label: SmolStr::new(base),
            notional_asset: market_participants_connector::catalog::test_support::token(
                "fixture", "USDT",
            ),
            notional: Quantity::from(volume),
            notional_label: SmolStr::new(label),
            direction: PriceDirection::Up,
        }
    }

    fn entries(bases: &[&str]) -> Arc<[HeatMapEntry]> {
        Arc::from(
            bases
                .iter()
                .map(|base| entry(base, 1, "1"))
                .collect::<Vec<_>>(),
        )
    }

    fn prepared(entries: Arc<[HeatMapEntry]>) -> PreparedHeatMap {
        PreparedHeatMap::new(entries)
    }

    fn area(bounds: LogicalRect) -> f32 {
        bounds.size.width.value() * bounds.size.height.value()
    }

    fn overlap_area(left: LogicalRect, right: LogicalRect) -> f32 {
        let width = (left.origin.x + left.size.width).min(right.origin.x + right.size.width)
            - left.origin.x.max(right.origin.x);
        let height = (left.origin.y + left.size.height).min(right.origin.y + right.size.height)
            - left.origin.y.max(right.origin.y);
        width.max(px(0.0)).value() * height.max(px(0.0)).value()
    }

    fn assert_geometry_is_safe(rectangles: &[LogicalRect], canvas: ui_core::math::LogicalSize) {
        for rectangle in rectangles.iter().copied() {
            assert!(rectangle.origin.x.is_finite());
            assert!(rectangle.origin.y.is_finite());
            assert!(rectangle.size.width.is_finite());
            assert!(rectangle.size.height.is_finite());
            assert!(rectangle.origin.x >= px(0.0));
            assert!(rectangle.origin.y >= px(0.0));
            assert!(rectangle.origin.x + rectangle.size.width <= canvas.width);
            assert!(rectangle.origin.y + rectangle.size.height <= canvas.height);
        }
        for (index, left) in rectangles.iter().copied().enumerate() {
            for right in rectangles.iter().copied().skip(index + 1) {
                assert!(overlap_area(left, right) <= f32::EPSILON);
            }
        }
    }

    struct ChartHarness {
        app: WidgetTestApp,
        chart: VolumeHeatMapChart,
        page: NodeId,
    }

    impl ChartHarness {
        fn sync(&mut self) -> bool {
            let Self { app, chart, .. } = self;
            app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs")
        }

        fn canvases(&self) -> Vec<Arc<Canvas>> {
            HeatMapSegment::all()
                .filter_map(|segment| self.chart.segment_node(segment))
                .filter_map(|node| self.app.canvas_handle(node))
                .collect()
        }

        fn kept_canvases(&self, before: &[Arc<Canvas>]) -> bool {
            let after = self.canvases();
            before.len() == after.len()
                && before
                    .iter()
                    .zip(&after)
                    .all(|(before, after)| Arc::ptr_eq(before, after))
        }

        fn release(&mut self) {
            let Self { app, chart, .. } = self;
            app.with_cx(|cx| chart.release(cx));
        }

        fn change_appearance(&mut self, appearance: Appearance) {
            let theme = self.app.services().theme.clone();
            theme.set_appearance(self.app.app_mut(), appearance);
        }

        fn resize(&mut self, width: f32, height: f32) {
            let Self { app, page, .. } = self;
            let style = StyleBuilder::new()
                .width(px(width))
                .height(px(height))
                .flex_col()
                .build();
            app.with_cx(|cx| cx.tree_mut().set_style(*page, style))
                .expect("the page restyles");
            app.drain();
        }
    }

    fn harness_in(width: f32, height: f32, entries: Arc<[HeatMapEntry]>) -> ChartHarness {
        let mut app = WidgetTestApp::new();
        let page = page(&mut app, width, height);
        let mut chart = app.with_cx(|_| VolumeHeatMapChart::new());
        chart.set_entries(entries);
        app.with_cx(|cx| chart.build(cx, page))
            .expect("the chart builds");
        app.drain();
        let mut harness = ChartHarness { app, chart, page };
        harness.sync();
        harness
    }

    fn harness() -> ChartHarness {
        harness_in(WIDTH, HEIGHT, entries(&["BTC", "ETH", "SOL"]))
    }

    fn page(app: &mut WidgetTestApp, width: f32, height: f32) -> NodeId {
        app.with_cx(|cx| {
            let root = cx.tree().root();
            NodeBuilder::boxed()
                .id("TEST_VOLUME_HEATMAP_PAGE")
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

    fn primitives(harness: &ChartHarness) -> Vec<Primitive> {
        harness
            .canvases()
            .iter()
            .flat_map(|canvas| canvas.primitives().iter().cloned())
            .collect()
    }

    fn glyph_runs(harness: &ChartHarness) -> usize {
        HeatMapSegment::all()
            .filter_map(|segment| harness.chart.segment_node(segment))
            .flat_map(|node| harness.app.canvas_primitives(node))
            .filter(|primitive| primitive.kind == PrimitiveKind::GlyphRun)
            .count()
    }

    fn quads(harness: &ChartHarness) -> Vec<Quad> {
        primitives(harness)
            .into_iter()
            .filter_map(|primitive| match primitive {
                Primitive::Quad(quad) => Some(quad),
                _ => None,
            })
            .collect()
    }

    fn middle_of(harness: &ChartHarness, index: usize) -> LogicalPoint {
        let tile = harness.chart.tile_bounds()[index];
        LogicalPoint::new(
            tile.origin.x + tile.size.width / 2.0,
            tile.origin.y + tile.size.height / 2.0,
        )
    }

    #[test]
    fn a_hover_should_be_a_wash_rather_than_a_colour_of_its_own() {
        let theme = Theme::of(Appearance::Light);
        let colors = ChartColors::resolve(&theme);
        let veil = ui_core::paint::color::ColorResolver.resolve(colors.hover);
        assert!(
            !veil.is_transparent(),
            "a hover is a wash laid over the tile, so it has an alpha"
        );
        assert!(
            !veil.is_opaque(),
            "and it is not opaque: the tile keeps the colour of its direction under it"
        );
    }

    #[test]
    fn binary_layout_should_be_contained_non_overlapping_and_area_weighted() {
        let entries: Arc<[HeatMapEntry]> = Arc::from([
            entry("BTC", 6, "6"),
            entry("ETH", 3, "3"),
            entry("SOL", 1, "1"),
        ]);
        let data = prepared(entries);
        let canvas = ui_core::math::LogicalSize::new(px(300.0), px(200.0));

        let rectangles = layout_tiles(&data.layout_items, data.tiles.len(), canvas);

        assert_geometry_is_safe(&rectangles, canvas);
        let total_area = rectangles.iter().copied().map(area).sum::<f32>();
        assert!(
            (total_area
                - area(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    canvas.width,
                    canvas.height
                )))
            .abs()
                < 0.1
        );
        assert!((area(rectangles[0]) / total_area - 0.6).abs() < 0.001);
        assert!((area(rectangles[1]) / total_area - 0.3).abs() < 0.001);
        assert!((area(rectangles[2]) / total_area - 0.1).abs() < 0.001);
    }

    #[test]
    fn background_layer_should_remain_non_overlapping_at_tile_capacity() {
        let items = (0..TILE_LIMIT)
            .map(|index| LayoutItem {
                index,
                weight: (TILE_LIMIT - index) as f64,
            })
            .collect::<Vec<_>>();
        let canvas = ui_core::math::LogicalSize::new(px(853.0), px(479.0));

        let rectangles = layout_tiles(&items, items.len(), canvas);

        assert_geometry_is_safe(&rectangles, canvas);
    }

    #[test]
    fn a_tile_should_be_drawn_inset_by_the_gutter_on_every_side() {
        let tile = LogicalRect::new(px(10.0), px(20.0), px(100.0), px(60.0));

        let block = tile_block_bounds(tile).expect("a tile this size keeps a block");

        assert_eq!(
            block,
            LogicalRect::new(px(11.0), px(21.0), px(98.0), px(58.0))
        );
        assert_eq!(
            block.origin,
            LogicalPoint::new(tile.origin.x + TILE_GUTTER, tile.origin.y + TILE_GUTTER),
            "the block is what the labels and the outline are laid out in"
        );
    }

    #[test]
    fn two_neighbours_should_part_by_two_gutters() {
        let entries: Arc<[HeatMapEntry]> = Arc::from([entry("BTC", 1, "1"), entry("ETH", 1, "1")]);
        let data = prepared(entries);
        let canvas = ui_core::math::LogicalSize::new(px(200.0), px(100.0));

        let rectangles = layout_tiles(&data.layout_items, data.tiles.len(), canvas);
        let left = tile_block_bounds(rectangles[0]).expect("the fixture lays both tiles out");
        let right = tile_block_bounds(rectangles[1]).expect("the fixture lays both tiles out");

        assert_eq!(
            right.origin.x - (left.origin.x + left.size.width),
            TILE_GUTTER * 2.0
        );
    }

    #[test]
    fn a_tile_the_gutter_would_eat_should_not_be_drawn() {
        let laid_out = LogicalRect::new(px(4.0), px(4.0), px(40.0), px(2.0));
        let not_laid_out = LogicalRect::new(px(0.0), px(0.0), px(0.0), px(0.0));

        assert!(tile_block_bounds(laid_out).is_none());
        assert!(tile_block_bounds(not_laid_out).is_none());
    }

    #[test]
    fn a_tile_corner_should_be_rounded_to_rounded_sm_and_never_past_half_the_tile() {
        assert_eq!(
            TILE_CORNER_RADIUS,
            px(4.0),
            "the framework's rounded_sm is a quarter of the sixteen pixel rem"
        );
        assert_eq!(TILE_GUTTER, px(1.0));

        assert_eq!(
            tile_corner_radii(LogicalRect::new(px(0.0), px(0.0), px(120.0), px(60.0))),
            [TILE_CORNER_RADIUS; 4]
        );
        assert_eq!(
            tile_corner_radii(LogicalRect::new(px(0.0), px(0.0), px(6.0), px(240.0))),
            [px(3.0); 4],
            "a block narrower than its radius is a pill rather than a shape with broken corners"
        );
    }

    #[test]
    fn binary_layout_should_fill_the_canvas_for_one_positive_entry() {
        let data = prepared(entries(&["BTC"]));
        let canvas = ui_core::math::LogicalSize::new(px(123.0), px(57.0));

        let rectangles = layout_tiles(&data.layout_items, data.tiles.len(), canvas);

        assert_eq!(
            rectangles[0],
            LogicalRect::new(px(0.0), px(0.0), px(123.0), px(57.0))
        );
    }

    #[test]
    fn binary_layout_should_ignore_zero_weight_without_dividing_by_zero() {
        let entries: Arc<[HeatMapEntry]> =
            Arc::from([entry("BTC", 10, "10"), entry("ZERO", 0, "0")]);
        let data = prepared(entries);
        let canvas = ui_core::math::LogicalSize::new(px(100.0), px(80.0));

        let rectangles = layout_tiles(&data.layout_items, data.tiles.len(), canvas);

        assert_eq!(
            rectangles[0],
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(80.0))
        );
        assert!(!has_positive_area(rectangles[1]));
    }

    #[test]
    fn binary_layout_should_return_zero_rectangles_for_all_zero_or_invalid_size() {
        let entries: Arc<[HeatMapEntry]> = Arc::from([entry("BTC", 0, "0"), entry("ETH", 0, "0")]);
        let data = prepared(entries);

        let zero = layout_tiles(
            &data.layout_items,
            data.tiles.len(),
            ui_core::math::LogicalSize::new(px(100.0), px(80.0)),
        );
        let invalid = layout_tiles(
            &[LayoutItem {
                index: 0,
                weight: 1.0,
            }],
            1,
            ui_core::math::LogicalSize::new(px(f32::NAN), px(f32::INFINITY)),
        );

        assert!(zero.iter().all(|bounds| !has_positive_area(*bounds)));
        assert!(invalid.iter().all(|bounds| !has_positive_area(*bounds)));
    }

    #[test]
    fn hit_test_should_use_half_open_edges_and_never_hit_zero_area() {
        let entries: Arc<[HeatMapEntry]> = Arc::from([
            entry("BTC", 1, "1"),
            entry("ETH", 1, "1"),
            entry("ZERO", 0, "0"),
        ]);
        let data = prepared(entries);
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(100.0), px(50.0));
        let canvas = ui_core::math::LogicalSize::new(px(100.0), px(50.0));
        let tiles = layout_tiles(&data.layout_items, data.tiles.len(), canvas);
        let layout = Layout {
            bounds,
            revision: 0,
            tiles: tiles.into_boxed_slice(),
        };
        let first = layout.tiles[0];

        assert_eq!(
            layout.tiles.iter().position(|tile| contains_half_open(
                *tile,
                LogicalPoint::new(first.origin.x + 1.0, first.origin.y + 1.0)
            )),
            Some(0)
        );
        assert!(
            !contains_half_open(
                first,
                LogicalPoint::new(first.origin.x + first.size.width, first.origin.y + 1.0)
            ),
            "the right edge belongs to the tile after it"
        );
        assert_eq!(
            layout.tiles.iter().position(|tile| contains_half_open(
                *tile,
                LogicalPoint::new(px(f32::NAN), px(20.0))
            )),
            None
        );
        assert!(!has_positive_area(layout.tiles[2]));
    }

    #[test]
    fn prepared_heatmap_should_cache_display_labels_without_reformatting() {
        let entries: Arc<[HeatMapEntry]> = Arc::from([entry("BTC", 1_250_000, "1.25M")]);

        let data = prepared(entries);

        assert_eq!(data.tiles[0].base_asset_label.as_str(), "BTC");
        assert_eq!(data.tiles[0].notional_label.as_str(), "1.25M");
        assert!(data.layout_items[0].weight.is_finite());
    }

    #[test]
    fn text_cache_should_keep_a_bounded_lru_window() {
        let mut app = WidgetTestApp::new();
        let mut cache = ChartTextCache::new();
        let style = label_style(px(12.0), px(15.0), Color::WHITE);
        for index in 0..TEXT_CACHE_CAPACITY {
            cache.content(app.app_mut(), &format!("label-{index}"), &style);
        }
        assert_eq!(cache.entries.len(), TEXT_CACHE_CAPACITY);
        cache.content(app.app_mut(), "new-label", &style);

        assert_eq!(cache.entries.len(), TEXT_CACHE_CAPACITY);
        assert!(
            !cache
                .entries
                .iter()
                .any(|line| line.text == SmolStr::new_static("label-0")),
            "the least recently used label is the one dropped"
        );
        assert!(
            cache
                .entries
                .iter()
                .any(|line| line.text == SmolStr::new_static("new-label"))
        );
    }

    #[test]
    fn text_cache_should_keep_distinct_entries_for_style_colour_and_size_changes() {
        let mut app = WidgetTestApp::new();
        let mut cache = ChartTextCache::new();
        let style = label_style(px(12.0), px(15.0), Color::WHITE);
        let alternate_color = label_style(px(12.0), px(15.0), Color::BLACK);
        let alternate_size = label_style(px(13.0), px(16.25), Color::WHITE);

        let first = cache.content(app.app_mut(), "BTC", &style);
        let same = cache.content(app.app_mut(), "BTC", &style);
        assert_eq!(first, same, "the same line is one cache entry");
        assert_eq!(cache.entries.len(), 1);

        let recoloured = cache.content(app.app_mut(), "BTC", &alternate_color);
        assert_ne!(first, recoloured);
        let resized = cache.content(app.app_mut(), "BTC", &alternate_size);
        assert_ne!(first, resized);
        assert_eq!(cache.entries.len(), 3);
    }

    #[test]
    fn text_cache_should_cache_the_width_the_engine_measures() {
        let mut app = WidgetTestApp::new();
        let mut cache = ChartTextCache::new();
        let style = label_style(px(12.0), px(15.0), Color::WHITE);

        let cached = cache.width(app.app_mut(), "1.25M", &style);
        let measured = app
            .app_mut()
            .measure_text(&TextContent::new("1.25M", style.clone()), None)
            .width;

        assert_eq!(cached, measured);
    }

    #[test]
    fn set_entries_should_reuse_prepared_data_for_the_same_arc() {
        let entries = entries(&["BTC"]);
        let mut chart = VolumeHeatMapChart::new();
        chart.set_entries(Arc::clone(&entries));

        assert!(!chart.set_entries(Arc::clone(&entries)));
        assert!(Arc::ptr_eq(&chart.data.entries, &entries));
    }

    #[test]
    fn set_entries_should_drop_a_hover_into_the_map_it_replaced() {
        let mut chart = VolumeHeatMapChart::new();
        chart.set_entries(entries(&["BTC"]));
        chart.hover = Some(0);

        assert!(chart.set_entries(entries(&["ETH"])));

        assert_eq!(chart.hovered(), None);
    }

    #[test]
    fn a_hovered_tile_should_be_told_apart_from_a_resting_one() {
        let mut harness = harness();
        let before = quads(&harness).len();
        let position = middle_of(&harness, 1);

        assert!(
            harness.chart.point_at(position),
            "the pointer moved onto a tile"
        );
        assert!(harness.sync(), "and the frame it asked for is a change");
        assert_eq!(harness.chart.hovered(), Some(1));

        let after = quads(&harness);
        assert_eq!(
            after.len(),
            before + 1,
            "a hover is one wash laid over the block it is on"
        );
        let veil = ChartColors::resolve(&Theme::of(Appearance::Light)).hover;
        assert_eq!(
            after
                .iter()
                .filter(|quad| matches!(&quad.paint, QuadPaint::Solid { fill, border: None } if *fill == veil))
                .count(),
            1,
            "the wash is the theme's own hover veil"
        );
    }

    #[test]
    fn a_pointer_move_inside_one_tile_should_not_be_a_change() {
        let mut harness = harness();
        let tile = harness.chart.tile_bounds()[0];
        let left = LogicalPoint::new(tile.origin.x + 2.0, tile.origin.y + 2.0);
        let right = LogicalPoint::new(tile.origin.x + 3.0, tile.origin.y + 3.0);

        assert!(harness.chart.point_at(left));
        assert!(!harness.chart.point_at(right), "one tile is one drawing");
        assert_eq!(harness.chart.hovered(), Some(0));
    }

    #[test]
    fn a_pointer_outside_the_map_should_hover_nothing() {
        let mut harness = harness();
        assert!(harness.chart.point_at(middle_of(&harness, 0)));
        assert_eq!(harness.chart.hovered(), Some(0));
        assert!(harness.sync(), "the hover is a frame");
        assert_eq!(
            quads(&harness).len(),
            4,
            "the wash is drawn over the hovered tile"
        );

        assert!(
            harness
                .chart
                .point_at(LogicalPoint::new(px(-4.0), px(-4.0))),
            "leaving the map is a change of the tile under the pointer"
        );
        assert_eq!(harness.chart.hovered(), None);
        assert!(harness.sync());
        assert_eq!(quads(&harness).len(), 3, "one quad per tile and no wash");
    }

    #[test]
    fn a_resize_should_leave_nothing_hovered() {
        let mut harness = harness();
        assert!(harness.chart.point_at(middle_of(&harness, 2)));
        assert!(harness.sync());
        assert_eq!(harness.chart.hovered(), Some(2));
        let tiles_before = harness.chart.tile_bounds();

        harness.resize(WIDTH + 64.0, HEIGHT + 64.0);

        assert!(harness.sync(), "a new box is a new drawing");
        assert_eq!(
            harness.chart.hovered(),
            None,
            "a pointer that described the geometry just replaced is dropped"
        );
        assert_ne!(
            harness.chart.tile_bounds(),
            tiles_before,
            "the geometry really is the new one"
        );
    }

    #[test]
    fn a_steady_canvas_should_be_kept() {
        let mut harness = harness();
        let drawn = harness.canvases();
        assert!(!harness.sync(), "a steady frame paints nothing");
        assert!(!harness.sync(), "and keeps on painting nothing");
        assert!(
            harness.kept_canvases(&drawn),
            "a steady frame keeps the canvases it is drawn from"
        );
    }

    #[test]
    fn a_dark_appearance_should_repaint_the_map() {
        let mut harness = harness();
        let light = harness.canvases();
        assert_eq!(
            quads(&harness)[0].paint,
            QuadPaint::Solid {
                fill: ChartColors::resolve(&Theme::of(Appearance::Light)).tile(PriceDirection::Up),
                border: Some(Border {
                    width: TILE_BORDER_WIDTH,
                    color: ChartColors::resolve(&Theme::of(Appearance::Light)).border,
                }),
            }
        );

        harness.change_appearance(Appearance::Dark);

        assert!(
            harness.sync(),
            "another appearance is a change the pane has to draw"
        );
        assert!(
            !harness.kept_canvases(&light),
            "the redraw prepared canvases of its own"
        );
        assert_eq!(
            quads(&harness)[0].paint,
            QuadPaint::Solid {
                fill: ChartColors::resolve(&Theme::of(Appearance::Dark)).tile(PriceDirection::Up),
                border: Some(Border {
                    width: TILE_BORDER_WIDTH,
                    color: ChartColors::resolve(&Theme::of(Appearance::Dark)).border,
                }),
            },
            "the dark appearance repaints the blocks in the dark roles"
        );
    }

    #[test]
    fn a_tile_should_be_painted_as_one_inset_rounded_quad() {
        let harness = harness();
        let tiles = harness.chart.tile_bounds();
        assert_eq!(tiles.len(), 3, "the fixture builds three tiles");
        let quads = quads(&harness);
        assert_eq!(
            quads.len(),
            tiles.len(),
            "the map is one quad per tile and nothing else"
        );
        let colors = ChartColors::resolve(&Theme::of(Appearance::Light));

        for (tile, quad) in tiles.iter().zip(&quads) {
            let block = tile_block_bounds(*tile).expect("a tile this size keeps a block");
            assert_eq!(quad.bounds, block, "a tile is drawn inside its gutter");
            assert_eq!(quad.corner_radius, [TILE_CORNER_RADIUS; 4]);
            assert_eq!(
                quad.paint,
                QuadPaint::Solid {
                    fill: colors.tile(PriceDirection::Up),
                    border: Some(Border {
                        width: TILE_BORDER_WIDTH,
                        color: colors.border,
                    }),
                }
            );
        }
    }

    #[test]
    fn a_tile_label_should_be_clipped_to_its_block() {
        let mut harness = harness();
        harness.app.drain();
        let tiles = harness.chart.tile_bounds();
        assert_eq!(tiles.len(), 3, "the fixture builds three tiles");
        for (index, tile) in tiles.iter().enumerate() {
            let block = tile_block_bounds(*tile).expect("a tile this size keeps a block");
            let container = harness
                .chart
                .segment_container(HeatMapSegment::Labels(index))
                .expect("the chart built the tile's label segment");
            assert_eq!(
                harness
                    .app
                    .tree()
                    .get(container)
                    .expect("the label container is mounted")
                    .layout()
                    .bounds,
                block,
                "tile {index}'s labels are clipped to its block"
            );
            assert_eq!(
                harness.chart.segment_rect(HeatMapSegment::Labels(index)),
                Some(block),
                "the label segment records the clip it is drawn under"
            );
            let canvas = harness
                .app
                .canvas_handle(
                    harness
                        .chart
                        .segment_node(HeatMapSegment::Labels(index))
                        .expect("the label segment holds a canvas"),
                )
                .expect("the label canvas is mounted");
            assert_eq!(
                canvas.bounds(),
                LogicalRect::from_origin_size(LogicalPoint::ZERO, block.size),
                "the label canvas is as large as the block it is clipped to"
            );
        }
    }

    #[test]
    fn every_map_segment_should_have_its_own_slot() {
        let indices: Vec<usize> = HeatMapSegment::all().map(HeatMapSegment::index).collect();
        assert_eq!(indices, (0..SEGMENT_COUNT).collect::<Vec<_>>());
    }

    #[test]
    fn a_hover_should_not_rebuild_the_label_cache() {
        let mut harness = harness_in(WIDTH, HEIGHT, entries(&["BTC"]));
        harness.app.drain();
        let labels = harness.chart.text.entries.len();
        assert_eq!(labels, 2, "one tile has two labels");
        let glyphs = glyph_runs(&harness);
        assert_eq!(glyphs, 2, "both labels reach the frame");

        assert!(harness.chart.point_at(middle_of(&harness, 0)));
        assert!(harness.sync());
        harness.app.drain();

        assert_eq!(harness.chart.text.entries.len(), labels);
        assert_eq!(
            glyph_runs(&harness),
            glyphs,
            "the hover redraw kept both labels"
        );
    }

    #[test]
    fn a_chart_should_keep_its_canvas_when_the_engine_text_atlas_changes() {
        let mut harness = harness();
        harness.app.drain();
        let canvases = harness.canvases();
        assert!(glyph_runs(&harness) > 0, "the map labels its tiles");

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
            harness.kept_canvases(&canvases),
            "the logical canvases survive an atlas change unchanged"
        );
        assert!(
            glyph_runs(&harness) > 0,
            "the engine re-resolved the labels into glyph runs"
        );
    }

    #[test]
    fn a_smaller_map_should_repaint_once_after_the_cache_filled() {
        let big_map: Arc<[HeatMapEntry]> = Arc::from(
            (0..TILE_LIMIT)
                .map(|index| entry(&format!("ASSET{index}"), 1, &format!("{index}")))
                .collect::<Vec<_>>(),
        );
        let mut harness = harness_in(WIDTH, HEIGHT, big_map);
        assert_eq!(
            harness.chart.text.entries.len(),
            TEXT_CACHE_CAPACITY,
            "the first map fills the cache with lines of its own"
        );

        harness.chart.set_entries(entries(&["BTC"]));
        assert!(harness.sync(), "the smaller map is a frame");

        let kept = harness.canvases();
        assert!(!harness.sync(), "the smaller map settles at once");
        assert!(
            harness.kept_canvases(&kept),
            "so the steady frame keeps the canvases it is drawn from"
        );
    }

    #[test]
    fn preparing_and_releasing_should_leave_the_geometry_store_alone() {
        let mut harness = harness();
        let baseline = harness.app.app().geometry().len();
        for _ in 0..3 {
            harness.sync();
            harness.chart.set_entries(entries(&["BTC", "ETH"]));
        }
        harness.sync();
        assert_eq!(
            harness.app.app().geometry().len(),
            baseline,
            "the map draws quads, not registered meshes"
        );

        harness.release();
        assert_eq!(
            harness.app.app().geometry().len(),
            baseline,
            "and releasing it leaves nothing behind"
        );
    }

    #[test]
    fn a_chart_should_not_draw_before_it_is_laid_out() {
        let mut app = WidgetTestApp::new();
        let mut chart = app.with_cx(|_| VolumeHeatMapChart::new());
        chart.set_entries(entries(&["BTC"]));
        let root = app.with_cx(|cx| cx.tree().root());
        app.with_cx(|cx| chart.build(cx, root))
            .expect("the chart builds");

        assert!(
            !app.with_cx(|cx| chart.sync(cx)).expect("the chart syncs"),
            "a chart that was not laid out draws nothing"
        );
    }

    #[test]
    fn an_empty_map_should_draw_nothing() {
        let harness = harness_in(WIDTH, HEIGHT, Arc::from([]));
        assert!(harness.chart.is_empty());
        assert_eq!(
            primitives(&harness).len(),
            0,
            "an empty map draws no primitive and no plate"
        );
        assert!(
            harness.canvases().iter().all(|canvas| canvas.is_empty()),
            "and every segment canvas stays empty"
        );
    }

    fn golden_path(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(ui_core::test_support::snapshot::device_dir())
            .join(name)
    }

    fn golden_image(harness: &ChartHarness, size: (u32, u32), scale: f32) -> Vec<u8> {
        let window = harness.app.window();
        let target = harness
            .app
            .app()
            .window(window)
            .expect("the harness window exists");
        let scale = DevicePixelRatio::new(scale).expect("the golden DPR is a legal ratio");
        ui_core::test_support::pixels::render_offscreen(harness.app.app(), target, size, scale, &[])
            .expect("the offscreen renderer draws the map")
            .rgba8
    }

    fn golden(name: &str, drawn: &[u8]) {
        let path = golden_path(name);
        if std::env::var("KYTRIX_CAPTURE_GOLDEN").is_ok() {
            std::fs::create_dir_all(path.parent().expect("the golden path has a directory"))
                .expect("the golden directory is writable");
            std::fs::write(&path, drawn).expect("the golden file is writable");
        }
        let expected = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "{name}: no golden for device `{}` at {}: {error} (capture it with KYTRIX_CAPTURE_GOLDEN=1 on that device)",
                ui_core::test_support::snapshot::device_dir(),
                path.display()
            )
        });
        assert_eq!(
            drawn.len(),
            expected.len(),
            "{name}: the golden size must match the readback"
        );
        let differing = drawn
            .iter()
            .zip(&expected)
            .filter(|(drawn, reference)| drawn != reference)
            .count();
        eprintln!(
            "{name}: compared {} bytes, differing {differing}",
            expected.len()
        );
        assert_eq!(
            differing, 0,
            "{name}: the map pixels differ from the reference implementation"
        );
    }

    #[test]
    fn map_pixels_match_the_reference() {
        let mut plain = harness();
        plain.app.drain();
        golden(
            "volume_heatmap_480x320_dpr1.rgba",
            &golden_image(&plain, (480, 320), 1.0),
        );

        let mut hovered = harness();
        assert!(hovered.chart.point_at(middle_of(&hovered, 1)));
        assert!(hovered.sync());
        hovered.app.drain();
        golden(
            "volume_heatmap_480x320_dpr1_hover.rgba",
            &golden_image(&hovered, (480, 320), 1.0),
        );

        let capped_entries: Arc<[HeatMapEntry]> = Arc::from(
            (0..TILE_LIMIT)
                .map(|index| {
                    let volume = u64::try_from(TILE_LIMIT - index).expect("the volume fits u64");
                    entry(
                        &format!("ASSET{index}"),
                        volume,
                        &format!("{}", volume.saturating_mul(1_000)),
                    )
                })
                .collect::<Vec<_>>(),
        );
        let mut capped = harness_in(320.0, 200.0, capped_entries);
        capped.app.drain();
        golden(
            "volume_heatmap_320x200_dpr1_capped.rgba",
            &golden_image(&capped, (320, 200), 1.0),
        );
    }
}
