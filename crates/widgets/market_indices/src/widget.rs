use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use smol_str::SmolStr;
use ui::{kit::icon::IconName, tree::NodeId};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    header::{PaneHeaderSlots, mount_split_header},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    config::{MarketIndicesConfig, MarketIndicesDisplayMode},
    dialog::IndexSelector,
    model::{
        MarketIndexDirection, MarketIndexQuote, MarketIndexTopic, MarketIndicesCatalog,
        MarketIndicesError, MarketIndicesWarm, SelectedMarketIndex, empty_selection_notice,
        logged_out_notice, normalize_selection, reconcile_selection,
    },
    service::{CatalogStreamEvent, MarketIndicesService, QuoteStreamEvent},
    ui::{
        BodyHandle, BodyRenderState, UiAction, UiActionQueue, clear_children_and_layout_cache,
        render_body, render_toolbar,
    },
};

pub struct MarketIndicesWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    header_slots: PaneHeaderSlots,
    config: MarketIndicesConfig,
    source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<MarketIndicesService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_viewport_size: (u32, u32),
    catalog: Option<MarketIndicesCatalog>,
    catalog_error: Option<MarketIndicesError>,
    session_limit: Option<u32>,
    quotes: AHashMap<MarketIndexTopic, MarketIndexQuote>,
    pending_flashes: AHashMap<MarketIndexTopic, MarketIndexDirection>,
    stream_active: bool,
    error: Option<MarketIndicesError>,
    scroll_y: f32,
    body_handle: Option<BodyHandle>,
    selector: Option<IndexSelector>,
    toolbar_dirty: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl MarketIndicesWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(MarketIndicesService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn current_topics(&self) -> Arc<[MarketIndexTopic]> {
        let mut topics = Vec::with_capacity(self.config.selection().len());
        topics.extend(
            self.config
                .selection()
                .iter()
                .map(|selected| selected.topic.clone()),
        );
        topics.into()
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = !error.is_entitlement_required()
                && !self.config.selection().is_empty()
                && (self.stream_active || !self.quotes.is_empty());
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.config.selection().is_empty() {
            return (
                WidgetStatusState::Waiting(empty_selection_notice(lang)),
                false,
            );
        }
        if self.stream_active || !self.quotes.is_empty() {
            (WidgetStatusState::Ready, true)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    fn start_for_current_state(&mut self, ctx: &mut WidgetContext<'_>, preserve_quotes: bool) {
        if let Some(service) = self.service.as_mut() {
            service.stop_quotes();
            service.stop_catalog();
        }
        self.error = None;
        self.catalog_error = None;
        self.stream_active = false;
        self.pending_flashes.clear();
        if !preserve_quotes {
            self.quotes.clear();
        }

        if self.account_id.is_none() {
            if let Some(service) = self.service.as_mut() {
                service.stop_all();
            }
            self.quotes.clear();
            self.catalog = None;
            self.session_limit = None;
            if let Some(mut selector) = self.selector.take() {
                selector.close(&mut ctx.ui);
            }
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            if !self.config.selection().is_empty() {
                self.error = Some(MarketIndicesError::Unavailable);
            }
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if let Some(service) = self.service.as_mut() {
            service.start_session_watch();
            if let Some(limit) = service.current_session_limit() {
                self.session_limit = Some(limit);
            }
            if !self.config.selection().is_empty() || self.selector.is_some() {
                service.start_catalog();
            }
        }

        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn start_quote_stream_only(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop_quotes();
        }
        self.error = None;
        self.stream_active = false;
        self.pending_flashes.clear();

        if self.account_id.is_none() || self.config.selection().is_empty() {
            self.quotes.clear();
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            self.error = Some(MarketIndicesError::Unavailable);
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        let topics = self.current_topics();
        if let Some(service) = self.service.as_mut() {
            service.start_session_watch();
            service.start_quotes(topics);
        }
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn drain_service_updates(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(service) = self.service.as_mut() else {
            return;
        };

        let limits = service.drain_session_limits();
        let catalog_events = service.drain_catalog_events();
        let quote_events = service.drain_quote_events();
        let latest_quotes = service.take_latest_quotes();

        for limit in limits {
            if self.session_limit != limit {
                self.session_limit = limit;
                if let Some(selector) = self.selector.as_mut() {
                    selector.update_limit(limit);
                }
            }
        }

        for event in catalog_events {
            match event {
                CatalogStreamEvent::Connecting => {}
                CatalogStreamEvent::Active => {
                    self.catalog_error = None;
                }
                CatalogStreamEvent::Catalog { catalog, limit } => {
                    self.handle_catalog_update(catalog, limit, ctx);
                }
                CatalogStreamEvent::Failed(error) => {
                    self.handle_catalog_error(error);
                }
            }
        }

        for event in quote_events {
            match event {
                QuoteStreamEvent::Connecting => {
                    self.stream_active = false;
                    self.status_dirty = true;
                }
                QuoteStreamEvent::Active => {
                    self.stream_active = true;
                    self.error = None;
                    self.body_dirty = true;
                    self.status_dirty = true;
                }
                QuoteStreamEvent::Failed(error) => {
                    self.stream_active = false;
                    if error.is_entitlement_required() {
                        self.quotes.clear();
                        self.body_dirty = true;
                    }
                    self.error = Some(error);
                    self.status_dirty = true;
                }
            }
        }

        if !latest_quotes.is_empty() {
            let mut updated_any = false;
            for (topic, quote) in latest_quotes {
                if !self
                    .config
                    .selection()
                    .iter()
                    .any(|selected| selected.topic == topic)
                {
                    continue;
                }
                if let Some(previous) = self.quotes.get(&topic) {
                    if previous.timestamp > quote.timestamp || *previous == quote {
                        continue;
                    }
                    if quote.last_price != previous.last_price {
                        let direction = if quote.last_price > previous.last_price {
                            MarketIndexDirection::Up
                        } else {
                            MarketIndexDirection::Down
                        };
                        self.pending_flashes.insert(topic.clone(), direction);
                    }
                }
                self.quotes.insert(topic, quote);
                updated_any = true;
            }
            if updated_any {
                self.body_dirty = true;
                self.status_dirty = true;
            }
        }
    }

    fn handle_catalog_update(
        &mut self,
        catalog: MarketIndicesCatalog,
        limit: Option<u32>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if self.account_id.is_none() {
            return;
        }
        self.catalog_error = None;
        if limit.is_some() {
            self.session_limit = limit;
            if let Some(selector) = self.selector.as_mut() {
                selector.update_limit(limit);
            }
        }
        let catalog_changed = self.catalog.as_ref() != Some(&catalog);
        let (reconciled, selection_changed) =
            reconcile_selection(self.config.selection(), &catalog);
        self.catalog = Some(catalog.clone());

        if let Some(selector) = self.selector.as_mut()
            && (!selector.is_ready() || catalog_changed)
        {
            selector.accept_catalog(catalog, self.session_limit);
        }

        if selection_changed {
            self.config.set_selection(reconciled);
            self.quotes.retain(|topic, _| {
                self.config
                    .selection()
                    .iter()
                    .any(|selected| &selected.topic == topic)
            });
            ctx.mark_config_dirty();
            self.scroll_y = 0.0;
            self.body_dirty = true;
        } else if catalog_changed && !self.config.selection().is_empty() {
            self.body_dirty = true;
        }

        if self.config.selection().is_empty() {
            if let Some(service) = self.service.as_mut() {
                service.stop_quotes();
            }
            self.stream_active = false;
            self.error = None;
            self.status_dirty = true;
        } else {
            let quotes_running = self
                .service
                .as_mut()
                .is_some_and(MarketIndicesService::is_quotes_active);
            if selection_changed || !quotes_running {
                self.start_quote_stream_only(ctx);
            }
        }
    }

    fn handle_catalog_error(&mut self, error: MarketIndicesError) {
        self.catalog_error = Some(error.clone());
        if let Some(selector) = self.selector.as_mut() {
            selector.fail(error.clone());
        }
        if self.config.selection().is_empty() {
            return;
        }
        if error.is_entitlement_required() {
            self.quotes.clear();
            self.catalog = None;
            self.stream_active = false;
            self.body_dirty = true;
        }
        self.error = Some(error);
        self.status_dirty = true;
    }

    fn process_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                UiAction::OpenSelector => self.open_selector(ctx),
                UiAction::CloseSelector => self.close_selector(ctx),
                UiAction::ConfirmSelector => self.confirm_selector(ctx),
                UiAction::RetrySelectorManifest => self.retry_selector_manifest(ctx),
                UiAction::SelectCategory(category) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.select_category(category);
                    }
                }
                UiAction::FilterSelector(query) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.set_filter(query);
                    }
                }
                UiAction::ToggleIndex(topic) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.toggle_index(&topic);
                    }
                }
                UiAction::ScrollSelectorCategories(delta_y) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.scroll_categories(delta_y);
                    }
                }
                UiAction::SetSelectorCategoriesScrollY(next_y) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.set_category_scroll_y(next_y);
                    }
                }
                UiAction::ScrollSelectorList(delta_y) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.scroll_list(delta_y);
                    }
                }
                UiAction::SetSelectorListScrollY(next_y) => {
                    if let Some(selector) = self.selector.as_mut() {
                        selector.set_list_scroll_y(next_y);
                    }
                }
                UiAction::SetMode(mode) => self.set_mode(mode, ctx),
                UiAction::ScrollBody(delta_y) => {
                    if delta_y.is_finite() && delta_y != 0.0 {
                        let next = (self.scroll_y + delta_y).max(0.0);
                        if (next - self.scroll_y).abs() > 0.25 {
                            self.scroll_y = next;
                            self.body_dirty = true;
                        }
                    }
                }
                UiAction::SetBodyScrollY(next_y) => {
                    if next_y.is_finite() {
                        let next = next_y.max(0.0);
                        if (next - self.scroll_y).abs() > 0.25 {
                            self.scroll_y = next;
                            self.body_dirty = true;
                        }
                    }
                }
            }
        }
    }

    fn open_selector(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() || self.selector.is_some() {
            return;
        }
        let service_available = self.ensure_service(ctx);
        if let Some(service) = self.service.as_mut() {
            service.start_session_watch();
            if let Some(limit) = service.current_session_limit() {
                self.session_limit = Some(limit);
            }
        }
        let mut selector = IndexSelector::new(
            self.config.selection(),
            self.session_limit,
            service_available,
        );
        if service_available {
            let catalog_active = self
                .service
                .as_mut()
                .is_some_and(MarketIndicesService::is_catalog_active);
            if catalog_active
                && self.catalog_error.is_none()
                && let Some(catalog) = self.catalog.clone()
            {
                selector.accept_catalog(catalog, self.session_limit);
            } else {
                self.catalog_error = None;
                if let Some(service) = self.service.as_mut() {
                    service.start_catalog();
                }
            }
        }
        self.selector = Some(selector);
    }

    fn close_selector(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.config.selection().is_empty()
            && let Some(service) = self.service.as_mut()
        {
            service.stop_catalog();
        }
        if let Some(mut selector) = self.selector.take() {
            selector.close(&mut ctx.ui);
        }
    }

    fn confirm_selector(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(selection) = self
            .selector
            .as_ref()
            .and_then(IndexSelector::confirmed_selection)
        else {
            return;
        };
        self.close_selector(ctx);
        self.apply_selection(selection, ctx);
    }

    fn retry_selector_manifest(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.selector.is_none() {
            return;
        }
        if !self.ensure_service(ctx) {
            if let Some(selector) = self.selector.as_mut() {
                selector.fail(MarketIndicesError::Unavailable);
            }
            return;
        }
        self.catalog_error = None;
        if let Some(selector) = self.selector.as_mut() {
            selector.begin_reload();
        }
        if let Some(service) = self.service.as_mut() {
            service.start_session_watch();
            if let Some(limit) = service.current_session_limit() {
                self.session_limit = Some(limit);
            }
            service.start_catalog();
        }
    }

    fn apply_selection(&mut self, indices: Vec<SelectedMarketIndex>, ctx: &mut WidgetContext<'_>) {
        let normalized = match normalize_selection(&indices) {
            Ok(selection) => selection,
            Err(error) => {
                self.error = Some(MarketIndicesError::Data(error));
                self.status_dirty = true;
                return;
            }
        };
        if normalized == self.config.selection() {
            return;
        }
        self.config.set_selection(normalized);
        self.quotes.retain(|topic, _| {
            self.config
                .selection()
                .iter()
                .any(|selected| &selected.topic == topic)
        });
        self.scroll_y = 0.0;
        ctx.mark_config_dirty();
        if !self.config.selection().is_empty()
            && self.ensure_service(ctx)
            && let Some(service) = self.service.as_mut()
            && !service.is_catalog_active()
        {
            service.start_catalog();
        }
        self.start_quote_stream_only(ctx);
    }

    fn set_mode(&mut self, mode: MarketIndicesDisplayMode, ctx: &mut WidgetContext<'_>) {
        if self.config.mode() == mode {
            return;
        }
        self.config.set_mode(mode);
        self.scroll_y = 0.0;
        ctx.mark_config_dirty();
        self.toolbar_dirty = true;
        self.body_dirty = true;
    }

    fn sync_viewport_size(&mut self, ctx: &WidgetContext<'_>) {
        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let w = geom.world_rect.size.width.value().round().max(0.0) as u32;
            let h = geom.world_rect.size.height.value().round().max(0.0) as u32;
            if w > 0 && h > 0 && (w, h) != self.last_viewport_size {
                self.last_viewport_size = (w, h);
                self.body_dirty = true;
                if let Some(selector) = self.selector.as_mut() {
                    selector.mark_theme_or_locale_dirty();
                }
            }
        }
    }

    fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.status_dirty {
            let (status, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(status, has_content);
            self.status_dirty = false;
        }
        if self.toolbar_dirty {
            render_toolbar(
                &mut ctx.ui,
                self.header_slots,
                self.config.mode(),
                self.account_id.is_none(),
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
            self.toolbar_dirty = false;
        }
        if self.body_dirty {
            let mut body_state = BodyRenderState {
                selection: self.config.selection(),
                catalog: self.catalog.as_ref(),
                quotes: &self.quotes,
                mode: self.config.mode(),
                scroll_y: &mut self.scroll_y,
                pending_flashes: &self.pending_flashes,
                body_handle: &mut self.body_handle,
                actions: &self.actions,
                dispatcher: &ctx.host.dispatcher,
                lang: &ctx.host.language,
            };
            render_body(&mut ctx.ui, self.body_slot, &mut body_state);
            self.pending_flashes.clear();
            self.body_dirty = false;
        }
        if let Some(selector) = self.selector.as_mut() {
            selector.sync_ui(
                &mut ctx.ui,
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
        }
    }
}

impl Widget for MarketIndicesWidget {
    type Config = MarketIndicesConfig;
    type Warm = MarketIndicesWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.market_indices"),
        "widget.names.market_indices",
        WidgetCategory::Macro,
        IconName::Activity,
        MarketIndicesConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.market_indices")
    .with_min_size(260.0, 180.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));

        let mut catalog = None;
        let mut session_limit = None;
        let mut quotes = AHashMap::new();
        if let Some(warm) = matching_warm {
            catalog = warm.catalog;
            session_limit = warm.limit;
            for selected in init.config.selection() {
                if let Some(quote) = warm.quotes.get(&selected.topic) {
                    quotes.insert(selected.topic.clone(), *quote);
                }
            }
        }
        let has_warm_quotes = !quotes.is_empty();

        let header_slots = mount_split_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            header_slots,
            config: init.config,
            source: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_viewport_size: (0, 0),
            catalog,
            catalog_error: None,
            session_limit,
            quotes,
            pending_flashes: AHashMap::new(),
            stream_active: false,
            error: None,
            scroll_y: 0.0,
            body_handle: None,
            selector: None,
            toolbar_dirty: true,
            body_dirty: true,
            status_dirty: true,
        };

        widget.start_for_current_state(ctx, has_warm_quotes);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.start_for_current_state(ctx, false);
            }
        }

        if self.source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_state(ctx, false);
        }

        let current_lang = ctx.host.language.current();
        if current_lang != self.last_language {
            self.last_language = current_lang;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            if let Some(selector) = self.selector.as_mut() {
                selector.mark_theme_or_locale_dirty();
            }
        }

        self.sync_viewport_size(ctx);
        self.drain_service_updates(ctx);
        self.process_actions(ctx);
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_current_state(ctx, false);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        if self.config.mode() == MarketIndicesDisplayMode::Table {
            self.body_handle = None;
        }
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        if let Some(selector) = self.selector.as_mut() {
            selector.mark_theme_or_locale_dirty();
        }
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if self.catalog.is_none() && self.quotes.is_empty() {
            return None;
        }
        let selection_topics = self
            .config
            .selection()
            .iter()
            .map(|selected| selected.topic.clone())
            .collect();
        Some(MarketIndicesWarm {
            account_id,
            catalog: self.catalog.clone(),
            limit: self.session_limit,
            quotes: self.quotes.clone(),
            selection_topics,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(mut selector) = self.selector.take() {
            selector.close(&mut ctx.ui);
        }
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.body_handle = None;
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
