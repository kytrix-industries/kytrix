use std::{
    any::Any,
    cell::{Cell, RefCell},
    marker::PhantomData,
    rc::Rc,
    sync::Arc,
};

use market_model::{
    CatalogReader, InstrumentSelection, MarketDataSource, StatisticsTimeFrame, venues_supporting,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::mpsc;
use ui::{
    chart::ChartContent,
    controls::{
        button::{ButtonTone, IconButton},
        select::{Select, SelectOption},
    },
    finance::plot_frame::{PlotTooltipPlacement, mount_clamped_tooltip},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalSize, px},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::prelude::*;

use crate::{
    chart::{ChartBuildInput, build_chart, make_plot_rect, resolve_hover_index},
    config::{PerpetualStatisticsTabConfig, TIMEFRAMES},
    model::{ListingMeta, MetricKind, PerpetualStatisticsWarm, StatisticsSeries, format_countdown},
    sync::{
        PollCommand, PollEvent, PollParams, StatisticsError, resolve_listing_meta,
        run_statistics_poller,
    },
};

const LEGEND_HEIGHT_PX: f32 = 28.0;
const X_AXIS_HEIGHT_PX: f32 = 22.0;
const LEFT_AXIS_WIDTH_PX: f32 = 54.0;
const RIGHT_AXIS_WIDTH_PX: f32 = 62.0;
const NARROW_LEFT_AXIS_WIDTH_PX: f32 = 44.0;
const NARROW_RIGHT_AXIS_WIDTH_PX: f32 = 52.0;
const NARROW_BREAKPOINT_PX: f32 = 480.0;
const TIMEFRAME_SELECT_WIDTH_PX: f32 = 66.0;
const NARROW_TIMEFRAME_SELECT_WIDTH_PX: f32 = 58.0;
const COUNTDOWN_WIDTH_PX: f32 = 40.0;
const X_TICK_LABEL_WIDTH_PX: f32 = 76.0;

pub trait PerpetualStatisticsMetric: Sized + 'static {
    const ID: WidgetId;
    const DISPLAY_NAME_KEY: &'static str;
    const DESCRIPTION_KEY: &'static str;
    const ICON: IconName;
    const METRIC: MetricKind;
}

pub struct OpenInterestMetric;

impl PerpetualStatisticsMetric for OpenInterestMetric {
    const ID: WidgetId = WidgetId::new_static("kytrix.open_interest");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.open_interest";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.open_interest";
    const ICON: IconName = IconName::Activity;
    const METRIC: MetricKind = MetricKind::OpenInterest;
}

pub struct TopTraderAccountRatioMetric;

impl PerpetualStatisticsMetric for TopTraderAccountRatioMetric {
    const ID: WidgetId = WidgetId::new_static("kytrix.top_trader_account_ratio");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.top_trader_account_ratio";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.top_trader_account_ratio";
    const ICON: IconName = IconName::Layers;
    const METRIC: MetricKind = MetricKind::TopTraderAccountRatio;
}

pub struct TopTraderPositionRatioMetric;

impl PerpetualStatisticsMetric for TopTraderPositionRatioMetric {
    const ID: WidgetId = WidgetId::new_static("kytrix.top_trader_position_ratio");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.top_trader_position_ratio";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.top_trader_position_ratio";
    const ICON: IconName = IconName::Sliders;
    const METRIC: MetricKind = MetricKind::TopTraderPositionRatio;
}

pub struct LongShortAccountRatioMetric;

impl PerpetualStatisticsMetric for LongShortAccountRatioMetric {
    const ID: WidgetId = WidgetId::new_static("kytrix.long_short_account_ratio");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.long_short_account_ratio";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.long_short_account_ratio";
    const ICON: IconName = IconName::Compass;
    const METRIC: MetricKind = MetricKind::LongShortAccountRatio;
}

pub struct TakerVolumeMetric;

impl PerpetualStatisticsMetric for TakerVolumeMetric {
    const ID: WidgetId = WidgetId::new_static("kytrix.taker_volume");
    const DISPLAY_NAME_KEY: &'static str = "widget.names.taker_volume";
    const DESCRIPTION_KEY: &'static str = "widget.descriptions.taker_volume";
    const ICON: IconName = IconName::Flame;
    const METRIC: MetricKind = MetricKind::TakerVolume;
}

pub type OpenInterestWidget = PerpetualStatisticsWidget<OpenInterestMetric>;
pub type TopTraderAccountRatioWidget = PerpetualStatisticsWidget<TopTraderAccountRatioMetric>;
pub type TopTraderPositionRatioWidget = PerpetualStatisticsWidget<TopTraderPositionRatioMetric>;
pub type LongShortAccountRatioWidget = PerpetualStatisticsWidget<LongShortAccountRatioMetric>;
pub type TakerVolumeWidget = PerpetualStatisticsWidget<TakerVolumeMetric>;

#[derive(Clone, Copy, Debug)]
enum ToolbarAction {
    RefreshNow,
    SelectTimeframe(usize),
}

#[derive(Clone, Copy, Debug)]
enum ChartAction {
    PointerMove(LogicalPoint),
    PointerLeave,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WaitingKind {
    SelectInstrument,
    MarketUnloaded { venue: SmolStr, scope: SmolStr },
    NoData,
}

struct PerpetualStatisticsBody<M: PerpetualStatisticsMetric> {
    toolbar_slot: NodeId,
    body_root: NodeId,
    legend_strip: NodeId,
    header_divider: NodeId,
    left_axis_col: NodeId,
    left_axis_divider: NodeId,
    plot_canvas_box: NodeId,
    chart_node: NodeId,
    tooltip_host: NodeId,
    right_axis_divider: NodeId,
    right_axis_col: NodeId,
    x_axis_divider: NodeId,
    x_axis_row: NodeId,
    channel: WidgetChannel<PollEvent>,
    streams: StreamScope<()>,
    poll_commands: Option<mpsc::Sender<PollCommand>>,
    active_meta: Option<ListingMeta>,
    series: Option<StatisticsSeries>,
    warm_fallback: Option<PerpetualStatisticsWarm>,
    live_synced: bool,
    hovered_index: Option<usize>,
    refresh_in_flight: bool,
    countdown_secs: Option<u64>,
    countdown_box: Option<NodeId>,
    countdown_text_node: Option<NodeId>,
    last_countdown_text: SmolStr,
    waiting_kind: Option<WaitingKind>,
    last_error: Option<StatisticsError>,
    seen_catalog_gen: u64,
    last_time_zone: UtcOffset,
    last_viewport: LogicalSize,
    last_plot_size: LogicalSize,
    sanitized_dirty: Cell<bool>,
    pending_config_dirty: bool,
    toolbar_actions: Rc<RefCell<Vec<ToolbarAction>>>,
    chart_actions: Rc<RefCell<Vec<ChartAction>>>,
    _metric: PhantomData<fn() -> M>,
}

pub struct PerpetualStatisticsWidget<M: PerpetualStatisticsMetric> {
    header_slot: NodeId,
    body_slot: NodeId,
    tabs: InstrumentTabs<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm>,
    body: PerpetualStatisticsBody<M>,
}

impl<M: PerpetualStatisticsMetric> PerpetualStatisticsWidget<M> {
    pub const fn tabs(
        &self,
    ) -> &InstrumentTabs<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm> {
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
}

impl<M: PerpetualStatisticsMetric> Widget for PerpetualStatisticsWidget<M> {
    type Config = InstrumentTabsConfig<PerpetualStatisticsTabConfig>;
    type Warm = InstrumentTabsWarm<PerpetualStatisticsWarm>;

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
        let slots = mount_split_header(&mut ctx.ui, init.header_slot);
        let mut body =
            PerpetualStatisticsBody::mount_view(init.body_slot, slots.trailing, ctx);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(M::METRIC.capability())
                .with_kind_filter(InstrumentKindFilter::PerpetualOnly),
            allow_duplicate_instruments: false,
        };
        let tabs = InstrumentTabs::mount(
            slots.leading,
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

impl<M: PerpetualStatisticsMetric> PerpetualStatisticsBody<M> {
    fn mount_view(body_slot: NodeId, toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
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

        let legend_strip = ctx.ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(LEGEND_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
        );

        let header_divider = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let chart_area = ctx.ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_row = ctx.ui.mount_box(
            chart_area,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let has_left = M::METRIC.has_left_axis();
        let left_axis_layout = if has_left {
            LayoutStyle::default()
                .column()
                .width(px(LEFT_AXIS_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let left_axis_col = ctx
            .ui
            .mount_box(plot_row, left_axis_layout, VisualStyle::default());

        let left_divider_layout = if has_left {
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
        } else {
            LayoutStyle::default().display_none()
        };
        let left_axis_divider = ctx.ui.mount_box(
            plot_row,
            left_divider_layout,
            VisualStyle::default().with_background(divider_col),
        );

        let plot_canvas_box = ctx.ui.mount_box(
            plot_row,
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
            ctx.text("widget.perpetual_statistics.chart"),
            None,
        );

        let chart_node = ctx.ui.mount_chart(
            plot_canvas_box,
            ChartContent::default(),
            LayoutStyle::default().fill(),
        );

        let tooltip_host = ctx.ui.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.ui.window.set_pointer_transparent(tooltip_host, true);
        let _ = ctx.ui.window.set_inherited_patch(
            tooltip_host,
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                ..Default::default()
            },
        );

        let chart_actions = Rc::new(RefCell::new(Vec::with_capacity(8)));
        wire_chart_events(&mut ctx.ui, plot_canvas_box, Rc::clone(&chart_actions));

        let right_axis_divider = ctx.ui.mount_box(
            plot_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let right_axis_col = ctx.ui.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .width(px(RIGHT_AXIS_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let x_axis_divider = ctx.ui.mount_box(
            chart_area,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_col),
        );

        let x_axis_row = ctx.ui.mount_box(
            chart_area,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let vp = ctx.ui.window.viewport();
        let est_plot = estimate_plot_size(vp, has_left);

        Self {
            toolbar_slot,
            body_root,
            legend_strip,
            header_divider,
            left_axis_col,
            left_axis_divider,
            plot_canvas_box,
            chart_node,
            tooltip_host,
            right_axis_divider,
            right_axis_col,
            x_axis_divider,
            x_axis_row,
            channel: WidgetChannel::new(64, ctx.host.dispatcher.clone()),
            streams: StreamScope::new(ctx.host.runtime.clone()),
            poll_commands: None,
            active_meta: None,
            series: None,
            warm_fallback: None,
            live_synced: false,
            hovered_index: None,
            refresh_in_flight: false,
            countdown_secs: None,
            countdown_box: None,
            countdown_text_node: None,
            last_countdown_text: SmolStr::new_static(""),
            waiting_kind: None,
            last_error: None,
            seen_catalog_gen: combined_catalog_gen(ctx),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            last_viewport: vp,
            last_plot_size: est_plot,
            sanitized_dirty: Cell::new(false),
            pending_config_dirty: false,
            toolbar_actions: Rc::new(RefCell::new(Vec::with_capacity(4))),
            chart_actions,
            _metric: PhantomData,
        }
    }
}

impl<M: PerpetualStatisticsMetric> InstrumentTabBehavior for PerpetualStatisticsBody<M> {
    type TabConfig = PerpetualStatisticsTabConfig;
    type TabWarm = PerpetualStatisticsWarm;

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
        let Some(catalog) = ctx.host.service::<dyn CatalogReader>() else {
            return false;
        };
        let snapshot = catalog.snapshot();
        let Some(scope) = snapshot.scope(&selection.listing.route) else {
            return false;
        };
        if !scope.capabilities.contains(capability.required_capability) {
            return false;
        }
        match snapshot.get(&selection.listing) {
            Some(listing) => {
                capability.kind_filter.matches(listing.kind) && !listing.status.is_terminal()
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
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        self.toolbar_actions.borrow_mut().clear();
        self.chart_actions.borrow_mut().clear();
        self.active_meta = None;
        self.series = None;
        self.warm_fallback = None;
        self.live_synced = false;
        self.hovered_index = None;
        self.refresh_in_flight = false;
        self.countdown_secs = None;
        self.waiting_kind = None;
        self.last_error = None;
        self.seen_catalog_gen = combined_catalog_gen(ctx);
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
            self.set_waiting(tab, WaitingKind::SelectInstrument, ctx);
            self.render_toolbar(tab, ctx);
            self.clear_body_dom(&mut ctx.ui);
            return;
        };

        if let Some(warm) = tab.warm.take()
            && warm.timeframe == tab.config.timeframe
        {
            self.active_meta = warm.meta.clone();
            self.series = Some(warm.series.clone());
            self.warm_fallback = Some(warm);
        }

        let (Some(market), Some(catalog)) = (
            ctx.host.service::<dyn MarketDataSource>(),
            ctx.host.service::<dyn CatalogReader>(),
        ) else {
            self.set_error(tab, StatisticsError::ServiceUnavailable, ctx);
            self.render_toolbar(tab, ctx);
            self.render_body(ctx);
            return;
        };

        match resolve_listing_meta(catalog.as_ref(), M::METRIC, &selection) {
            Ok(meta) => {
                self.active_meta = Some(meta.clone());
                if let Some(series) = &self.series {
                    if series.is_empty() {
                        self.set_waiting(tab, WaitingKind::NoData, ctx);
                    } else {
                        self.waiting_kind = None;
                        self.last_error = None;
                        tab.status = WidgetStatusState::Ready;
                        tab.has_content = true;
                        ctx.set_status(tab.status.clone(), true);
                    }
                } else {
                    tab.status = WidgetStatusState::Connecting;
                    tab.has_content = false;
                    ctx.set_status(tab.status.clone(), false);
                }
                self.render_toolbar(tab, ctx);
                self.render_body(ctx);
                self.spawn_poller(market, catalog, selection, tab.config.timeframe, Some(meta));
            }
            Err(StatisticsError::MarketUnloaded { venue, scope }) => {
                self.set_waiting(tab, WaitingKind::MarketUnloaded { venue, scope }, ctx);
                self.render_toolbar(tab, ctx);
                self.clear_body_dom(&mut ctx.ui);
            }
            Err(err) => {
                self.set_error(tab, err, ctx);
                self.render_toolbar(tab, ctx);
                self.render_body(ctx);
            }
        }
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        clear_subtree(&mut ctx.ui, self.toolbar_slot);
        self.toolbar_actions.borrow_mut().clear();
        self.chart_actions.borrow_mut().clear();
        self.hovered_index = None;

        if self.live_synced
            && let Some(series) = self.series.clone()
        {
            tab.warm = Some(PerpetualStatisticsWarm {
                timeframe: tab.config.timeframe,
                series,
                meta: self.active_meta.clone(),
            });
        } else if let Some(warm) = self.warm_fallback.take() {
            tab.warm = Some(warm);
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
        if catalog_gen != self.seen_catalog_gen {
            self.seen_catalog_gen = catalog_gen;
            if matches!(self.waiting_kind, Some(WaitingKind::MarketUnloaded { .. }))
                && active_tab.selection.is_some()
            {
                self.activate_tab(active_tab, ctx);
                return;
            }
        }

        let mut toolbar_dirty = false;
        let mut body_dirty = false;
        let mut chart_only_dirty = false;

        let tz = ctx.host.current_time_zone(ctx.reactive);
        if tz != self.last_time_zone {
            self.last_time_zone = tz;
            if active_tab.has_content {
                body_dirty = true;
            }
        }

        let toolbar_actions: Vec<ToolbarAction> =
            self.toolbar_actions.borrow_mut().drain(..).collect();
        for action in toolbar_actions {
            match action {
                ToolbarAction::SelectTimeframe(idx) => {
                    toolbar_dirty = true;
                    if let Some(&timeframe) = TIMEFRAMES.get(idx)
                        && active_tab.config.timeframe != timeframe
                    {
                        active_tab.config.timeframe = timeframe;
                        ctx.mark_config_dirty();
                        self.restart_for_timeframe(active_tab, ctx);
                        return;
                    }
                }
                ToolbarAction::RefreshNow => {
                    if active_tab.selection.is_some() && !self.refresh_in_flight {
                        self.trigger_manual_refresh(active_tab, ctx);
                        return;
                    }
                }
            }
        }

        let events = self.channel.drain_events();
        for event in events {
            match event {
                PollEvent::Refreshing => {
                    self.refresh_in_flight = true;
                    self.countdown_secs = None;
                    if !active_tab.has_content && self.last_error.is_none() {
                        active_tab.status = WidgetStatusState::Loading;
                        ctx.set_status(active_tab.status.clone(), false);
                    }
                    toolbar_dirty = true;
                }
                PollEvent::Snapshot {
                    series,
                    meta,
                    next_refresh_secs,
                } => {
                    self.refresh_in_flight = false;
                    self.live_synced = true;
                    self.warm_fallback = None;
                    self.last_error = None;
                    self.countdown_secs = Some(next_refresh_secs);
                    if meta.is_some() {
                        self.active_meta = meta;
                    }
                    if series.is_empty() {
                        self.series = Some(series);
                        self.hovered_index = None;
                        self.set_waiting(active_tab, WaitingKind::NoData, ctx);
                    } else {
                        let count = series.len();
                        if self.hovered_index.is_some_and(|idx| idx >= count) {
                            self.hovered_index = None;
                        }
                        self.series = Some(series);
                        self.waiting_kind = None;
                        active_tab.status = WidgetStatusState::Ready;
                        active_tab.has_content = true;
                        ctx.set_status(active_tab.status.clone(), true);
                    }
                    body_dirty = true;
                    toolbar_dirty = true;
                }
                PollEvent::CountdownTick(remaining) => {
                    self.countdown_secs = Some(remaining);
                    if !toolbar_dirty {
                        self.update_countdown_in_place(&mut ctx.ui);
                    }
                }
                PollEvent::Failed(err) => {
                    self.refresh_in_flight = false;
                    self.countdown_secs = None;
                    toolbar_dirty = true;
                    match err {
                        StatisticsError::MarketUnloaded { venue, scope } => {
                            self.set_waiting(
                                active_tab,
                                WaitingKind::MarketUnloaded { venue, scope },
                                ctx,
                            );
                        }
                        other => {
                            self.set_error(active_tab, other, ctx);
                        }
                    }
                    body_dirty = true;
                }
            }
        }

        let chart_actions: Vec<ChartAction> = self.chart_actions.borrow_mut().drain(..).collect();
        for action in chart_actions {
            match action {
                ChartAction::PointerMove(screen_pos) => {
                    if active_tab.has_content
                        && let Some(series) = &self.series
                        && !series.is_empty()
                        && let Some((local_x, size)) = self.to_canvas_local(&ctx.ui, screen_pos)
                    {
                        let plot = make_plot_rect(size.width.value(), size.height.value());
                        let next_hover = resolve_hover_index(series, plot, local_x);
                        if next_hover != self.hovered_index {
                            self.hovered_index = next_hover;
                            chart_only_dirty = true;
                        }
                    }
                }
                ChartAction::PointerLeave => {
                    if self.hovered_index.take().is_some() {
                        chart_only_dirty = true;
                    }
                }
            }
        }

        let viewport = ctx.ui.window.viewport();
        if viewport != self.last_viewport {
            let was_narrow = self.last_viewport.width.value() < NARROW_BREAKPOINT_PX;
            let is_narrow = viewport.width.value() < NARROW_BREAKPOINT_PX;
            self.last_viewport = viewport;
            if was_narrow != is_narrow {
                toolbar_dirty = true;
            }
            if active_tab.has_content {
                body_dirty = true;
            }
        }

        if active_tab.has_content
            && let Some(actual) = self.actual_plot_size(&ctx.ui)
        {
            let dw = (actual.width.value() - self.last_plot_size.width.value()).abs();
            let dh = (actual.height.value() - self.last_plot_size.height.value()).abs();
            if dw > 0.5 || dh > 0.5 {
                self.last_plot_size = actual;
                body_dirty = true;
            }
        }

        if body_dirty {
            self.render_body(ctx);
        } else if chart_only_dirty {
            self.render_chart_and_tooltip(ctx);
        }

        if toolbar_dirty {
            self.render_toolbar(active_tab, ctx);
        }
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
        }
        ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        ctx.ui.set_a11y(
            self.plot_canvas_box,
            accesskit::Role::Canvas,
            ctx.text("widget.perpetual_statistics.chart"),
            None,
        );
        self.render_toolbar(active_tab, ctx);
        self.render_body(ctx);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        clear_subtree(&mut ctx.ui, self.toolbar_slot);
    }
}

impl<M: PerpetualStatisticsMetric> PerpetualStatisticsBody<M> {
    fn spawn_poller(
        &mut self,
        market: Arc<dyn MarketDataSource>,
        catalog: Arc<dyn CatalogReader>,
        selection: InstrumentSelection,
        timeframe: StatisticsTimeFrame,
        meta: Option<ListingMeta>,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::channel(4);
        self.poll_commands = Some(cmd_tx);
        let sender = self.channel.sender();
        let params = PollParams {
            metric: M::METRIC,
            listing: selection.listing,
            timeframe,
            initial_meta: meta,
        };
        self.streams.start_or_replace((), move |_epoch, cancel| {
            run_statistics_poller(market, catalog, params, cmd_rx, cancel, sender)
        });
    }

    fn restart_for_timeframe(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.poll_commands = None;
        self.series = None;
        self.warm_fallback = None;
        self.live_synced = false;
        self.hovered_index = None;
        self.refresh_in_flight = false;
        self.countdown_secs = None;
        self.waiting_kind = None;
        self.last_error = None;

        let Some(selection) = tab.selection.clone() else {
            self.set_waiting(tab, WaitingKind::SelectInstrument, ctx);
            self.render_toolbar(tab, ctx);
            self.clear_body_dom(&mut ctx.ui);
            return;
        };
        let (Some(market), Some(catalog)) = (
            ctx.host.service::<dyn MarketDataSource>(),
            ctx.host.service::<dyn CatalogReader>(),
        ) else {
            self.set_error(tab, StatisticsError::ServiceUnavailable, ctx);
            self.render_toolbar(tab, ctx);
            self.clear_body_dom(&mut ctx.ui);
            return;
        };
        tab.status = WidgetStatusState::Loading;
        tab.has_content = false;
        ctx.set_status(tab.status.clone(), false);
        self.render_toolbar(tab, ctx);
        self.clear_body_dom(&mut ctx.ui);
        let meta = self.active_meta.clone();
        self.spawn_poller(market, catalog, selection, tab.config.timeframe, meta);
    }

    fn trigger_manual_refresh(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(tx) = &self.poll_commands
            && tx.try_send(PollCommand::RefreshNow).is_ok()
        {
            self.refresh_in_flight = true;
            self.countdown_secs = None;
            self.render_toolbar(tab, ctx);
            return;
        }
        self.activate_tab(tab, ctx);
    }

    fn set_waiting(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm>,
        kind: WaitingKind,
        ctx: &mut WidgetContext<'_>,
    ) {
        let notice = match &kind {
            WaitingKind::SelectInstrument => {
                let desc = strip_html_tags(
                    &ctx.text("widget.perpetual_statistics.select_instrument_prompt"),
                );
                NoticeSpec::new(LocalizedText::key(
                    "widget.perpetual_statistics.select_instrument",
                ))
                .with_description(LocalizedText::literal(desc))
                .with_icon(Some(M::ICON))
                .with_action(LocalizedText::key(
                    "widget.perpetual_statistics.select_instrument",
                ))
            }
            WaitingKind::MarketUnloaded { venue, scope } => {
                let desc = i18n::t!(
                    ctx.host.language.translate(),
                    "error.market_participants.venue_not_loaded",
                    venue = venue,
                    scope = scope
                );
                NoticeSpec::new(LocalizedText::key("common.market_participants"))
                    .with_description(LocalizedText::literal(desc))
                    .with_icon(Some(IconName::Info))
            }
            WaitingKind::NoData => {
                NoticeSpec::new(LocalizedText::key("common.no_data")).with_icon(Some(M::ICON))
            }
        };
        self.waiting_kind = Some(kind);
        self.last_error = None;
        tab.status = WidgetStatusState::Waiting(notice);
        tab.has_content = false;
        ctx.set_status(tab.status.clone(), false);
        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn set_error(
        &mut self,
        tab: &mut InstrumentTabSlot<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm>,
        error: StatisticsError,
        ctx: &mut WidgetContext<'_>,
    ) {
        let message = error.localized_message(&ctx.host.language);
        let failure = FailureSpec::new(error.code(), message).retry_enabled(error.is_retryable());
        let has_existing_data = self.series.as_ref().is_some_and(|s| !s.is_empty());
        self.waiting_kind = None;
        self.last_error = Some(error);
        tab.status = WidgetStatusState::Failed(failure);
        tab.has_content = has_existing_data;
        ctx.set_status(tab.status.clone(), has_existing_data);
        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn render_toolbar(
        &mut self,
        tab: &InstrumentTabSlot<PerpetualStatisticsTabConfig, PerpetualStatisticsWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        clear_subtree(&mut ctx.ui, self.toolbar_slot);
        self.countdown_box = None;
        self.countdown_text_node = None;

        let has_selection = tab.selection.is_some();
        let is_narrow = ctx.ui.window.viewport().width.value() < NARROW_BREAKPOINT_PX;
        let refresh_disabled = !has_selection || self.refresh_in_flight;

        let q_refresh = Rc::clone(&self.toolbar_actions);
        let refresh_label = ctx.text("widget.perpetual_statistics.refresh_now");
        IconButton::new(IconName::Refresh, refresh_label)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .disabled(refresh_disabled)
            .mount_with(&mut ctx.ui, self.toolbar_slot, move || {
                q_refresh.borrow_mut().push(ToolbarAction::RefreshNow);
            });

        if !is_narrow && let Some(secs) = self.countdown_secs {
            let text = format_countdown(secs);
            let box_node = ctx.ui.mount_box(
                self.toolbar_slot,
                LayoutStyle::default()
                    .row()
                    .width(px(COUNTDOWN_WIDTH_PX))
                    .flex_shrink(0.0)
                    .align_center()
                    .justify_center(),
                VisualStyle::default(),
            );
            ctx.ui.set_a11y(
                box_node,
                accesskit::Role::Status,
                SmolStr::new_static("Refresh countdown"),
                Some(text.clone()),
            );
            let mut style = ctx
                .ui
                .theme
                .text_style(TextRole::Micro, ctx.ui.theme.palette.text_muted);
            style.tabular_nums = true;
            style.font_family = SmolStr::new_static("monospace");
            style.align = TextAlign::Center;
            let text_node =
                ctx.ui
                    .mount_text_styled(box_node, text.clone(), style, LayoutStyle::default());
            self.countdown_box = Some(box_node);
            self.countdown_text_node = Some(text_node);
            self.last_countdown_text = text;
        } else {
            self.last_countdown_text = SmolStr::new_static("");
        }

        let options: Vec<SelectOption> = TIMEFRAMES
            .iter()
            .map(|tf| {
                let lbl = SmolStr::new_static(tf.label());
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let selected_idx = TIMEFRAMES
            .iter()
            .position(|&tf| tf == tab.config.timeframe)
            .or(Some(0));
        let current_label = SmolStr::new_static(tab.config.timeframe.label());
        let select_w = if is_narrow {
            NARROW_TIMEFRAME_SELECT_WIDTH_PX
        } else {
            TIMEFRAME_SELECT_WIDTH_PX
        };

        let q_select = Rc::clone(&self.toolbar_actions);
        let trigger = Select::new(options, selected_idx)
            .size(ControlSize::Xs)
            .width(px(select_w))
            .disabled(!has_selection)
            .mount_with(&mut ctx.ui, self.toolbar_slot, move |idx| {
                q_select
                    .borrow_mut()
                    .push(ToolbarAction::SelectTimeframe(idx));
            });
        ctx.ui.set_a11y(
            trigger,
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {current_label}",
                ctx.text("widget.perpetual_statistics.interval")
            ),
            Some(current_label),
        );
        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn update_countdown_in_place(&mut self, ui: &mut UiContext<'_>) {
        let Some(secs) = self.countdown_secs else {
            return;
        };
        let Some(text_node) = self.countdown_text_node else {
            return;
        };
        let next = format_countdown(secs);
        if next == self.last_countdown_text {
            return;
        }
        self.last_countdown_text = next.clone();
        let mut style = ui
            .theme
            .text_style(TextRole::Micro, ui.theme.palette.text_muted);
        style.tabular_nums = true;
        style.font_family = SmolStr::new_static("monospace");
        style.align = TextAlign::Center;
        let next_version = ui
            .window
            .text_content(text_node)
            .map_or(1, |c| c.version.wrapping_add(1));
        ui.window.set_text_content(
            text_node,
            TextContent {
                text: next.clone(),
                spans: Vec::new(),
                style_override: Some(style),
                version: next_version,
            },
        );
        if let Some(box_node) = self.countdown_box {
            ui.set_a11y(
                box_node,
                accesskit::Role::Status,
                SmolStr::new_static("Refresh countdown"),
                Some(next),
            );
        }
        ui.window.mark_scene_dirty();
    }

    fn clear_body_dom(&mut self, ui: &mut UiContext<'_>) {
        clear_subtree(ui, self.legend_strip);
        clear_subtree(ui, self.left_axis_col);
        clear_subtree(ui, self.right_axis_col);
        clear_subtree(ui, self.x_axis_row);
        clear_subtree(ui, self.tooltip_host);
        ui.window
            .set_chart(self.chart_node, ChartContent::default());
        mark_root_layout_dirty(ui);
    }

    fn actual_plot_size(&self, ui: &UiContext<'_>) -> Option<LogicalSize> {
        let geom = ui.window.node_geometry(self.plot_canvas_box)?;
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        (w > 10.0 && h > 10.0).then_some(geom.world_rect.size)
    }

    fn effective_plot_size(&self, ui: &UiContext<'_>) -> LogicalSize {
        if let Some(actual) = self.actual_plot_size(ui) {
            return actual;
        }
        estimate_plot_size(ui.window.viewport(), M::METRIC.has_left_axis())
    }

    fn to_canvas_local(
        &self,
        ui: &UiContext<'_>,
        screen: LogicalPoint,
    ) -> Option<(f32, LogicalSize)> {
        let geom = ui.window.node_geometry(self.plot_canvas_box)?;
        let rect = geom.world_rect;
        if rect.size.width.value() <= 10.0 || rect.size.height.value() <= 10.0 {
            return None;
        }
        Some((screen.x.value() - rect.origin.x.value(), rect.size))
    }

    fn render_body(&mut self, ctx: &mut WidgetContext<'_>) {
        let divider_col = ctx.ui.theme.palette.divider;
        let is_narrow = ctx.ui.window.viewport().width.value() < NARROW_BREAKPOINT_PX;
        let left_w = if is_narrow {
            NARROW_LEFT_AXIS_WIDTH_PX
        } else {
            LEFT_AXIS_WIDTH_PX
        };
        let right_w = if is_narrow {
            NARROW_RIGHT_AXIS_WIDTH_PX
        } else {
            RIGHT_AXIS_WIDTH_PX
        };

        ctx.ui
            .set_visual_style(self.body_root, VisualStyle::default());
        ctx.ui.set_visual_style(
            self.header_divider,
            VisualStyle::default().with_background(divider_col),
        );
        ctx.ui.set_visual_style(
            self.left_axis_divider,
            VisualStyle::default().with_background(divider_col),
        );
        ctx.ui.set_visual_style(
            self.right_axis_divider,
            VisualStyle::default().with_background(divider_col),
        );
        ctx.ui.set_visual_style(
            self.x_axis_divider,
            VisualStyle::default().with_background(divider_col),
        );

        let has_left = M::METRIC.has_left_axis();
        if has_left {
            ctx.ui.set_layout_style(
                self.left_axis_col,
                LayoutStyle::default()
                    .column()
                    .width(px(left_w))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
            );
        }
        ctx.ui.set_layout_style(
            self.right_axis_col,
            LayoutStyle::default()
                .column()
                .width(px(right_w))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
        );

        let Some(series) = self.series.clone() else {
            self.clear_body_dom(&mut ctx.ui);
            return;
        };
        if series.is_empty() {
            self.clear_body_dom(&mut ctx.ui);
            return;
        }

        let plot_size = self.effective_plot_size(&ctx.ui);
        self.last_plot_size = plot_size;
        let canvas_w = plot_size.width.value();
        let canvas_h = plot_size.height.value();

        let built = build_chart(ChartBuildInput {
            metric: M::METRIC,
            series: &series,
            meta: self.active_meta.as_ref(),
            canvas_w,
            canvas_h,
            hovered_index: self.hovered_index,
            time_zone: self.last_time_zone,
            theme: &ctx.ui.theme,
            lang: &ctx.host.language,
        });

        ctx.ui.window.set_chart(self.chart_node, built.content);

        clear_subtree(&mut ctx.ui, self.legend_strip);
        let legend_group = ctx.ui.mount_box(
            self.legend_strip,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(12.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        for item in &built.legend {
            let entry = ctx.ui.mount_box(
                legend_group,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(5.0), px(0.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let swatch_layout = if item.is_line {
                LayoutStyle::default()
                    .size(px(10.0), px(2.5))
                    .flex_shrink(0.0)
            } else {
                LayoutStyle::default()
                    .size(px(8.0), px(8.0))
                    .flex_shrink(0.0)
            };
            ctx.ui.mount_box(
                entry,
                swatch_layout,
                VisualStyle::default()
                    .with_background(item.color)
                    .with_radius(px(1.5)),
            );
            ctx.ui.mount_text(
                entry,
                item.label.clone(),
                TextRole::Micro,
                ctx.ui.theme.palette.text_secondary,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        if !is_narrow && !built.stats.is_empty() {
            let stats_group = ctx.ui.mount_box(
                self.legend_strip,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(10.0), px(0.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            for stat in &built.stats {
                let pill = ctx.ui.mount_box(
                    stats_group,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(4.0), px(0.0))
                        .flex_shrink(0.0),
                    VisualStyle::default(),
                );
                if !stat.label.is_empty() {
                    ctx.ui.mount_text(
                        pill,
                        stat.label.clone(),
                        TextRole::Micro,
                        ctx.ui.theme.palette.text_muted,
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                }
                let mut val_style = ctx.ui.theme.text_style(TextRole::Micro, stat.color);
                val_style.tabular_nums = true;
                val_style.font_family = SmolStr::new_static("monospace");
                ctx.ui.mount_text_styled(
                    pill,
                    stat.value.clone(),
                    val_style,
                    LayoutStyle::default().flex_shrink(0.0),
                );
            }
        }

        clear_subtree(&mut ctx.ui, self.left_axis_col);
        if has_left {
            mount_y_axis_labels(
                &mut ctx.ui,
                self.left_axis_col,
                &built.left_ticks,
                left_w,
                canvas_h,
                TextAlign::End,
            );
        }

        clear_subtree(&mut ctx.ui, self.right_axis_col);
        mount_y_axis_labels(
            &mut ctx.ui,
            self.right_axis_col,
            &built.right_ticks,
            right_w,
            canvas_h,
            TextAlign::Start,
        );

        clear_subtree(&mut ctx.ui, self.x_axis_row);
        let x_offset = if has_left { left_w + 1.0 } else { 0.0 };
        let total_w = x_offset + canvas_w + right_w + 1.0;
        let mut prev_right = f32::NEG_INFINITY;
        for tick in &built.x_ticks {
            let max_left = (total_w - X_TICK_LABEL_WIDTH_PX - 2.0).max(x_offset);
            let left = (x_offset + tick.x - X_TICK_LABEL_WIDTH_PX * 0.5).clamp(x_offset, max_left);
            if left < prev_right + 8.0 {
                continue;
            }
            prev_right = left + X_TICK_LABEL_WIDTH_PX;
            let mut style = ctx
                .ui
                .theme
                .text_style(TextRole::Micro, ctx.ui.theme.palette.text_muted);
            style.tabular_nums = true;
            style.align = TextAlign::Center;
            ctx.ui.mount_text_styled(
                self.x_axis_row,
                tick.text.clone(),
                style,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(left), px(4.0))
                    .width(px(X_TICK_LABEL_WIDTH_PX)),
            );
        }

        clear_subtree(&mut ctx.ui, self.tooltip_host);
        if let Some(tip) = built.tooltip {
            mount_clamped_tooltip(
                &mut ctx.ui,
                self.tooltip_host,
                PlotTooltipPlacement {
                    container_w: canvas_w,
                    container_h: canvas_h,
                    anchor_x: tip.anchor_x,
                    anchor_y: tip.anchor_y,
                },
                tip.title,
                &tip.lines,
            );
        }

        mark_root_layout_dirty(&mut ctx.ui);
    }

    fn render_chart_and_tooltip(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(series) = self.series.clone() else {
            return;
        };
        if series.is_empty() {
            return;
        }
        let plot_size = self.effective_plot_size(&ctx.ui);
        let canvas_w = plot_size.width.value();
        let canvas_h = plot_size.height.value();

        let built = build_chart(ChartBuildInput {
            metric: M::METRIC,
            series: &series,
            meta: self.active_meta.as_ref(),
            canvas_w,
            canvas_h,
            hovered_index: self.hovered_index,
            time_zone: self.last_time_zone,
            theme: &ctx.ui.theme,
            lang: &ctx.host.language,
        });

        ctx.ui.window.set_chart(self.chart_node, built.content);

        clear_subtree(&mut ctx.ui, self.tooltip_host);
        if let Some(tip) = built.tooltip {
            mount_clamped_tooltip(
                &mut ctx.ui,
                self.tooltip_host,
                PlotTooltipPlacement {
                    container_w: canvas_w,
                    container_h: canvas_h,
                    anchor_x: tip.anchor_x,
                    anchor_y: tip.anchor_y,
                },
                tip.title,
                &tip.lines,
            );
        }
        ctx.ui.window.mark_layout_dirty(self.tooltip_host);
        ctx.ui.window.mark_scene_dirty();
    }
}

fn mount_y_axis_labels(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    ticks: &[crate::chart::AxisTickLabel],
    col_w: f32,
    canvas_h: f32,
    align: TextAlign,
) {
    let mut last_bottom = -100.0f32;
    let label_w = (col_w - 8.0).max(24.0);
    let label_h = 14.0f32;
    for tick in ticks {
        let top = (tick.y - label_h * 0.5).clamp(1.0, (canvas_h - label_h - 1.0).max(1.0));
        if top < last_bottom + 2.0 {
            continue;
        }
        last_bottom = top + label_h;
        let mut style = ui
            .theme
            .text_style(TextRole::Micro, ui.theme.palette.text_muted);
        style.tabular_nums = true;
        style.align = align;
        ui.mount_text_styled(
            parent,
            tick.text.clone(),
            style,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(4.0), px(top))
                .width(px(label_w)),
        );
    }
}

fn wire_chart_events(
    ui: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<ChartAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                actions
                    .borrow_mut()
                    .push(ChartAction::PointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(ChartAction::PointerLeave);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    let h_target = Rc::clone(&handler);
    ui.window
        .on_event(plot_node, EventPhase::Target, move |ev, _| {
            (h_target.borrow_mut())(ev)
        });
    ui.window
        .on_event(plot_node, EventPhase::Bubble, move |ev, _| {
            (handler.borrow_mut())(ev)
        });
}

fn estimate_plot_size(viewport: LogicalSize, has_left_axis: bool) -> LogicalSize {
    let is_narrow = viewport.width.value() < NARROW_BREAKPOINT_PX;
    let left = if has_left_axis {
        if is_narrow {
            NARROW_LEFT_AXIS_WIDTH_PX + 1.0
        } else {
            LEFT_AXIS_WIDTH_PX + 1.0
        }
    } else {
        0.0
    };
    let right = if is_narrow {
        NARROW_RIGHT_AXIS_WIDTH_PX + 1.0
    } else {
        RIGHT_AXIS_WIDTH_PX + 1.0
    };
    let w = (viewport.width.value() - left - right - 16.0).max(120.0);
    let h = (viewport.height.value() - 36.0 - LEGEND_HEIGHT_PX - X_AXIS_HEIGHT_PX - 12.0).max(96.0);
    LogicalSize::new(px(w), px(h))
}

fn clear_subtree(ui: &mut UiContext<'_>, parent: NodeId) {
    ui.clear_children(parent);
}

fn mark_root_layout_dirty(ui: &mut UiContext<'_>) {
    let root = ui.root();
    ui.window.mark_layout_dirty(root);
    ui.window.mark_scene_dirty();
}

fn combined_catalog_gen(ctx: &WidgetContext<'_>) -> u64 {
    let host_gen = ctx.host.catalog.generation();
    let reader_gen = ctx
        .host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation());
    host_gen ^ reader_gen.rotate_left(17)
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

pub mod open_interest {
    pub use super::{OpenInterestMetric, OpenInterestWidget};
}

pub mod top_trader_account_ratio {
    pub use super::{TopTraderAccountRatioMetric, TopTraderAccountRatioWidget};
}

pub mod top_trader_position_ratio {
    pub use super::{TopTraderPositionRatioMetric, TopTraderPositionRatioWidget};
}

pub mod long_short_account_ratio {
    pub use super::{LongShortAccountRatioMetric, LongShortAccountRatioWidget};
}

pub mod taker_volume {
    pub use super::{TakerVolumeMetric, TakerVolumeWidget};
}
