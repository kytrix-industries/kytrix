use std::{cell::RefCell, rc::Rc, sync::Arc};

use market_model::{CatalogReader, MarketDataSource, VenueId, VenueRoute};
use smol_str::SmolStr;
use ui_core::{
    math::{LogicalPoint, LogicalSize, px},
    tree::NodeId,
};
use ui_kit::prelude::*;
use widget::prelude::*;

use crate::{
    config::VolumeHeatmapConfig,
    model::{
        HeatmapTile, HeatmapTiming, VolumeHeatmapError, VolumeHeatmapWarm, format_countdown,
        readable_venues, routes_of, supported_markets_description, unix_millis_now,
    },
    render::{
        BodyHandles, BodyRenderState, ToolbarHandles, ToolbarRenderState, UiAction, UiActionQueue,
        clear_children_and_layout_cache, close_active_popup, render_body, render_toolbar,
        update_countdown_text, update_hover_in_place,
    },
    service::{VolumeHeatmapEvent, VolumeHeatmapService},
};

const ERROR_BANNER_ALLOWANCE_PX: f32 = 42.0;

pub struct VolumeHeatmapWidget {
    body_slot: NodeId,
    toolbar_slot: NodeId,
    config: VolumeHeatmapConfig,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    timing: HeatmapTiming,
    service: Option<VolumeHeatmapService>,
    venues: Vec<VenueId>,
    active_venue: Option<VenueId>,
    active_routes: Vec<VenueRoute>,
    tiles: Arc<[HeatmapTile]>,
    has_loaded_snapshot: bool,
    is_loading: bool,
    awaiting_market: bool,
    last_error: Option<VolumeHeatmapError>,
    next_refresh_at_ms: Option<i64>,
    countdown_text: Option<SmolStr>,
    venue_dropdown_open: bool,
    hovered: Option<usize>,
    pointer_world: Option<LogicalPoint>,
    toolbar_handles: ToolbarHandles,
    body_handles: BodyHandles,
    actions: UiActionQueue,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_viewport: LogicalSize,
    last_body_size: LogicalSize,
    pending_config_dirty: bool,
    toolbar_dirty: bool,
    body_dirty: bool,
}

impl VolumeHeatmapWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) {
        if self.catalog.is_none() {
            self.catalog = ctx.host.service::<dyn CatalogReader>();
        }
        if self.market.is_none() {
            self.market = ctx.host.service::<dyn MarketDataSource>();
        }
        if self.service.is_none()
            && let (Some(catalog), Some(market)) = (&self.catalog, &self.market)
        {
            self.service = Some(VolumeHeatmapService::new(
                Arc::clone(catalog),
                Arc::clone(market),
                self.timing,
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn estimate_body_size(&self, ctx: &WidgetContext<'_>) -> LogicalSize {
        let viewport = ctx.ui.window.viewport;
        if viewport == self.last_viewport
            && let Some(geom) = ctx.ui.window.tree.geometry(self.body_slot)
            && geom.world_rect.size.width.value() > 16.0
            && geom.world_rect.size.height.value() > 16.0
        {
            return geom.world_rect.size;
        }
        let header_h = ctx.ui.theme.density.header_height.value() + 1.0;
        let banner_h = if self.has_loaded_snapshot && self.last_error.is_some() {
            ERROR_BANNER_ALLOWANCE_PX
        } else {
            0.0
        };
        let w = (viewport.width.value() - 2.0).max(16.0);
        let h = (viewport.height.value() - header_h - banner_h - 2.0).max(16.0);
        LogicalSize::new(px(w), px(h))
    }

    fn reconcile_catalog(&mut self, ctx: &mut WidgetContext<'_>, mark_dirty_now: bool) {
        self.ensure_service(ctx);
        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());

        let (Some(catalog), Some(_market)) = (self.catalog.clone(), self.market.as_ref()) else {
            self.enter_waiting_for_market(ctx, false, mark_dirty_now);
            return;
        };

        let snapshot = catalog.snapshot();
        let venues = readable_venues(&snapshot);
        if venues.is_empty() {
            self.venues = venues;
            self.enter_waiting_for_market(ctx, false, mark_dirty_now);
            return;
        }

        let venues_changed = self.venues != venues;
        self.venues = venues;
        self.awaiting_market = false;

        let mut config_changed = false;
        if self
            .config
            .venue
            .is_some_and(|venue| !self.venues.contains(&venue))
        {
            self.config.venue = None;
            config_changed = true;
        }
        let venue = match self.config.venue {
            Some(venue) => venue,
            None => {
                let first = self.venues[0];
                self.config.venue = Some(first);
                config_changed = true;
                first
            }
        };
        if config_changed {
            if mark_dirty_now {
                ctx.mark_config_dirty();
            } else {
                self.pending_config_dirty = true;
            }
        }

        let routes = routes_of(&snapshot, venue);
        if routes.is_empty() {
            self.enter_waiting_for_market(ctx, false, mark_dirty_now);
            return;
        }

        let target_changed = self.active_venue != Some(venue) || self.active_routes != routes;
        if venues_changed || config_changed {
            self.toolbar_dirty = true;
        }

        if target_changed {
            self.active_venue = Some(venue);
            self.active_routes = routes;
            self.last_error = None;
            if self.has_loaded_snapshot && self.config.venue != Some(venue) {
                self.tiles = Arc::from([]);
                self.has_loaded_snapshot = false;
                self.hovered = None;
            }
            self.start_active_poll(ctx);
        }
    }

    fn enter_waiting_for_market(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        clear_config_venue: bool,
        mark_dirty_now: bool,
    ) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.awaiting_market = true;
        self.active_venue = None;
        self.active_routes.clear();
        self.is_loading = false;
        self.last_error = None;
        self.next_refresh_at_ms = None;
        self.countdown_text = None;
        self.venue_dropdown_open = false;
        self.hovered = None;
        self.tiles = Arc::from([]);
        self.has_loaded_snapshot = false;
        if clear_config_venue && self.config.venue.take().is_some() {
            if mark_dirty_now {
                ctx.mark_config_dirty();
            } else {
                self.pending_config_dirty = true;
            }
        }
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn start_active_poll(&mut self, ctx: &mut WidgetContext<'_>) {
        self.ensure_service(ctx);
        let (Some(venue), Some(service)) = (self.active_venue, self.service.as_mut()) else {
            return;
        };
        let routes = self.active_routes.clone();
        if routes.is_empty() {
            return;
        }
        self.is_loading = true;
        self.last_error = None;
        self.next_refresh_at_ms = None;
        self.countdown_text = None;
        service.start_venue(venue, routes);
        self.toolbar_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        if self.awaiting_market {
            let notice =
                NoticeSpec::new(LocalizedText::key("instrument_selector.market_not_loaded"))
                    .with_description(LocalizedText::literal(supported_markets_description(
                        &ctx.host.language,
                    )))
                    .with_icon(Some(IconName::Info));
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
            return;
        }

        if let Some(error) = &self.last_error {
            let failure = FailureSpec::new(
                error.code(),
                LocalizedText::literal(error.localize(&ctx.host.language)),
            );
            ctx.set_status(WidgetStatusState::Failed(failure), self.has_loaded_snapshot);
            return;
        }

        if self.has_loaded_snapshot {
            ctx.set_status(WidgetStatusState::Ready, true);
        } else if self.is_loading {
            ctx.set_status(WidgetStatusState::Connecting, false);
        } else {
            ctx.set_status(WidgetStatusState::Loading, false);
        }
    }

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let events = match self.service.as_mut() {
            Some(service) => service.drain_events(),
            None => return,
        };
        for event in events {
            match event {
                VolumeHeatmapEvent::Loading { venue } => {
                    if self.active_venue != Some(venue) || self.awaiting_market {
                        continue;
                    }
                    self.is_loading = true;
                    self.last_error = None;
                    self.countdown_text = None;
                    self.toolbar_dirty = true;
                    self.sync_surface_status(ctx);
                }
                VolumeHeatmapEvent::Snapshot {
                    venue,
                    tiles,
                    next_refresh_at_ms,
                } => {
                    if self.active_venue != Some(venue) || self.awaiting_market {
                        continue;
                    }
                    let tiles_changed =
                        self.tiles.as_ref() != tiles.as_ref() || !self.has_loaded_snapshot;
                    let had_error = self.last_error.is_some();
                    self.tiles = tiles;
                    self.has_loaded_snapshot = true;
                    self.is_loading = false;
                    self.last_error = None;
                    self.next_refresh_at_ms = Some(next_refresh_at_ms);
                    let remaining_ms = next_refresh_at_ms.saturating_sub(unix_millis_now());
                    self.countdown_text = Some(format_countdown(remaining_ms));
                    if tiles_changed {
                        self.hovered = self.hovered.filter(|&idx| idx < self.tiles.len());
                        self.body_dirty = true;
                    }
                    if had_error {
                        self.body_dirty = true;
                    }
                    self.toolbar_dirty = true;
                    self.sync_surface_status(ctx);
                }
                VolumeHeatmapEvent::CountdownTick {
                    venue,
                    remaining_ms,
                } => {
                    if self.active_venue != Some(venue)
                        || self.awaiting_market
                        || self.is_loading
                        || self.last_error.is_some()
                    {
                        continue;
                    }
                    let next_label = format_countdown(remaining_ms);
                    if self.countdown_text.as_ref() != Some(&next_label) {
                        self.countdown_text = Some(next_label.clone());
                        if !self.toolbar_dirty
                            && !update_countdown_text(
                                &mut ctx.ui,
                                &self.toolbar_handles,
                                &next_label,
                            )
                        {
                            self.toolbar_dirty = true;
                        }
                    }
                }
                VolumeHeatmapEvent::Failed { venue, error } => {
                    if self.active_venue != Some(venue) || self.awaiting_market {
                        continue;
                    }
                    if error.is_catalog_not_loaded() {
                        self.enter_waiting_for_market(ctx, false, true);
                        continue;
                    }
                    self.is_loading = false;
                    self.next_refresh_at_ms = None;
                    self.countdown_text = None;
                    self.last_error = Some(error);
                    self.toolbar_dirty = true;
                    if self.has_loaded_snapshot {
                        self.body_dirty = true;
                    }
                    self.sync_surface_status(ctx);
                }
            }
        }
    }

    fn handle_select_venue(&mut self, idx: usize, ctx: &mut WidgetContext<'_>) {
        self.venue_dropdown_open = false;
        let Some(&venue) = self.venues.get(idx) else {
            self.toolbar_dirty = true;
            return;
        };
        if self.active_venue == Some(venue) && self.config.venue == Some(venue) {
            self.toolbar_dirty = true;
            return;
        }
        self.config.venue = Some(venue);
        ctx.mark_config_dirty();

        let Some(catalog) = self.catalog.clone() else {
            self.enter_waiting_for_market(ctx, false, true);
            return;
        };
        let snapshot = catalog.snapshot();
        let routes = routes_of(&snapshot, venue);
        if routes.is_empty() {
            self.enter_waiting_for_market(ctx, false, true);
            return;
        }

        self.active_venue = Some(venue);
        self.active_routes = routes;
        self.tiles = Arc::from([]);
        self.has_loaded_snapshot = false;
        self.hovered = None;
        self.pointer_world = None;
        self.last_error = None;
        self.body_dirty = true;
        self.toolbar_dirty = true;
        self.start_active_poll(ctx);
    }

    fn handle_manual_refresh(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.awaiting_market || self.is_loading || self.active_venue.is_none() {
            return;
        }
        if self.last_error.is_some() {
            self.start_active_poll(ctx);
            return;
        }
        let queued = self
            .service
            .as_ref()
            .is_some_and(VolumeHeatmapService::trigger_refresh);
        if queued {
            self.is_loading = true;
            self.countdown_text = None;
            self.toolbar_dirty = true;
            self.sync_surface_status(ctx);
        } else {
            self.start_active_poll(ctx);
        }
    }

    fn reconcile_external_popup_dismiss(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some((node, pid)) = self.toolbar_handles.active_popup else {
            return;
        };
        let still_open = ctx
            .ui
            .window
            .interaction
            .popups
            .top()
            .is_some_and(|entry| entry.id == pid);
        if !still_open {
            self.toolbar_handles.active_popup = None;
            self.venue_dropdown_open = false;
            crate::render::remove_node_and_clear_layout(&mut ctx.ui, node);
            self.toolbar_dirty = true;
        }
    }

    fn flush_toolbar(&mut self, ctx: &mut WidgetContext<'_>) {
        let refresh_disabled =
            self.awaiting_market || self.is_loading || self.active_venue.is_none();
        let state = ToolbarRenderState {
            venues: &self.venues,
            selected_venue: self.active_venue.or(self.config.venue),
            dropdown_open: self.venue_dropdown_open,
            awaiting_market: self.awaiting_market,
            refresh_disabled,
            countdown_text: self.countdown_text.as_ref(),
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        render_toolbar(
            &mut ctx.ui,
            self.toolbar_slot,
            &mut self.toolbar_handles,
            &state,
        );
        self.toolbar_dirty = false;
    }

    fn flush_body(&mut self, ctx: &mut WidgetContext<'_>) {
        let size = self.estimate_body_size(ctx);
        self.last_viewport = ctx.ui.window.viewport;
        self.last_body_size = size;
        let state = BodyRenderState {
            tiles: &self.tiles,
            has_loaded_snapshot: self.has_loaded_snapshot,
            hovered: self.hovered,
            pointer_world: self.pointer_world,
            treemap_size: size,
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        render_body(&mut ctx.ui, self.body_slot, &mut self.body_handles, &state);
        self.body_dirty = false;
    }
}

impl Widget for VolumeHeatmapWidget {
    type Config = VolumeHeatmapConfig;
    type Warm = VolumeHeatmapWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.volume_heatmap"),
        "widget.names.volume_heatmap",
        WidgetCategory::Market,
        IconName::Grid,
        VolumeHeatmapConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.volume_heatmap")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(320.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market = ctx.host.service::<dyn MarketDataSource>();
        let timing = ctx
            .host
            .service::<HeatmapTiming>()
            .map(|t| *t)
            .unwrap_or_default();
        let service = match (&catalog, &market) {
            (Some(c), Some(m)) => Some(VolumeHeatmapService::new(
                Arc::clone(c),
                Arc::clone(m),
                timing,
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )),
            _ => None,
        };

        let mut config = init.config;
        let (warm_venue, warm_tiles, warm_next_refresh_ms, has_warm) = match init.warm {
            Some(warm) if warm.venue == config.venue || config.venue.is_none() => {
                if config.venue.is_none() {
                    config.venue = warm.venue;
                }
                let has_data = !warm.tiles.is_empty() || warm.venue.is_some();
                (warm.venue, warm.tiles, warm.next_refresh_at_ms, has_data)
            }
            _ => (None, Arc::from([]), None, false),
        };
        let countdown_text = warm_next_refresh_ms
            .map(|deadline| format_countdown(deadline.saturating_sub(unix_millis_now())));

        let mut widget = Self {
            body_slot: init.body_slot,
            toolbar_slot: init.toolbar_slot,
            config,
            catalog,
            market,
            timing,
            service,
            venues: Vec::new(),
            active_venue: warm_venue,
            active_routes: Vec::new(),
            tiles: warm_tiles,
            has_loaded_snapshot: has_warm,
            is_loading: false,
            awaiting_market: false,
            last_error: None,
            next_refresh_at_ms: warm_next_refresh_ms,
            countdown_text,
            venue_dropdown_open: false,
            hovered: None,
            pointer_world: None,
            toolbar_handles: ToolbarHandles::default(),
            body_handles: BodyHandles::default(),
            actions: Rc::new(RefCell::new(Vec::new())),
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_viewport: LogicalSize::ZERO,
            last_body_size: LogicalSize::ZERO,
            pending_config_dirty: false,
            toolbar_dirty: true,
            body_dirty: true,
        };

        widget.reconcile_catalog(ctx, false);
        widget.sync_surface_status(ctx);
        widget.flush_toolbar(ctx);
        widget.flush_body(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        if self.catalog.is_none() || self.market.is_none() {
            self.ensure_service(ctx);
            if self.catalog.is_some() && self.market.is_some() {
                self.reconcile_catalog(ctx, true);
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());
        if host_gen != self.last_host_catalog_gen || catalog_gen != self.last_catalog_gen {
            self.reconcile_catalog(ctx, true);
        }

        self.reconcile_external_popup_dismiss(ctx);
        self.drain_service_events(ctx);

        let prev_hovered = self.hovered;
        let mut hover_dirty = false;

        loop {
            let pending: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
            if pending.is_empty() {
                break;
            }
            for action in pending {
                match action {
                    UiAction::ToggleVenueDropdown => {
                        self.venue_dropdown_open = !self.venue_dropdown_open;
                        self.toolbar_dirty = true;
                    }
                    UiAction::SelectVenue(idx) => {
                        self.handle_select_venue(idx, ctx);
                    }
                    UiAction::ManualRefresh => {
                        self.handle_manual_refresh(ctx);
                    }
                    UiAction::HoverTile(idx) => {
                        let valid = idx.filter(|&i| i < self.tiles.len());
                        if self.hovered != valid {
                            self.hovered = valid;
                            hover_dirty = true;
                        }
                    }
                    UiAction::PointerMove(pos) => {
                        let moved_enough = self.pointer_world.is_none_or(|prev| {
                            (prev.x.value() - pos.x.value()).abs() > 1.0
                                || (prev.y.value() - pos.y.value()).abs() > 1.0
                        });
                        if moved_enough {
                            self.pointer_world = Some(pos);
                            if self.hovered.is_some() {
                                hover_dirty = true;
                            }
                        }
                    }
                    UiAction::PointerLeave => {
                        self.pointer_world = None;
                        if self.hovered.take().is_some() {
                            hover_dirty = true;
                        }
                    }
                }
            }
        }

        let current_viewport = ctx.ui.window.viewport;
        if current_viewport != self.last_viewport {
            self.toolbar_dirty = true;
            self.body_dirty = true;
        } else if !self.body_dirty
            && self.has_loaded_snapshot
            && let Some(geom) = ctx.ui.window.tree.geometry(self.body_slot)
        {
            let actual = geom.world_rect.size;
            let dw = (actual.width.value() - self.last_body_size.width.value()).abs();
            let dh = (actual.height.value() - self.last_body_size.height.value()).abs();
            if actual.width.value() > 16.0 && actual.height.value() > 16.0 && (dw > 1.0 || dh > 1.0)
            {
                self.body_dirty = true;
            }
        }

        if self.toolbar_dirty {
            self.flush_toolbar(ctx);
        }
        if self.body_dirty {
            self.flush_body(ctx);
        } else if hover_dirty {
            update_hover_in_place(
                &mut ctx.ui,
                &self.body_handles,
                &self.tiles,
                prev_hovered,
                self.hovered,
                self.pointer_world,
                &ctx.host.language,
            );
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_error = None;
        self.reconcile_catalog(ctx, true);
        if !self.awaiting_market && self.active_venue.is_some() {
            self.start_active_poll(ctx);
        }
        self.sync_surface_status(ctx);
        self.flush_toolbar(ctx);
        self.flush_body(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_surface_status(ctx);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.flush_toolbar(ctx);
        self.flush_body(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        let venue = self.active_venue.or(self.config.venue);
        if venue.is_none() && self.tiles.is_empty() {
            return None;
        }
        Some(VolumeHeatmapWarm {
            venue,
            tiles: Arc::clone(&self.tiles),
            next_refresh_at_ms: self.next_refresh_at_ms,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        close_active_popup(&mut ctx.ui, &mut self.toolbar_handles);
        self.venue_dropdown_open = false;
        clear_children_and_layout_cache(&mut ctx.ui, self.toolbar_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
