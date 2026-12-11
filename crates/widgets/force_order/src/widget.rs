use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use market_model::{CatalogReader, ListingKey, MarketDataSource, PositionSide, VenueRoute};
use time::UtcOffset;
use ui_core::{math::px, tree::NodeId};
use ui_kit::{finance::data_grid::DataGridModel, kit::icon::IconName};
use widget::prelude::*;

use crate::{
    config::ForceOrderConfig,
    format::{format_route_failures, market_unloaded_notice},
    model::{
        ForceOrderError, ForceOrderInsertOutcome, ForceOrderStore, ForceOrderWarm,
        collect_perpetual_listings, discover_force_order_routes,
    },
    service::{ForceOrderStreamEvent, ForceOrderStreamService},
    table::{
        BodyRenderContext, GRID_HEADER_HEIGHT_PX, UiAction, UiActionQueue, apply_row_visual_states,
        clear_children_and_layout_cache, render_body,
    },
};

const DEFAULT_VIEWPORT_HEIGHT_PX: f32 = 480.0;

#[derive(Clone, Debug, PartialEq, Eq)]
enum RouteStatus {
    Connecting,
    Connected,
    Failed(ForceOrderError),
}

struct TrackedRoute {
    generation: u64,
    status: RouteStatus,
    listing_keys: Vec<ListingKey>,
}

pub struct ForceOrderWidget {
    body_slot: NodeId,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    service: Option<ForceOrderStreamService>,
    routes: AHashMap<VenueRoute, TrackedRoute>,
    has_loaded_routes: bool,
    has_catalog_entries: bool,
    has_perpetual_listings: bool,
    store: ForceOrderStore,
    scroll_y: f32,
    viewport_height: f32,
    selected_row_id: Option<u64>,
    hovered_row_id: Option<u64>,
    mounted_rows: Vec<(u64, NodeId)>,
    actions: UiActionQueue,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_time_zone: UtcOffset,
    ui_dirty: bool,
}

impl ForceOrderWidget {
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
            self.service = Some(ForceOrderStreamService::new(
                Arc::clone(market),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn reconcile_catalog(&mut self, ctx: &WidgetContext<'_>) {
        self.ensure_service(ctx);
        let (Some(catalog), Some(_market)) = (self.catalog.clone(), self.market.as_ref()) else {
            self.has_loaded_routes = false;
            self.has_catalog_entries = false;
            self.has_perpetual_listings = false;
            self.routes.clear();
            self.last_host_catalog_gen = ctx.host.catalog.generation();
            self.last_catalog_gen = None;
            self.ui_dirty = true;
            return;
        };

        let snapshot = catalog.snapshot();
        let discovered = discover_force_order_routes(&snapshot);
        self.has_loaded_routes = !discovered.is_empty();
        self.has_catalog_entries = discovered
            .iter()
            .any(|route| snapshot.listings_for_route(route).next().is_some());

        let mut desired: AHashMap<VenueRoute, _> = AHashMap::with_capacity(discovered.len());
        for route in discovered {
            let listings = collect_perpetual_listings(&snapshot, &route);
            if !listings.is_empty() {
                desired.insert(route, listings);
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
            let listings = desired
                .remove(&route)
                .expect("route was collected from desired keys");
            let mut keys: Vec<ListingKey> = listings.keys().cloned().collect();
            keys.sort();

            let needs_start = match self.routes.get(&route) {
                None => true,
                Some(tracked) => tracked.listing_keys != keys,
            };

            if needs_start {
                let next_gen = self
                    .routes
                    .get(&route)
                    .map_or(1, |tracked| tracked.generation.wrapping_add(1).max(1));
                self.routes.insert(
                    route.clone(),
                    TrackedRoute {
                        generation: next_gen,
                        status: RouteStatus::Connecting,
                        listing_keys: keys,
                    },
                );
                if let Some(service) = &self.service {
                    service.start_route(route, next_gen, Arc::new(listings));
                }
            }
        }

        self.store.refresh_metadata(&snapshot);
        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = Some(snapshot.generation());
        self.ui_dirty = true;
    }

    fn measured_viewport_height(&self, ctx: &WidgetContext<'_>) -> f32 {
        let row_h = ctx.ui.theme.density.row_height.value().max(1.0);
        ctx.ui
            .window
            .tree
            .geometry(self.body_slot)
            .map(|geom| geom.world_rect.size.height.value())
            .filter(|h| *h > GRID_HEADER_HEIGHT_PX + row_h)
            .map(|h| (h - GRID_HEADER_HEIGHT_PX).max(row_h))
            .unwrap_or(self.viewport_height)
    }

    fn compute_surface_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        let has_rows = !self.store.is_empty();
        if self.catalog.is_none() || self.market.is_none() || !self.has_loaded_routes {
            return (
                WidgetStatusState::Waiting(market_unloaded_notice(lang)),
                false,
            );
        }

        if !self.has_perpetual_listings {
            if !self.has_catalog_entries {
                return (
                    WidgetStatusState::Waiting(market_unloaded_notice(lang)),
                    false,
                );
            }
            return (WidgetStatusState::Ready, true);
        }

        let mut failures: Vec<(VenueRoute, ForceOrderError)> = self
            .routes
            .iter()
            .filter_map(|(route, tracked)| match &tracked.status {
                RouteStatus::Failed(error) => Some((route.clone(), error.clone())),
                RouteStatus::Connecting | RouteStatus::Connected => None,
            })
            .collect();
        failures.sort_by(|a, b| a.0.cmp(&b.0));

        let any_connected = self
            .routes
            .values()
            .any(|tracked| matches!(tracked.status, RouteStatus::Connected));
        let any_connecting = self
            .routes
            .values()
            .any(|tracked| matches!(tracked.status, RouteStatus::Connecting));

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

    fn flush_render(&mut self, ctx: &mut WidgetContext<'_>, flash_top_side: Option<PositionSide>) {
        let (status, has_content) = self.compute_surface_status(&ctx.host.language);
        ctx.set_status(status, has_content);

        if !has_content {
            self.mounted_rows.clear();
            clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
            self.ui_dirty = false;
            return;
        }

        let viewport_h = self.measured_viewport_height(ctx);
        self.viewport_height = viewport_h;
        let offset = ctx.host.current_time_zone(ctx.reactive);
        self.last_time_zone = offset;

        let mut render_ctx = BodyRenderContext {
            store: &self.store,
            scroll_y: &mut self.scroll_y,
            viewport_height: px(viewport_h),
            selected_row_id: self.selected_row_id,
            hovered_row_id: self.hovered_row_id,
            flash_top_side,
            time_zone: offset,
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        self.mounted_rows = render_body(&mut ctx.ui, self.body_slot, &mut render_ctx);
        self.ui_dirty = false;
    }

    fn drain_stream_events(&mut self) -> Option<PositionSide> {
        let service = self.service.as_mut()?;
        let mut flash_top: Option<PositionSide> = None;
        for event in service.drain_events() {
            match event {
                ForceOrderStreamEvent::RouteConnected { route, generation } => {
                    if let Some(tracked) = self.routes.get_mut(&route)
                        && tracked.generation == generation
                    {
                        tracked.status = RouteStatus::Connected;
                        self.ui_dirty = true;
                    }
                }
                ForceOrderStreamEvent::Order {
                    route,
                    generation,
                    entry,
                } => {
                    if let Some(tracked) = self.routes.get_mut(&route)
                        && tracked.generation == generation
                    {
                        tracked.status = RouteStatus::Connected;
                        match self.store.insert(*entry) {
                            ForceOrderInsertOutcome::InsertedTop(side) => {
                                flash_top = Some(side);
                                self.ui_dirty = true;
                            }
                            ForceOrderInsertOutcome::Inserted => {
                                self.ui_dirty = true;
                            }
                            ForceOrderInsertOutcome::DroppedOlder => {}
                        }
                    }
                }
                ForceOrderStreamEvent::RouteFailed {
                    route,
                    generation,
                    error,
                } => {
                    if let Some(tracked) = self.routes.get_mut(&route)
                        && tracked.generation == generation
                    {
                        tracked.status = RouteStatus::Failed(error);
                        self.ui_dirty = true;
                    }
                }
            }
        }
        flash_top
    }
}

impl Widget for ForceOrderWidget {
    type Config = ForceOrderConfig;
    type Warm = ForceOrderWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.force_order"),
        "widget.names.force_order",
        WidgetCategory::Market,
        IconName::Flame,
        ForceOrderConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.force_order")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(320.0, 180.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let (store, scroll_y, selected_row_id) = match init.warm {
            Some(warm) => (warm.store, warm.scroll_y, warm.selected_row_id),
            None => (ForceOrderStore::default(), 0.0, None),
        };

        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market = ctx.host.service::<dyn MarketDataSource>();
        let service = market.as_ref().map(|source| {
            ForceOrderStreamService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )
        });

        let mut widget = Self {
            body_slot: init.body_slot,
            catalog,
            market,
            service,
            routes: AHashMap::with_capacity(4),
            has_loaded_routes: false,
            has_catalog_entries: false,
            has_perpetual_listings: false,
            store,
            scroll_y,
            viewport_height: DEFAULT_VIEWPORT_HEIGHT_PX,
            selected_row_id,
            hovered_row_id: None,
            mounted_rows: Vec::new(),
            actions: Rc::new(RefCell::new(Vec::new())),
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            ui_dirty: true,
        };

        widget.reconcile_catalog(ctx);
        widget.flush_render(ctx, None);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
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

        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            if !self.store.is_empty() {
                self.ui_dirty = true;
            }
        }

        let measured_viewport = self.measured_viewport_height(ctx);
        if (measured_viewport - self.viewport_height).abs() > 1.0 && !self.mounted_rows.is_empty() {
            self.viewport_height = measured_viewport;
            self.ui_dirty = true;
        }

        let flash_top_side = self.drain_stream_events();

        let mut scroll_delta = 0.0_f32;
        let mut visual_dirty = false;
        loop {
            let pending = std::mem::take(&mut *self.actions.borrow_mut());
            if pending.is_empty() {
                break;
            }
            for action in pending {
                match action {
                    UiAction::ScrollDelta(delta) => {
                        scroll_delta += delta;
                    }
                    UiAction::HoverRow(id) => {
                        if self.hovered_row_id != Some(id) {
                            self.hovered_row_id = Some(id);
                            visual_dirty = true;
                        }
                    }
                    UiAction::LeaveRow(id) => {
                        if self.hovered_row_id == Some(id) {
                            self.hovered_row_id = None;
                            visual_dirty = true;
                        }
                    }
                    UiAction::ToggleSelectRow(id) => {
                        self.selected_row_id = if self.selected_row_id == Some(id) {
                            None
                        } else {
                            Some(id)
                        };
                        visual_dirty = true;
                    }
                }
            }
        }

        if scroll_delta.abs() > 1e-3 && !self.store.is_empty() {
            let prev_scroll = self.scroll_y;
            let row_h = ctx.ui.theme.density.row_height;
            let viewport_h = self.measured_viewport_height(ctx);
            self.viewport_height = viewport_h;
            let mut model = DataGridModel::uniform(self.store.len(), row_h, px(viewport_h));
            model.scroll_to(px(self.scroll_y + scroll_delta));
            self.scroll_y = model.scroll_y.value();
            if (self.scroll_y - prev_scroll).abs() > 1e-3 {
                self.ui_dirty = true;
            }
        }

        if self.ui_dirty {
            self.flush_render(ctx, flash_top_side);
        } else if visual_dirty && !self.mounted_rows.is_empty() {
            apply_row_visual_states(
                &mut ctx.ui,
                &self.mounted_rows,
                self.selected_row_id,
                self.hovered_row_id,
            );
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_catalog(ctx);
        let Some(catalog) = self.catalog.clone() else {
            self.flush_render(ctx, None);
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
            let listings = collect_perpetual_listings(&snapshot, &route);
            if listings.is_empty() {
                continue;
            }
            if let Some(tracked) = self.routes.get_mut(&route) {
                let mut keys: Vec<ListingKey> = listings.keys().cloned().collect();
                keys.sort();
                tracked.listing_keys = keys;
                tracked.generation = tracked.generation.wrapping_add(1).max(1);
                tracked.status = RouteStatus::Connecting;
                if let Some(service) = &self.service {
                    service.start_route(route, tracked.generation, Arc::new(listings));
                }
            }
        }

        self.flush_render(ctx, None);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.flush_render(ctx, None);
    }

    fn config(&self) -> Self::Config {
        ForceOrderConfig
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        if self.store.is_empty() {
            return None;
        }
        Some(ForceOrderWarm {
            store: self.store.clone(),
            scroll_y: self.scroll_y,
            selected_row_id: self.selected_row_id,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.mounted_rows.clear();
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
