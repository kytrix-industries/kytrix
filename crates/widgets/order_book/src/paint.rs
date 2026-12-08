use std::{cell::RefCell, rc::Rc, sync::Arc};

use ui_core::{
    a11y::A11yOverride,
    error::EngineError,
    interaction::AnimationHandle,
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, signal::Signal, tree::HitFocusSkip},
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Quad, QuadPaint},
        style::StylePatch,
        style_builder::StyleBuilder,
    },
};
use ui_kit::theme::{handle::ThemeHandle, role::Role};
use widget::cx::WidgetCx;

use super::{
    model::{GroupedBook, GroupedLevel, WINDOW_SIZES, interpolated_ratio},
    motion::{depth_progress, depth_settle_duration},
};

pub(super) const ROW_GAP: LogicalPx = px(1.0);

pub(super) const ROW_TEXT_PADDING: LogicalPx = px(4.0);

pub(super) fn row_extent(font_size: LogicalPx) -> LogicalPx {
    font_size + ROW_TEXT_PADDING
}

pub(super) fn row_stride(font_size: LogicalPx) -> LogicalPx {
    row_extent(font_size) + ROW_GAP
}

pub(super) const ASK_BARS_SELECTOR: &str = "TEST_ORDER_BOOK_ASK_BARS";
pub(super) const BID_BARS_SELECTOR: &str = "TEST_ORDER_BOOK_BID_BARS";
pub(super) const IMBALANCE_SELECTOR: &str = "TEST_ORDER_BOOK_IMBALANCE";

pub(super) fn drawable_rows(bounds: LogicalRect, font_size: LogicalPx) -> usize {
    let stride = row_stride(font_size);
    let rows = ((bounds.size.height + ROW_GAP) / stride).floor();
    (rows.max(1.0) as usize).min(WINDOW_SIZES[WINDOW_SIZES.len() - 1])
}

pub(super) fn row_bounds(
    bounds: LogicalRect,
    index: usize,
    font_size: LogicalPx,
    offset: LogicalPx,
    asks: bool,
) -> LogicalRect {
    let extent = row_extent(font_size);
    let top = if asks {
        bounds.size.height - extent - row_stride(font_size) * index as f32
    } else {
        row_stride(font_size) * index as f32
    };
    LogicalRect::new(
        bounds.origin.x,
        bounds.origin.y + top - offset,
        bounds.size.width,
        extent,
    )
}

pub(super) fn bar_bounds(row: LogicalRect, ratio: f32) -> LogicalRect {
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_width = row.size.width * ratio;
    LogicalRect::new(
        row.origin.x + row.size.width - bar_width,
        row.origin.y,
        bar_width,
        row.size.height,
    )
}

pub(super) fn bars_canvas(
    size: LogicalSize,
    levels: &[GroupedLevel],
    progress: f32,
    font_size: LogicalPx,
    offset: LogicalPx,
    color: Color,
    asks: bool,
) -> Canvas {
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let mut canvas = Canvas::new(bounds);
    for (index, level) in levels.iter().enumerate() {
        let row = row_bounds(bounds, index, font_size, offset, asks);
        let ratio = interpolated_ratio(level.previous_ratio, level.current_ratio, progress);
        let bar = bar_bounds(row, ratio);
        if bar.size.width <= px(0.0) {
            continue;
        }
        canvas.push_quad(Quad {
            bounds: bar,
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: color,
                border: None,
            },
        });
    }
    canvas
}

pub(super) fn imbalance_canvas(
    size: LogicalSize,
    ask_ratio: f32,
    ask_color: Color,
    bid_color: Color,
) -> Canvas {
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let mut canvas = Canvas::new(bounds);
    let ask_ratio = if ask_ratio.is_finite() {
        ask_ratio.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let ask_width = bounds.size.width * ask_ratio;
    if ask_width > px(0.0) {
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(
                bounds.origin.x,
                bounds.origin.y,
                ask_width,
                bounds.size.height,
            ),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: ask_color,
                border: None,
            },
        });
    }
    if bounds.size.width - ask_width > px(0.0) {
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(
                bounds.origin.x + ask_width,
                bounds.origin.y,
                bounds.size.width - ask_width,
                bounds.size.height,
            ),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: bid_color,
                border: None,
            },
        });
    }
    canvas
}

#[derive(Clone, Debug, Default)]
pub(super) struct DepthLevels {
    ask: Arc<[GroupedLevel]>,
    bid: Arc<[GroupedLevel]>,
    previous_imbalance: f32,
    current_imbalance: f32,
}

impl DepthLevels {
    pub(super) fn of(book: &GroupedBook) -> Self {
        Self {
            ask: book.asks.clone(),
            bid: book.bids.clone(),
            previous_imbalance: book.previous_imbalance,
            current_imbalance: book.current_imbalance,
        }
    }
}

impl PartialEq for DepthLevels {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.ask, &other.ask)
            && Arc::ptr_eq(&self.bid, &other.bid)
            && self.previous_imbalance == other.previous_imbalance
            && self.current_imbalance == other.current_imbalance
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct BarsScroll {
    pub ask_offset: LogicalPx,
    pub bid_offset: LogicalPx,
}

pub(super) struct DepthMotion {
    span: f32,
    handle: Option<AnimationHandle>,
}

impl DepthMotion {
    pub(super) fn new() -> Self {
        Self {
            span: 0.0,
            handle: None,
        }
    }

    pub(super) fn span(&self) -> f32 {
        self.span
    }

    pub(super) fn handle(&self) -> Option<AnimationHandle> {
        self.handle.clone()
    }

    pub(super) fn progress(&self) -> f32 {
        let value = self
            .handle
            .as_ref()
            .map_or(0.0, |handle| handle.value().clamp(0.0, 1.0));
        animated_progress(self.span, value)
    }

    pub(super) fn retarget(&mut self, span: f32) {
        self.span = span;
        self.handle = None;
    }

    pub(super) fn install(&mut self, handle: AnimationHandle) {
        self.handle = Some(handle);
    }

    pub(super) fn settle(&mut self) {
        self.span = 0.0;
        self.handle = None;
    }
}

fn animated_progress(span: f32, value: f32) -> f32 {
    let elapsed = depth_settle_duration(span).mul_f32(value.clamp(0.0, 1.0));
    depth_progress(elapsed, span)
}

#[derive(Clone)]
pub(super) struct DepthSources {
    pub levels: Signal<DepthLevels>,
    pub scroll: Signal<BarsScroll>,
    pub epoch: Signal<u64>,
    pub motion: Rc<RefCell<DepthMotion>>,
}

fn build_clip_container(cx: &mut WidgetCx<'_>, parent: NodeId) -> Result<NodeId, EngineError> {
    NodeBuilder::boxed()
        .style(
            StyleBuilder::new()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size_full()
                .overflow_hidden()
                .build(),
        )
        .hit_focus_skip(HitFocusSkip::Container)
        .a11y(A11yOverride {
            hidden: true,
            ..A11yOverride::default()
        })
        .build(cx.tree_mut(), parent)
}

pub(super) struct SideCanvas {
    canvas: Option<NodeId>,
}

impl SideCanvas {
    pub(super) const fn new() -> Self {
        Self { canvas: None }
    }

    pub(super) fn node(&self) -> Option<NodeId> {
        self.canvas
    }

    pub(super) fn build(
        &mut self,
        cx: &mut WidgetCx<'_>,
        parent: NodeId,
        selector: &'static str,
        theme: ThemeHandle,
        role: Role,
        asks: bool,
        font_size: LogicalPx,
        sources: &DepthSources,
    ) -> Result<(), EngineError> {
        let container = build_clip_container(cx, parent)?;
        let levels = sources.levels;
        let scroll = sources.scroll;
        let epoch = sources.epoch;
        let motion = Rc::clone(&sources.motion);
        let style_theme = theme.clone();
        let color_theme = theme;
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
            .id(selector)
            .style(StyleBuilder::new().size_full().build())
            .bind_style(move |read| {
                let _ = style_theme.appearance(read);
                StylePatch::default()
            })
            .bind_canvas(move |read| {
                let _epoch = *read.read(&epoch);
                let bounds = read.layout_bounds();
                let size = bounds.size;
                let scroll = *read.read(&scroll);
                let offset = if asks {
                    scroll.ask_offset
                } else {
                    scroll.bid_offset
                };
                if size.width <= px(0.0) || size.height <= px(0.0) {
                    return Canvas::new(LogicalRect::default());
                }
                let color = color_theme.role(read, role);
                let levels = read.read(&levels);
                let (span, handle) = {
                    let motion = motion.borrow();
                    (motion.span(), motion.handle())
                };
                let value = handle.map_or(0.0, |handle| read.read_animation(handle));
                let progress = animated_progress(span, value);
                let level_slice: &[GroupedLevel] = if asks { &levels.ask } else { &levels.bid };
                bars_canvas(size, level_slice, progress, font_size, offset, color, asks)
            })
            .build(cx.tree_mut(), container)?;
        self.canvas = Some(canvas);
        Ok(())
    }
}

pub(super) struct Imbalance {
    canvas: Option<NodeId>,
}

impl Imbalance {
    pub(super) const fn new() -> Self {
        Self { canvas: None }
    }

    pub(super) fn node(&self) -> Option<NodeId> {
        self.canvas
    }

    pub(super) fn build(
        &mut self,
        cx: &mut WidgetCx<'_>,
        parent: NodeId,
        theme: ThemeHandle,
        ask_role: Role,
        bid_role: Role,
        sources: &DepthSources,
    ) -> Result<(), EngineError> {
        let container = build_clip_container(cx, parent)?;
        let levels = sources.levels;
        let epoch = sources.epoch;
        let motion = Rc::clone(&sources.motion);
        let style_theme = theme.clone();
        let color_theme = theme;
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
            .id(IMBALANCE_SELECTOR)
            .style(StyleBuilder::new().size_full().build())
            .bind_style(move |read| {
                let _ = style_theme.appearance(read);
                StylePatch::default()
            })
            .bind_canvas(move |read| {
                let _epoch = *read.read(&epoch);
                let size = read.layout_bounds().size;
                if size.width <= px(0.0) || size.height <= px(0.0) {
                    return Canvas::new(LogicalRect::default());
                }
                let levels = read.read(&levels);
                let (span, handle) = {
                    let motion = motion.borrow();
                    (motion.span(), motion.handle())
                };
                let value = handle.map_or(0.0, |handle| read.read_animation(handle));
                let progress = animated_progress(span, value);
                let ask_color = color_theme.role(read, ask_role);
                let bid_color = color_theme.role(read, bid_role);
                let ask_ratio = interpolated_ratio(
                    levels.previous_imbalance,
                    levels.current_imbalance,
                    progress,
                );
                imbalance_canvas(size, ask_ratio, ask_color, bid_color)
            })
            .build(cx.tree_mut(), container)?;
        self.canvas = Some(canvas);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use market_participants_model::decimal::{Price, Quantity};
    use smol_str::SmolStr;
    use ui_core::paint::primitive::Primitive;

    use super::*;

    const FONT_SIZE: LogicalPx = px(12.0);

    fn level(ratio: f32) -> GroupedLevel {
        GroupedLevel {
            price: Price::from_str("100").expect("price should parse"),
            quantity: Quantity::from_str("1").expect("quantity should parse"),
            cumulative_quantity: Quantity::from_str("1").expect("quantity should parse"),
            price_text: SmolStr::new_static("100"),
            quantity_text: SmolStr::new_static("1"),
            cumulative_quantity_text: SmolStr::new_static("1"),
            previous_ratio: ratio,
            current_ratio: ratio,
        }
    }

    fn bounds(left: f32, top: f32, width: f32, height: f32) -> LogicalRect {
        LogicalRect::new(px(left), px(top), px(width), px(height))
    }

    fn color() -> Color {
        Color::Srgb {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            alpha: 1.0,
        }
    }

    fn quads(canvas: &Canvas) -> Vec<Quad> {
        canvas
            .primitives()
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::Quad(quad) => Some(quad.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn drawable_rows_should_match_the_row_geometry() {
        let side = LogicalRect::new(
            px(0.0),
            px(0.0),
            px(640.0),
            row_stride(FONT_SIZE) * 25.0 - ROW_GAP,
        );

        assert_eq!(drawable_rows(side, FONT_SIZE), 25);
    }

    #[test]
    fn drawable_rows_should_never_exceed_the_widest_window() {
        let side = bounds(0.0, 0.0, 640.0, 4_000.0);

        assert_eq!(
            drawable_rows(side, FONT_SIZE),
            WINDOW_SIZES[WINDOW_SIZES.len() - 1]
        );
    }

    #[test]
    fn drawable_rows_should_keep_one_row_in_a_collapsed_pane() {
        let side = bounds(0.0, 0.0, 640.0, 0.0);

        assert_eq!(drawable_rows(side, FONT_SIZE), 1);
    }

    #[test]
    fn level_rows_should_grow_away_from_the_midpoint() {
        let side = bounds(10.0, 20.0, 300.0, 100.0);
        let best_ask = row_bounds(side, 0, FONT_SIZE, px(0.0), true);
        let next_ask = row_bounds(side, 1, FONT_SIZE, px(0.0), true);
        let best_bid = row_bounds(side, 0, FONT_SIZE, px(0.0), false);
        let next_bid = row_bounds(side, 1, FONT_SIZE, px(0.0), false);

        assert_eq!(
            best_ask.origin.y + best_ask.size.height,
            side.origin.y + side.size.height
        );
        assert!(next_ask.origin.y < best_ask.origin.y);
        assert_eq!(best_bid.origin.y, side.origin.y);
        assert!(next_bid.origin.y > best_bid.origin.y);
    }

    #[test]
    fn a_scrolled_list_should_move_the_bars_with_it() {
        let side = bounds(0.0, 0.0, 300.0, 100.0);
        let unscrolled = row_bounds(side, 3, FONT_SIZE, px(0.0), false);
        let scrolled = row_bounds(side, 3, FONT_SIZE, row_stride(FONT_SIZE) * 2.0, false);

        assert_eq!(
            unscrolled.origin.y - scrolled.origin.y,
            row_stride(FONT_SIZE) * 2.0
        );
    }

    #[test]
    fn depth_bars_should_not_overlap_within_one_side() {
        let side = bounds(10.0, 20.0, 300.0, 500.0);
        let bars = [true, false].into_iter().flat_map(|asks| {
            (0..25).map(move |index| {
                bar_bounds(row_bounds(side, index, FONT_SIZE, px(0.0), asks), 0.75)
            })
        });
        let bars = bars.collect::<Vec<_>>();

        assert!(bars.as_chunks::<25>().0.iter().all(|side| {
            side.windows(2).all(|pair| {
                pair[0].origin.y + pair[0].size.height <= pair[1].origin.y
                    || pair[1].origin.y + pair[1].size.height <= pair[0].origin.y
            })
        }));
    }

    #[test]
    fn depth_bars_should_be_anchored_to_the_right_edge() {
        let row = bounds(10.0, 20.0, 300.0, 16.0);

        assert_eq!(bar_bounds(row, 0.0).size.width, px(0.0));
        assert_eq!(bar_bounds(row, 1.0), row);
        let half = bar_bounds(row, 0.5);
        assert_eq!(
            half.origin.x + half.size.width,
            row.origin.x + row.size.width
        );
    }

    #[test]
    fn a_non_finite_or_out_of_range_ratio_should_not_escape_the_row() {
        let row = bounds(10.0, 20.0, 300.0, 16.0);

        assert_eq!(bar_bounds(row, 2.0), row);
        assert_eq!(bar_bounds(row, -1.0).size.width, px(0.0));
        assert_eq!(bar_bounds(row, f32::NAN).size.width, px(0.0));
    }

    #[test]
    fn bars_canvas_should_carry_one_quad_per_visible_level() {
        let levels = [level(0.2), level(0.5), level(1.0)];
        let side = bounds(0.0, 0.0, 300.0, 100.0);

        let canvas = bars_canvas(side.size, &levels, 1.0, FONT_SIZE, px(0.0), color(), true);

        assert_eq!(quads(&canvas).len(), levels.len());
    }

    #[test]
    fn an_interpolated_bar_should_sit_between_the_two_ratios_it_eases() {
        let mut easing = level(0.0);
        easing.current_ratio = 1.0;
        let levels = [easing];
        let side = bounds(0.0, 0.0, 300.0, 100.0);

        let canvas = bars_canvas(side.size, &levels, 0.5, FONT_SIZE, px(0.0), color(), true);

        let bar = quads(&canvas).remove(0);
        assert!((bar.bounds.size.width - side.size.width / 2.0).abs() < px(0.01));
        assert_eq!(
            bar.paint,
            QuadPaint::Solid {
                fill: color(),
                border: None
            }
        );
    }

    #[test]
    fn the_imbalance_bar_should_split_the_box_between_the_two_sides() {
        let side = bounds(10.0, 20.0, 300.0, 20.0);

        let canvas = imbalance_canvas(side.size, 0.25, color(), color());

        let quads = quads(&canvas);
        assert_eq!(quads.len(), 2);
        assert!((quads[0].bounds.size.width - 75.0).abs() < px(0.01));
        assert!((quads[1].bounds.origin.x - 75.0).abs() < px(0.01));
        assert!((quads[1].bounds.size.width - 225.0).abs() < px(0.01));
    }

    #[test]
    fn an_empty_size_draws_nothing() {
        let side = LogicalSize::default();
        let levels = [level(1.0)];

        let canvas = bars_canvas(side, &levels, 1.0, FONT_SIZE, px(0.0), color(), true);

        assert!(canvas.primitives().is_empty());
    }

    #[test]
    fn depth_motion_starts_at_zero_and_settles_at_one() {
        let mut motion = DepthMotion::new();
        assert_eq!(motion.progress(), 1.0);

        motion.retarget(1.0);
        assert_eq!(motion.progress(), 0.0);
        assert!(motion.handle().is_none());

        motion.settle();
        assert_eq!(motion.progress(), 1.0);
    }
}
