use std::{sync::Arc, time::Instant};

use ahash::{AHashMap, AHashSet};
use i18n::t;
use market_model::{
    instrument::{ListingKey, QuantityKind},
    market::{ForceOrder, PositionSide},
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueId, VenueMask, VenueRoute, venues_supporting},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::{
        button::ButtonTone,
        scrollbar::OverlayScrollbarHandle,
        select::{MultiSelectHandle, SelectHandle},
    },
    kit::icon::IconName,
    math::LogicalPoint,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::{LanguageState, VenueHostRequest, WidgetHost},
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, LocalizedText, NoticeSpec,
        WidgetStatusState, action_connect_venue, decode_connect_venue, venue_waiting_notice,
    },
};

use crate::{
    config::{LiquidationsConfig, LiquidationsDisplayMode, MinNotionalFilter, StatsTimeWindow},
    engine::{
        AudioCandidate, LiquidationTier, LiquidationsEngine, LiquidationsWarm, RawOrder,
        StreamLane, StreamScrollState, WindowSummary, collect_perpetual_listing_keys,
        discover_force_order_routes, effective_filter_mask,
    },
    flash::{FlashCandidate, LiquidationsFlashTracker},
    format::{
        format_order_base_qty, format_order_price, format_raw_contracts, format_route_failures,
        format_time_ms, format_usd_notional_exact, venue_display_name,
    },
    sound::{
        AlertToneKind, CascadeSoundThrottle, DefaultLiquidationsSoundPlayer,
        LiquidationsSoundPlayer, LiquidationsSoundPlayerHandle,
    },
    stream::{LiquidationsError, LiquidationsStreamEvent, LiquidationsStreamService},
    symbol_picker::{SymbolPickerAction, SymbolPickerModal},
    view::{
        HoverCardLabels, HoverCardPayload, HoverTarget, LiquidationsHoverCard, LiquidationsView,
        RowContextMenuParams, SyncLaneParams, UnifiedWidthTier, ViewAction, effective_row_height,
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum RouteStatus {
    Connecting,
    Connected,
    Failed(LiquidationsError),
}

struct TrackedRoute {
    generation: u64,
    status: RouteStatus,
    listing_keys: AHashSet<ListingKey>,
}

pub struct LiquidationsWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    config: LiquidationsConfig,
    view: LiquidationsView,
    hover_card: LiquidationsHoverCard,
    symbol_picker: Option<SymbolPickerModal>,
    engine: LiquidationsEngine,
    flash: LiquidationsFlashTracker,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    service: Option<LiquidationsStreamService>,
    sound_handle: Option<Arc<LiquidationsSoundPlayerHandle>>,
    default_sound: DefaultLiquidationsSoundPlayer,
    sound_throttle: CascadeSoundThrottle,
    routes: AHashMap<VenueRoute, TrackedRoute>,
    has_loaded_routes: bool,
    has_catalog_entries: bool,
    has_perpetual_listings: bool,
    primary_scroll: StreamScrollState,
    split_short_scroll: StreamScrollState,
    split_long_scroll: StreamScrollState,
    last_primary_cap: usize,
    last_split_short_cap: usize,
    last_split_long_cap: usize,
    context_menu_target: Option<(StreamLane, u64)>,
    last_any_popup_open: bool,
    pointer_hover: Option<(StreamLane, LogicalPoint)>,
    active_hover: Option<HoverTarget>,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_venue_tracker_gen: u64,
    last_time_zone: UtcOffset,
    last_stats_tick_sec: Option<i64>,
    last_status: Option<(WidgetStatusState, bool)>,
    events_scratch: Vec<LiquidationsStreamEvent>,
    batch_orders_scratch: Vec<ForceOrder>,
    actions_scratch: Vec<ViewAction>,
    flash_candidates_scratch: Vec<FlashCandidate>,
    audio_candidates_scratch: Vec<AudioCandidate>,
}

impl LiquidationsWidget {
    pub const fn header_slot_node(&self) -> NodeId {
        self.view.header_slot_node()
    }

    pub const fn body_root_node(&self) -> NodeId {
        self.view.body_root()
    }

    pub const fn filter_bar_node(&self) -> NodeId {
        self.view.filter_bar_node()
    }

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.view.mode_segmented_node()
    }

    pub const fn filter_btn_node(&self) -> NodeId {
        self.view.filter_btn_node()
    }

    pub const fn filter_count_node(&self) -> NodeId {
        self.view.filter_count_node()
    }

    pub fn is_filter_popup_open(&self) -> bool {
        self.view.is_filter_popup_open()
    }

    pub fn filter_popover_root_node(&self) -> Option<NodeId> {
        self.view.filter_popover_root_node()
    }

    pub fn filter_popover_venue_select(&self) -> Option<MultiSelectHandle> {
        self.view.filter_popover_venue_select()
    }

    pub fn filter_popover_notional_select(&self) -> Option<SelectHandle> {
        self.view.filter_popover_notional_select()
    }

    pub fn filter_popover_reset_btn(&self) -> Option<NodeId> {
        self.view.filter_popover_reset_btn()
    }

    pub fn filter_popover_select_symbols_btn(&self) -> Option<NodeId> {
        self.view.filter_popover_select_symbols_btn()
    }

    pub fn filter_popover_symbol_empty_node(&self) -> Option<NodeId> {
        self.view.filter_popover_symbol_empty_node()
    }

    pub fn filter_popover_chip_nodes(&self) -> Option<[NodeId; 2]> {
        self.view.filter_popover_chip_nodes()
    }

    pub fn filter_popover_chip_remove_nodes(&self) -> Option<[NodeId; 2]> {
        self.view.filter_popover_chip_remove_nodes()
    }

    pub fn filter_popover_overflow_node(&self) -> Option<NodeId> {
        self.view.filter_popover_overflow_node()
    }

    pub const fn symbol_picker(&self) -> Option<&SymbolPickerModal> {
        self.symbol_picker.as_ref()
    }

    pub const fn summary_bar_node(&self) -> NodeId {
        self.view.summary_bar_node()
    }

    pub const fn window_btn_node(&self) -> NodeId {
        self.view.window_btn_node()
    }

    pub fn audio_btn_node(&self) -> NodeId {
        self.view.audio_btn_node()
    }

    pub fn audio_icon_node(&self) -> NodeId {
        self.view.audio_icon_node()
    }

    pub fn hover_card_node(&self) -> Option<NodeId> {
        self.hover_card.root()
    }

    pub const fn hover_card_visible(&self) -> bool {
        self.hover_card.is_visible()
    }

    pub const fn hover_card_value_nodes(&self) -> Option<&[NodeId; 5]> {
        self.hover_card.value_nodes()
    }

    pub const fn active_hover(&self) -> Option<HoverTarget> {
        self.active_hover
    }

    pub const fn context_menu_target(&self) -> Option<(StreamLane, u64)> {
        self.context_menu_target
    }

    pub const fn dominance_bar_nodes(&self) -> (NodeId, NodeId) {
        self.view.dominance_bars()
    }

    pub const fn summary_metric_nodes(&self) -> (NodeId, NodeId) {
        self.view.summary_metric_nodes()
    }

    pub const fn single_header_nodes(&self) -> (NodeId, NodeId, NodeId, NodeId, NodeId) {
        self.view.single_header_nodes()
    }

    pub const fn split_header_nodes(&self, is_short: bool) -> (NodeId, NodeId, NodeId, NodeId) {
        self.view.split_header_nodes(is_short)
    }

    pub const fn width_tier(&self) -> UnifiedWidthTier {
        self.view.width_tier()
    }

    pub const fn split_show_time(&self) -> bool {
        self.view.split_show_time()
    }

    pub fn mode_button_node(&self, mode: LiquidationsDisplayMode) -> NodeId {
        self.view.mode_button_node(mode)
    }

    pub fn mode_glyph_node(&self, mode: LiquidationsDisplayMode) -> NodeId {
        self.view.mode_glyph_node(mode)
    }

    pub fn lane_hover_overlay_nodes(&self, lane: StreamLane) -> (NodeId, NodeId) {
        self.view.lane_hover_overlay_nodes(lane)
    }

    pub fn lane_hover_slot(&self, lane: StreamLane) -> Option<usize> {
        self.view.lane_hover_slot(lane)
    }

    pub fn lane_slot_node(&self, lane: StreamLane) -> NodeId {
        self.view.lane_slot(lane)
    }

    pub fn lane_jump_pill_node(&self, lane: StreamLane) -> NodeId {
        self.view.lane_jump_pill(lane)
    }

    pub fn lane_scrollbar(&self, lane: StreamLane) -> &OverlayScrollbarHandle {
        self.view.lane_scrollbar(lane)
    }

    pub fn lane_row_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.view.lane_row_node(lane, slot)
    }

    pub fn lane_row_venue_icon(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.view.lane_row_venue_icon(lane, slot)
    }

    pub fn lane_row_cells(
        &self,
        lane: StreamLane,
        slot: usize,
    ) -> Option<(NodeId, NodeId, NodeId, NodeId, NodeId)> {
        self.view.lane_row_cells(lane, slot)
    }

    pub fn lane_flash_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.view.lane_flash_node(lane, slot)
    }

    pub fn lane_volume_bar_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.view.lane_volume_bar_node(lane, slot)
    }

    pub fn lane_tier_accent_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.view.lane_tier_accent_node(lane, slot)
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.view.active_popup_root()
    }

    pub const fn scroll_state(&self, lane: StreamLane) -> StreamScrollState {
        match lane {
            StreamLane::Primary => self.primary_scroll,
            StreamLane::SplitShort => self.split_short_scroll,
            StreamLane::SplitLong => self.split_long_scroll,
        }
    }

    pub fn flash_triggers_total(&self) -> u64 {
        self.flash.triggers_total()
    }

    pub fn flash_attenuated_total(&self) -> u64 {
        self.flash.attenuated_triggers_total()
    }

    pub const fn projection_rebuild_count(&self) -> u64 {
        self.engine.projection_rebuild_count()
    }

    pub fn window_summary(&self) -> WindowSummary {
        self.engine.window_summary(self.config.stats_window)
    }

    fn ensure_services(&mut self, ctx: &WidgetContext<'_>) {
        if self.catalog.is_none() {
            self.catalog = ctx.host.service::<dyn CatalogReader>();
        }
        if self.market.is_none() {
            self.market = ctx.host.service::<dyn MarketDataSource>();
        }
        if self.sound_handle.is_none() {
            self.sound_handle = ctx.host.service::<LiquidationsSoundPlayerHandle>();
        }
        if self.service.is_none()
            && let Some(market) = &self.market
        {
            self.service = Some(LiquidationsStreamService::new(
                Arc::clone(market),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn reconcile_catalog(&mut self, ctx: &mut WidgetContext<'_>) {
        self.ensure_services(ctx);
        let (Some(catalog), Some(_market)) = (self.catalog.clone(), self.market.as_ref()) else {
            self.has_loaded_routes = false;
            self.has_catalog_entries = false;
            self.has_perpetual_listings = false;
            self.routes.clear();
            self.last_host_catalog_gen = ctx.host.catalog.generation();
            self.last_catalog_gen = None;
            return;
        };

        let snapshot = catalog.snapshot();
        let _ = self.engine.reconcile_catalog(&snapshot);
        let discovered = discover_force_order_routes(&snapshot);
        self.has_loaded_routes = !discovered.is_empty();
        self.has_catalog_entries = discovered
            .iter()
            .any(|route| snapshot.listings_for_route(route).next().is_some());

        let mut desired: AHashMap<VenueRoute, AHashSet<ListingKey>> =
            AHashMap::with_capacity(discovered.len());
        for route in discovered {
            let keys = collect_perpetual_listing_keys(&snapshot, &route);
            if !keys.is_empty() {
                desired.insert(route, keys);
            }
        }
        self.has_perpetual_listings = !desired.is_empty();

        let removed: Vec<VenueRoute> = self
            .routes
            .keys()
            .filter(|route| !desired.contains_key(*route))
            .cloned()
            .collect();
        for route in removed {
            if let Some(service) = &self.service {
                service.stop_route(&route);
            }
            self.routes.remove(&route);
        }

        let mut sorted_routes: Vec<VenueRoute> = desired.keys().cloned().collect();
        sorted_routes.sort();

        for route in sorted_routes {
            let keys = desired
                .remove(&route)
                .expect("route was collected from desired keys");
            let needs_start = match self.routes.get(&route) {
                None => true,
                Some(tracked) => tracked.listing_keys != keys,
            };
            if needs_start {
                let next_gen = self
                    .routes
                    .get(&route)
                    .map_or(1, |tracked| tracked.generation.wrapping_add(1).max(1));
                let shared_keys = Arc::new(keys.clone());
                self.routes.insert(
                    route.clone(),
                    TrackedRoute {
                        generation: next_gen,
                        status: RouteStatus::Connecting,
                        listing_keys: keys,
                    },
                );
                if let Some(service) = &self.service {
                    service.start_route(route, next_gen, shared_keys);
                }
            }
        }

        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = Some(snapshot.generation());

        if let Some(picker) = self.symbol_picker.as_mut() {
            let next_available = self
                .engine
                .available_symbols_for_mask(self.engine.venue_mask());
            let _ = picker.reconcile_available(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                next_available,
            );
        }
        self.sync_open_filter_popover(ctx);
    }

    fn sync_open_filter_popover(&mut self, ctx: &mut WidgetContext<'_>) {
        if !self.view.is_filter_popup_open() {
            return;
        }
        let mask = effective_filter_mask(&self.config.selected_venues);
        let engine = &self.engine;
        let available = engine.available_venues();
        self.view.sync_open_filter_popover(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            &self.config,
            available,
            |sym| !engine.is_symbol_available_for_mask(sym, mask),
        );
    }

    fn is_venue_force_order_loaded(&self, venue: VenueId) -> bool {
        self.catalog.as_ref().is_some_and(|cat| {
            discover_force_order_routes(&cat.snapshot())
                .iter()
                .any(|route| route.venue == venue)
        })
    }

    fn unloaded_notice(&self, host: &WidgetHost) -> NoticeSpec {
        let venues: Vec<VenueId> = if !self.config.selected_venues.is_empty() {
            self.config.selected_venues.clone()
        } else {
            venues_supporting(CapabilityId::ForceOrder)
        };
        if venues.len() == 1 {
            let venue = venues[0];
            return venue_waiting_notice(
                venue,
                &host.venue_state(venue),
                host.needs_credentials(venue),
                &host.language,
                None,
            );
        }
        let tr = host.language.translate();
        let mut spec =
            NoticeSpec::new(LocalizedText::key("widget.common.no_venue_connected_title"))
                .with_description(LocalizedText::key("widget.common.no_venue_connected_desc"))
                .with_icon(Some(IconName::WifiSlash));
        for (idx, &venue) in venues.iter().take(3).enumerate() {
            let venue_name = host.language.text(venue.display_name_key());
            let label = tr.format("widget.common.connect_venue", &[("venue", &venue_name)]);
            let tone = if idx == 0 {
                ButtonTone::Primary
            } else {
                ButtonTone::Secondary
            };
            spec = spec.with_action(
                action_connect_venue(venue),
                LocalizedText::literal(label),
                tone,
            );
        }
        spec
    }

    fn compute_surface_status(&self, host: &WidgetHost) -> (WidgetStatusState, bool) {
        let lang = &host.language;
        let has_rows = !self.engine.is_raw_empty();
        if self.catalog.is_none() || self.market.is_none() || !self.has_loaded_routes {
            return (
                WidgetStatusState::Waiting(self.unloaded_notice(host)),
                false,
            );
        }

        if !self.has_perpetual_listings {
            if !self.has_catalog_entries {
                return (
                    WidgetStatusState::Waiting(self.unloaded_notice(host)),
                    false,
                );
            }
            return (WidgetStatusState::Ready, true);
        }

        let enabled_routes: Vec<(&VenueRoute, &TrackedRoute)> = self
            .routes
            .iter()
            .filter(|(route, _)| self.engine.venue_mask().contains(route.venue))
            .collect();

        if enabled_routes.is_empty() {
            if !self.config.selected_venues.is_empty() {
                return (
                    WidgetStatusState::Waiting(self.unloaded_notice(host)),
                    false,
                );
            }
            return (WidgetStatusState::Ready, true);
        }

        let mut failures: Vec<(VenueRoute, LiquidationsError)> = enabled_routes
            .iter()
            .filter_map(|(route, tracked)| match &tracked.status {
                RouteStatus::Failed(error) => Some(((*route).clone(), error.clone())),
                RouteStatus::Connecting | RouteStatus::Connected => None,
            })
            .collect();
        failures.sort_by(|a, b| a.0.cmp(&b.0));

        let any_connected = enabled_routes
            .iter()
            .any(|(_, tracked)| matches!(tracked.status, RouteStatus::Connected));
        let any_connecting = enabled_routes
            .iter()
            .any(|(_, tracked)| matches!(tracked.status, RouteStatus::Connecting));

        if !failures.is_empty() {
            let spec = format_route_failures(&failures, lang);
            return (WidgetStatusState::Failed(spec), any_connected || has_rows);
        }

        if any_connected || has_rows {
            return (WidgetStatusState::Ready, true);
        }

        if any_connecting {
            return (WidgetStatusState::Connecting, false);
        }

        (WidgetStatusState::Ready, true)
    }

    fn sync_surface_status(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let next = self.compute_surface_status(ctx.host);
        let has_content = next.1;
        if self.last_status.as_ref() != Some(&next) {
            self.last_status = Some(next.clone());
            ctx.set_status(next.0, next.1);
        }
        has_content
    }

    fn has_failure_banner(&self) -> bool {
        self.last_status
            .as_ref()
            .is_some_and(|(st, has_content)| *has_content && st.is_failed())
    }

    fn lane_capacity(&self, ctx: &WidgetContext<'_>, lane: StreamLane) -> usize {
        self.view.compute_lane_capacity(
            ctx.ui.window,
            &ctx.ui.theme,
            lane,
            self.has_failure_banner(),
        )
    }

    fn empty_notice_text(&self, lang: &LanguageState) -> Option<SmolStr> {
        let any_visible = if self.config.display_mode.is_split() {
            !self.engine.short_rows().is_empty() || !self.engine.long_rows().is_empty()
        } else {
            !self
                .engine
                .rows_for_filter(self.config.display_mode.side_filter())
                .is_empty()
        };
        if any_visible {
            return None;
        }
        if !self.engine.is_raw_empty() || self.config.has_active_filters() {
            return Some(lang.text("widget.liquidations.empty_no_matches"));
        }
        Some(lang.text("common.no_data"))
    }

    fn render_body(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        snap_summary: bool,
        force_styles: bool,
    ) {
        let has_content = self.sync_surface_status(ctx);
        if !has_content {
            self.view
                .clear_content(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        }

        self.view
            .set_display_mode(ctx.ui.window, &ctx.ui.theme, self.config.display_mode);
        let responsive_changed = self
            .view
            .sync_responsive_layout(ctx.ui.window, &ctx.ui.theme);
        let eff_force = force_styles || responsive_changed;
        let tz = self.last_time_zone;
        let scale = self.engine.scale_metrics();

        if self.config.display_mode.is_split() {
            let short_cap = self.lane_capacity(ctx, StreamLane::SplitShort);
            let long_cap = self.lane_capacity(ctx, StreamLane::SplitLong);
            self.last_split_short_cap = short_cap;
            self.last_split_long_cap = long_cap;
            self.split_short_scroll
                .clamp_to(self.engine.short_rows(), short_cap);
            self.split_long_scroll
                .clamp_to(self.engine.long_rows(), long_cap);
            self.view.sync_lane(
                &mut ctx.ui,
                &ctx.host.language,
                &self.engine,
                SyncLaneParams {
                    lane: StreamLane::SplitShort,
                    scroll_offset: self.split_short_scroll.offset,
                    missed_live_count: self.split_short_scroll.missed_live_count,
                    cap: short_cap,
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
                &self.engine,
                SyncLaneParams {
                    lane: StreamLane::SplitLong,
                    scroll_offset: self.split_long_scroll.offset,
                    missed_live_count: self.split_long_scroll.missed_live_count,
                    cap: long_cap,
                    tz_offset: tz,
                    scale,
                    allow_flash,
                    force_styles: eff_force,
                },
                &mut self.flash,
                &self.flash_candidates_scratch,
            );
        } else {
            let cap = self.lane_capacity(ctx, StreamLane::Primary);
            self.last_primary_cap = cap;
            let rows = self
                .engine
                .rows_for_filter(self.config.display_mode.side_filter());
            self.primary_scroll.clamp_to(rows, cap);
            self.view.sync_lane(
                &mut ctx.ui,
                &ctx.host.language,
                &self.engine,
                SyncLaneParams {
                    lane: StreamLane::Primary,
                    scroll_offset: self.primary_scroll.offset,
                    missed_live_count: self.primary_scroll.missed_live_count,
                    cap,
                    tz_offset: tz,
                    scale,
                    allow_flash,
                    force_styles: eff_force,
                },
                &mut self.flash,
                &self.flash_candidates_scratch,
            );
        }

        let notice = self.empty_notice_text(&ctx.host.language);
        self.view
            .sync_empty_notice(ctx.ui.window, &ctx.ui.theme, notice, eff_force);

        let summary = self.engine.window_summary(self.config.stats_window);
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        self.view.sync_summary_bar(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            summary,
            snap_summary || reduce_motion,
            eff_force,
        );
    }

    fn sync_hover(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.view.sync_popup_dismissed(ctx.ui.window) {
            self.context_menu_target = None;
        }
        self.last_any_popup_open = ctx.ui.window.has_open_popups();
        let has_content = self.last_status.as_ref().is_none_or(|(_, c)| *c);
        if !has_content {
            self.active_hover = None;
            self.context_menu_target = None;
            self.view
                .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        }
        if self.view.is_context_menu_popup_open() && self.context_menu_target.is_some() {
            self.active_hover = None;
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            self.view.sync_context_menu_highlight(
                ctx.ui.window,
                &ctx.ui.theme,
                self.context_menu_target,
            );
            return;
        }
        self.context_menu_target = None;
        if ctx.ui.window.has_open_popups()
            || self.view.active_popup_root().is_some()
            || self.symbol_picker.is_some()
        {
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
                        .rows_for_filter(self.config.display_mode.side_filter()),
                    self.primary_scroll.offset,
                ),
                StreamLane::SplitShort => {
                    (self.engine.short_rows(), self.split_short_scroll.offset)
                }
                StreamLane::SplitLong => (self.engine.long_rows(), self.split_long_scroll.offset),
            };
            self.view
                .hit_test_row(ctx.ui.window, &ctx.ui.theme, lane, pos, scroll_offset, rows)
        });

        let Some((target, _row_rect)) = hit else {
            self.active_hover = None;
            self.view
                .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        };

        let row = self.row_at(target.lane, target.index);
        let Some(row) = row else {
            self.active_hover = None;
            self.view
                .sync_hover_overlays(ctx.ui.window, &ctx.ui.theme, None);
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            return;
        };

        self.active_hover = Some(target);
        self.view.sync_hover_overlays(
            ctx.ui.window,
            &ctx.ui.theme,
            Some((target, row.position_side)),
        );

        self.update_hover_card_labels(ctx);
        let lang = &ctx.host.language;
        let listing = self.engine.listing(row.listing_id);
        let tier = self.engine.scale_metrics().tier_for(row.notional_f64);
        let side_text = match row.position_side {
            PositionSide::Short => lang.text("widget.liquidations.side_short_liq"),
            PositionSide::Long => lang.text("widget.liquidations.side_long_liq"),
        };
        let tier_badge_text = match tier {
            LiquidationTier::Normal => SmolStr::new_static(""),
            LiquidationTier::Large => lang.text("widget.liquidations.badge_large"),
            LiquidationTier::Whale => lang.text("widget.liquidations.badge_whale"),
        };
        let (venue_icon, symbol, price_dec, qty_dec, base_unit, contracts_text) = match listing {
            Some(l) => {
                let contracts = if l.quantity_kind == QuantityKind::Contracts {
                    let count = format_raw_contracts(row.raw_quantity);
                    let size = l.contract_unit_label();
                    t!(
                        lang.translate(),
                        "widget.liquidations.contracts_value",
                        count = count,
                        size = size
                    )
                } else {
                    SmolStr::new_static("--")
                };
                (
                    l.venue_icon,
                    l.unified_symbol.clone(),
                    Some(l.price_decimals),
                    Some(l.qty_decimals),
                    l.base.clone(),
                    contracts,
                )
            }
            None => (
                crate::format::venue_brand_icon(row.venue),
                SmolStr::new_static("--"),
                None,
                None,
                SmolStr::new_static(""),
                SmolStr::new_static("--"),
            ),
        };
        let base_qty_fmt = format_order_base_qty(row.base_quantity, qty_dec);
        let qty_display = if base_unit.is_empty() {
            base_qty_fmt
        } else {
            format_smolstr!("{base_qty_fmt} {base_unit}")
        };

        let payload = HoverCardPayload {
            venue_icon,
            venue_name: venue_display_name(row.venue, lang),
            symbol,
            position_side: row.position_side,
            side_text,
            tier,
            tier_badge_text,
            price: format_order_price(row.price, price_dec),
            notional: format_usd_notional_exact(row.notional),
            quantity: qty_display,
            contracts: contracts_text,
            time: format_time_ms(row.timestamp, self.last_time_zone),
        };
        let anchor = self
            .view
            .lane_row_node(target.lane, target.index)
            .unwrap_or_else(|| self.view.lane_slot(target.lane));
        self.hover_card.show(&mut ctx.ui, anchor, payload);
    }

    fn update_hover_card_labels(&mut self, ctx: &mut WidgetContext<'_>) {
        let lang = &ctx.host.language;
        self.hover_card.update_labels(
            ctx.ui.window,
            &ctx.ui.theme,
            HoverCardLabels {
                price: lang.text("common.price"),
                notional: lang.text("widget.liquidations.notional_usd"),
                quantity: lang.text("widget.liquidations.quantity"),
                contracts: lang.text("widget.liquidations.contracts_label"),
                time: lang.text("common.time"),
            },
        );
    }

    fn row_at(&self, lane: StreamLane, index: usize) -> Option<RawOrder> {
        match lane {
            StreamLane::Primary => self
                .engine
                .rows_for_filter(self.config.display_mode.side_filter())
                .get(index)
                .copied(),
            StreamLane::SplitShort => self.engine.short_rows().get(index).copied(),
            StreamLane::SplitLong => self.engine.long_rows().get(index).copied(),
        }
    }

    fn maybe_play_batch_audio(&mut self) {
        if !self.config.audio_enabled || self.audio_candidates_scratch.is_empty() {
            return;
        }
        let min_usd = self.config.audio_min_notional.threshold_f64();
        let mut best: Option<AudioCandidate> = None;
        for &cand in &self.audio_candidates_scratch {
            if cand.notional_f64 < min_usd {
                continue;
            }
            let replace = match best {
                None => true,
                Some(prev) => {
                    cand.tier > prev.tier
                        || (cand.tier == prev.tier && cand.notional_f64 > prev.notional_f64)
                }
            };
            if replace {
                best = Some(cand);
            }
        }
        let Some(chosen) = best else {
            return;
        };
        let tone = AlertToneKind::from_order(chosen.position_side, chosen.tier);
        let now = Instant::now();
        if self.sound_throttle.allows(now, tone) {
            if let Some(handle) = &self.sound_handle {
                handle.play(tone);
            } else {
                self.default_sound.play(tone);
            }
        }
    }

    fn drain_stream_batch(&mut self, frame_s: f64) -> (bool, bool, bool) {
        let Some(service) = self.service.as_mut() else {
            return (false, false, false);
        };
        service.drain_events(&mut self.events_scratch);
        if self.events_scratch.is_empty() {
            return (false, false, false);
        }

        let mut status_dirty = false;
        self.batch_orders_scratch.clear();
        for event in self.events_scratch.drain(..) {
            match event {
                LiquidationsStreamEvent::RouteConnected { route, generation } => {
                    if let Some(tracked) = self.routes.get_mut(&route)
                        && tracked.generation == generation
                    {
                        tracked.status = RouteStatus::Connected;
                        status_dirty = true;
                    }
                }
                LiquidationsStreamEvent::Order {
                    route,
                    generation,
                    order,
                } => {
                    if let Some(tracked) = self.routes.get_mut(&route)
                        && tracked.generation == generation
                    {
                        if !matches!(tracked.status, RouteStatus::Connected) {
                            tracked.status = RouteStatus::Connected;
                            status_dirty = true;
                        }
                        self.batch_orders_scratch.push(order);
                    }
                }
                LiquidationsStreamEvent::RouteFailed {
                    route,
                    generation,
                    error,
                } => {
                    if let Some(tracked) = self.routes.get_mut(&route)
                        && tracked.generation == generation
                    {
                        tracked.status = RouteStatus::Failed(error);
                        status_dirty = true;
                    }
                }
            }
        }

        if self.batch_orders_scratch.is_empty() {
            return (status_dirty, false, false);
        }

        let outcome = self.engine.ingest_live_batch(
            &self.batch_orders_scratch,
            frame_s,
            &mut self.flash_candidates_scratch,
            &mut self.audio_candidates_scratch,
        );
        self.maybe_play_batch_audio();

        if outcome.changed {
            let p_cap = self.last_primary_cap.max(1);
            let s_cap = self.last_split_short_cap.max(1);
            let l_cap = self.last_split_long_cap.max(1);
            let primary_delta = match self.config.display_mode.side_filter() {
                None => outcome.unified,
                Some(PositionSide::Short) => outcome.shorts,
                Some(PositionSide::Long) => outcome.longs,
            };
            self.primary_scroll.reconcile_after_batch(
                self.engine
                    .rows_for_filter(self.config.display_mode.side_filter()),
                p_cap,
                primary_delta,
            );
            self.split_short_scroll.reconcile_after_batch(
                self.engine.short_rows(),
                s_cap,
                outcome.shorts,
            );
            self.split_long_scroll.reconcile_after_batch(
                self.engine.long_rows(),
                l_cap,
                outcome.longs,
            );
        }

        (status_dirty, outcome.changed, outcome.stats_changed)
    }

    fn reset_all_scrolls(&mut self) {
        self.primary_scroll.reset();
        self.split_short_scroll.reset();
        self.split_long_scroll.reset();
    }
}

impl Widget for LiquidationsWidget {
    type Config = LiquidationsConfig;
    type Warm = LiquidationsWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.liquidations"),
        "widget.names.liquidations",
        WidgetCategory::Market,
        IconName::Flame,
        LiquidationsConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.liquidations")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(320.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        config.normalize();

        let (mut engine, primary_scroll, split_short_scroll, split_long_scroll) = match init.warm {
            Some(warm) => warm.into_parts(),
            None => (
                LiquidationsEngine::from_config(&config),
                StreamScrollState::default(),
                StreamScrollState::default(),
                StreamScrollState::default(),
            ),
        };
        let _ = engine.apply_filters(
            &config.selected_venues,
            &config.selected_symbols,
            config.min_notional,
        );

        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market = ctx.host.service::<dyn MarketDataSource>();
        let sound_handle = ctx.host.service::<LiquidationsSoundPlayerHandle>();
        let service = market.as_ref().map(|source| {
            LiquidationsStreamService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )
        });

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let view = LiquidationsView::mount(
            init.body_slot,
            header_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &config,
        );
        let hover_card = LiquidationsHoverCard::mount(&mut ctx.ui);

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            config,
            view,
            hover_card,
            symbol_picker: None,
            engine,
            flash: LiquidationsFlashTracker::new(),
            catalog,
            market,
            service,
            sound_handle,
            default_sound: DefaultLiquidationsSoundPlayer::new(),
            sound_throttle: CascadeSoundThrottle::new(),
            routes: AHashMap::with_capacity(4),
            has_loaded_routes: false,
            has_catalog_entries: false,
            has_perpetual_listings: false,
            primary_scroll,
            split_short_scroll,
            split_long_scroll,
            last_primary_cap: 0,
            last_split_short_cap: 0,
            last_split_long_cap: 0,
            context_menu_target: None,
            last_any_popup_open: false,
            pointer_hover: None,
            active_hover: None,
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            last_stats_tick_sec: None,
            last_status: None,
            events_scratch: Vec::with_capacity(128),
            batch_orders_scratch: Vec::with_capacity(128),
            actions_scratch: Vec::with_capacity(16),
            flash_candidates_scratch: Vec::with_capacity(64),
            audio_candidates_scratch: Vec::with_capacity(64),
        };

        widget.reconcile_catalog(ctx);
        widget.view.sync_filter_bar(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            &widget.config,
            true,
        );
        widget.render_body(ctx, false, true, true);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let mut catalog_dirty = false;
        if self.catalog.is_none() || self.market.is_none() || self.sound_handle.is_none() {
            let had_core = self.catalog.is_some() && self.market.is_some();
            self.ensure_services(ctx);
            if !had_core && self.catalog.is_some() && self.market.is_some() {
                self.reconcile_catalog(ctx);
                catalog_dirty = true;
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());
        if host_gen != self.last_host_catalog_gen || catalog_gen != self.last_catalog_gen {
            self.reconcile_catalog(ctx);
            catalog_dirty = true;
        }

        let mut filter_bar_dirty = catalog_dirty;
        let mut body_dirty = catalog_dirty;

        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_tracker_gen {
            self.last_venue_tracker_gen = venue_gen;
            let _ = self.sync_surface_status(ctx);
            body_dirty = true;
        }
        let mut allow_flash = false;
        let mut snap_summary = catalog_dirty;
        let mut force_styles = false;
        let mut summary_only_dirty = false;
        let mut hover_dirty = false;

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            if !self.engine.is_raw_empty() {
                body_dirty = true;
                hover_dirty = true;
            }
        }

        let frame_s = ctx.ui.window.clock_s();
        self.flash_candidates_scratch.clear();
        self.audio_candidates_scratch.clear();
        let (stream_status_dirty, stream_rows_changed, stream_stats_changed) =
            self.drain_stream_batch(frame_s);
        if stream_status_dirty {
            let _ = self.sync_surface_status(ctx);
            body_dirty = true;
        }
        if stream_rows_changed {
            body_dirty = true;
            allow_flash = true;
            hover_dirty = self.pointer_hover.is_some();
        } else if stream_stats_changed {
            summary_only_dirty = true;
        }

        if self.config.stats_window != StatsTimeWindow::All
            && self.engine.stats_rolling_len() > 0
            && let Some(now_ms) = self.engine.effective_now_ms(frame_s)
        {
            let sec = now_ms.div_euclid(1_000);
            if self.last_stats_tick_sec != Some(sec) {
                self.last_stats_tick_sec = Some(sec);
                if self
                    .engine
                    .advance_stats_clock(now_ms, self.config.stats_window)
                {
                    summary_only_dirty = true;
                }
            }
        }

        if let Some(picker) = self.symbol_picker.as_mut() {
            picker.sync_pending(ctx.ui.window);
            let picker_actions = picker.take_actions();
            if let Some(picker_action) = picker_actions.into_iter().next() {
                match picker_action {
                    SymbolPickerAction::Confirm => {
                        let next_selected = picker.draft_selected();
                        self.symbol_picker = None;
                        if self.config.selected_symbols != next_selected {
                            self.config.selected_symbols = next_selected;
                            self.config.normalize();
                            ctx.mark_config_dirty();
                            if self.engine.apply_filters(
                                &self.config.selected_venues,
                                &self.config.selected_symbols,
                                self.config.min_notional,
                            ) {
                                self.reset_all_scrolls();
                                self.flash.clear_gates();
                                body_dirty = true;
                            }
                            filter_bar_dirty = true;
                        }
                        hover_dirty = true;
                    }
                    SymbolPickerAction::Cancel | SymbolPickerAction::Dismissed => {
                        self.symbol_picker = None;
                        hover_dirty = true;
                    }
                }
            }
        }

        self.actions_scratch.clear();
        self.view.drain_actions(&mut self.actions_scratch);
        let actions = std::mem::take(&mut self.actions_scratch);
        let row_h = effective_row_height(ctx.ui.window, &ctx.ui.theme);

        for action in actions {
            match action {
                ViewAction::SelectDisplayMode(mode) => {
                    if self.config.display_mode != mode {
                        self.config.display_mode = mode;
                        ctx.mark_config_dirty();
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        self.context_menu_target = None;
                        self.pointer_hover = None;
                        self.active_hover = None;
                        body_dirty = true;
                        force_styles = true;
                        hover_dirty = true;
                    }
                    self.view.set_display_mode(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        self.config.display_mode,
                    );
                }
                ViewAction::ToggleAudioMenu => {
                    self.context_menu_target = None;
                    if self.view.is_audio_popup_open() {
                        self.view.close_popup(ctx.ui.window);
                        hover_dirty = true;
                    } else {
                        self.view.open_audio_popup(
                            &mut ctx.ui,
                            &ctx.host.language,
                            self.config.audio_enabled,
                            self.config.audio_min_notional,
                        );
                        hover_dirty = true;
                    }
                }
                ViewAction::ToggleAudioEnabled => {
                    self.config.audio_enabled = !self.config.audio_enabled;
                    self.sound_throttle.reset();
                    ctx.mark_config_dirty();
                    self.view.sync_audio_button(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &ctx.host.language,
                        self.config.audio_enabled,
                    );
                    self.view.sync_open_audio_popup(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &ctx.host.language,
                        self.config.audio_enabled,
                        self.config.audio_min_notional,
                    );
                }
                ViewAction::SelectAudioThreshold(threshold) => {
                    if self.config.audio_min_notional != threshold {
                        self.config.audio_min_notional = threshold;
                        ctx.mark_config_dirty();
                    }
                    self.view.sync_open_audio_popup(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &ctx.host.language,
                        self.config.audio_enabled,
                        self.config.audio_min_notional,
                    );
                }
                ViewAction::ToggleFilterPopover => {
                    self.context_menu_target = None;
                    if self.view.is_filter_popup_open() {
                        self.view.close_popup(ctx.ui.window);
                        hover_dirty = true;
                    } else {
                        if let Some(mut picker) = self.symbol_picker.take() {
                            picker.close_immediately(ctx.ui.window);
                        }
                        let mask = effective_filter_mask(&self.config.selected_venues);
                        let available = self.engine.available_venues().to_vec();
                        let engine = &self.engine;
                        self.view.open_filter_popover(
                            &mut ctx.ui,
                            &ctx.host.language,
                            &self.config,
                            &available,
                            |sym| !engine.is_symbol_available_for_mask(sym, mask),
                        );
                        hover_dirty = true;
                    }
                }
                ViewAction::SetSelectedVenues(venues) => {
                    let prev_venues = self.config.selected_venues.clone();
                    self.config.selected_venues = venues;
                    self.config.normalize();
                    for &venue in &self.config.selected_venues {
                        if !prev_venues.contains(&venue) && !self.is_venue_force_order_loaded(venue)
                        {
                            ctx.request_venue_action(VenueHostRequest::Connect(venue));
                        }
                    }
                    let all_selected_loaded = self
                        .config
                        .selected_venues
                        .iter()
                        .all(|&v| self.is_venue_force_order_loaded(v));
                    let pruned = if all_selected_loaded {
                        self.engine.prune_symbols_for_selected_venues(
                            &self.config.selected_venues,
                            &mut self.config.selected_symbols,
                        )
                    } else {
                        false
                    };
                    if self.config.selected_venues != prev_venues || pruned {
                        ctx.mark_config_dirty();
                        if self.engine.apply_filters(
                            &self.config.selected_venues,
                            &self.config.selected_symbols,
                            self.config.min_notional,
                        ) {
                            self.reset_all_scrolls();
                            self.flash.clear_gates();
                            body_dirty = true;
                        }
                        let _ = self.sync_surface_status(ctx);
                        filter_bar_dirty = true;
                    }
                    self.sync_open_filter_popover(ctx);
                    hover_dirty = true;
                }
                ViewAction::SelectMinNotional(filter) => {
                    if self.config.min_notional != filter {
                        self.config.min_notional = filter;
                        ctx.mark_config_dirty();
                        let _ = self.engine.apply_filters(
                            &self.config.selected_venues,
                            &self.config.selected_symbols,
                            self.config.min_notional,
                        );
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        self.sync_open_filter_popover(ctx);
                        filter_bar_dirty = true;
                        body_dirty = true;
                        hover_dirty = true;
                    }
                }
                ViewAction::RemoveSelectedSymbol(sym) => {
                    let before = self.config.selected_symbols.len();
                    self.config.selected_symbols.retain(|s| s != &sym);
                    if self.config.selected_symbols.len() != before {
                        ctx.mark_config_dirty();
                        let _ = self.engine.apply_filters(
                            &self.config.selected_venues,
                            &self.config.selected_symbols,
                            self.config.min_notional,
                        );
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        self.sync_open_filter_popover(ctx);
                        filter_bar_dirty = true;
                        body_dirty = true;
                        hover_dirty = true;
                    }
                }
                ViewAction::ResetAllFilters => {
                    if self.config.has_active_filters() {
                        self.config.selected_venues.clear();
                        self.config.selected_symbols.clear();
                        self.config.min_notional = MinNotionalFilter::All;
                        ctx.mark_config_dirty();
                        let _ = self.engine.apply_filters(
                            &self.config.selected_venues,
                            &self.config.selected_symbols,
                            self.config.min_notional,
                        );
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        self.sync_open_filter_popover(ctx);
                        filter_bar_dirty = true;
                        body_dirty = true;
                        hover_dirty = true;
                    }
                }
                ViewAction::OpenSymbolPicker => {
                    self.view.close_popup(ctx.ui.window);
                    self.context_menu_target = None;
                    if let Some(mut existing) = self.symbol_picker.take() {
                        existing.close_immediately(ctx.ui.window);
                    }
                    let available = self
                        .engine
                        .available_symbols_for_mask(self.engine.venue_mask());
                    let picker = SymbolPickerModal::mount(
                        &mut ctx.ui,
                        &ctx.host.language,
                        available,
                        &self.config.selected_symbols,
                    );
                    self.symbol_picker = Some(picker);
                    hover_dirty = true;
                }
                ViewAction::SelectStatsWindow(window_sel) => {
                    if self.config.stats_window != window_sel {
                        self.config.stats_window = window_sel;
                        ctx.mark_config_dirty();
                        if let Some(now_ms) = self.engine.effective_now_ms(frame_s) {
                            let _ = self.engine.advance_stats_clock(now_ms, window_sel);
                        }
                        summary_only_dirty = true;
                    }
                    hover_dirty = true;
                }
                ViewAction::Scroll(lane, delta_y) => {
                    let delta_rows = scroll_delta_to_rows(delta_y, row_h);
                    if delta_rows != 0 {
                        let cap = self.lane_capacity(ctx, lane);
                        let moved = match lane {
                            StreamLane::Primary => {
                                let rows = self
                                    .engine
                                    .rows_for_filter(self.config.display_mode.side_filter());
                                self.primary_scroll.scroll_by(rows, cap, delta_rows)
                            }
                            StreamLane::SplitShort => self.split_short_scroll.scroll_by(
                                self.engine.short_rows(),
                                cap,
                                delta_rows,
                            ),
                            StreamLane::SplitLong => self.split_long_scroll.scroll_by(
                                self.engine.long_rows(),
                                cap,
                                delta_rows,
                            ),
                        };
                        if moved {
                            body_dirty = true;
                            hover_dirty = true;
                        }
                    }
                }
                ViewAction::SetScroll(lane, next_off) => {
                    let cap = self.lane_capacity(ctx, lane);
                    let moved = match lane {
                        StreamLane::Primary => {
                            let rows = self
                                .engine
                                .rows_for_filter(self.config.display_mode.side_filter());
                            let prev = self.primary_scroll.offset;
                            self.primary_scroll.offset = next_off;
                            self.primary_scroll.clamp_to(rows, cap);
                            self.primary_scroll.offset != prev
                        }
                        StreamLane::SplitShort => {
                            let rows = self.engine.short_rows();
                            let prev = self.split_short_scroll.offset;
                            self.split_short_scroll.offset = next_off;
                            self.split_short_scroll.clamp_to(rows, cap);
                            self.split_short_scroll.offset != prev
                        }
                        StreamLane::SplitLong => {
                            let rows = self.engine.long_rows();
                            let prev = self.split_long_scroll.offset;
                            self.split_long_scroll.offset = next_off;
                            self.split_long_scroll.clamp_to(rows, cap);
                            self.split_long_scroll.offset != prev
                        }
                    };
                    if moved {
                        body_dirty = true;
                        hover_dirty = true;
                    }
                }
                ViewAction::JumpToLatest(lane) => {
                    let scroll = match lane {
                        StreamLane::Primary => &mut self.primary_scroll,
                        StreamLane::SplitShort => &mut self.split_short_scroll,
                        StreamLane::SplitLong => &mut self.split_long_scroll,
                    };
                    if scroll.is_paused() || scroll.missed_live_count > 0 {
                        scroll.reset();
                        body_dirty = true;
                        hover_dirty = true;
                    }
                }
                ViewAction::HoverMove(lane, pos) => {
                    self.pointer_hover = Some((lane, pos));
                    hover_dirty = true;
                }
                ViewAction::HoverLeave(lane) => {
                    if self.pointer_hover.is_some_and(|(l, _)| l == lane) {
                        self.pointer_hover = None;
                        hover_dirty = true;
                    }
                }
                ViewAction::OpenRowContextMenu(lane, pos) => {
                    let (rows, scroll_offset) = match lane {
                        StreamLane::Primary => (
                            self.engine
                                .rows_for_filter(self.config.display_mode.side_filter()),
                            self.primary_scroll.offset,
                        ),
                        StreamLane::SplitShort => {
                            (self.engine.short_rows(), self.split_short_scroll.offset)
                        }
                        StreamLane::SplitLong => {
                            (self.engine.long_rows(), self.split_long_scroll.offset)
                        }
                    };
                    if let Some((target, _)) = self.view.hit_test_row(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        lane,
                        pos,
                        scroll_offset,
                        rows,
                    ) && let Some(row) = self.row_at(lane, target.index)
                    {
                        self.context_menu_target = Some((lane, row.id));
                        let unified_symbol = match self.engine.listing(row.listing_id) {
                            Some(l) => l.unified_symbol.clone(),
                            None => SmolStr::new_static(""),
                        };
                        self.view.open_row_context_menu(
                            &mut ctx.ui,
                            &ctx.host.language,
                            RowContextMenuParams {
                                position: pos,
                                venue: row.venue,
                                unified_symbol,
                                has_active_filters: self.config.has_active_filters(),
                            },
                        );
                        hover_dirty = true;
                    }
                }
                ViewAction::ContextFilterSymbol(symbol) => {
                    self.view.close_popup(ctx.ui.window);
                    self.context_menu_target = None;
                    hover_dirty = true;
                    if !symbol.is_empty()
                        && (self.config.selected_symbols.len() != 1
                            || self.config.selected_symbols.first() != Some(&symbol))
                    {
                        self.config.selected_symbols = vec![symbol];
                        self.config.normalize();
                        ctx.mark_config_dirty();
                        let _ = self.engine.apply_filters(
                            &self.config.selected_venues,
                            &self.config.selected_symbols,
                            self.config.min_notional,
                        );
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        filter_bar_dirty = true;
                        body_dirty = true;
                    }
                }
                ViewAction::ContextFilterVenue(venue) => {
                    self.view.close_popup(ctx.ui.window);
                    self.context_menu_target = None;
                    hover_dirty = true;
                    let next_venues = vec![venue];
                    let pruned = self.engine.prune_symbols_for_selected_venues(
                        &next_venues,
                        &mut self.config.selected_symbols,
                    );
                    if self.config.selected_venues != next_venues || pruned {
                        self.config.selected_venues = next_venues;
                        self.config.normalize();
                        ctx.mark_config_dirty();
                        let _ = self.engine.apply_filters(
                            &self.config.selected_venues,
                            &self.config.selected_symbols,
                            self.config.min_notional,
                        );
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        filter_bar_dirty = true;
                        body_dirty = true;
                    }
                }
                ViewAction::ContextCopySymbol(symbol) => {
                    self.view.close_popup(ctx.ui.window);
                    self.context_menu_target = None;
                    hover_dirty = true;
                    if !symbol.is_empty() {
                        ctx.host.set_clipboard(symbol.as_str());
                    }
                }
                ViewAction::ContextClearFilters => {
                    self.view.close_popup(ctx.ui.window);
                    self.context_menu_target = None;
                    hover_dirty = true;
                    if self.config.has_active_filters() {
                        self.config.selected_venues.clear();
                        self.config.selected_symbols.clear();
                        self.config.min_notional = MinNotionalFilter::All;
                        ctx.mark_config_dirty();
                        let _ = self.engine.apply_filters(&[], &[], MinNotionalFilter::All);
                        self.reset_all_scrolls();
                        self.flash.clear_gates();
                        filter_bar_dirty = true;
                        body_dirty = true;
                    }
                }
                ViewAction::EscapePressed => {
                    if self.view.active_popup_root().is_some() {
                        self.view.close_popup(ctx.ui.window);
                        self.context_menu_target = None;
                        hover_dirty = true;
                    }
                }
                ViewAction::PopupDismissed(pid) => {
                    self.view.handle_popup_dismissed(ctx.ui.window, pid);
                    self.context_menu_target = None;
                    hover_dirty = true;
                }
            }
        }

        if self.view.sync_popup_dismissed(ctx.ui.window) {
            self.context_menu_target = None;
            hover_dirty = true;
        }
        let any_popup_open = ctx.ui.window.has_open_popups();
        if any_popup_open != self.last_any_popup_open {
            self.last_any_popup_open = any_popup_open;
            hover_dirty = true;
        }
        if self.context_menu_target.is_some() && !self.view.is_context_menu_popup_open() {
            self.context_menu_target = None;
            hover_dirty = true;
        }

        if self
            .view
            .sync_responsive_layout(ctx.ui.window, &ctx.ui.theme)
        {
            body_dirty = true;
            force_styles = true;
            snap_summary = true;
        }
        if self.view.geometry_changed(ctx.ui.window, &ctx.ui.theme) {
            body_dirty = true;
            snap_summary = true;
        }

        if filter_bar_dirty {
            self.view.sync_filter_bar(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &self.config,
                false,
            );
        }

        if body_dirty {
            self.render_body(ctx, allow_flash, snap_summary, force_styles);
        } else if summary_only_dirty {
            let summary = self.engine.window_summary(self.config.stats_window);
            let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
            self.view.sync_summary_bar(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                summary,
                reduce_motion,
                false,
            );
        }

        if hover_dirty || body_dirty {
            self.sync_hover(ctx);
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_catalog(ctx);
        let Some(catalog) = self.catalog.clone() else {
            self.render_body(ctx, false, true, false);
            return;
        };
        let snapshot = catalog.snapshot();

        let failed_routes: Vec<VenueRoute> = self
            .routes
            .iter()
            .filter(|(_, tracked)| matches!(tracked.status, RouteStatus::Failed(_)))
            .map(|(route, _)| route.clone())
            .collect();

        for route in failed_routes {
            let keys = collect_perpetual_listing_keys(&snapshot, &route);
            if keys.is_empty() {
                continue;
            }
            if let Some(tracked) = self.routes.get_mut(&route) {
                let shared = Arc::new(keys.clone());
                tracked.listing_keys = keys;
                tracked.generation = tracked.generation.wrapping_add(1).max(1);
                tracked.status = RouteStatus::Connecting;
                if let Some(service) = &self.service {
                    service.start_route(route, tracked.generation, shared);
                }
            }
        }

        self.render_body(ctx, false, true, false);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.context_menu_target = None;
        if let Some(mut picker) = self.symbol_picker.take() {
            picker.close_immediately(ctx.ui.window);
        }
        self.view
            .apply_theme_and_locale(&mut ctx.ui, &ctx.host.language, &self.config);
        let theme = ctx.ui.theme.clone();
        self.hover_card.apply_theme(ctx.ui.window, &theme);
        self.update_hover_card_labels(ctx);
        self.last_status = None;
        self.render_body(ctx, false, true, true);
        self.sync_hover(ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
        } else if action_id == ACTION_CONFIGURE_CREDENTIALS {
            let candidates = if !self.config.selected_venues.is_empty() {
                self.config.selected_venues.clone()
            } else {
                venues_supporting(CapabilityId::ForceOrder)
            };
            if let Some(venue) = candidates
                .iter()
                .copied()
                .find(|&v| ctx.host.needs_credentials(v))
                .or_else(|| candidates.first().copied())
            {
                ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(venue));
            }
        } else if action_id == ACTION_OPEN_CONNECTION_CENTER {
            ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        VenueMask::from_slice(&self.config.selected_venues)
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        if self.engine.is_raw_empty() && self.engine.stats_rolling_len() == 0 {
            return None;
        }
        Some(LiquidationsWarm::new(
            self.engine.clone(),
            self.primary_scroll,
            self.split_short_scroll,
            self.split_long_scroll,
        ))
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        if let Some(mut picker) = self.symbol_picker.take() {
            picker.close_immediately(ctx.ui.window);
        }
        self.view.unmount(ctx.ui.window);
        self.hover_card.unmount(ctx.ui.window);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}

fn scroll_delta_to_rows(delta_y: f32, row_h: f32) -> isize {
    if !delta_y.is_finite() || delta_y.abs() < 1e-3 {
        return 0;
    }
    let step = (delta_y / row_h.max(1.0)).round() as isize;
    if step != 0 {
        step
    } else if delta_y > 0.0 {
        1
    } else {
        -1
    }
}
