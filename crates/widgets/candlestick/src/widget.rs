use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::{
    error::LocalizedError as _,
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{InstrumentSelection, ListingInfo},
    market::{Adjustment, Candle, CandleQuery, Ticker, TimeFrame},
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, CapabilitySet, VenueId, venues_supporting},
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::LocalLayer,
    controls::{
        button::{Button, ButtonTone, IconButton, IconButtonHandle, IconButtonNodes},
        select::{Select, SelectOption, SelectTone},
    },
    event::PointerButton,
    finance::metric::FeedStatus,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::TextWrap,
    theme::{ControlSize, SurfaceRole, TextRole, blend_over},
    tree::NodeId,
};
use widget::{
    async_bridge::{KeyedRpcRunner, StreamScope, WidgetChannel},
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::FollowOutcome,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabSlot, InstrumentTabs, InstrumentTabsConfig,
        InstrumentTabsOptions, InstrumentTabsWarm,
    },
    persistence::{TabId, WidgetConfigSchemaVersion},
    services::{LanguageState, WidgetHost},
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
    tab_strip::PaneTabStrip,
};

use crate::{
    animator::{LiveBarAnimator, LiveBarVisual},
    config::{
        CandlestickTabConfig, ChartStyle, ChartTimeZone, IndicatorKind, MAX_PANES, PaneId,
        PriceScaleMode, adjustment_label_key, quick_timeframes_for_route, timeframe_label,
    },
    goto_popover::{GoToAction, GoToPopoverHandle, open_goto_popover},
    indicators::IndicatorEngine,
    modal::{IndicatorModal, IndicatorModalAction, apply_modal_action},
    overlay::{
        PaneOverlayEvent, PersistentChartOverlay, SplitterEvent, X_AXIS_HEIGHT, Y_AXIS_WIDTH,
    },
    scene::{
        MainBaseCache, MultiPaneSceneOutput, SceneScratch, build_chart_panes_scene,
        evaluate_crosshair, try_build_main_live_fast_path,
    },
    store::{CandleStore, CandlestickWarm, INITIAL_HISTORY_LIMIT, MAX_CANDLES, MIN_STEP_PX},
    time_axis::{
        TIME_ZONE_PRESETS, close_countdown_remaining_secs, format_countdown_secs,
        format_timezone_button_label, format_timezone_preset_label, now_unix_ms,
        resolve_utc_offset, timeframe_millis,
    },
    toolbar::{TopToolbarDom, accept_monotonic, supports_toolbar_ticker},
    viewport::{
        ChartViewport, DirtyPanes, PANE_GAP_PX, PaneLayout, YTransform, effective_min_heights,
        resize_adjacent_pane_weights,
    },
};

const TOP_TOOLBAR_HEIGHT: f32 = 32.0;
const BOTTOM_TOOLBAR_HEIGHT: f32 = 32.0;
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

thread_local! {
    static BASE_CHART_BUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
    static PANE_CHART_BUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
    static LIVE_CHART_BUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
}

pub fn base_chart_builds_total() -> u64 {
    BASE_CHART_BUILD_COUNTER.with(Cell::get)
}

pub fn pane_chart_builds_total() -> u64 {
    PANE_CHART_BUILD_COUNTER.with(Cell::get)
}

pub fn live_chart_builds_total() -> u64 {
    LIVE_CHART_BUILD_COUNTER.with(Cell::get)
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
    Reconnecting {
        attempt: u32,
    },
    InitialHistory(Vec<Candle>),
    LiveCandle(Box<Candle>),
    LiveTicker {
        ticker: Box<Ticker>,
        from_stream: bool,
    },
    TickerEnded,
    StreamClosed(StreamCloseReason),
    Failed(MarketError),
    CountdownTick,
}

#[derive(Clone, Copy, Debug)]
enum UiAction {
    SelectTimeframe(TimeFrame),
    SelectChartStyle(ChartStyle),
    SelectAdjustment(Adjustment),
    SelectPriceScale(PriceScaleMode),
    SelectTimeZone(ChartTimeZone),
    OpenIndicatorModal,
    ToggleGoToPopover,
    GoToLatest,
    ResetXAxis,
    Retry,
    PanePlotPointerMove {
        slot: usize,
        position: LogicalPoint,
    },
    PanePlotPointerDown {
        slot: usize,
        position: LogicalPoint,
    },
    PanePlotPointerUp {
        slot: usize,
    },
    PanePlotPointerLeave {
        slot: usize,
    },
    PanePlotWheel {
        slot: usize,
        position: LogicalPoint,
        delta_x: f32,
        delta_y: f32,
    },
    PaneYAxisPointerDown {
        slot: usize,
        position: LogicalPoint,
        click_count: u8,
    },
    PaneYAxisPointerMove {
        slot: usize,
        position: LogicalPoint,
    },
    PaneYAxisPointerUp {
        slot: usize,
    },
    PaneYAxisWheel {
        slot: usize,
        delta_y: f32,
    },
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
        slot: usize,
        pane: PaneId,
        start_x: f32,
        start_y: f32,
        start_right_offset: f64,
        start_y_manual: Option<(f64, f64)>,
    },
    YAxisScale {
        slot: usize,
        pane: PaneId,
        start_y: f32,
        start_range: (f64, f64),
    },
    XAxisZoom {
        xaxis_origin_x: f32,
        start_local_x: f32,
        start_step: f32,
        start_right_offset: f64,
    },
    PaneResize {
        divider_idx: usize,
        upper: PaneId,
        lower: PaneId,
        start_y: f32,
        start_upper_h: f32,
        start_lower_h: f32,
        start_upper_w: u32,
        start_lower_w: u32,
    },
}

struct CandlestickBody {
    body_root: NodeId,
    top_toolbar: NodeId,
    top_right: NodeId,
    top_divider: NodeId,
    panes_stack: NodeId,
    xaxis_divider: NodeId,
    xaxis_row: NodeId,
    corner_divider: NodeId,
    chart_status_overlay: NodeId,
    bottom_divider: NodeId,
    bottom_toolbar: NodeId,
    bottom_left: NodeId,
    bottom_right: NodeId,

    goto_btn: Option<IconButtonHandle>,
    latest_btn: Option<IconButtonNodes>,
    style_select_node: Option<NodeId>,
    top_toolbar_dom: TopToolbarDom,

    overlay: PersistentChartOverlay,
    goto_popover: Option<GoToPopoverHandle>,
    indicator_modal: Option<IndicatorModal>,
    last_modal_kind: IndicatorKind,
    has_candles: Rc<Cell<bool>>,

    actions: Rc<RefCell<Vec<UiAction>>>,
    modal_actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
    goto_actions: Rc<RefCell<Vec<GoToAction>>>,
    splitter_events: Rc<RefCell<Vec<SplitterEvent>>>,
    pane_events: Rc<RefCell<Vec<PaneOverlayEvent>>>,

    channel: WidgetChannel<FeedEvent>,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<RpcSlot, Result<Vec<Candle>, MarketError>>,

    last_host_catalog_generation: u64,
    last_reader_catalog_generation: u64,
    active_selection: Option<InstrumentSelection>,
    active_listing_info: Option<ListingInfo>,
    supports_candle_fusion: bool,
    price_decimals: usize,
    quantity_decimals: usize,
    supported_timeframes: Vec<TimeFrame>,
    supported_adjustments: Vec<Adjustment>,

    store: CandleStore,
    indicators: IndicatorEngine,
    viewport: ChartViewport,
    scratch: SceneScratch,
    live_anim: LiveBarAnimator,
    main_base_cache: Option<MainBaseCache>,
    last_layout: PaneLayout,
    last_transforms: [Option<YTransform>; MAX_PANES],
    last_visible_start: usize,
    last_lod_active: bool,
    last_rendered_bars: usize,
    base_chart_builds: u64,
    pane_chart_builds: u64,
    live_chart_builds: u64,

    hover_state: Option<(usize, LogicalPoint)>,
    last_legend_index: Option<usize>,
    drag_state: Option<DragState>,
    last_plot_w: f32,
    last_stack_h: f32,
    last_custom_x_shown: bool,
    last_go_to_latest_shown: bool,

    history_exhausted: bool,
    oldest_requested_before: Option<i64>,
    pending_anchor_target: Option<i64>,
    feed_status: FeedStatus,
    waiting_reason: Option<WaitingReason>,
    last_error: Option<MarketError>,
    stream_closed_reason: Option<StreamCloseReason>,
    countdown_active: bool,
    last_ticker_received_at: Option<Instant>,
    tabs_dirty: bool,
}

pub struct CandlestickWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    tabs: InstrumentTabs<CandlestickTabConfig, CandlestickWarm>,
    body: CandlestickBody,
}

impl CandlestickWidget {
    pub const fn tabs(&self) -> &InstrumentTabs<CandlestickTabConfig, CandlestickWarm> {
        &self.tabs
    }

    pub const fn tab_strip(&self) -> &PaneTabStrip {
        self.tabs.strip()
    }

    pub fn tab_labels(&self, host: &WidgetHost) -> Vec<SmolStr> {
        self.tabs.tab_labels(&self.body, host)
    }

    pub fn activate_tab_by_id(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.activate_tab_by_id(tab_id, &mut self.body, ctx)
    }

    pub fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        open_picker_if_empty: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        self.tabs
            .add_tab(selection, pinned, open_picker_if_empty, &mut self.body, ctx)
    }

    pub fn close_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.close_tab(tab_id, &mut self.body, ctx)
    }

    pub fn pin_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.pin_tab(tab_id, &mut self.body, ctx)
    }

    pub fn replace_tab_selection(
        &mut self,
        tab_id: &TabId,
        selection: InstrumentSelection,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .replace_tab_selection(tab_id, selection, local_user, &mut self.body, ctx)
    }

    pub fn reorder_tab(
        &mut self,
        from_index: usize,
        to_index: usize,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .reorder_tab(from_index, to_index, &mut self.body, ctx)
    }

    pub fn base_chart_builds(&self) -> u64 {
        self.body.base_chart_builds
    }

    pub fn pane_chart_builds(&self) -> u64 {
        self.body.pane_chart_builds
    }

    pub fn live_chart_builds(&self) -> u64 {
        self.body.live_chart_builds
    }

    pub fn main_last_price_box_node(&self) -> NodeId {
        self.body.overlay.main_last_price_box_node()
    }

    pub fn store_len(&self) -> usize {
        self.body.store.len()
    }

    pub fn lod_active(&self) -> bool {
        self.body.last_lod_active
    }

    pub fn rendered_bars(&self) -> usize {
        self.body.last_rendered_bars
    }

    pub fn viewport(&self) -> ChartViewport {
        self.body.viewport
    }

    pub fn ticker_tooltip_builds(&self) -> u64 {
        self.body.top_toolbar_dom.tooltip_builds_total()
    }

    pub fn ticker_item_nodes(&self) -> [NodeId; 5] {
        self.body.top_toolbar_dom.ticker_item_nodes()
    }

    pub fn ticker_strip_node(&self) -> NodeId {
        self.body.top_toolbar_dom.ticker_strip_node()
    }

    pub fn status_holder_node(&self) -> NodeId {
        self.body.top_toolbar_dom.status_holder_node()
    }

    pub fn top_toolbar_node(&self) -> NodeId {
        self.body.top_toolbar
    }
}

impl Widget for CandlestickWidget {
    type Config = InstrumentTabsConfig<CandlestickTabConfig>;
    type Warm = InstrumentTabsWarm<CandlestickWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.candlestick"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.candlestick")
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = CandlestickBody::mount_view(init.body_slot, ctx);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(CapabilityId::Candlesticks),
            allow_duplicate_instruments: true,
        };
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            options,
            &mut body,
            ctx,
        );
        Self {
            header_slot: init.header_slot,
            body_slot: init.body_slot,
            tabs,
            body,
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.retry(&mut self.body, ctx);
    }

    fn on_surface_action(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_surface_action(&mut self.body, ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_theme_or_locale(&mut self.body, ctx);
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs.active_selection()
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.tabs
            .on_follow_instrument(selection, &mut self.body, ctx)
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        self.tabs.peek_detach(token)
    }

    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool {
        self.tabs.can_accept_merge(probe, &self.body, ctx)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        self.tabs.detach_item(token, mode, &mut self.body, ctx)
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .accept_merge(payload, drop_pos, &mut self.body, ctx)
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.tabs.dehydrate(&mut self.body, ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}

impl InstrumentTabBehavior for CandlestickBody {
    type TabConfig = CandlestickTabConfig;
    type TabWarm = CandlestickWarm;

    fn default_new_tab_config(&self, ctx: &WidgetContext<'_>) -> Self::TabConfig {
        let mut cfg =
            ctx.default_widget_config::<CandlestickTabConfig>(&CandlestickWidget::DESCRIPTOR.id);
        cfg.sanitize();
        cfg
    }

    fn tab_label(
        &self,
        tab: &InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        match &tab.selection {
            Some(sel) => {
                let sym = sel.listing.symbol.as_str();
                let tf = timeframe_label(tab.config.timeframe, &host.language);
                format_smolstr!("{sym} · {tf}")
            }
            None => host.language.text("widget.tab.new"),
        }
    }

    fn accepts_instrument(
        &self,
        selection: &InstrumentSelection,
        capability: InstrumentCapabilitySpec,
        ctx: &WidgetContext<'_>,
    ) -> bool {
        if !capability.accepts_venue(selection.listing.route.venue) {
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
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
        self.hover_state = None;
        self.last_legend_index = None;
        self.store.clear();
        self.live_anim.clear();
        self.main_base_cache = None;
        self.has_candles.set(false);
        self.indicators.clear();
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.pending_anchor_target = None;
        self.last_error = None;
        self.stream_closed_reason = None;
        self.active_selection = tab.selection.clone();
        self.active_listing_info = None;
        self.supports_candle_fusion = false;
        self.top_toolbar_dom.clear_ticker(ctx.ui.window);
        self.last_host_catalog_generation = ctx.host.catalog.generation();
        self.last_reader_catalog_generation = current_reader_generation(ctx);

        tab.config.sanitize();
        tab.has_content = true;
        tab.status = WidgetStatusState::Ready;

        let warm_restored = if let Some(warm) = tab.warm.take() {
            if let Some(ticker) = warm.last_ticker {
                self.top_toolbar_dom.restore_warm_ticker(ticker);
            }
            if warm.timeframe == tab.config.timeframe && warm.adjustment == tab.config.adjustment {
                self.viewport = ChartViewport {
                    step_px: warm.step_px.clamp(MIN_STEP_PX, crate::store::MAX_STEP_PX),
                    right_offset: warm.right_offset,
                    x_custom_zoom: warm.x_custom_zoom,
                    y_manual: warm.y_manual,
                };
                self.price_decimals = warm.price_decimals;
                self.quantity_decimals = warm.quantity_decimals;
                if !warm.candles.is_empty() {
                    self.store.seed_points(warm.candles);
                    if let Some(last) = self.store.latest_point() {
                        self.live_anim.snap(last, ctx.ui.window.clock_s());
                    }
                    self.viewport.clamp(self.store.len(), self.last_plot_w);
                    self.has_candles.set(true);
                    true
                } else {
                    false
                }
            } else {
                self.viewport = ChartViewport::default();
                false
            }
        } else {
            self.viewport = ChartViewport::default();
            false
        };

        self.activate_or_wait(tab, ctx, warm_restored);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
        if tab.selection.is_some() {
            tab.warm = Some(CandlestickWarm {
                candles: self.store.export_warm(),
                step_px: self.viewport.step_px,
                right_offset: self.viewport.right_offset,
                x_custom_zoom: self.viewport.x_custom_zoom,
                y_manual: self.viewport.y_manual,
                timeframe: tab.config.timeframe,
                adjustment: tab.config.adjustment,
                price_decimals: self.price_decimals,
                quantity_decimals: self.quantity_decimals,
                last_ticker: self.top_toolbar_dom.last_ticker_cloned(),
            });
        }
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let mut needs_top_toolbar = false;
        let mut needs_bottom_toolbar = false;
        let mut needs_status_overlay = false;
        let mut dirty_panes = DirtyPanes::NONE;
        let mut rebuild_x_ticks = false;
        let mut relayout_panes = false;
        let mut force_legend = false;
        let mut needs_crosshair_only = false;
        let mut needs_status_dot = false;
        let mut needs_ticker_sync = false;
        let mut needs_main_live_update = false;
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();

        let host_gen = ctx.host.catalog.generation();
        let reader_gen = current_reader_generation(ctx);
        if host_gen != self.last_host_catalog_generation
            || reader_gen != self.last_reader_catalog_generation
        {
            self.last_host_catalog_generation = host_gen;
            self.last_reader_catalog_generation = reader_gen;
            self.reconcile_catalog_change(active_tab, ctx);
        }

        if let Some(geom) = ctx.ui.window.node_geometry(self.panes_stack) {
            let sw = geom.world_rect.size.width.value();
            let sh = geom.world_rect.size.height.value();
            let pw = (sw - Y_AXIS_WIDTH - 1.0).max(20.0);
            if sw > 20.0 && sh > 20.0 {
                let width_changed = (pw - self.last_plot_w).abs() > 0.1;
                let height_changed = (sh - self.last_stack_h).abs() > 0.1;
                if width_changed || height_changed {
                    self.last_plot_w = pw;
                    self.last_stack_h = sh;
                    if width_changed {
                        self.viewport.on_resize(self.store.len(), pw);
                        rebuild_x_ticks = true;
                    }
                    if height_changed {
                        relayout_panes = true;
                    }
                    dirty_panes = DirtyPanes::ALL;
                }
            }
        }

        let splitter_evs: Vec<SplitterEvent> =
            std::mem::take(&mut *self.splitter_events.borrow_mut());
        for sev in splitter_evs {
            match sev {
                SplitterEvent::Hover(idx, hovered) => {
                    self.overlay
                        .set_splitter_hovered(ctx.ui.window, &ctx.ui.theme, idx, hovered);
                    if hovered && self.hover_state.take().is_some() {
                        needs_crosshair_only = true;
                    }
                }
                SplitterEvent::Down(idx, pos) => {
                    if let Some(div) = self.last_layout.active_dividers().get(idx).copied()
                        && idx + 1 < self.last_layout.count
                        && let Some(handle) = self.overlay.splitter_node(idx)
                    {
                        let upper_rect = self.last_layout.panes[idx];
                        let lower_rect = self.last_layout.panes[idx + 1];
                        self.drag_state = Some(DragState::PaneResize {
                            divider_idx: idx,
                            upper: div.upper_pane,
                            lower: div.lower_pane,
                            start_y: pos.y.value(),
                            start_upper_h: upper_rect.height,
                            start_lower_h: lower_rect.height,
                            start_upper_w: active_tab.config.pane_weights.get(div.upper_pane),
                            start_lower_w: active_tab.config.pane_weights.get(div.lower_pane),
                        });
                        ctx.ui
                            .window
                            .capture_pointer_with_cursor(handle, Cursor::Grabbing);
                        self.overlay
                            .set_splitter_dragging(ctx.ui.window, &ctx.ui.theme, Some(idx));
                        self.hover_state = None;
                        needs_crosshair_only = true;
                    }
                }
                SplitterEvent::Move(idx, pos) => {
                    if let Some(DragState::PaneResize {
                        divider_idx,
                        upper,
                        lower,
                        start_y,
                        start_upper_h,
                        start_lower_h,
                        start_upper_w,
                        start_lower_w,
                    }) = self.drag_state
                        && divider_idx == idx
                    {
                        let dy = pos.y.value() - start_y;
                        let (active_arr, active_count) = active_tab.config.active_panes();
                        let total_gap = PANE_GAP_PX * (active_count.saturating_sub(1) as f32);
                        let usable_h = (self.last_stack_h - total_gap).max(20.0);
                        let mins = effective_min_heights(usable_h, &active_arr[..active_count]);
                        let min_upper = mins.get(idx).copied().unwrap_or(44.0);
                        let min_lower = mins.get(idx + 1).copied().unwrap_or(44.0);
                        if resize_adjacent_pane_weights(
                            &mut active_tab.config.pane_weights,
                            upper,
                            lower,
                            start_upper_h,
                            start_lower_h,
                            start_upper_w,
                            start_lower_w,
                            dy,
                            min_upper,
                            min_lower,
                        ) {
                            self.persist_config(active_tab, ctx);
                            relayout_panes = true;
                            dirty_panes.merge(DirtyPanes::pair(upper, lower));
                        }
                    }
                }
                SplitterEvent::Up(idx) => {
                    if let Some(DragState::PaneResize { divider_idx, .. }) = self.drag_state
                        && divider_idx == idx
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

        let pane_evs: Vec<PaneOverlayEvent> = std::mem::take(&mut *self.pane_events.borrow_mut());
        for pev in pane_evs {
            match pev {
                PaneOverlayEvent::WrapperHover(slot, hovered) => {
                    if hovered {
                        self.overlay.sync_wrapper_hover(ctx.ui.window, Some(slot));
                    } else if self.overlay.hovered_wrapper_slot() == Some(slot) {
                        self.overlay.sync_wrapper_hover(ctx.ui.window, None);
                    }
                }
                PaneOverlayEvent::ResetAutoY(slot) => {
                    if let Some(rect) = self.last_layout.active_panes().get(slot)
                        && self.viewport.reset_pane_y(rect.pane)
                    {
                        dirty_panes.insert(rect.pane);
                    }
                }
                PaneOverlayEvent::MoveSubplot(slot, delta) => {
                    if let Some(rect) = self.last_layout.active_panes().get(slot)
                        && let Some(kind) = rect.pane.subplot_kind()
                        && active_tab.config.subplot_order.move_enabled(
                            &active_tab.config.indicator,
                            kind,
                            delta,
                        )
                    {
                        self.persist_config(active_tab, ctx);
                        self.overlay.sync_wrapper_hover(ctx.ui.window, None);
                        self.hover_state = None;
                        relayout_panes = true;
                        dirty_panes = DirtyPanes::ALL;
                        force_legend = true;
                    }
                }
                PaneOverlayEvent::CloseSubplot(slot) => {
                    if let Some(rect) = self.last_layout.active_panes().get(slot)
                        && let Some(kind) = rect.pane.subplot_kind()
                    {
                        active_tab.config.indicator.set_enabled(kind, false);
                        self.viewport.reset_pane_y(rect.pane);
                        self.persist_config(active_tab, ctx);
                        self.indicators
                            .recompute_all(&self.store, &active_tab.config.indicator);
                        self.overlay.sync_wrapper_hover(ctx.ui.window, None);
                        self.hover_state = None;
                        if let Some(modal) = &mut self.indicator_modal {
                            modal.refresh_list(
                                &mut ctx.ui,
                                &active_tab.config.indicator,
                                &ctx.host.language,
                                Rc::clone(&self.modal_actions),
                            );
                        }
                        needs_top_toolbar = true;
                        relayout_panes = true;
                        dirty_panes = DirtyPanes::ALL;
                        force_legend = true;
                    }
                }
            }
        }

        let ui_actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in ui_actions {
            match action {
                UiAction::SelectTimeframe(tf) => {
                    self.close_all_popups(ctx);
                    if active_tab.config.timeframe != tf && self.supported_timeframes.contains(&tf)
                    {
                        active_tab.config.timeframe = tf;
                        self.persist_config(active_tab, ctx);
                        self.tabs_dirty = true;
                        self.restart_for_config_change(active_tab, ctx);
                    }
                }
                UiAction::SelectChartStyle(style) => {
                    self.close_all_popups(ctx);
                    if active_tab.config.chart_style != style {
                        active_tab.config.chart_style = style;
                        self.persist_config(active_tab, ctx);
                        self.main_base_cache = None;
                        dirty_panes.insert(PaneId::Main);
                    }
                    self.sync_style_select_meta(active_tab, ctx);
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
                        self.viewport.reset_pane_y(PaneId::Main);
                        self.persist_config(active_tab, ctx);
                        dirty_panes.insert(PaneId::Main);
                    }
                }
                UiAction::SelectTimeZone(tz) => {
                    if active_tab.config.time_zone != tz {
                        active_tab.config.time_zone = tz;
                        self.persist_config(active_tab, ctx);
                        rebuild_x_ticks = true;
                        dirty_panes.insert(PaneId::Main);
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
                    } else if let Some(trigger) =
                        self.goto_btn.as_ref().map(IconButtonHandle::button)
                    {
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
                        self.sync_goto_button_state(ctx);
                    }
                }
                UiAction::GoToLatest => {
                    self.close_goto_popover(ctx, true);
                    if self.store.historical_anchor().is_some() {
                        self.store.clear_historical_anchor();
                        self.viewport
                            .jump_to_latest(self.store.len(), self.last_plot_w);
                        self.restart_for_config_change(active_tab, ctx);
                    } else if !self.store.is_empty() {
                        self.viewport
                            .jump_to_latest(self.store.len(), self.last_plot_w);
                        dirty_panes = DirtyPanes::ALL;
                        rebuild_x_ticks = true;
                    }
                }
                UiAction::ResetXAxis => {
                    self.viewport.reset_x(self.store.len(), self.last_plot_w);
                    needs_bottom_toolbar = true;
                    dirty_panes = DirtyPanes::ALL;
                    rebuild_x_ticks = true;
                }
                UiAction::Retry => {
                    self.retry_active(active_tab, ctx);
                }
                UiAction::PanePlotPointerDown { slot, position } => {
                    if !self.store.is_empty()
                        && let Some(rect) = self.last_layout.active_panes().get(slot)
                    {
                        self.drag_state = Some(DragState::CanvasPan {
                            slot,
                            pane: rect.pane,
                            start_x: position.x.value(),
                            start_y: position.y.value(),
                            start_right_offset: self.viewport.right_offset,
                            start_y_manual: self.viewport.y_manual_for(rect.pane),
                        });
                        ctx.ui.window.capture_pointer_with_cursor(
                            self.overlay.pane_plot_node(slot),
                            Cursor::Grabbing,
                        );
                        needs_crosshair_only = true;
                    }
                }
                UiAction::PanePlotPointerMove { slot, position } => {
                    if let Some(DragState::CanvasPan {
                        slot: drag_slot,
                        pane,
                        start_x,
                        start_y,
                        start_right_offset,
                        start_y_manual,
                    }) = self.drag_state
                    {
                        if drag_slot == slot {
                            let dx = position.x.value() - start_x;
                            let x_changed = self.viewport.pan_from(
                                start_right_offset,
                                dx,
                                self.store.len(),
                                self.last_plot_w,
                            );
                            let mut y_changed = false;
                            if let Some(y_range) = start_y_manual
                                && let Some(rect) = self.last_layout.rect_of(pane)
                            {
                                let dy = position.y.value() - start_y;
                                y_changed =
                                    self.viewport
                                        .pan_pane_y(pane, y_range, dy, rect.draw_height);
                            }
                            if x_changed {
                                dirty_panes = DirtyPanes::ALL;
                                rebuild_x_ticks = true;
                            } else if y_changed {
                                dirty_panes.insert(pane);
                            }
                        }
                    } else if slot < self.last_layout.count
                        && let Some(local) = self.to_pane_plot_local(ctx, slot, position)
                    {
                        self.hover_state = Some((slot, local));
                        needs_crosshair_only = true;
                    }
                }
                UiAction::PanePlotPointerUp { slot } => {
                    if matches!(self.drag_state, Some(DragState::CanvasPan { slot: s, .. }) if s == slot)
                    {
                        self.drag_state = None;
                        ctx.ui
                            .window
                            .release_pointer(self.overlay.pane_plot_node(slot));
                        needs_crosshair_only = true;
                    }
                }
                UiAction::PanePlotPointerLeave { slot } => {
                    if self.drag_state.is_none() && self.hover_state.is_some_and(|(s, _)| s == slot)
                    {
                        self.hover_state = None;
                        needs_crosshair_only = true;
                    }
                }
                UiAction::PanePlotWheel {
                    slot,
                    position,
                    delta_x,
                    delta_y,
                } => {
                    if !self.store.is_empty() {
                        let delta = if delta_y.abs() >= delta_x.abs() {
                            -delta_y
                        } else {
                            -delta_x
                        };
                        let anchor_x = self
                            .to_pane_plot_local(ctx, slot, position)
                            .map_or(self.last_plot_w, |p| p.x.value());
                        if self.viewport.zoom_at(
                            delta,
                            anchor_x,
                            self.store.len(),
                            self.last_plot_w,
                        ) {
                            dirty_panes = DirtyPanes::ALL;
                            rebuild_x_ticks = true;
                        }
                    }
                }
                UiAction::PaneYAxisPointerDown {
                    slot,
                    position,
                    click_count,
                } => {
                    if let Some(rect) = self.last_layout.active_panes().get(slot).copied() {
                        if click_count >= 2 {
                            if self.viewport.reset_pane_y(rect.pane) {
                                dirty_panes.insert(rect.pane);
                            }
                        } else if let Some(tr) = self.last_transforms[rect.pane.index()] {
                            self.drag_state = Some(DragState::YAxisScale {
                                slot,
                                pane: rect.pane,
                                start_y: position.y.value(),
                                start_range: (tr.domain_min, tr.domain_max),
                            });
                            ctx.ui
                                .window
                                .capture_pointer(self.overlay.pane_yaxis_node(slot));
                            self.hover_state = None;
                            needs_crosshair_only = true;
                        }
                    }
                }
                UiAction::PaneYAxisPointerMove { slot, position } => {
                    if let Some(DragState::YAxisScale {
                        slot: ds,
                        pane,
                        start_y,
                        start_range,
                    }) = self.drag_state
                        && ds == slot
                    {
                        let dy = position.y.value() - start_y;
                        if self.viewport.scale_pane_y(pane, start_range, dy) {
                            dirty_panes.insert(pane);
                        }
                    }
                }
                UiAction::PaneYAxisPointerUp { slot } => {
                    if matches!(self.drag_state, Some(DragState::YAxisScale { slot: s, .. }) if s == slot)
                    {
                        self.drag_state = None;
                        ctx.ui
                            .window
                            .release_pointer(self.overlay.pane_yaxis_node(slot));
                        needs_crosshair_only = true;
                    }
                }
                UiAction::PaneYAxisWheel { slot, delta_y } => {
                    if !self.store.is_empty()
                        && let Some(rect) = self.last_layout.active_panes().get(slot).copied()
                        && let Some(tr) = self.last_transforms[rect.pane.index()]
                        && self.viewport.wheel_scale_pane_y(
                            rect.pane,
                            (tr.domain_min, tr.domain_max),
                            -delta_y,
                        )
                    {
                        dirty_panes.insert(rect.pane);
                    }
                }
                UiAction::XAxisPointerDown {
                    position,
                    click_count,
                } => {
                    if click_count >= 2 {
                        self.viewport.reset_x(self.store.len(), self.last_plot_w);
                        needs_bottom_toolbar = true;
                        dirty_panes = DirtyPanes::ALL;
                        rebuild_x_ticks = true;
                    } else if !self.store.is_empty() {
                        let xaxis_origin_x = ctx
                            .ui
                            .window
                            .node_geometry(self.xaxis_row)
                            .map_or(0.0, |g| g.world_rect.origin.x.value());
                        self.drag_state = Some(DragState::XAxisZoom {
                            xaxis_origin_x,
                            start_local_x: position.x.value() - xaxis_origin_x,
                            start_step: self.viewport.step_px,
                            start_right_offset: self.viewport.right_offset,
                        });
                        ctx.ui.window.capture_pointer(self.xaxis_row);
                        self.hover_state = None;
                        needs_crosshair_only = true;
                    }
                }
                UiAction::XAxisPointerMove(pos) => {
                    if let Some(DragState::XAxisZoom {
                        xaxis_origin_x,
                        start_local_x,
                        start_step,
                        start_right_offset,
                    }) = self.drag_state
                    {
                        let curr_local_x = pos.x.value() - xaxis_origin_x;
                        if self.viewport.zoom_from_axis_drag(
                            start_step,
                            start_right_offset,
                            start_local_x,
                            curr_local_x,
                            self.store.len(),
                            self.last_plot_w,
                        ) {
                            dirty_panes = DirtyPanes::ALL;
                            rebuild_x_ticks = true;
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
                        if let Some(pop) = &self.goto_popover {
                            pop.show_invalid(ctx.ui.window);
                        }
                    } else {
                        self.close_goto_popover(ctx, true);
                        if self.jump_to_timestamp(ts, active_tab, ctx) {
                            dirty_panes = DirtyPanes::ALL;
                            rebuild_x_ticks = true;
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
                        force_legend = true;

                        match other {
                            IndicatorModalAction::SetEnabled(kind, enabled) => {
                                if !enabled && let Some(pane) = PaneId::from_subplot(kind) {
                                    self.viewport.reset_pane_y(pane);
                                }
                                if PaneId::from_subplot(kind).is_some() {
                                    relayout_panes = true;
                                    dirty_panes = DirtyPanes::ALL;
                                } else {
                                    dirty_panes.insert(PaneId::Main);
                                }
                            }
                            other_param => {
                                if let Some(kind) = modal_action_indicator(&other_param) {
                                    if let Some(pane) = PaneId::from_subplot(kind) {
                                        self.viewport.reset_pane_y(pane);
                                        dirty_panes.insert(pane);
                                    } else {
                                        dirty_panes.insert(PaneId::Main);
                                    }
                                } else {
                                    dirty_panes = DirtyPanes::ALL;
                                }
                            }
                        }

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
                        if let Some(max_ts) = candles.iter().map(|c| c.open_time.as_i64()).max() {
                            self.store.record_live_timestamp(max_ts);
                        }
                        continue;
                    }
                    self.store.merge_initial_history(candles);
                    self.main_base_cache = None;
                    if let Some(last) = self.store.latest_point() {
                        self.live_anim.snap(last, now_s);
                    } else {
                        self.live_anim.clear();
                    }
                    self.viewport.clamp(self.store.len(), self.last_plot_w);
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
                    relayout_panes = true;
                    dirty_panes = DirtyPanes::ALL;
                    rebuild_x_ticks = true;
                    force_legend = true;
                }
                FeedEvent::LiveCandle(candle) => {
                    if self.store.historical_anchor().is_some() {
                        self.store.record_live_timestamp(candle.open_time.as_i64());
                        continue;
                    }
                    let was_empty = self.store.is_empty();
                    let ticker_fresh = self
                        .last_ticker_received_at
                        .is_some_and(|t| t.elapsed() <= TICKER_FRESHNESS_WINDOW);
                    let outcome = self.store.upsert_live(*candle, ticker_fresh);
                    if outcome.changed {
                        if outcome.appended_new_bar {
                            self.viewport
                                .on_new_bar_appended(self.store.len(), self.last_plot_w);
                        } else {
                            self.viewport.clamp(self.store.len(), self.last_plot_w);
                        }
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
                        if let Some(last) = self.store.latest_point() {
                            if was_empty || !outcome.tail_only {
                                self.live_anim.snap(last, now_s);
                                self.main_base_cache = None;
                                dirty_panes = DirtyPanes::ALL;
                            } else if outcome.appended_new_bar {
                                self.live_anim.start_new_bar(last, now_s, reduce_motion);
                                self.main_base_cache = None;
                                dirty_panes = DirtyPanes::ALL;
                            } else {
                                self.live_anim.retarget(last, now_s, reduce_motion);
                                needs_main_live_update = true;
                                dirty_panes.merge(DirtyPanes::SUBPLOTS);
                            }
                        }
                        if was_empty {
                            relayout_panes = true;
                        }
                        rebuild_x_ticks = outcome.appended_new_bar || was_empty;
                        force_legend = true;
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
                    ticker,
                    from_stream,
                } => {
                    let fusion_price = ticker.last.to_f64();
                    let timestamp_ms = ticker.timestamp.as_i64();
                    if self.top_toolbar_dom.apply_ticker(*ticker) {
                        needs_ticker_sync = true;
                    }
                    if from_stream
                        && self.supports_candle_fusion
                        && let Some(price) = fusion_price
                        && price.is_finite()
                        && price > 0.0
                    {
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
                            if let Some(last) = self.store.latest_point() {
                                self.live_anim.retarget(last, now_s, reduce_motion);
                            }
                            needs_main_live_update = true;
                            dirty_panes.merge(DirtyPanes::OSCILLATORS);
                            force_legend = true;
                        }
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
                    if matches!(err, MarketError::VenueNotLoaded(_)) {
                        self.stop_network();
                        self.set_route_unavailable(active_tab, ctx);
                        break;
                    }
                    self.feed_status = FeedStatus::Disconnected;
                    self.last_error = Some(err);
                    self.stream_closed_reason = None;
                    needs_status_dot = true;
                    needs_status_overlay = true;
                }
                FeedEvent::CountdownTick => {
                    let remaining =
                        self.current_countdown_remaining_secs(active_tab.config.timeframe);
                    if !remaining.is_some_and(|remaining_s| remaining_s > 0) {
                        self.streams.stop(&StreamSlot::Countdown);
                        self.countdown_active = false;
                    }
                    let cd = remaining.map(format_countdown_secs);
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
                            self.main_base_cache = None;
                            self.viewport.clamp(self.store.len(), self.last_plot_w);
                            self.indicators
                                .recompute_all(&self.store, &active_tab.config.indicator);
                            dirty_panes = DirtyPanes::ALL;
                            rebuild_x_ticks = true;
                            force_legend = true;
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
                        self.live_anim.clear();
                        self.main_base_cache = None;
                        self.indicators
                            .recompute_all(&self.store, &active_tab.config.indicator);
                        if let Some(idx) = self.store.nearest_index_for_timestamp(target_ts) {
                            self.viewport
                                .center_on_index(idx, self.store.len(), self.last_plot_w);
                        }
                        self.waiting_reason = None;
                        self.last_error = None;
                        self.sync_countdown_timer(active_tab.config.timeframe);
                        needs_status_overlay = true;
                        relayout_panes = true;
                        dirty_panes = DirtyPanes::ALL;
                        rebuild_x_ticks = true;
                        force_legend = true;
                    }
                }
            }
        }

        if !self.is_surface_hidden() {
            if !self.store.is_empty()
                && self.store.historical_anchor().is_none()
                && self.live_anim.is_active()
            {
                needs_main_live_update = true;
            }

            let custom_x = self.viewport.has_custom_x();
            if custom_x != self.last_custom_x_shown {
                needs_bottom_toolbar = true;
            }

            if needs_top_toolbar {
                self.rebuild_top_toolbar(active_tab, ctx);
            } else {
                if needs_status_dot {
                    self.top_toolbar_dom.sync_status(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        self.feed_status,
                    );
                }
                if needs_ticker_sync {
                    self.top_toolbar_dom
                        .sync_ticker(ctx.ui.window, &ctx.ui.theme);
                }
            }
            if needs_bottom_toolbar {
                self.rebuild_bottom_toolbar(active_tab, ctx);
            } else {
                self.sync_latest_button_visibility(ctx);
            }
            if needs_status_overlay {
                self.rebuild_status_overlay(ctx);
            }

            let full_main_needed =
                dirty_panes.contains(PaneId::Main) || relayout_panes || rebuild_x_ticks;
            if full_main_needed {
                self.render_panes(
                    active_tab,
                    ctx,
                    dirty_panes,
                    rebuild_x_ticks,
                    relayout_panes,
                );
                self.update_crosshair_and_legends(active_tab, ctx, force_legend);
                if !self.store.is_empty() && self.last_visible_start <= PREFETCH_EDGE_BARS {
                    self.maybe_prefetch_older_history(active_tab, ctx);
                }
            } else if needs_main_live_update {
                if let Some(last) = self.store.latest_point() {
                    let visual = self.live_anim.sample(last, now_s, reduce_motion);
                    let fast_out = self.main_base_cache.as_ref().and_then(|cache| {
                        try_build_main_live_fast_path(
                            cache,
                            &self.store,
                            &self.indicators,
                            &active_tab.config,
                            &self.viewport,
                            visual,
                            self.price_decimals,
                            &ctx.ui.theme,
                        )
                    });
                    if let Some(fast) = fast_out {
                        let pane_h = self.last_layout.panes[0].height;
                        let cd = self.current_countdown(active_tab.config.timeframe);
                        self.overlay.sync_main_live_scene(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            fast.live_content,
                            fast.last_price_marker.as_ref(),
                            pane_h,
                            cd.as_deref(),
                        );
                        self.live_chart_builds = self.live_chart_builds.wrapping_add(1);
                        LIVE_CHART_BUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
                        if !dirty_panes.is_empty() {
                            self.render_panes_with_visual(
                                active_tab,
                                ctx,
                                dirty_panes,
                                false,
                                false,
                                Some(visual),
                            );
                        }
                        if force_legend || needs_crosshair_only {
                            self.update_crosshair_and_legends(active_tab, ctx, force_legend);
                        }
                    } else {
                        dirty_panes.insert(PaneId::Main);
                        self.render_panes_with_visual(
                            active_tab,
                            ctx,
                            dirty_panes,
                            false,
                            false,
                            Some(visual),
                        );
                        self.update_crosshair_and_legends(active_tab, ctx, force_legend);
                    }
                }
            } else if !dirty_panes.is_empty() {
                self.render_panes(
                    active_tab,
                    ctx,
                    dirty_panes,
                    rebuild_x_ticks,
                    relayout_panes,
                );
                self.update_crosshair_and_legends(active_tab, ctx, force_legend);
                if !self.store.is_empty() && self.last_visible_start <= PREFETCH_EDGE_BARS {
                    self.maybe_prefetch_older_history(active_tab, ctx);
                }
            } else if needs_crosshair_only {
                self.update_crosshair_and_legends(active_tab, ctx, false);
            }
        }
    }

    fn retry_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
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
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.close_all_popups(ctx);
        self.main_base_cache = None;
        ctx.ui
            .set_visual_style(self.body_root, VisualStyle::default());
        let p = ctx.ui.theme.palette;
        let div_vis = VisualStyle::default().with_background(p.divider);
        ctx.ui.set_visual_style(self.top_divider, div_vis.clone());
        ctx.ui.set_visual_style(self.xaxis_divider, div_vis.clone());
        ctx.ui
            .set_visual_style(self.corner_divider, div_vis.clone());
        ctx.ui.set_visual_style(self.bottom_divider, div_vis);
        let flat = ctx.ui.theme.surface_visual(SurfaceRole::FlatRow);
        ctx.ui.set_visual_style(self.top_toolbar, flat.clone());
        ctx.ui.set_visual_style(self.bottom_toolbar, flat);
        self.overlay
            .apply_theme_and_locale(&mut ctx.ui, &ctx.host.language);
        self.top_toolbar_dom.apply_theme_and_locale(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            self.active_listing_info.as_ref(),
            self.feed_status,
        );

        self.sync_surface_status(active_tab, ctx);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        if !self.is_surface_hidden() {
            self.rebuild_top_toolbar(active_tab, ctx);
            self.rebuild_bottom_toolbar(active_tab, ctx);
            self.rebuild_status_overlay(ctx);
            self.render_panes(active_tab, ctx, DirtyPanes::ALL, true, true);
            self.update_crosshair_and_legends(active_tab, ctx, true);
        }
    }

    fn take_tabs_dirty(&mut self) -> bool {
        std::mem::take(&mut self.tabs_dirty)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.stop_network();
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
    }
}

impl CandlestickBody {
    fn mount_view(body_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let actions: Rc<RefCell<Vec<UiAction>>> = Rc::new(RefCell::new(Vec::new()));
        let modal_actions: Rc<RefCell<Vec<IndicatorModalAction>>> =
            Rc::new(RefCell::new(Vec::new()));
        let goto_actions: Rc<RefCell<Vec<GoToAction>>> = Rc::new(RefCell::new(Vec::new()));
        let splitter_events: Rc<RefCell<Vec<SplitterEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let pane_events: Rc<RefCell<Vec<PaneOverlayEvent>>> = Rc::new(RefCell::new(Vec::new()));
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
                .min_width(px(0.0))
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
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .gap(px(8.0), px(0.0))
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
        let top_toolbar_dom = TopToolbarDom::mount(&mut ctx.ui, top_left);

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

        let panes_stack = ctx.ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(PANE_GAP_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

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
        ctx.ui
            .set_local_layer(chart_status_overlay, LocalLayer::Hud);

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
            panes_stack,
            xaxis_row,
            &ctx.host.language,
            Rc::clone(&splitter_events),
            Rc::clone(&pane_events),
        );

        let has_candles = Rc::new(Cell::new(false));
        for slot in 0..MAX_PANES {
            wire_pane_plot_events(
                &mut ctx.ui,
                slot,
                overlay.pane_plot_node(slot),
                Rc::clone(&actions),
                Rc::clone(&has_candles),
            );
            wire_pane_yaxis_events(
                &mut ctx.ui,
                slot,
                overlay.pane_yaxis_node(slot),
                Rc::clone(&actions),
            );
        }
        wire_xaxis_events(&mut ctx.ui, xaxis_row, Rc::clone(&actions));

        let vp = ctx.ui.window.viewport();
        let est_plot_w = (vp.width.value() - Y_AXIS_WIDTH - 24.0).max(200.0);
        let est_stack_h =
            (vp.height.value() - TOP_TOOLBAR_HEIGHT - BOTTOM_TOOLBAR_HEIGHT - X_AXIS_HEIGHT - 40.0)
                .max(160.0);

        let channel = WidgetChannel::new(256, ctx.host.dispatcher.clone());
        let streams = StreamScope::new(ctx.host.runtime.clone());
        let rpc = KeyedRpcRunner::new(ctx.host.runtime.clone(), ctx.host.dispatcher.clone());

        Self {
            body_root,
            top_toolbar,
            top_right,
            top_divider,
            panes_stack,
            xaxis_divider,
            xaxis_row,
            corner_divider,
            chart_status_overlay,
            bottom_divider,
            bottom_toolbar,
            bottom_left,
            bottom_right,
            goto_btn: None,
            latest_btn: None,
            style_select_node: None,
            top_toolbar_dom,
            overlay,
            goto_popover: None,
            indicator_modal: None,
            last_modal_kind: IndicatorKind::Ma,
            has_candles,
            actions,
            modal_actions,
            goto_actions,
            splitter_events,
            pane_events,
            channel,
            streams,
            rpc,
            last_host_catalog_generation: ctx.host.catalog.generation(),
            last_reader_catalog_generation: current_reader_generation(ctx),
            active_selection: None,
            active_listing_info: None,
            supports_candle_fusion: false,
            price_decimals: 2,
            quantity_decimals: 2,
            supported_timeframes: vec![TimeFrame::Minute1],
            supported_adjustments: vec![Adjustment::None],
            store: CandleStore::default(),
            indicators: IndicatorEngine::default(),
            viewport: ChartViewport::default(),
            scratch: SceneScratch::default(),
            live_anim: LiveBarAnimator::default(),
            main_base_cache: None,
            last_layout: PaneLayout::default(),
            last_transforms: [None; MAX_PANES],
            last_visible_start: 0,
            last_lod_active: false,
            last_rendered_bars: 0,
            base_chart_builds: 0,
            pane_chart_builds: 0,
            live_chart_builds: 0,
            hover_state: None,
            last_legend_index: None,
            drag_state: None,
            last_plot_w: est_plot_w,
            last_stack_h: est_stack_h,
            last_custom_x_shown: false,
            last_go_to_latest_shown: false,
            history_exhausted: false,
            oldest_requested_before: None,
            pending_anchor_target: None,
            feed_status: FeedStatus::Disconnected,
            waiting_reason: None,
            last_error: None,
            stream_closed_reason: None,
            countdown_active: false,
            last_ticker_received_at: None,
            tabs_dirty: false,
        }
    }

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
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        ctx.mark_config_dirty();
        ctx.save_default_widget_config(&CandlestickWidget::DESCRIPTOR.id, &tab.config);
    }

    fn release_active_drag(&mut self, ctx: &mut WidgetContext<'_>) {
        match self.drag_state.take() {
            Some(DragState::CanvasPan { slot, .. }) => {
                ctx.ui
                    .window
                    .release_pointer(self.overlay.pane_plot_node(slot));
            }
            Some(DragState::YAxisScale { slot, .. }) => {
                ctx.ui
                    .window
                    .release_pointer(self.overlay.pane_yaxis_node(slot));
            }
            Some(DragState::XAxisZoom { .. }) => {
                ctx.ui.window.release_pointer(self.xaxis_row);
            }
            Some(DragState::PaneResize { divider_idx, .. }) => {
                if let Some(handle) = self.overlay.splitter_node(divider_idx) {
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
            self.sync_goto_button_state(ctx);
        }
    }

    fn should_show_go_to_latest(&self) -> bool {
        if self.store.is_empty() || self.last_plot_w <= 1.0 {
            return false;
        }
        match self.store.live_latest_index() {
            Some(idx) => {
                !self
                    .viewport
                    .is_index_in_viewport(idx, self.store.len(), self.last_plot_w)
            }
            None => true,
        }
    }

    fn goto_icon_button(lang: &LanguageState, active: bool) -> IconButton {
        let label = lang.text("widget.candlestick.go_to");
        IconButton::new(IconName::Calendar, label.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .active(active)
            .tooltip(label)
    }

    fn latest_icon_button(lang: &LanguageState, visible: bool) -> IconButton {
        let label = lang.text("widget.candlestick.go_to_latest");
        let btn = IconButton::new(IconName::CaretLineRight, label.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs);
        if visible { btn.tooltip(label) } else { btn }
    }

    fn sync_goto_button_state(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(handle) = &mut self.goto_btn else {
            return;
        };
        handle.set_active(ctx.ui.window, self.goto_popover.is_some(), &ctx.ui.theme);
    }

    fn sync_latest_button_visibility(&mut self, ctx: &mut WidgetContext<'_>) {
        let show = !self.is_surface_hidden() && self.should_show_go_to_latest();
        if show == self.last_go_to_latest_shown {
            return;
        }
        self.last_go_to_latest_shown = show;
        let Some(nodes) = self.latest_btn else {
            return;
        };
        if !ctx.ui.window.is_alive(nodes.button) {
            return;
        }
        let layout = if show {
            let dim = ControlSize::Xs.height();
            IconButton::button_layout(dim)
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = ctx.ui.window.set_layout_style(nodes.button, layout);
        let tip = show.then(|| ctx.host.language.text("widget.candlestick.go_to_latest"));
        ctx.ui.window.set_tooltip(nodes.button, tip);
    }

    fn close_indicator_modal(&mut self, ctx: &mut WidgetContext<'_>, discard_popup: bool) {
        if let Some(modal) = self.indicator_modal.take() {
            modal.dismiss(ctx.ui.window, &ctx.ui.theme, discard_popup);
        }
    }

    fn is_surface_hidden(&self) -> bool {
        matches!(
            self.waiting_reason,
            Some(
                WaitingReason::MarketNotLoaded
                    | WaitingReason::SelectInstrument
                    | WaitingReason::RouteNotLoaded
            )
        )
    }

    fn surface_state(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        match self.waiting_reason {
            Some(WaitingReason::RouteNotLoaded) => (
                WidgetStatusState::Waiting(
                    NoticeSpec::new(LocalizedText::key("instrument_selector.market_not_loaded"))
                        .with_icon(Some(IconName::Info)),
                ),
                false,
            ),
            Some(WaitingReason::MarketNotLoaded) => {
                let markets: Vec<SmolStr> = venues_supporting(CapabilityId::Candlesticks)
                    .into_iter()
                    .map(|v| lang.text(v.display_name_key()))
                    .collect();
                (
                    WidgetStatusState::Waiting(
                        NoticeSpec::new(LocalizedText::key(
                            "instrument_selector.market_not_loaded",
                        ))
                        .with_description(LocalizedText::literal(SmolStr::new(markets.join(", "))))
                        .with_icon(Some(IconName::Info)),
                    ),
                    false,
                )
            }
            Some(WaitingReason::SelectInstrument) => (
                WidgetStatusState::Waiting(
                    NoticeSpec::new(LocalizedText::literal(strip_html_tags(
                        &lang.text("widget.candlestick.select_instrument_prompt"),
                    )))
                    .with_icon(Some(IconName::Activity))
                    .with_action(LocalizedText::key("widget.candlestick.select_instrument")),
                ),
                false,
            ),
            Some(WaitingReason::Connecting | WaitingReason::Loading | WaitingReason::NoData)
            | None => (WidgetStatusState::Ready, true),
        }
    }

    fn sync_surface_status(
        &self,
        tab: &mut InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let (status, has_content) = self.surface_state(&ctx.host.language);
        tab.status = status.clone();
        tab.has_content = has_content;
        ctx.set_status(status, has_content);
    }

    fn clear_toolbar_children(&mut self, ctx: &mut WidgetContext<'_>) {
        self.top_toolbar_dom
            .set_surface_visible(ctx.ui.window, false);
        ctx.ui.clear_children(self.top_right);
        ctx.ui.clear_children(self.bottom_left);
        ctx.ui.clear_children(self.bottom_right);
        self.goto_btn = None;
        self.latest_btn = None;
        self.style_select_node = None;
        self.last_go_to_latest_shown = false;
    }

    fn sync_style_select_meta(
        &self,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let Some(node) = self.style_select_node else {
            return;
        };
        if !ctx.ui.window.is_alive(node) {
            return;
        }
        let lang = &ctx.host.language;
        let title = lang.text("widget.candlestick.chart_style");
        let label = lang.text(tab.config.chart_style.label_key());
        ctx.ui
            .window
            .set_tooltip(node, Some(format_smolstr!("{title}: {label}")));
        ctx.ui.window.set_a11y_label(node, title);
        ctx.ui.window.set_a11y_value(node, Some(label));
    }

    fn jump_to_timestamp(
        &mut self,
        target_ts: i64,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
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
                    .center_on_index(idx, self.store.len(), self.last_plot_w);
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
        tab: &mut InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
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
            self.active_listing_info = None;
            self.supports_candle_fusion = false;
            self.top_toolbar_dom.clear_ticker(ctx.ui.window);
            self.waiting_reason = Some(reason);
            self.last_error = None;
            self.stream_closed_reason = None;
            self.supported_timeframes = vec![tab.config.timeframe];
            self.supported_adjustments = vec![Adjustment::None];
            self.feed_status = FeedStatus::Disconnected;
            self.clear_chart_surface(ctx, false);
            self.clear_toolbar_children(ctx);
            self.sync_surface_status(tab, ctx);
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

        self.active_listing_info = Some(info.clone());
        self.price_decimals = (info.price_decimals() as usize).min(8);
        self.quantity_decimals = (info.qty_decimals() as usize).min(8);
        self.top_toolbar_dom
            .configure_listing(info, &ctx.host.language, &ctx.ui.theme);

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
            self.tabs_dirty = true;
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
            self.sync_surface_status(tab, ctx);
            self.render_panes(tab, ctx, DirtyPanes::ALL, true, true);
            self.update_crosshair_and_legends(tab, ctx, true);
        } else {
            self.feed_status = FeedStatus::Reconnecting { attempt: 1, max: 3 };
            self.waiting_reason = Some(WaitingReason::Connecting);
            self.sync_surface_status(tab, ctx);
            self.clear_chart_surface(ctx, true);
        }

        let supports_toolbar = supports_toolbar_ticker(info.capabilities);
        self.supports_candle_fusion = supports_live_ticker_fusion(
            selection.listing.route.venue,
            info.capabilities,
            tab.config.adjustment,
        );
        if !supports_toolbar {
            self.top_toolbar_dom.clear_ticker(ctx.ui.window);
        }
        self.rebuild_top_toolbar(tab, ctx);
        self.rebuild_bottom_toolbar(tab, ctx);
        self.rebuild_status_overlay(ctx);
        self.start_live_feed(
            source,
            selection,
            tab.config.timeframe,
            tab.config.adjustment,
            supports_toolbar,
        );
    }

    fn set_route_unavailable(
        &mut self,
        tab: &mut InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.close_all_popups(ctx);
        self.release_active_drag(ctx);
        self.hover_state = None;
        self.last_legend_index = None;
        self.store.clear();
        self.indicators.clear();
        self.history_exhausted = false;
        self.oldest_requested_before = None;
        self.pending_anchor_target = None;
        self.active_listing_info = None;
        self.supports_candle_fusion = false;
        self.top_toolbar_dom.clear_ticker(ctx.ui.window);
        self.waiting_reason = Some(WaitingReason::RouteNotLoaded);
        self.last_error = None;
        self.stream_closed_reason = None;
        self.feed_status = FeedStatus::Disconnected;
        self.supported_timeframes = vec![tab.config.timeframe];
        self.supported_adjustments = vec![Adjustment::None];
        self.clear_chart_surface(ctx, false);
        self.clear_toolbar_children(ctx);
        self.sync_surface_status(tab, ctx);
    }

    fn reconcile_catalog_change(
        &mut self,
        tab: &mut InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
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
                    self.sync_surface_status(tab, ctx);
                }
            }
            (None, None) => {
                if self.waiting_reason != Some(WaitingReason::MarketNotLoaded) {
                    self.waiting_reason = Some(WaitingReason::MarketNotLoaded);
                    self.sync_surface_status(tab, ctx);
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
            (Some(_), None) => {
                if self.waiting_reason != Some(WaitingReason::RouteNotLoaded) {
                    self.stop_network();
                    self.set_route_unavailable(tab, ctx);
                }
            }
        }
    }

    fn restart_for_config_change(
        &mut self,
        tab: &mut InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.stop_network();
        self.store.clear();
        self.live_anim.clear();
        self.main_base_cache = None;
        self.has_candles.set(false);
        self.indicators.clear();
        self.viewport.jump_to_latest(0, self.last_plot_w);
        self.viewport.reset_all_y();
        self.hover_state = None;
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
                        res = ticker_source.subscribe_ticker(ticker_listing.clone()) => res,
                    };
                    let mut fetch_fut = ticker_source.ticker(ticker_listing);
                    let mut fetch_pending = true;
                    let mut received_ws_ticker = false;
                    let mut highest_monotonic: Option<i64> = None;

                    let Ok(mut ticker_stream) = sub_res else {
                        let fetch_res = tokio::select! {
                            biased;
                            () = cancel.cancelled() => return,
                            res = fetch_fut => res,
                        };
                        if let Ok(ticker) = fetch_res {
                            let _ = ticker_sender.try_send_event(FeedEvent::LiveTicker {
                                ticker: Box::new(ticker),
                                from_stream: false,
                            });
                        }
                        return;
                    };

                    loop {
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => break,
                            item = ticker_stream.recv() => {
                                match item {
                                    Some(StreamEvent::Item(ticker)) => {
                                        received_ws_ticker = true;
                                        fetch_pending = false;
                                        if accept_monotonic(
                                            &mut highest_monotonic,
                                            ticker.monotonic_id,
                                        ) {
                                            let _ = ticker_sender.try_send_event(
                                                FeedEvent::LiveTicker {
                                                    ticker: Box::new(ticker),
                                                    from_stream: true,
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
                            fetch_res = &mut fetch_fut, if fetch_pending => {
                                fetch_pending = false;
                                if let Ok(ticker) = fetch_res
                                    && !received_ws_ticker
                                    && accept_monotonic(
                                        &mut highest_monotonic,
                                        ticker.monotonic_id,
                                    )
                                {
                                    let _ = ticker_sender.try_send_event(FeedEvent::LiveTicker {
                                        ticker: Box::new(ticker),
                                        from_stream: false,
                                    });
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
        let has_live_countdown = self
            .current_countdown_remaining_secs(timeframe)
            .is_some_and(|remaining_s| remaining_s > 0);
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

    fn current_countdown_remaining_secs(&self, timeframe: TimeFrame) -> Option<i64> {
        if self.store.historical_anchor().is_some() {
            return None;
        }
        let last_ts = self.store.latest_timestamp()?;
        Some(close_countdown_remaining_secs(last_ts, timeframe))
    }

    fn current_countdown(&self, timeframe: TimeFrame) -> Option<SmolStr> {
        self.current_countdown_remaining_secs(timeframe)
            .map(format_countdown_secs)
    }

    fn maybe_prefetch_older_history(
        &mut self,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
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
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        ctx.ui.clear_children(self.top_right);
        let lang = &ctx.host.language;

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
                .tone(SelectTone::Ghost)
                .fit_content(true)
                .popup_min_width(px(148.0))
                .max_popup_height(px(180.0))
                .popup_side(PopupSide::Bottom)
                .popup_align(PopupAlign::End)
                .mount_with(&mut ctx.ui, self.top_right, move |idx| {
                    if let Some(&adj) = adj_list.get(idx) {
                        adj_act.borrow_mut().push(UiAction::SelectAdjustment(adj));
                    }
                });
        }

        let tf_options: Vec<SelectOption> = self
            .supported_timeframes
            .iter()
            .map(|&tf| SelectOption::new(tf.label(), timeframe_label(tf, lang)))
            .collect();
        let tf_selected = self
            .supported_timeframes
            .iter()
            .position(|&tf| tf == tab.config.timeframe);
        let tf_list = self.supported_timeframes.clone();
        let tf_act = Rc::clone(&self.actions);
        let tf_label = timeframe_label(tab.config.timeframe, lang);
        let tf_btn = Select::new(tf_options, tf_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Ghost)
            .fit_content(true)
            .popup_min_width(px(100.0))
            .max_popup_height(px(260.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .mount_with(&mut ctx.ui, self.top_right, move |idx| {
                if let Some(&tf) = tf_list.get(idx) {
                    tf_act.borrow_mut().push(UiAction::SelectTimeframe(tf));
                }
            });
        ctx.ui.set_a11y(
            tf_btn.root(),
            accesskit::Role::ComboBox,
            lang.text("widget.candlestick.timeframe"),
            Some(tf_label),
        );

        let style_options: Vec<SelectOption> = ChartStyle::ALL
            .iter()
            .map(|&st| {
                let lbl = lang.text(st.label_key());
                SelectOption::new(lbl.clone(), lbl).icon(st.icon())
            })
            .collect();
        let style_selected = ChartStyle::ALL
            .iter()
            .position(|&st| st == tab.config.chart_style);
        let style_act = Rc::clone(&self.actions);
        let style_title = lang.text("widget.candlestick.chart_style");
        let style_label = lang.text(tab.config.chart_style.label_key());
        let style_tip = format_smolstr!("{style_title}: {style_label}");
        let style_btn = Select::new(style_options, style_selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Ghost)
            .fit_content(true)
            .icon_only_trigger(true)
            .tooltip(style_tip)
            .popup_min_width(px(156.0))
            .max_popup_height(px(220.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .mount_with(&mut ctx.ui, self.top_right, move |idx| {
                if let Some(&st) = ChartStyle::ALL.get(idx) {
                    style_act.borrow_mut().push(UiAction::SelectChartStyle(st));
                }
            });
        let style_node = style_btn.root();
        ctx.ui.set_a11y(
            style_node,
            accesskit::Role::ComboBox,
            style_title,
            Some(style_label),
        );
        self.style_select_node = Some(style_node);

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
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Sliders)
            .mount_with(&mut ctx.ui, self.top_right, move || {
                ind_act.borrow_mut().push(UiAction::OpenIndicatorModal);
            });
        ctx.ui.set_a11y(
            ind_btn.root(),
            accesskit::Role::Button,
            lang.text("widget.candlestick.indicators"),
            Some(format_smolstr!("{active_count}")),
        );

        self.top_toolbar_dom
            .set_surface_visible(ctx.ui.window, true);
        self.top_toolbar_dom
            .sync_status(ctx.ui.window, &ctx.ui.theme, self.feed_status);
        self.top_toolbar_dom
            .sync_ticker(ctx.ui.window, &ctx.ui.theme);
    }

    fn rebuild_bottom_toolbar(
        &mut self,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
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
            Button::new(timeframe_label(tf, lang))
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
        let goto_btn = Self::goto_icon_button(lang, self.goto_popover.is_some()).mount_with(
            &mut ctx.ui,
            self.bottom_left,
            move || {
                goto_act.borrow_mut().push(UiAction::ToggleGoToPopover);
            },
        );
        self.goto_btn = Some(goto_btn);

        let show_latest = !self.is_surface_hidden() && self.should_show_go_to_latest();
        self.last_go_to_latest_shown = show_latest;
        let latest_act = Rc::clone(&self.actions);
        let latest_btn = Self::latest_icon_button(lang, show_latest).mount_with_nodes(
            &mut ctx.ui,
            self.bottom_left,
            move || {
                latest_act.borrow_mut().push(UiAction::GoToLatest);
            },
        );
        if !show_latest {
            let _ = ctx
                .ui
                .window
                .set_layout_style(latest_btn.button, LayoutStyle::default().display_none());
        }
        self.latest_btn = Some(latest_btn);

        self.last_custom_x_shown = self.viewport.has_custom_x();
        if self.last_custom_x_shown {
            let rx_act = Rc::clone(&self.actions);
            Button::new(lang.text("widget.candlestick.axis_reset_x"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx.ui, self.bottom_right, move || {
                    rx_act.borrow_mut().push(UiAction::ResetXAxis);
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
            scale_btn.root(),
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
            tz_btn.root(),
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
                    .with_background(blend_over(p.glass_floating, p.canvas))
                    .with_border(px(1.0), p.danger.with_opacity(0.45))
                    .with_radius(ctx.ui.theme.radius.base),
            );
            ctx.ui.mount_text(
                self.chart_status_overlay,
                msg,
                TextRole::Meta,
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

        let (title, show_retry) = if let Some(err) = &self.last_error {
            (localize_market_error(err, lang), true)
        } else if self.stream_closed_reason.is_some() {
            (lang.text("error.candlestick.stream_closed"), true)
        } else {
            match self.waiting_reason {
                Some(WaitingReason::Connecting) => (lang.text("common.connecting"), false),
                Some(WaitingReason::Loading) => (lang.text("common.loading"), false),
                Some(
                    WaitingReason::NoData
                    | WaitingReason::MarketNotLoaded
                    | WaitingReason::SelectInstrument
                    | WaitingReason::RouteNotLoaded,
                )
                | None => (lang.text("common.no_data"), false),
            }
        };

        let mut ts = ctx.ui.theme.text_style(TextRole::Body, p.text_secondary);
        ts.wrap = TextWrap::Word;
        ctx.ui
            .mount_text_styled(self.chart_status_overlay, title, ts, LayoutStyle::default());
        if show_retry {
            let retry_act = Rc::clone(&self.actions);
            Button::new(lang.text("common.retry"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(&mut ctx.ui, self.chart_status_overlay, move || {
                    retry_act.borrow_mut().push(UiAction::Retry);
                });
        }
    }

    fn clear_chart_surface(&mut self, ctx: &mut WidgetContext<'_>, keep_empty_frame: bool) {
        self.has_candles.set(false);
        self.live_anim.clear();
        self.main_base_cache = None;
        self.overlay.hide_all(ctx.ui.window, keep_empty_frame);
        self.last_layout = PaneLayout::default();
        self.last_transforms = [None; MAX_PANES];
        self.last_legend_index = None;
        self.last_lod_active = false;
        self.last_rendered_bars = 0;
    }

    fn render_panes(
        &mut self,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
        dirty: DirtyPanes,
        rebuild_x_ticks: bool,
        relayout_panes: bool,
    ) {
        self.render_panes_with_visual(tab, ctx, dirty, rebuild_x_ticks, relayout_panes, None);
    }

    fn render_panes_with_visual(
        &mut self,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
        dirty: DirtyPanes,
        rebuild_x_ticks: bool,
        relayout_panes: bool,
        pre_sampled: Option<LiveBarVisual>,
    ) {
        if self.store.is_empty() {
            self.clear_chart_surface(ctx, !self.is_surface_hidden());
            return;
        }
        self.has_candles.set(true);
        let plot_w = self.last_plot_w;
        let stack_h = self.last_stack_h;
        let offset = resolve_utc_offset(tab.config.time_zone);

        let live_visual = if dirty.contains(PaneId::Main) {
            if let Some(v) = pre_sampled {
                Some(v)
            } else if self.store.historical_anchor().is_none() {
                let now_s = ctx.ui.window.clock_s();
                let reduce_motion =
                    ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
                self.store
                    .latest_point()
                    .map(|last| self.live_anim.sample(last, now_s, reduce_motion))
            } else {
                None
            }
        } else {
            None
        };

        let mut output: MultiPaneSceneOutput = build_chart_panes_scene(
            &mut self.store,
            &self.indicators,
            &tab.config,
            &self.viewport,
            plot_w,
            stack_h,
            self.price_decimals,
            offset,
            &ctx.ui.theme,
            dirty,
            rebuild_x_ticks,
            live_visual,
            &mut self.scratch,
        );

        let layout_changed = relayout_panes || output.layout != self.last_layout;
        if layout_changed {
            self.overlay
                .sync_pane_layout(ctx.ui.window, &output.layout, &self.viewport, true);
        } else {
            self.overlay
                .sync_auto_y_buttons(ctx.ui.window, &output.layout, &self.viewport, true);
        }

        let cd = self.current_countdown(tab.config.timeframe);
        for slot in 0..output.layout.count {
            if let Some(pane_scene) = output.pane_scenes[slot].take() {
                let pane = pane_scene.pane;
                let pane_h = output.layout.panes[slot].height;
                self.last_transforms[pane.index()] = Some(pane_scene.transform);
                self.overlay.sync_pane_scene(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    slot,
                    pane_scene,
                    pane_h,
                    if pane.is_main() { cd.as_deref() } else { None },
                );
            }
        }

        if let Some(x_ticks) = &output.x_ticks {
            self.overlay.sync_x_ticks(ctx.ui.window, x_ticks, plot_w);
        }

        if output.rebuilt_panes > 0 {
            self.base_chart_builds = self.base_chart_builds.wrapping_add(1);
            self.pane_chart_builds = self
                .pane_chart_builds
                .wrapping_add(output.rebuilt_panes as u64);
            BASE_CHART_BUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
            PANE_CHART_BUILD_COUNTER
                .with(|c| c.set(c.get().wrapping_add(output.rebuilt_panes as u64)));
        }

        if let Some(cache) = output.main_base_cache {
            self.main_base_cache = Some(cache);
        }
        self.last_layout = output.layout;
        self.last_visible_start = output.visible_start;
        self.last_lod_active = output.lod_active;
        if dirty.contains(PaneId::Main) {
            self.last_rendered_bars = output.rendered_bars;
        }
    }

    fn update_crosshair_and_legends(
        &mut self,
        tab: &InstrumentTabSlot<CandlestickTabConfig, CandlestickWarm>,
        ctx: &mut WidgetContext<'_>,
        force_legend: bool,
    ) {
        if self.store.is_empty() || self.last_layout.count == 0 {
            self.overlay
                .sync_crosshair(ctx.ui.window, None, &self.last_layout, self.last_plot_w);
            return;
        }

        let plot_w = self.last_plot_w;
        let crosshair = if self.drag_state.is_some() {
            None
        } else {
            self.hover_state.and_then(|(slot, local)| {
                let rect = self.last_layout.active_panes().get(slot)?;
                let tr = self.last_transforms[rect.pane.index()]?;
                let offset = resolve_utc_offset(tab.config.time_zone);
                evaluate_crosshair(
                    slot,
                    rect.pane,
                    local,
                    plot_w,
                    rect.height,
                    &self.store,
                    &self.viewport,
                    &tr,
                    tab.config.timeframe,
                    offset,
                    self.price_decimals,
                )
            })
        };

        self.overlay
            .sync_crosshair(ctx.ui.window, crosshair.as_ref(), &self.last_layout, plot_w);

        let target_idx = crosshair
            .as_ref()
            .and_then(|c| c.snapped_index)
            .or_else(|| self.store.len().checked_sub(1));

        if force_legend || target_idx != self.last_legend_index {
            self.last_legend_index = target_idx;
            self.overlay.sync_legends(
                ctx.ui.window,
                &ctx.ui.theme,
                &self.store,
                &self.indicators,
                &tab.config,
                &self.last_layout,
                target_idx,
                self.price_decimals,
            );
        }
    }

    fn to_pane_plot_local(
        &self,
        ctx: &WidgetContext<'_>,
        slot: usize,
        pos: LogicalPoint,
    ) -> Option<LogicalPoint> {
        let geom = ctx
            .ui
            .window
            .node_geometry(self.overlay.pane_plot_node(slot))?;
        let origin = geom.world_rect.origin;
        Some(LogicalPoint::new(
            px(pos.x.value() - origin.x.value()),
            px(pos.y.value() - origin.y.value()),
        ))
    }
}

fn modal_action_indicator(action: &IndicatorModalAction) -> Option<IndicatorKind> {
    match action {
        IndicatorModalAction::SetEnabled(k, _)
        | IndicatorModalAction::SetLinePeriod { kind: k, .. }
        | IndicatorModalAction::SetLineColor { kind: k, .. }
        | IndicatorModalAction::AddLine(k)
        | IndicatorModalAction::RemoveLine { kind: k, .. }
        | IndicatorModalAction::ResetDefaults(k) => Some(*k),
        IndicatorModalAction::SetMacdShort { .. }
        | IndicatorModalAction::SetMacdLong { .. }
        | IndicatorModalAction::SetMacdSignal { .. }
        | IndicatorModalAction::SetMacdDif(_)
        | IndicatorModalAction::SetMacdDea(_) => Some(IndicatorKind::Macd),
        IndicatorModalAction::SetKdjPeriod { .. }
        | IndicatorModalAction::SetKdjSmoothing1 { .. }
        | IndicatorModalAction::SetKdjSmoothing2 { .. }
        | IndicatorModalAction::SetKdjK(_)
        | IndicatorModalAction::SetKdjD(_)
        | IndicatorModalAction::SetKdjJ(_) => Some(IndicatorKind::Kdj),
        IndicatorModalAction::SearchChanged(_)
        | IndicatorModalAction::SelectKind(_)
        | IndicatorModalAction::PeriodInvalid(_)
        | IndicatorModalAction::Dismiss => None,
    }
}

fn wire_pane_plot_events(
    ctx: &mut UiContext<'_>,
    slot: usize,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<UiAction>>>,
    has_candles: Rc<Cell<bool>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent, win: &mut ui::app::Window| match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(UiAction::PanePlotPointerMove { slot, position });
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
                    .push(UiAction::PanePlotPointerDown { slot, position });
                Propagation::Stop
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } => {
                actions
                    .borrow_mut()
                    .push(UiAction::PanePlotPointerUp { slot });
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                actions
                    .borrow_mut()
                    .push(UiAction::PanePlotPointerLeave { slot });
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                let mut q = actions.borrow_mut();
                q.push(UiAction::PanePlotPointerUp { slot });
                q.push(UiAction::PanePlotPointerLeave { slot });
                Propagation::Continue
            }
            RoutedEvent::Scroll {
                position,
                delta_x,
                delta_y,
                ..
            } if delta_x != 0.0 || delta_y != 0.0 => {
                actions.borrow_mut().push(UiAction::PanePlotWheel {
                    slot,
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

fn wire_pane_yaxis_events(
    ctx: &mut UiContext<'_>,
    slot: usize,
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
                actions.borrow_mut().push(UiAction::PaneYAxisPointerDown {
                    slot,
                    position,
                    click_count,
                });
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(UiAction::PaneYAxisPointerMove { slot, position });
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::PointerCancel => {
                actions
                    .borrow_mut()
                    .push(UiAction::PaneYAxisPointerUp { slot });
                Propagation::Continue
            }
            RoutedEvent::Scroll { delta_y, .. } if delta_y != 0.0 => {
                actions
                    .borrow_mut()
                    .push(UiAction::PaneYAxisWheel { slot, delta_y });
                Propagation::Stop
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
