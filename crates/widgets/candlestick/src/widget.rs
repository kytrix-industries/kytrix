use std::{cell::RefCell, rc::Rc, sync::Arc};

use data_core::{LocalizedError as _, StreamCloseReason, StreamEvent, StreamState, UnixMillis};
use market_model::{
    Adjustment, Candle, CandleQuery, CapabilityId, CatalogReader, InstrumentSelection,
    MarketDataSource, MarketError, TimeFrame, venues_supporting,
};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    chart::ChartContent,
    event::PointerButton,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalRect, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::TextWrap,
    tree::{NodeId, dirty::DirtyFlags},
};
use ui_kit::prelude::*;
use widget::prelude::*;

use crate::{
    chart::{ChartRenderInput, ChartRenderOutput, ChartViewport, build_chart_scene},
    config::CandlestickTabConfig,
    indicator::ComputedIndicators,
    model::{
        CandlePoint, CandleSeries, CandlestickWarm, DEFAULT_CANDLE_WIDTH, INITIAL_HISTORY_LIMIT,
        MAX_CANDLES,
    },
    panel::{
        INDICATOR_PANEL_WIDTH, IndicatorPanelAction, apply_panel_action, mount_indicator_panel,
    },
    time_axis::{format_close_countdown, format_hover_timestamp},
};

const Y_AXIS_WIDTH: f32 = 74.0;
const X_AXIS_HEIGHT: f32 = 22.0;
const READOUT_HEIGHT: f32 = 28.0;
const PREFETCH_EDGE_BARS: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StreamSlot {
    LiveFeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RpcSlot {
    OlderHistory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenSelectKind {
    Timeframe,
    Adjustment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitingReason {
    MarketNotLoaded,
    SelectInstrument,
    RouteNotLoaded,
    NoData,
}

#[derive(Clone, Debug)]
enum FeedEvent {
    Connected,
    Reconnecting { attempt: u32 },
    InitialHistory(Vec<Candle>),
    LiveCandle(Box<Candle>),
    StreamClosed(StreamCloseReason),
    Failed(MarketError),
}

#[derive(Clone, Copy, Debug)]
enum UiAction {
    ToggleSelect(OpenSelectKind),
    SelectTimeframe(usize),
    SelectAdjustment(usize),
    ToggleIndicatorPanel,
    ChartPointerMove(LogicalPoint),
    ChartPointerDown(LogicalPoint),
    ChartPointerUp,
    ChartPointerLeave,
    ChartWheel {
        position: LogicalPoint,
        delta_x: f32,
        delta_y: f32,
    },
}

#[derive(Clone, Copy, Debug)]
struct DragState {
    start_x: f32,
    start_scroll: f32,
}

pub struct CandlestickWidget {
    body_root: NodeId,
    toolbar_slot: NodeId,
    readout_strip: NodeId,
    readout_divider: NodeId,
    plot_canvas_box: NodeId,
    chart_node: NodeId,
    legend_overlay: NodeId,
    yaxis_divider: NodeId,
    yaxis_column: NodeId,
    xaxis_divider: NodeId,
    xaxis_row: NodeId,
    panel_divider: NodeId,
    panel_slot: NodeId,

    timeframe_trigger: Option<NodeId>,
    adjustment_trigger: Option<NodeId>,
    open_select: Option<OpenSelectKind>,
    open_popup: Option<(NodeId, PopupId)>,

    actions: Rc<RefCell<Vec<UiAction>>>,
    panel_actions: Rc<RefCell<Vec<IndicatorPanelAction>>>,

    channel: WidgetChannel<FeedEvent>,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<RpcSlot, Result<Vec<Candle>, MarketError>>,

    last_host_catalog_generation: u64,
    last_reader_catalog_generation: u64,
    active_selection: Option<InstrumentSelection>,
    display_symbol: SmolStr,
    price_decimals: usize,
    quantity_decimals: usize,
    supported_timeframes: Vec<TimeFrame>,
    supported_adjustments: Vec<Adjustment>,

    series: CandleSeries,
    indicators: ComputedIndicators,
    viewport: ChartViewport,
    hover_local: Option<LogicalPoint>,
    drag_state: Option<DragState>,
    last_plot_size: (f32, f32),
    last_strip_width: f32,
    indicator_panel_open: bool,
    history_exhausted: bool,
    oldest_requested_before: Option<i64>,
    feed_status: FeedStatus,
    waiting_reason: Option<WaitingReason>,
    last_error: Option<MarketError>,
    last_readout_index: Option<usize>,
    close_flash_node: Option<NodeId>,
}

impl InstrumentTabWidget for CandlestickWidget {
    type TabConfig = CandlestickTabConfig;
    type TabWarm = CandlestickWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.candlestick"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.candlestick")
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount_view(body_slot: NodeId, toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let actions: Rc<RefCell<Vec<UiAction>>> = Rc::new(RefCell::new(Vec::new()));
        let panel_actions: Rc<RefCell<Vec<IndicatorPanelAction>>> =
            Rc::new(RefCell::new(Vec::new()));
        let divider_col = ctx.ui.theme.palette.divider;

        let root = ctx.ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_background(body_surface_color(&ctx.ui.theme)),
        );

        let readout_strip = ctx.ui.mount_surface(
            root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(READOUT_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
        );

        let readout_divider = ctx.ui.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let workspace_row = ctx.ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_column = ctx.ui.mount_box(
            workspace_row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_and_yaxis = ctx.ui.mount_box(
            chart_column,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_canvas_box = ctx.ui.mount_box(
            plot_and_yaxis,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_cursor(plot_canvas_box, Cursor::Crosshair);
        ctx.ui.set_a11y(
            plot_canvas_box,
            accesskit::Role::Canvas,
            ctx.text("widget.candlestick.chart"),
            None,
        );

        let chart_node = ctx.ui.mount_chart(
            plot_canvas_box,
            ChartContent::default(),
            LayoutStyle::default().fill(),
        );

        let legend_overlay = ctx.ui.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        if let Ok(rare) = ctx.ui.window.tree.rare_mut(legend_overlay) {
            rare.pointer_transparent = true;
        }

        wire_chart_events(&mut ctx.ui, plot_canvas_box, Rc::clone(&actions));

        let yaxis_divider = ctx.ui.mount_box(
            plot_and_yaxis,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let yaxis_column = ctx.ui.mount_box(
            plot_and_yaxis,
            LayoutStyle::default()
                .column()
                .width(px(Y_AXIS_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let xaxis_divider = ctx.ui.mount_box(
            chart_column,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let xaxis_row = ctx.ui.mount_box(
            chart_column,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT))
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let panel_divider = ctx.ui.mount_box(
            workspace_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .display_none(),
            VisualStyle::default().with_background(divider_col),
        );

        let panel_slot = ctx.ui.mount_box(
            workspace_row,
            LayoutStyle::default()
                .column()
                .width(px(INDICATOR_PANEL_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .display_none()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let vp = ctx.ui.window.viewport;
        let est_plot_w = (vp.width.value() - Y_AXIS_WIDTH - 24.0).max(200.0);
        let est_plot_h = (vp.height.value() - READOUT_HEIGHT - X_AXIS_HEIGHT - 60.0).max(160.0);
        let est_strip_w = (vp.width.value() - 24.0).max(200.0);

        let channel = WidgetChannel::new(256, ctx.host.dispatcher.clone());
        let streams = StreamScope::new(ctx.host.runtime.clone());
        let rpc = KeyedRpcRunner::new(ctx.host.runtime.clone(), ctx.host.dispatcher.clone());

        Self {
            body_root: root,
            toolbar_slot,
            readout_strip,
            readout_divider,
            plot_canvas_box,
            chart_node,
            legend_overlay,
            yaxis_divider,
            yaxis_column,
            xaxis_divider,
            xaxis_row,
            panel_divider,
            panel_slot,
            timeframe_trigger: None,
            adjustment_trigger: None,
            open_select: None,
            open_popup: None,
            actions,
            panel_actions,
            channel,
            streams,
            rpc,
            last_host_catalog_generation: ctx.host.catalog.generation(),
            last_reader_catalog_generation: current_reader_generation(ctx),
            active_selection: None,
            display_symbol: SmolStr::new_static("--"),
            price_decimals: 2,
            quantity_decimals: 2,
            supported_timeframes: vec![TimeFrame::Minute1],
            supported_adjustments: vec![Adjustment::None],
            series: CandleSeries::default(),
            indicators: ComputedIndicators::default(),
            viewport: ChartViewport::default(),
            hover_local: None,
            drag_state: None,
            last_plot_size: (est_plot_w, est_plot_h),
            last_strip_width: est_strip_w,
            indicator_panel_open: false,
            history_exhausted: false,
            oldest_requested_before: None,
            feed_status: FeedStatus::Disconnected,
            waiting_reason: None,
            last_error: None,
            last_readout_index: None,
            close_flash_node: None,
        }
    }

    fn accepts_instrument(&self, selection: &InstrumentSelection, ctx: &WidgetContext<'_>) -> bool {
        let Some(spec) = Self::DESCRIPTOR.instrument_role.capability_spec() else {
            return false;
        };
        if !spec.accepts_venue(selection.listing.route.venue) {
            return false;
        }
        if let Some(catalog) = ctx.host.service::<dyn CatalogReader>()
            && let Some(scope) = catalog.snapshot().scope(&selection.listing.route)
        {
            return scope.capabilities.contains(CapabilityId::Candlesticks);
        }
        true
    }

    fn sanitize_tab_config(
        &self,
        selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        ctx: &WidgetContext<'_>,
    ) {
        config.sanitize();
        if let Some(catalog) = ctx.host.service::<dyn CatalogReader>() {
            let tfs = catalog
                .supported_timeframes(&selection.listing.route)
                .unwrap_or_default();
            let adjs = catalog
                .supported_adjustments(&selection.listing.route)
                .unwrap_or_default();
            config.sanitize_for_route(&tfs, &adjs);
        }
    }

    fn activate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.close_open_popup(ctx);
        self.hover_local = None;
        self.drag_state = None;
        self.series.clear();
        self.indicators = ComputedIndicators::default();
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.last_readout_index = None;
        self.close_flash_node = None;
        self.last_error = None;
        self.active_selection = tab.selection.clone();
        self.last_host_catalog_generation = ctx.host.catalog.generation();
        self.last_reader_catalog_generation = current_reader_generation(ctx);

        tab.config.sanitize();

        let warm_restored = if let Some(warm) = tab.warm.take()
            && warm.timeframe == tab.config.timeframe
            && warm.adjustment == tab.config.adjustment
        {
            self.viewport = ChartViewport {
                candle_width: warm.candle_width.clamp(
                    crate::model::MIN_CANDLE_WIDTH,
                    crate::model::MAX_CANDLE_WIDTH,
                ),
                scroll_offset: warm.scroll_offset.max(0.0),
            };
            self.price_decimals = warm.price_decimals;
            self.quantity_decimals = warm.quantity_decimals;
            if !warm.candles.is_empty() {
                self.series.seed_warm(warm.candles);
                true
            } else {
                false
            }
        } else {
            self.viewport = ChartViewport {
                candle_width: DEFAULT_CANDLE_WIDTH,
                scroll_offset: 0.0,
            };
            false
        };

        self.activate_or_wait(tab, ctx, warm_restored);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.close_open_popup(ctx);
        if self.drag_state.take().is_some() {
            ctx.ui
                .window
                .interaction
                .release_pointer(self.plot_canvas_box);
        }
        if tab.selection.is_some() {
            tab.warm = Some(CandlestickWarm {
                candles: self.series.export_warm(),
                candle_width: self.viewport.candle_width,
                scroll_offset: self.viewport.scroll_offset,
                timeframe: tab.config.timeframe,
                adjustment: tab.config.adjustment,
                price_decimals: self.price_decimals,
                quantity_decimals: self.quantity_decimals,
            });
        }
    }

    fn poll_async(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let mut needs_toolbar = false;
        let mut needs_panel = false;
        let mut needs_chart = false;
        let mut needs_readout = false;
        let mut tick_flash: Option<bool> = None;

        let mut dismissed_select = None;
        if let Some((popup_node, pid)) = self.open_popup {
            let still_open = ctx
                .ui
                .window
                .interaction
                .popups
                .entries()
                .iter()
                .any(|e| e.id == pid);
            if !still_open {
                self.open_popup = None;
                dismissed_select = self.open_select.take();
                remove_subtree_clean(&mut ctx.ui, popup_node);
                needs_toolbar = true;
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let reader_gen = current_reader_generation(ctx);
        if host_gen != self.last_host_catalog_generation
            || reader_gen != self.last_reader_catalog_generation
        {
            self.last_host_catalog_generation = host_gen;
            self.last_reader_catalog_generation = reader_gen;
            self.reconcile_catalog_change(active_tab, ctx);
        }

        if let Some(geom) = ctx.ui.window.tree.geometry(self.plot_canvas_box) {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if w > 10.0
                && h > 10.0
                && ((w - self.last_plot_size.0).abs() > 1.0
                    || (h - self.last_plot_size.1).abs() > 1.0)
            {
                self.last_plot_size = (w, h);
                self.viewport.clamp(self.series.len(), w);
                needs_chart = true;
            }
        }
        if let Some(geom) = ctx.ui.window.tree.geometry(self.readout_strip) {
            let w = geom.world_rect.size.width.value();
            if w > 10.0 && (w - self.last_strip_width).abs() > 1.0 {
                self.last_strip_width = w;
                needs_readout = true;
            }
        }

        let ui_actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in ui_actions {
            match action {
                UiAction::ToggleSelect(kind) => {
                    if dismissed_select == Some(kind) {
                        dismissed_select = None;
                    } else if self.open_select == Some(kind) {
                        self.close_open_popup(ctx);
                    } else {
                        self.close_open_popup(ctx);
                        self.open_select = Some(kind);
                    }
                    needs_toolbar = true;
                }
                UiAction::SelectTimeframe(idx) => {
                    self.close_open_popup(ctx);
                    if let Some(&tf) = self.supported_timeframes.get(idx)
                        && active_tab.config.timeframe != tf
                    {
                        active_tab.config.timeframe = tf;
                        ctx.mark_config_dirty();
                        self.restart_for_config_change(active_tab, ctx);
                    } else {
                        needs_toolbar = true;
                    }
                }
                UiAction::SelectAdjustment(idx) => {
                    self.close_open_popup(ctx);
                    if let Some(&adj) = self.supported_adjustments.get(idx)
                        && active_tab.config.adjustment != adj
                    {
                        active_tab.config.adjustment = adj;
                        ctx.mark_config_dirty();
                        self.restart_for_config_change(active_tab, ctx);
                    } else {
                        needs_toolbar = true;
                    }
                }
                UiAction::ToggleIndicatorPanel => {
                    self.indicator_panel_open = !self.indicator_panel_open;
                    self.apply_panel_visibility(ctx);
                    needs_toolbar = true;
                    needs_panel = true;
                    needs_chart = true;
                }
                UiAction::ChartPointerDown(pos) => {
                    if !self.series.is_empty() {
                        self.drag_state = Some(DragState {
                            start_x: pos.x.value(),
                            start_scroll: self.viewport.scroll_offset,
                        });
                        ctx.ui
                            .window
                            .interaction
                            .capture_pointer(self.plot_canvas_box);
                    }
                }
                UiAction::ChartPointerMove(pos) => {
                    if let Some(local) = self.to_plot_local(ctx, pos) {
                        self.hover_local = Some(local);
                        if let Some(drag) = self.drag_state {
                            let dx = pos.x.value() - drag.start_x;
                            if self.viewport.pan_from(
                                drag.start_scroll,
                                dx,
                                self.series.len(),
                                self.last_plot_size.0,
                            ) {
                                needs_chart = true;
                            }
                        } else {
                            needs_chart = true;
                        }
                        needs_readout = true;
                    }
                }
                UiAction::ChartPointerUp => {
                    if self.drag_state.take().is_some() {
                        ctx.ui
                            .window
                            .interaction
                            .release_pointer(self.plot_canvas_box);
                    }
                }
                UiAction::ChartPointerLeave => {
                    if self.drag_state.is_none() && self.hover_local.take().is_some() {
                        needs_chart = true;
                        needs_readout = true;
                    }
                }
                UiAction::ChartWheel {
                    position,
                    delta_x,
                    delta_y,
                } => {
                    if !self.series.is_empty() {
                        let delta = if delta_y.abs() >= delta_x.abs() {
                            delta_y
                        } else {
                            delta_x
                        };
                        let anchor_x = self
                            .to_plot_local(ctx, position)
                            .map_or(self.last_plot_size.0, |p| p.x.value());
                        if self.viewport.zoom_at(
                            delta,
                            anchor_x,
                            self.series.len(),
                            self.last_plot_size.0,
                        ) {
                            needs_chart = true;
                            needs_readout = true;
                        }
                    }
                }
            }
        }

        let panel_actions: Vec<IndicatorPanelAction> =
            std::mem::take(&mut *self.panel_actions.borrow_mut());
        for action in panel_actions {
            if matches!(action, IndicatorPanelAction::Close) {
                if self.indicator_panel_open {
                    self.indicator_panel_open = false;
                    self.apply_panel_visibility(ctx);
                    needs_toolbar = true;
                    needs_panel = true;
                    needs_chart = true;
                }
                continue;
            }
            if apply_panel_action(&mut active_tab.config.indicator, action) {
                active_tab.config.indicator.sanitize();
                ctx.mark_config_dirty();
                self.recompute_indicators(&active_tab.config);
                needs_panel = true;
                needs_chart = true;
            }
        }

        let feed_events = self.channel.drain_events();
        for event in feed_events {
            match event {
                FeedEvent::Connected => {
                    self.feed_status = FeedStatus::Connected {
                        latency_ms: 12,
                        hz: 60,
                    };
                    if self.series.is_empty() {
                        active_tab.status = WidgetStatusState::Loading;
                        active_tab.has_content = false;
                    }
                    needs_readout = true;
                }
                FeedEvent::Reconnecting { attempt } => {
                    self.feed_status = FeedStatus::Reconnecting { attempt, max: 3 };
                    needs_readout = true;
                }
                FeedEvent::InitialHistory(candles) => {
                    self.series.merge_initial_history(candles);
                    self.viewport
                        .clamp(self.series.len(), self.last_plot_size.0);
                    self.recompute_indicators(&active_tab.config);
                    self.last_error = None;
                    if self.series.is_empty() {
                        self.waiting_reason = Some(WaitingReason::NoData);
                        active_tab.status = WidgetStatusState::Waiting(NoticeSpec::new(
                            LocalizedText::key("common.no_data"),
                        ));
                        active_tab.has_content = false;
                    } else {
                        self.waiting_reason = None;
                        active_tab.status = WidgetStatusState::Ready;
                        active_tab.has_content = true;
                    }
                    needs_chart = true;
                    needs_readout = true;
                }
                FeedEvent::LiveCandle(candle) => {
                    let outcome = self.series.upsert_live(*candle);
                    if outcome.appended_new_bar && self.viewport.scroll_offset > 0.0 {
                        self.viewport.scroll_offset += 1.0;
                    }
                    self.viewport
                        .clamp(self.series.len(), self.last_plot_size.0);
                    self.recompute_indicators(&active_tab.config);
                    self.waiting_reason = None;
                    self.last_error = None;
                    self.feed_status = FeedStatus::Connected {
                        latency_ms: 8,
                        hz: 60,
                    };
                    active_tab.status = WidgetStatusState::Ready;
                    active_tab.has_content = true;
                    if let Some(dir) = outcome.price_direction {
                        tick_flash = Some(dir);
                    }
                    needs_chart = true;
                    needs_readout = true;
                }
                FeedEvent::StreamClosed(reason) => {
                    self.feed_status = FeedStatus::Disconnected;
                    self.last_error = None;
                    active_tab.status = WidgetStatusState::Failed(FailureSpec::new(
                        SmolStr::new_static(reason.i18n_key()),
                        LocalizedText::key("error.candlestick.stream_closed"),
                    ));
                    active_tab.has_content = true;
                    needs_readout = true;
                }
                FeedEvent::Failed(err) => {
                    self.feed_status = FeedStatus::Disconnected;
                    let message = localize_market_error(&err, &ctx.host.language);
                    let code = SmolStr::new_static(err.i18n_key());
                    self.last_error = Some(err);
                    active_tab.status = WidgetStatusState::Failed(FailureSpec::new(
                        code,
                        LocalizedText::literal(message),
                    ));
                    active_tab.has_content = true;
                    needs_readout = true;
                }
            }
        }

        for completion in self.rpc.drain() {
            if completion.slot == RpcSlot::OlderHistory {
                match completion.result {
                    Ok(older) => {
                        let inserted = self.series.merge_older_history(older);
                        if inserted == 0 || self.series.len() >= MAX_CANDLES {
                            self.history_exhausted = true;
                        }
                        if inserted > 0 {
                            self.viewport
                                .clamp(self.series.len(), self.last_plot_size.0);
                            self.recompute_indicators(&active_tab.config);
                            needs_chart = true;
                        }
                    }
                    Err(_) => {
                        self.history_exhausted = true;
                    }
                }
            }
        }

        if needs_toolbar {
            self.rebuild_toolbar(active_tab, ctx);
        }
        if needs_panel {
            self.rebuild_indicator_panel(active_tab, ctx);
        }
        if needs_chart {
            let output = self.render_chart_and_axes(active_tab, ctx);
            if output.readout_index != self.last_readout_index {
                self.last_readout_index = output.readout_index;
                needs_readout = true;
            }
            if !self.series.is_empty() && output.visible_start <= PREFETCH_EDGE_BARS {
                self.maybe_prefetch_older_history(active_tab, ctx);
            }
        }
        if needs_readout {
            self.rebuild_readout_strip(active_tab, ctx);
            if let (Some(is_up), Some(node)) = (tick_flash, self.close_flash_node) {
                ctx.ui.trigger_tick_flash(node, is_up);
            }
        }
    }

    fn retry_active(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        let has_existing = !self.series.is_empty();
        self.activate_or_wait(active_tab, ctx, has_existing);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.close_open_popup(ctx);
        let body_vis =
            Arc::new(VisualStyle::default().with_background(body_surface_color(&ctx.ui.theme)));
        let _ = ctx
            .ui
            .window
            .tree
            .set_visual_style(self.body_root, body_vis);
        let divider_col = ctx.ui.theme.palette.divider;
        let div_vis = Arc::new(VisualStyle::default().with_background(divider_col));
        let _ = ctx
            .ui
            .window
            .tree
            .set_visual_style(self.readout_divider, Arc::clone(&div_vis));
        let _ = ctx
            .ui
            .window
            .tree
            .set_visual_style(self.yaxis_divider, Arc::clone(&div_vis));
        let _ = ctx
            .ui
            .window
            .tree
            .set_visual_style(self.xaxis_divider, Arc::clone(&div_vis));
        let _ = ctx
            .ui
            .window
            .tree
            .set_visual_style(self.panel_divider, div_vis);

        if let Some(reason) = self.waiting_reason {
            active_tab.status = notice_for_waiting_reason(reason, &ctx.host.language);
            ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        } else if let Some(err) = &self.last_error {
            let message = localize_market_error(err, &ctx.host.language);
            active_tab.status = WidgetStatusState::Failed(FailureSpec::new(
                SmolStr::new_static(err.i18n_key()),
                LocalizedText::literal(message),
            ));
            ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        }

        ctx.ui.set_a11y(
            self.plot_canvas_box,
            accesskit::Role::Canvas,
            ctx.text("widget.candlestick.chart"),
            None,
        );

        self.rebuild_toolbar(active_tab, ctx);
        self.rebuild_indicator_panel(active_tab, ctx);
        let output = self.render_chart_and_axes(active_tab, ctx);
        self.last_readout_index = output.readout_index;
        self.rebuild_readout_strip(active_tab, ctx);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.stop_network();
        self.close_open_popup(ctx);
        if self.drag_state.take().is_some() {
            ctx.ui
                .window
                .interaction
                .release_pointer(self.plot_canvas_box);
        }
        clear_children_clean(&mut ctx.ui, self.toolbar_slot);
    }
}

impl CandlestickWidget {
    fn stop_network(&mut self) {
        self.streams.stop_all();
        self.rpc.cancel_all();
        self.channel.advance_epoch();
    }

    fn close_open_popup(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some((node, pid)) = self.open_popup.take() {
            ctx.ui.window.interaction.popups.close(pid);
            remove_subtree_clean(&mut ctx.ui, node);
        }
        self.open_select = None;
    }

    fn activate_or_wait(
        &mut self,
        tab: &mut TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
        warm_restored: bool,
    ) {
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let source = ctx.host.service::<dyn MarketDataSource>();
        let Some(selection) = tab.selection.clone() else {
            let any_loaded = catalog.as_deref().is_some_and(has_any_candlestick_route);
            let reason = if any_loaded {
                WaitingReason::SelectInstrument
            } else {
                WaitingReason::MarketNotLoaded
            };
            self.waiting_reason = Some(reason);
            self.last_error = None;
            self.display_symbol = SmolStr::new_static("--");
            self.supported_timeframes = vec![tab.config.timeframe];
            self.supported_adjustments = vec![Adjustment::None];
            self.feed_status = FeedStatus::Disconnected;
            tab.status = notice_for_waiting_reason(reason, &ctx.host.language);
            tab.has_content = false;
            self.rebuild_toolbar(tab, ctx);
            self.rebuild_indicator_panel(tab, ctx);
            self.rebuild_readout_strip(tab, ctx);
            return;
        };

        let (Some(catalog), Some(source)) = (catalog, source) else {
            self.set_route_unavailable(tab, ctx);
            return;
        };

        let route = selection.listing.route.clone();
        let snapshot = catalog.snapshot();
        if !snapshot.is_route_loaded(&route) {
            self.set_route_unavailable(tab, ctx);
            return;
        }

        let Some(info) = snapshot.get(&selection.listing) else {
            self.set_route_unavailable(tab, ctx);
            return;
        };

        self.price_decimals = (info.price_decimals() as usize).min(8);
        self.quantity_decimals = (info.qty_decimals() as usize).min(8);
        self.display_symbol = if !info.display_name.is_empty() {
            info.display_name.clone()
        } else if !info.native_symbol.is_empty() {
            info.native_symbol.clone()
        } else {
            ctx.host.format_instrument(&selection)
        };

        let mut tfs = catalog.supported_timeframes(&route).unwrap_or_default();
        if tfs.is_empty() {
            tfs.push(tab.config.timeframe);
        }
        let mut adjs = catalog.supported_adjustments(&route).unwrap_or_default();
        if adjs.is_empty() {
            adjs.push(Adjustment::None);
        }
        if tab.config.sanitize_for_route(&tfs, &adjs) {
            ctx.mark_config_dirty();
        }
        self.supported_timeframes = tfs;
        self.supported_adjustments = adjs;
        self.waiting_reason = None;
        self.last_error = None;

        if warm_restored && !self.series.is_empty() {
            self.recompute_indicators(&tab.config);
            self.feed_status = FeedStatus::Reconnecting { attempt: 1, max: 3 };
            tab.status = WidgetStatusState::Ready;
            tab.has_content = true;
            let output = self.render_chart_and_axes(tab, ctx);
            self.last_readout_index = output.readout_index;
        } else {
            self.feed_status = FeedStatus::Reconnecting { attempt: 1, max: 3 };
            tab.status = WidgetStatusState::Connecting;
            tab.has_content = false;
            self.clear_chart_surface(ctx);
        }

        self.rebuild_toolbar(tab, ctx);
        self.rebuild_indicator_panel(tab, ctx);
        self.rebuild_readout_strip(tab, ctx);
        self.start_live_feed(
            source,
            selection,
            tab.config.timeframe,
            tab.config.adjustment,
        );
    }

    fn set_route_unavailable(
        &mut self,
        tab: &mut TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.waiting_reason = Some(WaitingReason::RouteNotLoaded);
        self.last_error = None;
        self.feed_status = FeedStatus::Disconnected;
        self.display_symbol = tab.selection.as_ref().map_or_else(
            || SmolStr::new_static("--"),
            |s| ctx.host.format_instrument(s),
        );
        self.supported_timeframes = vec![tab.config.timeframe];
        self.supported_adjustments = vec![Adjustment::None];
        tab.status = notice_for_waiting_reason(WaitingReason::RouteNotLoaded, &ctx.host.language);
        tab.has_content = false;
        self.rebuild_toolbar(tab, ctx);
        self.rebuild_indicator_panel(tab, ctx);
        self.rebuild_readout_strip(tab, ctx);
    }

    fn reconcile_catalog_change(
        &mut self,
        tab: &mut TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let catalog = ctx.host.service::<dyn CatalogReader>();
        match (&tab.selection, catalog) {
            (None, Some(cat)) => {
                let any_loaded = has_any_candlestick_route(cat.as_ref());
                let next_reason = if any_loaded {
                    WaitingReason::SelectInstrument
                } else {
                    WaitingReason::MarketNotLoaded
                };
                if self.waiting_reason != Some(next_reason) {
                    self.waiting_reason = Some(next_reason);
                    tab.status = notice_for_waiting_reason(next_reason, &ctx.host.language);
                    tab.has_content = false;
                }
            }
            (Some(sel), Some(cat)) => {
                let snapshot = cat.snapshot();
                let loaded = snapshot.is_route_loaded(&sel.listing.route)
                    && snapshot.get(&sel.listing).is_some();
                if loaded && self.waiting_reason == Some(WaitingReason::RouteNotLoaded) {
                    self.activate_or_wait(tab, ctx, false);
                } else if !loaded && self.waiting_reason != Some(WaitingReason::RouteNotLoaded) {
                    self.stop_network();
                    self.set_route_unavailable(tab, ctx);
                }
            }
            _ => {}
        }
    }

    fn restart_for_config_change(
        &mut self,
        tab: &mut TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.series.clear();
        self.indicators = ComputedIndicators::default();
        self.viewport.scroll_offset = 0.0;
        self.hover_local = None;
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.last_readout_index = None;
        self.activate_or_wait(tab, ctx, false);
    }

    fn start_live_feed(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        selection: InstrumentSelection,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) {
        self.series.reset_live_marks();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let listing = selection.listing;

        self.streams
            .start_or_replace(StreamSlot::LiveFeed, move |_scope_epoch, cancel| async move {
                let subscribe_res = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    res = source.subscribe_candles(listing.clone(), timeframe, adjustment) => res,
                };
                let mut stream = match subscribe_res {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = sender.send_event(FeedEvent::Failed(err)).await;
                        return;
                    }
                };
                let _ = sender.send_event(FeedEvent::Connected).await;

                let initial_query = CandleQuery {
                    listing: listing.clone(),
                    timeframe,
                    adjustment,
                    start: None,
                    end: None,
                    limit: INITIAL_HISTORY_LIMIT,
                };
                let history_res = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    res = source.candles(initial_query) => res,
                };
                match history_res {
                    Ok(candles) => {
                        if sender.send_event(FeedEvent::InitialHistory(candles)).await.is_err() {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = sender.send_event(FeedEvent::Failed(err)).await;
                        return;
                    }
                }

                loop {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => break,
                        item = stream.recv() => {
                            match item {
                                Some(StreamEvent::Item(candle)) => {
                                    if sender
                                        .send_event(FeedEvent::LiveCandle(Box::new(candle)))
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(StreamEvent::GapDetected) => {
                                    let resync_query = CandleQuery {
                                        listing: listing.clone(),
                                        timeframe,
                                        adjustment,
                                        start: None,
                                        end: None,
                                        limit: INITIAL_HISTORY_LIMIT,
                                    };
                                    let resync = tokio::select! {
                                        biased;
                                        () = cancel.cancelled() => break,
                                        res = source.candles(resync_query) => res,
                                    };
                                    match resync {
                                        Ok(candles) => {
                                            if sender
                                                .send_event(FeedEvent::InitialHistory(candles))
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                        }
                                        Err(err) => {
                                            let _ = sender.send_event(FeedEvent::Failed(err)).await;
                                            break;
                                        }
                                    }
                                }
                                Some(StreamEvent::Status(StreamState::Live)) => {
                                    let _ = sender.send_event(FeedEvent::Connected).await;
                                }
                                Some(StreamEvent::Status(StreamState::Reconnecting { attempt })) => {
                                    let _ = sender
                                        .send_event(FeedEvent::Reconnecting { attempt })
                                        .await;
                                }
                                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                                    let _ = sender.send_event(FeedEvent::StreamClosed(reason)).await;
                                    break;
                                }
                                Some(StreamEvent::Status(_)) => {}
                                None => {
                                    let _ = sender
                                        .send_event(FeedEvent::StreamClosed(
                                            StreamCloseReason::Disconnected,
                                        ))
                                        .await;
                                    break;
                                }
                            }
                        }
                    }
                }
            });
    }

    fn maybe_prefetch_older_history(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        if self.history_exhausted
            || self.series.len() >= MAX_CANDLES
            || self.rpc.is_in_flight(&RpcSlot::OlderHistory)
        {
            return;
        }
        let Some(earliest) = self.series.earliest_timestamp() else {
            return;
        };
        if earliest <= 0 || self.oldest_requested_before == Some(earliest) {
            return;
        }
        let Some(selection) = tab.selection.clone() else {
            return;
        };
        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            return;
        };
        self.oldest_requested_before = Some(earliest);
        let listing = selection.listing;
        let timeframe = tab.config.timeframe;
        let adjustment = tab.config.adjustment;
        let end = UnixMillis::new(earliest - 1);

        self.rpc
            .call(RpcSlot::OlderHistory, move |cancel| async move {
                let query = CandleQuery {
                    listing,
                    timeframe,
                    adjustment,
                    start: None,
                    end,
                    limit: INITIAL_HISTORY_LIMIT,
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Ok(Vec::new()),
                    res = source.candles(query) => res,
                }
            });
    }

    fn recompute_indicators(&mut self, config: &CandlestickTabConfig) {
        self.indicators = ComputedIndicators::compute(self.series.points(), &config.indicator);
    }

    fn apply_panel_visibility(&mut self, ctx: &mut WidgetContext<'_>) {
        let div_layout = if self.indicator_panel_open {
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
        } else {
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .display_none()
        };
        let slot_layout = if self.indicator_panel_open {
            LayoutStyle::default()
                .column()
                .width(px(INDICATOR_PANEL_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden()
        } else {
            LayoutStyle::default()
                .column()
                .width(px(INDICATOR_PANEL_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .display_none()
                .overflow_hidden()
        };
        let _ = ctx
            .ui
            .window
            .tree
            .set_layout_style(self.panel_divider, Arc::new(div_layout));
        let _ = ctx
            .ui
            .window
            .tree
            .set_layout_style(self.panel_slot, Arc::new(slot_layout));
        ctx.ui.window.mark_scene_dirty();
    }

    fn rebuild_toolbar(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let tf_anchor = self
            .timeframe_trigger
            .and_then(|n| ctx.ui.window.tree.geometry(n))
            .map_or(LogicalRect::ZERO, |g| g.world_rect);
        let adj_anchor = self
            .adjustment_trigger
            .and_then(|n| ctx.ui.window.tree.geometry(n))
            .map_or(LogicalRect::ZERO, |g| g.world_rect);

        if let Some((node, pid)) = self.open_popup.take() {
            ctx.ui.window.interaction.popups.close(pid);
            remove_subtree_clean(&mut ctx.ui, node);
        }
        clear_children_clean(&mut ctx.ui, self.toolbar_slot);

        let route_ready = tab.selection.is_some()
            && !matches!(
                self.waiting_reason,
                Some(WaitingReason::MarketNotLoaded | WaitingReason::RouteNotLoaded)
            );

        let tf_options: Vec<SelectOption> = self
            .supported_timeframes
            .iter()
            .map(|tf| SelectOption::new(tf.label(), tf.label()))
            .collect();
        let tf_selected = self
            .supported_timeframes
            .iter()
            .position(|&tf| tf == tab.config.timeframe)
            .or((!tf_options.is_empty()).then_some(0));
        let actions_tf_toggle = Rc::clone(&self.actions);
        let actions_tf_select = Rc::clone(&self.actions);
        let (tf_node, tf_popup) = Select::new(tf_options, tf_selected)
            .size(ControlSize::Xs)
            .width(px(64.0))
            .disabled(!route_ready)
            .open(
                self.open_select == Some(OpenSelectKind::Timeframe),
                tf_anchor,
            )
            .mount_with(
                &mut ctx.ui,
                self.toolbar_slot,
                move || {
                    actions_tf_toggle
                        .borrow_mut()
                        .push(UiAction::ToggleSelect(OpenSelectKind::Timeframe));
                },
                move |idx| {
                    actions_tf_select
                        .borrow_mut()
                        .push(UiAction::SelectTimeframe(idx));
                },
            );
        self.timeframe_trigger = Some(tf_node);
        if let Some(p) = tf_popup {
            self.open_popup = Some(p);
        }

        if self.supported_adjustments.len() > 1 {
            let adj_options: Vec<SelectOption> = self
                .supported_adjustments
                .iter()
                .map(|adj| {
                    let lbl = match adj {
                        Adjustment::None => ctx.text("widget.candlestick.adjust_none"),
                        Adjustment::Forward => ctx.text("widget.candlestick.adjust_forward"),
                    };
                    SelectOption::new(adj.label(), lbl)
                })
                .collect();
            let adj_selected = self
                .supported_adjustments
                .iter()
                .position(|&a| a == tab.config.adjustment)
                .or(Some(0));
            let actions_adj_toggle = Rc::clone(&self.actions);
            let actions_adj_select = Rc::clone(&self.actions);
            let (adj_node, adj_popup) = Select::new(adj_options, adj_selected)
                .size(ControlSize::Xs)
                .width(px(124.0))
                .disabled(!route_ready)
                .open(
                    self.open_select == Some(OpenSelectKind::Adjustment),
                    adj_anchor,
                )
                .mount_with(
                    &mut ctx.ui,
                    self.toolbar_slot,
                    move || {
                        actions_adj_toggle
                            .borrow_mut()
                            .push(UiAction::ToggleSelect(OpenSelectKind::Adjustment));
                    },
                    move |idx| {
                        actions_adj_select
                            .borrow_mut()
                            .push(UiAction::SelectAdjustment(idx));
                    },
                );
            self.adjustment_trigger = Some(adj_node);
            if let Some(p) = adj_popup {
                self.open_popup = Some(p);
            }
        } else {
            self.adjustment_trigger = None;
        }

        let actions_ind = Rc::clone(&self.actions);
        IconButton::new(
            IconName::Sliders,
            ctx.text("widget.candlestick.indicator.settings"),
        )
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .active(self.indicator_panel_open)
        .mount_with(&mut ctx.ui, self.toolbar_slot, move || {
            actions_ind
                .borrow_mut()
                .push(UiAction::ToggleIndicatorPanel);
        });
        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn rebuild_indicator_panel(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        clear_children_clean(&mut ctx.ui, self.panel_slot);
        if !self.indicator_panel_open {
            return;
        }
        mount_indicator_panel(
            &mut ctx.ui,
            self.panel_slot,
            &ctx.host.language,
            &tab.config.indicator,
            Rc::clone(&self.panel_actions),
        );
        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn clear_chart_surface(&mut self, ctx: &mut WidgetContext<'_>) {
        ctx.ui
            .window
            .charts
            .set(self.chart_node, ChartContent::default());
        clear_children_clean(&mut ctx.ui, self.yaxis_column);
        clear_children_clean(&mut ctx.ui, self.xaxis_row);
        clear_children_clean(&mut ctx.ui, self.legend_overlay);
        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn render_chart_and_axes(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) -> ChartRenderOutput {
        let tz = ctx.host.current_time_zone(ctx.reactive);
        let input = ChartRenderInput {
            points: self.series.points(),
            indicators: &self.indicators,
            indicator_config: &tab.config.indicator,
            viewport: self.viewport,
            timeframe: tab.config.timeframe,
            time_zone: tz,
            price_decimals: self.price_decimals,
            plot_width: self.last_plot_size.0,
            plot_height: self.last_plot_size.1,
            hover_local: self.hover_local,
            theme: &ctx.ui.theme,
        };
        let output = build_chart_scene(&input);

        ctx.ui
            .window
            .charts
            .set(self.chart_node, output.content.clone());

        clear_children_clean(&mut ctx.ui, self.yaxis_column);
        for label in &output.y_labels {
            let y_top = (label.y - 7.5).max(0.0);
            let pill_vis = match label.highlight_bg {
                Some(bg) => VisualStyle::default()
                    .with_background(bg)
                    .with_radius(px(3.0)),
                None => VisualStyle::default(),
            };
            let holder = ctx.ui.mount_box(
                self.yaxis_column,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(4.0), px(y_top))
                    .width(px(Y_AXIS_WIDTH - 8.0))
                    .height(px(15.0))
                    .padding(LogicalEdges::xy(px(3.0), px(0.0)))
                    .align_center()
                    .overflow_hidden(),
                pill_vis,
            );
            let mut ts = ctx.ui.theme.text_style(TextRole::Micro, label.fg);
            ts.tabular_nums = true;
            ts.wrap = TextWrap::NoWrap;
            ctx.ui
                .mount_text_styled(holder, label.text.clone(), ts, LayoutStyle::default());
        }

        clear_children_clean(&mut ctx.ui, self.xaxis_row);
        let mut x_style = ctx
            .ui
            .theme
            .text_style(TextRole::Micro, ctx.ui.theme.palette.text_muted);
        x_style.tabular_nums = true;
        x_style.wrap = TextWrap::NoWrap;
        for label in &output.x_labels {
            ctx.ui.mount_text_styled(
                self.xaxis_row,
                label.text.clone(),
                x_style.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(label.x), px(3.0)),
            );
        }

        clear_children_clean(&mut ctx.ui, self.legend_overlay);
        for legend in &output.band_legends {
            let mut ts = ctx.ui.theme.text_style(TextRole::Micro, legend.color);
            ts.tabular_nums = true;
            ts.wrap = TextWrap::NoWrap;
            let node = ctx.ui.mount_text_styled(
                self.legend_overlay,
                legend.text.clone(),
                ts,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(6.0), px(legend.y)),
            );
            if let Ok(rare) = ctx.ui.window.tree.rare_mut(node) {
                rare.pointer_transparent = true;
            }
        }

        mark_root_layout_dirty(&mut ctx.ui);
        output
    }

    fn rebuild_readout_strip(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        clear_children_clean(&mut ctx.ui, self.readout_strip);
        self.close_flash_node = None;

        let strip_w = self.last_strip_width;
        let palette = ctx.ui.theme.palette;

        let left = ctx.ui.mount_box(
            self.readout_strip,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut sym_style = ctx
            .ui
            .theme
            .text_style(TextRole::Label, palette.text_primary);
        sym_style.wrap = TextWrap::NoWrap;
        ctx.ui.mount_text_styled(
            left,
            self.display_symbol.clone(),
            sym_style,
            LayoutStyle::default().flex_shrink(0.0),
        );

        let readout_pt: Option<CandlePoint> = self
            .last_readout_index
            .and_then(|idx| self.series.points().get(idx).copied())
            .or_else(|| self.series.latest_point());

        if let Some(pt) = readout_pt {
            let is_up = pt.is_up();
            let dir_col = ctx.ui.theme.market_color(is_up);
            let dec = self.price_decimals;
            let o = format_price(pt.open, dec);
            let h = format_price(pt.high, dec);
            let l = format_price(pt.low, dec);
            let c = format_price(pt.close, dec);
            let v = format_compact_volume(pt.volume);
            let chg = format_percent(pt.change_pct(), 2, true);
            let amp = format_percent(pt.amplitude_pct(), 2, false);

            let mut num_muted = ctx
                .ui
                .theme
                .text_style(TextRole::Numeric, palette.text_secondary);
            num_muted.wrap = TextWrap::NoWrap;

            let mut num_dir = ctx.ui.theme.text_style(TextRole::Numeric, dir_col);
            num_dir.wrap = TextWrap::NoWrap;

            if strip_w >= 860.0 {
                if self.hover_local.is_some() {
                    let tz = ctx.host.current_time_zone(ctx.reactive);
                    let ts_text = format_hover_timestamp(pt.timestamp, tab.config.timeframe, tz);
                    let mut ts_style = ctx.ui.theme.text_style(TextRole::Micro, palette.text_muted);
                    ts_style.tabular_nums = true;
                    ts_style.wrap = TextWrap::NoWrap;
                    ctx.ui.mount_text_styled(
                        left,
                        ts_text,
                        ts_style,
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                }
                ctx.ui.mount_text_styled(
                    left,
                    format_smolstr!("O {o}  H {h}  L {l}"),
                    num_muted.clone(),
                    LayoutStyle::default().flex_shrink(0.0),
                );
                let close_box = ctx.ui.mount_box(
                    left,
                    LayoutStyle::default()
                        .row()
                        .padding(LogicalEdges::xy(px(4.0), px(1.0)))
                        .align_center()
                        .flex_shrink(0.0),
                    VisualStyle::default().with_radius(px(3.0)),
                );
                ctx.ui.mount_text_styled(
                    close_box,
                    format_smolstr!("C {c}"),
                    num_dir.clone(),
                    LayoutStyle::default(),
                );
                self.close_flash_node = Some(close_box);

                ctx.ui.mount_text_styled(
                    left,
                    format_smolstr!("V {v}"),
                    num_muted,
                    LayoutStyle::default().flex_shrink(0.0),
                );
                ctx.ui.mount_text_styled(
                    left,
                    format_smolstr!("{chg}  Amp {amp}"),
                    num_dir,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            } else if strip_w >= 580.0 {
                ctx.ui.mount_text_styled(
                    left,
                    format_smolstr!("O {o} H {h} L {l}"),
                    num_muted,
                    LayoutStyle::default().flex_shrink(0.0),
                );
                let close_box = ctx.ui.mount_box(
                    left,
                    LayoutStyle::default()
                        .row()
                        .padding(LogicalEdges::xy(px(3.0), px(1.0)))
                        .align_center()
                        .flex_shrink(0.0),
                    VisualStyle::default().with_radius(px(3.0)),
                );
                ctx.ui.mount_text_styled(
                    close_box,
                    format_smolstr!("C {c}"),
                    num_dir.clone(),
                    LayoutStyle::default(),
                );
                self.close_flash_node = Some(close_box);
                ctx.ui.mount_text_styled(
                    left,
                    format_smolstr!("V {v} {chg}"),
                    num_dir,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            } else {
                let close_box = ctx.ui.mount_box(
                    left,
                    LayoutStyle::default()
                        .row()
                        .padding(LogicalEdges::xy(px(3.0), px(1.0)))
                        .align_center()
                        .flex_shrink(0.0),
                    VisualStyle::default().with_radius(px(3.0)),
                );
                ctx.ui.mount_text_styled(
                    close_box,
                    format_smolstr!("C {c}"),
                    num_dir.clone(),
                    LayoutStyle::default(),
                );
                self.close_flash_node = Some(close_box);
                ctx.ui.mount_text_styled(
                    left,
                    chg,
                    num_dir,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            }
        }

        if strip_w >= 540.0 {
            let right = ctx.ui.mount_box(
                self.readout_strip,
                LayoutStyle::default()
                    .row()
                    .flex_shrink(0.0)
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            if let Some(latest) = self.series.latest_point()
                && let Some(countdown) =
                    format_close_countdown(latest.timestamp, tab.config.timeframe)
            {
                Badge::new(countdown)
                    .tone(BadgeTone::Neutral)
                    .mount(&mut ctx.ui, right);
            }
            FeedStatusPill::new(self.feed_status).mount(&mut ctx.ui, right);
        }

        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn to_plot_local(&self, ctx: &WidgetContext<'_>, screen: LogicalPoint) -> Option<LogicalPoint> {
        let geom = ctx.ui.window.tree.geometry(self.plot_canvas_box)?;
        let origin = geom.world_rect.origin;
        Some(LogicalPoint::new(
            px(screen.x.value() - origin.x.value()),
            px(screen.y.value() - origin.y.value()),
        ))
    }
}

fn body_surface_color(theme: &Theme) -> ui_core::color::Color {
    blend_over(theme.palette.glass_panel, theme.palette.canvas)
}

fn clear_children_clean(ctx: &mut UiContext<'_>, parent: NodeId) {
    let children: Vec<NodeId> = ctx.window.tree.children(parent).collect();
    for child in children {
        remove_subtree_clean(ctx, child);
    }
    ctx.window.layout.clear_cache(parent);
}

fn remove_subtree_clean(ctx: &mut UiContext<'_>, root: NodeId) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        ctx.window.layout.clear_cache(node);
        let mut child = ctx.window.tree.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = ctx.window.tree.next_sibling(c);
        }
    }
    ctx.window.remove_node(root);
}

fn mark_root_layout_dirty(ctx: &mut UiContext<'_>) {
    let root = ctx.root();
    ctx.window
        .tree
        .mark_dirty(root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
    ctx.window.mark_scene_dirty();
}

fn wire_chart_events(
    ctx: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<UiAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui_core::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(UiAction::ChartPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                actions
                    .borrow_mut()
                    .push(UiAction::ChartPointerDown(position));
                Propagation::Stop
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } => {
                actions.borrow_mut().push(UiAction::ChartPointerUp);
                Propagation::Continue
            }
            RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(UiAction::ChartPointerLeave);
                Propagation::Continue
            }
            RoutedEvent::Scroll {
                position,
                delta_x,
                delta_y,
                ..
            } => {
                actions.borrow_mut().push(UiAction::ChartWheel {
                    position,
                    delta_x,
                    delta_y,
                });
                Propagation::Stop
            }
            _ => Propagation::Continue,
        },
    ));
    let h_target = Rc::clone(&handler);
    ctx.window
        .interaction
        .on_event(plot_node, EventPhase::Target, move |ev, _| {
            (h_target.borrow_mut())(ev)
        });
    ctx.window
        .interaction
        .on_event(plot_node, EventPhase::Bubble, move |ev, _| {
            (handler.borrow_mut())(ev)
        });
}

fn current_reader_generation(ctx: &WidgetContext<'_>) -> u64 {
    ctx.host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation())
}

fn has_any_candlestick_route(catalog: &dyn CatalogReader) -> bool {
    let snapshot = catalog.snapshot();
    snapshot.scopes().iter().any(|scope| {
        scope.capabilities.contains(CapabilityId::Candlesticks)
            && snapshot.listings_for_route(&scope.route).next().is_some()
    })
}

fn notice_for_waiting_reason(reason: WaitingReason, lang: &LanguageState) -> WidgetStatusState {
    match reason {
        WaitingReason::MarketNotLoaded => {
            let markets: Vec<SmolStr> = venues_supporting(CapabilityId::Candlesticks)
                .into_iter()
                .map(|v| lang.text(v.display_name_key()))
                .collect();
            let desc = SmolStr::new(markets.join(", "));
            WidgetStatusState::Waiting(
                NoticeSpec::new(LocalizedText::key("instrument_selector.market_not_loaded"))
                    .with_description(LocalizedText::literal(desc)),
            )
        }
        WaitingReason::SelectInstrument => {
            let prompt = strip_html_tags(&lang.text("widget.candlestick.select_instrument_prompt"));
            WidgetStatusState::Waiting(NoticeSpec::new(LocalizedText::literal(prompt)))
        }
        WaitingReason::RouteNotLoaded => WidgetStatusState::Waiting(NoticeSpec::new(
            LocalizedText::key("instrument_selector.market_not_loaded"),
        )),
        WaitingReason::NoData => {
            WidgetStatusState::Waiting(NoticeSpec::new(LocalizedText::key("common.no_data")))
        }
    }
}

fn strip_html_tags(input: &str) -> SmolStr {
    let mut out = String::with_capacity(input.len());
    let mut inside = false;
    for ch in input.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    SmolStr::new(out.trim())
}

fn localize_market_error(err: &MarketError, lang: &LanguageState) -> SmolStr {
    let tr = lang.translate();
    let key = err.i18n_key();
    match err {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = lang.text(venue.display_name_key());
            tr.format(key, &[("market", &market)])
        }
        MarketError::UnsupportedCapability { route, capability } => {
            let route_s = format_smolstr!("{}:{}", route.venue.as_str(), route.scope.as_str());
            let cap_s = format_smolstr!("{capability:?}");
            tr.format(key, &[("capability", &cap_s), ("route", &route_s)])
        }
        MarketError::Network { reason, .. } => tr.format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } => tr.format(key, &[("operation", reason)]),
        MarketError::ListingNotFound(_)
        | MarketError::NoOrderBook
        | MarketError::RateLimited
        | MarketError::Timeout
        | MarketError::InvalidRequest { .. }
        | MarketError::Cancelled
        | MarketError::ServiceClosed => lang.text(key),
    }
}
