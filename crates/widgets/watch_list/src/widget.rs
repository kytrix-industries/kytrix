use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::{AHashMap, AHashSet};
use app_config::widget::WidgetConfig;
use market_participants_connector::{
    catalog::generation::CatalogGenerationId, connector::MarketParticipantsConnector,
};
use market_participants_model::{
    listing::route::VenueListingKey, market::selection::InstrumentSelection, routing::CapabilityId,
};
use smol_str::SmolStr;
use ui_core::tree::NodeId;
use ui_kit::prelude::*;
use widget::prelude::*;

use crate::{
    config::{MAX_WATCH_LIST_ENTRIES, WatchListConfig},
    model::{
        EntryState, PriceDirection, TickerApplyOutcome, WatchListError, WatchListWarm,
        has_any_loaded_ticker_route, is_route_loaded, resolve_entry_metadata,
        unloaded_route_notice,
    },
    service::{WatchListStreamEvent, WatchListStreamService},
    table::{
        BodyRenderContext, TableScrollOffsets, UiAction, UiActionQueue,
        clear_children_and_layout_cache, clear_subtree_layout_cache, render_body,
    },
};

pub struct WatchListWidget {
    body_slot: NodeId,
    toolbar_slot: NodeId,
    entries: Vec<EntryState>,
    highlighted: Option<VenueListingKey>,
    feedback_banner: Option<SmolStr>,
    scroll: TableScrollOffsets,
    connector: Option<Arc<MarketParticipantsConnector>>,
    service: Option<WatchListStreamService>,
    actions: UiActionQueue,
    active_picker: Option<PickerHandle>,
    last_host_catalog_gen: u64,
    last_connector_catalog_gen: Option<CatalogGenerationId>,
    pending_flashes: AHashMap<VenueListingKey, PriceDirection>,
    pending_config_dirty: bool,
    ui_dirty: bool,
}

impl WatchListWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) {
        if self.connector.is_none() {
            self.connector = ctx.host.service::<MarketParticipantsConnector>();
        }
        if self.service.is_none()
            && let Some(connector) = &self.connector
        {
            self.service = Some(WatchListStreamService::new(
                Arc::clone(connector),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn mount_toolbar(&self, ctx: &mut WidgetContext<'_>) {
        clear_children_and_layout_cache(&mut ctx.ui, self.toolbar_slot);
        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        IconButton::new(IconName::Plus, ctx.text("widget.watch_list.add"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx.ui, self.toolbar_slot, move || {
                actions.borrow_mut().push(UiAction::OpenPicker);
                dispatcher.wake();
            });
        clear_subtree_layout_cache(&mut ctx.ui, self.toolbar_slot);
    }

    fn reconcile_catalog(&mut self, ctx: &mut WidgetContext<'_>, mark_dirty_now: bool) {
        self.ensure_service(ctx);
        let connector = self.connector.clone();
        let Some(connector) = connector else {
            for entry in &mut self.entries {
                resolve_entry_metadata(entry, None, ctx.host);
                entry.stream_running = false;
            }
            self.ui_dirty = true;
            return;
        };

        let mut pruned_keys: Vec<VenueListingKey> = Vec::new();
        self.entries.retain(|entry| {
            if !is_route_loaded(&connector, &entry.key.route) {
                return true;
            }
            let keep = connector
                .catalog()
                .cached_listing(&entry.key)
                .is_some_and(|listing| !listing.snapshot.status.is_terminal());
            if !keep {
                pruned_keys.push(entry.key.clone());
            }
            keep
        });

        if !pruned_keys.is_empty() {
            for key in &pruned_keys {
                if let Some(service) = &self.service {
                    service.stop(key);
                }
                if self.highlighted.as_ref() == Some(key) {
                    self.highlighted = None;
                }
            }
            if mark_dirty_now {
                ctx.mark_config_dirty();
            } else {
                self.pending_config_dirty = true;
            }
            self.ui_dirty = true;
        }

        for entry in &mut self.entries {
            let was_loaded = entry.route_loaded;
            resolve_entry_metadata(entry, Some(&connector), ctx.host);
            if entry.route_loaded && !entry.stream_running {
                entry.stream_generation = entry.stream_generation.wrapping_add(1).max(1);
                entry.stream_running = true;
                entry.error = None;
                if let Some(service) = &self.service {
                    service.start(entry.key.clone(), entry.stream_generation);
                }
                self.ui_dirty = true;
            } else if !entry.route_loaded && entry.stream_running {
                if let Some(service) = &self.service {
                    service.stop(&entry.key);
                }
                entry.stream_running = false;
                self.ui_dirty = true;
            } else if was_loaded != entry.route_loaded {
                self.ui_dirty = true;
            }
        }

        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_connector_catalog_gen = Some(connector.catalog().generation_id());
        self.ui_dirty = true;
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        let Some(connector) = &self.connector else {
            ctx.set_status(
                WidgetStatusState::Waiting(
                    NoticeSpec::new(LocalizedText::key("instrument_selector.market_not_loaded"))
                        .with_icon(Some(IconName::Info)),
                ),
                false,
            );
            return;
        };

        let ready = if self.entries.is_empty() {
            has_any_loaded_ticker_route(connector)
        } else {
            self.entries.iter().any(|entry| entry.route_loaded)
        };

        if ready {
            ctx.set_status(WidgetStatusState::Ready, true);
        } else {
            let notice = match self.entries.first() {
                Some(entry) => LocalizedText::literal(unloaded_route_notice(
                    &entry.key.route,
                    &ctx.host.language,
                )),
                None => LocalizedText::key("instrument_selector.market_not_loaded"),
            };
            ctx.set_status(
                WidgetStatusState::Waiting(NoticeSpec::new(notice).with_icon(Some(IconName::Info))),
                false,
            );
        }
    }

    fn flush_render(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_surface_status(ctx);
        let mut render_ctx = BodyRenderContext {
            entries: &self.entries,
            highlighted: self.highlighted.as_ref(),
            feedback_banner: self.feedback_banner.as_ref(),
            scroll: &mut self.scroll,
            pending_flashes: &self.pending_flashes,
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        render_body(&mut ctx.ui, self.body_slot, &mut render_ctx);
        self.pending_flashes.clear();
        self.ui_dirty = false;
    }

    fn handle_open_picker(&mut self, ctx: &mut WidgetContext<'_>) {
        let request = InstrumentPickerRequest {
            pane_id: ctx.pane_id.clone(),
            tab_id: None,
            current: self
                .highlighted
                .clone()
                .map(|listing| InstrumentSelection { listing }),
            capability: InstrumentCapabilitySpec::new(CapabilityId::Tickers),
            purpose: InstrumentPickerPurpose::AddTab,
        };
        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        let handle = ctx.host.open_instrument_picker(
            request,
            Box::new(move |selection| {
                actions.borrow_mut().push(UiAction::AddPicked(selection));
                dispatcher.wake();
            }),
        );
        self.active_picker = Some(handle);
    }

    fn handle_add_picked(&mut self, selection: InstrumentSelection, ctx: &mut WidgetContext<'_>) {
        let key = selection.listing;
        if self.entries.iter().any(|entry| entry.key == key) {
            self.feedback_banner =
                Some(WatchListError::DuplicateEntry.localize(&ctx.host.language));
            self.ui_dirty = true;
            return;
        }
        if self.entries.len() >= MAX_WATCH_LIST_ENTRIES {
            self.feedback_banner = Some(
                WatchListError::CapacityExceeded {
                    maximum: MAX_WATCH_LIST_ENTRIES,
                }
                .localize(&ctx.host.language),
            );
            self.ui_dirty = true;
            return;
        }

        self.ensure_service(ctx);
        self.feedback_banner = None;
        let mut entry = EntryState::new(key.clone(), None, ctx.host);
        resolve_entry_metadata(&mut entry, self.connector.as_deref(), ctx.host);
        if entry.route_loaded {
            entry.stream_generation = 1;
            entry.stream_running = true;
            if let Some(service) = &self.service {
                service.start(key, entry.stream_generation);
            }
        }
        self.entries.push(entry);
        ctx.mark_config_dirty();
        self.ui_dirty = true;
    }

    fn handle_select_row(&mut self, key: VenueListingKey, ctx: &mut WidgetContext<'_>) {
        if !self
            .entries
            .iter()
            .any(|entry| entry.key == key && entry.route_loaded)
        {
            return;
        }
        self.feedback_banner = None;
        self.highlighted = Some(key.clone());
        ctx.publish_follow(InstrumentSelection { listing: key });
        self.ui_dirty = true;
    }

    fn handle_retry_entry(&mut self, key: &VenueListingKey, ctx: &mut WidgetContext<'_>) {
        self.ensure_service(ctx);
        let Some(entry) = self.entries.iter_mut().find(|e| &e.key == key) else {
            return;
        };
        if !entry.route_loaded {
            return;
        }
        self.feedback_banner = None;
        entry.error = None;
        entry.last_monotonic_id = None;
        entry.stream_generation = entry.stream_generation.wrapping_add(1).max(1);
        entry.stream_running = true;
        if let Some(service) = &self.service {
            service.start(entry.key.clone(), entry.stream_generation);
        }
        self.ui_dirty = true;
    }

    fn handle_remove_entry(&mut self, key: &VenueListingKey, ctx: &mut WidgetContext<'_>) {
        let Some(pos) = self.entries.iter().position(|entry| &entry.key == key) else {
            return;
        };
        if let Some(service) = &self.service {
            service.stop(key);
        }
        self.entries.remove(pos);
        if self.highlighted.as_ref() == Some(key) {
            self.highlighted = None;
        }
        self.feedback_banner = None;
        ctx.mark_config_dirty();
        self.ui_dirty = true;
    }

    fn drain_stream_events(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        for event in service.drain_events() {
            match event {
                WatchListStreamEvent::Ticker {
                    key,
                    generation,
                    ticker,
                } => {
                    if let Some(entry) = self
                        .entries
                        .iter_mut()
                        .find(|e| e.key == key && e.stream_generation == generation)
                    {
                        match entry.apply_ticker(*ticker) {
                            TickerApplyOutcome::IgnoredOutOfOrder => {}
                            TickerApplyOutcome::Applied { tick_direction } => {
                                if let Some(dir) = tick_direction
                                    && !matches!(dir, PriceDirection::Flat)
                                {
                                    self.pending_flashes.insert(key, dir);
                                }
                                self.ui_dirty = true;
                            }
                        }
                    }
                }
                WatchListStreamEvent::Failed {
                    key,
                    generation,
                    error,
                } => {
                    if let Some(entry) = self
                        .entries
                        .iter_mut()
                        .find(|e| e.key == key && e.stream_generation == generation)
                    {
                        entry.error = Some(error);
                        entry.stream_running = false;
                        self.ui_dirty = true;
                    }
                }
            }
        }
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
    .with_instrument_role(InstrumentRole::PublishAndHighlight(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers),
    ))
    .with_min_size(320.0, 180.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut warm = init.warm.unwrap_or_default();
        let mut seen: AHashSet<VenueListingKey> =
            AHashSet::with_capacity(init.config.entries.len());
        let mut entries: Vec<EntryState> =
            Vec::with_capacity(init.config.entries.len().min(MAX_WATCH_LIST_ENTRIES));
        for key in init.config.entries {
            if entries.len() >= MAX_WATCH_LIST_ENTRIES {
                break;
            }
            if seen.insert(key.clone()) {
                let warm_ticker = warm.snapshots.remove(&key);
                entries.push(EntryState::new(key, warm_ticker, ctx.host));
            }
        }
        let highlighted = warm
            .highlighted
            .filter(|key| entries.iter().any(|entry| &entry.key == key));

        let connector = ctx.host.service::<MarketParticipantsConnector>();
        let service = connector.as_ref().map(|conn| {
            WatchListStreamService::new(
                Arc::clone(conn),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )
        });

        let mut widget = Self {
            body_slot: init.body_slot,
            toolbar_slot: init.toolbar_slot,
            entries,
            highlighted,
            feedback_banner: None,
            scroll: TableScrollOffsets::default(),
            connector,
            service,
            actions: Rc::new(RefCell::new(Vec::new())),
            active_picker: None,
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_connector_catalog_gen: None,
            pending_flashes: AHashMap::new(),
            pending_config_dirty: false,
            ui_dirty: true,
        };

        widget.mount_toolbar(ctx);
        widget.reconcile_catalog(ctx, false);
        widget.flush_render(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        if self.connector.is_none() {
            self.ensure_service(ctx);
            if self.connector.is_some() {
                self.reconcile_catalog(ctx, true);
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let connector_gen = self.connector.as_ref().map(|c| c.catalog().generation_id());
        if host_gen != self.last_host_catalog_gen
            || connector_gen != self.last_connector_catalog_gen
        {
            self.reconcile_catalog(ctx, true);
        }

        self.drain_stream_events();

        loop {
            let pending: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
            if pending.is_empty() {
                break;
            }
            for action in pending {
                match action {
                    UiAction::OpenPicker => self.handle_open_picker(ctx),
                    UiAction::AddPicked(selection) => self.handle_add_picked(selection, ctx),
                    UiAction::DismissBanner => {
                        if self.feedback_banner.take().is_some() {
                            self.ui_dirty = true;
                        }
                    }
                    UiAction::SelectRow(key) => self.handle_select_row(key, ctx),
                    UiAction::RetryEntry(key) => self.handle_retry_entry(&key, ctx),
                    UiAction::RemoveEntry(key) => self.handle_remove_entry(&key, ctx),
                    UiAction::ScrollTable { kind, delta_y } => {
                        let next = (self.scroll.get(kind) - delta_y).max(0.0);
                        self.scroll.set(kind, next);
                        self.ui_dirty = true;
                    }
                }
            }
        }

        if self.ui_dirty {
            self.flush_render(ctx);
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_catalog(ctx, true);
        let errored_keys: Vec<VenueListingKey> = self
            .entries
            .iter()
            .filter(|e| e.route_loaded && e.error.is_some())
            .map(|e| e.key.clone())
            .collect();
        for key in errored_keys {
            self.handle_retry_entry(&key, ctx);
        }
        self.flush_render(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let connector = self.connector.clone();
        for entry in &mut self.entries {
            resolve_entry_metadata(entry, connector.as_deref(), ctx.host);
        }
        self.mount_toolbar(ctx);
        self.flush_render(ctx);
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        if self
            .entries
            .iter()
            .any(|entry| entry.key == selection.listing)
        {
            self.highlighted = Some(selection.listing.clone());
            self.flush_render(ctx);
            FollowOutcome::Highlighted
        } else {
            FollowOutcome::Ignored
        }
    }

    fn config(&self) -> Self::Config {
        WatchListConfig {
            entries: self.entries.iter().map(|entry| entry.key.clone()).collect(),
        }
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        let mut snapshots = AHashMap::with_capacity(self.entries.len());
        for entry in &self.entries {
            if let Some(ticker) = &entry.last_ticker {
                snapshots.insert(entry.key.clone(), ticker.clone());
            }
        }
        if snapshots.is_empty() && self.highlighted.is_none() {
            return None;
        }
        Some(WatchListWarm {
            snapshots,
            highlighted: self.highlighted.clone(),
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.active_picker.take();
        clear_children_and_layout_cache(&mut ctx.ui, self.toolbar_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
