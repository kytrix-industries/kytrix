use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use data_core::{LocalizedError as _, StreamCloseReason, StreamEvent, StreamState, UnixMillis};
use market_model::{
    Adjustment, Candle, CandleQuery, CapabilityId, CapabilitySet, CatalogReader,
    InstrumentSelection, MarketDataSource, MarketError, TimeFrame, VenueId, venues_supporting,
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::ChartContent,
    controls::{
        button::{Button, ButtonTone},
        select::{Select, SelectOption, SelectTone},
    },
    event::PointerButton,
    finance::metric::FeedStatus,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::StatusBeacon},
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::TextWrap,
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::prelude::*;

use crate::{
    config::{
        CandlestickTabConfig, ChartTimeZone, IndicatorKind, PriceScaleMode, SUBPLOT_WEIGHT_MAX,
        SUBPLOT_WEIGHT_MIN, adjustment_label_key, quick_timeframes_for_route,
        timeframe_short_label,
    },
    goto_popover::{GoToAction, GoToPopoverHandle, open_goto_popover},
    indicators::IndicatorEngine,
    modal::{IndicatorModal, IndicatorModalAction, apply_modal_action},
    overlay::{PersistentChartOverlay, SplitterEvent, X_AXIS_HEIGHT, Y_AXIS_WIDTH},
    scene::{BaseSceneOutput, SceneScratch, build_base_chart_scene, evaluate_crosshair},
    store::{
        CandleStore, CandlestickWarm, DEFAULT_STEP_PX, INITIAL_HISTORY_LIMIT, MAX_CANDLES,
        MIN_STEP_PX,
    },
    time_axis::{
        TIME_ZONE_PRESETS, format_close_countdown, format_timezone_button_label,
        format_timezone_preset_label, now_unix_ms, resolve_utc_offset, timeframe_millis,
    },
    viewport::{BandLayout, ChartViewport, YTransform},
};

const TOP_TOOLBAR_HEIGHT: f32 = 30.0;
const BOTTOM_TOOLBAR_HEIGHT: f32 = 28.0;
const PREFETCH_EDGE_BARS: usize = 15;
const TICKER_FRESHNESS_WINDOW: Duration = Duration::from_millis(2_000);

pub const fn supports_live_ticker_fusion(
    venue: VenueId,
    capabilities: CapabilitySet,
    adjustment: Adjustment,
) -> bool {
    matches!(adjustment, Adjustment::None)
        && capabilities.contains(CapabilityId::Tickers)
        && matches!(venue, VenueId::Binance | VenueId::Okx)
}

static BASE_CHART_BUILD_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn base_chart_builds_total() -> u64 {
    BASE_CHART_BUILD_COUNTER.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StreamSlot {
    LiveFeed,
    TickerFeed,
    Countdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RpcSlot {
    OlderHistory,
    HistoricalAnchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitingReason {
    MarketNotLoaded,
    SelectInstrument,
    RouteNotLoaded,
    Connecting,
    Loading,
    NoData,
}

#[derive(Clone, Debug)]
enum FeedEvent {
    Connected,
    Reconnecting { attempt: u32 },
    InitialHistory(Vec<Candle>),
    LiveCandle(Box<Candle>),
    LiveTicker { price: f64, timestamp_ms: i64 },
    TickerEnded,
    StreamClosed(StreamCloseReason),
    Failed(MarketError),
    CountdownTick,
}

#[derive(Clone, Copy, Debug)]
enum UiAction {
    OpenSymbolPicker,
    SelectTimeframe(TimeFrame),
    SelectAdjustment(Adjustment),
    SelectPriceScale(PriceScaleMode),
    SelectTimeZone(ChartTimeZone),
    OpenIndicatorModal,
    ToggleGoToPopover,
    GoToLatest,
    ResetXAxis,
    ResetYAxis,
    Retry,
    ChartPointerMove(LogicalPoint),
    ChartPointerDown(LogicalPoint),
    ChartPointerUp,
    ChartPointerLeave,
    ChartWheel {
        position: LogicalPoint,
        delta_x: f32,
        delta_y: f32,
    },
    YAxisPointerDown {
        position: LogicalPoint,
        click_count: u8,
    },
    YAxisPointerMove(LogicalPoint),
    YAxisPointerUp,
    XAxisPointerDown {
        position: LogicalPoint,
        click_count: u8,
    },
    XAxisPointerMove(LogicalPoint),
    XAxisPointerUp,
}

#[derive(Clone, Copy, Debug)]
enum DragState {
    CanvasPan {
        start_x: f32,
        start_y: f32,
        start_scroll: f32,
        start_y_manual: Option<(f64, f64)>,
    },
    YAxisScale {
        start_y: f32,
        start_range: (f64, f64),
    },
    XAxisZoom {
        start_x: f32,
        start_step: f32,
        start_scroll: f32,
    },
    SubPlotResize {
        splitter_idx: usize,
        kind: IndicatorKind,
        start_y: f32,
        start_weight: u16,
    },
}

pub struct CandlestickWidget {
    body_root: NodeId,
    top_toolbar: NodeId,
    top_left: NodeId,
    top_right: NodeId,
    top_divider: NodeId,
    plot_canvas_box: NodeId,
    chart_node: NodeId,
    yaxis_divider: NodeId,
    yaxis_column: NodeId,
    xaxis_divider: NodeId,
    xaxis_and_corner: NodeId,
    xaxis_row: NodeId,
    corner_divider: NodeId,
    chart_status_overlay: NodeId,
    bottom_divider: NodeId,
    bottom_toolbar: NodeId,
    bottom_left: NodeId,
    bottom_right: NodeId,
    chrome_visible: bool,

    goto_trigger: Option<NodeId>,

    overlay: PersistentChartOverlay,
    goto_popover: Option<GoToPopoverHandle>,
    indicator_modal: Option<IndicatorModal>,
    last_modal_kind: IndicatorKind,
    has_candles: Rc<Cell<bool>>,

    actions: Rc<RefCell<Vec<UiAction>>>,
    modal_actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
    goto_actions: Rc<RefCell<Vec<GoToAction>>>,
    splitter_events: Rc<RefCell<Vec<SplitterEvent>>>,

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

    store: CandleStore,
    indicators: IndicatorEngine,
    viewport: ChartViewport,
    scratch: SceneScratch,
    last_bands: BandLayout,
    last_main_transform: Option<YTransform>,
    last_sub_transforms: Vec<(IndicatorKind, YTransform)>,
    last_visible_start: usize,
    last_lod_active: bool,
    last_rendered_bars: usize,
    base_chart_builds: u64,

    hover_local: Option<LogicalPoint>,
    last_legend_index: Option<usize>,
    drag_state: Option<DragState>,
    last_plot_size: (f32, f32),
    last_custom_x_shown: bool,
    last_custom_y_shown: bool,

    history_exhausted: bool,
    oldest_requested_before: Option<i64>,
    pending_anchor_target: Option<i64>,
    feed_status: FeedStatus,
    waiting_reason: Option<WaitingReason>,
    last_error: Option<MarketError>,
    stream_closed_reason: Option<StreamCloseReason>,
    countdown_active: bool,
    last_ticker_received_at: Option<Instant>,
}

impl CandlestickWidget {
    pub fn base_chart_builds(&self) -> u64 {
        self.base_chart_builds
    }

    pub fn store_len(&self) -> usize {
        self.store.len()
    }

    pub fn lod_active(&self) -> bool {
        self.last_lod_active
    }

    pub fn rendered_bars(&self) -> usize {
        self.last_rendered_bars
    }

    pub fn viewport(&self) -> ChartViewport {
        self.viewport
    }
}

impl InstrumentTabWidget for CandlestickWidget {
    type TabConfig = CandlestickTabConfig;
    type TabWarm = CandlestickWarm;

    const ALLOW_DUPLICATE_INSTRUMENTS: bool = true;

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

    fn default_new_tab_config(&self, ctx: &WidgetContext<'_>) -> Self::TabConfig {
        let mut cfg = ctx.default_widget_config::<CandlestickTabConfig>(&Self::DESCRIPTOR.id);
        cfg.sanitize();
        cfg
    }

    fn tab_label(
        &self,
        tab: &TabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        match &tab.selection {
            Some(sel) => {
                let sym = host.format_instrument(sel);
                let tf = timeframe_short_label(tab.config.timeframe);
                format_smolstr!("{sym} · {tf}")
            }
            None => host.language.text("widget.candlestick.select_instrument"),
        }
    }

    fn mount_view(body_slot: NodeId, _toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let actions: Rc<RefCell<Vec<UiAction>>> = Rc::new(RefCell::new(Vec::new()));
        let modal_actions: Rc<RefCell<Vec<IndicatorModalAction>>> =
            Rc::new(RefCell::new(Vec::new()));
        let goto_actions: Rc<RefCell<Vec<GoToAction>>> = Rc::new(RefCell::new(Vec::new()));
        let splitter_events: Rc<RefCell<Vec<SplitterEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let divider_col = ctx.ui.theme.palette.divider;

        let body_root = ctx.ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let top_toolbar = ctx.ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TOP_TOOLBAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
        );
        let top_left = ctx.ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let top_right = ctx.ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );

        let top_divider = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let chart_region = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_and_yaxis = ctx.ui.mount_box(
            chart_region,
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
        ctx.ui.window.set_pointer_transparent(chart_node, true);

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
        ctx.ui.set_cursor(yaxis_column, Cursor::ResizeNs);

        let xaxis_divider = ctx.ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let xaxis_and_corner = ctx.ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let xaxis_row = ctx.ui.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.set_cursor(xaxis_row, Cursor::ResizeEw);

        let corner_divider = ctx.ui.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let _axis_corner = ctx.ui.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .width(px(Y_AXIS_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_status_overlay = ctx.ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(10.0))
                .display_none(),
            VisualStyle::default(),
        );
        ctx.ui.set_z_index(chart_status_overlay, 25);

        let bottom_divider = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let bottom_toolbar = ctx.ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(BOTTOM_TOOLBAR_HEIGHT))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
        );
        let bottom_left = ctx.ui.mount_box(
            bottom_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let bottom_right = ctx.ui.mount_box(
            bottom_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );

        let overlay = PersistentChartOverlay::mount(
            &mut ctx.ui,
            plot_canvas_box,
            yaxis_column,
            xaxis_row,
            Rc::clone(&splitter_events),
        );

        let has_candles = Rc::new(Cell::new(false));
        wire_plot_events(
            &mut ctx.ui,
            plot_canvas_box,
            Rc::clone(&actions),
            Rc::clone(&has_candles),
        );
        wire_yaxis_events(&mut ctx.ui, yaxis_column, Rc::clone(&actions));
        wire_xaxis_events(&mut ctx.ui, xaxis_row, Rc::clone(&actions));

        let vp = ctx.ui.window.viewport();
        let est_plot_w = (vp.width.value() - Y_AXIS_WIDTH - 24.0).max(200.0);
        let est_plot_h =
            (vp.height.value() - TOP_TOOLBAR_HEIGHT - BOTTOM_TOOLBAR_HEIGHT - X_AXIS_HEIGHT - 40.0)
                .max(160.0);

        let channel = WidgetChannel::new(256, ctx.host.dispatcher.clone());
        let streams = StreamScope::new(ctx.host.runtime.clone());
        let rpc = KeyedRpcRunner::new(ctx.host.runtime.clone(), ctx.host.dispatcher.clone());

        Self {
            body_root,
            top_toolbar,
            top_left,
            top_right,
            top_divider,
            plot_canvas_box,
            chart_node,
            yaxis_divider,
            yaxis_column,
            xaxis_divider,
            xaxis_and_corner,
            xaxis_row,
            corner_divider,
            chart_status_overlay,
            bottom_divider,
            bottom_toolbar,
            bottom_left,
            bottom_right,
            chrome_visible: true,
            goto_trigger: None,
            overlay,
            goto_popover: None,
            indicator_modal: None,
            last_modal_kind: IndicatorKind::Ma,
            has_candles,
            actions,
            modal_actions,
            goto_actions,
            splitter_events,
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
            store: CandleStore::default(),
            indicators: IndicatorEngine::default(),
            viewport: ChartViewport::default(),
            scratch: SceneScratch::default(),
            last_bands: BandLayout::default(),
            last_main_transform: None,
            last_sub_transforms: Vec::new(),
            last_visible_start: 0,
            last_lod_active: false,
            last_rendered_bars: 0,
            base_chart_builds: 0,
            hover_local: None,
            last_legend_index: None,
            drag_state: None,
            last_plot_size: (est_plot_w, est_plot_h),
            last_custom_x_shown: false,
            last_custom_y_shown: false,
            history_exhausted: false,
            oldest_requested_before: None,
            pending_anchor_target: None,
            feed_status: FeedStatus::Disconnected,
            waiting_reason: None,
            last_error: None,
            stream_closed_reason: None,
            countdown_active: false,
            last_ticker_received_at: None,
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
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
        self.hover_local = None;
        self.last_legend_index = None;
        self.store.clear();
        self.has_candles.set(false);
        self.indicators.clear();
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.pending_anchor_target = None;
        self.last_error = None;
        self.stream_closed_reason = None;
        self.active_selection = tab.selection.clone();
        self.last_host_catalog_generation = ctx.host.catalog.generation();
        self.last_reader_catalog_generation = current_reader_generation(ctx);

        tab.config.sanitize();
        tab.has_content = true;
        tab.status = WidgetStatusState::Ready;

        let warm_restored = if let Some(warm) = tab.warm.take()
            && warm.timeframe == tab.config.timeframe
            && warm.adjustment == tab.config.adjustment
        {
            self.viewport = ChartViewport {
                step_px: warm.step_px.clamp(MIN_STEP_PX, crate::store::MAX_STEP_PX),
                scroll_offset: warm.scroll_offset.max(0.0),
                x_custom_zoom: warm.x_custom_zoom,
                y_manual: warm.y_manual,
            };
            self.price_decimals = warm.price_decimals;
            self.quantity_decimals = warm.quantity_decimals;
            if !warm.candles.is_empty() {
                self.store.seed_points(warm.candles);
                self.has_candles.set(true);
                true
            } else {
                false
            }
        } else {
            self.viewport = ChartViewport {
                step_px: DEFAULT_STEP_PX,
                scroll_offset: 0.0,
                x_custom_zoom: false,
                y_manual: None,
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
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
        if tab.selection.is_some() {
            tab.warm = Some(CandlestickWarm {
                candles: self.store.export_warm(),
                step_px: self.viewport.step_px,
                scroll_offset: self.viewport.scroll_offset,
                x_custom_zoom: self.viewport.x_custom_zoom,
                y_manual: self.viewport.y_manual,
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
        let mut needs_top_toolbar = false;
        let mut needs_bottom_toolbar = false;
        let mut needs_status_overlay = false;
        let mut needs_base_chart = false;
        let mut needs_crosshair_only = false;
        let mut needs_status_dot = false;

        let host_gen = ctx.host.catalog.generation();
        let reader_gen = current_reader_generation(ctx);
        if host_gen != self.last_host_catalog_generation
            || reader_gen != self.last_reader_catalog_generation
        {
            self.last_host_catalog_generation = host_gen;
            self.last_reader_catalog_generation = reader_gen;
            self.reconcile_catalog_change(active_tab, ctx);
        }

        if let Some(geom) = ctx.ui.window.node_geometry(self.plot_canvas_box) {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if w > 10.0
                && h > 10.0
                && ((w - self.last_plot_size.0).abs() > 1.0
                    || (h - self.last_plot_size.1).abs() > 1.0)
            {
                self.last_plot_size = (w, h);
                self.viewport.clamp(self.store.len(), w);
                needs_base_chart = true;
            }
        }

        let splitter_evs: Vec<SplitterEvent> =
            std::mem::take(&mut *self.splitter_events.borrow_mut());
        for sev in splitter_evs {
            match sev {
                SplitterEvent::Hover(idx, hovered) => {
                    self.overlay
                        .set_splitter_hovered(ctx.ui.window, &ctx.ui.theme, idx, hovered);
                }
                SplitterEvent::Down(idx, pos) => {
                    if let Some(div) = self.last_bands.dividers.get(idx)
                        && let Some(handle) = self.overlay.splitter_node(idx)
                    {
                        self.drag_state = Some(DragState::SubPlotResize {
                            splitter_idx: idx,
                            kind: div.subplot_kind,
                            start_y: pos.y.value(),
                            start_weight: active_tab.config.subplot_weights.get(div.subplot_kind),
                        });
                        ctx.ui
                            .window
                            .capture_pointer_with_cursor(handle, Cursor::Grabbing);
                        self.overlay
                            .set_splitter_dragging(ctx.ui.window, &ctx.ui.theme, Some(idx));
                        needs_crosshair_only = true;
                    }
                }
                SplitterEvent::Move(idx, pos) => {
                    if let Some(DragState::SubPlotResize {
                        splitter_idx,
                        kind,
                        start_y,
                        start_weight,
                    }) = self.drag_state
                        && splitter_idx == idx
                    {
                        let dy = pos.y.value() - start_y;
                        let plot_h = self.last_plot_size.1.max(100.0);
                        let delta_weight = (-dy / plot_h * 1000.0).round() as i32;
                        let next_w = (i32::from(start_weight) + delta_weight)
                            .clamp(i32::from(SUBPLOT_WEIGHT_MIN), i32::from(SUBPLOT_WEIGHT_MAX))
                            as u16;
                        if active_tab.config.subplot_weights.get(kind) != next_w {
                            active_tab.config.subplot_weights.set(kind, next_w);
                            self.persist_config(active_tab, ctx);
                            needs_base_chart = true;
                        }
                    }
                }
                SplitterEvent::Up(idx) => {
                    if let Some(DragState::SubPlotResize { splitter_idx, .. }) = self.drag_state
                        && splitter_idx == idx
                    {
                        self.drag_state = None;
                        if let Some(handle) = self.overlay.splitter_node(idx) {
                            ctx.ui.window.release_pointer(handle);
                        }
                        self.overlay
                            .set_splitter_dragging(ctx.ui.window, &ctx.ui.theme, None);
                        needs_crosshair_only = true;
                    }
                }
            }
        }

        let ui_actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in ui_actions {
            match action {
                UiAction::OpenSymbolPicker => {
                    self.close_all_popups(ctx);
                    ctx.request_instrument_picker();
                }
                UiAction::SelectTimeframe(tf) => {
                    self.close_all_popups(ctx);
                    if active_tab.config.timeframe != tf && self.supported_timeframes.contains(&tf)
                    {
                        active_tab.config.timeframe = tf;
                        self.persist_config(active_tab, ctx);
                        ctx.mark_tabs_dirty();
                        self.restart_for_config_change(active_tab, ctx);
                    }
                }
                UiAction::SelectAdjustment(adj) => {
                    self.close_all_popups(ctx);
                    if active_tab.config.adjustment != adj
                        && self.supported_adjustments.contains(&adj)
                    {
                        active_tab.config.adjustment = adj;
                        self.persist_config(active_tab, ctx);
                        self.restart_for_config_change(active_tab, ctx);
                    }
                }
                UiAction::SelectPriceScale(mode) => {
                    if active_tab.config.price_scale != mode {
                        active_tab.config.price_scale = mode;
                        self.viewport.reset_y();
                        self.persist_config(active_tab, ctx);
                        needs_base_chart = true;
                    }
                }
                UiAction::SelectTimeZone(tz) => {
                    if active_tab.config.time_zone != tz {
                        active_tab.config.time_zone = tz;
                        self.persist_config(active_tab, ctx);
                        needs_base_chart = true;
                    }
                }
                UiAction::OpenIndicatorModal => {
                    self.close_goto_popover(ctx, true);
                    if self.indicator_modal.is_some() {
                        self.close_indicator_modal(ctx, true);
                    } else {
                        let modal = IndicatorModal::open(
                            &mut ctx.ui,
                            &active_tab.config.indicator,
                            &ctx.host.language,
                            self.last_modal_kind,
                            Rc::clone(&self.modal_actions),
                        );
                        self.indicator_modal = Some(modal);
                    }
                }
                UiAction::ToggleGoToPopover => {
                    if self.goto_popover.is_some() {
                        self.close_goto_popover(ctx, true);
                    } else if let Some(trigger) = self.goto_trigger {
                        let init_ts = self.store.latest_timestamp().unwrap_or_else(now_unix_ms);
                        let offset = resolve_utc_offset(active_tab.config.time_zone);
                        self.goto_popover = open_goto_popover(
                            &mut ctx.ui,
                            trigger,
                            init_ts,
                            offset,
                            &ctx.host.language,
                            Rc::clone(&self.goto_actions),
                        );
                    }
                }
                UiAction::GoToLatest => {
                    self.close_goto_popover(ctx, true);
                    if self.store.historical_anchor().is_some() {
                        self.store.clear_historical_anchor();
                        self.viewport.jump_to_latest();
                        self.restart_for_config_change(active_tab, ctx);
                    } else if !self.store.is_empty() {
                        self.viewport.jump_to_latest();
                        needs_base_chart = true;
                    }
                }
                UiAction::ResetXAxis => {
                    self.viewport
                        .reset_x(self.store.len(), self.last_plot_size.0);
                    needs_bottom_toolbar = true;
                    needs_base_chart = true;
                }
                UiAction::ResetYAxis => {
                    self.viewport.reset_y();
                    needs_bottom_toolbar = true;
                    needs_base_chart = true;
                }
                UiAction::Retry => {
                    self.retry_active(active_tab, ctx);
                }
                UiAction::ChartPointerDown(pos) => {
                    if !self.store.is_empty() {
                        self.drag_state = Some(DragState::CanvasPan {
                            start_x: pos.x.value(),
                            start_y: pos.y.value(),
                            start_scroll: self.viewport.scroll_offset,
                            start_y_manual: self.viewport.y_manual,
                        });
                        ctx.ui
                            .window
                            .capture_pointer_with_cursor(self.plot_canvas_box, Cursor::Grabbing);
                        needs_crosshair_only = true;
                    }
                }
                UiAction::ChartPointerMove(pos) => {
                    if let Some(local) = self.to_plot_local(ctx, pos) {
                        self.hover_local = Some(local);
                        if let Some(DragState::CanvasPan {
                            start_x,
                            start_y,
                            start_scroll,
                            start_y_manual,
                        }) = self.drag_state
                        {
                            let dx = pos.x.value() - start_x;
                            let mut changed = self.viewport.pan_from(
                                start_scroll,
                                dx,
                                self.store.len(),
                                self.last_plot_size.0,
                            );
                            if let Some(y_range) = start_y_manual {
                                let dy = pos.y.value() - start_y;
                                if self.viewport.pan_manual_y(
                                    y_range,
                                    dy,
                                    self.last_bands.main.draw_height,
                                ) {
                                    changed = true;
                                }
                            }
                            if changed {
                                needs_base_chart = true;
                            }
                        } else {
                            needs_crosshair_only = true;
                        }
                    }
                }
                UiAction::ChartPointerUp => {
                    if matches!(self.drag_state, Some(DragState::CanvasPan { .. })) {
                        self.drag_state = None;
                        ctx.ui.window.release_pointer(self.plot_canvas_box);
                        needs_crosshair_only = true;
                    }
                }
                UiAction::ChartPointerLeave => {
                    if self.drag_state.is_none() && self.hover_local.take().is_some() {
                        needs_crosshair_only = true;
                    }
                }
                UiAction::ChartWheel {
                    position,
                    delta_x,
                    delta_y,
                } => {
                    if !self.store.is_empty() {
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
                            self.store.len(),
                            self.last_plot_size.0,
                        ) {
                            needs_base_chart = true;
                        }
                    }
                }
                UiAction::YAxisPointerDown {
                    position,
                    click_count,
                } => {
                    if click_count >= 2 {
                        if self.viewport.has_custom_y() {
                            self.viewport.reset_y();
                            needs_bottom_toolbar = true;
                            needs_base_chart = true;
                        }
                    } else if let Some(tr) = self.last_main_transform {
                        self.drag_state = Some(DragState::YAxisScale {
                            start_y: position.y.value(),
                            start_range: (tr.domain_min, tr.domain_max),
                        });
                        ctx.ui.window.capture_pointer(self.yaxis_column);
                        needs_crosshair_only = true;
                    }
                }
                UiAction::YAxisPointerMove(pos) => {
                    if let Some(DragState::YAxisScale {
                        start_y,
                        start_range,
                    }) = self.drag_state
                    {
                        let dy = pos.y.value() - start_y;
                        if self.viewport.scale_manual_y(start_range, dy) {
                            needs_base_chart = true;
                        }
                    }
                }
                UiAction::YAxisPointerUp => {
                    if matches!(self.drag_state, Some(DragState::YAxisScale { .. })) {
                        self.drag_state = None;
                        ctx.ui.window.release_pointer(self.yaxis_column);
                        needs_crosshair_only = true;
                    }
                }
                UiAction::XAxisPointerDown {
                    position,
                    click_count,
                } => {
                    if click_count >= 2 {
                        self.viewport
                            .reset_x(self.store.len(), self.last_plot_size.0);
                        needs_bottom_toolbar = true;
                        needs_base_chart = true;
                    } else if !self.store.is_empty() {
                        self.drag_state = Some(DragState::XAxisZoom {
                            start_x: position.x.value(),
                            start_step: self.viewport.step_px,
                            start_scroll: self.viewport.scroll_offset,
                        });
                        ctx.ui.window.capture_pointer(self.xaxis_row);
                        needs_crosshair_only = true;
                    }
                }
                UiAction::XAxisPointerMove(pos) => {
                    if let Some(DragState::XAxisZoom {
                        start_x,
                        start_step,
                        start_scroll,
                    }) = self.drag_state
                    {
                        let dx = pos.x.value() - start_x;
                        if self.viewport.zoom_from_axis_drag(
                            start_step,
                            start_scroll,
                            dx,
                            self.store.len(),
                            self.last_plot_size.0,
                        ) {
                            needs_base_chart = true;
                        }
                    }
                }
                UiAction::XAxisPointerUp => {
                    if matches!(self.drag_state, Some(DragState::XAxisZoom { .. })) {
                        self.drag_state = None;
                        ctx.ui.window.release_pointer(self.xaxis_row);
                        needs_crosshair_only = true;
                    }
                }
            }
        }

        let goto_actions: Vec<GoToAction> = std::mem::take(&mut *self.goto_actions.borrow_mut());
        for ga in goto_actions {
            match ga {
                GoToAction::Dismiss => {
                    self.close_goto_popover(ctx, false);
                }
                GoToAction::JumpTo(ts) => {
                    if ts == i64::MIN {
                        if let Some(pop) = self.goto_popover {
                            pop.show_invalid(ctx.ui.window);
                        }
                    } else {
                        self.close_goto_popover(ctx, true);
                        if self.jump_to_timestamp(ts, active_tab, ctx) {
                            needs_base_chart = true;
                        }
                    }
                }
            }
        }

        let modal_actions: Vec<IndicatorModalAction> =
            std::mem::take(&mut *self.modal_actions.borrow_mut());
        for ma in modal_actions {
            match ma {
                IndicatorModalAction::Dismiss => {
                    self.close_indicator_modal(ctx, false);
                }
                IndicatorModalAction::SearchChanged(q) => {
                    if let Some(modal) = &mut self.indicator_modal {
                        modal.search_query = q;
                        modal.refresh_list(
                            &mut ctx.ui,
                            &active_tab.config.indicator,
                            &ctx.host.language,
                            Rc::clone(&self.modal_actions),
                        );
                    }
                }
                IndicatorModalAction::SelectKind(kind) => {
                    self.last_modal_kind = kind;
                    if let Some(modal) = &mut self.indicator_modal {
                        modal.selected = kind;
                        modal.refresh_list(
                            &mut ctx.ui,
                            &active_tab.config.indicator,
                            &ctx.host.language,
                            Rc::clone(&self.modal_actions),
                        );
                        modal.refresh_detail(
                            &mut ctx.ui,
                            &active_tab.config.indicator,
                            &ctx.host.language,
                            Rc::clone(&self.modal_actions),
                        );
                    }
                }
                IndicatorModalAction::PeriodInvalid(invalid) => {
                    if let Some(modal) = &self.indicator_modal {
                        modal.set_period_invalid(ctx.ui.window, invalid);
                    }
                }
                other => {
                    let (changed, refresh_list, refresh_detail) =
                        apply_modal_action(&mut active_tab.config.indicator, &other);
                    if changed {
                        active_tab.config.indicator.sanitize();
                        self.persist_config(active_tab, ctx);
                        self.indicators
                            .recompute_all(&self.store, &active_tab.config.indicator);
                        needs_top_toolbar = true;
                        needs_base_chart = true;
                        if let Some(modal) = &mut self.indicator_modal {
                            if refresh_list {
                                modal.refresh_list(
                                    &mut ctx.ui,
                                    &active_tab.config.indicator,
                                    &ctx.host.language,
                                    Rc::clone(&self.modal_actions),
                                );
                            }
                            if refresh_detail {
                                modal.refresh_detail(
                                    &mut ctx.ui,
                                    &active_tab.config.indicator,
                                    &ctx.host.language,
                                    Rc::clone(&self.modal_actions),
                                );
                            }
                        }
                    }
                }
            }
        }

        let feed_events = self.channel.drain_events();
        for event in feed_events {
            match event {
                FeedEvent::Connected => {
                    let next_status = FeedStatus::Connected {
                        latency_ms: 12,
                        hz: 60,
                    };
                    if self.feed_status != next_status {
                        self.feed_status = next_status;
                        needs_status_dot = true;
                    }
                    if self.store.is_empty() && self.waiting_reason != Some(WaitingReason::Loading)
                    {
                        self.waiting_reason = Some(WaitingReason::Loading);
                        needs_status_overlay = true;
                    }
                }
                FeedEvent::Reconnecting { attempt } => {
                    let next_status = FeedStatus::Reconnecting { attempt, max: 3 };
                    if self.feed_status != next_status {
                        self.feed_status = next_status;
                        needs_status_dot = true;
                    }
                }
                FeedEvent::InitialHistory(candles) => {
                    if self.store.historical_anchor().is_some() {
                        continue;
                    }
                    self.store.merge_initial_history(candles);
                    self.viewport.clamp(self.store.len(), self.last_plot_size.0);
                    self.indicators
                        .recompute_all(&self.store, &active_tab.config.indicator);
                    self.last_error = None;
                    self.stream_closed_reason = None;
                    if self.store.is_empty() {
                        self.waiting_reason = Some(WaitingReason::NoData);
                    } else {
                        self.waiting_reason = None;
                    }
                    self.sync_countdown_timer(active_tab.config.timeframe);
                    needs_status_overlay = true;
                    needs_base_chart = true;
                }
                FeedEvent::LiveCandle(candle) => {
                    if self.store.historical_anchor().is_some() {
                        continue;
                    }
                    let was_empty = self.store.is_empty();
                    let ticker_fresh = self
                        .last_ticker_received_at
                        .is_some_and(|t| t.elapsed() <= TICKER_FRESHNESS_WINDOW);
                    let outcome = self.store.upsert_live(*candle, ticker_fresh);
                    if outcome.changed {
                        if outcome.appended_new_bar && self.viewport.scroll_offset > 0.0 {
                            self.viewport.scroll_offset += 1.0;
                        }
                        self.viewport.clamp(self.store.len(), self.last_plot_size.0);
                        if outcome.tail_only && !was_empty {
                            self.indicators.update_tail(
                                &self.store,
                                &active_tab.config.indicator,
                                outcome.appended_new_bar,
                            );
                        } else {
                            self.indicators
                                .recompute_all(&self.store, &active_tab.config.indicator);
                        }
                        if outcome.appended_new_bar || !self.countdown_active {
                            self.sync_countdown_timer(active_tab.config.timeframe);
                        }
                        needs_base_chart = true;
                    }
                    if was_empty || self.waiting_reason.is_some() || self.last_error.is_some() {
                        self.waiting_reason = None;
                        self.last_error = None;
                        self.stream_closed_reason = None;
                        needs_status_overlay = true;
                    }
                    let next_status = FeedStatus::Connected {
                        latency_ms: 8,
                        hz: 60,
                    };
                    if !matches!(self.feed_status, FeedStatus::Connected { .. }) {
                        self.feed_status = next_status;
                        needs_status_dot = true;
                    }
                }
                FeedEvent::LiveTicker {
                    price,
                    timestamp_ms,
                } => {
                    self.last_ticker_received_at = Some(Instant::now());
                    let tf_ms = timeframe_millis(active_tab.config.timeframe);
                    if self
                        .store
                        .apply_live_ticker_price(price, timestamp_ms, tf_ms)
                        .is_some()
                    {
                        self.indicators.update_tail(
                            &self.store,
                            &active_tab.config.indicator,
                            false,
                        );
                        needs_base_chart = true;
                    }
                }
                FeedEvent::TickerEnded => {
                    self.last_ticker_received_at = None;
                    self.store.clear_active_ticker();
                }
                FeedEvent::StreamClosed(reason) => {
                    self.feed_status = FeedStatus::Disconnected;
                    self.stream_closed_reason = Some(reason);
                    self.last_error = None;
                    needs_status_dot = true;
                    needs_status_overlay = true;
                }
                FeedEvent::Failed(err) => {
                    self.feed_status = FeedStatus::Disconnected;
                    self.last_error = Some(err);
                    self.stream_closed_reason = None;
                    needs_status_dot = true;
                    needs_status_overlay = true;
                }
                FeedEvent::CountdownTick => {
                    let cd = self.current_countdown(active_tab.config.timeframe);
                    if cd.is_none() {
                        self.streams.stop(&StreamSlot::Countdown);
                        self.countdown_active = false;
                    }
                    self.overlay.update_countdown(ctx.ui.window, cd.as_deref());
                }
            }
        }

        for completion in self.rpc.drain() {
            match completion.slot {
                RpcSlot::OlderHistory => match completion.result {
                    Ok(older) => {
                        let inserted = self.store.merge_older_history(older);
                        if inserted == 0 || self.store.len() >= MAX_CANDLES {
                            self.history_exhausted = true;
                        }
                        if inserted > 0 {
                            self.viewport.clamp(self.store.len(), self.last_plot_size.0);
                            self.indicators
                                .recompute_all(&self.store, &active_tab.config.indicator);
                            needs_base_chart = true;
                        }
                    }
                    Err(_) => {
                        self.history_exhausted = true;
                    }
                },
                RpcSlot::HistoricalAnchor => {
                    if let Ok(candles) = completion.result
                        && !candles.is_empty()
                        && let Some(target_ts) = self.pending_anchor_target.take()
                    {
                        self.store
                            .replace_with_historical_window(candles, target_ts);
                        self.indicators
                            .recompute_all(&self.store, &active_tab.config.indicator);
                        if let Some(idx) = self.store.nearest_index_for_timestamp(target_ts) {
                            self.viewport.center_on_index(
                                idx,
                                self.store.len(),
                                self.last_plot_size.0,
                            );
                        }
                        self.waiting_reason = None;
                        self.last_error = None;
                        needs_status_overlay = true;
                        needs_base_chart = true;
                    }
                }
            }
        }

        let custom_x = self.viewport.has_custom_x();
        let custom_y = self.viewport.has_custom_y();
        if custom_x != self.last_custom_x_shown || custom_y != self.last_custom_y_shown {
            needs_bottom_toolbar = true;
        }

        if needs_top_toolbar {
            self.rebuild_top_toolbar(active_tab, ctx);
        } else if needs_status_dot {
            self.rebuild_status_dot(ctx);
        }
        if needs_bottom_toolbar && self.chrome_visible {
            self.rebuild_bottom_toolbar(active_tab, ctx);
        }
        if needs_status_overlay {
            self.rebuild_status_overlay(ctx);
        }

        if needs_base_chart {
            self.render_base_chart(active_tab, ctx);
            self.update_crosshair_and_legends(active_tab, ctx, true);
            if !self.store.is_empty() && self.last_visible_start <= PREFETCH_EDGE_BARS {
                self.maybe_prefetch_older_history(active_tab, ctx);
            }
        } else if needs_crosshair_only {
            self.update_crosshair_and_legends(active_tab, ctx, false);
        }

        active_tab.has_content = true;
        active_tab.status = WidgetStatusState::Ready;
    }

    fn retry_active(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.store.clear_historical_anchor();
        let has_existing = !self.store.is_empty();
        self.activate_or_wait(active_tab, ctx, has_existing);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.close_all_popups(ctx);
        ctx.ui
            .set_visual_style(self.body_root, VisualStyle::default());
        let p = ctx.ui.theme.palette;
        let div_vis = VisualStyle::default().with_background(p.divider);
        ctx.ui.set_visual_style(self.top_divider, div_vis.clone());
        ctx.ui.set_visual_style(self.yaxis_divider, div_vis.clone());
        ctx.ui.set_visual_style(self.xaxis_divider, div_vis.clone());
        ctx.ui
            .set_visual_style(self.corner_divider, div_vis.clone());
        ctx.ui.set_visual_style(self.bottom_divider, div_vis);
        let flat = ctx.ui.theme.surface_visual(SurfaceRole::FlatRow);
        ctx.ui.set_visual_style(self.top_toolbar, flat.clone());
        ctx.ui.set_visual_style(self.bottom_toolbar, flat);
        self.overlay.apply_theme(ctx.ui.window, &ctx.ui.theme);

        ctx.ui.set_a11y(
            self.plot_canvas_box,
            accesskit::Role::Canvas,
            ctx.text("widget.candlestick.chart"),
            None,
        );

        self.rebuild_top_toolbar(active_tab, ctx);
        if self.chrome_visible {
            self.rebuild_bottom_toolbar(active_tab, ctx);
        }
        self.rebuild_status_overlay(ctx);
        self.render_base_chart(active_tab, ctx);
        self.update_crosshair_and_legends(active_tab, ctx, true);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.stop_network();
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
    }
}

impl CandlestickWidget {
    fn stop_network(&mut self) {
        self.streams.stop_all();
        self.rpc.cancel_all();
        self.channel.advance_epoch();
        self.countdown_active = false;
        self.last_ticker_received_at = None;
        self.store.clear_active_ticker();
    }

    fn persist_config(
        &self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        ctx.mark_config_dirty();
        ctx.save_default_widget_config(&Self::DESCRIPTOR.id, &tab.config);
    }

    fn release_active_drag(&mut self, ctx: &mut WidgetContext<'_>) {
        match self.drag_state.take() {
            Some(DragState::CanvasPan { .. }) => {
                ctx.ui.window.release_pointer(self.plot_canvas_box);
            }
            Some(DragState::YAxisScale { .. }) => {
                ctx.ui.window.release_pointer(self.yaxis_column);
            }
            Some(DragState::XAxisZoom { .. }) => {
                ctx.ui.window.release_pointer(self.xaxis_row);
            }
            Some(DragState::SubPlotResize { splitter_idx, .. }) => {
                if let Some(handle) = self.overlay.splitter_node(splitter_idx) {
                    ctx.ui.window.release_pointer(handle);
                }
                self.overlay
                    .set_splitter_dragging(ctx.ui.window, &ctx.ui.theme, None);
            }
            None => {}
        }
    }

    fn close_all_popups(&mut self, ctx: &mut WidgetContext<'_>) {
        self.close_goto_popover(ctx, true);
        self.close_indicator_modal(ctx, true);
    }

    fn close_goto_popover(&mut self, ctx: &mut WidgetContext<'_>, discard_popup: bool) {
        if let Some(handle) = self.goto_popover.take() {
            handle.dismiss(ctx.ui.window, &ctx.ui.theme, discard_popup);
        }
    }

    fn close_indicator_modal(&mut self, ctx: &mut WidgetContext<'_>, discard_popup: bool) {
        if let Some(modal) = self.indicator_modal.take() {
            modal.dismiss(ctx.ui.window, &ctx.ui.theme, discard_popup);
        }
    }

    fn sync_chrome_visibility(&mut self, visible: bool, ctx: &mut WidgetContext<'_>) {
        if self.chrome_visible == visible {
            return;
        }
        self.chrome_visible = visible;
        if visible {
            ctx.ui.set_layout_style(
                self.yaxis_divider,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
            ctx.ui.set_layout_style(
                self.yaxis_column,
                LayoutStyle::default()
                    .column()
                    .width(px(Y_AXIS_WIDTH))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
            );
            ctx.ui.set_layout_style(
                self.xaxis_divider,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(1.0))
                    .flex_shrink(0.0),
            );
            ctx.ui.set_layout_style(
                self.xaxis_and_corner,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(X_AXIS_HEIGHT))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
            );
            ctx.ui.set_layout_style(
                self.bottom_divider,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(1.0))
                    .flex_shrink(0.0),
            );
            ctx.ui.set_layout_style(
                self.bottom_toolbar,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(BOTTOM_TOOLBAR_HEIGHT))
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(8.0), px(0.0))
                    .overflow_hidden(),
            );
        } else {
            let hidden = LayoutStyle::default().display_none();
            ctx.ui.set_layout_style(self.yaxis_divider, hidden.clone());
            ctx.ui.set_layout_style(self.yaxis_column, hidden.clone());
            ctx.ui.set_layout_style(self.xaxis_divider, hidden.clone());
            ctx.ui
                .set_layout_style(self.xaxis_and_corner, hidden.clone());
            ctx.ui.set_layout_style(self.bottom_divider, hidden.clone());
            ctx.ui.set_layout_style(self.bottom_toolbar, hidden);
        }
    }

    fn jump_to_timestamp(
        &mut self,
        target_ts: i64,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &WidgetContext<'_>,
    ) -> bool {
        if let (Some(earliest), Some(latest)) = (
            self.store.earliest_timestamp(),
            self.store.latest_timestamp(),
        ) {
            let tf_ms = timeframe_millis(tab.config.timeframe);
            if target_ts >= earliest.saturating_sub(tf_ms * 2)
                && target_ts <= latest.saturating_add(tf_ms * 2)
                && let Some(idx) = self.store.nearest_index_for_timestamp(target_ts)
            {
                self.viewport
                    .center_on_index(idx, self.store.len(), self.last_plot_size.0);
                return true;
            }
        }

        let Some(selection) = tab.selection.clone() else {
            return false;
        };
        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            return false;
        };

        let tf_ms = timeframe_millis(tab.config.timeframe);
        let half_bars = (INITIAL_HISTORY_LIMIT / 2) as i64;
        let start = UnixMillis::new(
            target_ts
                .saturating_sub(tf_ms.saturating_mul(half_bars))
                .max(0),
        );
        let end = UnixMillis::new(target_ts.saturating_add(tf_ms.saturating_mul(half_bars)));
        let listing = selection.listing;
        let timeframe = tab.config.timeframe;
        let adjustment = tab.config.adjustment;

        self.pending_anchor_target = Some(target_ts);
        self.rpc
            .call(RpcSlot::HistoricalAnchor, move |cancel| async move {
                let query = CandleQuery {
                    listing,
                    timeframe,
                    adjustment,
                    start,
                    end,
                    limit: INITIAL_HISTORY_LIMIT,
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Ok(Vec::new()),
                    res = source.candles(query) => res,
                }
            });
        false
    }

    fn activate_or_wait(
        &mut self,
        tab: &mut TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
        warm_restored: bool,
    ) {
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let source = ctx.host.service::<dyn MarketDataSource>();
        tab.has_content = true;
        tab.status = WidgetStatusState::Ready;

        let Some(selection) = tab.selection.clone() else {
            self.sync_chrome_visibility(false, ctx);
            let any_loaded = catalog.as_deref().is_some_and(has_any_candlestick_route);
            let reason = if any_loaded {
                WaitingReason::SelectInstrument
            } else {
                WaitingReason::MarketNotLoaded
            };
            self.waiting_reason = Some(reason);
            self.last_error = None;
            self.stream_closed_reason = None;
            self.display_symbol = SmolStr::new_static("--");
            self.supported_timeframes = vec![tab.config.timeframe];
            self.supported_adjustments = vec![Adjustment::None];
            self.feed_status = FeedStatus::Disconnected;
            self.clear_chart_surface(ctx);
            self.rebuild_top_toolbar(tab, ctx);
            ctx.ui.clear_children(self.bottom_left);
            ctx.ui.clear_children(self.bottom_right);
            self.goto_trigger = None;
            self.rebuild_status_overlay(ctx);
            return;
        };

        self.sync_chrome_visibility(true, ctx);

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
            ctx.mark_tabs_dirty();
        }
        self.supported_timeframes = tfs;
        self.supported_adjustments = adjs;
        self.last_error = None;
        self.stream_closed_reason = None;

        if warm_restored && !self.store.is_empty() {
            self.indicators
                .recompute_all(&self.store, &tab.config.indicator);
            self.feed_status = FeedStatus::Reconnecting { attempt: 1, max: 3 };
            self.waiting_reason = None;
            self.render_base_chart(tab, ctx);
            self.update_crosshair_and_legends(tab, ctx, true);
        } else {
            self.feed_status = FeedStatus::Reconnecting { attempt: 1, max: 3 };
            self.waiting_reason = Some(WaitingReason::Connecting);
            self.clear_chart_surface(ctx);
        }

        self.rebuild_top_toolbar(tab, ctx);
        self.rebuild_bottom_toolbar(tab, ctx);
        self.rebuild_status_overlay(ctx);
        let supports_ticker = supports_live_ticker_fusion(
            selection.listing.route.venue,
            info.capabilities,
            tab.config.adjustment,
        );
        self.start_live_feed(
            source,
            selection,
            tab.config.timeframe,
            tab.config.adjustment,
            supports_ticker,
        );
    }

    fn set_route_unavailable(
        &mut self,
        tab: &mut TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.waiting_reason = Some(WaitingReason::RouteNotLoaded);
        self.last_error = None;
        self.stream_closed_reason = None;
        self.feed_status = FeedStatus::Disconnected;
        self.display_symbol = tab.selection.as_ref().map_or_else(
            || SmolStr::new_static("--"),
            |s| ctx.host.format_instrument(s),
        );
        self.supported_timeframes = vec![tab.config.timeframe];
        self.supported_adjustments = vec![Adjustment::None];
        self.clear_chart_surface(ctx);
        self.rebuild_top_toolbar(tab, ctx);
        self.rebuild_bottom_toolbar(tab, ctx);
        self.rebuild_status_overlay(ctx);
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
                    self.rebuild_status_overlay(ctx);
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
        self.store.clear();
        self.has_candles.set(false);
        self.indicators.clear();
        self.viewport.scroll_offset = 0.0;
        self.viewport.reset_y();
        self.hover_local = None;
        self.last_legend_index = None;
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.pending_anchor_target = None;
        self.activate_or_wait(tab, ctx, false);
    }

    fn start_live_feed(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        selection: InstrumentSelection,
        timeframe: TimeFrame,
        adjustment: Adjustment,
        supports_ticker: bool,
    ) {
        self.store.reset_live_marks();
        self.last_ticker_received_at = None;
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let listing = selection.listing;

        if supports_ticker {
            let ticker_source = Arc::clone(&source);
            let ticker_listing = listing.clone();
            let ticker_sender = self.channel.sender_for_epoch(epoch);
            self.streams.start_or_replace(
                StreamSlot::TickerFeed,
                move |_scope_epoch, cancel| async move {
                    let sub_res = tokio::select! {
                        biased;
                        () = cancel.cancelled() => return,
                        res = ticker_source.subscribe_ticker(ticker_listing) => res,
                    };
                    let Ok(mut ticker_stream) = sub_res else {
                        return;
                    };
                    loop {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => break,
                            item = ticker_stream.recv() => {
                                match item {
                                    Some(StreamEvent::Item(ticker)) => {
                                        if let Some(price) = ticker.last.to_f64()
                                            && price.is_finite()
                                            && price > 0.0
                                        {
                                            let _ = ticker_sender.try_send_event(
                                                FeedEvent::LiveTicker {
                                                    price,
                                                    timestamp_ms: ticker.timestamp.as_i64(),
                                                },
                                            );
                                        }
                                    }
                                    Some(StreamEvent::Status(StreamState::Closed(_))) | None => {
                                        let _ = ticker_sender.try_send_event(FeedEvent::TickerEnded);
                                        break;
                                    }
                                    Some(_) => {}
                                }
                            }
                        }
                    }
                },
            );
        }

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
                        if sender
                            .send_event(FeedEvent::InitialHistory(candles))
                            .await
                            .is_err()
                        {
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

    fn sync_countdown_timer(&mut self, timeframe: TimeFrame) {
        let has_live_countdown = self.current_countdown(timeframe).is_some();
        if has_live_countdown && !self.countdown_active {
            let epoch = self.channel.epoch();
            let sender = self.channel.sender_for_epoch(epoch);
            self.countdown_active = true;
            self.streams.start_or_replace(
                StreamSlot::Countdown,
                move |_scope_epoch, cancel| async move {
                    let mut interval = tokio::time::interval(Duration::from_secs(1));
                    interval.tick().await;
                    loop {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => break,
                            _ = interval.tick() => {
                                if sender.send_event(FeedEvent::CountdownTick).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                },
            );
        } else if !has_live_countdown && self.countdown_active {
            self.streams.stop(&StreamSlot::Countdown);
            self.countdown_active = false;
        }
    }

    fn current_countdown(&self, timeframe: TimeFrame) -> Option<SmolStr> {
        if self.store.historical_anchor().is_some() {
            return None;
        }
        let last_ts = self.store.latest_timestamp()?;
        format_close_countdown(last_ts, timeframe)
    }

    fn maybe_prefetch_older_history(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        if self.history_exhausted
            || self.store.len() >= MAX_CANDLES
            || self.rpc.is_in_flight(&RpcSlot::OlderHistory)
        {
            return;
        }
        let Some(earliest) = self.store.earliest_timestamp() else {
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

    fn rebuild_top_toolbar(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        ctx.ui.clear_children(self.top_left);
        let lang = &ctx.host.language;

        let sym_label = if tab.selection.is_some() {
            self.display_symbol.clone()
        } else {
            lang.text("widget.candlestick.select_instrument")
        };
        let pick_act = Rc::clone(&self.actions);
        let sym_btn = Button::new(sym_label)
            .tone(ButtonTone::Secondary)
            .size(ControlSize::Xs)
            .trailing_icon(IconName::ChevronDown)
            .mount_with(&mut ctx.ui, self.top_left, move || {
                pick_act.borrow_mut().push(UiAction::OpenSymbolPicker);
            });
        ctx.ui.set_a11y(
            sym_btn,
            accesskit::Role::Button,
            lang.text("widget.candlestick.select_instrument"),
            Some(self.display_symbol.clone()),
        );

        let tf_options: Vec<SelectOption> = self
            .supported_timeframes
            .iter()
            .map(|&tf| {
                let lbl = timeframe_short_label(tf);
                SelectOption::new(lbl, lbl)
            })
            .collect();
        let tf_selected = self
            .supported_timeframes
            .iter()
            .position(|&tf| tf == tab.config.timeframe);
        let tf_list = self.supported_timeframes.clone();
        let tf_act = Rc::clone(&self.actions);
        let tf_label = SmolStr::new_static(timeframe_short_label(tab.config.timeframe));
        let tf_btn = Select::new(tf_options, tf_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Default)
            .fit_content(true)
            .popup_min_width(px(100.0))
            .max_popup_height(px(260.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::Start)
            .mount_with(&mut ctx.ui, self.top_left, move |idx| {
                if let Some(&tf) = tf_list.get(idx) {
                    tf_act.borrow_mut().push(UiAction::SelectTimeframe(tf));
                }
            });
        ctx.ui.set_a11y(
            tf_btn,
            accesskit::Role::ComboBox,
            lang.text("widget.candlestick.timeframe"),
            Some(tf_label),
        );

        if self.supported_adjustments.len() > 1 {
            let adj_options: Vec<SelectOption> = self
                .supported_adjustments
                .iter()
                .map(|&adj| {
                    let lbl = lang.text(adjustment_label_key(adj));
                    SelectOption::new(lbl.clone(), lbl)
                })
                .collect();
            let adj_selected = self
                .supported_adjustments
                .iter()
                .position(|&adj| adj == tab.config.adjustment);
            let adj_list = self.supported_adjustments.clone();
            let adj_act = Rc::clone(&self.actions);
            Select::new(adj_options, adj_selected)
                .size(ControlSize::Xs)
                .tone(SelectTone::Default)
                .fit_content(true)
                .popup_min_width(px(148.0))
                .max_popup_height(px(180.0))
                .popup_side(PopupSide::Bottom)
                .popup_align(PopupAlign::Start)
                .mount_with(&mut ctx.ui, self.top_left, move |idx| {
                    if let Some(&adj) = adj_list.get(idx) {
                        adj_act.borrow_mut().push(UiAction::SelectAdjustment(adj));
                    }
                });
        }

        let active_count = tab.config.indicator.enabled_count();
        let ind_label = if active_count > 0 {
            format_smolstr!(
                "{} ({active_count})",
                lang.text("widget.candlestick.indicators")
            )
        } else {
            lang.text("widget.candlestick.indicators")
        };
        let ind_act = Rc::clone(&self.actions);
        let ind_btn = Button::new(ind_label)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Sliders)
            .mount_with(&mut ctx.ui, self.top_left, move || {
                ind_act.borrow_mut().push(UiAction::OpenIndicatorModal);
            });
        ctx.ui.set_a11y(
            ind_btn,
            accesskit::Role::Button,
            lang.text("widget.candlestick.indicators"),
            Some(format_smolstr!("{active_count}")),
        );

        self.rebuild_status_dot(ctx);
    }

    fn rebuild_status_dot(&self, ctx: &mut WidgetContext<'_>) {
        ctx.ui.clear_children(self.top_right);
        let p = ctx.ui.theme.palette;
        let (color, tip) = match self.feed_status {
            FeedStatus::Connected { latency_ms, .. } => {
                (p.market_up, format_smolstr!("Live · {latency_ms}ms"))
            }
            FeedStatus::Reconnecting { attempt, .. } => {
                (p.warning, format_smolstr!("Reconnecting ({attempt})"))
            }
            FeedStatus::Disconnected => (p.text_dim, SmolStr::new_static("Disconnected")),
            FeedStatus::Stale => (p.warning, SmolStr::new_static("Stale")),
        };
        let holder = ctx.ui.mount_box(
            self.top_right,
            LayoutStyle::default()
                .row()
                .size(px(16.0), px(16.0))
                .align_center()
                .justify_center(),
            VisualStyle::default(),
        );
        ctx.ui.set_tooltip(holder, tip.clone());
        ctx.ui.set_a11y(holder, accesskit::Role::Status, tip, None);
        StatusBeacon::new(color)
            .diameter(px(10.0))
            .radius(3.5)
            .mount(&mut ctx.ui, holder);
    }

    fn rebuild_bottom_toolbar(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        ctx.ui.clear_children(self.bottom_left);
        ctx.ui.clear_children(self.bottom_right);
        let lang = &ctx.host.language;
        let p = ctx.ui.theme.palette;

        let quick_tfs = quick_timeframes_for_route(&self.supported_timeframes);
        for tf in quick_tfs {
            let active = tf == tab.config.timeframe;
            let act = Rc::clone(&self.actions);
            Button::new(timeframe_short_label(tf))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .active(active)
                .mount_with(&mut ctx.ui, self.bottom_left, move || {
                    act.borrow_mut().push(UiAction::SelectTimeframe(tf));
                });
        }

        ctx.ui.mount_box(
            self.bottom_left,
            LayoutStyle::default()
                .width(px(1.0))
                .height(px(14.0))
                .margin(LogicalEdges::xy(px(4.0), px(0.0)))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let goto_act = Rc::clone(&self.actions);
        let goto_btn = Button::new(lang.text("widget.candlestick.go_to"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Calendar)
            .mount_with(&mut ctx.ui, self.bottom_left, move || {
                goto_act.borrow_mut().push(UiAction::ToggleGoToPopover);
            });
        self.goto_trigger = Some(goto_btn);

        let latest_act = Rc::clone(&self.actions);
        Button::new(lang.text("widget.candlestick.go_to_latest"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx.ui, self.bottom_left, move || {
                latest_act.borrow_mut().push(UiAction::GoToLatest);
            });

        self.last_custom_x_shown = self.viewport.has_custom_x();
        self.last_custom_y_shown = self.viewport.has_custom_y();

        if self.last_custom_x_shown {
            let rx_act = Rc::clone(&self.actions);
            Button::new(lang.text("widget.candlestick.axis_reset_x"))
                .tone(ButtonTone::Secondary)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx.ui, self.bottom_right, move || {
                    rx_act.borrow_mut().push(UiAction::ResetXAxis);
                });
        }
        if self.last_custom_y_shown {
            let ry_act = Rc::clone(&self.actions);
            Button::new(lang.text("widget.candlestick.axis_reset_y"))
                .tone(ButtonTone::Secondary)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx.ui, self.bottom_right, move || {
                    ry_act.borrow_mut().push(UiAction::ResetYAxis);
                });
        }

        let scale_options: Vec<SelectOption> = PriceScaleMode::ALL
            .iter()
            .map(|&mode| {
                let lbl = lang.text(mode.label_key());
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let scale_selected = PriceScaleMode::ALL
            .iter()
            .position(|&m| m == tab.config.price_scale);
        let scale_label = lang.text(tab.config.price_scale.label_key());
        let scale_act = Rc::clone(&self.actions);
        let scale_btn = Select::new(scale_options, scale_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Ghost)
            .fit_content(true)
            .popup_min_width(px(140.0))
            .max_popup_height(px(160.0))
            .popup_side(PopupSide::Top)
            .popup_align(PopupAlign::End)
            .mount_with(&mut ctx.ui, self.bottom_right, move |idx| {
                if let Some(&mode) = PriceScaleMode::ALL.get(idx) {
                    scale_act
                        .borrow_mut()
                        .push(UiAction::SelectPriceScale(mode));
                }
            });
        ctx.ui.set_a11y(
            scale_btn,
            accesskit::Role::ComboBox,
            lang.text("widget.candlestick.scale_menu"),
            Some(scale_label),
        );

        let local_lbl = lang.text("widget.candlestick.tz_local");
        let tz_options: Vec<SelectOption> = TIME_ZONE_PRESETS
            .iter()
            .map(|&preset| {
                let full = format_timezone_preset_label(preset, &local_lbl);
                let short = format_timezone_button_label(preset.zone);
                SelectOption::new(full.clone(), full).trigger_label(short)
            })
            .collect();
        let tz_selected = TIME_ZONE_PRESETS
            .iter()
            .position(|p| p.zone == tab.config.time_zone);
        let tz_label = format_timezone_button_label(tab.config.time_zone);
        let tz_act = Rc::clone(&self.actions);
        let tz_btn = Select::new(tz_options, tz_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Ghost)
            .fit_content(true)
            .leading_icon(IconName::Globe)
            .popup_min_width(px(220.0))
            .max_popup_height(px(280.0))
            .popup_side(PopupSide::Top)
            .popup_align(PopupAlign::End)
            .mount_with(&mut ctx.ui, self.bottom_right, move |idx| {
                if let Some(preset) = TIME_ZONE_PRESETS.get(idx) {
                    tz_act
                        .borrow_mut()
                        .push(UiAction::SelectTimeZone(preset.zone));
                }
            });
        ctx.ui.set_a11y(
            tz_btn,
            accesskit::Role::ComboBox,
            lang.text("widget.candlestick.tz_menu"),
            Some(tz_label),
        );
    }

    fn rebuild_status_overlay(&self, ctx: &mut WidgetContext<'_>) {
        ctx.ui.clear_children(self.chart_status_overlay);
        let p = ctx.ui.theme.palette;
        let lang = &ctx.host.language;

        if !self.store.is_empty()
            && self.last_error.is_none()
            && self.stream_closed_reason.is_none()
        {
            ctx.ui.set_layout_style(
                self.chart_status_overlay,
                LayoutStyle::default().display_none(),
            );
            return;
        }

        if !self.store.is_empty() {
            let msg = if let Some(err) = &self.last_error {
                localize_market_error(err, lang)
            } else {
                lang.text("error.candlestick.stream_closed")
            };
            ctx.ui.set_layout_style(
                self.chart_status_overlay,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(12.0), px(42.0))
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .padding(LogicalEdges::xy(px(10.0), px(6.0))),
            );
            ctx.ui.set_visual_style(
                self.chart_status_overlay,
                VisualStyle::default()
                    .with_background(p.glass_overlay)
                    .with_border(px(1.0), p.danger.with_opacity(0.45))
                    .with_radius(ctx.ui.theme.radius.control),
            );
            ctx.ui.mount_text(
                self.chart_status_overlay,
                msg,
                TextRole::Micro,
                p.danger,
                LayoutStyle::default(),
            );
            let retry_act = Rc::clone(&self.actions);
            Button::new(lang.text("common.retry"))
                .tone(ButtonTone::Danger)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx.ui, self.chart_status_overlay, move || {
                    retry_act.borrow_mut().push(UiAction::Retry);
                });
            return;
        }

        ctx.ui.set_layout_style(
            self.chart_status_overlay,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(10.0)),
        );
        ctx.ui
            .set_visual_style(self.chart_status_overlay, VisualStyle::default());

        let (title, desc, show_picker, show_retry) = if let Some(err) = &self.last_error {
            (localize_market_error(err, lang), None, false, true)
        } else if self.stream_closed_reason.is_some() {
            (
                lang.text("error.candlestick.stream_closed"),
                None,
                false,
                true,
            )
        } else {
            match self.waiting_reason {
                Some(WaitingReason::SelectInstrument) => (
                    strip_html_tags(&lang.text("widget.candlestick.select_instrument_prompt")),
                    None,
                    true,
                    false,
                ),
                Some(WaitingReason::MarketNotLoaded) => {
                    let markets: Vec<SmolStr> = venues_supporting(CapabilityId::Candlesticks)
                        .into_iter()
                        .map(|v| lang.text(v.display_name_key()))
                        .collect();
                    (
                        lang.text("instrument_selector.market_not_loaded"),
                        Some(SmolStr::new(markets.join(", "))),
                        false,
                        false,
                    )
                }
                Some(WaitingReason::RouteNotLoaded) => (
                    lang.text("instrument_selector.market_not_loaded"),
                    None,
                    false,
                    false,
                ),
                Some(WaitingReason::Connecting) => {
                    (lang.text("common.connecting"), None, false, false)
                }
                Some(WaitingReason::Loading) => (lang.text("common.loading"), None, false, false),
                Some(WaitingReason::NoData) | None => {
                    (lang.text("common.no_data"), None, false, false)
                }
            }
        };

        let mut ts = ctx.ui.theme.text_style(TextRole::Body, p.text_secondary);
        ts.wrap = TextWrap::Word;
        ctx.ui
            .mount_text_styled(self.chart_status_overlay, title, ts, LayoutStyle::default());
        if let Some(d) = desc {
            let mut ds = ctx.ui.theme.text_style(TextRole::Micro, p.text_muted);
            ds.wrap = TextWrap::Word;
            ctx.ui
                .mount_text_styled(self.chart_status_overlay, d, ds, LayoutStyle::default());
        }
        if show_picker {
            let pick_act = Rc::clone(&self.actions);
            Button::new(lang.text("widget.candlestick.select_instrument"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(&mut ctx.ui, self.chart_status_overlay, move || {
                    pick_act.borrow_mut().push(UiAction::OpenSymbolPicker);
                });
        } else if show_retry {
            let retry_act = Rc::clone(&self.actions);
            Button::new(lang.text("common.retry"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(&mut ctx.ui, self.chart_status_overlay, move || {
                    retry_act.borrow_mut().push(UiAction::Retry);
                });
        }
    }

    fn clear_chart_surface(&mut self, ctx: &mut WidgetContext<'_>) {
        self.has_candles.set(false);
        ctx.ui
            .window
            .set_chart(self.chart_node, ChartContent::default());
        self.overlay.hide_all(ctx.ui.window);
        self.last_main_transform = None;
        self.last_sub_transforms.clear();
        self.last_legend_index = None;
        self.last_lod_active = false;
        self.last_rendered_bars = 0;
    }

    fn render_base_chart(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if self.store.is_empty() {
            self.clear_chart_surface(ctx);
            return;
        }
        self.has_candles.set(true);
        let (plot_w, plot_h) = self.last_plot_size;
        let offset = resolve_utc_offset(tab.config.time_zone);
        let output: BaseSceneOutput = build_base_chart_scene(
            &mut self.store,
            &self.indicators,
            &tab.config,
            &self.viewport,
            plot_w,
            plot_h,
            self.price_decimals,
            offset,
            &ctx.ui.theme,
            &mut self.scratch,
        );

        ctx.ui
            .window
            .set_chart(self.chart_node, output.content.clone());
        self.base_chart_builds = self.base_chart_builds.wrapping_add(1);
        BASE_CHART_BUILD_COUNTER.fetch_add(1, Ordering::Relaxed);
        let cd = self.current_countdown(tab.config.timeframe);
        self.overlay.sync_base_axes(
            ctx.ui.window,
            &ctx.ui.theme,
            &output,
            plot_w,
            plot_h,
            cd.as_deref(),
        );
        self.last_bands = output.bands;
        self.last_main_transform = Some(output.main_transform);
        self.last_sub_transforms = output.sub_transforms;
        self.last_visible_start = output.visible_start;
        self.last_lod_active = output.lod_active;
        self.last_rendered_bars = output.rendered_bars;
    }

    fn update_crosshair_and_legends(
        &mut self,
        tab: &TabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
        force_legend: bool,
    ) {
        if self.store.is_empty() {
            self.overlay.sync_crosshair(
                ctx.ui.window,
                None,
                self.last_plot_size.0,
                self.last_plot_size.1,
            );
            return;
        }

        let (plot_w, plot_h) = self.last_plot_size;
        let crosshair = if self.drag_state.is_some() {
            None
        } else {
            self.hover_local.and_then(|hover| {
                let main_tr = self.last_main_transform?;
                let offset = resolve_utc_offset(tab.config.time_zone);
                evaluate_crosshair(
                    hover,
                    plot_w,
                    plot_h,
                    &self.store,
                    &self.viewport,
                    &self.last_bands,
                    &main_tr,
                    &self.last_sub_transforms,
                    tab.config.timeframe,
                    offset,
                    self.price_decimals,
                )
            })
        };

        self.overlay
            .sync_crosshair(ctx.ui.window, crosshair.as_ref(), plot_w, plot_h);

        let target_idx = crosshair
            .as_ref()
            .map(|c| c.snapped_index)
            .or_else(|| self.store.len().checked_sub(1));

        if force_legend || target_idx != self.last_legend_index {
            self.last_legend_index = target_idx;
            self.overlay.sync_legends(
                ctx.ui.window,
                &ctx.ui.theme,
                &self.store,
                &self.indicators,
                &tab.config,
                target_idx,
                self.price_decimals,
            );
        }
    }

    fn to_plot_local(&self, ctx: &WidgetContext<'_>, pos: LogicalPoint) -> Option<LogicalPoint> {
        let geom = ctx.ui.window.node_geometry(self.plot_canvas_box)?;
        let origin = geom.world_rect.origin;
        Some(LogicalPoint::new(
            px(pos.x.value() - origin.x.value()),
            px(pos.y.value() - origin.y.value()),
        ))
    }
}

fn wire_plot_events(
    ctx: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<UiAction>>>,
    has_candles: Rc<Cell<bool>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent, win: &mut ui::app::Window| match ev.event {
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
                if has_candles.get() {
                    win.capture_pointer_with_cursor(plot_node, Cursor::Grabbing);
                }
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
            RoutedEvent::PointerLeave => {
                actions.borrow_mut().push(UiAction::ChartPointerLeave);
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(UiAction::ChartPointerUp);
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
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ctx.window
            .on_event(plot_node, phase, move |ev, win| (h.borrow_mut())(ev, win));
    }
}

fn wire_yaxis_events(
    ctx: &mut UiContext<'_>,
    yaxis_node: NodeId,
    actions: Rc<RefCell<Vec<UiAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                click_count,
                ..
            } => {
                actions.borrow_mut().push(UiAction::YAxisPointerDown {
                    position,
                    click_count,
                });
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(UiAction::YAxisPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(UiAction::YAxisPointerUp);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ctx.window
            .on_event(yaxis_node, phase, move |ev, _| (h.borrow_mut())(ev));
    }
}

fn wire_xaxis_events(
    ctx: &mut UiContext<'_>,
    xaxis_node: NodeId,
    actions: Rc<RefCell<Vec<UiAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                click_count,
                ..
            } => {
                actions.borrow_mut().push(UiAction::XAxisPointerDown {
                    position,
                    click_count,
                });
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(UiAction::XAxisPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(UiAction::XAxisPointerUp);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ctx.window
            .on_event(xaxis_node, phase, move |ev, _| (h.borrow_mut())(ev));
    }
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
