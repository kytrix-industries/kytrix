use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use market_model::{
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueId, VenueMask, VenueRoute, venues_supporting},
};
use smol_str::SmolStr;
use ui::{
    controls::button::ButtonTone,
    kit::icon::IconName,
    math::{LogicalPoint, LogicalRect},
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::{PaneHeaderSlots, mount_split_header},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::VenueHostRequest,
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, FailureSpec, LocalizedText,
        NoticeSpec, WidgetStatusState, action_connect_venue, decode_connect_venue,
        venue_waiting_notice,
    },
};

use crate::{
    config::VolumeHeatmapConfig,
    model::{
        HeatmapTile, HeatmapTiming, VenueSpotSnapshot, VolumeHeatmapError, VolumeHeatmapWarm,
        format_countdown, spot_readable_venues, spot_routes_of, unix_millis_now,
    },
    render::{
        BodyHandles, BodySyncState, HeatmapHoverCard, ToolbarHandles, ToolbarSyncState, UiAction,
        UiActionQueue, clear_children_and_layout_cache, mount_body, mount_toolbar,
        refresh_body_theme_or_locale, sync_body, sync_toolbar, update_countdown_text,
        update_hover_in_place,
    },
    service::{VolumeHeatmapEvent, VolumeHeatmapService},
};

const GEOMETRY_EPSILON_PX: f32 = 0.5;
const POINTER_MOVE_EPSILON_PX: f32 = 1.0;

pub struct VolumeHeatmapWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    header_slots: PaneHeaderSlots,
    config: VolumeHeatmapConfig,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    timing: HeatmapTiming,
    service: Option<VolumeHeatmapService>,
    venues: Vec<VenueId>,
    loaded_venues: Vec<VenueId>,
    active_venues: Vec<VenueId>,
    active_routes: Vec<(VenueId, Vec<VenueRoute>)>,
    last_venue_routes: AHashMap<VenueId, Vec<VenueRoute>>,
    venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    poll_started: bool,
    tiles: Arc<[HeatmapTile]>,
    has_loaded_snapshot: bool,
    is_loading: bool,
    awaiting_market: bool,
    last_error: Option<VolumeHeatmapError>,
    next_refresh_at_ms: Option<i64>,
    countdown_text: Option<SmolStr>,
    hovered: Option<usize>,
    pointer_world: Option<LogicalPoint>,
    toolbar_handles: ToolbarHandles,
    body_handles: BodyHandles,
    hover_card: HeatmapHoverCard,
    actions: UiActionQueue,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_venue_tracker_gen: u64,
    last_body_rect: Option<LogicalRect>,
    last_header_width: Option<f32>,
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

    fn clear_hover_state(&mut self, ctx: &mut WidgetContext<'_>) {
        self.hovered = None;
        self.pointer_world = None;
        self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
        self.body_handles.treemap_pool.set_hovered(
            ctx.ui.window,
            &ctx.ui.theme,
            &self.body_handles.treemap_items,
            None,
        );
    }

    fn enter_waiting_for_market(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.poll_started = false;
        self.awaiting_market = true;
        self.active_venues.clear();
        self.active_routes.clear();
        self.last_venue_routes.clear();
        self.venue_cache.clear();
        self.is_loading = false;
        self.last_error = None;
        self.next_refresh_at_ms = None;
        self.countdown_text = None;
        self.tiles = Arc::from([]);
        self.has_loaded_snapshot = false;
        self.clear_hover_state(ctx);
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn enter_empty_selection(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.poll_started = false;
        self.awaiting_market = false;
        self.active_venues.clear();
        self.active_routes.clear();
        self.is_loading = false;
        self.last_error = None;
        self.next_refresh_at_ms = None;
        self.countdown_text = None;
        self.tiles = Arc::from([]);
        self.has_loaded_snapshot = false;
        self.clear_hover_state(ctx);
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn reconcile_catalog(&mut self, ctx: &mut WidgetContext<'_>) {
        self.ensure_service(ctx);
        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());

        let (Some(catalog), Some(_market)) = (self.catalog.clone(), self.market.as_ref()) else {
            self.loaded_venues.clear();
            self.enter_waiting_for_market(ctx);
            return;
        };

        let snapshot = catalog.snapshot();
        let loaded_venues = spot_readable_venues(&snapshot);
        self.loaded_venues = loaded_venues;
        if self.loaded_venues.is_empty() {
            self.enter_waiting_for_market(ctx);
            return;
        }

        let was_awaiting = self.awaiting_market;
        self.venue_cache
            .retain(|v, _| self.loaded_venues.contains(v));
        self.last_venue_routes
            .retain(|v, _| self.loaded_venues.contains(v));
        for &v in &self.loaded_venues {
            let routes = spot_routes_of(&snapshot, v);
            let routes_changed = self
                .last_venue_routes
                .get(&v)
                .is_some_and(|prev| prev != &routes);
            if routes_changed {
                self.venue_cache.remove(&v);
            }
            self.last_venue_routes.insert(v, routes);
        }

        if was_awaiting {
            self.toolbar_dirty = true;
        }

        if self.config.venues.is_empty() {
            self.enter_empty_selection(ctx);
            return;
        }

        let route_map: Vec<(VenueId, Vec<VenueRoute>)> = self
            .config
            .venues
            .iter()
            .filter(|v| self.loaded_venues.contains(v))
            .map(|&v| (v, spot_routes_of(&snapshot, v)))
            .filter(|(_, routes)| !routes.is_empty())
            .collect();

        if route_map.is_empty() {
            self.enter_waiting_for_market(ctx);
            return;
        }

        self.awaiting_market = false;
        let next_active_venues: Vec<VenueId> = route_map.iter().map(|(v, _)| *v).collect();
        if was_awaiting
            || !self.poll_started
            || self.active_venues != next_active_venues
            || self.active_routes != route_map
        {
            self.active_venues = next_active_venues;
            self.active_routes = route_map;
            self.last_error = None;
            self.start_active_poll(ctx, true);
        }
    }

    fn start_active_poll(&mut self, ctx: &mut WidgetContext<'_>, use_cache: bool) {
        self.ensure_service(ctx);
        let Some(service) = self.service.as_mut() else {
            return;
        };
        if self.active_venues.is_empty() || self.active_routes.is_empty() {
            return;
        }
        let cache = if use_cache {
            self.venue_cache.clone()
        } else {
            AHashMap::new()
        };
        let all_cached = self
            .active_venues
            .iter()
            .all(|venue| cache.contains_key(venue));
        self.poll_started = true;
        self.last_error = None;
        if !all_cached {
            self.is_loading = true;
            self.next_refresh_at_ms = None;
            self.countdown_text = None;
        }
        service.start_venues(
            self.active_venues.clone(),
            self.active_routes.clone(),
            cache,
        );
        self.toolbar_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        if self.awaiting_market {
            let candidates: &[VenueId] = if !self.config.venues.is_empty() {
                &self.config.venues
            } else {
                &self.venues
            };
            let notice = if candidates.len() == 1 {
                let venue = candidates[0];
                venue_waiting_notice(
                    venue,
                    &ctx.host.venue_state(venue),
                    ctx.host.needs_credentials(venue),
                    &ctx.host.language,
                    None,
                )
            } else {
                let tr = ctx.host.language.translate();
                let mut spec =
                    NoticeSpec::new(LocalizedText::key("widget.common.no_venue_connected_title"))
                        .with_description(LocalizedText::key(
                            "widget.common.no_venue_connected_desc",
                        ))
                        .with_icon(Some(IconName::WifiSlash));
                for (idx, &venue) in candidates.iter().take(3).enumerate() {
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
            return;
        }

        if self.config.venues.is_empty() {
            ctx.set_status(WidgetStatusState::Ready, true);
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
                VolumeHeatmapEvent::Loading { venues } => {
                    if self.active_venues != venues || self.awaiting_market {
                        continue;
                    }
                    self.is_loading = true;
                    self.last_error = None;
                    self.countdown_text = None;
                    self.toolbar_dirty = true;
                    self.sync_surface_status(ctx);
                }
                VolumeHeatmapEvent::Snapshot {
                    venues,
                    tiles,
                    venue_cache,
                    next_refresh_at_ms,
                } => {
                    if self.active_venues != venues || self.awaiting_market {
                        continue;
                    }
                    let tiles_changed =
                        self.tiles.as_ref() != tiles.as_ref() || !self.has_loaded_snapshot;
                    let had_error = self.last_error.is_some();
                    self.tiles = tiles;
                    self.venue_cache = venue_cache;
                    self.has_loaded_snapshot = true;
                    self.is_loading = false;
                    self.last_error = None;
                    self.next_refresh_at_ms = Some(next_refresh_at_ms);
                    let remaining_ms = next_refresh_at_ms.saturating_sub(unix_millis_now());
                    self.countdown_text = Some(format_countdown(remaining_ms));
                    if tiles_changed || had_error {
                        self.clear_hover_state(ctx);
                        self.body_dirty = true;
                    }
                    self.toolbar_dirty = true;
                    self.sync_surface_status(ctx);
                }
                VolumeHeatmapEvent::CountdownTick {
                    venues,
                    remaining_ms,
                } => {
                    if self.active_venues != venues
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
                                ctx.ui.window,
                                &mut self.toolbar_handles,
                                &next_label,
                            )
                        {
                            self.toolbar_dirty = true;
                        }
                    }
                }
                VolumeHeatmapEvent::Failed { venues, error } => {
                    if self.active_venues != venues || self.awaiting_market {
                        continue;
                    }
                    if error.is_catalog_not_loaded() {
                        self.enter_waiting_for_market(ctx);
                        continue;
                    }
                    self.is_loading = false;
                    self.next_refresh_at_ms = None;
                    self.countdown_text = None;
                    self.last_error = Some(error);
                    self.toolbar_dirty = true;
                    self.sync_surface_status(ctx);
                }
            }
        }
    }

    fn handle_select_venues(&mut self, indices: Vec<usize>, ctx: &mut WidgetContext<'_>) {
        let mut next_venues: Vec<VenueId> = indices
            .into_iter()
            .filter_map(|idx| self.venues.get(idx).copied())
            .collect();
        next_venues.sort_unstable();
        next_venues.dedup();
        if next_venues == self.config.venues {
            return;
        }
        let prev_venues = std::mem::replace(&mut self.config.venues, next_venues);
        for &venue in &self.config.venues {
            if !prev_venues.contains(&venue) && !self.loaded_venues.contains(&venue) {
                ctx.request_venue_action(VenueHostRequest::Connect(venue));
            }
        }
        ctx.mark_config_dirty();
        self.clear_hover_state(ctx);
        self.toolbar_dirty = true;
        self.reconcile_catalog(ctx);
    }

    fn handle_manual_refresh(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.awaiting_market || self.is_loading || self.active_venues.is_empty() {
            return;
        }
        if self.last_error.is_some() {
            self.start_active_poll(ctx, false);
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
            self.start_active_poll(ctx, false);
        }
    }

    fn apply_body_geometry(&mut self, rect: LogicalRect, ctx: &mut WidgetContext<'_>) -> bool {
        if !rect.is_finite() || rect.size.width.0 <= 1.0 || rect.size.height.0 <= 1.0 {
            return false;
        }
        let (origin_changed, size_changed) = match self.last_body_rect {
            Some(prev) => (
                (prev.origin.x.0 - rect.origin.x.0).abs() > GEOMETRY_EPSILON_PX
                    || (prev.origin.y.0 - rect.origin.y.0).abs() > GEOMETRY_EPSILON_PX,
                (prev.size.width.0 - rect.size.width.0).abs() > GEOMETRY_EPSILON_PX
                    || (prev.size.height.0 - rect.size.height.0).abs() > GEOMETRY_EPSILON_PX,
            ),
            None => (false, true),
        };
        if !origin_changed && !size_changed {
            return false;
        }
        self.last_body_rect = Some(rect);
        self.clear_hover_state(ctx);
        if size_changed {
            self.body_dirty = true;
        }
        true
    }

    fn apply_header_width(&mut self, width: f32) {
        if !width.is_finite() || width <= 1.0 {
            return;
        }
        if self
            .last_header_width
            .is_none_or(|prev| (prev - width).abs() > GEOMETRY_EPSILON_PX)
        {
            self.last_header_width = Some(width);
            self.toolbar_dirty = true;
        }
    }

    fn flush_toolbar(&mut self, ctx: &mut WidgetContext<'_>) {
        let refresh_disabled =
            self.awaiting_market || self.config.venues.is_empty() || self.is_loading;
        let state = ToolbarSyncState {
            venues: &self.venues,
            selected_venues: &self.config.venues,
            refresh_disabled,
            header_width: self.last_header_width.unwrap_or(0.0),
            countdown_text: self.countdown_text.as_ref(),
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        sync_toolbar(&mut ctx.ui, &mut self.toolbar_handles, &state);
        self.toolbar_dirty = false;
    }

    fn flush_body(&mut self, ctx: &mut WidgetContext<'_>) {
        let state = BodySyncState {
            tiles: &self.tiles,
            awaiting_market: self.awaiting_market,
            selected_empty: self.config.venues.is_empty(),
            has_loaded_snapshot: self.has_loaded_snapshot,
            hovered: self.hovered,
            body_size: self.last_body_rect.map(|r| r.size),
            lang: &ctx.host.language,
        };
        sync_body(&mut ctx.ui, &mut self.body_handles, &state);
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

        let venues = venues_supporting(CapabilityId::AllTickers);
        let mut config = init.config;
        config.normalize();
        let before_len = config.venues.len();
        config.venues.retain(|v| venues.contains(v));
        let initial_config_dirty = config.venues.len() != before_len;

        let (warm_cache, warm_tiles, warm_next_refresh_ms, has_warm) = match init.warm {
            Some(mut warm) => {
                warm.venues.sort_unstable();
                warm.venues.dedup();
                if warm.venues == config.venues && !config.venues.is_empty() {
                    let has_data = !warm.tiles.is_empty()
                        || config
                            .venues
                            .iter()
                            .all(|v| warm.venue_cache.contains_key(v));
                    (
                        warm.venue_cache,
                        warm.tiles,
                        warm.next_refresh_at_ms,
                        has_data,
                    )
                } else {
                    (AHashMap::new(), Arc::from([]), None, false)
                }
            }
            None => (AHashMap::new(), Arc::from([]), None, false),
        };
        let countdown_text = warm_next_refresh_ms
            .map(|deadline| format_countdown(deadline.saturating_sub(unix_millis_now())));

        let actions: UiActionQueue = Rc::new(RefCell::new(Vec::new()));

        let q_body = Rc::clone(&actions);
        let d_body = ctx.host.dispatcher.clone();
        ctx.ui
            .window
            .on_layout_change(init.body_slot, move |geom, _| {
                q_body
                    .borrow_mut()
                    .push(UiAction::BodyGeometryChanged(geom.world_rect));
                d_body.wake();
            });

        let q_header = Rc::clone(&actions);
        let d_header = ctx.host.dispatcher.clone();
        ctx.ui
            .window
            .on_layout_change(init.header_slot, move |geom, _| {
                q_header
                    .borrow_mut()
                    .push(UiAction::HeaderWidthChanged(geom.world_rect.size.width.0));
                d_header.wake();
            });

        let last_body_rect = ctx
            .ui
            .window
            .node_geometry(init.body_slot)
            .map(|g| g.world_rect)
            .filter(|r| r.is_finite() && r.size.width.0 > 1.0 && r.size.height.0 > 1.0);
        let last_header_width = ctx
            .ui
            .window
            .node_geometry(init.header_slot)
            .map(|g| g.world_rect.size.width.0)
            .filter(|w| w.is_finite() && *w > 1.0);

        let header_slots = mount_split_header(&mut ctx.ui, init.header_slot);
        let init_toolbar_state = ToolbarSyncState {
            venues: &venues,
            selected_venues: &config.venues,
            refresh_disabled: true,
            header_width: last_header_width.unwrap_or(0.0),
            countdown_text: countdown_text.as_ref(),
            actions: &actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        let toolbar_handles = mount_toolbar(&mut ctx.ui, header_slots, &init_toolbar_state);
        let body_handles = mount_body(
            &mut ctx.ui,
            init.body_slot,
            &actions,
            &ctx.host.dispatcher,
            &ctx.host.language,
        );
        let hover_card = HeatmapHoverCard::mount(&mut ctx.ui);

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            header_slots,
            config,
            catalog,
            market,
            timing,
            service,
            venues,
            loaded_venues: Vec::new(),
            active_venues: Vec::new(),
            active_routes: Vec::new(),
            last_venue_routes: AHashMap::new(),
            venue_cache: warm_cache,
            poll_started: false,
            tiles: warm_tiles,
            has_loaded_snapshot: has_warm,
            is_loading: false,
            awaiting_market: false,
            last_error: None,
            next_refresh_at_ms: warm_next_refresh_ms,
            countdown_text,
            hovered: None,
            pointer_world: None,
            toolbar_handles,
            body_handles,
            hover_card,
            actions,
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            last_body_rect,
            last_header_width,
            pending_config_dirty: initial_config_dirty,
            toolbar_dirty: true,
            body_dirty: true,
        };

        widget.reconcile_catalog(ctx);
        widget.sync_surface_status(ctx);
        widget.flush_toolbar(ctx);
        widget.flush_body(ctx);
        if widget.last_body_rect.is_none() {
            ctx.host.dispatcher.wake();
        }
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
                self.reconcile_catalog(ctx);
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());
        if host_gen != self.last_host_catalog_gen || catalog_gen != self.last_catalog_gen {
            self.reconcile_catalog(ctx);
        }

        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_tracker_gen {
            self.last_venue_tracker_gen = venue_gen;
            self.sync_surface_status(ctx);
        }

        self.drain_service_events(ctx);

        let mut hover_dirty = false;
        let mut geom_cleared_hover = false;

        loop {
            let pending: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
            if pending.is_empty() {
                break;
            }
            for action in pending {
                match action {
                    UiAction::SelectVenues(indices) => {
                        self.handle_select_venues(indices, ctx);
                    }
                    UiAction::ManualRefresh => {
                        self.handle_manual_refresh(ctx);
                    }
                    UiAction::HoverTile(idx) => {
                        let valid = idx.filter(|&i| {
                            i < self.tiles.len()
                                && self
                                    .body_handles
                                    .treemap_pool
                                    .fitted()
                                    .iter()
                                    .any(|ft| ft.index == i)
                        });
                        if self.hovered != valid {
                            self.hovered = valid;
                            hover_dirty = true;
                            geom_cleared_hover = false;
                        }
                    }
                    UiAction::PointerMove(pos) => {
                        let moved_enough = self.pointer_world.is_none_or(|prev| {
                            (prev.x.0 - pos.x.0).abs() > POINTER_MOVE_EPSILON_PX
                                || (prev.y.0 - pos.y.0).abs() > POINTER_MOVE_EPSILON_PX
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
                    UiAction::BodyGeometryChanged(rect) => {
                        if self.apply_body_geometry(rect, ctx) {
                            hover_dirty = false;
                            geom_cleared_hover = true;
                        }
                    }
                    UiAction::HeaderWidthChanged(width) => {
                        self.apply_header_width(width);
                    }
                }
            }
        }

        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot)
            && self.apply_body_geometry(geom.world_rect, ctx)
        {
            hover_dirty = false;
            geom_cleared_hover = true;
        }
        if let Some(geom) = ctx.ui.window.node_geometry(self.header_slot) {
            self.apply_header_width(geom.world_rect.size.width.0);
        }

        if self.toolbar_dirty {
            self.flush_toolbar(ctx);
        }
        let was_body_dirty = self.body_dirty;
        if self.body_dirty {
            self.flush_body(ctx);
            if self.hovered.is_some_and(|idx| {
                !self
                    .body_handles
                    .treemap_pool
                    .fitted()
                    .iter()
                    .any(|ft| ft.index == idx)
            }) {
                self.hovered = None;
                self.pointer_world = None;
                self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
                self.body_handles.treemap_pool.set_hovered(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &self.body_handles.treemap_items,
                    None,
                );
            }
        }
        if !geom_cleared_hover && (hover_dirty || (was_body_dirty && self.hovered.is_some())) {
            update_hover_in_place(
                &mut ctx.ui,
                &mut self.body_handles,
                &mut self.hover_card,
                &self.tiles,
                self.hovered,
                self.pointer_world,
                &ctx.host.language,
            );
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_error = None;
        self.reconcile_catalog(ctx);
        if !self.awaiting_market && !self.active_venues.is_empty() {
            self.start_active_poll(ctx, false);
        }
        self.sync_surface_status(ctx);
        self.flush_toolbar(ctx);
        self.flush_body(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_surface_status(ctx);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        let refresh_disabled =
            self.awaiting_market || self.config.venues.is_empty() || self.is_loading;
        let toolbar_state = ToolbarSyncState {
            venues: &self.venues,
            selected_venues: &self.config.venues,
            refresh_disabled,
            header_width: self.last_header_width.unwrap_or(0.0),
            countdown_text: self.countdown_text.as_ref(),
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        self.toolbar_handles = mount_toolbar(&mut ctx.ui, self.header_slots, &toolbar_state);
        self.toolbar_dirty = false;
        refresh_body_theme_or_locale(&mut ctx.ui, &mut self.body_handles, &ctx.host.language);
        self.body_dirty = true;
        self.flush_body(ctx);
        self.hover_card
            .apply_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
        } else if action_id == ACTION_CONFIGURE_CREDENTIALS {
            let candidates: &[VenueId] = if !self.config.venues.is_empty() {
                &self.config.venues
            } else {
                &self.venues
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
        VenueMask::from_slice(&self.config.venues)
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        if self.config.venues.is_empty() && self.tiles.is_empty() && self.venue_cache.is_empty() {
            return None;
        }
        Some(VolumeHeatmapWarm {
            venues: self.config.venues.clone(),
            venue_cache: self.venue_cache.clone(),
            tiles: Arc::clone(&self.tiles),
            next_refresh_at_ms: self.next_refresh_at_ms,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.hover_card.unmount(ctx.ui.window);
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
