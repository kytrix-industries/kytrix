use std::{any::Any, cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use i18n::t;
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    market::Ticker,
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::{button::ButtonTone, scrollbar::OverlayScrollbarHandle},
    kit::icon::IconName,
    math::LogicalPoint,
    tree::NodeId,
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::FollowOutcome,
    identity::WidgetId,
    persistence::{TabId, VersionedWidgetConfig, WidgetConfig},
    services::{
        InstrumentPickerPurpose, InstrumentPickerRequest, LanguageState, PickerHandle,
        VenueHostRequest,
    },
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, ACTION_SELECT_INSTRUMENT,
        LocalizedText, NoticeSpec, WidgetStatusState, action_connect_venue, decode_connect_venue,
        venue_waiting_notice,
    },
    tab_strip::{PaneTabItem, PaneTabStrip, PaneTabStripConfig, TabStripEvent},
    warm_cache::WarmPayload,
};

use crate::{
    config::{MAX_WATCHLISTS, WatchlistConfig, WatchlistGroupConfig, WatchlistSort},
    engine::{
        ActiveMarketWindow, BreadthStats, FilterPolarity, SparklineRing, UniverseId,
        WatchlistEngine, WatchlistWarm,
    },
    flash::{FlashCandidate, WatchlistFlashTracker},
    format::{
        MarketTableKind, PriceDirection, format_hover_ticker_details, format_updated_time,
        format_value_with_unit,
    },
    stream::{StreamHealth, WatchlistStreamEvent, WatchlistStreamService},
    view::{
        HoverCardLabels, HoverCardPayload, HoverRowTarget, RowSyncOptions, ViewAction, WatchColumn,
        WatchlistHoverCard, WatchlistView, WidthTier, effective_row_height,
    },
};

#[derive(Clone, Copy, Debug)]
struct DragReorderState {
    source_id: UniverseId,
    source_pinned: bool,
    target_projected: usize,
}

struct WatchlistDetachProbe {
    keys: Vec<ListingKey>,
}

struct MergedWatchlist {
    group: WatchlistGroupConfig,
    snapshots: AHashMap<ListingKey, Ticker>,
    sparklines: AHashMap<ListingKey, SparklineRing>,
}

pub struct WatchlistWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    tab_strip: PaneTabStrip,
    view: WatchlistView,
    hover_card: WatchlistHoverCard,
    engine: WatchlistEngine,
    flash: WatchlistFlashTracker,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    service: Option<WatchlistStreamService>,
    active_picker: Option<PickerHandle>,
    picker_queue: Rc<RefCell<Vec<InstrumentSelection>>>,
    feedback_banner: Option<SmolStr>,
    scroll_offset_px: f32,
    scroll_row_offset: usize,
    pointer_pos: Option<LogicalPoint>,
    hover_target: Option<HoverRowTarget>,
    context_menu_row: Option<UniverseId>,
    drag_state: Option<DragReorderState>,
    renaming_list_idx: Option<usize>,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_venue_tracker_gen: u64,
    last_time_zone: UtcOffset,
    last_cap: usize,
    pending_config_dirty: bool,
    actions_scratch: Vec<ViewAction>,
    tabs_scratch: Vec<PaneTabItem>,
    flash_scratch: Vec<FlashCandidate>,
}

impl WatchlistWidget {
    pub const fn body_root_node(&self) -> NodeId {
        self.view.body_root()
    }

    pub const fn table_slot_node(&self) -> NodeId {
        self.view.table_slot()
    }

    pub const fn hover_card_node(&self) -> Option<NodeId> {
        self.hover_card.root()
    }

    pub const fn hover_card_visible(&self) -> bool {
        self.hover_card.is_visible()
    }

    pub const fn hover_card_label_nodes(&self) -> Option<&[NodeId; 12]> {
        self.hover_card.label_nodes()
    }

    pub const fn hover_card_value_nodes(&self) -> Option<&[NodeId; 11]> {
        self.hover_card.value_nodes()
    }

    pub const fn hover_card_range_track_node(&self) -> Option<NodeId> {
        self.hover_card.range_track_node()
    }

    pub const fn hover_card_range_fill_clip_node(&self) -> Option<NodeId> {
        self.hover_card.range_fill_clip_node()
    }

    pub const fn hover_card_range_fill_node(&self) -> Option<NodeId> {
        self.hover_card.range_fill_node()
    }

    pub const fn hover_card_range_dot_node(&self) -> Option<NodeId> {
        self.hover_card.range_dot_node()
    }

    pub const fn is_renaming(&self) -> bool {
        self.view.is_renaming()
    }

    pub const fn rename_text_node(&self) -> Option<NodeId> {
        self.view.rename_text_node()
    }

    pub const fn rename_confirm_btn_node(&self) -> Option<NodeId> {
        self.view.rename_confirm_btn()
    }

    pub const fn rename_cancel_btn_node(&self) -> Option<NodeId> {
        self.view.rename_cancel_btn()
    }

    pub const fn backdrop_layer_node(&self) -> NodeId {
        self.view.backdrop_layer()
    }

    pub fn mounted_row_slots(&self) -> usize {
        self.view.mounted_row_slots()
    }

    pub const fn toolbar_node(&self) -> NodeId {
        self.view.toolbar_node()
    }

    pub const fn polarity_control_node(&self) -> NodeId {
        self.view.polarity_control_node()
    }

    pub const fn polarity(&self) -> FilterPolarity {
        self.engine.polarity()
    }

    pub const fn new_list_btn_node(&self) -> NodeId {
        self.tab_strip.add_button_node()
    }

    pub const fn add_instrument_btn_node(&self) -> NodeId {
        self.view.add_instrument_btn()
    }

    pub const fn retry_all_btn_node(&self) -> NodeId {
        self.view.retry_all_btn()
    }

    pub const fn hover_drag_handle_node(&self) -> NodeId {
        self.view.hover_drag_handle()
    }

    pub const fn hover_drag_icon_node(&self) -> NodeId {
        self.view.hover_drag_icon()
    }

    pub const fn tab_strip(&self) -> &PaneTabStrip {
        &self.tab_strip
    }

    pub fn tab_node(&self, idx: usize) -> Option<NodeId> {
        self.tab_strip.tab_node_at(idx)
    }

    pub fn tab_close_btn_node(&self, idx: usize) -> Option<NodeId> {
        let id = self.engine.lists().get(idx)?.id.clone();
        self.tab_strip.tab_close_button(&TabId::new(id))
    }

    pub fn list_ids(&self) -> Vec<SmolStr> {
        self.engine.lists().iter().map(|l| l.id.clone()).collect()
    }

    pub fn header_col_node(&self, col: WatchColumn) -> NodeId {
        self.view.header_col_node(col)
    }

    pub fn header_label_node(&self, col: WatchColumn) -> Option<NodeId> {
        self.view.header_label_node(col)
    }

    pub fn header_sort_icon_node(&self, col: WatchColumn) -> Option<NodeId> {
        self.view.header_sort_icon_node(col)
    }

    pub fn polarity_btn_node(&self, polarity: FilterPolarity) -> NodeId {
        self.view.polarity_btn_node(polarity)
    }

    pub fn row_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_node(slot)
    }

    pub fn row_cell_node(&self, slot: usize, col: WatchColumn) -> Option<NodeId> {
        self.view.row_cell_node(slot, col)
    }

    pub fn row_pin_icon_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_pin_icon_node(slot)
    }

    pub fn row_venue_icon_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_venue_icon_node(slot)
    }

    pub fn row_price_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_price_node(slot)
    }

    pub fn row_change_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_change_node(slot)
    }

    pub fn row_pct_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_pct_node(slot)
    }

    pub fn row_volume_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_volume_node(slot)
    }

    pub fn row_notional_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_notional_node(slot)
    }

    pub const fn hover_veil_node(&self) -> NodeId {
        self.view.hover_veil_node()
    }

    pub const fn hover_edge_node(&self) -> NodeId {
        self.view.hover_edge_node()
    }

    pub fn table_chart_canvas_node(&self) -> NodeId {
        self.view.table_chart_canvas()
    }

    pub const fn table_scrollbar(&self) -> &OverlayScrollbarHandle {
        self.view.table_scrollbar()
    }

    pub const fn scroll_offset_px(&self) -> f32 {
        self.scroll_offset_px
    }

    pub fn row_flash_node(&self, slot: usize) -> Option<NodeId> {
        self.view.row_flash_node(slot)
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.view.active_popup_root()
    }

    pub const fn active_width_tier(&self) -> WidthTier {
        self.view.width_tier()
    }

    pub const fn active_window(&self) -> ActiveMarketWindow {
        self.engine.active_window()
    }

    pub fn active_sort(&self) -> Option<WatchlistSort> {
        self.engine.active_list().sort
    }

    pub const fn breadth(&self) -> BreadthStats {
        self.engine.breadth()
    }

    pub fn active_list_index(&self) -> usize {
        self.engine.active_list_index()
    }

    pub fn list_count(&self) -> usize {
        self.engine.lists().len()
    }

    pub fn projected_keys(&self) -> Vec<ListingKey> {
        self.engine
            .projected()
            .iter()
            .filter_map(|&id| self.engine.entry(id).map(|e| e.key.clone()))
            .collect()
    }

    pub const fn flash_triggers_total(&self) -> u64 {
        self.flash.triggers_total()
    }

    pub const fn flash_attenuated_total(&self) -> u64 {
        self.flash.attenuated_triggers_total()
    }

    pub const fn projection_rebuilds(&self) -> u64 {
        self.engine.projection_rebuilds()
    }

    pub const fn scroll_row_offset(&self) -> usize {
        self.scroll_row_offset
    }

    pub fn sparkline_len(&self, key: &ListingKey) -> usize {
        self.engine
            .id_for_key(key)
            .and_then(|id| self.engine.entry(id))
            .map_or(0, |e| e.sparkline.len())
    }

    fn is_hover_frozen(&self) -> bool {
        self.pointer_pos.is_some() || self.drag_state.is_some() || self.context_menu_row.is_some()
    }

    fn close_active_popup(&mut self, window: &mut ui::app::Window) {
        self.context_menu_row = None;
        self.view.close_popup(window);
    }

    fn visible_target_for_id(&self, id: UniverseId) -> Option<HoverRowTarget> {
        let projected = self.engine.projected();
        let proj_idx = projected.iter().position(|&pid| pid == id)?;
        let visible_slot = proj_idx.checked_sub(self.scroll_row_offset)?;
        (visible_slot < self.view.visible_count()).then_some(HoverRowTarget {
            visible_slot,
            projected_index: proj_idx,
            id,
        })
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) {
        if self.catalog.is_none() {
            self.catalog = ctx.host.service::<dyn CatalogReader>();
        }
        if self.market.is_none() {
            self.market = ctx.host.service::<dyn MarketDataSource>();
        }
        if self.service.is_none()
            && let Some(market) = &self.market
        {
            self.service = Some(WatchlistStreamService::new(
                Arc::clone(market),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        if self.engine.unique_count() == 0 {
            let notice = NoticeSpec::new(LocalizedText::key("widget.watchlist.add"))
                .with_description(LocalizedText::key("widget.descriptions.watchlist"))
                .with_icon(Some(IconName::Plus))
                .with_primary_action(
                    ACTION_SELECT_INSTRUMENT,
                    LocalizedText::key("widget.watchlist.add"),
                );
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
            return;
        }

        if self.engine.any_loaded_entry() {
            ctx.set_status(WidgetStatusState::Ready, true);
            return;
        }

        let venues = self.engine.distinct_referenced_venues(3);
        let notice = if venues.len() == 1 {
            let venue = venues[0];
            venue_waiting_notice(
                venue,
                &ctx.host.venue_state(venue),
                ctx.host.needs_credentials(venue),
                &ctx.host.language,
                Some((
                    ACTION_SELECT_INSTRUMENT,
                    LocalizedText::key("widget.watchlist.add"),
                )),
            )
        } else {
            let tr = ctx.host.language.translate();
            let mut spec =
                NoticeSpec::new(LocalizedText::key("widget.common.no_venue_connected_title"))
                    .with_description(LocalizedText::key("widget.common.no_venue_connected_desc"))
                    .with_icon(Some(IconName::WifiSlash));
            for (idx, &venue) in venues.iter().enumerate() {
                let venue_name = ctx.host.language.text(venue.display_name_key());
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
        };
        ctx.set_status(WidgetStatusState::Waiting(notice), false);
    }

    fn reconcile_catalog(&mut self, ctx: &mut WidgetContext<'_>, mark_dirty_now: bool) {
        self.ensure_service(ctx);
        let now_s = ctx.ui.window.clock_s();
        let snapshot = self.catalog.as_ref().map(|c| c.snapshot());
        let outcome = self
            .engine
            .reconcile_catalog(snapshot.as_deref(), ctx.host, now_s);

        if let Some(service) = &self.service {
            for key in &outcome.stop_streams {
                service.stop(key);
            }
            for (key, stream_gen) in &outcome.start_streams {
                service.start(key.clone(), *stream_gen);
            }
        }
        if outcome.pruned_any {
            if mark_dirty_now {
                ctx.mark_config_dirty();
            } else {
                self.pending_config_dirty = true;
            }
        }
        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = snapshot.as_ref().map(|s| s.generation());
        self.sync_surface_status(ctx);
    }

    fn clamp_scroll(&mut self, ctx: &WidgetContext<'_>) -> usize {
        let cap = self
            .view
            .compute_row_capacity(ctx.ui.window, &ctx.ui.theme)
            .max(1);
        self.last_cap = cap;
        let total = self.engine.projected().len();
        let max_rows = total.saturating_sub(cap);
        let eff_h = effective_row_height(ctx.ui.window, &ctx.ui.theme).max(1.0);
        let max_px = (max_rows as f32) * eff_h;
        self.scroll_offset_px = self.scroll_offset_px.clamp(0.0, max_px);
        self.scroll_row_offset = ((self.scroll_offset_px / eff_h).round() as usize).min(max_rows);
        cap
    }

    fn refresh_hover_target(&mut self, ctx: &WidgetContext<'_>) {
        let Some(pos) = self.pointer_pos else {
            self.hover_target = None;
            return;
        };
        let Some(slot) = self.view.slot_from_point(ctx.ui.window, &ctx.ui.theme, pos) else {
            self.hover_target = None;
            return;
        };
        let proj_idx = self.scroll_row_offset + slot;
        let Some(&id) = self.engine.projected().get(proj_idx) else {
            self.hover_target = None;
            return;
        };
        self.hover_target = Some(HoverRowTarget {
            visible_slot: slot,
            projected_index: proj_idx,
            id,
        });
    }

    fn sync_hover_and_card(&mut self, ctx: &mut WidgetContext<'_>) {
        let dragging = self.drag_state.is_some();
        let popup_open = self.view.active_popup_root().is_some();
        let theme = ctx.ui.theme.clone();
        let effective_hover = if dragging {
            None
        } else if let Some(ctx_id) = self.context_menu_row {
            self.visible_target_for_id(ctx_id)
        } else if popup_open {
            None
        } else {
            self.hover_target
        };
        self.view.sync_hover_overlays(
            ctx.ui.window,
            &theme,
            &self.engine,
            effective_hover,
            !dragging && !popup_open,
        );

        if dragging || popup_open {
            self.hover_card.hide(ctx.ui.window, &theme);
            return;
        }

        let Some(target) = self.hover_target else {
            self.hover_card.hide(ctx.ui.window, &theme);
            return;
        };
        let Some(entry) = self.engine.entry(target.id) else {
            self.hover_card.hide(ctx.ui.window, &theme);
            return;
        };
        let Some(_row_rect) = self
            .view
            .row_screen_rect(ctx.ui.window, &theme, target.visible_slot)
        else {
            self.hover_card.hide(ctx.ui.window, &theme);
            return;
        };

        let anchor = self
            .view
            .row_node(target.visible_slot)
            .unwrap_or(self.body_slot);
        let payload = build_hover_payload(entry, &ctx.host.language, self.last_time_zone);
        self.hover_card.show(&mut ctx.ui, anchor, payload);
    }

    fn sync_header_tabs(&mut self, ctx: &mut WidgetContext<'_>, force: bool) {
        let lists = self.engine.lists();
        let active_idx = self.engine.active_list_index();
        let closable = lists.len() > 1;
        let lang = &ctx.host.language;
        self.tabs_scratch.clear();
        for (idx, list) in lists.iter().enumerate() {
            self.tabs_scratch.push(PaneTabItem {
                id: TabId::new(list.id.clone()),
                label: list.display_name(lang),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: idx == active_idx,
                closable,
                inline_action: None,
            });
        }
        let cfg = PaneTabStripConfig {
            show_add_button: true,
            add_button_disabled: lists.len() >= MAX_WATCHLISTS,
            add_button_tooltip: lang.text("widget.watchlist.new_list"),
            allow_reorder: true,
            allow_detach: true,
            allow_single_detach: true,
        };
        self.tab_strip
            .sync(&mut ctx.ui, &self.tabs_scratch, &cfg, force);
    }

    fn sync_all_view(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        snap_footer: bool,
        force_styles: bool,
    ) {
        let tier_changed = self.view.sync_responsive_width(ctx.ui.window);
        let effective_force = force_styles || tier_changed;
        let cap = self.clamp_scroll(ctx);
        let theme = ctx.ui.theme.clone();
        self.view.sync_banner(
            &mut ctx.ui,
            &ctx.host.language,
            self.feedback_banner.as_ref(),
        );
        self.sync_header_tabs(ctx, effective_force);
        self.view.sync_toolbar(
            ctx.ui.window,
            &theme,
            self.engine.polarity(),
            effective_force,
        );
        self.view.sync_headers(
            ctx.ui.window,
            &theme,
            &ctx.host.language,
            self.engine.active_window(),
            self.engine.active_list().sort,
            effective_force,
        );
        self.view.sync_rows(
            &mut ctx.ui,
            &ctx.host.language,
            &self.engine,
            &mut self.flash,
            &self.flash_scratch,
            RowSyncOptions {
                scroll_offset: self.scroll_row_offset,
                scroll_offset_px: self.scroll_offset_px,
                cap,
                allow_flash,
                force_styles: effective_force,
            },
        );
        self.flash_scratch.clear();
        self.view.sync_footer(
            ctx.ui.window,
            &theme,
            &ctx.host.language,
            self.engine.breadth(),
            snap_footer,
            effective_force,
        );
        self.refresh_hover_target(ctx);
        self.sync_hover_and_card(ctx);
    }

    fn sync_live_view(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        allow_flash: bool,
        force_hover_sync: bool,
        sync_footer: bool,
    ) {
        let cap = self.clamp_scroll(ctx);
        let theme = ctx.ui.theme.clone();
        self.view.sync_rows(
            &mut ctx.ui,
            &ctx.host.language,
            &self.engine,
            &mut self.flash,
            &self.flash_scratch,
            RowSyncOptions {
                scroll_offset: self.scroll_row_offset,
                scroll_offset_px: self.scroll_offset_px,
                cap,
                allow_flash,
                force_styles: false,
            },
        );
        self.flash_scratch.clear();
        if sync_footer {
            self.view.sync_footer(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                self.engine.breadth(),
                false,
                false,
            );
        }
        if force_hover_sync || self.hover_target.is_some() || self.context_menu_row.is_some() {
            self.refresh_hover_target(ctx);
            self.sync_hover_and_card(ctx);
        }
    }

    fn handle_open_picker(&mut self, ctx: &mut WidgetContext<'_>) {
        let request = InstrumentPickerRequest {
            pane_id: ctx.pane_id.clone(),
            tab_id: None,
            current: None,
            capability: InstrumentCapabilitySpec::new(CapabilityId::Tickers),
            purpose: InstrumentPickerPurpose::AddTab,
        };
        let queue = Rc::clone(&self.picker_queue);
        let dispatcher = ctx.host.dispatcher.clone();
        let handle = ctx.host.open_instrument_picker(
            request,
            Box::new(move |selection| {
                queue.borrow_mut().push(selection);
                dispatcher.wake();
            }),
        );
        self.active_picker = Some(handle);
    }

    fn handle_add_picked(&mut self, selection: InstrumentSelection, ctx: &mut WidgetContext<'_>) {
        self.ensure_service(ctx);
        let snapshot = self.catalog.as_ref().map(|c| c.snapshot());
        let now_s = ctx.ui.window.clock_s();
        match self.engine.add_entry_to_active(
            selection.listing,
            snapshot.as_deref(),
            ctx.host,
            now_s,
        ) {
            Ok((_id, start)) => {
                self.feedback_banner = None;
                if let Some((key, stream_gen)) = start
                    && let Some(service) = &self.service
                {
                    service.start(key, stream_gen);
                }
                ctx.mark_config_dirty();
                self.sync_surface_status(ctx);
            }
            Err(err) => {
                self.feedback_banner = Some(err.localize(&ctx.host.language));
            }
        }
    }

    fn publish_row(&mut self, id: UniverseId, ctx: &mut WidgetContext<'_>) -> bool {
        let Some(entry) = self.engine.entry(id) else {
            return false;
        };
        if !entry.route_loaded {
            return false;
        }
        ctx.publish_follow(InstrumentSelection::new(entry.key.clone()));
        self.feedback_banner.take().is_some()
    }

    fn handle_retry_id(&mut self, id: UniverseId, ctx: &mut WidgetContext<'_>) {
        self.ensure_service(ctx);
        if let Some((key, stream_gen)) = self.engine.prepare_retry(id)
            && let Some(service) = &self.service
        {
            service.start(key, stream_gen);
        }
    }

    fn handle_remove_active_id(&mut self, id: UniverseId, ctx: &mut WidgetContext<'_>) {
        let now_s = ctx.ui.window.clock_s();
        if let Some(stopped) = self.engine.remove_from_active(id, now_s) {
            self.flash.remove_key(id.0);
            if let Some(service) = &self.service {
                service.stop(&stopped);
            }
        }
        self.feedback_banner = None;
        ctx.mark_config_dirty();
        self.sync_surface_status(ctx);
    }

    fn handle_remove_all_id(&mut self, id: UniverseId, ctx: &mut WidgetContext<'_>) {
        let now_s = ctx.ui.window.clock_s();
        if let Some(stopped) = self.engine.remove_from_all(id, now_s) {
            self.flash.remove_key(id.0);
            if let Some(service) = &self.service {
                service.stop(&stopped);
            }
        }
        self.feedback_banner = None;
        ctx.mark_config_dirty();
        self.sync_surface_status(ctx);
    }

    fn handle_drag_move(&mut self, pos: LogicalPoint, ctx: &mut WidgetContext<'_>) {
        let Some(drag) = self.drag_state.as_mut() else {
            return;
        };
        let slot_rect = ctx.ui.window.node_screen_rect(self.view.table_slot());
        let eff_h = effective_row_height(ctx.ui.window, &ctx.ui.theme).max(1.0);
        let rel_y = (pos.y.value() - slot_rect.origin.y.value()).max(0.0);
        let vis_slot = (rel_y / eff_h).floor() as usize;
        let pin_len = self.engine.pinned_projected_len();
        let total = self.engine.projected().len();
        let (band_start, band_end) = if drag.source_pinned {
            (0, pin_len)
        } else {
            (pin_len, total)
        };
        if band_end <= band_start {
            return;
        }
        let target_proj = (self.scroll_row_offset + vis_slot).clamp(band_start, band_end - 1);
        drag.target_projected = target_proj;
        let indicator_vis = target_proj.saturating_sub(self.scroll_row_offset);
        let theme = ctx.ui.theme.clone();
        self.view
            .sync_drag_indicator(ctx.ui.window, &theme, Some(indicator_vis));
    }

    fn handle_drag_finish(&mut self, pos: LogicalPoint, ctx: &mut WidgetContext<'_>) -> bool {
        self.handle_drag_move(pos, ctx);
        let theme = ctx.ui.theme.clone();
        self.view.sync_drag_indicator(ctx.ui.window, &theme, None);
        self.view.set_dragging_flag(false);
        let Some(drag) = self.drag_state.take() else {
            return false;
        };
        let now_s = ctx.ui.window.clock_s();
        if self
            .engine
            .reorder_in_active(drag.source_id, drag.target_projected, now_s)
        {
            ctx.mark_config_dirty();
            true
        } else {
            false
        }
    }

    fn drain_stream_events(&mut self, now_s: f64) -> (bool, bool) {
        let Some(service) = self.service.as_mut() else {
            return (false, false);
        };
        let events = service.drain_events();
        if events.is_empty() {
            return (false, false);
        }
        let mut touched_any = false;
        let mut status_changed = false;
        for event in events {
            match event {
                WatchlistStreamEvent::TickerBatch {
                    key,
                    generation,
                    latest,
                    samples,
                } => {
                    if self
                        .engine
                        .apply_ticker_update(
                            &key,
                            generation,
                            *latest,
                            &samples,
                            &mut self.flash_scratch,
                        )
                        .is_some()
                    {
                        touched_any = true;
                    }
                }
                WatchlistStreamEvent::Status {
                    key,
                    generation,
                    state,
                } => {
                    if self
                        .engine
                        .apply_stream_status(&key, generation, state)
                        .is_some()
                    {
                        status_changed = true;
                    }
                }
                WatchlistStreamEvent::Failed {
                    key,
                    generation,
                    error,
                } => {
                    if self
                        .engine
                        .apply_stream_failed(&key, generation, error)
                        .is_some()
                    {
                        status_changed = true;
                    }
                }
            }
        }
        let outcome = self.engine.finish_live_batch(
            touched_any || status_changed,
            now_s,
            self.is_hover_frozen(),
        );
        (outcome.any_updated, outcome.reprojected)
    }

    fn update_hover_card_labels(&mut self, ctx: &mut WidgetContext<'_>) {
        let lang = &ctx.host.language;
        let theme = ctx.ui.theme.clone();
        self.hover_card.update_labels(
            ctx.ui.window,
            &theme,
            HoverCardLabels {
                price: lang.text("common.price"),
                open: lang.text("widget.watchlist.open"),
                high: lang.text("widget.watchlist.high"),
                low: lang.text("widget.watchlist.low"),
                amplitude: lang.text("widget.watchlist.amplitude"),
                range: lang.text("widget.watchlist.range"),
                volume: lang.text("widget.watchlist.traded_quantity"),
                notional: lang.text("widget.watchlist.traded_notional"),
                mark_price: lang.text("widget.watchlist.mark_price"),
                index_price: lang.text("widget.watchlist.index_price"),
                updated: lang.text("widget.watchlist.updated_at"),
                status: lang.text("widget.watchlist.status"),
            },
        );
    }
}

fn build_hover_payload(
    entry: &crate::engine::UniverseEntry,
    lang: &LanguageState,
    tz: UtcOffset,
) -> HoverCardPayload {
    let window_label = match entry.table_kind {
        MarketTableKind::Continuous => lang.text("widget.watchlist.window_24h"),
        MarketTableKind::UsSession => lang.text("widget.watchlist.window_session"),
    };
    let route_window = format_smolstr!("{} · {}", entry.route_label, window_label);
    let (status_is_error, status_is_warn) = match entry.health {
        StreamHealth::Failed(_) => (true, false),
        StreamHealth::Loading
        | StreamHealth::Reconnecting(_)
        | StreamHealth::Resyncing
        | StreamHealth::Unloaded => (false, true),
        StreamHealth::Live => (false, false),
    };
    let status_text = entry.health.localize(lang);

    let (
        direction,
        price_and_pct,
        open,
        high,
        low,
        amplitude,
        range_ratio,
        volume,
        notional,
        mark_price,
        index_price,
        updated,
    ) = match (&entry.last_ticker, &entry.metrics) {
        (Some(ticker), Some(m)) => {
            let details = format_hover_ticker_details(ticker, m.price_decimals);
            (
                m.direction,
                format_smolstr!("{} ({})", m.price.text, m.change_percent),
                details.open_text,
                details.high_text,
                details.low_text,
                details.amplitude_text,
                m.range_ratio,
                format_value_with_unit(&m.volume, &entry.quantity_unit_label),
                format_value_with_unit(&m.notional, &entry.quote_code),
                details.mark_price_text,
                details.index_price_text,
                format_updated_time(ticker.timestamp, tz),
            )
        }
        _ => (
            PriceDirection::Flat,
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            None,
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
            SmolStr::new_static("--"),
        ),
    };

    HoverCardPayload {
        venue_icon: entry.venue_icon,
        symbol: entry.instrument_label.clone(),
        route_window,
        direction,
        price_and_pct,
        open,
        high,
        low,
        amplitude,
        range_ratio,
        volume,
        notional,
        mark_price,
        index_price,
        updated,
        status_text,
        status_is_error,
        status_is_warn,
    }
}

impl Widget for WatchlistWidget {
    type Config = WatchlistConfig;
    type Warm = WatchlistWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.watchlist"),
        "widget.names.watchlist",
        WidgetCategory::Market,
        IconName::Eye,
        WatchlistConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.watchlist")
    .with_instrument_role(InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )))
    .with_min_size(320.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let warm_scroll = init.warm.as_ref().map_or(0.0, |w| w.scroll_y);
        let engine = WatchlistEngine::from_config(init.config, init.warm, ctx.host);
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market = ctx.host.service::<dyn MarketDataSource>();
        let service = market.as_ref().map(|source| {
            WatchlistStreamService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )
        });

        let tab_strip = PaneTabStrip::mount(
            &mut ctx.ui,
            init.header_slot,
            ctx.pane_id.clone(),
            ctx.detach_sink.clone(),
            PaneTabStripConfig {
                show_add_button: true,
                add_button_disabled: engine.lists().len() >= MAX_WATCHLISTS,
                add_button_tooltip: ctx.host.language.text("widget.watchlist.new_list"),
                allow_reorder: true,
                allow_detach: true,
                allow_single_detach: true,
            },
        );
        let view = WatchlistView::mount(init.body_slot, &mut ctx.ui, &ctx.host.language);
        let hover_card = WatchlistHoverCard::mount(&mut ctx.ui);
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            tab_strip,
            view,
            hover_card,
            engine,
            flash: WatchlistFlashTracker::new(),
            catalog,
            market,
            service,
            active_picker: None,
            picker_queue: Rc::new(RefCell::new(Vec::new())),
            feedback_banner: None,
            scroll_offset_px: warm_scroll.max(0.0),
            scroll_row_offset: 0,
            pointer_pos: None,
            hover_target: None,
            context_menu_row: None,
            drag_state: None,
            renaming_list_idx: None,
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            last_time_zone,
            last_cap: 1,
            pending_config_dirty: false,
            actions_scratch: Vec::with_capacity(24),
            tabs_scratch: Vec::with_capacity(MAX_WATCHLISTS),
            flash_scratch: Vec::with_capacity(64),
        };

        widget.update_hover_card_labels(ctx);
        widget.reconcile_catalog(ctx, false);
        widget.sync_all_view(ctx, false, true, true);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        let mut need_full_sync = false;
        let mut need_toolbar_sync = false;
        let mut need_live_sync = false;
        let mut need_footer_sync = false;
        let mut need_hover_sync = false;
        let mut snap_footer = false;
        let mut allow_flash = false;

        let cur_tz = ctx.host.current_time_zone(ctx.reactive);
        if cur_tz != self.last_time_zone {
            self.last_time_zone = cur_tz;
            need_hover_sync = true;
        }

        if self.catalog.is_none() || self.market.is_none() {
            self.ensure_service(ctx);
            if self.catalog.is_some() && self.market.is_some() {
                self.reconcile_catalog(ctx, true);
                need_full_sync = true;
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());
        if host_gen != self.last_host_catalog_gen || catalog_gen != self.last_catalog_gen {
            self.reconcile_catalog(ctx, true);
            need_full_sync = true;
        }

        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_tracker_gen {
            self.last_venue_tracker_gen = venue_gen;
            self.sync_surface_status(ctx);
        }

        let now_s = ctx.ui.window.clock_s();
        let (stream_updated, stream_reprojected) = self.drain_stream_events(now_s);
        if stream_updated {
            need_live_sync = true;
            need_footer_sync = true;
            allow_flash = true;
            if stream_reprojected {
                need_hover_sync = true;
            }
        }

        if !self.is_hover_frozen() && self.engine.flush_pending_sort(now_s, false, false) {
            need_live_sync = true;
            need_hover_sync = true;
        }

        let mut actions = std::mem::take(&mut self.actions_scratch);
        if self.view.sync_popup_dismissed(ctx.ui.window) {
            self.context_menu_row = None;
            self.renaming_list_idx = None;
            need_hover_sync = true;
            if !self.is_hover_frozen() && self.engine.flush_pending_sort(now_s, false, true) {
                need_live_sync = true;
            }
        }
        loop {
            let strip_events = self.tab_strip.drain_events();
            let has_strip = !strip_events.is_empty();
            for ev in strip_events {
                match ev {
                    TabStripEvent::Click(tab_id) => {
                        if let Some(idx) = self.engine.list_index_by_id(tab_id.as_str()) {
                            self.close_active_popup(ctx.ui.window);
                            self.renaming_list_idx = None;
                            if self.engine.switch_list(idx, now_s) {
                                self.scroll_offset_px = 0.0;
                                self.scroll_row_offset = 0;
                                ctx.mark_config_dirty();
                                need_full_sync = true;
                                snap_footer = true;
                            }
                        }
                    }
                    TabStripEvent::Close(tab_id) => {
                        if let Some(idx) = self.engine.list_index_by_id(tab_id.as_str()) {
                            self.close_active_popup(ctx.ui.window);
                            self.renaming_list_idx = None;
                            if let Some(stopped) = self.engine.delete_list(idx, now_s) {
                                if let Some(service) = &self.service {
                                    for key in stopped {
                                        service.stop(&key);
                                    }
                                }
                                self.scroll_offset_px = 0.0;
                                self.scroll_row_offset = 0;
                                ctx.mark_config_dirty();
                                self.sync_surface_status(ctx);
                                need_full_sync = true;
                                snap_footer = true;
                            } else {
                                need_hover_sync = true;
                            }
                        }
                    }
                    TabStripEvent::InlineAction(_) => {}
                    TabStripEvent::AddClicked => {
                        self.close_active_popup(ctx.ui.window);
                        self.renaming_list_idx = None;
                        let num = self.engine.lists().len() + 1;
                        let name = t!(
                            ctx.host.language.translate(),
                            "widget.watchlist.new_list_numbered",
                            index = num
                        );
                        match self.engine.create_list(name, now_s) {
                            Ok(_) => {
                                self.feedback_banner = None;
                                self.scroll_offset_px = 0.0;
                                self.scroll_row_offset = 0;
                                ctx.mark_config_dirty();
                                need_full_sync = true;
                                snap_footer = true;
                            }
                            Err(err) => {
                                self.feedback_banner = Some(err.localize(&ctx.host.language));
                                need_full_sync = true;
                            }
                        }
                    }
                    TabStripEvent::ContextMenu {
                        tab_id,
                        pointer_pos,
                        ..
                    } => {
                        if let Some(idx) = self.engine.list_index_by_id(tab_id.as_str()) {
                            self.context_menu_row = None;
                            self.renaming_list_idx = None;
                            let can_delete = self.engine.lists().len() > 1;
                            let anchor = self
                                .tab_strip
                                .tab_node_at(idx)
                                .unwrap_or_else(|| self.view.body_root());
                            self.view.open_tab_context_menu(
                                &mut ctx.ui,
                                &ctx.host.language,
                                idx,
                                anchor,
                                can_delete,
                                pointer_pos,
                            );
                            need_hover_sync = true;
                        }
                    }
                    TabStripEvent::Reorder {
                        from_index,
                        to_index,
                        ..
                    } => {
                        self.close_active_popup(ctx.ui.window);
                        self.renaming_list_idx = None;
                        if self.engine.reorder_list(from_index, to_index) {
                            ctx.mark_config_dirty();
                            self.sync_header_tabs(ctx, false);
                        }
                    }
                }
            }
            let picked: Vec<InstrumentSelection> =
                std::mem::take(&mut *self.picker_queue.borrow_mut());
            let has_picked = !picked.is_empty();
            for sel in picked {
                self.handle_add_picked(sel, ctx);
                need_full_sync = true;
            }
            self.view.drain_actions(&mut actions);
            if actions.is_empty() && !has_picked && !has_strip {
                break;
            }
            for action in actions.drain(..) {
                match action {
                    ViewAction::OpenPicker => self.handle_open_picker(ctx),
                    ViewAction::DismissBanner => {
                        if self.feedback_banner.take().is_some() {
                            need_full_sync = true;
                        }
                    }
                    ViewAction::BeginRenameList(idx) => {
                        if let Some(list) = self.engine.lists().get(idx) {
                            let cur = list.display_name(&ctx.host.language);
                            self.renaming_list_idx = Some(idx);
                            let fallback_anchor = self
                                .tab_strip
                                .tab_node_at(idx)
                                .unwrap_or_else(|| self.view.body_root());
                            self.view.switch_context_menu_to_rename(
                                &mut ctx.ui,
                                &ctx.host.language,
                                &cur,
                                fallback_anchor,
                            );
                        }
                    }
                    ViewAction::CommitRenameList(val) => {
                        let text = val.unwrap_or_else(|| {
                            self.view
                                .rename_text_node()
                                .and_then(|n| ctx.ui.window.editor_text(n))
                                .map(SmolStr::new)
                                .unwrap_or_default()
                        });
                        if let Some(idx) = self.renaming_list_idx.take()
                            && self.engine.rename_list(idx, text)
                        {
                            ctx.mark_config_dirty();
                            self.sync_header_tabs(ctx, false);
                        }
                        self.close_active_popup(ctx.ui.window);
                        need_hover_sync = true;
                    }
                    ViewAction::CancelRenameList => {
                        self.renaming_list_idx = None;
                        self.close_active_popup(ctx.ui.window);
                        need_hover_sync = true;
                    }
                    ViewAction::DeleteList(idx) => {
                        self.close_active_popup(ctx.ui.window);
                        self.renaming_list_idx = None;
                        if let Some(stopped) = self.engine.delete_list(idx, now_s) {
                            if let Some(service) = &self.service {
                                for key in stopped {
                                    service.stop(&key);
                                }
                            }
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            ctx.mark_config_dirty();
                            self.sync_surface_status(ctx);
                            need_full_sync = true;
                            snap_footer = true;
                        } else {
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::SetPolarity(pol) => {
                        if self.engine.set_polarity(pol, now_s) {
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            need_toolbar_sync = true;
                            need_live_sync = true;
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::ToggleSort(col) => {
                        self.engine.toggle_sort_column(col, now_s);
                        ctx.mark_config_dirty();
                        need_full_sync = true;
                    }
                    ViewAction::HeaderHover(col, hovered) => {
                        let theme = ctx.ui.theme.clone();
                        self.view.set_header_hovered(
                            ctx.ui.window,
                            &theme,
                            col,
                            hovered,
                            self.engine.active_list().sort,
                        );
                    }
                    ViewAction::TablePointerMove(pos) => {
                        self.pointer_pos = Some(pos);
                        if self.drag_state.is_some() {
                            self.handle_drag_move(pos, ctx);
                        } else {
                            let prev = self.hover_target;
                            self.refresh_hover_target(ctx);
                            if prev != self.hover_target {
                                need_hover_sync = true;
                            }
                        }
                    }
                    ViewAction::TablePointerLeave => {
                        self.pointer_pos = None;
                        self.hover_target = None;
                        need_hover_sync = true;
                        if !self.is_hover_frozen()
                            && self.engine.flush_pending_sort(now_s, false, true)
                        {
                            need_live_sync = true;
                        }
                    }
                    ViewAction::ClickAt(pos) => {
                        if self.view.active_popup_root().is_some() {
                            self.close_active_popup(ctx.ui.window);
                            need_hover_sync = true;
                        }
                        self.pointer_pos = Some(pos);
                        let prev = self.hover_target;
                        self.refresh_hover_target(ctx);
                        if prev != self.hover_target {
                            need_hover_sync = true;
                        }
                        if let Some(target) = self.hover_target
                            && self.publish_row(target.id, ctx)
                        {
                            need_full_sync = true;
                        }
                    }
                    ViewAction::OpenRowContextMenu(pos) => {
                        self.pointer_pos = Some(pos);
                        self.refresh_hover_target(ctx);
                        if let Some(target) = self.hover_target {
                            self.context_menu_row = Some(target.id);
                            self.view.open_row_context_menu(
                                &mut ctx.ui,
                                &ctx.host.language,
                                &self.engine,
                                target.id,
                                pos,
                            );
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::BeginDrag => {
                        if self.engine.can_drag_reorder() {
                            if let Some(target) = self.hover_target {
                                self.drag_state = Some(DragReorderState {
                                    source_id: target.id,
                                    source_pinned: self.engine.is_pinned_in_active(target.id),
                                    target_projected: target.projected_index,
                                });
                                need_hover_sync = true;
                            } else {
                                self.view.set_dragging_flag(false);
                            }
                        } else {
                            self.view.set_dragging_flag(false);
                        }
                    }
                    ViewAction::FinishDrag(pos) => {
                        if self.handle_drag_finish(pos, ctx) {
                            need_live_sync = true;
                        }
                        need_hover_sync = true;
                    }
                    ViewAction::Scroll(delta_y) => {
                        let prev_px = self.scroll_offset_px;
                        let prev_row = self.scroll_row_offset;
                        self.scroll_offset_px = (self.scroll_offset_px + delta_y).max(0.0);
                        let _ = self.clamp_scroll(ctx);
                        if self.scroll_row_offset != prev_row
                            || (self.scroll_offset_px - prev_px).abs() > 0.01
                        {
                            need_live_sync = true;
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::SetScrollPx(next_px) => {
                        let prev_px = self.scroll_offset_px;
                        let prev_row = self.scroll_row_offset;
                        self.scroll_offset_px = next_px.max(0.0);
                        let _ = self.clamp_scroll(ctx);
                        if self.scroll_row_offset != prev_row
                            || (self.scroll_offset_px - prev_px).abs() > 0.01
                        {
                            need_live_sync = true;
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::ContextPin(id) => {
                        self.close_active_popup(ctx.ui.window);
                        if self.engine.toggle_pin_in_active(id, now_s) {
                            ctx.mark_config_dirty();
                            need_live_sync = true;
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::ContextMoveTo(id, target_idx) => {
                        self.close_active_popup(ctx.ui.window);
                        if self.engine.move_to_list(id, target_idx, now_s).is_ok() {
                            ctx.mark_config_dirty();
                            need_full_sync = true;
                        }
                    }
                    ViewAction::ContextCopyTo(id, target_idx) => {
                        self.close_active_popup(ctx.ui.window);
                        match self.engine.copy_to_list(id, target_idx, now_s) {
                            Ok(()) => {
                                self.feedback_banner = None;
                                ctx.mark_config_dirty();
                                need_full_sync = true;
                            }
                            Err(err) => {
                                self.feedback_banner = Some(err.localize(&ctx.host.language));
                                need_full_sync = true;
                            }
                        }
                    }
                    ViewAction::ContextCopySymbol(id) => {
                        self.close_active_popup(ctx.ui.window);
                        if let Some(entry) = self.engine.entry(id) {
                            ctx.host.set_clipboard(entry.instrument_label.as_str());
                        }
                        need_hover_sync = true;
                        if !self.is_hover_frozen()
                            && self.engine.flush_pending_sort(now_s, false, true)
                        {
                            need_live_sync = true;
                        }
                    }
                    ViewAction::ContextRetry(id) => {
                        self.close_active_popup(ctx.ui.window);
                        self.handle_retry_id(id, ctx);
                        need_live_sync = true;
                        need_footer_sync = true;
                        need_hover_sync = true;
                    }
                    ViewAction::ContextRemoveActive(id) => {
                        self.close_active_popup(ctx.ui.window);
                        self.handle_remove_active_id(id, ctx);
                        need_full_sync = true;
                    }
                    ViewAction::ContextRemoveAll(id) => {
                        self.close_active_popup(ctx.ui.window);
                        self.handle_remove_all_id(id, ctx);
                        need_full_sync = true;
                    }
                    ViewAction::RetryAllFailed => {
                        let ids = self.engine.failed_ids_in_active();
                        for id in ids {
                            self.handle_retry_id(id, ctx);
                        }
                        need_live_sync = true;
                        need_footer_sync = true;
                        need_hover_sync = true;
                    }
                    ViewAction::PopupDismissed(id) => {
                        if self.view.handle_popup_dismissed(id) {
                            self.context_menu_row = None;
                            self.renaming_list_idx = None;
                        }
                        need_hover_sync = true;
                        if !self.is_hover_frozen()
                            && self.engine.flush_pending_sort(now_s, false, true)
                        {
                            need_live_sync = true;
                        }
                    }
                }
            }
        }
        self.actions_scratch = actions;

        let tier_changed = self.view.sync_responsive_width(ctx.ui.window);
        let geom_changed = self.view.geometry_changed(ctx.ui.window, &ctx.ui.theme);

        if need_full_sync || tier_changed || geom_changed {
            self.sync_all_view(ctx, allow_flash, snap_footer || geom_changed, tier_changed);
        } else if need_live_sync || need_toolbar_sync {
            if need_toolbar_sync {
                let theme = ctx.ui.theme.clone();
                self.view
                    .sync_toolbar(ctx.ui.window, &theme, self.engine.polarity(), false);
            }
            if need_live_sync {
                self.sync_live_view(ctx, allow_flash, need_hover_sync, need_footer_sync);
            }
        } else if need_hover_sync {
            self.refresh_hover_target(ctx);
            self.sync_hover_and_card(ctx);
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_catalog(ctx, true);
        let ids = self.engine.failed_ids_in_active();
        for id in ids {
            self.handle_retry_id(id, ctx);
        }
        self.sync_all_view(ctx, false, true, false);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let snapshot = self.catalog.as_ref().map(|c| c.snapshot());
        self.engine.refresh_locale(snapshot.as_deref(), ctx.host);
        self.view
            .apply_theme_and_locale(&mut ctx.ui, &ctx.host.language, &self.engine);
        let theme = ctx.ui.theme.clone();
        self.hover_card.apply_theme(ctx.ui.window, &theme);
        self.update_hover_card_labels(ctx);
        self.sync_surface_status(ctx);
        self.sync_all_view(ctx, false, true, true);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if action_id == ACTION_SELECT_INSTRUMENT {
            self.handle_open_picker(ctx);
        } else if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
        } else if action_id == ACTION_CONFIGURE_CREDENTIALS {
            let venues = self.engine.distinct_referenced_venues(5);
            if let Some(venue) = venues
                .iter()
                .copied()
                .find(|&v| ctx.host.needs_credentials(v))
                .or_else(|| venues.first().copied())
            {
                ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(venue));
            }
        } else if action_id == ACTION_OPEN_CONNECTION_CENTER {
            ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        self.engine.referenced_venues()
    }

    fn on_follow_instrument(
        &mut self,
        _selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        FollowOutcome::Ignored
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        let idx = self.engine.list_index_by_id(token)?;
        Some(DetachProbe {
            widget_id: Self::DESCRIPTOR.id,
            payload: Box::new(WatchlistDetachProbe {
                keys: self.engine.list_keys(idx),
            }),
        })
    }

    fn can_accept_merge(&self, probe: &DetachProbe, _ctx: &WidgetContext<'_>) -> bool {
        if probe.widget_id != Self::DESCRIPTOR.id {
            return false;
        }
        let Some(info) = probe.payload.downcast_ref::<WatchlistDetachProbe>() else {
            return false;
        };
        self.engine.can_merge_list(&info.keys)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        let idx = self.engine.list_index_by_id(token)?;
        let allow_last = matches!(mode, DetachMode::Merge);
        let now_s = ctx.ui.window.clock_s();
        self.close_active_popup(ctx.ui.window);
        self.renaming_list_idx = None;
        let extracted = self.engine.extract_list(idx, allow_last, now_s)?;
        if let Some(service) = &self.service {
            for key in &extracted.stop_streams {
                service.stop(key);
            }
        }
        if !extracted.source_now_empty {
            self.scroll_offset_px = 0.0;
            self.scroll_row_offset = 0;
            ctx.mark_config_dirty();
            self.sync_surface_status(ctx);
            self.sync_all_view(ctx, false, true, false);
        }
        match mode {
            DetachMode::Split => {
                let active_id = extracted.group.id.clone();
                let cfg = WatchlistConfig {
                    lists: vec![extracted.group],
                    active_list_id: active_id.clone(),
                };
                let pane_config = VersionedWidgetConfig::encode(&cfg).ok();
                let pane_warm = if extracted.snapshots.is_empty() && extracted.sparklines.is_empty()
                {
                    None
                } else {
                    Some(Box::new(WatchlistWarm {
                        snapshots: extracted.snapshots,
                        sparklines: extracted.sparklines,
                        active_list_id: Some(active_id),
                        scroll_y: 0.0,
                    }) as WarmPayload)
                };
                Some(DetachedItem {
                    widget_id: Self::DESCRIPTOR.id,
                    pane_config,
                    pane_warm,
                    merge_payload: None,
                    source_now_empty: extracted.source_now_empty,
                })
            }
            DetachMode::Merge => Some(DetachedItem {
                widget_id: Self::DESCRIPTOR.id,
                pane_config: None,
                pane_warm: None,
                merge_payload: Some(Box::new(MergedWatchlist {
                    group: extracted.group,
                    snapshots: extracted.snapshots,
                    sparklines: extracted.sparklines,
                })),
                source_now_empty: extracted.source_now_empty,
            }),
        }
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let Ok(merged) = payload.downcast::<MergedWatchlist>() else {
            return false;
        };
        self.ensure_service(ctx);
        self.close_active_popup(ctx.ui.window);
        self.renaming_list_idx = None;
        let insert_at = self.tab_strip.insertion_index_at(ctx.ui.window, drop_pos);
        let snapshot = self.catalog.as_ref().map(|c| c.snapshot());
        let now_s = ctx.ui.window.clock_s();
        match self.engine.insert_merged_list(
            merged.group,
            insert_at,
            merged.snapshots,
            merged.sparklines,
            snapshot.as_deref(),
            ctx.host,
            now_s,
        ) {
            Ok(start_streams) => {
                if let Some(service) = &self.service {
                    for (key, stream_gen) in start_streams {
                        service.start(key, stream_gen);
                    }
                }
                self.feedback_banner = None;
                self.scroll_offset_px = 0.0;
                self.scroll_row_offset = 0;
                ctx.mark_config_dirty();
                self.sync_surface_status(ctx);
                self.sync_all_view(ctx, false, true, false);
                true
            }
            Err(_) => false,
        }
    }

    fn config(&self) -> Self::Config {
        self.engine.export_config()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.engine.dehydrate(self.scroll_offset_px)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.active_picker.take();
        self.context_menu_row = None;
        self.renaming_list_idx = None;
        self.tab_strip.unmount(ctx.ui.window);
        self.view.unmount(ctx.ui.window);
        self.hover_card.unmount(ctx.ui.window);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}
