use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicU64},
};

use ahash::AHashMap;
use data_core::Decimal;
use i18n::Locale;
use market_model::{
    CatalogReader, MarketDataSource, PredictionEventRef, PredictionEventsPage, PredictionLegRef,
    PredictionOrderBook, PredictionRange, VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui_core::{
    event::PointerButton,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    layout::LayoutStore,
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextAlign, TextOverflow, TextWrap},
    tree::NodeId,
};
use ui_kit::prelude::*;
use widget::prelude::*;

use crate::{
    book::{GroupedPredictionBook, group_book, grouping_steps, settle_grouping},
    chart::{ProbabilityChartInput, build_probability_chart, fraction_to_percent, series_color},
    config::{
        MAX_ORDER_BOOK_RATIO, MIN_ORDER_BOOK_RATIO, PredictionMarketConfig, clamp_order_book_ratio,
    },
    dialog::{
        DialogAction, DialogActionQueue, PredictionEventDialog, clear_children_and_cache,
        clear_layout_cache_recursive, remove_subtree_and_cache,
    },
    model::{
        PredictionBookError, PredictionMarketError, PredictionMarketSnapshot, PredictionMarketWarm,
        PredictionOrderBookTarget, market_not_loaded_notice, range_id, range_label,
        select_event_notice, truncate_chars,
    },
    service::{
        BookEvent, DialogRpcSlot, SeriesEvent, StreamSlot, fetch_events_page, is_route_loaded,
        loaded_event_venues, run_order_book_stream, run_series_stream, supported_event_venues,
        supports_order_book,
    },
};

const MARKET_BAR_HEIGHT: f32 = 28.0;
const LEGEND_BAR_HEIGHT: f32 = 24.0;
const SPLITTER_HEIGHT: f32 = 7.0;
const BOOK_HEADER_HEIGHT: f32 = 26.0;
const BOOK_COL_HEADER_HEIGHT: f32 = 22.0;
const BOOK_SPREAD_HEIGHT: f32 = 24.0;
const MIN_CHART_HEIGHT: f32 = 64.0;
const MIN_BOOK_HEIGHT: f32 = 76.0;
const NARROW_BREAKPOINT: f32 = 540.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenSelect {
    Range,
    MarketGroup,
    Market,
    BookGrouping,
}

#[derive(Clone, Debug)]
enum WidgetAction {
    OpenEventDialog,
    ToggleSelect(OpenSelect),
    SelectRange(usize),
    SelectMarketGroup(usize),
    SelectMarket(usize),
    ToggleOrderBook,
    SelectBookGrouping(usize),
    RetryBook,
    ChartPointerMove(LogicalPoint),
    ChartPointerLeave,
    SplitDragStart(LogicalPoint),
    SplitDragMove(LogicalPoint),
    SplitDragEnd,
    ScrollBook(f32),
}

type WidgetActionQueue = Rc<RefCell<Vec<WidgetAction>>>;

#[derive(Clone, Copy, Debug)]
struct SplitDragState {
    start_y: f32,
    start_ratio: f32,
    area_height: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct DirtyFlags {
    toolbar: bool,
    market_bar: bool,
    legend: bool,
    chart: bool,
    book_header: bool,
    book_body: bool,
    book_live_flash: bool,
    split_layout: bool,
    status: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WaitingState {
    MarketUnloaded(Vec<VenueId>),
    SelectEvent,
}

pub struct PredictionMarketWidget {
    toolbar_slot: NodeId,
    body_root: NodeId,
    market_bar: NodeId,
    legend_bar: NodeId,
    split_area: NodeId,
    chart_canvas_box: NodeId,
    splitter_node: NodeId,
    splitter_line: NodeId,
    book_section: NodeId,
    book_header_bar: NodeId,
    book_content: NodeId,
    config: PredictionMarketConfig,
    pending_config_dirty: bool,
    series_channel: WidgetChannel<SeriesEvent>,
    book_channel: WidgetChannel<BookEvent>,
    streams: StreamScope<StreamSlot>,
    dialog_rpc: KeyedRpcRunner<DialogRpcSlot, Result<PredictionEventsPage, PredictionMarketError>>,
    revisions: Arc<AtomicU64>,
    snapshot: Option<Arc<PredictionMarketSnapshot>>,
    series_error: Option<PredictionMarketError>,
    waiting: Option<WaitingState>,
    book_snapshot: Option<Arc<PredictionOrderBook>>,
    grouped_book: Option<GroupedPredictionBook>,
    book_leg_label: Option<SmolStr>,
    book_target_key: Option<(PredictionEventRef, PredictionLegRef)>,
    book_loading: bool,
    book_missing: bool,
    book_error: Option<PredictionBookError>,
    prev_ask_sizes: AHashMap<Decimal, Decimal>,
    prev_bid_sizes: AHashMap<Decimal, Decimal>,
    book_scroll_offset: usize,
    pointer_local_x: Option<f32>,
    split_drag: Option<SplitDragState>,
    open_select: Option<OpenSelect>,
    active_popup: Option<(NodeId, PopupId)>,
    range_trigger: Option<NodeId>,
    group_trigger: Option<NodeId>,
    market_trigger: Option<NodeId>,
    grouping_trigger: Option<NodeId>,
    dialog: Option<PredictionEventDialog>,
    actions: WidgetActionQueue,
    dialog_actions: DialogActionQueue,
    seen_catalog_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_viewport: LogicalSize,
    last_chart_size: LogicalSize,
    last_book_height: f32,
}

impl Widget for PredictionMarketWidget {
    type Config = PredictionMarketConfig;
    type Warm = PredictionMarketWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.prediction_market"),
        "widget.names.prediction_market",
        WidgetCategory::Macro,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.prediction_market")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(320.0, 260.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        let normalized = config.normalize();

        let actions: WidgetActionQueue = Rc::new(RefCell::new(Vec::with_capacity(8)));
        let dialog_actions: DialogActionQueue = Rc::new(RefCell::new(Vec::with_capacity(8)));

        let palette = ctx.ui.theme.palette;
        let body_root = ctx.ui.mount_box(
            init.body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_background(palette.glass_panel),
        );
        ctx.ui.set_a11y(
            body_root,
            accesskit::Role::Region,
            ctx.text("widget.names.prediction_market"),
            None,
        );

        let market_bar = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(MARKET_BAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden()
                .display_none(),
            VisualStyle::default().with_border(px(0.0), palette.divider),
        );

        let legend_bar = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(LEGEND_BAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(10.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let split_area = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_section = ctx.ui.mount_box(
            split_area,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(MIN_CHART_HEIGHT))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_canvas_box = ctx.ui.mount_box(
            chart_section,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_cursor(chart_canvas_box, Cursor::Crosshair);
        ctx.ui.set_a11y(
            chart_canvas_box,
            accesskit::Role::Figure,
            ctx.text("widget.names.prediction_market"),
            None,
        );

        let splitter_node = ctx.ui.mount_box(
            split_area,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(SPLITTER_HEIGHT))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .display_none(),
            VisualStyle::default(),
        );
        ctx.ui.set_cursor(splitter_node, Cursor::ResizeNs);
        ctx.ui.set_a11y(
            splitter_node,
            accesskit::Role::Splitter,
            ctx.text("widget.prediction_market.book.resize"),
            None,
        );
        let splitter_line = ctx.ui.mount_box(
            splitter_node,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(palette.divider),
        );
        if let Ok(rare) = ctx.ui.window.tree.rare_mut(splitter_line) {
            rare.pointer_transparent = true;
        }

        let book_section = ctx.ui.mount_box(
            split_area,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height_percent(clamp_order_book_ratio(config.order_book_ratio))
                .min_height(px(MIN_BOOK_HEIGHT))
                .flex_shrink(0.0)
                .overflow_hidden()
                .display_none(),
            VisualStyle::default(),
        );
        ctx.ui.set_a11y(
            book_section,
            accesskit::Role::Region,
            ctx.text("widget.prediction_market.book.title"),
            None,
        );

        let book_header_bar = ctx.ui.mount_box(
            book_section,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(BOOK_HEADER_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_background(palette.content),
        );

        let book_content = ctx.ui.mount_box(
            book_section,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        wire_chart_events(
            &mut ctx.ui,
            chart_canvas_box,
            &actions,
            &ctx.host.dispatcher,
        );
        wire_splitter_events(
            &mut ctx.ui,
            splitter_node,
            split_area,
            &actions,
            &ctx.host.dispatcher,
        );
        wire_book_scroll(&mut ctx.ui, book_content, &actions, &ctx.host.dispatcher);

        let mut widget = Self {
            toolbar_slot: init.toolbar_slot,
            body_root,
            market_bar,
            legend_bar,
            split_area,
            chart_canvas_box,
            splitter_node,
            splitter_line,
            book_section,
            book_header_bar,
            book_content,
            config,
            pending_config_dirty: normalized,
            series_channel: WidgetChannel::new(64, ctx.host.dispatcher.clone()),
            book_channel: WidgetChannel::new(128, ctx.host.dispatcher.clone()),
            streams: StreamScope::new(ctx.host.runtime.clone()),
            dialog_rpc: KeyedRpcRunner::new(ctx.host.runtime.clone(), ctx.host.dispatcher.clone()),
            revisions: Arc::new(AtomicU64::new(0)),
            snapshot: None,
            series_error: None,
            waiting: None,
            book_snapshot: None,
            grouped_book: None,
            book_leg_label: None,
            book_target_key: None,
            book_loading: false,
            book_missing: false,
            book_error: None,
            prev_ask_sizes: AHashMap::with_capacity(32),
            prev_bid_sizes: AHashMap::with_capacity(32),
            book_scroll_offset: 0,
            pointer_local_x: None,
            split_drag: None,
            open_select: None,
            active_popup: None,
            range_trigger: None,
            group_trigger: None,
            market_trigger: None,
            grouping_trigger: None,
            dialog: None,
            actions,
            dialog_actions,
            seen_catalog_gen: combined_catalog_gen(ctx),
            last_language: ctx.host.language.current(),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            last_viewport: ctx.ui.window.viewport,
            last_chart_size: LogicalSize::ZERO,
            last_book_height: 0.0,
        };

        if normalized {
            ctx.mark_config_dirty();
        }

        if let Some(warm) = init.warm
            && warm.event == widget.config.event
            && warm.range == widget.config.range
            && (warm.market == widget.config.market || widget.config.market.is_none())
        {
            if let Some(title) = warm.event_title
                && widget.config.event_title.is_none()
            {
                widget.config.event_title = Some(title);
            }
            widget.snapshot = warm.snapshot;
            widget.book_snapshot = warm.book_snapshot;
            widget.book_leg_label = warm.book_leg_label;
            widget.book_missing = warm.book_missing;
            if let Some(book) = &widget.book_snapshot {
                widget.grouped_book = Some(group_book(book, widget.config.order_book_grouping));
            }
        }

        widget.start_for_current_state(ctx, widget.snapshot.is_some());
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        self.reconcile_external_popup_dismiss(ctx);

        let catalog_gen = combined_catalog_gen(ctx);
        if catalog_gen != self.seen_catalog_gen {
            self.seen_catalog_gen = catalog_gen;
            let waiting_unloaded = matches!(self.waiting, Some(WaitingState::MarketUnloaded(_)));
            if waiting_unloaded || !self.has_loaded_prediction_route(ctx) {
                self.start_for_current_state(ctx, false);
                return;
            }
        }

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        let tz_changed = current_tz != self.last_time_zone;
        if tz_changed {
            self.last_time_zone = current_tz;
        }

        let mut dirty = DirtyFlags {
            chart: tz_changed,
            ..Default::default()
        };

        self.drain_dialog_rpc();
        if self.drain_dialog_actions(ctx) {
            return;
        }

        let queued: Vec<WidgetAction> = self.actions.borrow_mut().drain(..).collect();
        for action in queued {
            match action {
                WidgetAction::OpenEventDialog => {
                    self.open_event_dialog(ctx);
                }
                WidgetAction::ToggleSelect(which) => {
                    self.open_select = if self.open_select == Some(which) {
                        None
                    } else {
                        Some(which)
                    };
                    dirty.toolbar = true;
                    dirty.market_bar = true;
                    dirty.book_header = true;
                }
                WidgetAction::SelectRange(idx) => {
                    self.open_select = None;
                    if let Some(&range) = PredictionRange::ALL.get(idx)
                        && self.config.range != range
                    {
                        self.config.range = range;
                        ctx.mark_config_dirty();
                        self.start_for_current_state(ctx, false);
                        return;
                    }
                    dirty.toolbar = true;
                }
                WidgetAction::SelectMarketGroup(idx) => {
                    self.open_select = None;
                    let picked = self.snapshot.as_ref().and_then(|snap| {
                        let groups = snap.market_groups();
                        let group = groups.get(idx)?;
                        snap.markets_in_group(group.key.as_str())
                            .next()
                            .map(|c| c.market.clone())
                    });
                    if let Some(market) = picked
                        && self.config.market.as_ref() != Some(&market)
                    {
                        self.config.market = Some(market);
                        ctx.mark_config_dirty();
                        self.start_for_current_state(ctx, false);
                        return;
                    }
                    dirty.market_bar = true;
                }
                WidgetAction::SelectMarket(idx) => {
                    self.open_select = None;
                    let picked = self.snapshot.as_ref().and_then(|snap| {
                        let selected = snap.selected_choice(self.config.market.as_ref())?;
                        snap.markets_in_group(selected.group.key.as_str())
                            .nth(idx)
                            .map(|c| c.market.clone())
                    });
                    if let Some(market) = picked
                        && self.config.market.as_ref() != Some(&market)
                    {
                        self.config.market = Some(market);
                        ctx.mark_config_dirty();
                        self.start_for_current_state(ctx, false);
                        return;
                    }
                    dirty.market_bar = true;
                }
                WidgetAction::ToggleOrderBook => {
                    self.open_select = None;
                    self.config.order_book_visible = !self.config.order_book_visible;
                    ctx.mark_config_dirty();
                    if self.config.order_book_visible {
                        self.sync_book_stream(ctx);
                    } else {
                        self.stop_book_stream();
                    }
                    dirty.toolbar = true;
                    dirty.split_layout = true;
                    dirty.chart = true;
                    dirty.book_header = true;
                    dirty.book_body = true;
                }
                WidgetAction::SelectBookGrouping(idx) => {
                    self.open_select = None;
                    if let Some(book) = &self.book_snapshot {
                        let steps = grouping_steps(book.tick_size);
                        if let Some(&(mult, _)) = steps.get(idx)
                            && self.config.order_book_grouping != mult
                        {
                            self.config.order_book_grouping = mult;
                            ctx.mark_config_dirty();
                            self.book_scroll_offset = 0;
                            self.grouped_book = Some(group_book(book, mult));
                            dirty.book_body = true;
                        }
                    }
                    dirty.book_header = true;
                }
                WidgetAction::RetryBook => {
                    self.book_error = None;
                    self.book_missing = false;
                    self.book_target_key = None;
                    self.sync_book_stream(ctx);
                    dirty.book_header = true;
                    dirty.book_body = true;
                }
                WidgetAction::ChartPointerMove(world_pos) => {
                    if self.split_drag.is_none() {
                        let next_local = ctx
                            .ui
                            .window
                            .tree
                            .geometry(self.chart_canvas_box)
                            .map(|g| world_pos.x.value() - g.world_rect.origin.x.value());
                        if next_local != self.pointer_local_x {
                            self.pointer_local_x = next_local;
                            dirty.chart = true;
                        }
                    }
                }
                WidgetAction::ChartPointerLeave => {
                    if self.pointer_local_x.take().is_some() {
                        dirty.chart = true;
                    }
                }
                WidgetAction::SplitDragStart(pos) => {
                    if self.shows_book() {
                        let area_h = ctx
                            .ui
                            .window
                            .tree
                            .geometry(self.split_area)
                            .map_or(0.0, |g| g.world_rect.size.height.value());
                        if area_h > 1.0 {
                            self.split_drag = Some(SplitDragState {
                                start_y: pos.y.value(),
                                start_ratio: clamp_order_book_ratio(self.config.order_book_ratio),
                                area_height: area_h,
                            });
                            ctx.ui
                                .window
                                .interaction
                                .capture_pointer(self.splitter_node);
                            let accent = ctx.ui.theme.palette.accent_border;
                            let _ = ctx.ui.window.tree.set_visual_style(
                                self.splitter_line,
                                Arc::new(VisualStyle::default().with_background(accent)),
                            );
                        }
                    }
                }
                WidgetAction::SplitDragMove(pos) => {
                    if let Some(drag) = self.split_drag {
                        let delta_y = pos.y.value() - drag.start_y;
                        let raw = drag.start_ratio - delta_y / drag.area_height;
                        let min_ratio =
                            MIN_ORDER_BOOK_RATIO.max(MIN_BOOK_HEIGHT / drag.area_height);
                        let next = clamp_order_book_ratio(raw)
                            .max(min_ratio)
                            .min(MAX_ORDER_BOOK_RATIO);
                        if (next - self.config.order_book_ratio).abs() > 0.001 {
                            self.config.order_book_ratio = next;
                            dirty.split_layout = true;
                            dirty.chart = true;
                            dirty.book_body = true;
                        }
                    }
                }
                WidgetAction::SplitDragEnd => {
                    if let Some(drag) = self.split_drag.take() {
                        ctx.ui
                            .window
                            .interaction
                            .release_pointer(self.splitter_node);
                        let divider = ctx.ui.theme.palette.divider;
                        let _ = ctx.ui.window.tree.set_visual_style(
                            self.splitter_line,
                            Arc::new(VisualStyle::default().with_background(divider)),
                        );
                        if (self.config.order_book_ratio - drag.start_ratio).abs() > 0.001 {
                            ctx.mark_config_dirty();
                        }
                    }
                }
                WidgetAction::ScrollBook(delta_y) => {
                    if let Some(grouped) = &self.grouped_book
                        && !grouped.is_empty
                    {
                        let max_off = grouped.asks.len().max(grouped.bids.len());
                        let next = if delta_y > 0.0 {
                            self.book_scroll_offset.saturating_add(1).min(max_off)
                        } else if delta_y < 0.0 {
                            self.book_scroll_offset.saturating_sub(1)
                        } else {
                            self.book_scroll_offset
                        };
                        if next != self.book_scroll_offset {
                            self.book_scroll_offset = next;
                            dirty.book_body = true;
                        }
                    }
                }
            }
        }

        for event in self.series_channel.drain_events() {
            match event {
                SeriesEvent::Snapshot(snap) | SeriesEvent::LiveUpdate(snap) => {
                    let prev_revision = self.snapshot.as_ref().map_or(0, |s| s.revision);
                    if snap.revision < prev_revision {
                        continue;
                    }
                    self.series_error = None;
                    self.waiting = None;
                    self.config.event_title = Some(snap.title.clone());
                    self.snapshot = Some(snap);
                    self.sync_book_stream(ctx);
                    dirty.toolbar = true;
                    dirty.market_bar = true;
                    dirty.legend = true;
                    dirty.split_layout = true;
                    dirty.chart = true;
                    dirty.book_header = true;
                    dirty.book_body = true;
                    dirty.status = true;
                }
                SeriesEvent::Error(error) => {
                    if let PredictionMarketError::MarketUnloaded { venues } = error {
                        self.streams.stop_all();
                        self.snapshot = None;
                        self.clear_book_state();
                        self.waiting = Some(WaitingState::MarketUnloaded(venues));
                        self.series_error = None;
                        dirty.toolbar = true;
                        dirty.market_bar = true;
                        dirty.legend = true;
                        dirty.split_layout = true;
                        dirty.status = true;
                    } else {
                        self.series_error = Some(error);
                        dirty.status = true;
                    }
                }
            }
        }

        for event in self.book_channel.drain_events() {
            match event {
                BookEvent::Snapshot {
                    book,
                    missing,
                    live_update,
                } => {
                    self.book_loading = false;
                    self.book_error = None;
                    self.book_missing = missing;
                    let has_levels = !book.bids.is_empty() || !book.asks.is_empty();
                    let mult = if has_levels {
                        let settled =
                            settle_grouping(book.tick_size, self.config.order_book_grouping);
                        if settled != self.config.order_book_grouping {
                            self.config.order_book_grouping = settled;
                            ctx.mark_config_dirty();
                        }
                        settled
                    } else {
                        self.config.order_book_grouping
                    };
                    self.book_leg_label = self
                        .snapshot
                        .as_ref()
                        .and_then(|snap| snap.leg_label(&book.leg));
                    self.grouped_book = Some(group_book(&book, mult));
                    self.book_snapshot = Some(book);
                    dirty.book_header = true;
                    dirty.book_body = true;
                    dirty.book_live_flash |= live_update;
                }
                BookEvent::Error(error) => {
                    self.book_loading = false;
                    self.book_error = Some(error);
                    dirty.book_header = true;
                    dirty.book_body = true;
                }
            }
        }

        let viewport = ctx.ui.window.viewport;
        if viewport != self.last_viewport {
            let was_narrow = self.last_viewport.width.value() < NARROW_BREAKPOINT;
            let is_narrow = viewport.width.value() < NARROW_BREAKPOINT;
            self.last_viewport = viewport;
            if was_narrow != is_narrow {
                dirty.toolbar = true;
            }
            dirty.market_bar = true;
            dirty.legend = true;
            dirty.chart = true;
            dirty.book_header = true;
            dirty.book_body = true;
        }

        if let Some(geom) = ctx.ui.window.tree.geometry(self.chart_canvas_box) {
            let size = geom.world_rect.size;
            if size.width.value() > 1.0
                && size.height.value() > 1.0
                && ((size.width.value() - self.last_chart_size.width.value()).abs() > 1.0
                    || (size.height.value() - self.last_chart_size.height.value()).abs() > 1.0)
            {
                self.last_chart_size = size;
                dirty.chart = true;
                dirty.legend = true;
            }
        }

        if let Some(geom) = ctx.ui.window.tree.geometry(self.book_content) {
            let h = geom.world_rect.size.height.value();
            if h > 1.0 && (h - self.last_book_height).abs() > 1.0 {
                self.last_book_height = h;
                dirty.book_body = true;
            }
        }

        if dirty.status {
            self.sync_status_surface(ctx);
        }
        if dirty.split_layout {
            self.sync_split_layout(&mut ctx.ui);
        }
        if dirty.toolbar || dirty.market_bar || dirty.book_header {
            self.render_interactive_bars(ctx, dirty.toolbar, dirty.market_bar, dirty.book_header);
        }
        if dirty.legend {
            self.render_legend(ctx);
        }
        if dirty.chart {
            self.render_chart(ctx);
        }
        if dirty.book_body {
            self.render_book_content(ctx, dirty.book_live_flash);
        }
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.sync_ui(
                &mut ctx.ui,
                &self.dialog_actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_current_state(ctx, self.snapshot.is_some());
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.apply_theme_to_shell(&mut ctx.ui);
        self.sync_status_surface(ctx);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.render_interactive_bars(ctx, true, true, true);
        self.render_legend(ctx);
        self.render_chart(ctx);
        self.render_book_content(ctx, false);
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.mark_presentation_dirty();
            dialog.sync_ui(
                &mut ctx.ui,
                &self.dialog_actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
        }
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        self.snapshot.as_ref()?;
        Some(PredictionMarketWarm {
            event: self.config.event.clone(),
            event_title: self.config.event_title.clone(),
            market: self.config.market.clone(),
            range: self.config.range,
            snapshot: self.snapshot.clone(),
            book_snapshot: self.book_snapshot.clone(),
            book_leg_label: self.book_leg_label.clone(),
            book_missing: self.book_missing,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.streams.stop_all();
        self.dialog_rpc.cancel_all();
        self.series_channel.advance_epoch();
        self.book_channel.advance_epoch();
        self.close_active_popup(&mut ctx.ui);
        if let Some(mut dialog) = self.dialog.take() {
            dialog.close(&mut ctx.ui);
        }
        self.split_drag = None;
    }
}

impl PredictionMarketWidget {
    fn has_loaded_prediction_route(&self, ctx: &WidgetContext<'_>) -> bool {
        let Some(catalog) = ctx.host.service::<dyn CatalogReader>() else {
            return false;
        };
        if loaded_event_venues(catalog.as_ref()).is_empty() {
            return false;
        }
        match &self.config.event {
            Some(event) => is_route_loaded(catalog.as_ref(), &event.route),
            None => true,
        }
    }

    fn supported_book_target(&self) -> Option<PredictionOrderBookTarget> {
        let target = self.snapshot.as_ref()?.book_target()?;
        supports_order_book(&target.event).then_some(target)
    }

    fn shows_book(&self) -> bool {
        self.config.order_book_visible && self.supported_book_target().is_some()
    }

    fn start_for_current_state(&mut self, ctx: &mut WidgetContext<'_>, preserve_content: bool) {
        self.streams.stop_all();
        self.series_channel.advance_epoch();
        self.book_channel.advance_epoch();
        self.close_active_popup(&mut ctx.ui);
        self.open_select = None;
        self.pointer_local_x = None;
        self.series_error = None;
        self.waiting = None;

        if !preserve_content {
            self.snapshot = None;
            self.clear_book_state();
        } else {
            self.book_target_key = None;
        }

        let Some(market_source) = ctx.host.service::<dyn MarketDataSource>() else {
            self.waiting = Some(WaitingState::MarketUnloaded(supported_event_venues()));
            self.snapshot = None;
            self.clear_book_state();
            self.refresh_all_views(ctx);
            return;
        };

        if !self.has_loaded_prediction_route(ctx) {
            let venues = self
                .config
                .event
                .as_ref()
                .map(|event| vec![event.route.venue])
                .unwrap_or_else(supported_event_venues);
            self.waiting = Some(WaitingState::MarketUnloaded(venues));
            self.snapshot = None;
            self.clear_book_state();
            self.refresh_all_views(ctx);
            return;
        }

        let Some(event_ref) = self.config.event.clone() else {
            self.waiting = Some(WaitingState::SelectEvent);
            self.snapshot = None;
            self.clear_book_state();
            self.refresh_all_views(ctx);
            return;
        };

        let sender = self.series_channel.sender();
        let market = self.config.market.clone();
        let range = self.config.range;
        let revisions = Arc::clone(&self.revisions);
        self.streams
            .start_or_replace(StreamSlot::Series, move |_epoch, cancel| {
                run_series_stream(
                    market_source,
                    event_ref,
                    market,
                    range,
                    revisions,
                    cancel,
                    sender,
                )
            });

        if self.snapshot.is_some() {
            self.sync_book_stream(ctx);
        }

        self.refresh_all_views(ctx);
    }

    fn refresh_all_views(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_status_surface(ctx);
        self.sync_split_layout(&mut ctx.ui);
        self.render_interactive_bars(ctx, true, true, true);
        self.render_legend(ctx);
        self.render_chart(ctx);
        self.render_book_content(ctx, false);
    }

    fn sync_book_stream(&mut self, ctx: &WidgetContext<'_>) {
        if !self.config.order_book_visible {
            self.stop_book_stream();
            return;
        }
        let Some(target) = self.supported_book_target() else {
            self.clear_book_state();
            return;
        };
        let key = (target.event.clone(), target.leg.clone());
        if self.book_target_key.as_ref() == Some(&key) {
            return;
        }
        let same_leg = self
            .book_snapshot
            .as_ref()
            .is_some_and(|book| book.leg == target.leg);
        if !same_leg {
            self.book_snapshot = None;
            self.grouped_book = None;
            self.book_missing = false;
            self.book_error = None;
            self.prev_ask_sizes.clear();
            self.prev_bid_sizes.clear();
            self.book_scroll_offset = 0;
        }
        self.book_leg_label = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.leg_label(&target.leg));
        self.book_target_key = Some(key);
        self.book_loading = self.book_snapshot.is_none();

        let Some(market_source) = ctx.host.service::<dyn MarketDataSource>() else {
            self.book_loading = false;
            return;
        };
        self.book_channel.advance_epoch();
        let sender = self.book_channel.sender();
        self.streams
            .start_or_replace(StreamSlot::OrderBook, move |_epoch, cancel| {
                run_order_book_stream(market_source, target, cancel, sender)
            });
    }

    fn stop_book_stream(&mut self) {
        self.streams.stop(&StreamSlot::OrderBook);
        self.book_channel.advance_epoch();
        self.book_target_key = None;
        self.book_loading = false;
        self.split_drag = None;
    }

    fn clear_book_state(&mut self) {
        self.stop_book_stream();
        self.book_snapshot = None;
        self.grouped_book = None;
        self.book_leg_label = None;
        self.book_missing = false;
        self.book_error = None;
        self.prev_ask_sizes.clear();
        self.prev_bid_sizes.clear();
        self.book_scroll_offset = 0;
    }

    fn open_event_dialog(&mut self, ctx: &mut WidgetContext<'_>) {
        let (Some(market_source), Some(catalog)) = (
            ctx.host.service::<dyn MarketDataSource>(),
            ctx.host.service::<dyn CatalogReader>(),
        ) else {
            return;
        };
        let venues = loaded_event_venues(catalog.as_ref());
        if venues.is_empty() {
            return;
        }
        let initial_venue = self
            .config
            .event
            .as_ref()
            .map(|e| e.route.venue)
            .filter(|v| venues.contains(v))
            .unwrap_or(venues[0]);

        self.close_active_popup(&mut ctx.ui);
        self.open_select = None;
        if let Some(mut old) = self.dialog.take() {
            old.close(&mut ctx.ui);
        }

        let mut dialog =
            PredictionEventDialog::new(venues, initial_venue, self.config.event.clone());
        let req = dialog.current_request();
        dialog.sync_ui(
            &mut ctx.ui,
            &self.dialog_actions,
            &ctx.host.dispatcher,
            &ctx.host.language,
        );
        self.dialog = Some(dialog);
        self.dialog_rpc
            .call(DialogRpcSlot::EventsPage, move |cancel| {
                fetch_events_page(market_source, req, cancel)
            });
    }

    fn trigger_dialog_fetch(&mut self, ctx: &WidgetContext<'_>) {
        let Some(dialog) = self.dialog.as_ref() else {
            return;
        };
        let Some(market_source) = ctx.host.service::<dyn MarketDataSource>() else {
            if let Some(dialog) = self.dialog.as_mut() {
                dialog.fail(PredictionMarketError::ServiceUnavailable);
            }
            return;
        };
        let req = dialog.current_request();
        self.dialog_rpc
            .call(DialogRpcSlot::EventsPage, move |cancel| {
                fetch_events_page(market_source, req, cancel)
            });
    }

    fn drain_dialog_rpc(&mut self) {
        for completion in self.dialog_rpc.drain() {
            let Some(dialog) = self.dialog.as_mut() else {
                continue;
            };
            match completion.result {
                Ok(page) => dialog.accept_page(page),
                Err(error) => dialog.fail(error),
            }
        }
    }

    fn drain_dialog_actions(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let queued: Vec<DialogAction> = self.dialog_actions.borrow_mut().drain(..).collect();
        for action in queued {
            match action {
                DialogAction::Close => {
                    self.dialog_rpc.cancel_all();
                    if let Some(mut dialog) = self.dialog.take() {
                        dialog.close(&mut ctx.ui);
                    }
                }
                DialogAction::SelectVenue(venue) => {
                    let changed = self.dialog.as_mut().is_some_and(|d| d.select_venue(venue));
                    if changed {
                        self.trigger_dialog_fetch(ctx);
                    }
                }
                DialogAction::SelectCategory(cat) => {
                    let changed = self.dialog.as_mut().is_some_and(|d| d.select_category(cat));
                    if changed {
                        self.trigger_dialog_fetch(ctx);
                    }
                }
                DialogAction::SearchChanged(query) => {
                    let changed = self.dialog.as_mut().is_some_and(|d| d.set_search(query));
                    if changed {
                        self.trigger_dialog_fetch(ctx);
                    }
                }
                DialogAction::PrevPage => {
                    let changed = self.dialog.as_mut().is_some_and(|d| d.prev_page());
                    if changed {
                        self.trigger_dialog_fetch(ctx);
                    }
                }
                DialogAction::NextPage => {
                    let changed = self.dialog.as_mut().is_some_and(|d| d.next_page());
                    if changed {
                        self.trigger_dialog_fetch(ctx);
                    }
                }
                DialogAction::Retry => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_loading();
                    }
                    self.trigger_dialog_fetch(ctx);
                }
                DialogAction::ScrollList(delta_y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.scroll_list(delta_y);
                    }
                }
                DialogAction::PickEvent { event, title } => {
                    self.dialog_rpc.cancel_all();
                    if let Some(mut dialog) = self.dialog.take() {
                        dialog.close(&mut ctx.ui);
                    }
                    self.config.event = Some(event);
                    self.config.event_title = Some(title);
                    self.config.market = None;
                    ctx.mark_config_dirty();
                    self.start_for_current_state(ctx, false);
                    return true;
                }
            }
        }
        false
    }

    fn sync_status_surface(&mut self, ctx: &mut WidgetContext<'_>) {
        let (state, has_content) = if let Some(waiting) = &self.waiting {
            let notice = match waiting {
                WaitingState::MarketUnloaded(venues) => {
                    market_not_loaded_notice(venues, &ctx.host.language)
                }
                WaitingState::SelectEvent => select_event_notice(&ctx.host.language),
            };
            (WidgetStatusState::Waiting(notice), false)
        } else if let Some(error) = &self.series_error {
            (
                WidgetStatusState::Failed(error.to_failure_spec(&ctx.host.language)),
                self.snapshot.is_some(),
            )
        } else if self.snapshot.is_some() {
            (WidgetStatusState::Ready, true)
        } else {
            (WidgetStatusState::Connecting, false)
        };
        ctx.set_status(state, has_content);
        invalidate_layout(&mut ctx.ui);
    }

    fn apply_theme_to_shell(&self, ui: &mut UiContext<'_>) {
        let palette = ui.theme.palette;
        let _ = ui.window.tree.set_visual_style(
            self.body_root,
            Arc::new(VisualStyle::default().with_background(palette.glass_panel)),
        );
        let line_color = if self.split_drag.is_some() {
            palette.accent_border
        } else {
            palette.divider
        };
        let _ = ui.window.tree.set_visual_style(
            self.splitter_line,
            Arc::new(VisualStyle::default().with_background(line_color)),
        );
        let _ = ui.window.tree.set_visual_style(
            self.book_header_bar,
            Arc::new(VisualStyle::default().with_background(palette.content)),
        );
    }

    fn sync_split_layout(&self, ui: &mut UiContext<'_>) {
        let shows_book = self.shows_book();
        let ratio = clamp_order_book_ratio(self.config.order_book_ratio);
        let splitter_layout = if shows_book {
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(SPLITTER_HEIGHT))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
        } else {
            LayoutStyle::default().display_none()
        };
        let book_layout = if shows_book {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height_percent(ratio)
                .min_height(px(MIN_BOOK_HEIGHT))
                .flex_shrink(0.0)
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = ui
            .window
            .tree
            .set_layout_style(self.splitter_node, Arc::new(splitter_layout));
        let _ = ui
            .window
            .tree
            .set_layout_style(self.book_section, Arc::new(book_layout));
        invalidate_layout(ui);
    }

    fn close_active_popup(&mut self, ui: &mut UiContext<'_>) {
        if let Some((node, pid)) = self.active_popup.take() {
            ui.window.interaction.popups.close(pid);
            remove_subtree_and_cache(ui, node);
        }
    }

    fn reconcile_external_popup_dismiss(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some((node, pid)) = self.active_popup else {
            return;
        };
        let still_open = ctx
            .ui
            .window
            .interaction
            .popups
            .top()
            .is_some_and(|entry| entry.id == pid);
        if !still_open {
            self.active_popup = None;
            self.open_select = None;
            remove_subtree_and_cache(&mut ctx.ui, node);
            self.render_interactive_bars(ctx, true, true, true);
        }
    }

    fn render_interactive_bars(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        render_toolbar: bool,
        render_market_bar: bool,
        render_book_header: bool,
    ) {
        let range_anchor = trigger_rect(&ctx.ui, self.range_trigger);
        let group_anchor = trigger_rect(&ctx.ui, self.group_trigger);
        let market_anchor = trigger_rect(&ctx.ui, self.market_trigger);
        let grouping_anchor = trigger_rect(&ctx.ui, self.grouping_trigger);

        let need_toolbar = render_toolbar || self.open_select == Some(OpenSelect::Range);
        let need_market = render_market_bar
            || matches!(
                self.open_select,
                Some(OpenSelect::MarketGroup | OpenSelect::Market)
            );
        let need_book = render_book_header || self.open_select == Some(OpenSelect::BookGrouping);

        self.close_active_popup(&mut ctx.ui);
        let mut mounted_popup: Option<(NodeId, PopupId)> = None;

        if need_toolbar {
            mounted_popup = mounted_popup.or(self.render_toolbar_bar(ctx, range_anchor));
        }
        if need_market {
            mounted_popup =
                mounted_popup.or(self.render_market_selector_bar(ctx, group_anchor, market_anchor));
        }
        if need_book {
            mounted_popup = mounted_popup.or(self.render_book_header_bar(ctx, grouping_anchor));
        }

        self.active_popup = mounted_popup;
        invalidate_layout(&mut ctx.ui);
    }

    fn render_toolbar_bar(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        range_anchor: LogicalRect,
    ) -> Option<(NodeId, PopupId)> {
        clear_children_and_cache(&mut ctx.ui, self.toolbar_slot);
        let is_narrow = ctx.ui.window.viewport.width.value() < NARROW_BREAKPOINT;
        let market_ready = self.has_loaded_prediction_route(ctx);

        let event_full_label = self
            .snapshot
            .as_ref()
            .map(|s| s.title.clone())
            .or_else(|| self.config.event_title.clone())
            .unwrap_or_else(|| ctx.text("widget.prediction_market.select_event"));
        let max_event_chars = if is_narrow { 10 } else { 24 };
        let event_btn_label = truncate_chars(&event_full_label, max_event_chars);

        let event_q = Rc::clone(&self.actions);
        let event_wake = ctx.host.dispatcher.clone();
        let event_tone = if self.config.event.is_none() {
            ButtonTone::Primary
        } else {
            ButtonTone::Default
        };
        let event_btn = Button::new(event_btn_label)
            .tone(event_tone)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Search)
            .disabled(!market_ready)
            .mount_with(&mut ctx.ui, self.toolbar_slot, move || {
                event_q.borrow_mut().push(WidgetAction::OpenEventDialog);
                event_wake.wake();
            });
        ctx.ui.set_a11y(
            event_btn,
            accesskit::Role::Button,
            format_smolstr!(
                "{}: {event_full_label}",
                ctx.text("widget.prediction_market.select_event")
            ),
            None,
        );

        let range_options: Vec<SelectOption> = PredictionRange::ALL
            .iter()
            .map(|&r| SelectOption::new(range_id(r), range_label(r, &ctx.host.language)))
            .collect();
        let range_selected = PredictionRange::ALL
            .iter()
            .position(|&r| r == self.config.range)
            .or(Some(PredictionRange::ALL.len() - 1));
        let range_current = range_label(self.config.range, &ctx.host.language);
        let range_open = self.open_select == Some(OpenSelect::Range);
        let range_w = if is_narrow { 56.0 } else { 68.0 };

        let q_toggle_range = Rc::clone(&self.actions);
        let wake_toggle_range = ctx.host.dispatcher.clone();
        let q_select_range = Rc::clone(&self.actions);
        let wake_select_range = ctx.host.dispatcher.clone();
        let (range_trigger, range_popup) = Select::new(range_options, range_selected)
            .size(ControlSize::Xs)
            .width(px(range_w))
            .disabled(!market_ready)
            .open(range_open, range_anchor)
            .mount_with(
                &mut ctx.ui,
                self.toolbar_slot,
                move || {
                    q_toggle_range
                        .borrow_mut()
                        .push(WidgetAction::ToggleSelect(OpenSelect::Range));
                    wake_toggle_range.wake();
                },
                move |idx| {
                    q_select_range
                        .borrow_mut()
                        .push(WidgetAction::SelectRange(idx));
                    wake_select_range.wake();
                },
            );
        ctx.ui.set_a11y(
            range_trigger,
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {range_current}",
                ctx.text("widget.prediction_market.timeframe")
            ),
            Some(range_current),
        );
        self.range_trigger = Some(range_trigger);

        if self.supported_book_target().is_some() {
            let book_label = ctx.text("widget.prediction_market.book.title");
            let q_toggle_book = Rc::clone(&self.actions);
            let wake_toggle_book = ctx.host.dispatcher.clone();
            if is_narrow {
                IconButton::new(IconName::Layers, book_label)
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .active(self.config.order_book_visible)
                    .mount_with(&mut ctx.ui, self.toolbar_slot, move || {
                        q_toggle_book
                            .borrow_mut()
                            .push(WidgetAction::ToggleOrderBook);
                        wake_toggle_book.wake();
                    });
            } else {
                let btn = Button::new(book_label.clone())
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .leading_icon(IconName::Layers)
                    .active(self.config.order_book_visible)
                    .mount_with(&mut ctx.ui, self.toolbar_slot, move || {
                        q_toggle_book
                            .borrow_mut()
                            .push(WidgetAction::ToggleOrderBook);
                        wake_toggle_book.wake();
                    });
                ctx.ui
                    .set_a11y(btn, accesskit::Role::Button, book_label, None);
            }
        }

        range_popup
    }

    fn render_market_selector_bar(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        group_anchor: LogicalRect,
        market_anchor: LogicalRect,
    ) -> Option<(NodeId, PopupId)> {
        clear_children_and_cache(&mut ctx.ui, self.market_bar);
        self.group_trigger = None;
        self.market_trigger = None;

        let Some(snapshot) = self.snapshot.as_ref() else {
            let _ = ctx.ui.window.tree.set_layout_style(
                self.market_bar,
                Arc::new(LayoutStyle::default().display_none()),
            );
            return None;
        };
        let Some(selected) = snapshot.selected_choice(self.config.market.as_ref()) else {
            let _ = ctx.ui.window.tree.set_layout_style(
                self.market_bar,
                Arc::new(LayoutStyle::default().display_none()),
            );
            return None;
        };

        let groups = snapshot.market_groups();
        let markets_in_group: Vec<_> = snapshot
            .markets_in_group(selected.group.key.as_str())
            .collect();
        if groups.len() <= 1 && markets_in_group.len() <= 1 {
            let _ = ctx.ui.window.tree.set_layout_style(
                self.market_bar,
                Arc::new(LayoutStyle::default().display_none()),
            );
            return None;
        }

        let _ = ctx.ui.window.tree.set_layout_style(
            self.market_bar,
            Arc::new(
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(MARKET_BAR_HEIGHT))
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .gap(px(6.0), px(0.0))
                    .overflow_hidden(),
            ),
        );

        let is_narrow = ctx.ui.window.viewport.width.value() < NARROW_BREAKPOINT;
        let mut popup: Option<(NodeId, PopupId)> = None;

        if groups.len() > 1 {
            let group_w = if is_narrow { 112.0 } else { 156.0 };
            let max_chars = if is_narrow { 11 } else { 18 };
            let options: Vec<SelectOption> = groups
                .iter()
                .map(|g| SelectOption::new(g.key.clone(), truncate_chars(&g.label, max_chars)))
                .collect();
            let chosen_idx = groups
                .iter()
                .position(|g| g.key == selected.group.key)
                .or(Some(0));
            let q_toggle = Rc::clone(&self.actions);
            let wake_toggle = ctx.host.dispatcher.clone();
            let q_select = Rc::clone(&self.actions);
            let wake_select = ctx.host.dispatcher.clone();
            let (trigger, p) = Select::new(options, chosen_idx)
                .size(ControlSize::Xs)
                .width(px(group_w))
                .open(
                    self.open_select == Some(OpenSelect::MarketGroup),
                    group_anchor,
                )
                .mount_with(
                    &mut ctx.ui,
                    self.market_bar,
                    move || {
                        q_toggle
                            .borrow_mut()
                            .push(WidgetAction::ToggleSelect(OpenSelect::MarketGroup));
                        wake_toggle.wake();
                    },
                    move |idx| {
                        q_select
                            .borrow_mut()
                            .push(WidgetAction::SelectMarketGroup(idx));
                        wake_select.wake();
                    },
                );
            ctx.ui.set_a11y(
                trigger,
                accesskit::Role::ComboBox,
                format_smolstr!(
                    "{}: {}",
                    ctx.text("widget.prediction_market.select_market_group"),
                    selected.group.label
                ),
                Some(selected.group.label.clone()),
            );
            self.group_trigger = Some(trigger);
            popup = popup.or(p);
        }

        let market_w = if is_narrow { 132.0 } else { 196.0 };
        let max_chars = if is_narrow { 14 } else { 24 };
        let market_options: Vec<SelectOption> = markets_in_group
            .iter()
            .map(|c| {
                SelectOption::new(
                    c.market.market_id.clone(),
                    truncate_chars(&c.label, max_chars),
                )
            })
            .collect();
        let chosen_market = markets_in_group
            .iter()
            .position(|c| c.market == selected.market)
            .or(Some(0));
        let q_toggle = Rc::clone(&self.actions);
        let wake_toggle = ctx.host.dispatcher.clone();
        let q_select = Rc::clone(&self.actions);
        let wake_select = ctx.host.dispatcher.clone();
        let (trigger, p) = Select::new(market_options, chosen_market)
            .size(ControlSize::Xs)
            .width(px(market_w))
            .open(self.open_select == Some(OpenSelect::Market), market_anchor)
            .mount_with(
                &mut ctx.ui,
                self.market_bar,
                move || {
                    q_toggle
                        .borrow_mut()
                        .push(WidgetAction::ToggleSelect(OpenSelect::Market));
                    wake_toggle.wake();
                },
                move |idx| {
                    q_select.borrow_mut().push(WidgetAction::SelectMarket(idx));
                    wake_select.wake();
                },
            );
        ctx.ui.set_a11y(
            trigger,
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {}",
                ctx.text("widget.prediction_market.select_market"),
                selected.label
            ),
            Some(selected.label.clone()),
        );
        self.market_trigger = Some(trigger);
        popup.or(p)
    }

    fn render_book_header_bar(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        grouping_anchor: LogicalRect,
    ) -> Option<(NodeId, PopupId)> {
        clear_children_and_cache(&mut ctx.ui, self.book_header_bar);
        self.grouping_trigger = None;

        if !self.shows_book() {
            return None;
        }

        let left = ctx.ui.mount_box(
            self.book_header_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.mount_text(
            left,
            ctx.text("widget.prediction_market.book.title"),
            TextRole::Label,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        if let Some(leg_label) = &self.book_leg_label {
            Badge::new(truncate_chars(leg_label, 14))
                .tone(BadgeTone::Accent)
                .mount(&mut ctx.ui, left);
        }

        let book = self.book_snapshot.as_ref()?;
        let has_levels = !book.bids.is_empty() || !book.asks.is_empty();
        if !has_levels {
            return None;
        }
        let steps = grouping_steps(book.tick_size);
        if steps.len() <= 1 {
            return None;
        }

        let settled = settle_grouping(book.tick_size, self.config.order_book_grouping);
        let options: Vec<SelectOption> = steps
            .iter()
            .map(|(mult, label)| SelectOption::new(format_smolstr!("{mult}"), label.clone()))
            .collect();
        let selected_idx = steps
            .iter()
            .position(|(mult, _)| *mult == settled)
            .or(Some(0));
        let current_label = selected_idx
            .and_then(|idx| options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| format_smolstr!("{settled}"));

        let is_narrow = ctx.ui.window.viewport.width.value() < NARROW_BREAKPOINT;
        let width = if is_narrow { 72.0 } else { 88.0 };
        let q_toggle = Rc::clone(&self.actions);
        let wake_toggle = ctx.host.dispatcher.clone();
        let q_select = Rc::clone(&self.actions);
        let wake_select = ctx.host.dispatcher.clone();
        let (trigger, popup) = Select::new(options, selected_idx)
            .size(ControlSize::Xs)
            .width(px(width))
            .open(
                self.open_select == Some(OpenSelect::BookGrouping),
                grouping_anchor,
            )
            .mount_with(
                &mut ctx.ui,
                self.book_header_bar,
                move || {
                    q_toggle
                        .borrow_mut()
                        .push(WidgetAction::ToggleSelect(OpenSelect::BookGrouping));
                    wake_toggle.wake();
                },
                move |idx| {
                    q_select
                        .borrow_mut()
                        .push(WidgetAction::SelectBookGrouping(idx));
                    wake_select.wake();
                },
            );
        ctx.ui.set_a11y(
            trigger,
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {current_label}",
                ctx.text("widget.prediction_market.book.price_grouping")
            ),
            Some(current_label),
        );
        self.grouping_trigger = Some(trigger);
        popup
    }

    fn render_legend(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.legend_bar);
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };

        let avail_w = ctx
            .ui
            .window
            .tree
            .geometry(self.legend_bar)
            .map(|g| g.world_rect.size.width.value())
            .filter(|&w| w > 1.0)
            .unwrap_or_else(|| (ctx.ui.window.viewport.width.value() - 24.0).max(120.0));

        let max_items = ((avail_w / 128.0).floor() as usize).clamp(1, snapshot.series.len().max(1));
        let shown = snapshot.series.len().min(max_items);
        let hidden = snapshot.series.len().saturating_sub(shown) + snapshot.omitted;

        for line in snapshot.series.iter().take(shown) {
            let color = series_color(&ctx.ui.theme, line.color_index);
            let item = ctx.ui.mount_box(
                self.legend_bar,
                LayoutStyle::default()
                    .row()
                    .flex_shrink(0.0)
                    .align_center()
                    .gap(px(5.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.ui.mount_box(
                item,
                LayoutStyle::default()
                    .size(px(7.0), px(7.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(color)
                    .with_radius(px(4.0)),
            );
            let short = truncate_chars(&line.label, 12);
            let label = match line.latest {
                Some(prob) => format_smolstr!("{short} {:.0}%", fraction_to_percent(prob)),
                None => short,
            };
            ctx.ui.mount_text(
                item,
                label,
                TextRole::Micro,
                ctx.ui.theme.palette.text_secondary,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        if hidden > 0 {
            let more = i18n::t!(
                ctx.host.language.translate(),
                "widget.prediction_market.more_lines",
                count = hidden
            );
            ctx.ui.mount_text(
                self.legend_bar,
                more,
                TextRole::Micro,
                ctx.ui.theme.palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }
        clear_layout_cache_recursive(&mut ctx.ui, self.legend_bar);
    }

    fn render_chart(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.chart_canvas_box);

        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };

        if !snapshot.has_points() {
            EmptyState::new(ctx.text("common.no_data"))
                .icon(Some(IconName::Activity))
                .mount(&mut ctx.ui, self.chart_canvas_box);
            clear_layout_cache_recursive(&mut ctx.ui, self.chart_canvas_box);
            return;
        }

        let (canvas_w, canvas_h) = self.resolve_chart_dimensions(&ctx.ui);
        let built = build_probability_chart(ProbabilityChartInput {
            snapshot,
            canvas_w,
            canvas_h,
            pointer_local_x: self.pointer_local_x,
            time_zone: self.last_time_zone,
            theme: &ctx.ui.theme,
            lang: &ctx.host.language,
        });

        let plot_body_h = (canvas_h - 24.0).max(24.0);
        let plot_body = ctx.ui.mount_box(
            self.chart_canvas_box,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(24.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let x_axis_bar = ctx.ui.mount_box(
            self.chart_canvas_box,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(24.0))
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        ctx.ui.mount_chart(
            plot_body,
            built.content,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(canvas_w), px(plot_body_h)),
        );

        let muted = ctx.ui.theme.palette.text_muted;
        let mut y_style = ctx.ui.theme.text_style(TextRole::Micro, muted);
        y_style.align = TextAlign::End;
        y_style.wrap = TextWrap::NoWrap;
        y_style.max_lines = Some(1);

        let label_x = (built.plot.x + built.plot.width + 4.0).min((canvas_w - 40.0).max(0.0));
        let mut last_y = f32::INFINITY;
        for tick in built.y_ticks.iter().rev() {
            let top = (tick.y - 6.0).clamp(2.0, (plot_body_h - 14.0).max(2.0));
            if (last_y - top).abs() < 16.0 {
                continue;
            }
            last_y = top;
            ctx.ui.mount_text_styled(
                plot_body,
                tick.label.clone(),
                y_style.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(label_x), px(top))
                    .width(px(38.0)),
            );
        }

        let mut x_style = ctx.ui.theme.text_style(TextRole::Micro, muted);
        x_style.align = TextAlign::Center;
        x_style.wrap = TextWrap::NoWrap;
        x_style.overflow = TextOverflow::Clip;
        x_style.max_lines = Some(1);

        let mut last_right = f32::NEG_INFINITY;
        for tick in &built.x_ticks {
            let box_w = 78.0_f32;
            let left = (tick.x - box_w * 0.5).clamp(
                built.plot.x,
                (built.plot.x + built.plot.width - box_w).max(built.plot.x),
            );
            if left < last_right + 8.0 {
                continue;
            }
            last_right = left + box_w;
            ctx.ui.mount_text_styled(
                x_axis_bar,
                tick.label.clone(),
                x_style.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(left), px(5.0))
                    .width(px(box_w)),
            );
        }

        if let Some(tip) = &built.tooltip {
            mount_clamped_tooltip(
                &mut ctx.ui,
                plot_body,
                PlotTooltipPlacement {
                    container_w: (built.plot.x + built.plot.width).max(200.0),
                    container_h: (built.plot.y + built.plot.height).max(40.0),
                    anchor_x: tip.anchor_x,
                    anchor_y: tip.anchor_y,
                },
                tip.title.clone(),
                &tip.lines,
            );
        }

        set_subtree_pointer_transparent(&mut ctx.ui, plot_body);
        set_subtree_pointer_transparent(&mut ctx.ui, x_axis_bar);

        clear_layout_cache_recursive(&mut ctx.ui, self.chart_canvas_box);
        ctx.ui.window.mark_scene_dirty();
    }

    fn resolve_chart_dimensions(&self, ui: &UiContext<'_>) -> (f32, f32) {
        if let Some(geom) = ui.window.tree.geometry(self.chart_canvas_box)
            && geom.world_rect.size.width.value() > 1.0
            && geom.world_rect.size.height.value() > 1.0
        {
            return (
                geom.world_rect.size.width.value(),
                geom.world_rect.size.height.value(),
            );
        }
        let vp = ui.window.viewport;
        let header_bottom = ui
            .window
            .tree
            .parent(self.toolbar_slot)
            .and_then(|hdr| ui.window.tree.geometry(hdr))
            .map(|g| g.world_rect.origin.y.value() + g.world_rect.size.height.value())
            .unwrap_or_else(|| ui.theme.density.header_height.value() + 1.0);
        let market_bar_h = if self.has_market_bar() {
            MARKET_BAR_HEIGHT
        } else {
            0.0
        };
        let avail_h = (vp.height.value() - header_bottom - market_bar_h - LEGEND_BAR_HEIGHT)
            .max(MIN_CHART_HEIGHT);
        let chart_h = if self.shows_book() {
            let ratio = clamp_order_book_ratio(self.config.order_book_ratio);
            let book_h = (avail_h * ratio).max(MIN_BOOK_HEIGHT);
            (avail_h - book_h - SPLITTER_HEIGHT).max(MIN_CHART_HEIGHT)
        } else {
            avail_h
        };
        let chart_w = ui
            .window
            .tree
            .parent(self.toolbar_slot)
            .and_then(|hdr| ui.window.tree.geometry(hdr))
            .map(|g| g.world_rect.size.width.value())
            .filter(|&w| w > 1.0)
            .unwrap_or_else(|| (vp.width.value() - 4.0).max(160.0));
        (chart_w, chart_h)
    }

    fn has_market_bar(&self) -> bool {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return false;
        };
        let Some(selected) = snapshot.selected_choice(self.config.market.as_ref()) else {
            return false;
        };
        let groups = snapshot.market_groups();
        let markets_in_group = snapshot
            .markets_in_group(selected.group.key.as_str())
            .count();
        groups.len() > 1 || markets_in_group > 1
    }

    fn render_book_content(&mut self, ctx: &mut WidgetContext<'_>, allow_flash: bool) {
        clear_children_and_cache(&mut ctx.ui, self.book_content);

        if !self.shows_book() {
            return;
        }

        if self.book_loading && self.grouped_book.is_none() && self.book_error.is_none() {
            let loading = ctx.ui.mount_box(
                self.book_content,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(6.0)),
                VisualStyle::default(),
            );
            Spinner::new(px(16.0)).mount(&mut ctx.ui, loading);
            ctx.ui.mount_text(
                loading,
                ctx.text("common.loading"),
                TextRole::Meta,
                ctx.ui.theme.palette.text_muted,
                LayoutStyle::default(),
            );
            clear_layout_cache_recursive(&mut ctx.ui, self.book_content);
            return;
        }

        if let Some(error) = &self.book_error
            && self.grouped_book.is_none()
        {
            let err_box = ctx.ui.mount_box(
                self.book_content,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(6.0))
                    .padding(LogicalEdges::all(px(8.0))),
                VisualStyle::default(),
            );
            EmptyState::new(error.localized_message(&ctx.host.language))
                .icon(Some(IconName::AlertTriangle))
                .mount(&mut ctx.ui, err_box);
            let q = Rc::clone(&self.actions);
            let wake = ctx.host.dispatcher.clone();
            Button::new(ctx.text("common.retry"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx.ui, err_box, move || {
                    q.borrow_mut().push(WidgetAction::RetryBook);
                    wake.wake();
                });
            clear_layout_cache_recursive(&mut ctx.ui, self.book_content);
            return;
        }

        let Some(grouped) = self.grouped_book.clone() else {
            EmptyState::new(ctx.text("common.no_data"))
                .icon(Some(IconName::Layers))
                .mount(&mut ctx.ui, self.book_content);
            clear_layout_cache_recursive(&mut ctx.ui, self.book_content);
            return;
        };

        if let Some(error) = &self.book_error {
            let banner_wrap = ctx.ui.mount_box(
                self.book_content,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::xy(px(6.0), px(3.0))),
                VisualStyle::default(),
            );
            let banner = AlertBanner::new(
                error.localized_message(&ctx.host.language),
                AlertTone::Danger,
            )
            .mount(&mut ctx.ui, banner_wrap);
            let q = Rc::clone(&self.actions);
            let wake = ctx.host.dispatcher.clone();
            Button::new(ctx.text("common.retry"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx.ui, banner, move || {
                    q.borrow_mut().push(WidgetAction::RetryBook);
                    wake.wake();
                });
        }

        if self.book_missing || grouped.is_empty {
            EmptyState::new(ctx.text("common.no_data"))
                .icon(Some(IconName::Layers))
                .mount(&mut ctx.ui, self.book_content);
            clear_layout_cache_recursive(&mut ctx.ui, self.book_content);
            return;
        }

        let palette = ctx.ui.theme.palette;
        let col_header = ctx.ui.mount_box(
            self.book_content,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(BOOK_COL_HEADER_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let mut start_style = ctx.ui.theme.text_style(TextRole::Micro, palette.text_muted);
        start_style.align = TextAlign::Start;
        let mut end_style = ctx.ui.theme.text_style(TextRole::Micro, palette.text_muted);
        end_style.align = TextAlign::End;

        let p_lbl = ctx.text("widget.prediction_market.book.price");
        let p_node = ctx.ui.mount_text_styled(
            col_header,
            p_lbl.clone(),
            start_style,
            LayoutStyle::default().flex_grow(1.1).min_width(px(0.0)),
        );
        ctx.ui
            .set_a11y(p_node, accesskit::Role::ColumnHeader, p_lbl, None);

        let s_lbl = ctx.text("widget.prediction_market.book.shares");
        let s_node = ctx.ui.mount_text_styled(
            col_header,
            s_lbl.clone(),
            end_style.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        ctx.ui
            .set_a11y(s_node, accesskit::Role::ColumnHeader, s_lbl, None);

        let t_lbl = ctx.text("widget.prediction_market.book.total");
        let t_node = ctx.ui.mount_text_styled(
            col_header,
            t_lbl.clone(),
            end_style,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        ctx.ui
            .set_a11y(t_node, accesskit::Role::ColumnHeader, t_lbl, None);

        ctx.ui.mount_box(
            self.book_content,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(palette.divider),
        );

        let side_cap = self.compute_book_side_capacity(&ctx.ui);
        let asks_cap = side_cap.min(grouped.asks.len());
        let bids_cap = side_cap.min(grouped.bids.len());

        let asks_start = self
            .book_scroll_offset
            .min(grouped.asks.len().saturating_sub(asks_cap));
        let asks_end = (asks_start + asks_cap).min(grouped.asks.len());

        let asks_slot = ctx.ui.mount_box(
            self.book_content,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .justify_end()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_a11y(
            asks_slot,
            accesskit::Role::List,
            SmolStr::new_static("Asks"),
            None,
        );

        for level in grouped.asks[asks_start..asks_end].iter().rev() {
            let mut row = DepthRow::new(
                level.price_text.clone(),
                level.size_text.clone(),
                level.total_text.clone(),
                level.depth_ratio,
                DepthSide::Ask,
            );
            if allow_flash && self.prev_ask_sizes.get(&level.price) != Some(&level.size) {
                row = row.flash(false);
            }
            let node = row.mount(&mut ctx.ui, asks_slot);
            ctx.ui.set_a11y(
                node,
                accesskit::Role::ListItem,
                format_smolstr!("Ask {} {}", level.price_text, level.size_text),
                None,
            );
        }

        let spread_bar = ctx.ui.mount_box(
            self.book_content,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(BOOK_SPREAD_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(palette.content)
                .with_border(px(1.0), palette.divider),
        );
        ctx.ui.set_a11y(
            spread_bar,
            accesskit::Role::Status,
            SmolStr::new_static("Spread"),
            grouped.spread_text.clone(),
        );

        let last_text = grouped
            .last_text
            .as_ref()
            .map(|price| {
                i18n::t!(
                    ctx.host.language.translate(),
                    "widget.prediction_market.book.last",
                    price = price
                )
            })
            .unwrap_or_else(|| SmolStr::new_static(""));
        if !last_text.is_empty() {
            ctx.ui.mount_text(
                spread_bar,
                last_text,
                TextRole::Micro,
                palette.text_primary,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }
        if let Some(spread) = &grouped.spread_text {
            let spread_label = i18n::t!(
                ctx.host.language.translate(),
                "widget.prediction_market.book.spread",
                spread = spread
            );
            ctx.ui.mount_text(
                spread_bar,
                spread_label,
                TextRole::Micro,
                palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        let bids_start = self
            .book_scroll_offset
            .min(grouped.bids.len().saturating_sub(bids_cap));
        let bids_end = (bids_start + bids_cap).min(grouped.bids.len());

        let bids_slot = ctx.ui.mount_box(
            self.book_content,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_a11y(
            bids_slot,
            accesskit::Role::List,
            SmolStr::new_static("Bids"),
            None,
        );

        for level in &grouped.bids[bids_start..bids_end] {
            let mut row = DepthRow::new(
                level.price_text.clone(),
                level.size_text.clone(),
                level.total_text.clone(),
                level.depth_ratio,
                DepthSide::Bid,
            );
            if allow_flash && self.prev_bid_sizes.get(&level.price) != Some(&level.size) {
                row = row.flash(true);
            }
            let node = row.mount(&mut ctx.ui, bids_slot);
            ctx.ui.set_a11y(
                node,
                accesskit::Role::ListItem,
                format_smolstr!("Bid {} {}", level.price_text, level.size_text),
                None,
            );
        }

        self.prev_ask_sizes.clear();
        for level in &grouped.asks {
            self.prev_ask_sizes.insert(level.price, level.size);
        }
        self.prev_bid_sizes.clear();
        for level in &grouped.bids {
            self.prev_bid_sizes.insert(level.price, level.size);
        }

        clear_layout_cache_recursive(&mut ctx.ui, self.book_content);
        ctx.ui.window.mark_scene_dirty();
    }

    fn compute_book_side_capacity(&self, ui: &UiContext<'_>) -> usize {
        let row_h = ui.theme.density.row_height.value().max(18.0);
        let content_h = ui
            .window
            .tree
            .geometry(self.book_content)
            .map(|g| g.world_rect.size.height.value())
            .filter(|&h| h > 1.0)
            .unwrap_or_else(|| {
                let vp_h = ui.window.viewport.height.value();
                let pane_h =
                    ui.theme.density.header_height.value() + MARKET_BAR_HEIGHT + LEGEND_BAR_HEIGHT;
                let avail = (vp_h - pane_h).max(MIN_BOOK_HEIGHT);
                (avail * clamp_order_book_ratio(self.config.order_book_ratio) - BOOK_HEADER_HEIGHT)
                    .max(40.0)
            });
        let banner_h = if self.book_error.is_some() { 38.0 } else { 0.0 };
        let usable =
            (content_h - BOOK_COL_HEADER_HEIGHT - BOOK_SPREAD_HEIGHT - banner_h - 2.0).max(0.0);
        let side_h = (usable * 0.5).floor();
        ((side_h / row_h).floor() as usize).min(32)
    }
}

fn wire_chart_events(
    ui: &mut UiContext<'_>,
    node: NodeId,
    actions: &WidgetActionQueue,
    dispatcher: &ui_core::platform::Dispatcher,
) {
    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    ui.window
        .interaction
        .on_event(node, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                q.borrow_mut()
                    .push(WidgetAction::ChartPointerMove(position));
                wake.wake();
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                q.borrow_mut().push(WidgetAction::ChartPointerLeave);
                wake.wake();
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });
}

fn wire_splitter_events(
    ui: &mut UiContext<'_>,
    splitter: NodeId,
    split_area: NodeId,
    actions: &WidgetActionQueue,
    dispatcher: &ui_core::platform::Dispatcher,
) {
    let q_t = Rc::clone(actions);
    let wake_t = dispatcher.clone();
    ui.window
        .interaction
        .on_event(splitter, EventPhase::Target, move |ev, win| {
            match ev.event {
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    win.capture_pointer(splitter);
                    q_t.borrow_mut()
                        .push(WidgetAction::SplitDragStart(position));
                    wake_t.wake();
                    Propagation::Stop
                }
                RoutedEvent::PointerMove { position, .. } => {
                    q_t.borrow_mut().push(WidgetAction::SplitDragMove(position));
                    wake_t.wake();
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
                | RoutedEvent::PointerCancel => {
                    q_t.borrow_mut().push(WidgetAction::SplitDragEnd);
                    wake_t.wake();
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            }
        });

    let q_b = Rc::clone(actions);
    let wake_b = dispatcher.clone();
    ui.window
        .interaction
        .on_event(split_area, EventPhase::Bubble, move |ev, _| {
            match ev.event {
                RoutedEvent::PointerMove { position, .. } => {
                    q_b.borrow_mut().push(WidgetAction::SplitDragMove(position));
                    wake_b.wake();
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
                | RoutedEvent::PointerCancel => {
                    q_b.borrow_mut().push(WidgetAction::SplitDragEnd);
                    wake_b.wake();
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            }
        });
}

fn wire_book_scroll(
    ui: &mut UiContext<'_>,
    book_content: NodeId,
    actions: &WidgetActionQueue,
    dispatcher: &ui_core::platform::Dispatcher,
) {
    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    ui.window
        .interaction
        .on_event(book_content, EventPhase::Bubble, move |ev, _| {
            if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                q.borrow_mut().push(WidgetAction::ScrollBook(delta_y));
                wake.wake();
                return Propagation::Stop;
            }
            Propagation::Continue
        });
}

fn combined_catalog_gen(ctx: &WidgetContext<'_>) -> u64 {
    let host_gen = ctx.host.catalog.generation();
    let reader_gen = ctx
        .host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation());
    host_gen ^ reader_gen.rotate_left(17)
}

fn trigger_rect(ui: &UiContext<'_>, node: Option<NodeId>) -> LogicalRect {
    node.and_then(|id| ui.window.tree.geometry(id))
        .map(|g| g.world_rect)
        .unwrap_or(LogicalRect::ZERO)
}

fn invalidate_layout(ui: &mut UiContext<'_>) {
    ui.window.layout = LayoutStore::new();
    ui.window.mark_scene_dirty();
}

fn set_subtree_pointer_transparent(ui: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Ok(rare) = ui.window.tree.rare_mut(node) {
            rare.pointer_transparent = true;
        }
        let mut child = ui.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.tree.next_sibling(c);
        }
    }
}
