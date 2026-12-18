use std::any::Any;

use i18n::t;
use market_model::{
    instrument::InstrumentSelection,
    market::TradeSide,
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueId, VenueMask, venues_supporting},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::scrollbar::OverlayScrollbarHandle, kit::icon::IconName, math::LogicalPoint,
    tree::NodeId,
};
use widget::{
    async_bridge::{StreamScope, WidgetChannel},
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
    status::{
        ACTION_SELECT_INSTRUMENT, LocalizedText, NoticeSpec, WidgetStatusState,
        venue_waiting_notice,
    },
    tab_strip::PaneTabStrip,
};

use crate::{
    config::{MarketTradesDisplayMode, MarketTradesTabConfig, MinNotionalFilter},
    engine::{
        ListingDisplayMeta, StreamLane, StreamScrollState, TradeEngine, format_trade_amount,
        format_trade_notional, format_trade_price, format_trade_time_ms,
    },
    flash::{FlashCandidate, TradeFlashTracker},
    stream::{MarketTradesError, TradeStreamEvent, resolve_listing_meta, spawn_trade_stream},
    view::{
        HoverCardLabels, HoverCardPayload, HoverTarget, MarketTradesHoverCard, MarketTradesView,
        SyncLaneParams, ViewAction, amount_column_label, effective_row_height,
        notional_column_label, price_column_label,
    },
};

const CHANNEL_CAPACITY: usize = 2_048;

#[derive(Clone, Debug)]
pub struct MarketTradesWarm {
    pub selection: InstrumentSelection,
    engine: TradeEngine,
    metadata: Option<ListingDisplayMeta>,
    primary_scroll: StreamScrollState,
    split_buy_scroll: StreamScrollState,
    split_sell_scroll: StreamScrollState,
    loaded_once: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActivePhase {
    SelectInstrument,
    MarketUnloaded(VenueId),
    Connecting,
    LoadingHistory,
    Ready,
    Empty,
    Failed(MarketTradesError),
}

struct MarketTradesBody {
    view: MarketTradesView,
    hover_card: MarketTradesHoverCard,
    streams: StreamScope<()>,
    channel: WidgetChannel<TradeStreamEvent>,
    active_selection: Option<InstrumentSelection>,
    engine: TradeEngine,
    flash: TradeFlashTracker,
    metadata: Option<ListingDisplayMeta>,
    phase: ActivePhase,
    loaded_once: bool,
    live_synced: bool,
    warm_fallback: Option<MarketTradesWarm>,
    primary_scroll: StreamScrollState,
    split_buy_scroll: StreamScrollState,
    split_sell_scroll: StreamScrollState,
    last_primary_cap: usize,
    last_split_buy_cap: usize,
    last_split_sell_cap: usize,
    pointer_hover: Option<(StreamLane, LogicalPoint)>,
    active_hover: Option<HoverTarget>,
    host_catalog_generation: u64,
    reader_catalog_generation: u64,
    venue_tracker_generation: u64,
    last_time_zone: UtcOffset,
    actions_scratch: Vec<ViewAction>,
    flash_candidates_scratch: Vec<FlashCandidate>,
}

pub struct MarketTradesWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    tabs: InstrumentTabs<MarketTradesTabConfig, MarketTradesWarm>,
    body: MarketTradesBody,
}

impl MarketTradesWidget {
    pub const fn tabs(&self) -> &InstrumentTabs<MarketTradesTabConfig, MarketTradesWarm> {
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

    pub fn flash_triggers_total(&self) -> u64 {
        self.body.flash.triggers_total()
    }

    pub fn flash_triggers_for(&self, lane: StreamLane) -> u64 {
        self.body.flash.triggers_for(lane)
    }

    pub fn flash_attenuated_total(&self) -> u64 {
        self.body.flash.attenuated_triggers_total()
    }

    pub const fn projection_rebuild_count(&self) -> u64 {
        self.body.engine.projection_rebuild_count()
    }

    pub fn hover_card_node(&self) -> Option<NodeId> {
        self.body.hover_card.root()
    }

    pub const fn active_hover(&self) -> Option<HoverTarget> {
        self.body.active_hover
    }

    pub const fn top_toolbar_node(&self) -> NodeId {
        self.body.view.top_toolbar()
    }

    pub const fn agg_button_node(&self) -> NodeId {
        self.body.view.agg_button()
    }

    pub const fn pressure_bar_nodes(&self) -> (NodeId, NodeId) {
        self.body.view.pressure_bars()
    }

    pub const fn single_header_nodes(&self) -> (NodeId, NodeId, NodeId) {
        self.body.view.single_header_nodes()
    }

    pub const fn split_header_nodes(&self, is_buy: bool) -> (NodeId, NodeId, NodeId) {
        self.body.view.split_header_nodes(is_buy)
    }

    pub const fn split_show_time(&self) -> bool {
        self.body.view.split_show_time()
    }

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.body.view.mode_segmented_node()
    }

    pub fn mode_button_node(&self, mode: MarketTradesDisplayMode) -> NodeId {
        self.body.view.mode_button_node(mode)
    }

    pub fn mode_glyph_node(&self, mode: MarketTradesDisplayMode) -> NodeId {
        self.body.view.mode_glyph_node(mode)
    }

    pub fn lane_slot_node(&self, lane: StreamLane) -> NodeId {
        self.body.view.lane_slot(lane)
    }

    pub fn lane_jump_pill_node(&self, lane: StreamLane) -> NodeId {
        self.body.view.lane_jump_pill(lane)
    }

    pub fn lane_scrollbar(&self, lane: StreamLane) -> &OverlayScrollbarHandle {
        self.body.view.lane_scrollbar(lane)
    }

    pub fn lane_row_cells(
        &self,
        lane: StreamLane,
        slot: usize,
    ) -> Option<(NodeId, NodeId, NodeId)> {
        self.body.view.lane_row_cells(lane, slot)
    }

    pub fn lane_row_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.body.view.lane_row_node(lane, slot)
    }

    pub fn lane_flash_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.body.view.lane_flash_node(lane, slot)
    }

    pub fn lane_volume_bar_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.body.view.lane_volume_bar_node(lane, slot)
    }

    pub fn lane_whale_accent_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.body.view.lane_whale_accent_node(lane, slot)
    }

    pub const fn scroll_state(&self, lane: StreamLane) -> StreamScrollState {
        match lane {
            StreamLane::Primary => self.body.primary_scroll,
            StreamLane::SplitBuy => self.body.split_buy_scroll,
            StreamLane::SplitSell => self.body.split_sell_scroll,
        }
    }

    pub fn buy_sell_ratios(&self) -> (f32, f32) {
        self.body.engine.buy_sell_ratios()
    }
}

impl Widget for MarketTradesWidget {
    type Config = InstrumentTabsConfig<MarketTradesTabConfig>;
    type Warm = InstrumentTabsWarm<MarketTradesWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.market_trades"),
        "widget.names.market_trades",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.market_trades")
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::MarketTrade,
    )))
    .with_min_size(260.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = MarketTradesBody::mount_view(init.body_slot, ctx);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(CapabilityId::MarketTrade),
            allow_duplicate_instruments: false,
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

impl MarketTradesBody {
    fn mount_view(body_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let view = MarketTradesView::mount(body_slot, &mut ctx.ui, &ctx.host.language);
        let hover_card = MarketTradesHoverCard::mount(&mut ctx.ui);
        Self {
            view,
            hover_card,
            streams: StreamScope::new(ctx.host.runtime.clone()),
            channel: WidgetChannel::new(CHANNEL_CAPACITY, ctx.host.dispatcher.clone()),
            active_selection: None,
            engine: TradeEngine::new(),
            flash: TradeFlashTracker::new(),
            metadata: None,
            phase: ActivePhase::SelectInstrument,
            loaded_once: false,
            live_synced: false,
            warm_fallback: None,
            primary_scroll: StreamScrollState::default(),
            split_buy_scroll: StreamScrollState::default(),
            split_sell_scroll: StreamScrollState::default(),
            last_primary_cap: 0,
            last_split_buy_cap: 0,
            last_split_sell_cap: 0,
            pointer_hover: None,
            active_hover: None,
            host_catalog_generation: ctx.host.catalog.generation(),
            reader_catalog_generation: current_reader_generation(ctx),
            venue_tracker_generation: ctx.host.venue_tracker_generation(),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            actions_scratch: Vec::with_capacity(16),
            flash_candidates_scratch: Vec::with_capacity(64),
        }
    }

    fn sync_tab_status(
        &self,
        tab: &mut InstrumentTabSlot<MarketTradesTabConfig, MarketTradesWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let lang = &ctx.host.language;
        let has_data = !self.engine.is_raw_empty();
        let (status, has_content) = match &self.phase {
            ActivePhase::SelectInstrument => (
                WidgetStatusState::Waiting(select_instrument_notice(lang)),
                false,
            ),
            ActivePhase::MarketUnloaded(venue) => (
                WidgetStatusState::Waiting(venue_waiting_notice(
                    *venue,
                    &ctx.host.venue_state(*venue),
                    ctx.host.needs_credentials(*venue),
                    lang,
                    Some((
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.common.switch_instrument"),
                    )),
                )),
                false,
            ),
            ActivePhase::Connecting => {
                if has_data {
                    (WidgetStatusState::Ready, true)
                } else {
                    (WidgetStatusState::Connecting, false)
                }
            }
            ActivePhase::LoadingHistory => {
                if has_data {
                    (WidgetStatusState::Ready, true)
                } else {
                    (WidgetStatusState::Loading, false)
                }
            }
            ActivePhase::Ready => (WidgetStatusState::Ready, true),
            ActivePhase::Empty => (WidgetStatusState::Waiting(empty_trades_notice()), false),
            ActivePhase::Failed(error) => (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_data,
            ),
        };
        let changed = tab.status != status || tab.has_content != has_content;
        tab.status = status;
        tab.has_content = has_content;
        if changed {
            ctx.set_status(tab.status.clone(), tab.has_content);
        }
    }

    fn start_active_selection(
        &mut self,
        tab: &mut InstrumentTabSlot<MarketTradesTabConfig, MarketTradesWarm>,
        ctx: &mut WidgetContext<'_>,
        keep_existing_store: bool,
    ) {
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        self.view.clear_actions();
        self.pointer_hover = None;
        self.active_hover = None;
        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
        self.view
            .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
        self.host_catalog_generation = ctx.host.catalog.generation();
        self.reader_catalog_generation = current_reader_generation(ctx);
        self.venue_tracker_generation = ctx.host.venue_tracker_generation();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        if !keep_existing_store {
            self.engine.clear();
            self.flash.clear();
            self.metadata = None;
            self.primary_scroll.reset();
            self.split_buy_scroll.reset();
            self.split_sell_scroll.reset();
            self.loaded_once = false;
            self.live_synced = false;
            self.warm_fallback = None;
            self.view
                .clear_content(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        } else {
            self.flash.clear_gates();
            self.live_synced = false;
        }

        let _ = self
            .engine
            .set_projection_config(tab.config.aggregate_trades, tab.config.min_notional);

        let Some(selection) = tab.selection.clone() else {
            self.active_selection = None;
            self.phase = ActivePhase::SelectInstrument;
            self.view
                .sync_toolbar(&mut ctx.ui, &ctx.host.language, &tab.config, true, true);
            self.view
                .sync_header(ctx.ui.window, &ctx.ui.theme, &ctx.host.language, None, true);
            self.sync_tab_status(tab, ctx);
            return;
        };

        self.active_selection = Some(selection.clone());

        if !keep_existing_store
            && let Some(warm) = tab.warm.take()
            && warm.selection == selection
        {
            self.engine = warm.engine.clone();
            let _ = self
                .engine
                .set_projection_config(tab.config.aggregate_trades, tab.config.min_notional);
            self.metadata = warm.metadata.clone();
            self.primary_scroll = warm.primary_scroll;
            self.split_buy_scroll = warm.split_buy_scroll;
            self.split_sell_scroll = warm.split_sell_scroll;
            self.loaded_once = warm.loaded_once;
            self.warm_fallback = Some(warm);
        }

        let (Some(catalog), Some(source)) = (
            ctx.host.service::<dyn CatalogReader>(),
            ctx.host.service::<dyn MarketDataSource>(),
        ) else {
            self.phase = ActivePhase::MarketUnloaded(selection.listing.route.venue);
            self.view
                .sync_toolbar(&mut ctx.ui, &ctx.host.language, &tab.config, false, true);
            self.view.sync_header(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                self.metadata.as_ref(),
                true,
            );
            self.sync_tab_status(tab, ctx);
            return;
        };

        match resolve_listing_meta(catalog.as_ref(), &selection) {
            Ok(meta) => {
                let meta_changed = self.metadata.as_ref() != Some(&meta);
                self.metadata = Some(meta);
                if meta_changed {
                    self.engine.update_metadata(self.metadata.as_ref());
                }
                self.update_hover_card_labels(ctx);
                self.view
                    .sync_toolbar(&mut ctx.ui, &ctx.host.language, &tab.config, false, true);
                self.view.sync_header(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    self.metadata.as_ref(),
                    true,
                );
                self.phase = ActivePhase::Connecting;
                self.sync_tab_status(tab, ctx);
                if !self.engine.is_raw_empty() {
                    self.render_body(tab, ctx, false, true, false);
                }
                let sender = self.channel.sender();
                spawn_trade_stream(&mut self.streams, source, selection, sender);
            }
            Err(error) => {
                self.phase = if error.is_market_unloaded() {
                    ActivePhase::MarketUnloaded(selection.listing.route.venue)
                } else {
                    ActivePhase::Failed(error)
                };
                self.view
                    .sync_toolbar(&mut ctx.ui, &ctx.host.language, &tab.config, false, true);
                self.view.sync_header(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    self.metadata.as_ref(),
                    true,
                );
                self.sync_tab_status(tab, ctx);
                if !self.engine.is_raw_empty()
                    && !matches!(self.phase, ActivePhase::MarketUnloaded(_))
                {
                    self.render_body(tab, ctx, false, true, false);
                }
            }
        }
    }

    fn lane_capacity(
        &self,
        tab: &InstrumentTabSlot<MarketTradesTabConfig, MarketTradesWarm>,
        ctx: &WidgetContext<'_>,
        lane: StreamLane,
    ) -> usize {
        let has_banner = tab.has_content && tab.status.is_failed();
        self.view
            .compute_lane_capacity(ctx.ui.window, &ctx.ui.theme, lane, has_banner)
    }

    fn render_body(
        &mut self,
        tab: &InstrumentTabSlot<MarketTradesTabConfig, MarketTradesWarm>,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        snap_pressure: bool,
        force_styles: bool,
    ) {
        self.view
            .set_display_mode(ctx.ui.window, &ctx.ui.theme, tab.config.display_mode);
        let split_time_toggled = self.view.sync_split_time_visibility(ctx.ui.window);
        let eff_force = force_styles || split_time_toggled;
        let precision = self.metadata.as_ref().map(|m| m.precision);
        let tz = self.last_time_zone;
        let scale = self.engine.scale_metrics();

        if tab.config.display_mode.is_split() {
            let buy_cap = self.lane_capacity(tab, ctx, StreamLane::SplitBuy);
            let sell_cap = self.lane_capacity(tab, ctx, StreamLane::SplitSell);
            self.last_split_buy_cap = buy_cap;
            self.last_split_sell_cap = sell_cap;
            self.split_buy_scroll
                .clamp_to(self.engine.buy_rows(), buy_cap);
            self.split_sell_scroll
                .clamp_to(self.engine.sell_rows(), sell_cap);
            self.view.sync_lane(
                &mut ctx.ui,
                &ctx.host.language,
                self.engine.buy_rows(),
                SyncLaneParams {
                    lane: StreamLane::SplitBuy,
                    scroll_offset: self.split_buy_scroll.offset,
                    missed_live_count: self.split_buy_scroll.missed_live_count,
                    cap: buy_cap,
                    precision,
                    tz_offset: tz,
                    scale,
                    allow_flash,
                    force_styles: eff_force,
                },
                &mut self.flash,
                &self.flash_candidates_scratch,
            );
            self.view.sync_lane(
                &mut ctx.ui,
                &ctx.host.language,
                self.engine.sell_rows(),
                SyncLaneParams {
                    lane: StreamLane::SplitSell,
                    scroll_offset: self.split_sell_scroll.offset,
                    missed_live_count: self.split_sell_scroll.missed_live_count,
                    cap: sell_cap,
                    precision,
                    tz_offset: tz,
                    scale,
                    allow_flash,
                    force_styles: eff_force,
                },
                &mut self.flash,
                &self.flash_candidates_scratch,
            );
        } else {
            let cap = self.lane_capacity(tab, ctx, StreamLane::Primary);
            self.last_primary_cap = cap;
            let rows = self
                .engine
                .rows_for_filter(tab.config.display_mode.side_filter());
            self.primary_scroll.clamp_to(rows, cap);
            self.view.sync_lane(
                &mut ctx.ui,
                &ctx.host.language,
                rows,
                SyncLaneParams {
                    lane: StreamLane::Primary,
                    scroll_offset: self.primary_scroll.offset,
                    missed_live_count: self.primary_scroll.missed_live_count,
                    cap,
                    precision,
                    tz_offset: tz,
                    scale,
                    allow_flash,
                    force_styles: eff_force,
                },
                &mut self.flash,
                &self.flash_candidates_scratch,
            );
        }

        let (buy_r, sell_r) = self.engine.buy_sell_ratios();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        self.view.sync_pressure_bar(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            buy_r,
            sell_r,
            snap_pressure || reduce_motion,
        );
    }

    fn sync_hover(
        &mut self,
        tab: &InstrumentTabSlot<MarketTradesTabConfig, MarketTradesWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if !tab.has_content || self.engine.is_raw_empty() {
            self.active_hover = None;
            self.view
                .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        }

        let hit = self.pointer_hover.and_then(|(lane, pos)| {
            let (rows, scroll_offset) = match lane {
                StreamLane::Primary => (
                    self.engine
                        .rows_for_filter(tab.config.display_mode.side_filter()),
                    self.primary_scroll.offset,
                ),
                StreamLane::SplitBuy => (self.engine.buy_rows(), self.split_buy_scroll.offset),
                StreamLane::SplitSell => (self.engine.sell_rows(), self.split_sell_scroll.offset),
            };
            self.view
                .hit_test_hover(ctx.ui.window, &ctx.ui.theme, lane, pos, scroll_offset, rows)
        });

        let Some((target, _row_rect)) = hit else {
            self.active_hover = None;
            self.view
                .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        };

        let row = match target.lane {
            StreamLane::Primary => self
                .engine
                .rows_for_filter(tab.config.display_mode.side_filter())
                .get(target.index)
                .copied(),
            StreamLane::SplitBuy => self.engine.buy_rows().get(target.index).copied(),
            StreamLane::SplitSell => self.engine.sell_rows().get(target.index).copied(),
        };
        let Some(row) = row else {
            self.active_hover = None;
            self.view
                .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        };

        self.active_hover = Some(target);
        self.view
            .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, Some((target, row.side)));

        self.update_hover_card_labels(ctx);
        let lang = &ctx.host.language;
        let precision = self.metadata.as_ref().map(|m| m.precision);
        let is_whale = self.engine.scale_metrics().is_whale(row.qty_f64);
        let side_text = match row.side {
            TradeSide::Buy => lang.text("widget.market_trades.side_buy"),
            TradeSide::Sell => lang.text("widget.market_trades.side_sell"),
        };
        let fills_text = t!(
            lang.translate(),
            "widget.market_trades.fills_count",
            count = row.fill_count
        );
        let payload = HoverCardPayload {
            side: row.side,
            side_text,
            is_whale,
            whale_badge_text: lang.text("widget.market_trades.whale_badge"),
            price: format_trade_price(row.price, precision),
            amount: format_trade_amount(row.quantity, precision),
            notional: format_trade_notional(row.notional, precision),
            time: format_trade_time_ms(row.timestamp, self.last_time_zone),
            fills: fills_text,
        };
        let anchor = self
            .view
            .lane_row_node(target.lane, target.visible_slot)
            .unwrap_or(self.view.body_root());
        self.hover_card.show(&mut ctx.ui, anchor, payload);
    }

    fn update_hover_card_labels(&mut self, ctx: &mut WidgetContext<'_>) {
        let lang = &ctx.host.language;
        let meta = self.metadata.as_ref();
        self.hover_card.update_labels(
            ctx.ui.window,
            &ctx.ui.theme,
            HoverCardLabels {
                price: price_column_label(meta, lang),
                amount: amount_column_label(meta, lang),
                notional: notional_column_label(meta, lang),
                time: lang.text("common.time"),
                fills: lang.text("widget.market_trades.fills"),
            },
        );
    }
}

impl InstrumentTabBehavior for MarketTradesBody {
    type TabConfig = MarketTradesTabConfig;
    type TabWarm = MarketTradesWarm;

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
            return scope.capabilities.contains(CapabilityId::MarketTrade);
        }
        venues_supporting(CapabilityId::MarketTrade).contains(&selection.listing.route.venue)
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.start_active_selection(tab, ctx, false);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        self.view.clear_actions();
        self.pointer_hover = None;
        self.active_hover = None;
        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
        self.view
            .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);

        if let Some(selection) = self.active_selection.take()
            && tab.selection.as_ref() == Some(&selection)
        {
            if self.live_synced
                && (!self.engine.is_raw_empty() || self.metadata.is_some() || self.loaded_once)
            {
                tab.warm = Some(MarketTradesWarm {
                    selection,
                    engine: std::mem::take(&mut self.engine),
                    metadata: self.metadata.take(),
                    primary_scroll: self.primary_scroll,
                    split_buy_scroll: self.split_buy_scroll,
                    split_sell_scroll: self.split_sell_scroll,
                    loaded_once: self.loaded_once,
                });
            } else if let Some(warm) = self.warm_fallback.take() {
                tab.warm = Some(warm);
            } else if !self.engine.is_raw_empty() || self.metadata.is_some() || self.loaded_once {
                tab.warm = Some(MarketTradesWarm {
                    selection,
                    engine: std::mem::take(&mut self.engine),
                    metadata: self.metadata.take(),
                    primary_scroll: self.primary_scroll,
                    split_buy_scroll: self.split_buy_scroll,
                    split_sell_scroll: self.split_sell_scroll,
                    loaded_once: self.loaded_once,
                });
            }
        } else {
            self.engine.clear();
            self.metadata = None;
            self.warm_fallback = None;
        }

        self.flash.clear();
        self.loaded_once = false;
        self.live_synced = false;
        self.primary_scroll.reset();
        self.split_buy_scroll.reset();
        self.split_sell_scroll.reset();
        self.view
            .clear_content(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let current_host_gen = ctx.host.catalog.generation();
        let current_reader_gen = current_reader_generation(ctx);
        let current_venue_gen = ctx.host.venue_tracker_generation();
        let catalog_changed = current_host_gen != self.host_catalog_generation
            || current_reader_gen != self.reader_catalog_generation;
        let venue_changed = current_venue_gen != self.venue_tracker_generation;
        if catalog_changed || venue_changed {
            self.host_catalog_generation = current_host_gen;
            self.reader_catalog_generation = current_reader_gen;
            self.venue_tracker_generation = current_venue_gen;
            if let Some(sel) = active_tab.selection.as_ref() {
                let route_loaded = ctx.host.service::<dyn CatalogReader>().is_some_and(|cat| {
                    let snap = cat.snapshot();
                    snap.is_route_loaded(&sel.listing.route) && snap.get(&sel.listing).is_some()
                });
                if !route_loaded {
                    if !matches!(self.phase, ActivePhase::MarketUnloaded(_)) {
                        self.streams.stop_all();
                        let _ = self.channel.advance_epoch();
                        self.pointer_hover = None;
                        self.active_hover = None;
                        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
                        self.view
                            .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
                        self.phase = ActivePhase::MarketUnloaded(sel.listing.route.venue);
                    }
                    self.sync_tab_status(active_tab, ctx);
                    return;
                } else if matches!(self.phase, ActivePhase::MarketUnloaded(_))
                    || (catalog_changed && matches!(self.phase, ActivePhase::Failed(_)))
                {
                    let keep = !matches!(self.phase, ActivePhase::MarketUnloaded(_))
                        && !self.engine.is_raw_empty();
                    self.start_active_selection(active_tab, ctx, keep);
                    return;
                }
            } else if !matches!(self.phase, ActivePhase::SelectInstrument) {
                self.phase = ActivePhase::SelectInstrument;
                self.sync_tab_status(active_tab, ctx);
                return;
            }
        }

        let mut toolbar_dirty = false;
        let mut mode_dirty = false;
        let mut projection_dirty = false;
        let mut scroll_dirty = false;
        let mut hover_dirty = false;
        let mut tz_dirty = false;

        self.actions_scratch.clear();
        self.view.drain_actions(&mut self.actions_scratch);
        let actions = std::mem::take(&mut self.actions_scratch);
        let row_h = effective_row_height(ctx.ui.window, &ctx.ui.theme);

        for action in &actions {
            match *action {
                ViewAction::SelectDisplayMode(mode) => {
                    if active_tab.config.display_mode != mode {
                        active_tab.config.display_mode = mode;
                        ctx.mark_config_dirty();
                        self.primary_scroll.reset();
                        self.split_buy_scroll.reset();
                        self.split_sell_scroll.reset();
                        self.flash.clear_gates();
                        self.pointer_hover = None;
                        self.active_hover = None;
                        mode_dirty = true;
                        hover_dirty = true;
                    }
                    toolbar_dirty = true;
                }
                ViewAction::ToggleAggregate => {
                    active_tab.config.aggregate_trades = !active_tab.config.aggregate_trades;
                    ctx.mark_config_dirty();
                    let _ = self.engine.set_projection_config(
                        active_tab.config.aggregate_trades,
                        active_tab.config.min_notional,
                    );
                    self.primary_scroll.reset();
                    self.split_buy_scroll.reset();
                    self.split_sell_scroll.reset();
                    self.flash.clear_gates();
                    projection_dirty = true;
                    toolbar_dirty = true;
                    hover_dirty = true;
                }
                ViewAction::SelectMinNotional(idx) => {
                    if let Some(&filter) = MinNotionalFilter::ALL.get(idx)
                        && active_tab.config.min_notional != filter
                    {
                        active_tab.config.min_notional = filter;
                        ctx.mark_config_dirty();
                        let _ = self.engine.set_projection_config(
                            active_tab.config.aggregate_trades,
                            active_tab.config.min_notional,
                        );
                        self.primary_scroll.reset();
                        self.split_buy_scroll.reset();
                        self.split_sell_scroll.reset();
                        self.flash.clear_gates();
                        projection_dirty = true;
                        hover_dirty = true;
                    }
                    toolbar_dirty = true;
                }
                ViewAction::Scroll(lane, delta_y) => {
                    if active_tab.has_content && !self.engine.is_raw_empty() {
                        let step = ((delta_y.abs() / row_h).round() as isize).max(1);
                        let signed_step = if delta_y > 0.0 { step } else { -step };
                        let cap = self.lane_capacity(active_tab, ctx, lane);
                        let changed = match lane {
                            StreamLane::Primary => {
                                let rows = self
                                    .engine
                                    .rows_for_filter(active_tab.config.display_mode.side_filter());
                                self.primary_scroll.scroll_by(rows, cap, signed_step)
                            }
                            StreamLane::SplitBuy => self.split_buy_scroll.scroll_by(
                                self.engine.buy_rows(),
                                cap,
                                signed_step,
                            ),
                            StreamLane::SplitSell => self.split_sell_scroll.scroll_by(
                                self.engine.sell_rows(),
                                cap,
                                signed_step,
                            ),
                        };
                        if changed {
                            scroll_dirty = true;
                            hover_dirty = true;
                        }
                    }
                }
                ViewAction::SetScroll(lane, next_off) => {
                    if active_tab.has_content && !self.engine.is_raw_empty() {
                        let cap = self.lane_capacity(active_tab, ctx, lane);
                        let changed = match lane {
                            StreamLane::Primary => {
                                let rows = self
                                    .engine
                                    .rows_for_filter(active_tab.config.display_mode.side_filter());
                                let prev = self.primary_scroll.offset;
                                self.primary_scroll.offset = next_off;
                                self.primary_scroll.clamp_to(rows, cap);
                                self.primary_scroll.offset != prev
                            }
                            StreamLane::SplitBuy => {
                                let rows = self.engine.buy_rows();
                                let prev = self.split_buy_scroll.offset;
                                self.split_buy_scroll.offset = next_off;
                                self.split_buy_scroll.clamp_to(rows, cap);
                                self.split_buy_scroll.offset != prev
                            }
                            StreamLane::SplitSell => {
                                let rows = self.engine.sell_rows();
                                let prev = self.split_sell_scroll.offset;
                                self.split_sell_scroll.offset = next_off;
                                self.split_sell_scroll.clamp_to(rows, cap);
                                self.split_sell_scroll.offset != prev
                            }
                        };
                        if changed {
                            scroll_dirty = true;
                            hover_dirty = true;
                        }
                    }
                }
                ViewAction::JumpToLatest(lane) => {
                    let was_paused = match lane {
                        StreamLane::Primary => {
                            let p = self.primary_scroll.is_paused();
                            self.primary_scroll.reset();
                            p
                        }
                        StreamLane::SplitBuy => {
                            let p = self.split_buy_scroll.is_paused();
                            self.split_buy_scroll.reset();
                            p
                        }
                        StreamLane::SplitSell => {
                            let p = self.split_sell_scroll.is_paused();
                            self.split_sell_scroll.reset();
                            p
                        }
                    };
                    if was_paused {
                        scroll_dirty = true;
                        hover_dirty = true;
                    }
                }
                ViewAction::HoverMove(lane, pos) => {
                    let changed = self.pointer_hover.is_none_or(|(prev_l, prev_p)| {
                        prev_l != lane
                            || (prev_p.x.value() - pos.x.value()).abs() > 0.25
                            || (prev_p.y.value() - pos.y.value()).abs() > 0.25
                    });
                    if changed {
                        self.pointer_hover = Some((lane, pos));
                        hover_dirty = true;
                    }
                }
                ViewAction::HoverLeave(lane) => {
                    if self.pointer_hover.is_some_and(|(l, _)| l == lane) {
                        self.pointer_hover = None;
                        hover_dirty = true;
                    }
                }
            }
        }
        self.actions_scratch = actions;

        if mode_dirty {
            self.view.set_display_mode(
                ctx.ui.window,
                &ctx.ui.theme,
                active_tab.config.display_mode,
            );
        }

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            if !self.engine.is_raw_empty() {
                tz_dirty = true;
                if self.pointer_hover.is_some() {
                    hover_dirty = true;
                }
            }
        }

        self.flash_candidates_scratch.clear();
        let mut data_changed = false;
        let mut live_flash = false;
        let mut fresh_history = false;

        let events = self.channel.drain_events();
        if !events.is_empty() && self.active_selection.is_some() {
            let mut merged_live = Vec::new();
            for event in events {
                match event {
                    TradeStreamEvent::LoadingHistory => {
                        if !matches!(self.phase, ActivePhase::Ready) {
                            self.phase = ActivePhase::LoadingHistory;
                        }
                    }
                    TradeStreamEvent::HistoryLoaded { history, buffered } => {
                        merged_live.clear();
                        self.engine.replace_with_history_and_live(
                            &history,
                            &buffered,
                            self.metadata.as_ref(),
                        );
                        self.loaded_once = true;
                        self.live_synced = true;
                        self.warm_fallback = None;
                        self.flash.clear_gates();
                        self.primary_scroll.reset();
                        self.split_buy_scroll.reset();
                        self.split_sell_scroll.reset();
                        fresh_history = true;
                        if self.engine.is_raw_empty() {
                            self.phase = ActivePhase::Empty;
                            self.view.clear_content(
                                ctx.ui.window,
                                &ctx.ui.theme,
                                &ctx.host.language,
                            );
                        } else {
                            self.phase = ActivePhase::Ready;
                            data_changed = true;
                        }
                    }
                    TradeStreamEvent::LiveBatch(mut batch) => {
                        merged_live.append(&mut batch);
                    }
                    TradeStreamEvent::Failed(error) => {
                        if error.is_market_unloaded() {
                            self.streams.stop_all();
                            let _ = self.channel.advance_epoch();
                            let venue = active_tab
                                .selection
                                .as_ref()
                                .map_or(VenueId::Binance, |s| s.listing.route.venue);
                            self.phase = ActivePhase::MarketUnloaded(venue);
                        } else {
                            self.phase = ActivePhase::Failed(error);
                        }
                    }
                }
            }

            if !merged_live.is_empty() {
                let outcome = self.engine.ingest_live_batch(
                    &merged_live,
                    self.metadata.as_ref(),
                    &mut self.flash_candidates_scratch,
                );
                if outcome.changed {
                    self.loaded_once = true;
                    self.live_synced = true;
                    self.warm_fallback = None;
                    self.phase = ActivePhase::Ready;
                    data_changed = true;
                    live_flash = !fresh_history;

                    if active_tab.config.display_mode.is_split() {
                        let buy_cap = self.lane_capacity(active_tab, ctx, StreamLane::SplitBuy);
                        let sell_cap = self.lane_capacity(active_tab, ctx, StreamLane::SplitSell);
                        self.split_buy_scroll.reconcile_after_batch(
                            self.engine.buy_rows(),
                            buy_cap,
                            outcome.buys,
                        );
                        self.split_sell_scroll.reconcile_after_batch(
                            self.engine.sell_rows(),
                            sell_cap,
                            outcome.sells,
                        );
                    } else {
                        let cap = self.lane_capacity(active_tab, ctx, StreamLane::Primary);
                        let (rows, delta) = match active_tab.config.display_mode.side_filter() {
                            None => (self.engine.unified_rows(), outcome.unified),
                            Some(TradeSide::Buy) => (self.engine.buy_rows(), outcome.buys),
                            Some(TradeSide::Sell) => (self.engine.sell_rows(), outcome.sells),
                        };
                        self.primary_scroll.reconcile_after_batch(rows, cap, delta);
                    }
                }
            }
        }

        self.sync_tab_status(active_tab, ctx);

        let split_time_changed = self.view.sync_split_time_visibility(ctx.ui.window);
        let geom_changed = self.view.geometry_changed(ctx.ui.window, &ctx.ui.theme);
        let caps_changed = if active_tab.config.display_mode.is_split() {
            let bc = self.lane_capacity(active_tab, ctx, StreamLane::SplitBuy);
            let sc = self.lane_capacity(active_tab, ctx, StreamLane::SplitSell);
            bc != self.last_split_buy_cap || sc != self.last_split_sell_cap
        } else {
            let pc = self.lane_capacity(active_tab, ctx, StreamLane::Primary);
            pc != self.last_primary_cap
        };

        let should_render = active_tab.has_content
            && !self.engine.is_raw_empty()
            && (data_changed
                || mode_dirty
                || projection_dirty
                || scroll_dirty
                || tz_dirty
                || geom_changed
                || caps_changed
                || split_time_changed);

        if should_render {
            let allow_flash = live_flash && !projection_dirty && !mode_dirty && !fresh_history;
            let snap_pressure = fresh_history || geom_changed || mode_dirty || projection_dirty;
            self.render_body(
                active_tab,
                ctx,
                allow_flash,
                snap_pressure,
                split_time_changed,
            );
            if self.pointer_hover.is_some() {
                hover_dirty = true;
            }
        }

        if toolbar_dirty {
            self.view.sync_toolbar(
                &mut ctx.ui,
                &ctx.host.language,
                &active_tab.config,
                active_tab.selection.is_none(),
                false,
            );
        }

        if hover_dirty || geom_changed {
            self.sync_hover(active_tab, ctx);
        }
    }

    fn retry_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let keep = !self.engine.is_raw_empty();
        self.start_active_selection(active_tab, ctx, keep);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.sync_tab_status(active_tab, ctx);
        ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.view
            .apply_theme_and_locale(&mut ctx.ui, &ctx.host.language, self.metadata.as_ref());
        self.hover_card.apply_theme(ctx.ui.window, &ctx.ui.theme);
        self.update_hover_card_labels(ctx);
        self.view.sync_toolbar(
            &mut ctx.ui,
            &ctx.host.language,
            &active_tab.config,
            active_tab.selection.is_none(),
            true,
        );
        if !self.engine.is_raw_empty() {
            self.render_body(active_tab, ctx, false, true, true);
        }
        self.sync_hover(active_tab, ctx);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        self.active_selection = None;
        self.engine.clear();
        self.flash.clear();
        self.metadata = None;
        self.hover_card.unmount(ctx.ui.window);
    }
}

fn select_instrument_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.market_trades.select_instrument_prompt");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean))
        .with_icon(Some(IconName::Activity))
        .with_primary_action(
            ACTION_SELECT_INSTRUMENT,
            LocalizedText::key("widget.market_trades.select_instrument"),
        )
}

fn empty_trades_notice() -> NoticeSpec {
    NoticeSpec::new(LocalizedText::key("common.no_data")).with_icon(Some(IconName::Activity))
}

fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}

fn current_reader_generation(ctx: &WidgetContext<'_>) -> u64 {
    ctx.host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation())
}
