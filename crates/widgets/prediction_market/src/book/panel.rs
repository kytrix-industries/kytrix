use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use market_participants_model::{
    decimal::{Fraction, Tick},
    prediction::PredictionOrderBook,
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::App,
    error::EngineError,
    interaction::{AnimationHandle, AnimationId, AnimationSpec, Easing, ItemAlign},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{
        builder::NodeBuilder,
        dependency::ReadCtx,
        id::NodeId,
        signal::{Signal, SignalScope},
        tree::NodeTree,
    },
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Quad, QuadPaint},
        style::StylePatch,
        style_builder::StyleBuilder,
    },
    text::{TextAlign, TextStylePatch},
};
use ui_kit::{
    kit::{
        empty_state::EmptyState,
        list::{List, ListOptions, SelectionMode},
    },
    theme::{handle::ThemeHandle, role::Role},
};
use widget::cx::WidgetCx;

use super::model::{
    GroupedBook, GroupedLevel, clamp_ratio, format_cents, format_notional, format_shares, group,
    grouping_steps, settle_grouping,
};
use crate::motion::{depth_is_active, depth_progress, depth_settle_duration};

const ROW_HEIGHT: LogicalPx = LogicalPx::new(22.0);

const HEADER_HEIGHT: LogicalPx = LogicalPx::new(20.0);

const HEADER_TEXT_SIZE: LogicalPx = LogicalPx::new(11.0);

const PANEL_PADDING_X: LogicalPx = LogicalPx::new(8.0);

const HEADER_SELECTOR: &str = "TEST_PREDICTION_MARKET_BOOK_HEADER";
const LADDER_SELECTOR: &str = "TEST_PREDICTION_MARKET_BOOK_LADDER";
const DEPTH_SELECTOR: &str = "TEST_PREDICTION_MARKET_BOOK_DEPTH";
const EMPTY_SELECTOR: &str = "TEST_PREDICTION_MARKET_BOOK_EMPTY";
const ROW_SELECTOR: &str = "TEST_PREDICTION_MARKET_BOOK_ROW";

type DepthKey = (bool, u128);

pub(crate) struct DepthAnimation {
    pub from: Rc<AHashMap<DepthKey, f32>>,
    pub to: Rc<AHashMap<DepthKey, f32>>,
    pub span: f32,
    pub active: bool,
    generation: u64,
    handle: Option<AnimationHandle>,
}

impl DepthAnimation {
    fn settled() -> Self {
        Self {
            from: Rc::new(AHashMap::new()),
            to: Rc::new(AHashMap::new()),
            span: 0.0,
            active: false,
            generation: 0,
            handle: None,
        }
    }

    fn jump(&mut self, grouped: &GroupedBook) {
        let depths = Rc::new(depth_map(grouped));
        self.from = depths.clone();
        self.to = depths;
        self.span = 0.0;
        self.active = false;
        self.generation = self.generation.wrapping_add(1);
        self.handle = None;
    }

    fn retarget(&mut self, grouped: &GroupedBook) {
        let eased = self.eased();
        let to = depth_map(grouped);
        let mut from = AHashMap::with_capacity(to.len());
        let mut span = 0.0_f32;
        for (key, target) in to.iter() {
            let from_value = self.from.get(key).copied().unwrap_or(0.0);
            let to_value = self.to.get(key).copied().unwrap_or(0.0);
            let current = from_value + (to_value - from_value) * eased;
            from.insert(*key, current);
            span = span.max((target - current).abs());
        }
        self.from = Rc::new(from);
        self.to = Rc::new(to);
        self.span = span;
        self.generation = self.generation.wrapping_add(1);
        self.active = depth_is_active(span);
        self.handle = None;
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn handle(&self) -> Option<AnimationHandle> {
        self.handle.clone()
    }

    fn install(&mut self, handle: AnimationHandle) {
        self.handle = Some(handle);
    }

    pub(crate) fn eased(&self) -> f32 {
        let value = self
            .handle
            .as_ref()
            .map_or(0.0, |handle| handle.value().clamp(0.0, 1.0));
        let elapsed = depth_settle_duration(self.span).mul_f32(value);
        depth_progress(elapsed, self.span)
    }

    fn eased_for(&self, value: f32) -> f32 {
        let elapsed = depth_settle_duration(self.span).mul_f32(value.clamp(0.0, 1.0));
        depth_progress(elapsed, self.span)
    }

    pub(crate) fn settle(&mut self) {
        self.active = false;
        self.span = 0.0;
        self.handle = None;
    }

    fn current_ratio(&self, key: DepthKey, eased: f32) -> f32 {
        let from = self.from.get(&key).copied().unwrap_or(0.0);
        let to = self.to.get(&key).copied().unwrap_or(0.0);
        from + (to - from) * eased
    }

    fn ratio_at(&self, eased: f32, is_ask: bool, price: Fraction) -> f32 {
        self.current_ratio((is_ask, price.ratio().inner()), eased)
            .clamp(0.0, 1.0)
    }

    #[cfg(test)]
    pub(crate) fn ratio(&self, is_ask: bool, price: Fraction) -> f32 {
        self.ratio_at(self.eased(), is_ask, price)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PanelRow<'a> {
    Ask(&'a GroupedLevel),
    Spread,
    Bid(&'a GroupedLevel),
}

pub(super) fn row_at(grouped: &GroupedBook, index: usize) -> Option<PanelRow<'_>> {
    let asks = grouped.asks.len();
    if index < asks {
        grouped.asks.get(asks - 1 - index).map(PanelRow::Ask)
    } else if index == asks {
        Some(PanelRow::Spread)
    } else {
        grouped.bids.get(index - asks - 1).map(PanelRow::Bid)
    }
}

pub(crate) fn split_ratio(start: f32, delta_y: LogicalPx, area_height: LogicalPx) -> f32 {
    if area_height <= px(0.0) {
        return clamp_ratio(start);
    }
    clamp_ratio(start - delta_y / area_height)
}

#[derive(Clone)]
pub(crate) struct BookRows {
    grouped: Option<Arc<GroupedBook>>,
    leg: Option<SmolStr>,
}

impl PartialEq for BookRows {
    fn eq(&self, other: &Self) -> bool {
        self.leg == other.leg
            && match (&self.grouped, &other.grouped) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            }
    }
}

impl BookRows {
    fn row_count(&self) -> usize {
        match self.grouped.as_deref() {
            Some(grouped) if !grouped.is_empty() => grouped.asks.len() + 1 + grouped.bids.len(),
            _ => 0,
        }
    }
}

struct BuiltPanel {
    canvas: NodeId,
    list: List,
    rows: Signal<BookRows>,
    scroll: Signal<LogicalPx>,
    animation: Rc<RefCell<DepthAnimation>>,
    epoch: Signal<u64>,
    animation_id: Option<AnimationId>,
    animation_generation: u64,
    empty: Signal<bool>,
    empty_text: Signal<SmolStr>,
    empty_text_language: Option<LanguageCode>,
    translate: Translate,
    scope: SignalScope,
    list_count: usize,
}

impl BuiltPanel {
    fn sync_scroll(&mut self, cx: &mut WidgetCx<'_>) -> Result<bool, EngineError> {
        let offset = self.list.offset(cx.app()).unwrap_or(LogicalPx::ZERO);
        Ok(cx.write(&self.scroll, offset))
    }

    fn sync_animation(&mut self, cx: &mut WidgetCx<'_>) -> Result<bool, EngineError> {
        let reduce_motion = cx.app().reduce_motion();
        let (generation, active, span, finished) = {
            let animation = self.animation.borrow();
            (
                animation.generation(),
                animation.active,
                animation.span,
                animation
                    .handle()
                    .is_some_and(|handle| handle.value() >= 1.0),
            )
        };
        if reduce_motion || !active || finished {
            let changed = active || self.animation_id.is_some();
            self.animation.borrow_mut().settle();
            let cancelled = self.cancel_animation(cx.app_mut());
            self.animation_generation = generation;
            if changed {
                self.bump_epoch(cx);
            }
            return Ok(changed || cancelled);
        }
        if generation == self.animation_generation && self.animation_id.is_some() {
            return Ok(false);
        }
        self.cancel_animation(cx.app_mut());
        self.animation_generation = generation;
        let scope = cx.scope();
        let window = cx.window();
        let spec = AnimationSpec::tween(depth_settle_duration(span), Easing::Linear);
        match cx
            .app_mut()
            .animate_progress_scoped(scope, window, &[self.canvas], spec)
        {
            Ok((animation, handle)) => {
                self.animation_id = Some(animation);
                self.animation.borrow_mut().install(handle);
                Ok(true)
            }
            Err(error) => {
                log::error!("the prediction book depth animation could not run: {error}");
                self.animation.borrow_mut().settle();
                self.bump_epoch(cx);
                Ok(false)
            }
        }
    }

    fn bump_epoch(&mut self, cx: &mut WidgetCx<'_>) {
        let next = *cx.read(&self.epoch) + 1;
        cx.write(&self.epoch, next);
    }

    fn cancel_animation(&mut self, app: &mut App) -> bool {
        self.animation_id
            .take()
            .is_some_and(|animation| app.cancel_animation(&animation))
    }
}

pub(crate) struct PredictionBookPanel {
    pub book: Option<Arc<PredictionOrderBook>>,
    pub grouped: Option<Arc<GroupedBook>>,
    pub multiplier: u32,
    animation: Rc<RefCell<DepthAnimation>>,
    pub anchor_pending: bool,
    pub leg_label: Option<SmolStr>,
    built: Option<BuiltPanel>,
}

impl PredictionBookPanel {
    pub(crate) fn new() -> Self {
        Self {
            book: None,
            grouped: None,
            multiplier: 0,
            animation: Rc::new(RefCell::new(DepthAnimation::settled())),
            anchor_pending: false,
            leg_label: None,
            built: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn animation(&self) -> std::cell::Ref<'_, DepthAnimation> {
        self.animation.borrow()
    }

    pub(crate) fn build(
        &mut self,
        cx: &mut WidgetCx<'_>,
        parent: NodeId,
    ) -> Result<(), EngineError> {
        if self.built.is_some() {
            return Ok(());
        }
        let theme = cx.theme().clone();
        let translate = cx.translate().clone();
        let language = cx.language();
        let scope = cx.app_mut().signal_scope();
        let rows = cx.app_mut().signal_scoped(
            scope,
            BookRows {
                grouped: self.grouped.clone(),
                leg: self.leg_label.clone(),
            },
        );
        let empty = cx.app_mut().signal_scoped(scope, self.is_empty());
        let empty_text = cx
            .app_mut()
            .signal_scoped(scope, t_smol!(translate, "common.no_data"));

        let root = NodeBuilder::boxed()
            .id("TEST_PREDICTION_MARKET_BOOK")
            .style(
                StyleBuilder::new()
                    .flex_col()
                    .size_full()
                    .min_height_0()
                    .padding_x(PANEL_PADDING_X)
                    .build(),
            )
            .build(cx.tree_mut(), parent)?;

        let header = NodeBuilder::boxed()
            .id(HEADER_SELECTOR)
            .style(
                StyleBuilder::new()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .height(HEADER_HEIGHT)
                    .min_width_0()
                    .build(),
            )
            .build(cx.tree_mut(), root)?;
        for key in [
            "widget.prediction_market.book.price",
            "widget.prediction_market.book.shares",
            "widget.prediction_market.book.total",
        ] {
            let translate = translate.clone();
            let cell_theme = theme.clone();
            NodeBuilder::text(SmolStr::default(), aligned_text(HEADER_TEXT_SIZE))
                .style(StyleBuilder::new().flex_1().min_width_0().build())
                .bind_text(move |read| {
                    let _language = *read.read(&language);
                    t_smol!(translate, key)
                })
                .bind_style(move |read| StylePatch {
                    foreground: Some(cell_theme.role(read, Role::FgMuted)),
                    ..StylePatch::default()
                })
                .build(cx.tree_mut(), header)?;
        }

        let ladder = NodeBuilder::boxed()
            .id(LADDER_SELECTOR)
            .style(
                StyleBuilder::new()
                    .relative()
                    .flex_1()
                    .min_width_0()
                    .min_height_0()
                    .overflow_hidden()
                    .build(),
            )
            .build(cx.tree_mut(), root)?;

        let scroll: Signal<LogicalPx> = cx.app_mut().signal_scoped(scope, LogicalPx::ZERO);
        let epoch: Signal<u64> = cx.app_mut().signal_scoped(scope, 0_u64);
        let canvas_theme = theme.clone();
        let color_theme = theme.clone();
        let canvas_rows = rows;
        let canvas_scroll = scroll;
        let canvas_animation = Rc::clone(&self.animation);
        let canvas_epoch = epoch;
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::default()))
            .id(DEPTH_SELECTOR)
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size_full()
                    .build(),
            )
            .bind_style(move |read| {
                let _appearance = canvas_theme.appearance(read);
                StylePatch::default()
            })
            .bind_canvas(move |read| {
                let size = read.layout_bounds().size;
                let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
                if size.width <= px(0.0) || size.height <= px(0.0) {
                    return Canvas::new(LogicalRect::default());
                }
                let rows = read.read(&canvas_rows);
                let Some(grouped) = rows.grouped.as_deref() else {
                    return Canvas::new(bounds);
                };
                let _epoch = *read.read(&canvas_epoch);
                let ask_color = color_theme.role(read, Role::MarketDownWeak);
                let bid_color = color_theme.role(read, Role::MarketUpWeak);
                let animation = canvas_animation.borrow();
                let value = animation
                    .handle()
                    .map_or(0.0, |handle| read.read_animation(handle));
                let eased = animation.eased_for(value);
                let offset = *read.read(&canvas_scroll);
                depth_canvas(
                    size, offset, grouped, &animation, eased, ask_color, bid_color,
                )
            })
            .build(cx.tree_mut(), ladder)?;

        let list_key = cx.unique_key("prediction_market.book.ladder");
        let list_theme = theme.clone();
        let list_translate = translate.clone();
        let font_size = theme.tokens().small.font_size;
        let list = List::new(
            cx.app_mut(),
            theme.clone(),
            list_key,
            ListOptions::fixed(ROW_HEIGHT)
                .padding(LogicalPx::ZERO, LogicalPx::ZERO)
                .selection(SelectionMode::None),
            move |tree, parent, index| {
                build_row(
                    tree,
                    parent,
                    index,
                    rows,
                    language,
                    list_translate.clone(),
                    list_theme.clone(),
                    font_size,
                )
            },
        );
        let count = BookRows {
            grouped: self.grouped.clone(),
            leg: self.leg_label.clone(),
        }
        .row_count();
        list.set_initial_count(cx.app_mut(), count);
        let window = cx.window();
        list.mount(cx.app_mut(), window, ladder)?;

        let overlay_key = cx.unique_key("prediction_market.book.empty");
        let overlay = NodeBuilder::boxed()
            .id(EMPTY_SELECTOR)
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size_full()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .build(),
            )
            .bind_style(move |read| StylePatch {
                visible: Some(*read.read(&empty)),
                ..StylePatch::default()
            })
            .build(cx.tree_mut(), ladder)?;
        EmptyState::new(theme, overlay_key)
            .bind_text(empty_text)
            .build(cx.tree_mut(), overlay)?;

        self.built = Some(BuiltPanel {
            canvas,
            list,
            rows,
            scroll,
            animation: Rc::clone(&self.animation),
            epoch,
            animation_id: None,
            animation_generation: 0,
            empty,
            empty_text,
            empty_text_language: Some(*cx.read(&language)),
            translate,
            scope,
            list_count: count,
        });
        Ok(())
    }

    pub(crate) fn set_book(&mut self, book: Arc<PredictionOrderBook>, multiplier: u32) {
        let same_ladder = self
            .book
            .as_ref()
            .is_some_and(|held| held.leg == book.leg && held.tick_size == book.tick_size);
        let has_levels = !book.bids.is_empty() || !book.asks.is_empty();
        let multiplier = if has_levels {
            settle_grouping(book.tick_size, multiplier)
        } else {
            multiplier
        };
        let grouped = Arc::new(group(&book, multiplier));
        self.multiplier = multiplier;
        self.book = Some(book);
        let previous_empty = self.grouped.as_ref().is_none_or(|held| held.is_empty());
        {
            let mut animation = self.animation.borrow_mut();
            if same_ladder && !previous_empty && has_levels {
                animation.retarget(&grouped);
            } else {
                animation.jump(&grouped);
            }
        }
        if !(same_ladder && !previous_empty && has_levels) {
            self.anchor_pending = true;
        }
        self.grouped = Some(grouped);
    }

    pub(crate) fn set_multiplier(&mut self, multiplier: u32) {
        let Some(book) = self.book.clone() else {
            return;
        };
        let multiplier = settle_grouping(book.tick_size, multiplier);
        if multiplier == self.multiplier {
            return;
        }
        let grouped = Arc::new(group(&book, multiplier));
        self.multiplier = multiplier;
        self.animation.borrow_mut().jump(&grouped);
        self.anchor_pending = true;
        self.grouped = Some(grouped);
    }

    pub(crate) fn clear(&mut self) {
        self.book = None;
        self.grouped = None;
        self.leg_label = None;
        *self.animation.borrow_mut() = DepthAnimation::settled();
        self.anchor_pending = false;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.grouped
            .as_ref()
            .is_none_or(|grouped| grouped.is_empty())
    }

    pub(crate) fn set_leg_label(&mut self, label: Option<SmolStr>) {
        self.leg_label = label;
    }

    pub(crate) fn has_grouping_choice(&self) -> bool {
        let Some(book) = self.book.as_ref() else {
            return false;
        };
        let has_levels = !book.bids.is_empty() || !book.asks.is_empty();
        has_levels && grouping_steps(book.tick_size).len() > 1
    }

    pub(crate) fn grouping_label(&self) -> Option<SmolStr> {
        let book = self.book.as_ref()?;
        let settled = settle_grouping(book.tick_size, self.multiplier);
        let label = grouping_steps(book.tick_size)
            .into_iter()
            .find(|(multiplier, _)| *multiplier == settled)
            .map_or_else(|| format_smolstr!("{}", book.tick_size), |(_, label)| label);
        Some(label)
    }

    pub(crate) fn sync(&mut self, cx: &mut WidgetCx<'_>) -> Result<bool, EngineError> {
        let rows_now = BookRows {
            grouped: self.grouped.clone(),
            leg: self.leg_label.clone(),
        };
        let count = rows_now.row_count();
        let empty_now = self.is_empty();
        let language = *cx.read(&cx.language());
        let Some(built) = self.built.as_mut() else {
            return Ok(false);
        };
        let mut changed = false;
        if *cx.read(&built.rows) != rows_now {
            cx.write(&built.rows, rows_now.clone());
            changed = true;
        }
        if *cx.read(&built.empty) != empty_now {
            cx.write(&built.empty, empty_now);
            changed = true;
        }
        if built.empty_text_language != Some(language) {
            built.empty_text_language = Some(language);
            let text = t_smol!(built.translate, "common.no_data");
            cx.write(&built.empty_text, text);
            changed = true;
        }
        changed |= built.list.sync(cx.app_mut())?;
        if built.list_count != count {
            built.list.set_count(cx.app_mut(), count)?;
            built.list_count = count;
            changed = true;
        }
        if self.anchor_pending
            && !empty_now
            && let Some(grouped) = rows_now.grouped.as_deref()
        {
            built
                .list
                .scroll_to_item(cx.app_mut(), grouped.asks.len(), ItemAlign::Center)?;
            self.anchor_pending = false;
            changed = true;
        }
        changed |= built.sync_scroll(cx)?;
        changed |= built.sync_animation(cx)?;

        if changed {
            cx.request_frame()?;
        }
        Ok(changed)
    }

    pub(crate) fn release(&mut self, cx: &mut WidgetCx<'_>) {
        let Some(mut built) = self.built.take() else {
            return;
        };
        built.cancel_animation(cx.app_mut());
        built.list.release(cx.app_mut());
        cx.app_mut().release_scope(built.scope);
    }

    #[cfg(test)]
    pub(crate) fn depth_animating(&self) -> bool {
        self.built
            .as_ref()
            .is_some_and(|built| built.animation_id.is_some())
    }

    #[cfg(test)]
    pub(crate) fn multiplier(&self) -> u32 {
        self.multiplier
    }

    #[cfg(test)]
    pub(crate) fn built_canvas(&self) -> Option<NodeId> {
        self.built.as_ref().map(|built| built.canvas)
    }

    #[cfg(test)]
    pub(crate) fn list_count(&self, app: &App) -> usize {
        self.built.as_ref().map_or(0, |built| built.list.count(app))
    }

    #[cfg(test)]
    pub(crate) fn mounted_rows(&self, app: &App) -> Vec<(usize, NodeId)> {
        self.built
            .as_ref()
            .map_or_else(Vec::new, |built| built.list.mounted_rows(app))
    }

    #[cfg(test)]
    pub(crate) fn scroll_offset(&self, app: &App) -> Option<LogicalPx> {
        self.built.as_ref().and_then(|built| built.list.offset(app))
    }

    #[cfg(test)]
    pub(crate) fn scroll_to_item_for_test(
        &self,
        app: &mut App,
        index: usize,
        align: ItemAlign,
    ) -> Result<(), EngineError> {
        match self.built.as_ref() {
            Some(built) => built.list.scroll_to_item(app, index, align),
            None => Ok(()),
        }
    }
}

fn depth_map(grouped: &GroupedBook) -> AHashMap<DepthKey, f32> {
    let mut depths = AHashMap::with_capacity(grouped.asks.len() + grouped.bids.len());
    for level in &grouped.asks {
        depths.insert((true, level.price.ratio().inner()), level.depth);
    }
    for level in &grouped.bids {
        depths.insert((false, level.price.ratio().inner()), level.depth);
    }
    depths
}

fn aligned_text(size: LogicalPx) -> TextStylePatch {
    let mut style = TextStylePatch::new(size);
    style.alignment = Some(TextAlign::Right);
    style
}

fn build_row(
    tree: &mut NodeTree,
    parent: NodeId,
    index: usize,
    rows: Signal<BookRows>,
    language: Signal<LanguageCode>,
    translate: Translate,
    theme: ThemeHandle,
    font_size: LogicalPx,
) -> Result<(), EngineError> {
    let container = NodeBuilder::boxed()
        .id(ROW_SELECTOR)
        .style(
            StyleBuilder::new()
                .flex_row()
                .items_center()
                .size_full()
                .min_width_0()
                .build(),
        )
        .build(tree, parent)?;
    for column in 0..3_usize {
        let cell_theme = theme.clone();
        let cell_translate = translate.clone();
        NodeBuilder::text(SmolStr::default(), aligned_text(font_size))
            .style(
                StyleBuilder::new()
                    .flex_1()
                    .min_width_0()
                    .height_full()
                    .build(),
            )
            .bind_text(move |read| row_text(read, rows, index, column, language, &cell_translate))
            .bind_style(move |read| {
                let role = cell_role(read, rows, index, column);
                StylePatch {
                    foreground: Some(cell_theme.role(read, role)),
                    ..StylePatch::default()
                }
            })
            .build(tree, container)?;
    }
    Ok(())
}

fn row_text(
    read: &mut ReadCtx<'_>,
    rows: Signal<BookRows>,
    index: usize,
    column: usize,
    language: Signal<LanguageCode>,
    translate: &Translate,
) -> SmolStr {
    let rows = read.read(&rows);
    let Some(grouped) = rows.grouped.as_deref() else {
        return SmolStr::default();
    };
    match row_at(grouped, index) {
        Some(PanelRow::Ask(level)) => level_cell(level, grouped.tick, column),
        Some(PanelRow::Bid(level)) => level_cell(level, grouped.tick, column),
        Some(PanelRow::Spread) => {
            let _language = *read.read(&language);
            match column {
                0 => rows.leg.clone().unwrap_or_default(),
                1 => grouped.last.map_or_else(SmolStr::default, |price| {
                    t_smol!(
                        translate,
                        "widget.prediction_market.book.last",
                        price = format_cents(price, grouped.tick)
                    )
                }),
                _ => grouped.spread.map_or_else(SmolStr::default, |spread| {
                    t_smol!(
                        translate,
                        "widget.prediction_market.book.spread",
                        spread = format_cents(spread, grouped.tick)
                    )
                }),
            }
        }
        None => SmolStr::default(),
    }
}

fn level_cell(level: &GroupedLevel, tick: Tick, column: usize) -> SmolStr {
    match column {
        0 => format_cents(level.price, tick),
        1 => format_shares(level.size),
        _ => format_notional(level.total),
    }
}

fn cell_role(read: &mut ReadCtx<'_>, rows: Signal<BookRows>, index: usize, column: usize) -> Role {
    let rows = read.read(&rows);
    let Some(grouped) = rows.grouped.as_deref() else {
        return Role::FgDefault;
    };
    match row_at(grouped, index) {
        Some(PanelRow::Ask(_)) if column == 0 => Role::MarketDown,
        Some(PanelRow::Bid(_)) if column == 0 => Role::MarketUp,
        Some(PanelRow::Spread) => Role::FgMuted,
        _ => Role::FgDefault,
    }
}

fn depth_canvas(
    size: LogicalSize,
    offset: LogicalPx,
    grouped: &GroupedBook,
    animation: &DepthAnimation,
    eased: f32,
    ask_color: Color,
    bid_color: Color,
) -> Canvas {
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let mut canvas = Canvas::new(bounds);
    let count = grouped.asks.len() + 1 + grouped.bids.len();
    let first = (offset / ROW_HEIGHT).floor().max(0.0) as usize;
    let visible = ((bounds.size.height / ROW_HEIGHT).ceil().max(1.0) as usize) + 1;
    let last = (first + visible).min(count);
    for index in first..last {
        let top = bounds.origin.y + ROW_HEIGHT * index as f32 - offset;
        let clipped_top = top.max(bounds.origin.y);
        let clipped_bottom = (top + ROW_HEIGHT).min(bounds.origin.y + bounds.size.height);
        if clipped_bottom <= clipped_top {
            continue;
        }
        let row = LogicalRect::new(
            bounds.origin.x,
            clipped_top,
            bounds.size.width,
            clipped_bottom - clipped_top,
        );
        let (ratio, color) = match row_at(grouped, index) {
            Some(PanelRow::Ask(level)) => (animation.ratio_at(eased, true, level.price), ask_color),
            Some(PanelRow::Bid(level)) => {
                (animation.ratio_at(eased, false, level.price), bid_color)
            }
            Some(PanelRow::Spread) | None => continue,
        };
        let width = row.size.width * ratio;
        if width <= px(0.0) {
            continue;
        }
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(row.origin.x, row.origin.y, width, row.size.height),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: color,
                border: None,
            },
        });
    }
    canvas
}
