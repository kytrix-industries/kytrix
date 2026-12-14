use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::t;
use market_model::{
    CapabilityId, CatalogReader, InstrumentSelection, ListingKey, MarketDataSource,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, px},
    tree::NodeId,
};
use widget::prelude::*;

use crate::{
    config::{WatchListConfig, WatchListSort},
    engine::{
        ActiveMarketWindow, BreadthStats, FilterPolarity, UniverseId, WatchListEngine,
        WatchListWarm, has_any_loaded_ticker_route,
    },
    flash::{FlashCandidate, WatchListFlashTracker},
    format::{
        MarketTableKind, PriceDirection, format_hover_ticker_details, format_updated_time,
        format_value_with_unit, unloaded_route_notice,
    },
    hover_card::{
        HOVER_CARD_HEIGHT_PX, HOVER_CARD_WIDTH_PX, HoverCardLabels, HoverCardPayload,
        WatchListHoverCard, compute_card_origin,
    },
    stream::{StreamHealth, WatchListStreamEvent, WatchListStreamService},
    view::{
        HoverRowTarget, RowSyncOptions, ViewAction, WatchColumn, WatchListView, WidthTier,
        effective_row_height,
    },
};

#[derive(Clone, Copy, Debug)]
struct DragReorderState {
    source_id: UniverseId,
    source_pinned: bool,
    target_projected: usize,
}

pub struct WatchListWidget {
    body_slot: NodeId,
    toolbar_slot: NodeId,
    view: WatchListView,
    hover_card: WatchListHoverCard,
    engine: WatchListEngine,
    flash: WatchListFlashTracker,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    service: Option<WatchListStreamService>,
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
    last_time_zone: UtcOffset,
    last_cap: usize,
    pending_config_dirty: bool,
    actions_scratch: Vec<ViewAction>,
    flash_scratch: Vec<FlashCandidate>,
}

impl WatchListWidget {
    pub const fn body_root_node(&self) -> NodeId {
        self.view.body_root()
    }

    pub const fn table_slot_node(&self) -> NodeId {
        self.view.table_slot()
    }

    pub const fn hover_card_node(&self) -> NodeId {
        self.hover_card.root()
    }

    pub const fn hover_card_visible(&self) -> bool {
        self.hover_card.is_visible()
    }

    pub const fn hover_card_label_nodes(&self) -> &[NodeId; 12] {
        self.hover_card.label_nodes()
    }

    pub const fn hover_card_value_nodes(&self) -> &[NodeId; 11] {
        self.hover_card.value_nodes()
    }

    pub const fn hover_card_range_track_node(&self) -> NodeId {
        self.hover_card.range_track_node()
    }

    pub const fn hover_card_range_fill_clip_node(&self) -> NodeId {
        self.hover_card.range_fill_clip_node()
    }

    pub const fn hover_card_range_fill_node(&self) -> NodeId {
        self.hover_card.range_fill_node()
    }

    pub const fn hover_card_range_dot_node(&self) -> NodeId {
        self.hover_card.range_dot_node()
    }

    pub fn search_text_node(&self) -> NodeId {
        self.view.search_text_node()
    }

    pub const fn search_wrap_node(&self) -> NodeId {
        self.view.search_wrap_node()
    }

    pub const fn is_search_visible(&self) -> bool {
        self.view.is_search_visible()
    }

    pub const fn filter_bar_node(&self) -> NodeId {
        self.view.filter_bar_node()
    }

    pub const fn filter_left_node(&self) -> NodeId {
        self.view.filter_left_node()
    }

    pub const fn polarity_control_node(&self) -> NodeId {
        self.view.polarity_control_node()
    }

    pub const fn venue_filter_btn_node(&self) -> NodeId {
        self.view.venue_btn()
    }

    pub const fn new_list_btn_node(&self) -> NodeId {
        self.view.new_list_btn()
    }

    pub const fn retry_all_btn_node(&self) -> NodeId {
        self.view.retry_all_btn()
    }

    pub const fn hover_drag_handle_node(&self) -> NodeId {
        self.view.hover_drag_handle()
    }

    pub fn tab_node(&self, idx: usize) -> Option<NodeId> {
        self.view.tab_node(idx)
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

    pub const fn selected_veil_node(&self) -> NodeId {
        self.view.selected_veil_node()
    }

    pub const fn selected_accent_node(&self) -> NodeId {
        self.view.selected_accent_node()
    }

    pub fn table_chart_canvas_node(&self) -> NodeId {
        self.view.table_chart_canvas()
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

    pub fn active_sort(&self) -> Option<WatchListSort> {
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

    pub fn highlighted_key(&self) -> Option<ListingKey> {
        self.engine.highlighted_key()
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
            self.service = Some(WatchListStreamService::new(
                Arc::clone(market),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        let Some(catalog) = &self.catalog else {
            ctx.set_status(
                WidgetStatusState::Waiting(
                    NoticeSpec::new(LocalizedText::key("instrument_selector.market_not_loaded"))
                        .with_icon(Some(IconName::Info)),
                ),
                false,
            );
            return;
        };

        let snapshot = catalog.snapshot();
        let ready = if self.engine.unique_count() == 0 {
            has_any_loaded_ticker_route(&snapshot)
        } else {
            self.engine.any_loaded_entry()
        };

        if ready {
            ctx.set_status(WidgetStatusState::Ready, true);
        } else {
            let notice = match self.engine.first_entry_key() {
                Some(key) => {
                    LocalizedText::literal(unloaded_route_notice(&key.route, &ctx.host.language))
                }
                None => LocalizedText::key("instrument_selector.market_not_loaded"),
            };
            ctx.set_status(
                WidgetStatusState::Waiting(NoticeSpec::new(notice).with_icon(Some(IconName::Info))),
                false,
            );
        }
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

    fn scroll_row_into_view(&mut self, projected_idx: usize, ctx: &WidgetContext<'_>) {
        let cap = self
            .view
            .compute_row_capacity(ctx.ui.window, &ctx.ui.theme)
            .max(1);
        let eff_h = effective_row_height(ctx.ui.window, &ctx.ui.theme).max(1.0);
        if projected_idx < self.scroll_row_offset {
            self.scroll_row_offset = projected_idx;
            self.scroll_offset_px = (self.scroll_row_offset as f32) * eff_h;
        } else if projected_idx >= self.scroll_row_offset + cap {
            self.scroll_row_offset = projected_idx + 1 - cap;
            self.scroll_offset_px = (self.scroll_row_offset as f32) * eff_h;
        }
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
        let Some(row_rect) = self
            .view
            .row_screen_rect(ctx.ui.window, &theme, target.visible_slot)
        else {
            self.hover_card.hide(ctx.ui.window, &theme);
            return;
        };

        let pane_rect = ctx.ui.window.node_screen_rect(self.body_slot);
        let origin = compute_card_origin(
            pane_rect,
            row_rect,
            ctx.ui.window.viewport(),
            LogicalSize::new(px(HOVER_CARD_WIDTH_PX), px(HOVER_CARD_HEIGHT_PX)),
        );
        let payload = build_hover_payload(entry, &ctx.host.language, self.last_time_zone);
        self.hover_card.show(ctx.ui.window, &theme, payload, origin);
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
        self.view.sync_tabs(
            ctx.ui.window,
            &theme,
            &ctx.host.language,
            &self.engine,
            effective_force,
        );
        self.view.sync_filter_bar(
            ctx.ui.window,
            &theme,
            &ctx.host.language,
            &self.engine,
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
                cap,
                allow_flash,
                force_styles: false,
            },
        );
        self.flash_scratch.clear();
        self.view.sync_footer(
            ctx.ui.window,
            &theme,
            &ctx.host.language,
            self.engine.breadth(),
            false,
            false,
        );
        if force_hover_sync || self.hover_target.is_some() || self.context_menu_row.is_some() {
            self.refresh_hover_target(ctx);
            self.sync_hover_and_card(ctx);
        }
    }

    fn handle_open_picker(&mut self, ctx: &mut WidgetContext<'_>) {
        let request = InstrumentPickerRequest {
            pane_id: ctx.pane_id.clone(),
            tab_id: None,
            current: self.engine.highlighted_key().map(InstrumentSelection::new),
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

    fn select_and_publish(&mut self, id: UniverseId, ctx: &mut WidgetContext<'_>) {
        let Some(entry) = self.engine.entry(id) else {
            return;
        };
        if !entry.route_loaded {
            return;
        }
        let key = entry.key.clone();
        self.feedback_banner = None;
        self.engine.set_highlighted(Some(id));
        ctx.publish_follow(InstrumentSelection::new(key));
    }

    fn handle_step_highlight(&mut self, delta: i32, ctx: &mut WidgetContext<'_>) {
        let projected = self.engine.projected();
        if projected.is_empty() {
            return;
        }
        let cur_idx = self
            .engine
            .highlighted()
            .and_then(|id| projected.iter().position(|&pid| pid == id));
        let next_idx = match cur_idx {
            Some(idx) if delta > 0 => (idx + 1).min(projected.len() - 1),
            Some(idx) if delta < 0 => idx.saturating_sub(1),
            Some(idx) => idx,
            None if delta < 0 => projected.len() - 1,
            None => 0,
        };
        let next_id = projected[next_idx];
        self.engine.set_highlighted(Some(next_id));
        self.scroll_row_into_view(next_idx, ctx);
        if let Some(entry) = self.engine.entry(next_id)
            && entry.route_loaded
        {
            ctx.publish_follow(InstrumentSelection::new(entry.key.clone()));
        }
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
                WatchListStreamEvent::TickerBatch {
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
                WatchListStreamEvent::Status {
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
                WatchListStreamEvent::Failed {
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
                open: lang.text("widget.watch_list.open"),
                high: lang.text("widget.watch_list.high"),
                low: lang.text("widget.watch_list.low"),
                amplitude: lang.text("widget.watch_list.amplitude"),
                range: lang.text("widget.watch_list.range"),
                volume: lang.text("widget.watch_list.traded_quantity"),
                notional: lang.text("widget.watch_list.traded_notional"),
                mark_price: lang.text("widget.watch_list.mark_price"),
                index_price: lang.text("widget.watch_list.index_price"),
                updated: lang.text("widget.watch_list.updated_at"),
                status: lang.text("widget.watch_list.status"),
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
        MarketTableKind::Continuous => lang.text("widget.watch_list.window_24h"),
        MarketTableKind::UsSession => lang.text("widget.watch_list.window_session"),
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

impl Widget for WatchListWidget {
    type Config = WatchListConfig;
    type Warm = WatchListWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.watch_list"),
        "widget.names.watch_list",
        WidgetCategory::Market,
        IconName::Eye,
        WatchListConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.watch_list")
    .with_instrument_role(InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )))
    .with_min_size(320.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let warm_scroll = init.warm.as_ref().map_or(0.0, |w| w.scroll_y);
        let engine = WatchListEngine::from_config(init.config, init.warm, ctx.host);
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market = ctx.host.service::<dyn MarketDataSource>();
        let service = market.as_ref().map(|source| {
            WatchListStreamService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )
        });

        let view = WatchListView::mount(
            init.body_slot,
            init.toolbar_slot,
            &mut ctx.ui,
            &ctx.host.language,
        );
        let hover_card = WatchListHoverCard::mount(&mut ctx.ui);
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let mut widget = Self {
            body_slot: init.body_slot,
            toolbar_slot: init.toolbar_slot,
            view,
            hover_card,
            engine,
            flash: WatchListFlashTracker::new(),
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
            last_time_zone,
            last_cap: 1,
            pending_config_dirty: false,
            actions_scratch: Vec::with_capacity(24),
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
        let mut need_live_sync = false;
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

        let now_s = ctx.ui.window.clock_s();
        let (stream_updated, stream_reprojected) = self.drain_stream_events(now_s);
        if stream_updated {
            need_live_sync = true;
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
        loop {
            let picked: Vec<InstrumentSelection> =
                std::mem::take(&mut *self.picker_queue.borrow_mut());
            let has_picked = !picked.is_empty();
            for sel in picked {
                self.handle_add_picked(sel, ctx);
                need_full_sync = true;
            }
            self.view.drain_actions(&mut actions);
            if actions.is_empty() && !has_picked {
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
                    ViewAction::SwitchList(idx) => {
                        self.close_active_popup(ctx.ui.window);
                        self.view.end_rename_input(&mut ctx.ui);
                        self.renaming_list_idx = None;
                        if self.engine.switch_list(idx, now_s) {
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            ctx.mark_config_dirty();
                            need_full_sync = true;
                            snap_footer = true;
                        }
                    }
                    ViewAction::CreateList => {
                        self.close_active_popup(ctx.ui.window);
                        let num = self.engine.lists().len() + 1;
                        let name = t!(
                            ctx.host.language.translate(),
                            "widget.watch_list.new_list_numbered",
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
                    ViewAction::BeginRenameList(idx) => {
                        self.close_active_popup(ctx.ui.window);
                        if let Some(list) = self.engine.lists().get(idx) {
                            let cur = list.display_name(&ctx.host.language);
                            self.renaming_list_idx = Some(idx);
                            self.view
                                .begin_rename_input(&mut ctx.ui, &ctx.host.language, &cur);
                        }
                    }
                    ViewAction::CommitRenameList(val) => {
                        if let Some(idx) = self.renaming_list_idx.take()
                            && self.engine.rename_list(idx, val)
                        {
                            ctx.mark_config_dirty();
                            need_full_sync = true;
                        }
                        self.view.end_rename_input(&mut ctx.ui);
                    }
                    ViewAction::CancelRenameList => {
                        self.renaming_list_idx = None;
                        self.view.end_rename_input(&mut ctx.ui);
                    }
                    ViewAction::DeleteList(idx) => {
                        self.close_active_popup(ctx.ui.window);
                        if let Some(stopped) = self.engine.delete_list(idx, now_s) {
                            if let Some(service) = &self.service {
                                for key in stopped {
                                    service.stop(&key);
                                }
                            }
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            ctx.mark_config_dirty();
                            need_full_sync = true;
                            snap_footer = true;
                        }
                    }
                    ViewAction::OpenTabContextMenu(idx, pos) => {
                        self.context_menu_row = None;
                        let can_delete = self.engine.lists().len() > 1;
                        self.view.open_tab_context_menu(
                            &mut ctx.ui,
                            &ctx.host.language,
                            idx,
                            can_delete,
                            pos,
                        );
                        need_hover_sync = true;
                    }
                    ViewAction::SetSearch(query) => {
                        if self.engine.set_search(query, now_s) {
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            need_full_sync = true;
                        }
                    }
                    ViewAction::ClearSearch => {
                        self.view.clear_search_editor(ctx.ui.window);
                        if self.engine.set_search(SmolStr::new_static(""), now_s) {
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            need_full_sync = true;
                        }
                    }
                    ViewAction::FocusSearch => {
                        self.view.focus_search_editor(ctx.ui.window);
                    }
                    ViewAction::SetPolarity(pol) => {
                        if self.engine.set_polarity(pol, now_s) {
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            need_full_sync = true;
                        }
                    }
                    ViewAction::OpenVenueMenu => {
                        self.context_menu_row = None;
                        self.view.open_venue_filter_menu(
                            &mut ctx.ui,
                            &ctx.host.language,
                            &self.engine,
                        );
                        need_hover_sync = true;
                    }
                    ViewAction::SetVenueFilter(venue) => {
                        self.close_active_popup(ctx.ui.window);
                        if self.engine.set_venue_filter(venue, now_s) {
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            need_full_sync = true;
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
                    ViewAction::ClickSlot(slot_hint) => {
                        self.close_active_popup(ctx.ui.window);
                        let target_id = if slot_hint != usize::MAX {
                            self.engine
                                .projected()
                                .get(self.scroll_row_offset + slot_hint)
                                .copied()
                        } else {
                            self.refresh_hover_target(ctx);
                            self.hover_target.map(|t| t.id)
                        };
                        if let Some(id) = target_id {
                            self.select_and_publish(id, ctx);
                            need_live_sync = true;
                        }
                    }
                    ViewAction::OpenRowContextMenu(slot_hint, pos) => {
                        self.pointer_pos = Some(pos);
                        self.refresh_hover_target(ctx);
                        let target_id = if slot_hint != usize::MAX {
                            self.engine
                                .projected()
                                .get(self.scroll_row_offset + slot_hint)
                                .copied()
                        } else {
                            self.hover_target.map(|t| t.id)
                        };
                        if let Some(id) = target_id {
                            self.context_menu_row = Some(id);
                            self.view.open_row_context_menu(
                                &mut ctx.ui,
                                &ctx.host.language,
                                &self.engine,
                                id,
                                pos,
                            );
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::BeginDrag(slot_hint) => {
                        if self.engine.can_drag_reorder() {
                            let target = if slot_hint != usize::MAX {
                                let proj = self.scroll_row_offset + slot_hint;
                                self.engine
                                    .projected()
                                    .get(proj)
                                    .copied()
                                    .map(|id| (id, proj))
                            } else {
                                self.hover_target.map(|t| (t.id, t.projected_index))
                            };
                            if let Some((source_id, proj_idx)) = target {
                                self.drag_state = Some(DragReorderState {
                                    source_id,
                                    source_pinned: self.engine.is_pinned_in_active(source_id),
                                    target_projected: proj_idx,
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
                        let prev_row = self.scroll_row_offset;
                        self.scroll_offset_px = (self.scroll_offset_px + delta_y).max(0.0);
                        let _ = self.clamp_scroll(ctx);
                        if self.scroll_row_offset != prev_row {
                            need_live_sync = true;
                            need_hover_sync = true;
                        }
                    }
                    ViewAction::StepHighlight(delta) => {
                        self.handle_step_highlight(delta, ctx);
                        need_live_sync = true;
                        need_hover_sync = true;
                    }
                    ViewAction::RemoveHighlighted => {
                        if let Some(id) = self.engine.highlighted() {
                            self.handle_remove_active_id(id, ctx);
                            need_full_sync = true;
                        }
                    }
                    ViewAction::EscapePressed => {
                        if self.view.active_popup_root().is_some() {
                            self.close_active_popup(ctx.ui.window);
                            need_hover_sync = true;
                            if !self.is_hover_frozen()
                                && self.engine.flush_pending_sort(now_s, false, true)
                            {
                                need_live_sync = true;
                            }
                        } else if self.renaming_list_idx.is_some() {
                            self.renaming_list_idx = None;
                            self.view.end_rename_input(&mut ctx.ui);
                        } else if self.engine.has_active_filter() {
                            self.view.clear_search_editor(ctx.ui.window);
                            let _ = self.engine.clear_filters(now_s);
                            self.scroll_offset_px = 0.0;
                            self.scroll_row_offset = 0;
                            need_full_sync = true;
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
                        need_hover_sync = true;
                    }
                    ViewAction::PopupDismissed => {
                        self.context_menu_row = None;
                        self.view.handle_popup_dismissed(ctx.ui.window);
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
        let theme = ctx.ui.theme.clone();
        self.view.sync_filter_bar_overflow(ctx.ui.window, &theme);
        let geom_changed = self.view.geometry_changed(ctx.ui.window, &ctx.ui.theme);

        if need_full_sync || tier_changed || geom_changed {
            self.sync_all_view(ctx, allow_flash, snap_footer || geom_changed, tier_changed);
        } else if need_live_sync {
            self.sync_live_view(ctx, allow_flash, need_hover_sync);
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
            .remount_toolbar(&mut ctx.ui, self.toolbar_slot, &ctx.host.language);
        self.view
            .apply_theme_and_locale(&mut ctx.ui, &ctx.host.language, &self.engine);
        let theme = ctx.ui.theme.clone();
        self.hover_card.apply_theme(ctx.ui.window, &theme);
        self.update_hover_card_labels(ctx);
        self.sync_all_view(ctx, false, true, true);
    }

    fn on_follow_instrument(
        &mut self,
        _selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        FollowOutcome::Ignored
    }

    fn config(&self) -> Self::Config {
        self.engine.export_config()
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        self.engine.dehydrate(self.scroll_offset_px)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.active_picker.take();
        self.context_menu_row = None;
        self.view.unmount(ctx.ui.window);
        self.hover_card.unmount(ctx.ui.window);
        ctx.ui.clear_children(self.toolbar_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}
