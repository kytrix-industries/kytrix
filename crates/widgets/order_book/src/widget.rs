use std::{any::Any, cell::Cell};

use data_core::{
    decimal::{Decimal, format_decimal_places},
    error::LocalizedError as _,
};
use i18n::t;
use market_model::{
    error::MarketError,
    instrument::InstrumentSelection,
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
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
    services::WidgetHost,
    status::{
        ACTION_SELECT_INSTRUMENT, FailureSpec, LocalizedText, NoticeSpec, WidgetStatusState,
        venue_waiting_notice,
    },
    tab_strip::PaneTabStrip,
};

use crate::{
    book::{
        BookSide, GroupedBookSnapshot, ListingDisplayMeta, OrderBookEngine, OrderBookWarm,
        QuantityUnitLabel, format_mid_price_places, format_notional,
    },
    config::{OrderBookDisplayMode, OrderBookTabConfig},
    depth::{AdaptiveDepthState, DepthLadder},
    flash::DepthFlashTracker,
    grouping::{AdaptiveGroupingState, StepLadder},
    sync::{OrderBookError, SyncEvent, resolve_listing_meta, run_order_book_stream},
    view::{HoverTarget, OrderBookHoverCard, OrderBookView, ToolbarSyncParams, ViewAction},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitingKind {
    SelectInstrument,
    MarketUnloaded(VenueId),
    NoData,
}

struct OrderBookBody {
    view: OrderBookView,
    hover_card: OrderBookHoverCard,
    channel: WidgetChannel<SyncEvent>,
    streams: StreamScope<()>,
    book: OrderBookEngine,
    flash: DepthFlashTracker,
    grouping: AdaptiveGroupingState,
    depth: AdaptiveDepthState,
    active_meta: Option<ListingDisplayMeta>,
    displayed: GroupedBookSnapshot,
    has_displayed: bool,
    warm_fallback: Option<OrderBookWarm>,
    live_synced: bool,
    asks_scroll_offset: usize,
    bids_scroll_offset: usize,
    last_asks_cap: usize,
    last_bids_cap: usize,
    pointer_hover: Option<(BookSide, LogicalPoint)>,
    active_hover: Option<HoverTarget>,
    seen_host_catalog_gen: u64,
    seen_reader_catalog_gen: u64,
    seen_venue_tracker_gen: u64,
    waiting_kind: Option<WaitingKind>,
    last_error: Option<OrderBookError>,
    sanitized_dirty: Cell<bool>,
    pending_config_dirty: bool,
    actions_scratch: Vec<ViewAction>,
    regroup_count: u64,
}

pub struct OrderBookWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    tabs: InstrumentTabs<OrderBookTabConfig, OrderBookWarm>,
    body: OrderBookBody,
}

impl OrderBookWidget {
    pub const fn tabs(&self) -> &InstrumentTabs<OrderBookTabConfig, OrderBookWarm> {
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

    pub const fn regroup_count(&self) -> u64 {
        self.body.regroup_count
    }

    pub const fn toolbar_rebuilds(&self) -> u64 {
        self.body.view.toolbar_rebuilds()
    }

    pub const fn displayed_step_ladder(&self) -> StepLadder {
        self.body.grouping.displayed_ladder()
    }

    pub const fn effective_min_step(&self) -> Decimal {
        self.body.grouping.effective_min()
    }

    pub const fn displayed_depth_ladder(&self) -> DepthLadder {
        self.body.depth.displayed_ladder()
    }

    pub fn active_window_size(&self, config_window: Option<usize>) -> usize {
        self.body.depth.active_window(config_window)
    }

    pub fn flash_triggers_total(&self) -> u64 {
        self.body.flash.triggers_total()
    }

    pub fn flash_triggers_for(&self, side: BookSide) -> u64 {
        self.body.flash.triggers_for(side)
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

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.body.view.mode_segmented_node()
    }

    pub fn mode_button_node(&self, mode: OrderBookDisplayMode) -> NodeId {
        self.body.view.mode_button_node(mode)
    }

    pub fn mode_glyph_node(&self, mode: OrderBookDisplayMode) -> NodeId {
        self.body.view.mode_glyph_node(mode)
    }

    pub const fn mid_bar_node(&self) -> NodeId {
        self.body.view.mid_bar()
    }

    pub const fn imbalance_bid_bar_node(&self) -> NodeId {
        self.body.view.imbalance_bid_bar()
    }

    pub const fn imbalance_ask_bar_node(&self) -> NodeId {
        self.body.view.imbalance_ask_bar()
    }

    pub fn side_bar_node(&self, side: BookSide, slot: usize) -> Option<NodeId> {
        self.body.view.side_bar_node(side, slot)
    }

    pub fn side_row_node(&self, side: BookSide, slot: usize) -> Option<NodeId> {
        self.body.view.side_row_node(side, slot)
    }

    pub fn hover_nodes(&self, side: BookSide) -> (NodeId, NodeId, NodeId) {
        self.body.view.hover_nodes(side)
    }

    pub fn side_scrollbar(&self, side: BookSide) -> &OverlayScrollbarHandle {
        self.body.view.side_scrollbar(side)
    }

    pub fn side_scroll_offset(&self, side: BookSide) -> usize {
        match side {
            BookSide::Ask => self.body.asks_scroll_offset,
            BookSide::Bid => self.body.bids_scroll_offset,
        }
    }
}

impl Widget for OrderBookWidget {
    type Config = InstrumentTabsConfig<OrderBookTabConfig>;
    type Warm = InstrumentTabsWarm<OrderBookWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.order_book"),
        "widget.names.order_book",
        WidgetCategory::Market,
        IconName::Layers,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.order_book")
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::OrderBook,
    )))
    .with_min_size(260.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = OrderBookBody::mount_view(init.body_slot, ctx);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(CapabilityId::OrderBook),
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

impl OrderBookBody {
    fn mount_view(body_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let view = OrderBookView::mount(body_slot, &mut ctx.ui, &ctx.host.language);
        let hover_card = OrderBookHoverCard::mount(&mut ctx.ui);
        Self {
            view,
            hover_card,
            channel: WidgetChannel::new(256, ctx.host.dispatcher.clone()),
            streams: StreamScope::new(ctx.host.runtime.clone()),
            book: OrderBookEngine::new(),
            flash: DepthFlashTracker::new(),
            grouping: AdaptiveGroupingState::default(),
            depth: AdaptiveDepthState::default(),
            active_meta: None,
            displayed: GroupedBookSnapshot::default(),
            has_displayed: false,
            warm_fallback: None,
            live_synced: false,
            asks_scroll_offset: 0,
            bids_scroll_offset: 0,
            last_asks_cap: 0,
            last_bids_cap: 0,
            pointer_hover: None,
            active_hover: None,
            seen_host_catalog_gen: ctx.host.catalog.generation(),
            seen_reader_catalog_gen: current_reader_generation(ctx),
            seen_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            waiting_kind: None,
            last_error: None,
            sanitized_dirty: Cell::new(false),
            pending_config_dirty: false,
            actions_scratch: Vec::with_capacity(16),
            regroup_count: 0,
        }
    }

    fn sync_toolbar_for_tab(
        &mut self,
        tab: &InstrumentTabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &mut WidgetContext<'_>,
        force: bool,
    ) {
        let disabled = tab.selection.is_none();
        let (ladder, active_step, depth_ladder, active_window) =
            if disabled || self.active_meta.is_none() {
                (StepLadder::empty(), None, DepthLadder::empty(), 0)
            } else {
                (
                    self.grouping.displayed_ladder(),
                    Some(self.grouping.active_step(tab.config.price_step)),
                    self.depth.displayed_ladder(),
                    self.depth.active_window(tab.config.window_size),
                )
            };
        self.view.sync_toolbar(
            &mut ctx.ui,
            &ctx.host.language,
            ToolbarSyncParams {
                config: &tab.config,
                ladder,
                active_step,
                depth_ladder,
                active_window,
                disabled,
                force,
            },
        );
    }
    fn current_capacities(
        &self,
        tab: &InstrumentTabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &WidgetContext<'_>,
    ) -> (usize, usize) {
        let has_banner = tab.has_content && tab.status.is_failed();
        let active_window = self.depth.active_window(tab.config.window_size);
        self.view
            .compute_side_capacities(ctx.ui.window, &ctx.ui.theme, active_window, has_banner)
    }

    fn render_body(
        &mut self,
        tab: &InstrumentTabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        snap_widths: bool,
        force_styles: bool,
    ) {
        self.view
            .set_display_mode(ctx.ui.window, &ctx.ui.theme, tab.config.display_mode);
        let (asks_cap, bids_cap) = self.current_capacities(tab, ctx);
        self.last_asks_cap = asks_cap;
        self.last_bids_cap = bids_cap;

        self.asks_scroll_offset = self
            .asks_scroll_offset
            .min(self.displayed.asks.len().saturating_sub(asks_cap));
        self.bids_scroll_offset = self
            .bids_scroll_offset
            .min(self.displayed.bids.len().saturating_sub(bids_cap));

        self.view.sync_book(
            &mut ctx.ui,
            &ctx.host.language,
            &self.displayed,
            self.active_meta.as_ref(),
            &mut self.flash,
            self.asks_scroll_offset,
            self.bids_scroll_offset,
            asks_cap,
            bids_cap,
            allow_flash,
            snap_widths,
            force_styles,
        );
    }

    fn sync_hover(
        &mut self,
        tab: &InstrumentTabSlot<OrderBookTabConfig, OrderBookWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if !tab.has_content || !self.has_displayed || self.displayed.is_empty {
            self.active_hover = None;
            self.view.sync_hover_overlays(
                ctx.ui.window,
                &ctx.ui.theme,
                None,
                &self.displayed,
                self.asks_scroll_offset,
                self.bids_scroll_offset,
            );
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        }

        let hit = self.pointer_hover.and_then(|(side, pos)| {
            let scroll = match side {
                BookSide::Ask => self.asks_scroll_offset,
                BookSide::Bid => self.bids_scroll_offset,
            };
            self.view.hit_test_hover(
                ctx.ui.window,
                &ctx.ui.theme,
                side,
                pos,
                scroll,
                self.displayed.side_levels(side).len(),
            )
        });

        let Some((target, _row_rect)) = hit else {
            self.active_hover = None;
            self.view.sync_hover_overlays(
                ctx.ui.window,
                &ctx.ui.theme,
                None,
                &self.displayed,
                self.asks_scroll_offset,
                self.bids_scroll_offset,
            );
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        };

        self.active_hover = Some(target);
        self.view.sync_hover_overlays(
            ctx.ui.window,
            &ctx.ui.theme,
            Some(target),
            &self.displayed,
            self.asks_scroll_offset,
            self.bids_scroll_offset,
        );

        let Some(summary) = self.displayed.range_summary(target.side, target.rank) else {
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        };

        self.update_hover_card_labels(ctx);
        let avg_places = self
            .displayed
            .step_places
            .max(self.displayed.tick_places)
            .min(8);
        let avg_text = format_mid_price_places(summary.avg_price.round_dp(avg_places), avg_places);
        let sum_text = format_decimal_places(summary.sum_amount, self.displayed.qty_places);
        let total_text = format_notional(summary.sum_notional, self.displayed.tick_places);

        let anchor = self
            .view
            .side_row_node(target.side, target.visible_slot)
            .unwrap_or(self.view.body_root());
        self.hover_card.show(
            &mut ctx.ui,
            anchor,
            target.side,
            avg_text,
            sum_text,
            total_text,
        );
    }

    fn update_hover_card_labels(&mut self, ctx: &mut WidgetContext<'_>) {
        let lang = &ctx.host.language;
        let tr = lang.translate();
        let avg_label = lang.text("widget.order_book.avg_price");
        let (sum_label, total_label) = match &self.active_meta {
            Some(meta) => {
                let unit_text = match &meta.amount_unit {
                    QuantityUnitLabel::Asset(code) => code.clone(),
                    QuantityUnitLabel::Contracts => lang.text("widget.order_book.contracts_unit"),
                    QuantityUnitLabel::OutcomeTokens => {
                        lang.text("widget.order_book.outcome_tokens_unit")
                    }
                };
                (
                    t!(tr, "widget.order_book.sum_amount", unit = unit_text),
                    t!(tr, "widget.order_book.sum_total", unit = meta.quote_label),
                )
            }
            None => (lang.text("common.amount"), SmolStr::new_static("Total")),
        };
        self.hover_card.update_labels(
            ctx.ui.window,
            &ctx.ui.theme,
            avg_label,
            sum_label,
            total_label,
        );
    }

    fn set_waiting(
        &mut self,
        tab: &mut InstrumentTabSlot<OrderBookTabConfig, OrderBookWarm>,
        kind: WaitingKind,
        ctx: &mut WidgetContext<'_>,
    ) {
        let notice = match kind {
            WaitingKind::SelectInstrument => {
                let desc = strip_html_tags(&ctx.text("widget.order_book.select_instrument_prompt"));
                NoticeSpec::new(LocalizedText::key("widget.order_book.select_instrument"))
                    .with_description(LocalizedText::literal(desc))
                    .with_icon(Some(IconName::Layers))
                    .with_primary_action(
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.order_book.select_instrument"),
                    )
            }
            WaitingKind::MarketUnloaded(venue) => venue_waiting_notice(
                venue,
                &ctx.host.venue_state(venue),
                ctx.host.needs_credentials(venue),
                &ctx.host.language,
                Some((
                    ACTION_SELECT_INSTRUMENT,
                    LocalizedText::key("widget.common.switch_instrument"),
                )),
            ),
            WaitingKind::NoData => NoticeSpec::new(LocalizedText::key("common.no_data"))
                .with_icon(Some(IconName::Layers)),
        };
        self.waiting_kind = Some(kind);
        self.last_error = None;
        tab.status = WidgetStatusState::Waiting(notice);
        tab.has_content = false;
        ctx.set_status(tab.status.clone(), tab.has_content);
    }

    fn set_error(
        &mut self,
        tab: &mut InstrumentTabSlot<OrderBookTabConfig, OrderBookWarm>,
        error: OrderBookError,
        ctx: &mut WidgetContext<'_>,
    ) {
        let lang = &ctx.host.language;
        let tr = lang.translate();
        let message = match &error {
            OrderBookError::UnsupportedCapability => {
                LocalizedText::key("error.market.unsupported_capability")
            }
            OrderBookError::Market(market_err) => {
                let key = market_err.i18n_key();
                let rendered = match market_err {
                    MarketError::CredentialsRequired(venue) => {
                        let market = lang.text(venue.display_name_key());
                        tr.format(key, &[("market", &market)])
                    }
                    MarketError::UnsupportedCapability { route, capability } => {
                        let route_s =
                            format_smolstr!("{}:{}", route.venue.as_str(), route.scope.as_str());
                        let cap_s = format_smolstr!("{capability:?}");
                        tr.format(key, &[("capability", &cap_s), ("route", &route_s)])
                    }
                    MarketError::Network { reason, .. } => tr.format(key, &[("cause", reason)]),
                    MarketError::Protocol { reason } => tr.format(key, &[("operation", reason)]),
                    MarketError::VenueNotLoaded(_)
                    | MarketError::ListingNotFound(_)
                    | MarketError::NoOrderBook
                    | MarketError::RateLimited
                    | MarketError::Timeout
                    | MarketError::InvalidRequest { .. }
                    | MarketError::Cancelled
                    | MarketError::ServiceClosed => lang.text(key),
                };
                LocalizedText::literal(rendered)
            }
            OrderBookError::StreamClosed(reason) => LocalizedText::key(reason.i18n_key()),
            OrderBookError::SyncFailed => LocalizedText::literal(format_smolstr!("{error}")),
            OrderBookError::MarketUnloaded { venue, scope } => LocalizedText::literal(t!(
                tr,
                "error.market_participants.venue_not_loaded",
                venue = venue,
                scope = scope
            )),
        };
        let failure = FailureSpec::new(error.code(), message).retry_enabled(error.is_retryable());
        let has_existing_rows = self.has_displayed && !self.displayed.is_empty;
        self.waiting_kind = None;
        self.last_error = Some(error);
        tab.status = WidgetStatusState::Failed(failure);
        tab.has_content = has_existing_rows;
        ctx.set_status(tab.status.clone(), tab.has_content);
    }
}

impl InstrumentTabBehavior for OrderBookBody {
    type TabConfig = OrderBookTabConfig;
    type TabWarm = OrderBookWarm;

    fn accepts_instrument(
        &self,
        selection: &InstrumentSelection,
        capability: InstrumentCapabilitySpec,
        ctx: &WidgetContext<'_>,
    ) -> bool {
        if !capability.accepts_venue(selection.listing.route.venue) {
            return false;
        }
        if let Some(catalog) = ctx.host.service::<dyn CatalogReader>() {
            if matches!(
                catalog.order_book_depth(&selection.listing.route),
                Err(MarketError::UnsupportedCapability { .. })
            ) {
                return false;
            }
            if let Some(scope) = catalog.snapshot().scope(&selection.listing.route) {
                return scope.capabilities.contains(CapabilityId::OrderBook);
            }
        }
        true
    }

    fn on_tab_selection_changed(
        &self,
        _previous: Option<&InstrumentSelection>,
        _next: &InstrumentSelection,
        config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
        if config.price_step.take().is_some() {
            self.sanitized_dirty.set(true);
        }
    }

    fn sanitize_tab_config(
        &self,
        selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        ctx: &WidgetContext<'_>,
    ) {
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let price_tick = catalog
            .as_ref()
            .and_then(|c| c.snapshot().get(&selection.listing).map(|i| i.price_tick));
        if config.normalize(price_tick) {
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
        self.view.clear_actions();
        self.book.clear();
        self.flash.clear();
        self.grouping = AdaptiveGroupingState::default();
        self.depth = AdaptiveDepthState::default();
        self.active_meta = None;
        self.displayed = GroupedBookSnapshot::default();
        self.has_displayed = false;
        self.warm_fallback = None;
        self.live_synced = false;
        self.asks_scroll_offset = 0;
        self.bids_scroll_offset = 0;
        self.pointer_hover = None;
        self.active_hover = None;
        self.waiting_kind = None;
        self.last_error = None;
        self.seen_host_catalog_gen = ctx.host.catalog.generation();
        self.seen_reader_catalog_gen = current_reader_generation(ctx);
        self.seen_venue_tracker_gen = ctx.host.venue_tracker_generation();
        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);

        let mut config_changed = self.sanitized_dirty.replace(false);

        let Some(selection) = tab.selection.clone() else {
            if tab.config.normalize(None) {
                config_changed = true;
            }
            if config_changed {
                ctx.mark_config_dirty();
                self.pending_config_dirty = true;
            }
            self.set_waiting(tab, WaitingKind::SelectInstrument, ctx);
            self.sync_toolbar_for_tab(tab, ctx, true);
            self.view
                .clear_content(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
            self.view
                .sync_header(ctx.ui.window, &ctx.ui.theme, &ctx.host.language, None, true);
            return;
        };

        let mut restored_warm = false;
        if let Some(warm) = tab.warm.take() {
            if tab.config.normalize(Some(warm.meta.precision.price_tick)) {
                config_changed = true;
            }
            self.flash.seed(&warm.grouped.asks, &warm.grouped.bids);
            self.grouping = warm.grouping;
            self.depth = warm.depth;
            self.active_meta = Some(warm.meta.clone());
            self.displayed = warm.grouped.clone();
            self.has_displayed = true;
            self.warm_fallback = Some(warm);
            restored_warm = true;
        }

        let Some(catalog) = ctx.host.service::<dyn CatalogReader>() else {
            if tab
                .config
                .normalize(self.active_meta.as_ref().map(|m| m.precision.price_tick))
            {
                config_changed = true;
            }
            if config_changed {
                ctx.mark_config_dirty();
                self.pending_config_dirty = true;
            }
            self.set_waiting(
                tab,
                WaitingKind::MarketUnloaded(selection.listing.route.venue),
                ctx,
            );
            self.sync_toolbar_for_tab(tab, ctx, true);
            self.render_body(tab, ctx, false, true, false);
            return;
        };
        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            if tab
                .config
                .normalize(self.active_meta.as_ref().map(|m| m.precision.price_tick))
            {
                config_changed = true;
            }
            if config_changed {
                ctx.mark_config_dirty();
                self.pending_config_dirty = true;
            }
            let err = OrderBookError::Market(MarketError::ServiceClosed);
            self.set_error(tab, err, ctx);
            self.sync_toolbar_for_tab(tab, ctx, true);
            self.render_body(tab, ctx, false, true, false);
            return;
        };

        match resolve_listing_meta(catalog.as_ref(), &selection) {
            Ok(meta) => {
                if tab.config.normalize(Some(meta.precision.price_tick)) {
                    config_changed = true;
                }
                if config_changed {
                    ctx.mark_config_dirty();
                    self.pending_config_dirty = true;
                }
                if !restored_warm {
                    self.grouping.reset(
                        meta.venue,
                        meta.precision.price_tick,
                        tab.config.price_step,
                    );
                    self.depth.reset(meta.route_depth);
                }
                let route_depth = meta.route_depth;
                self.active_meta = Some(meta);
                self.update_hover_card_labels(ctx);

                if self.has_displayed {
                    if self.displayed.is_empty {
                        self.set_waiting(tab, WaitingKind::NoData, ctx);
                    } else {
                        self.waiting_kind = None;
                        self.last_error = None;
                        tab.status = WidgetStatusState::Ready;
                        tab.has_content = true;
                        ctx.set_status(tab.status.clone(), tab.has_content);
                    }
                } else {
                    tab.status = WidgetStatusState::Connecting;
                    tab.has_content = false;
                    ctx.set_status(tab.status.clone(), tab.has_content);
                }

                self.sync_toolbar_for_tab(tab, ctx, true);
                self.render_body(tab, ctx, false, true, false);

                let sender = self.channel.sender();
                let listing = selection.listing;
                self.streams.start_or_replace((), move |_epoch, cancel| {
                    run_order_book_stream(source, listing, route_depth, cancel, sender)
                });
            }
            Err(err) => {
                if tab
                    .config
                    .normalize(self.active_meta.as_ref().map(|m| m.precision.price_tick))
                {
                    config_changed = true;
                }
                if config_changed {
                    ctx.mark_config_dirty();
                    self.pending_config_dirty = true;
                }
                match err {
                    OrderBookError::MarketUnloaded { .. } => {
                        self.set_waiting(
                            tab,
                            WaitingKind::MarketUnloaded(selection.listing.route.venue),
                            ctx,
                        );
                    }
                    other => {
                        self.set_error(tab, other, ctx);
                    }
                }
                self.sync_toolbar_for_tab(tab, ctx, true);
                self.render_body(tab, ctx, false, true, false);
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
        self.view.clear_actions();
        self.pointer_hover = None;
        self.active_hover = None;
        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
        self.view.sync_hover_overlays(
            ctx.ui.window,
            &ctx.ui.theme,
            None,
            &self.displayed,
            self.asks_scroll_offset,
            self.bids_scroll_offset,
        );

        if self.live_synced
            && self.has_displayed
            && let Some(meta) = self.active_meta.clone()
        {
            tab.warm = Some(OrderBookWarm {
                grouped: self.displayed.clone(),
                meta,
                grouping: self.grouping,
                depth: self.depth,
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

        let host_gen = ctx.host.catalog.generation();
        let reader_gen = current_reader_generation(ctx);
        let venue_gen = ctx.host.venue_tracker_generation();
        if host_gen != self.seen_host_catalog_gen
            || reader_gen != self.seen_reader_catalog_gen
            || venue_gen != self.seen_venue_tracker_gen
        {
            self.seen_host_catalog_gen = host_gen;
            self.seen_reader_catalog_gen = reader_gen;
            self.seen_venue_tracker_gen = venue_gen;
            if let Some(sel) = active_tab.selection.as_ref() {
                let route_loaded = ctx
                    .host
                    .service::<dyn CatalogReader>()
                    .is_some_and(|cat| cat.snapshot().is_route_loaded(&sel.listing.route));
                if !route_loaded {
                    if !matches!(self.waiting_kind, Some(WaitingKind::MarketUnloaded(_))) {
                        self.streams.stop_all();
                        self.channel.advance_epoch();
                        self.pointer_hover = None;
                        self.active_hover = None;
                        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
                        self.view.sync_hover_overlays(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            None,
                            &self.displayed,
                            self.asks_scroll_offset,
                            self.bids_scroll_offset,
                        );
                    }
                    self.set_waiting(
                        active_tab,
                        WaitingKind::MarketUnloaded(sel.listing.route.venue),
                        ctx,
                    );
                    return;
                } else if matches!(self.waiting_kind, Some(WaitingKind::MarketUnloaded(_))) {
                    self.activate_tab(active_tab, ctx);
                    return;
                }
            }
        }

        let mut toolbar_dirty = false;
        let mut regroup_dirty = false;
        let mut mode_dirty = false;
        let mut scroll_dirty = false;
        let mut hover_dirty = false;

        self.actions_scratch.clear();
        self.view.drain_actions(&mut self.actions_scratch);
        let actions = std::mem::take(&mut self.actions_scratch);
        let row_h = crate::view::effective_row_height(ctx.ui.window, &ctx.ui.theme);

        for action in &actions {
            match *action {
                ViewAction::SelectDisplayMode(mode) => {
                    if active_tab.config.display_mode != mode {
                        active_tab.config.display_mode = mode;
                        ctx.mark_config_dirty();
                        self.asks_scroll_offset = 0;
                        self.bids_scroll_offset = 0;
                        self.pointer_hover = None;
                        self.active_hover = None;
                        mode_dirty = true;
                        hover_dirty = true;
                    }
                    toolbar_dirty = true;
                }
                ViewAction::SelectPriceStep(step) => {
                    if self
                        .grouping
                        .select_step(step, &mut active_tab.config.price_step)
                    {
                        ctx.mark_config_dirty();
                        self.asks_scroll_offset = 0;
                        self.bids_scroll_offset = 0;
                        self.flash.clear_gates();
                        regroup_dirty = true;
                        hover_dirty = true;
                    }
                    toolbar_dirty = true;
                }
                ViewAction::SelectWindowSize(chosen) => {
                    if self
                        .depth
                        .select_window(chosen, &mut active_tab.config.window_size)
                    {
                        ctx.mark_config_dirty();
                        self.asks_scroll_offset = 0;
                        self.bids_scroll_offset = 0;
                        regroup_dirty = true;
                        hover_dirty = true;
                    }
                    toolbar_dirty = true;
                }
                ViewAction::Scroll(side, delta_y) => {
                    if active_tab.has_content && self.has_displayed {
                        let (asks_cap, bids_cap) = self.current_capacities(active_tab, ctx);
                        let step = ((delta_y.abs() / row_h).round() as usize).max(1);
                        match side {
                            BookSide::Ask => {
                                let max_off = self.displayed.asks.len().saturating_sub(asks_cap);
                                let next = if delta_y < 0.0 {
                                    self.asks_scroll_offset.saturating_add(step).min(max_off)
                                } else {
                                    self.asks_scroll_offset.saturating_sub(step)
                                };
                                if next != self.asks_scroll_offset {
                                    self.asks_scroll_offset = next;
                                    scroll_dirty = true;
                                    hover_dirty = true;
                                }
                            }
                            BookSide::Bid => {
                                let max_off = self.displayed.bids.len().saturating_sub(bids_cap);
                                let next = if delta_y > 0.0 {
                                    self.bids_scroll_offset.saturating_add(step).min(max_off)
                                } else {
                                    self.bids_scroll_offset.saturating_sub(step)
                                };
                                if next != self.bids_scroll_offset {
                                    self.bids_scroll_offset = next;
                                    scroll_dirty = true;
                                    hover_dirty = true;
                                }
                            }
                        }
                    }
                }
                ViewAction::SetScroll(side, next_off) => {
                    if active_tab.has_content && self.has_displayed {
                        let (asks_cap, bids_cap) = self.current_capacities(active_tab, ctx);
                        match side {
                            BookSide::Ask => {
                                let max_off = self.displayed.asks.len().saturating_sub(asks_cap);
                                let next = next_off.min(max_off);
                                if next != self.asks_scroll_offset {
                                    self.asks_scroll_offset = next;
                                    scroll_dirty = true;
                                    hover_dirty = true;
                                }
                            }
                            BookSide::Bid => {
                                let max_off = self.displayed.bids.len().saturating_sub(bids_cap);
                                let next = next_off.min(max_off);
                                if next != self.bids_scroll_offset {
                                    self.bids_scroll_offset = next;
                                    scroll_dirty = true;
                                    hover_dirty = true;
                                }
                            }
                        }
                    }
                }
                ViewAction::HoverMove(side, pos) => {
                    let changed = self.pointer_hover.is_none_or(|(prev_s, prev_p)| {
                        prev_s != side
                            || (prev_p.x.value() - pos.x.value()).abs() > 0.25
                            || (prev_p.y.value() - pos.y.value()).abs() > 0.25
                    });
                    if changed {
                        self.pointer_hover = Some((side, pos));
                        hover_dirty = true;
                    }
                }
                ViewAction::HoverLeave(side) => {
                    if self.pointer_hover.is_some_and(|(s, _)| s == side) {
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

        let events = self.channel.drain_events();
        let active_window_before = self.depth.active_window(active_tab.config.window_size);
        let (ask_cutoff, bid_cutoff) = if self.live_synced && self.has_displayed {
            self.displayed.window_cutoffs(active_window_before)
        } else {
            (None, None)
        };
        let mut window_touched = false;
        let mut live_delta_flash = false;
        let mut fresh_sync = false;
        let mut received_book_event = false;

        for event in events {
            match event {
                SyncEvent::Synced { snapshot, buffered } => {
                    self.book.apply_synced(&snapshot, &buffered);
                    let was_live = self.live_synced;
                    self.live_synced = true;
                    self.warm_fallback = None;
                    self.last_error = None;
                    window_touched = true;
                    received_book_event = true;
                    if !was_live {
                        fresh_sync = true;
                    }
                }
                SyncEvent::Delta(update) => {
                    let affects = !self.live_synced
                        || self
                            .book
                            .update_affects_window(&update, ask_cutoff, bid_cutoff);
                    self.book.apply_update(&update);
                    self.live_synced = true;
                    self.warm_fallback = None;
                    self.last_error = None;
                    received_book_event = true;
                    if affects {
                        window_touched = true;
                        live_delta_flash = true;
                    }
                }
                SyncEvent::Error(err) => {
                    match err {
                        OrderBookError::MarketUnloaded { .. } => {
                            self.streams.stop_all();
                            self.channel.advance_epoch();
                            let venue = active_tab
                                .selection
                                .as_ref()
                                .map_or(VenueId::Binance, |s| s.listing.route.venue);
                            self.set_waiting(active_tab, WaitingKind::MarketUnloaded(venue), ctx);
                        }
                        other => {
                            self.set_error(active_tab, other, ctx);
                        }
                    }
                    if !active_tab.has_content {
                        self.pointer_hover = None;
                        self.active_hover = None;
                        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
                    }
                    self.render_body(active_tab, ctx, false, true, false);
                }
            }
        }

        if received_book_event && self.live_synced {
            let mid = self.book.mid_price();
            let span = self.book.raw_book_span();
            if !self.grouping.is_anchored() {
                let outcome =
                    self.grouping
                        .on_initial_sync(mid, span, &mut active_tab.config.price_step);
                if outcome.config_changed {
                    ctx.mark_config_dirty();
                }
                if outcome.ladder_changed || outcome.config_changed {
                    toolbar_dirty = true;
                }
            } else {
                let outcome =
                    self.grouping
                        .on_live_book(mid, span, &mut active_tab.config.price_step);
                if outcome.config_changed {
                    ctx.mark_config_dirty();
                }
                if outcome.ladder_changed || outcome.config_changed {
                    toolbar_dirty = true;
                }
                if outcome.effective_min_changed || outcome.config_changed {
                    regroup_dirty = true;
                    self.flash.clear_gates();
                }
            }
            let raw_depth = self.book.raw_depth();
            let depth_outcome = if !self.depth.is_anchored() {
                self.depth
                    .on_initial_sync(raw_depth, active_tab.config.window_size)
            } else {
                self.depth
                    .on_live_book(raw_depth, active_tab.config.window_size)
            };
            if depth_outcome.ladder_changed || depth_outcome.active_window_changed {
                toolbar_dirty = true;
            }
            if depth_outcome.active_window_changed {
                regroup_dirty = true;
            }
        }

        let mut body_rendered = false;
        if window_touched || regroup_dirty {
            if self.live_synced
                && let Some(meta) = &self.active_meta
            {
                let active_step = self.grouping.active_step(active_tab.config.price_step);
                let effective_tick = self.grouping.effective_min();
                let active_window = self.depth.active_window(active_tab.config.window_size);
                self.book.group_into(
                    meta.precision,
                    active_step,
                    effective_tick,
                    active_window,
                    &mut self.displayed,
                );
                self.regroup_count = self.regroup_count.wrapping_add(1);
                self.has_displayed = true;
                if self.displayed.is_empty {
                    self.set_waiting(active_tab, WaitingKind::NoData, ctx);
                    self.pointer_hover = None;
                    self.active_hover = None;
                    self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
                } else {
                    self.waiting_kind = None;
                    self.last_error = None;
                    active_tab.status = WidgetStatusState::Ready;
                    active_tab.has_content = true;
                    ctx.set_status(active_tab.status.clone(), active_tab.has_content);
                }
                let snap_widths = fresh_sync || regroup_dirty;
                let allow_flash = live_delta_flash && !regroup_dirty && !fresh_sync;
                self.render_body(active_tab, ctx, allow_flash, snap_widths, false);
                body_rendered = true;
                if self.pointer_hover.is_some() {
                    hover_dirty = true;
                }
            } else if regroup_dirty {
                self.render_body(active_tab, ctx, false, true, false);
                body_rendered = true;
            }
        }

        let geom_changed = self.view.geometry_changed(ctx.ui.window, &ctx.ui.theme);
        let (asks_cap, bids_cap) = self.current_capacities(active_tab, ctx);
        let caps_changed = asks_cap != self.last_asks_cap || bids_cap != self.last_bids_cap;

        if !body_rendered
            && active_tab.has_content
            && (scroll_dirty || mode_dirty || geom_changed || caps_changed)
        {
            self.render_body(active_tab, ctx, false, !scroll_dirty || geom_changed, false);
            if self.pointer_hover.is_some() {
                hover_dirty = true;
            }
        }

        if toolbar_dirty {
            self.sync_toolbar_for_tab(active_tab, ctx, false);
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
        self.activate_tab(active_tab, ctx);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if let Some(kind) = self.waiting_kind {
            self.set_waiting(active_tab, kind, ctx);
        } else if let Some(err) = self.last_error.clone() {
            self.set_error(active_tab, err, ctx);
        }
        ctx.set_status(active_tab.status.clone(), active_tab.has_content);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.view.apply_theme_and_locale(
            &mut ctx.ui,
            &ctx.host.language,
            self.active_meta.as_ref(),
        );
        self.hover_card.apply_theme(ctx.ui.window, &ctx.ui.theme);
        self.update_hover_card_labels(ctx);
        self.sync_toolbar_for_tab(active_tab, ctx, true);
        self.render_body(active_tab, ctx, false, true, true);
        self.sync_hover(active_tab, ctx);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.streams.stop_all();
        self.channel.advance_epoch();
        self.hover_card.unmount(ctx.ui.window);
    }
}

fn current_reader_generation(ctx: &WidgetContext<'_>) -> u64 {
    ctx.host
        .service::<dyn CatalogReader>()
        .map_or(0, |catalog| catalog.snapshot().generation())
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
