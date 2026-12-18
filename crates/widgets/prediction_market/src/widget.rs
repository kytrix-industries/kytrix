use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, atomic::AtomicU64},
};

use ahash::AHashMap;
use data_core::decimal::Decimal;
use i18n::locale::Locale;
use market_model::{
    ports::{CatalogReader, MarketDataSource},
    prediction::{
        PredictionEventRef, PredictionEventsPage, PredictionLegRef, PredictionOrderBook,
        PredictionRange,
    },
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectOption, SelectTone},
    },
    event::PointerButton,
    finance::{
        depth_bar::{DepthRow, DepthSide},
        plot_frame::{PlotTooltipPlacement, mount_clamped_tooltip},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::EmptyState},
    math::{LogicalEdges, LogicalPoint, LogicalSize, px, scale_logical_length},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};
use widget::{
    async_bridge::{KeyedRpcRunner, StreamScope, WidgetChannel},
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::{PaneHeaderSlots, mount_split_header},
    identity::WidgetId,
    persistence::WidgetConfigSchemaVersion,
    status::WidgetStatusState,
};

use crate::{
    book::{GroupedPredictionBook, group_book, grouping_steps, settle_grouping},
    chart::{ProbabilityChartInput, build_probability_chart, fraction_to_percent, series_color},
    config::{
        MAX_ORDER_BOOK_RATIO, MIN_ORDER_BOOK_RATIO, PredictionMarketConfig, clamp_order_book_ratio,
    },
    dialog::{
        DialogAction, DialogActionQueue, PredictionEventDialog, clear_children_and_cache,
        clear_layout_cache_recursive,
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

#[derive(Clone, Debug)]
enum WidgetAction {
    OpenEventDialog,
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
    SetBookScroll(usize),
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
    header_slot: NodeId,
    header_slots: PaneHeaderSlots,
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
    book_rows: NodeId,
    book_scrollbar: OverlayScrollbarHandle,
    book_row_h: Rc<Cell<f32>>,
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
            VisualStyle::default(),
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
        ctx.ui.window.set_pointer_transparent(splitter_line, true);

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
            VisualStyle::default().with_background(palette.section_card),
        );

        let book_content = ctx.ui.mount_box(
            book_section,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let book_rows = ctx.ui.mount_box(
            book_content,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let eff_book_row_h = effective_book_row_height(ctx.ui.window, &ctx.ui.theme);
        let book_row_h = Rc::new(Cell::new(eff_book_row_h));
        let row_h_cb = Rc::clone(&book_row_h);
        let sb_q = Rc::clone(&actions);
        let sb_wake = ctx.host.dispatcher.clone();
        let book_scrollbar =
            OverlayScrollbar::vertical().mount(&mut ctx.ui, book_content, move |next_off| {
                let row_h = row_h_cb.get().max(1.0);
                let row_idx = (next_off / row_h).round().max(0.0) as usize;
                sb_q.borrow_mut().push(WidgetAction::SetBookScroll(row_idx));
                sb_wake.wake();
            });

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

        let header_slots = mount_split_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            header_slot: init.header_slot,
            header_slots,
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
            book_rows,
            book_scrollbar,
            book_row_h,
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
            dialog: None,
            actions,
            dialog_actions,
            seen_catalog_gen: combined_catalog_gen(ctx),
            last_language: ctx.host.language.current(),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            last_viewport: ctx.ui.window.viewport(),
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
                WidgetAction::SelectRange(idx) => {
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
                            .node_geometry(self.chart_canvas_box)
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
                            .node_geometry(self.split_area)
                            .map_or(0.0, |g| g.world_rect.size.height.value());
                        if area_h > 1.0 {
                            self.split_drag = Some(SplitDragState {
                                start_y: pos.y.value(),
                                start_ratio: clamp_order_book_ratio(self.config.order_book_ratio),
                                area_height: area_h,
                            });
                            ctx.ui.window.capture_pointer(self.splitter_node);
                            let accent = ctx.ui.theme.palette.accent_border;
                            ctx.ui.set_visual_style(
                                self.splitter_line,
                                VisualStyle::default().with_background(accent),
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
                        ctx.ui.window.release_pointer(self.splitter_node);
                        let divider = ctx.ui.theme.palette.divider;
                        ctx.ui.set_visual_style(
                            self.splitter_line,
                            VisualStyle::default().with_background(divider),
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
                        let side_cap = self.compute_book_side_capacity(&ctx.ui);
                        let max_off = grouped
                            .asks
                            .len()
                            .max(grouped.bids.len())
                            .saturating_sub(side_cap);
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
                WidgetAction::SetBookScroll(next_off) => {
                    if let Some(grouped) = &self.grouped_book
                        && !grouped.is_empty
                    {
                        let side_cap = self.compute_book_side_capacity(&ctx.ui);
                        let max_off = grouped
                            .asks
                            .len()
                            .max(grouped.bids.len())
                            .saturating_sub(side_cap);
                        let next = next_off.min(max_off);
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

        let viewport = ctx.ui.window.viewport();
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

        if let Some(geom) = ctx.ui.window.node_geometry(self.chart_canvas_box) {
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

        if let Some(geom) = ctx.ui.window.node_geometry(self.book_content) {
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

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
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
        clear_children_and_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_cache(&mut ctx.ui, self.market_bar);
        clear_children_and_cache(&mut ctx.ui, self.book_header_bar);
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
                DialogAction::SetScrollY(y) => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.set_scroll_y(y);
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
        ui.set_visual_style(self.body_root, VisualStyle::default());
        let line_color = if self.split_drag.is_some() {
            palette.accent_border
        } else {
            palette.divider
        };
        ui.set_visual_style(
            self.splitter_line,
            VisualStyle::default().with_background(line_color),
        );
        ui.set_visual_style(
            self.book_header_bar,
            VisualStyle::default().with_background(palette.section_card),
        );
        self.book_row_h
            .set(effective_book_row_height(ui.window, &ui.theme));
        self.book_scrollbar.sync_theme(ui.window, &ui.theme);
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
        ui.set_layout_style(self.splitter_node, splitter_layout);
        ui.set_layout_style(self.book_section, book_layout);
        invalidate_layout(ui);
    }

    fn render_interactive_bars(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        render_toolbar: bool,
        render_market_bar: bool,
        render_book_header: bool,
    ) {
        if render_toolbar {
            self.render_toolbar_bar(ctx);
        }
        if render_market_bar {
            self.render_market_selector_bar(ctx);
        }
        if render_book_header {
            self.render_book_header_bar(ctx);
        }
        invalidate_layout(&mut ctx.ui);
    }

    fn render_toolbar_bar(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.header_slots.leading);
        clear_children_and_cache(&mut ctx.ui, self.header_slots.trailing);
        let is_narrow = ctx.ui.window.viewport().width.value() < NARROW_BREAKPOINT;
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
        let event_btn = Button::new(event_btn_label)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Search)
            .disabled(!market_ready)
            .mount_with(&mut ctx.ui, self.header_slots.leading, move || {
                event_q.borrow_mut().push(WidgetAction::OpenEventDialog);
                event_wake.wake();
            });
        ctx.ui.set_a11y(
            event_btn.root(),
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
        let range_w = if is_narrow { 56.0 } else { 68.0 };

        let q_select_range = Rc::clone(&self.actions);
        let wake_select_range = ctx.host.dispatcher.clone();
        let range_trigger = Select::new(range_options, range_selected)
            .tone(SelectTone::Ghost)
            .size(ControlSize::Xs)
            .width(px(range_w))
            .disabled(!market_ready)
            .mount_with(&mut ctx.ui, self.header_slots.leading, move |idx| {
                q_select_range
                    .borrow_mut()
                    .push(WidgetAction::SelectRange(idx));
                wake_select_range.wake();
            });
        ctx.ui.set_a11y(
            range_trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {range_current}",
                ctx.text("widget.prediction_market.timeframe")
            ),
            Some(range_current),
        );

        if self.supported_book_target().is_some() {
            let book_label = ctx.text("widget.prediction_market.book.title");
            let q_toggle_book = Rc::clone(&self.actions);
            let wake_toggle_book = ctx.host.dispatcher.clone();
            if is_narrow {
                IconButton::new(IconName::Layers, book_label)
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .active(self.config.order_book_visible)
                    .mount_with(&mut ctx.ui, self.header_slots.trailing, move || {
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
                    .mount_with(&mut ctx.ui, self.header_slots.trailing, move || {
                        q_toggle_book
                            .borrow_mut()
                            .push(WidgetAction::ToggleOrderBook);
                        wake_toggle_book.wake();
                    });
                ctx.ui
                    .set_a11y(btn.root(), accesskit::Role::Button, book_label, None);
            }
        }
    }

    fn render_market_selector_bar(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.market_bar);

        let Some(snapshot) = self.snapshot.as_ref() else {
            ctx.ui
                .set_layout_style(self.market_bar, LayoutStyle::default().display_none());
            return;
        };
        let Some(selected) = snapshot.selected_choice(self.config.market.as_ref()) else {
            ctx.ui
                .set_layout_style(self.market_bar, LayoutStyle::default().display_none());
            return;
        };

        let groups = snapshot.market_groups();
        let markets_in_group: Vec<_> = snapshot
            .markets_in_group(selected.group.key.as_str())
            .collect();
        if groups.len() <= 1 && markets_in_group.len() <= 1 {
            ctx.ui
                .set_layout_style(self.market_bar, LayoutStyle::default().display_none());
            return;
        }

        ctx.ui.set_layout_style(
            self.market_bar,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(MARKET_BAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
        );

        let is_narrow = ctx.ui.window.viewport().width.value() < NARROW_BREAKPOINT;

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
            let q_select = Rc::clone(&self.actions);
            let wake_select = ctx.host.dispatcher.clone();
            let trigger = Select::new(options, chosen_idx)
                .tone(SelectTone::Ghost)
                .size(ControlSize::Xs)
                .width(px(group_w))
                .mount_with(&mut ctx.ui, self.market_bar, move |idx| {
                    q_select
                        .borrow_mut()
                        .push(WidgetAction::SelectMarketGroup(idx));
                    wake_select.wake();
                });
            ctx.ui.set_a11y(
                trigger.root(),
                accesskit::Role::ComboBox,
                format_smolstr!(
                    "{}: {}",
                    ctx.text("widget.prediction_market.select_market_group"),
                    selected.group.label
                ),
                Some(selected.group.label.clone()),
            );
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
        let q_select = Rc::clone(&self.actions);
        let wake_select = ctx.host.dispatcher.clone();
        let trigger = Select::new(market_options, chosen_market)
            .tone(SelectTone::Ghost)
            .size(ControlSize::Xs)
            .width(px(market_w))
            .mount_with(&mut ctx.ui, self.market_bar, move |idx| {
                q_select.borrow_mut().push(WidgetAction::SelectMarket(idx));
                wake_select.wake();
            });
        ctx.ui.set_a11y(
            trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {}",
                ctx.text("widget.prediction_market.select_market"),
                selected.label
            ),
            Some(selected.label.clone()),
        );
    }

    fn render_book_header_bar(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.book_header_bar);

        if !self.shows_book() {
            return;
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
            TextRole::PanelTitle,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        if let Some(leg_label) = &self.book_leg_label {
            Badge::new(truncate_chars(leg_label, 14))
                .tone(BadgeTone::Accent)
                .mount(&mut ctx.ui, left);
        }

        let Some(book) = self.book_snapshot.as_ref() else {
            return;
        };
        let has_levels = !book.bids.is_empty() || !book.asks.is_empty();
        if !has_levels {
            return;
        }
        let steps = grouping_steps(book.tick_size);
        if steps.len() <= 1 {
            return;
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

        let is_narrow = ctx.ui.window.viewport().width.value() < NARROW_BREAKPOINT;
        let width = if is_narrow { 72.0 } else { 88.0 };
        let q_select = Rc::clone(&self.actions);
        let wake_select = ctx.host.dispatcher.clone();
        let trigger = Select::new(options, selected_idx)
            .tone(SelectTone::Ghost)
            .size(ControlSize::Xs)
            .width(px(width))
            .mount_with(&mut ctx.ui, self.book_header_bar, move |idx| {
                q_select
                    .borrow_mut()
                    .push(WidgetAction::SelectBookGrouping(idx));
                wake_select.wake();
            });
        ctx.ui.set_a11y(
            trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {current_label}",
                ctx.text("widget.prediction_market.book.price_grouping")
            ),
            Some(current_label),
        );
    }

    fn render_legend(&mut self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_cache(&mut ctx.ui, self.legend_bar);
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };

        let avail_w = ctx
            .ui
            .window
            .node_geometry(self.legend_bar)
            .map(|g| g.world_rect.size.width.value())
            .filter(|&w| w > 1.0)
            .unwrap_or_else(|| (ctx.ui.window.viewport().width.value() - 24.0).max(120.0));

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
                    .with_radius(ctx.ui.theme.radius.pill),
            );
            let short = truncate_chars(&line.label, 12);
            let label = match line.latest {
                Some(prob) => format_smolstr!("{short} {:.0}%", fraction_to_percent(prob)),
                None => short,
            };
            let leg_style = ctx
                .ui
                .theme
                .text_style(TextRole::Meta, ctx.ui.theme.palette.text_secondary)
                .tabular();
            ctx.ui.mount_text_styled(
                item,
                label,
                leg_style,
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
                TextRole::Meta,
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
        let mut y_style = ctx.ui.theme.text_style(TextRole::NumericCompact, muted);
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

        let mut x_style = ctx.ui.theme.text_style(TextRole::NumericCompact, muted);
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
        if let Some(geom) = ui.window.node_geometry(self.chart_canvas_box)
            && geom.world_rect.size.width.value() > 1.0
            && geom.world_rect.size.height.value() > 1.0
        {
            return (
                geom.world_rect.size.width.value(),
                geom.world_rect.size.height.value(),
            );
        }
        let vp = ui.window.viewport();
        let header_bottom = ui
            .window
            .parent(self.header_slot)
            .and_then(|hdr| ui.window.node_geometry(hdr))
            .map(|g| g.world_rect.origin.y.value() + g.world_rect.size.height.value())
            .unwrap_or_else(|| ui.theme.chrome.pane_header.value() + 1.0);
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
            .parent(self.header_slot)
            .and_then(|hdr| ui.window.node_geometry(hdr))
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
        clear_children_and_cache(&mut ctx.ui, self.book_rows);

        if !self.shows_book() {
            self.book_scrollbar.sync(ctx.ui.window, 0.0, 0.0, 0.0);
            return;
        }

        if self.book_loading && self.grouped_book.is_none() && self.book_error.is_none() {
            let loading = ctx.ui.mount_box(
                self.book_rows,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .align_center()
                    .justify_center()
                    .gap(px(0.0), px(6.0)),
                VisualStyle::default(),
            );
            BrandLoader::new(px(32.0)).mount(&mut ctx.ui, loading);
            ctx.ui.mount_text(
                loading,
                ctx.text("common.loading"),
                TextRole::Meta,
                ctx.ui.theme.palette.text_muted,
                LayoutStyle::default(),
            );
            self.book_scrollbar.sync(ctx.ui.window, 0.0, 0.0, 0.0);
            clear_layout_cache_recursive(&mut ctx.ui, self.book_rows);
            return;
        }

        if let Some(error) = &self.book_error
            && self.grouped_book.is_none()
        {
            let err_box = ctx.ui.mount_box(
                self.book_rows,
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
            self.book_scrollbar.sync(ctx.ui.window, 0.0, 0.0, 0.0);
            clear_layout_cache_recursive(&mut ctx.ui, self.book_rows);
            return;
        }

        let Some(grouped) = self.grouped_book.clone() else {
            EmptyState::new(ctx.text("common.no_data"))
                .icon(Some(IconName::Layers))
                .mount(&mut ctx.ui, self.book_rows);
            self.book_scrollbar.sync(ctx.ui.window, 0.0, 0.0, 0.0);
            clear_layout_cache_recursive(&mut ctx.ui, self.book_rows);
            return;
        };

        if let Some(error) = &self.book_error {
            let banner_wrap = ctx.ui.mount_box(
                self.book_rows,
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
            .mount(&mut ctx.ui, banner_wrap)
            .root();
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
                .mount(&mut ctx.ui, self.book_rows);
            self.book_scrollbar.sync(ctx.ui.window, 0.0, 0.0, 0.0);
            clear_layout_cache_recursive(&mut ctx.ui, self.book_rows);
            return;
        }

        let palette = ctx.ui.theme.palette;
        let col_header = ctx.ui.mount_box(
            self.book_rows,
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
        let mut start_style = ctx
            .ui
            .theme
            .text_style(TextRole::CompactLabel, palette.text_muted);
        start_style.align = TextAlign::Start;
        let mut end_style = ctx
            .ui
            .theme
            .text_style(TextRole::CompactLabel, palette.text_muted);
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
            self.book_rows,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(palette.divider),
        );

        let eff_row_h = effective_book_row_height(ctx.ui.window, &ctx.ui.theme);
        self.book_row_h.set(eff_row_h);
        let side_cap = self.compute_book_side_capacity(&ctx.ui);
        let max_side_len = grouped.asks.len().max(grouped.bids.len());
        self.book_scroll_offset = self
            .book_scroll_offset
            .min(max_side_len.saturating_sub(side_cap));
        let asks_cap = side_cap.min(grouped.asks.len());
        let bids_cap = side_cap.min(grouped.bids.len());

        let asks_start = self
            .book_scroll_offset
            .min(grouped.asks.len().saturating_sub(asks_cap));
        let asks_end = (asks_start + asks_cap).min(grouped.asks.len());

        let asks_slot = ctx.ui.mount_box(
            self.book_rows,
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
            self.book_rows,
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
                .with_background(palette.section_card)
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
            let last_style = ctx
                .ui
                .theme
                .text_style(TextRole::Meta, palette.text_primary)
                .tabular();
            ctx.ui.mount_text_styled(
                spread_bar,
                last_text,
                last_style,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }
        if let Some(spread) = &grouped.spread_text {
            let spread_label = i18n::t!(
                ctx.host.language.translate(),
                "widget.prediction_market.book.spread",
                spread = spread
            );
            let spread_style = ctx
                .ui
                .theme
                .text_style(TextRole::Meta, palette.text_muted)
                .tabular();
            ctx.ui.mount_text_styled(
                spread_bar,
                spread_label,
                spread_style,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        let bids_start = self
            .book_scroll_offset
            .min(grouped.bids.len().saturating_sub(bids_cap));
        let bids_end = (bids_start + bids_cap).min(grouped.bids.len());

        let bids_slot = ctx.ui.mount_box(
            self.book_rows,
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

        let host_h = ctx
            .ui
            .window
            .node_screen_rect(self.book_content)
            .size
            .height
            .value();
        if host_h <= 0.5 {
            self.book_scrollbar.sync(ctx.ui.window, 0.0, 0.0, 0.0);
        } else {
            let effective_vp_len = if side_cap > 0 {
                side_cap as f32 * eff_row_h
            } else {
                host_h
            };
            self.book_scrollbar.sync(
                ctx.ui.window,
                effective_vp_len,
                max_side_len as f32 * eff_row_h,
                self.book_scroll_offset as f32 * eff_row_h,
            );
        }

        clear_layout_cache_recursive(&mut ctx.ui, self.book_rows);
        ctx.ui.window.mark_scene_dirty();
    }

    pub const fn book_scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.book_scrollbar
    }

    pub const fn book_scroll_offset(&self) -> usize {
        self.book_scroll_offset
    }

    pub fn dialog_list_scrollbar(&self) -> Option<&OverlayScrollbarHandle> {
        self.dialog.as_ref().and_then(|d| d.list_scrollbar())
    }

    pub fn dialog_list_scroll_y(&self) -> Option<f32> {
        self.dialog.as_ref().map(|d| d.list_scroll_y())
    }

    fn compute_book_side_capacity(&self, ui: &UiContext<'_>) -> usize {
        let row_h = effective_book_row_height(ui.window, &ui.theme);
        let content_h = ui
            .window
            .node_geometry(self.book_content)
            .map(|g| g.world_rect.size.height.value())
            .filter(|&h| h > 1.0)
            .unwrap_or_else(|| {
                let vp_h = ui.window.viewport().height.value();
                let pane_h =
                    ui.theme.chrome.pane_header.value() + MARKET_BAR_HEIGHT + LEGEND_BAR_HEIGHT;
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
    dispatcher: &ui::runtime::types::Dispatcher,
) {
    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    ui.window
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
    dispatcher: &ui::runtime::types::Dispatcher,
) {
    let q_t = Rc::clone(actions);
    let wake_t = dispatcher.clone();
    ui.window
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
    dispatcher: &ui::runtime::types::Dispatcher,
) {
    let q = Rc::clone(actions);
    let wake = dispatcher.clone();
    ui.window
        .on_event(book_content, EventPhase::Bubble, move |ev, _| {
            if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                && delta_y.is_finite()
                && delta_y != 0.0
            {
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

fn invalidate_layout(ui: &mut UiContext<'_>) {
    let root = ui.root();
    ui.window.mark_layout_dirty(root);
    ui.window.mark_scene_dirty();
}

fn set_subtree_pointer_transparent(ui: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        ui.window.set_pointer_transparent(node, true);
        let mut child = ui.window.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ui.window.next_sibling(c);
        }
    }
}

fn effective_book_row_height(window: &ui::app::Window, theme: &ui::theme::Theme) -> f32 {
    let logical_h = theme.chrome.compact_row_height.value().max(16.0);
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_h, dpr).max(1.0) / dpr
}
