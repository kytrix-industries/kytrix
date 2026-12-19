use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{controls::virtual_list::VirtualListHandle, kit::icon::IconName, tree::NodeId};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    config::NewsConfig,
    model::{NewsError, NewsFeed, NewsSnapshot, NewsWarm, sign_in_notice},
    service::{NewsStreamEvent, NewsStreamService},
    sound::{DefaultNewsSoundPlayer, NewsSoundPlayer, NewsSoundPlayerHandle, SoundThrottle},
    ui::{
        BodyRenderInput, UiAction, UiActionQueue, clear_children_and_layout_cache, render_body,
        render_toolbar,
    },
};

pub struct NewsWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    config: NewsConfig,
    source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<NewsStreamService>,
    sound_handle: Option<Arc<NewsSoundPlayerHandle>>,
    default_sound: DefaultNewsSoundPlayer,
    throttle: SoundThrottle,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_viewport: [f32; 2],
    feed: NewsFeed,
    has_initial_snapshot: bool,
    subscribed: bool,
    news_entitled: Option<bool>,
    error: Option<NewsError>,
    scroll_y: f32,
    list_handle: Option<VirtualListHandle>,
    pending_flash_item_id: Option<u64>,
    status_dirty: bool,
    toolbar_dirty: bool,
    body_dirty: bool,
}

impl NewsWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(NewsStreamService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn play_notification_sound(&mut self, ctx: &WidgetContext<'_>) {
        if self.sound_handle.is_none() {
            self.sound_handle = ctx.host.service::<NewsSoundPlayerHandle>();
        }
        if let Some(handle) = &self.sound_handle {
            handle.play();
        } else {
            self.default_sound.play();
        }
    }

    fn clear_feed(&mut self) {
        self.feed.clear();
        self.has_initial_snapshot = false;
        self.scroll_y = 0.0;
        self.pending_flash_item_id = None;
        self.body_dirty = true;
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(sign_in_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = !self.feed.is_empty() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if !self.feed.is_empty() || self.subscribed {
            (WidgetStatusState::Ready, true)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>, keep_existing: bool) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.error = None;
        self.subscribed = false;

        if self.account_id.is_none() {
            self.news_entitled = None;
            self.clear_feed();
            self.status_dirty = true;
            self.toolbar_dirty = true;
            return;
        }

        if !keep_existing {
            self.clear_feed();
        }

        if !self.ensure_service(ctx) {
            self.error = Some(NewsError::Unavailable);
            self.status_dirty = true;
            self.toolbar_dirty = true;
            return;
        }

        let entitled = if let Some(service) = self.service.as_mut() {
            service.start_entitlements_watch();
            service.current_entitled()
        } else {
            None
        };
        self.news_entitled = entitled;
        if entitled == Some(false) {
            self.clear_feed();
            self.error = Some(NewsError::EntitlementRequired);
            self.status_dirty = true;
            self.toolbar_dirty = true;
            return;
        }

        let seed = if keep_existing {
            self.feed.items().to_vec()
        } else {
            Vec::new()
        };
        if let Some(service) = self.service.as_mut() {
            service.start(seed);
        }

        self.status_dirty = true;
        self.toolbar_dirty = true;
        self.body_dirty = true;
    }

    fn apply_snapshot(&mut self, snapshot: NewsSnapshot, ctx: &WidgetContext<'_>) {
        if snapshot.from_snapshot || !self.has_initial_snapshot {
            let _ = self.feed.replace_from_snapshot(&snapshot);
            if snapshot.from_snapshot || !self.feed.is_empty() {
                self.has_initial_snapshot = true;
            }
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        let lead_changed = self.feed.replace_from_snapshot(&snapshot);
        if lead_changed {
            if self.scroll_y <= 0.5 {
                self.scroll_y = 0.0;
            }
            self.pending_flash_item_id = self.feed.lead_id();
            if self.config.sound && self.throttle.allows(Instant::now()) {
                self.play_notification_sound(ctx);
            }
        }
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn drain_service_events(&mut self, ctx: &WidgetContext<'_>) {
        let (entitlements, events, latest_snapshot) = {
            let Some(service) = self.service.as_mut() else {
                return;
            };
            (
                service.drain_entitlements(),
                service.drain_events(),
                service.take_latest_snapshot(),
            )
        };

        for entitled in entitlements {
            self.news_entitled = Some(entitled);
            if !entitled {
                if let Some(service) = self.service.as_mut() {
                    service.stop_stream();
                }
                self.subscribed = false;
                self.clear_feed();
                self.error = Some(NewsError::EntitlementRequired);
                self.status_dirty = true;
                self.body_dirty = true;
            } else if matches!(self.error, Some(NewsError::EntitlementRequired)) {
                self.error = None;
                let seed = self.feed.items().to_vec();
                if let Some(service) = self.service.as_mut() {
                    service.start(seed);
                }
                self.status_dirty = true;
            }
        }

        for event in events {
            match event {
                NewsStreamEvent::Connecting => {
                    self.subscribed = false;
                    self.status_dirty = true;
                }
                NewsStreamEvent::Active => {
                    self.subscribed = true;
                    self.error = None;
                    self.status_dirty = true;
                    self.body_dirty = true;
                }
                NewsStreamEvent::Failed(error) => {
                    self.subscribed = false;
                    if error.is_entitlement_required() {
                        self.clear_feed();
                    }
                    self.error = Some(error);
                    self.status_dirty = true;
                    self.body_dirty = true;
                }
            }
        }

        if let Some(snapshot) = latest_snapshot
            && self
                .error
                .as_ref()
                .is_none_or(|err| !err.is_entitlement_required())
        {
            self.apply_snapshot(snapshot, ctx);
        }
    }

    fn sync_viewport(&mut self, ctx: &WidgetContext<'_>) {
        let measured = ctx
            .ui
            .window
            .node_geometry(self.body_slot)
            .map(|g| {
                [
                    g.world_rect.size.width.value(),
                    g.world_rect.size.height.value(),
                ]
            })
            .filter(|&[w, h]| w > 1.0 && h > 1.0)
            .unwrap_or([
                ctx.ui.window.viewport().width.value(),
                (ctx.ui.window.viewport().height.value() - 40.0).max(200.0),
            ]);
        if (measured[0] - self.last_viewport[0]).abs() > 0.5
            || (measured[1] - self.last_viewport[1]).abs() > 0.5
        {
            self.last_viewport = measured;
            self.body_dirty = true;
        }
    }

    fn handle_ui_action(&mut self, action: UiAction, ctx: &mut WidgetContext<'_>) {
        match action {
            UiAction::ToggleSound => {
                self.config.sound = !self.config.sound;
                ctx.mark_config_dirty();
                self.toolbar_dirty = true;
            }
            UiAction::ScrollFeed(delta_y) => {
                if !delta_y.is_finite() || delta_y == 0.0 {
                    return;
                }
                let next = (self.scroll_y + delta_y).max(0.0);
                if (next - self.scroll_y).abs() > 0.25 {
                    self.scroll_y = next;
                    self.body_dirty = true;
                }
            }
            UiAction::SetScrollY(next_y) => {
                if !next_y.is_finite() {
                    return;
                }
                let next = next_y.max(0.0);
                if (next - self.scroll_y).abs() > 0.25 {
                    self.scroll_y = next;
                    self.body_dirty = true;
                }
            }
            UiAction::OpenLink(url) => {
                ctx.host.open_url(url.as_str());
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
                self.header_slot,
                self.config.sound,
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
            self.toolbar_dirty = false;
        }

        if self.body_dirty {
            let time_zone = ctx.host.current_time_zone(ctx.reactive);
            let flash_item_id = self.pending_flash_item_id.take();
            let mut input = BodyRenderInput {
                items: self.feed.items(),
                time_zone,
                scroll_y: &mut self.scroll_y,
                fallback_height: self.last_viewport[1],
                flash_item_id,
                list_handle: &mut self.list_handle,
                actions: &self.actions,
                dispatcher: &ctx.host.dispatcher,
                lang: &ctx.host.language,
            };
            render_body(&mut ctx.ui, self.body_slot, &mut input);
            self.body_dirty = false;
        }
    }
}

impl Widget for NewsWidget {
    type Config = NewsConfig;
    type Warm = NewsWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.news"),
        "widget.names.news",
        WidgetCategory::Intelligence,
        IconName::Bell,
        NewsConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.news")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(260.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let sound_handle = ctx.host.service::<NewsSoundPlayerHandle>();
        let fallback_viewport = [
            ctx.ui.window.viewport().width.value().max(260.0),
            (ctx.ui.window.viewport().height.value() - 40.0).max(200.0),
        ];

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id) && !warm.items.is_empty());

        let (feed, scroll_y, restored) = if let Some(warm) = matching_warm {
            (
                NewsFeed::from_items(warm.items),
                warm.scroll_y.max(0.0),
                true,
            )
        } else {
            (NewsFeed::new(), 0.0, false)
        };

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            config: init.config,
            source: None,
            service: None,
            sound_handle,
            default_sound: DefaultNewsSoundPlayer::new(),
            throttle: SoundThrottle::new(),
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_viewport: fallback_viewport,
            feed,
            has_initial_snapshot: restored,
            subscribed: false,
            news_entitled: None,
            error: None,
            scroll_y,
            list_handle: None,
            pending_flash_item_id: None,
            status_dirty: true,
            toolbar_dirty: true,
            body_dirty: true,
        };

        widget.start_for_current_account(ctx, restored);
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
                self.start_for_current_account(ctx, false);
            }
        }

        if self.source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            let keep = !self.feed.is_empty();
            self.start_for_current_account(ctx, keep);
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_lang != self.last_language || current_tz != self.last_time_zone {
            if current_lang != self.last_language {
                self.list_handle = None;
            }
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.status_dirty = true;
            self.toolbar_dirty = true;
            self.body_dirty = true;
        }

        self.sync_viewport(ctx);
        self.drain_service_events(ctx);

        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            self.handle_ui_action(action, ctx);
        }

        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if matches!(self.error, Some(NewsError::EntitlementRequired)) {
            if let Some(source) = self
                .source
                .clone()
                .or_else(|| ctx.host.service::<dyn KytrixDataSource>())
            {
                ctx.host.open_url(source.account_portal_url());
            }
            return;
        }
        let keep_existing = !self.feed.is_empty();
        self.start_for_current_account(ctx, keep_existing);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let next_lang = ctx.host.language.current();
        if next_lang != self.last_language {
            self.list_handle = None;
        }
        self.last_language = next_lang;
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        if let Some(handle) = &self.list_handle {
            handle.sync_theme(ctx.ui.window, &ctx.ui.theme);
        }
        self.status_dirty = true;
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if self.feed.is_empty() {
            return None;
        }
        Some(NewsWarm {
            account_id,
            items: self.feed.items().to_vec(),
            scroll_y: self.scroll_y,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.list_handle = None;
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
