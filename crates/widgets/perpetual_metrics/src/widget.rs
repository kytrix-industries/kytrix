use std::{any::Any, cell::Cell, marker::PhantomData, sync::Arc};

use market_model::{
    instrument::InstrumentSelection,
    market::StatisticsTimeFrame,
    ports::{CatalogReader, MarketDataSource},
    venue::{VenueId, VenueMask, VenueRoute, venues_supporting},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::mpsc;
use ui::{
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize},
    style::Cursor,
    tree::NodeId,
};
use widget::{
    async_bridge::{StreamScope, WidgetChannel},
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{
        InstrumentCapabilitySpec, InstrumentKindFilter, InstrumentRole, WidgetCategory,
        WidgetDescriptor,
    },
    follow::FollowOutcome,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabSlot, InstrumentTabs, InstrumentTabsConfig,
        InstrumentTabsOptions, InstrumentTabsWarm,
    },
    persistence::{TabId, WidgetConfigSchemaVersion},
    services::WidgetHost,
    status::{
        ACTION_SELECT_INSTRUMENT, FailureSpec, LocalizedText, NoticeSpec, WidgetStatusState,
        venue_waiting_notice,
    },
    tab_strip::PaneTabStrip,
};

use crate::{
    config::{
        OpenInterestUnit, PerpetualMetricsTabConfig, RatioViewMode, StatisticsViewMode, TIMEFRAMES,
        TakerVolumeViewMode,
    },
    metrics::common::{
        BaseSceneInput, BuiltBaseScene, HoverEvalInput, MetricMode, SceneScratch, build_base_scene,
        evaluate_hover, make_plot_rect,
    },
    model::{AlignedPriceSeries, ListingMeta, MetricKind, PerpetualMetricsWarm, StatisticsStore},
    sync::{
        PollCommand, PollEvent, PollParams, StatisticsError, resolve_listing_meta,
        run_statistics_poller,
    },
    view::{StatsView, StatusOverlayKind, ViewAction},
    viewport::{StatsViewport, VisibleRange},
};

thread_local! {
    static BASE_SCENE_BUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
    static HOVER_UPDATE_COUNTER: Cell<u64> = const { Cell::new(0) };
}

pub fn base_scene_builds_total() -> u64 {
    BASE_SCENE_BUILD_COUNTER.with(Cell::get)
}

pub fn toolbar_rebuilds_total() -> u64 {
    crate::view::TOOLBAR_REBUILD_COUNTER.with(Cell::get)
}

pub fn hover_updates_total() -> u64 {
    HOVER_UPDATE_COUNTER.with(Cell::get)
}

pub trait PerpetualMetric: Sized + 'static {
    type Mode: StatisticsViewMode;
    const ID: WidgetId;
    const DISPLAY_NAME_KEY: &'static str;
    const DESCRIPTION_KEY: &'static str;
    const ICON: IconName;
    const METRIC: MetricKind;
    fn to_metric_mode(mode: Self::Mode) -> MetricMode;
}

pub struct OpenInterestMetric;

impl PerpetualMetric for OpenInterestMetric {
    type Mode = OpenInterestUnit;
    const ID: WidgetId = WidgetId::new_static("kytrix.open_interest");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.open_interest";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.open_interest";
    const ICON: IconName = IconName::Activity;
    const METRIC: MetricKind = MetricKind::OpenInterest;
    fn to_metric_mode(mode: Self::Mode) -> MetricMode {
        MetricMode::OpenInterest(mode)
    }
}

pub struct TopTraderAccountRatioMetric;

impl PerpetualMetric for TopTraderAccountRatioMetric {
    type Mode = RatioViewMode;
    const ID: WidgetId = WidgetId::new_static("kytrix.top_trader_account_ratio");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.top_trader_account_ratio";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.top_trader_account_ratio";
    const ICON: IconName = IconName::Layers;
    const METRIC: MetricKind = MetricKind::TopTraderAccountRatio;
    fn to_metric_mode(mode: Self::Mode) -> MetricMode {
        MetricMode::Ratio(mode)
    }
}

pub struct TopTraderPositionRatioMetric;

impl PerpetualMetric for TopTraderPositionRatioMetric {
    type Mode = RatioViewMode;
    const ID: WidgetId = WidgetId::new_static("kytrix.top_trader_position_ratio");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.top_trader_position_ratio";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.top_trader_position_ratio";
    const ICON: IconName = IconName::Sliders;
    const METRIC: MetricKind = MetricKind::TopTraderPositionRatio;
    fn to_metric_mode(mode: Self::Mode) -> MetricMode {
        MetricMode::Ratio(mode)
    }
}

pub struct LongShortAccountRatioMetric;

impl PerpetualMetric for LongShortAccountRatioMetric {
    type Mode = RatioViewMode;
    const ID: WidgetId = WidgetId::new_static("kytrix.long_short_account_ratio");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.long_short_account_ratio";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.long_short_account_ratio";
    const ICON: IconName = IconName::Compass;
    const METRIC: MetricKind = MetricKind::LongShortAccountRatio;
    fn to_metric_mode(mode: Self::Mode) -> MetricMode {
        MetricMode::Ratio(mode)
    }
}

pub struct TakerVolumeMetric;

impl PerpetualMetric for TakerVolumeMetric {
    type Mode = TakerVolumeViewMode;
    const ID: WidgetId = WidgetId::new_static("kytrix.taker_volume");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.taker_volume";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.taker_volume";
    const ICON: IconName = IconName::Flame;
    const METRIC: MetricKind = MetricKind::TakerVolume;
    fn to_metric_mode(mode: Self::Mode) -> MetricMode {
        MetricMode::TakerVolume(mode)
    }
}

pub type OpenInterestWidget = PerpetualMetricsWidget<OpenInterestMetric>;
pub type TopTraderAccountRatioWidget = PerpetualMetricsWidget<TopTraderAccountRatioMetric>;
pub type TopTraderPositionRatioWidget = PerpetualMetricsWidget<TopTraderPositionRatioMetric>;
pub type LongShortAccountRatioWidget = PerpetualMetricsWidget<LongShortAccountRatioMetric>;
pub type TakerVolumeWidget = PerpetualMetricsWidget<TakerVolumeMetric>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirtyFlags(u8);

impl DirtyFlags {
    const NONE: Self = Self(0);
    const BASE_SCENE: Self = Self(1 << 0);
    const HOVER_ONLY: Self = Self(1 << 1);
    const TOOLBAR: Self = Self(1 << 2);
    const STATUS_OVERLAY: Self = Self(1 << 3);

    const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WaitingKind {
    SelectInstrument,
    MarketUnloaded { venue: VenueId },
    Connecting,
    Loading,
    NoData,
}

#[derive(Clone, Copy, Debug)]
enum DragState {
    Pan {
        start_screen_x: f32,
        start_right_offset: f64,
    },
    XAxisZoom {
        start_screen_x: f32,
        start_visible_bars: f64,
    },
}

struct PerpetualMetricsBody<M: PerpetualMetric> {
    view: StatsView<M>,
    channel: WidgetChannel<PollEvent>,
    streams: StreamScope<()>,
    poll_commands: Option<mpsc::Sender<PollCommand>>,
    active_meta: Option<ListingMeta>,
    store: Option<Arc<StatisticsStore>>,
    prices: Option<Arc<AlignedPriceSeries>>,
    viewport: StatsViewport,
    scratch: SceneScratch,
    last_base_scene: Option<BuiltBaseScene>,
    base_scene_builds: u64,
    hover_updates: u64,
    hover_local: Option<(f32, f32)>,
    drag_state: Option<DragState>,
    refresh_in_flight: bool,
    countdown_secs: Option<u64>,
    waiting_kind: Option<WaitingKind>,
    last_error: Option<StatisticsError>,
    seen_catalog_gen: u64,
    seen_venue_tracker_gen: u64,
    last_time_zone: UtcOffset,
    last_pane_width: f32,
    last_plot_size: LogicalSize,
    sanitized_dirty: Cell<bool>,
    pending_config_dirty: bool,
    tabs_dirty: bool,
    actions_scratch: Vec<ViewAction>,
    _metric: PhantomData<fn() -> M>,
}

pub struct PerpetualMetricsWidget<M: PerpetualMetric> {
    header_slot: NodeId,
    body_slot: NodeId,
    tabs: InstrumentTabs<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
    body: PerpetualMetricsBody<M>,
}

impl<M: PerpetualMetric> PerpetualMetricsWidget<M> {
    pub const fn tabs(
        &self,
    ) -> &InstrumentTabs<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm> {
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

    pub const fn base_scene_builds(&self) -> u64 {
        self.body.base_scene_builds
    }

    pub const fn toolbar_rebuilds(&self) -> u64 {
        self.body.view.toolbar_rebuilds()
    }

    pub const fn hover_updates(&self) -> u64 {
        self.body.hover_updates
    }

    pub const fn top_toolbar_node(&self) -> NodeId {
        self.body.view.top_toolbar_node()
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.body.view.base_chart_node()
    }

    pub const fn hover_chart_node(&self) -> NodeId {
        self.body.view.hover_chart_node()
    }

    pub const fn jump_latest_node(&self) -> NodeId {
        self.body.view.jump_latest_node()
    }

    pub const fn countdown_box_node(&self) -> NodeId {
        self.body.view.countdown_box_node()
    }

    pub const fn left_axis_col_node(&self) -> NodeId {
        self.body.view.left_axis_col_node()
    }

    pub const fn viewport(&self) -> StatsViewport {
        self.body.viewport
    }

    pub fn visible_range(&self) -> VisibleRange {
        if let Some(base) = &self.body.last_base_scene {
            return base.visible;
        }
        let Some(store) = &self.body.store else {
            return VisibleRange { start: 0, end: 0 };
        };
        let plot = make_plot_rect(
            self.body.last_plot_size.width.value(),
            self.body.last_plot_size.height.value(),
        );
        self.body
            .viewport
            .x_projection(store.len(), plot.x, plot.width)
            .visible_range(store.len())
    }

    pub fn has_price_overlay_data(&self) -> bool {
        self.body
            .prices
            .as_ref()
            .is_some_and(|p| p.closes.iter().any(|v| v.is_finite()))
    }

    pub fn effective_mode(&self) -> M::Mode {
        let requested = self
            .tabs
            .active_tab()
            .map(|t| t.config.mode)
            .unwrap_or_default();
        self.body.effective_mode(requested)
    }
}

impl<M: PerpetualMetric> Widget for PerpetualMetricsWidget<M> {
    type Config = InstrumentTabsConfig<PerpetualMetricsTabConfig<M::Mode>>;
    type Warm = InstrumentTabsWarm<PerpetualMetricsWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        M::ID,
        M::DISPLAY_NAME_KEY,
        WidgetCategory::Derivatives,
        M::ICON,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description(M::DESCRIPTION_KEY)
    .with_instrument_role(InstrumentRole::Follow(
        InstrumentCapabilitySpec::new(M::METRIC.capability())
            .with_kind_filter(InstrumentKindFilter::PerpetualOnly),
    ))
    .with_min_size(280.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = PerpetualMetricsBody::mount_view(init.body_slot, ctx);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(M::METRIC.capability())
                .with_kind_filter(InstrumentKindFilter::PerpetualOnly),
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

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_surface_action(action_id, &mut self.body, ctx);
    }

    fn referenced_venues(&self) -> VenueMask {
        self.tabs.referenced_venues()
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

impl<M: PerpetualMetric> PerpetualMetricsBody<M> {
    fn mount_view(body_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let view = StatsView::mount(body_slot, ctx);
        let pane_w = view.measure_pane_width(ctx.ui.window);
        let est_plot = view.estimate_plot_size(ctx.ui.window);
        Self {
            view,
            channel: WidgetChannel::new(64, ctx.host.dispatcher.clone()),
            streams: StreamScope::new(ctx.host.runtime.clone()),
            poll_commands: None,
            active_meta: None,
            store: None,
            prices: None,
            viewport: StatsViewport::default(),
            scratch: SceneScratch::default(),
            last_base_scene: None,
            base_scene_builds: 0,
            hover_updates: 0,
            hover_local: None,
            drag_state: None,
            refresh_in_flight: false,
            countdown_secs: None,
            waiting_kind: None,
            last_error: None,
            seen_catalog_gen: combined_catalog_gen(ctx),
            seen_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            last_pane_width: pane_w,
            last_plot_size: est_plot,
            sanitized_dirty: Cell::new(false),
            pending_config_dirty: false,
            tabs_dirty: false,
            actions_scratch: Vec::with_capacity(16),
            _metric: PhantomData,
        }
    }

    fn store_len(&self) -> usize {
        self.store.as_ref().map_or(0, |s| s.len())
    }

    fn has_chart_data(&self) -> bool {
        self.store.as_ref().is_some_and(|s| !s.is_empty())
    }

    fn has_notional(&self) -> bool {
        match self.store.as_deref() {
            Some(StatisticsStore::OpenInterest(oi)) => oi.has_notional,
            _ => true,
        }
    }

    fn effective_mode(&self, requested: M::Mode) -> M::Mode {
        if M::METRIC == MetricKind::OpenInterest && !self.has_notional() {
            M::Mode::from_index(0).unwrap_or_default()
        } else {
            requested
        }
    }

    fn is_status_overlay_visible(&self) -> bool {
        !matches!(self.status_overlay_kind(), StatusOverlayKind::Hidden)
    }

    fn status_overlay_kind(&self) -> StatusOverlayKind {
        if let Some(kind) = &self.waiting_kind {
            return match kind {
                WaitingKind::Connecting => StatusOverlayKind::Connecting,
                WaitingKind::Loading => StatusOverlayKind::Loading,
                WaitingKind::NoData => StatusOverlayKind::NoData,
                WaitingKind::SelectInstrument | WaitingKind::MarketUnloaded { .. } => {
                    StatusOverlayKind::Hidden
                }
            };
        }
        if let Some(err) = &self.last_error
            && !self.has_chart_data()
        {
            return StatusOverlayKind::Error(err.clone());
        }
        StatusOverlayKind::Hidden
    }

    fn release_active_drag(&mut self, ctx: &mut WidgetContext<'_>) {
        match self.drag_state.take() {
            Some(DragState::Pan { .. }) => {
                ctx.ui.window.release_pointer(self.view.plot_canvas_box());
            }
            Some(DragState::XAxisZoom { .. }) => {
                ctx.ui.window.release_pointer(self.view.x_axis_row());
            }
            None => {}
        }
    }

    fn spawn_poller(
        &mut self,
        market: Arc<dyn MarketDataSource>,
        catalog: Arc<dyn CatalogReader>,
        selection: InstrumentSelection,
        timeframe: StatisticsTimeFrame,
        meta: Option<ListingMeta>,
        show_price_overlay: bool,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        self.poll_commands = Some(cmd_tx);
        let sender = self.channel.sender();
        let params = PollParams {
            metric: M::METRIC,
            listing: selection.listing,
            timeframe,
            initial_meta: meta,
            show_price_overlay,
        };
        self.streams.start_or_replace((), move |_epoch, cancel| {
            run_statistics_poller(market, catalog, params, cmd_rx, cancel, sender)
        });
    }

    fn restart_for_timeframe(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.release_active_drag(ctx);
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        self.store = None;
        self.prices = None;
        self.last_base_scene = None;
        self.hover_local = None;
        self.refresh_in_flight = false;
        self.countdown_secs = None;
        self.waiting_kind = None;
        self.last_error = None;
        self.viewport.reset();

        let Some(selection) = tab.selection.clone() else {
            self.set_waiting(tab, WaitingKind::SelectInstrument, ctx);
            self.sync_toolbar_in_place(tab, ctx);
            self.view.sync_status_overlay(
                &mut ctx.ui,
                &ctx.host.language,
                &self.status_overlay_kind(),
                false,
            );
            self.view.clear_chart_surface(ctx.ui.window);
            return;
        };
        let (Some(market), Some(catalog)) = (
            ctx.host.service::<dyn MarketDataSource>(),
            ctx.host.service::<dyn CatalogReader>(),
        ) else {
            self.set_error(tab, StatisticsError::ServiceUnavailable, ctx);
            self.sync_toolbar_in_place(tab, ctx);
            self.view.sync_status_overlay(
                &mut ctx.ui,
                &ctx.host.language,
                &self.status_overlay_kind(),
                false,
            );
            self.view.clear_chart_surface(ctx.ui.window);
            return;
        };

        self.set_waiting(tab, WaitingKind::Loading, ctx);
        self.sync_toolbar_in_place(tab, ctx);
        self.view.sync_status_overlay(
            &mut ctx.ui,
            &ctx.host.language,
            &self.status_overlay_kind(),
            false,
        );
        self.view.clear_chart_surface(ctx.ui.window);
        let meta = self.active_meta.clone();
        self.spawn_poller(
            market,
            catalog,
            selection,
            tab.config.timeframe,
            meta,
            tab.config.show_price_overlay,
        );
    }

    fn trigger_manual_refresh(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(tx) = &self.poll_commands
            && tx.try_send(PollCommand::RefreshNow).is_ok()
        {
            self.refresh_in_flight = true;
            self.countdown_secs = None;
            self.sync_toolbar_in_place(tab, ctx);
            return;
        }
        self.activate_tab(tab, ctx);
    }

    fn set_waiting(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        kind: WaitingKind,
        ctx: &mut WidgetContext<'_>,
    ) {
        match &kind {
            WaitingKind::SelectInstrument => {
                let desc =
                    strip_html_tags(&ctx.text("widget.perpetual_metrics.select_instrument_prompt"));
                let notice = NoticeSpec::new(LocalizedText::key(
                    "widget.perpetual_metrics.select_instrument",
                ))
                .with_description(LocalizedText::literal(desc))
                .with_icon(Some(M::ICON))
                .with_primary_action(
                    ACTION_SELECT_INSTRUMENT,
                    LocalizedText::key("widget.perpetual_metrics.select_instrument"),
                );
                self.waiting_kind = Some(kind);
                self.last_error = None;
                tab.status = WidgetStatusState::Waiting(notice);
                tab.has_content = false;
                ctx.set_status(tab.status.clone(), false);
            }
            WaitingKind::MarketUnloaded { venue } => {
                let state = ctx.host.venue_state(*venue);
                let needs_creds = ctx.host.needs_credentials(*venue);
                let notice = venue_waiting_notice(
                    *venue,
                    &state,
                    needs_creds,
                    &ctx.host.language,
                    Some((
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.common.switch_instrument"),
                    )),
                );
                self.waiting_kind = Some(kind);
                self.last_error = None;
                tab.status = WidgetStatusState::Waiting(notice);
                tab.has_content = false;
                ctx.set_status(tab.status.clone(), false);
            }
            WaitingKind::Connecting | WaitingKind::Loading | WaitingKind::NoData => {
                self.waiting_kind = Some(kind);
                self.last_error = None;
                tab.status = WidgetStatusState::Ready;
                tab.has_content = true;
                ctx.set_status(WidgetStatusState::Ready, true);
            }
        }
    }

    fn set_error(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        error: StatisticsError,
        ctx: &mut WidgetContext<'_>,
    ) {
        let has_existing_data = self.has_chart_data();
        self.waiting_kind = None;
        if has_existing_data {
            let message = error.localized_message(&ctx.host.language);
            let failure =
                FailureSpec::new(error.code(), message).retry_enabled(error.is_retryable());
            self.last_error = Some(error);
            tab.status = WidgetStatusState::Failed(failure);
            tab.has_content = true;
            ctx.set_status(tab.status.clone(), true);
        } else {
            self.last_error = Some(error);
            tab.status = WidgetStatusState::Ready;
            tab.has_content = true;
            ctx.set_status(WidgetStatusState::Ready, true);
        }
    }

    fn sync_toolbar_in_place(
        &mut self,
        tab: &InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let has_selection = tab.selection.is_some();
        let eff_mode = self.effective_mode(tab.config.mode);
        let mode_disabled = !has_selection || !self.has_notional();
        self.view.sync_toolbar(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            has_selection,
            eff_mode.index(),
            mode_disabled,
            tab.config.timeframe,
            tab.config.show_price_overlay,
            self.refresh_in_flight,
            self.countdown_secs,
        );
    }

    fn flush_dirty(
        &mut self,
        tab: &InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        ctx: &mut WidgetContext<'_>,
        dirty: DirtyFlags,
    ) {
        if dirty.contains(DirtyFlags::TOOLBAR) {
            self.sync_toolbar_in_place(tab, ctx);
        }

        let overlay_kind = self.status_overlay_kind();
        let overlay_visible = !matches!(overlay_kind, StatusOverlayKind::Hidden);
        if dirty.contains(DirtyFlags::STATUS_OVERLAY) {
            self.view
                .sync_status_overlay(&mut ctx.ui, &ctx.host.language, &overlay_kind, false);
        }

        if overlay_visible || !self.has_chart_data() {
            if dirty.contains(DirtyFlags::STATUS_OVERLAY) || dirty.contains(DirtyFlags::BASE_SCENE)
            {
                self.last_base_scene = None;
                self.view.clear_chart_surface(ctx.ui.window);
            }
            return;
        }

        if dirty.contains(DirtyFlags::BASE_SCENE) {
            self.rebuild_base_scene(tab, ctx);
        } else if dirty.contains(DirtyFlags::HOVER_ONLY) {
            self.update_hover_only(tab, ctx);
        }
    }

    fn rebuild_base_scene(
        &mut self,
        tab: &InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let Some(store) = self.store.as_ref() else {
            self.last_base_scene = None;
            self.view.clear_chart_surface(ctx.ui.window);
            return;
        };
        if store.is_empty() {
            self.last_base_scene = None;
            self.view.clear_chart_surface(ctx.ui.window);
            return;
        }

        let plot_size = self
            .view
            .measure_plot_size(ctx.ui.window)
            .unwrap_or(self.last_plot_size);
        self.last_plot_size = plot_size;
        let canvas_w = plot_size.width.value();
        let canvas_h = plot_size.height.value();

        let eff_mode = self.effective_mode(tab.config.mode);
        let metric_mode = M::to_metric_mode(eff_mode);
        let built = build_base_scene(
            BaseSceneInput {
                metric: M::METRIC,
                mode: metric_mode,
                store: store.as_ref(),
                prices: self.prices.as_deref(),
                meta: self.active_meta.as_ref(),
                viewport: &self.viewport,
                show_price_overlay: tab.config.show_price_overlay,
                canvas_w,
                canvas_h,
                time_zone: self.last_time_zone,
                theme: &ctx.ui.theme,
                lang: &ctx.host.language,
            },
            &mut self.scratch,
        );
        self.base_scene_builds = self.base_scene_builds.wrapping_add(1);
        BASE_SCENE_BUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));

        let show_jump = !self.viewport.is_following_latest();
        self.view.sync_base_scene(
            ctx.ui.window,
            &ctx.ui.theme,
            &built,
            canvas_w,
            canvas_h,
            show_jump,
        );

        let hover_frame = self.hover_local.and_then(|(lx, ly)| {
            evaluate_hover(
                HoverEvalInput {
                    metric: M::METRIC,
                    mode: metric_mode,
                    store: store.as_ref(),
                    prices: self.prices.as_deref(),
                    meta: self.active_meta.as_ref(),
                    base: &built,
                    local_x: lx,
                    local_y: ly,
                    time_zone: self.last_time_zone,
                    theme: &ctx.ui.theme,
                    lang: &ctx.host.language,
                },
                &mut self.scratch,
            )
        });
        self.view.sync_hover_frame(
            ctx.ui.window,
            &ctx.ui.theme,
            hover_frame.as_ref(),
            Some(&built.rest_hud),
            canvas_w,
            canvas_h,
        );
        self.last_base_scene = Some(built);
    }

    fn update_hover_only(
        &mut self,
        tab: &InstrumentTabSlot<PerpetualMetricsTabConfig<M::Mode>, PerpetualMetricsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Some(base) = self.last_base_scene.as_ref() else {
            return;
        };
        let canvas_w = self.last_plot_size.width.value();
        let canvas_h = self.last_plot_size.height.value();
        let eff_mode = self.effective_mode(tab.config.mode);
        let metric_mode = M::to_metric_mode(eff_mode);
        let hover_frame = self.hover_local.and_then(|(lx, ly)| {
            evaluate_hover(
                HoverEvalInput {
                    metric: M::METRIC,
                    mode: metric_mode,
                    store: store.as_ref(),
                    prices: self.prices.as_deref(),
                    meta: self.active_meta.as_ref(),
                    base,
                    local_x: lx,
                    local_y: ly,
                    time_zone: self.last_time_zone,
                    theme: &ctx.ui.theme,
                    lang: &ctx.host.language,
                },
                &mut self.scratch,
            )
        });
        self.view.sync_hover_frame(
            ctx.ui.window,
            &ctx.ui.theme,
            hover_frame.as_ref(),
            Some(&base.rest_hud),
            canvas_w,
            canvas_h,
        );
        self.hover_updates = self.hover_updates.wrapping_add(1);
        HOVER_UPDATE_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
    }
}

impl<M: PerpetualMetric> InstrumentTabBehavior for PerpetualMetricsBody<M> {
    type TabConfig = PerpetualMetricsTabConfig<M::Mode>;
    type TabWarm = PerpetualMetricsWarm;

    fn default_new_tab_config(&self, ctx: &WidgetContext<'_>) -> Self::TabConfig {
        let mut cfg = ctx.default_widget_config::<Self::TabConfig>(&M::ID);
        cfg.normalize();
        cfg
    }

    fn tab_label(
        &self,
        tab: &InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        match &tab.selection {
            Some(sel) => {
                format_smolstr!("{} · {}", sel.listing.symbol, tab.config.timeframe.label())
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
        if !venues_supporting(capability.required_capability)
            .contains(&selection.listing.route.venue)
        {
            return false;
        }
        let static_supports = market_model::venue::venue_descriptor(selection.listing.route.venue)
            .scopes
            .iter()
            .any(|s| {
                s.scope == selection.listing.route.scope.as_str()
                    && s.capabilities.contains(capability.required_capability)
            });
        let Some(catalog) = ctx.host.service::<dyn CatalogReader>() else {
            return static_supports;
        };
        let snapshot = catalog.snapshot();
        let Some(scope) = snapshot.scope(&selection.listing.route) else {
            return static_supports;
        };
        if !scope.capabilities.contains(capability.required_capability) {
            return false;
        }
        match snapshot.get(&selection.listing) {
            Some(listing) => {
                capability.kind_filter.matches(listing.kind()) && !listing.status.is_terminal()
            }
            None => false,
        }
    }

    fn sanitize_tab_config(
        &self,
        _selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
        if config.normalize() {
            self.sanitized_dirty.set(true);
        }
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.release_active_drag(ctx);
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        self.view.clear_actions();
        self.active_meta = None;
        self.store = None;
        self.prices = None;
        self.last_base_scene = None;
        self.hover_local = None;
        self.refresh_in_flight = false;
        self.countdown_secs = None;
        self.waiting_kind = None;
        self.last_error = None;
        self.seen_catalog_gen = combined_catalog_gen(ctx);
        self.seen_venue_tracker_gen = ctx.host.venue_tracker_generation();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let mut config_changed = self.sanitized_dirty.replace(false);
        if tab.config.normalize() {
            config_changed = true;
        }
        if config_changed {
            ctx.mark_config_dirty();
            self.pending_config_dirty = true;
        }

        let Some(selection) = tab.selection.clone() else {
            self.viewport = StatsViewport::default();
            self.set_waiting(tab, WaitingKind::SelectInstrument, ctx);
            self.sync_toolbar_in_place(tab, ctx);
            self.view.sync_status_overlay(
                &mut ctx.ui,
                &ctx.host.language,
                &self.status_overlay_kind(),
                false,
            );
            self.view.clear_chart_surface(ctx.ui.window);
            return;
        };

        if let Some(warm) = tab.warm.take()
            && warm.timeframe == tab.config.timeframe
        {
            self.active_meta = warm.meta.clone();
            self.store = Some(warm.store.clone());
            self.prices = if tab.config.show_price_overlay {
                warm.prices.clone()
            } else {
                None
            };
            self.viewport = warm.viewport;
            self.viewport.clamp(warm.store.len());
        } else {
            self.viewport = StatsViewport::default();
        }

        let (Some(market), Some(catalog)) = (
            ctx.host.service::<dyn MarketDataSource>(),
            ctx.host.service::<dyn CatalogReader>(),
        ) else {
            self.set_error(tab, StatisticsError::ServiceUnavailable, ctx);
            let mut dirty = DirtyFlags::TOOLBAR;
            dirty.insert(DirtyFlags::STATUS_OVERLAY);
            if self.has_chart_data() {
                dirty.insert(DirtyFlags::BASE_SCENE);
            }
            self.flush_dirty(tab, ctx, dirty);
            return;
        };

        match resolve_listing_meta(catalog.as_ref(), M::METRIC, &selection) {
            Ok(meta) => {
                self.active_meta = Some(meta.clone());
                let mut dirty = DirtyFlags::TOOLBAR;
                dirty.insert(DirtyFlags::STATUS_OVERLAY);
                if let Some(store) = &self.store {
                    if store.is_empty() {
                        self.set_waiting(tab, WaitingKind::NoData, ctx);
                    } else {
                        self.waiting_kind = None;
                        self.last_error = None;
                        tab.status = WidgetStatusState::Ready;
                        tab.has_content = true;
                        ctx.set_status(tab.status.clone(), true);
                        dirty.insert(DirtyFlags::BASE_SCENE);
                    }
                } else {
                    self.set_waiting(tab, WaitingKind::Connecting, ctx);
                }
                self.flush_dirty(tab, ctx, dirty);
                self.spawn_poller(
                    market,
                    catalog,
                    selection,
                    tab.config.timeframe,
                    Some(meta),
                    tab.config.show_price_overlay,
                );
            }
            Err(StatisticsError::MarketUnloaded { .. }) => {
                self.store = None;
                self.prices = None;
                self.last_base_scene = None;
                self.set_waiting(
                    tab,
                    WaitingKind::MarketUnloaded {
                        venue: selection.listing.route.venue,
                    },
                    ctx,
                );
                self.sync_toolbar_in_place(tab, ctx);
                self.view.sync_status_overlay(
                    &mut ctx.ui,
                    &ctx.host.language,
                    &self.status_overlay_kind(),
                    false,
                );
                self.view.clear_chart_surface(ctx.ui.window);
            }
            Err(err) => {
                self.set_error(tab, err, ctx);
                let mut dirty = DirtyFlags::TOOLBAR;
                dirty.insert(DirtyFlags::STATUS_OVERLAY);
                if self.has_chart_data() {
                    dirty.insert(DirtyFlags::BASE_SCENE);
                }
                self.flush_dirty(tab, ctx, dirty);
            }
        }
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.release_active_drag(ctx);
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        self.view.clear_actions();
        self.hover_local = None;

        if let Some(store) = self.store.clone() {
            tab.warm = Some(PerpetualMetricsWarm {
                timeframe: tab.config.timeframe,
                store,
                prices: self.prices.clone(),
                meta: self.active_meta.clone(),
                viewport: self.viewport,
            });
        }
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        let catalog_gen = combined_catalog_gen(ctx);
        let venue_gen = ctx.host.venue_tracker_generation();
        let catalog_changed = catalog_gen != self.seen_catalog_gen;
        let venue_changed = venue_gen != self.seen_venue_tracker_gen;
        if catalog_changed || venue_changed {
            self.seen_catalog_gen = catalog_gen;
            self.seen_venue_tracker_gen = venue_gen;
            if let Some(sel) = active_tab.selection.as_ref() {
                let venue = sel.listing.route.venue;
                if matches!(self.waiting_kind, Some(WaitingKind::MarketUnloaded { .. })) {
                    if catalog_changed && is_route_loaded(ctx, &sel.listing.route) {
                        self.activate_tab(active_tab, ctx);
                        return;
                    }
                    if venue_changed {
                        self.set_waiting(active_tab, WaitingKind::MarketUnloaded { venue }, ctx);
                    }
                } else if catalog_changed && !is_route_loaded(ctx, &sel.listing.route) {
                    self.activate_tab(active_tab, ctx);
                    return;
                }
            }
        }

        let mut dirty = DirtyFlags::NONE;

        let tz = ctx.host.current_time_zone(ctx.reactive);
        if tz != self.last_time_zone {
            self.last_time_zone = tz;
            if self.has_chart_data() {
                dirty.insert(DirtyFlags::BASE_SCENE);
            }
        }

        let pane_w = self.view.measure_pane_width(ctx.ui.window);
        if (pane_w - self.last_pane_width).abs() > 0.5 {
            self.last_pane_width = pane_w;
            self.view.sync_countdown(ctx.ui.window, self.countdown_secs);
        }

        if let Some(actual) = self.view.measure_plot_size(ctx.ui.window) {
            let dw = (actual.width.value() - self.last_plot_size.width.value()).abs();
            let dh = (actual.height.value() - self.last_plot_size.height.value()).abs();
            if dw > 0.5 || dh > 0.5 {
                self.last_plot_size = actual;
                if self.has_chart_data() {
                    dirty.insert(DirtyFlags::BASE_SCENE);
                }
            }
        }

        self.actions_scratch.clear();
        self.view.drain_actions(&mut self.actions_scratch);
        let mut actions = std::mem::take(&mut self.actions_scratch);
        for action in actions.drain(..) {
            match action {
                ViewAction::SelectMode(idx) => {
                    if active_tab.selection.is_some()
                        && self.has_notional()
                        && let Some(next_mode) = M::Mode::from_index(idx)
                        && active_tab.config.mode != next_mode
                    {
                        active_tab.config.mode = next_mode;
                        ctx.mark_config_dirty();
                        dirty.insert(DirtyFlags::TOOLBAR);
                        if self.has_chart_data() {
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    }
                }
                ViewAction::SelectTimeframe(idx) => {
                    dirty.insert(DirtyFlags::TOOLBAR);
                    if let Some(&timeframe) = TIMEFRAMES.get(idx)
                        && active_tab.config.timeframe != timeframe
                    {
                        active_tab.config.timeframe = timeframe;
                        self.tabs_dirty = true;
                        ctx.mark_config_dirty();
                        self.restart_for_timeframe(active_tab, ctx);
                        dirty.insert(DirtyFlags::STATUS_OVERLAY);
                    }
                }
                ViewAction::TogglePriceOverlay => {
                    if active_tab.selection.is_some() {
                        active_tab.config.show_price_overlay =
                            !active_tab.config.show_price_overlay;
                        ctx.mark_config_dirty();
                        if !active_tab.config.show_price_overlay {
                            self.prices = None;
                        }
                        if let Some(tx) = &self.poll_commands {
                            let _ = tx.try_send(PollCommand::SetPriceOverlay(
                                active_tab.config.show_price_overlay,
                            ));
                        }
                        dirty.insert(DirtyFlags::TOOLBAR);
                        if self.has_chart_data() {
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    }
                }
                ViewAction::RefreshNow => {
                    if active_tab.selection.is_some() && !self.refresh_in_flight {
                        self.trigger_manual_refresh(active_tab, ctx);
                        dirty.insert(DirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::Retry => {
                    self.activate_tab(active_tab, ctx);
                    dirty.insert(DirtyFlags::TOOLBAR);
                    dirty.insert(DirtyFlags::STATUS_OVERLAY);
                }
                ViewAction::JumpToLatest => {
                    if !self.viewport.is_following_latest() {
                        self.viewport.jump_to_latest();
                        if self.has_chart_data() {
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    }
                }
                ViewAction::PlotPointerMove(screen_pos) => {
                    if let Some(DragState::Pan {
                        start_screen_x,
                        start_right_offset,
                    }) = self.drag_state
                    {
                        let dx = screen_pos.x.value() - start_screen_x;
                        let plot = make_plot_rect(
                            self.last_plot_size.width.value(),
                            self.last_plot_size.height.value(),
                        );
                        if self.viewport.pan_by_px(
                            start_right_offset,
                            dx,
                            plot.width,
                            self.store_len(),
                        ) {
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    } else if self.has_chart_data()
                        && !self.is_status_overlay_visible()
                        && let Some(local) = self.view.to_canvas_local(ctx.ui.window, screen_pos)
                        && self.hover_local != Some(local)
                    {
                        self.hover_local = Some(local);
                        dirty.insert(DirtyFlags::HOVER_ONLY);
                    }
                }
                ViewAction::PlotPointerLeave => {
                    if self.drag_state.is_none() && self.hover_local.take().is_some() {
                        dirty.insert(DirtyFlags::HOVER_ONLY);
                    }
                }
                ViewAction::PlotPointerDown(screen_pos) => {
                    if self.has_chart_data() && !self.is_status_overlay_visible() {
                        self.drag_state = Some(DragState::Pan {
                            start_screen_x: screen_pos.x.value(),
                            start_right_offset: self.viewport.right_offset,
                        });
                        ctx.ui.window.capture_pointer_with_cursor(
                            self.view.plot_canvas_box(),
                            Cursor::Grabbing,
                        );
                        if self.hover_local.take().is_some() {
                            dirty.insert(DirtyFlags::HOVER_ONLY);
                        }
                    }
                }
                ViewAction::PlotPointerUp => {
                    if matches!(self.drag_state, Some(DragState::Pan { .. })) {
                        self.drag_state = None;
                        ctx.ui.window.release_pointer(self.view.plot_canvas_box());
                        dirty.insert(DirtyFlags::HOVER_ONLY);
                    }
                }
                ViewAction::PlotWheel {
                    position,
                    delta_x,
                    delta_y,
                } => {
                    if self.has_chart_data() && !self.is_status_overlay_visible() {
                        let delta = if delta_y.abs() >= delta_x.abs() {
                            delta_y
                        } else {
                            delta_x
                        };
                        if delta.abs() > 1e-4 {
                            let factor = if delta < 0.0 { 1.0 / 1.15 } else { 1.15 };
                            let plot = make_plot_rect(
                                self.last_plot_size.width.value(),
                                self.last_plot_size.height.value(),
                            );
                            let local_x = self
                                .view
                                .to_canvas_local(ctx.ui.window, position)
                                .map_or(plot.x + plot.width * 0.5, |(x, _)| x);
                            if self.viewport.zoom_at(
                                local_x,
                                plot.x,
                                plot.width,
                                self.store_len(),
                                factor,
                            ) {
                                dirty.insert(DirtyFlags::BASE_SCENE);
                            }
                        }
                    }
                }
                ViewAction::XAxisPointerDown {
                    position,
                    click_count,
                } => {
                    if click_count >= 2 {
                        if self.has_chart_data() && !self.is_status_overlay_visible() {
                            self.viewport.reset();
                            self.viewport.clamp(self.store_len());
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    } else if self.has_chart_data() && !self.is_status_overlay_visible() {
                        self.drag_state = Some(DragState::XAxisZoom {
                            start_screen_x: position.x.value(),
                            start_visible_bars: self.viewport.visible_bars,
                        });
                        ctx.ui
                            .window
                            .capture_pointer_with_cursor(self.view.x_axis_row(), Cursor::ResizeEw);
                        if self.hover_local.take().is_some() {
                            dirty.insert(DirtyFlags::HOVER_ONLY);
                        }
                    }
                }
                ViewAction::XAxisPointerMove(position) => {
                    if let Some(DragState::XAxisZoom {
                        start_screen_x,
                        start_visible_bars,
                    }) = self.drag_state
                    {
                        let plot = make_plot_rect(
                            self.last_plot_size.width.value(),
                            self.last_plot_size.height.value(),
                        );
                        if self.viewport.zoom_from_xaxis_drag(
                            start_visible_bars,
                            start_screen_x,
                            position.x.value(),
                            plot.width,
                            self.store_len(),
                        ) {
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    }
                }
                ViewAction::XAxisPointerUp => {
                    if matches!(self.drag_state, Some(DragState::XAxisZoom { .. })) {
                        self.drag_state = None;
                        ctx.ui.window.release_pointer(self.view.x_axis_row());
                    }
                }
            }
        }
        self.actions_scratch = actions;

        let events = self.channel.drain_events();
        for event in events {
            match event {
                PollEvent::Refreshing => {
                    self.refresh_in_flight = true;
                    self.countdown_secs = None;
                    if !self.has_chart_data() && self.last_error.is_none() {
                        self.set_waiting(active_tab, WaitingKind::Loading, ctx);
                        dirty.insert(DirtyFlags::STATUS_OVERLAY);
                    }
                    dirty.insert(DirtyFlags::TOOLBAR);
                }
                PollEvent::Snapshot {
                    store,
                    prices,
                    meta,
                    next_refresh_secs,
                } => {
                    self.refresh_in_flight = false;
                    self.countdown_secs = Some(next_refresh_secs);
                    if meta.is_some() {
                        self.active_meta = meta;
                    }
                    if let Some(prev_store) = &self.store
                        && !prev_store.is_empty()
                    {
                        self.viewport
                            .reconcile_after_snapshot(prev_store.timestamps(), store.timestamps());
                    } else {
                        self.viewport.clamp(store.len());
                    }
                    self.prices = if active_tab.config.show_price_overlay {
                        prices
                    } else {
                        None
                    };
                    self.last_error = None;
                    if store.is_empty() {
                        self.store = Some(store);
                        self.hover_local = None;
                        self.last_base_scene = None;
                        self.set_waiting(active_tab, WaitingKind::NoData, ctx);
                    } else {
                        self.store = Some(store);
                        self.waiting_kind = None;
                        active_tab.status = WidgetStatusState::Ready;
                        active_tab.has_content = true;
                        ctx.set_status(active_tab.status.clone(), true);
                        dirty.insert(DirtyFlags::BASE_SCENE);
                    }
                    dirty.insert(DirtyFlags::TOOLBAR);
                    dirty.insert(DirtyFlags::STATUS_OVERLAY);
                }
                PollEvent::PriceOverlay(prices) => {
                    if active_tab.config.show_price_overlay {
                        self.prices = prices;
                        if self.has_chart_data() {
                            dirty.insert(DirtyFlags::BASE_SCENE);
                        }
                    } else {
                        self.prices = None;
                    }
                }
                PollEvent::CountdownTick(remaining) => {
                    self.countdown_secs = Some(remaining);
                    if !dirty.contains(DirtyFlags::TOOLBAR) {
                        self.view.sync_countdown(ctx.ui.window, self.countdown_secs);
                    }
                }
                PollEvent::Failed(err) => {
                    self.refresh_in_flight = false;
                    self.countdown_secs = None;
                    dirty.insert(DirtyFlags::TOOLBAR);
                    dirty.insert(DirtyFlags::STATUS_OVERLAY);
                    match err {
                        StatisticsError::MarketUnloaded { .. } => {
                            if let Some(sel) = active_tab.selection.as_ref() {
                                let venue = sel.listing.route.venue;
                                self.streams.stop_all();
                                self.channel.advance_epoch();
                                self.poll_commands = None;
                                self.store = None;
                                self.prices = None;
                                self.last_base_scene = None;
                                self.view.clear_chart_surface(ctx.ui.window);
                                self.set_waiting(
                                    active_tab,
                                    WaitingKind::MarketUnloaded { venue },
                                    ctx,
                                );
                            }
                        }
                        other => {
                            self.set_error(active_tab, other, ctx);
                        }
                    }
                }
            }
        }

        if !dirty.is_empty() {
            self.flush_dirty(active_tab, ctx, dirty);
        }
    }

    fn take_tabs_dirty(&mut self) -> bool {
        std::mem::take(&mut self.tabs_dirty)
    }

    fn retry_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.activate_tab(active_tab, ctx);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        if let Some(kind) = self.waiting_kind.clone() {
            self.set_waiting(active_tab, kind, ctx);
        } else if let Some(err) = self.last_error.clone() {
            self.set_error(active_tab, err, ctx);
        } else {
            ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        }
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);

        let has_selection = active_tab.selection.is_some();
        let eff_mode = self.effective_mode(active_tab.config.mode);
        let mode_disabled = !has_selection || !self.has_notional();
        self.view.apply_theme_or_locale(
            &mut ctx.ui,
            &ctx.host.language,
            has_selection,
            eff_mode.index(),
            mode_disabled,
            active_tab.config.timeframe,
            active_tab.config.show_price_overlay,
            self.refresh_in_flight,
            self.countdown_secs,
        );

        let overlay_kind = self.status_overlay_kind();
        self.view
            .sync_status_overlay(&mut ctx.ui, &ctx.host.language, &overlay_kind, true);

        if self.has_chart_data() && matches!(overlay_kind, StatusOverlayKind::Hidden) {
            self.rebuild_base_scene(active_tab, ctx);
        } else {
            self.last_base_scene = None;
            self.view.clear_chart_surface(ctx.ui.window);
        }
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.release_active_drag(ctx);
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        self.view.clear_actions();
    }
}

fn combined_catalog_gen(ctx: &WidgetContext<'_>) -> u64 {
    let host_gen = ctx.host.catalog.generation();
    let reader_gen = ctx
        .host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation());
    host_gen ^ reader_gen.rotate_left(17)
}

fn is_route_loaded(ctx: &WidgetContext<'_>, route: &VenueRoute) -> bool {
    ctx.host
        .service::<dyn CatalogReader>()
        .is_some_and(|catalog| catalog.snapshot().is_route_loaded(route))
}

fn strip_html_tags(input: &str) -> SmolStr {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    SmolStr::new(out.trim())
}
