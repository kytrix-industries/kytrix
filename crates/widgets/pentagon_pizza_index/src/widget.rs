use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{kit::icon::IconName, tree::NodeId};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    config::PentagonPizzaIndexConfig,
    model::{
        DefconLevel, PentagonPizzaError, PentagonPizzaReading, PentagonPizzaWarm, format_countdown,
        logged_out_notice,
    },
    service::{PizzaPollService, PizzaStreamEvent},
    ui::{
        ToolbarHandles, UiAction, UiActionQueue, clear_children_and_layout_cache, render_body,
        render_toolbar, update_countdown_in_place,
    },
};

pub struct PentagonPizzaIndexWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    data_source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<PizzaPollService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    reading: Option<PentagonPizzaReading>,
    pending_animate_from: Option<DefconLevel>,
    error: Option<PentagonPizzaError>,
    in_flight: bool,
    next_refresh_at: Option<Instant>,
    countdown_label: Option<SmolStr>,
    toolbar_handles: ToolbarHandles,
    toolbar_dirty: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl PentagonPizzaIndexWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.data_source.is_none() {
            self.data_source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(data_source) = &self.data_source
        {
            self.service = Some(PizzaPollService::new(
                Arc::clone(data_source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn refresh_disabled(&self) -> bool {
        self.account_id.is_none() || self.in_flight || self.error.is_some()
    }

    fn displayed_countdown(&self) -> Option<&SmolStr> {
        if self.account_id.is_none() || self.in_flight || self.error.is_some() {
            return None;
        }
        self.countdown_label.as_ref()
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = self.reading.is_some() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.in_flight {
            let state = if self.reading.is_some() {
                WidgetStatusState::Loading
            } else {
                WidgetStatusState::Connecting
            };
            return (state, self.reading.is_some());
        }
        if self.reading.is_some() {
            (WidgetStatusState::Ready, true)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    fn start_for_current_account(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        initial_deadline: Option<Instant>,
    ) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.error = None;

        if self.account_id.is_none() {
            self.reading = None;
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_label = None;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_label = None;
            self.error = Some(PentagonPizzaError::Unavailable);
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        let live_deadline = initial_deadline.filter(|&d| d > Instant::now());
        if let Some(deadline) = live_deadline {
            self.in_flight = false;
            self.next_refresh_at = Some(deadline);
            let rem_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64;
            self.countdown_label = Some(format_countdown(rem_ms.div_ceil(1000)));
        } else {
            self.in_flight = true;
            self.next_refresh_at = None;
            self.countdown_label = None;
        }

        if let Some(service) = self.service.as_mut() {
            service.start(live_deadline);
        }

        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn trigger_manual_refresh(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.refresh_disabled() {
            return;
        }
        self.trigger_fetch(ctx);
    }

    fn trigger_fetch(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() {
            return;
        }
        if !self.ensure_service(ctx) {
            self.error = Some(PentagonPizzaError::Unavailable);
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_label = None;
            self.toolbar_dirty = true;
            self.status_dirty = true;
            return;
        }
        self.error = None;
        self.in_flight = true;
        self.next_refresh_at = None;
        self.countdown_label = None;
        self.toolbar_dirty = true;
        self.status_dirty = true;

        if let Some(service) = self.service.as_mut() {
            if service.is_running() {
                if !service.request_refresh() {
                    service.start(None);
                }
            } else {
                service.start(None);
            }
        }
    }

    fn drain_service_events(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let events = service.drain_events();
        for event in events {
            match event {
                PizzaStreamEvent::Fetching => {
                    self.in_flight = true;
                    self.error = None;
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                PizzaStreamEvent::Loaded {
                    reading,
                    next_refresh_at,
                } => {
                    let previous_level = self.reading.map(|r| r.level);
                    let changed = self.reading != Some(reading);
                    self.reading = Some(reading);
                    self.error = None;
                    self.in_flight = false;
                    self.next_refresh_at = Some(next_refresh_at);
                    let rem_ms = next_refresh_at
                        .saturating_duration_since(Instant::now())
                        .as_millis() as u64;
                    self.countdown_label = Some(format_countdown(rem_ms.div_ceil(1000)));
                    if changed {
                        self.pending_animate_from = previous_level;
                        self.body_dirty = true;
                    }
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                PizzaStreamEvent::Failed { error } => {
                    if error.is_entitlement_required() && self.reading.take().is_some() {
                        self.body_dirty = true;
                    }
                    self.error = Some(error);
                    self.in_flight = false;
                    self.next_refresh_at = None;
                    self.countdown_label = None;
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
            }
        }
    }

    fn sync_countdown_tick(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(service) = self.service.as_ref() else {
            return;
        };
        let Some(secs) = service.take_countdown_secs() else {
            return;
        };
        if self.in_flight || self.error.is_some() || self.account_id.is_none() {
            return;
        }
        let next_label = format_countdown(secs);
        if self.countdown_label.as_ref() != Some(&next_label) {
            self.countdown_label = Some(next_label.clone());
            if !self.toolbar_dirty
                && !update_countdown_in_place(&mut ctx.ui, self.toolbar_handles, &next_label)
            {
                self.toolbar_dirty = true;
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
            self.toolbar_handles = render_toolbar(
                &mut ctx.ui,
                self.header_slot,
                self.displayed_countdown(),
                self.refresh_disabled(),
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
            self.toolbar_dirty = false;
        }
        if self.body_dirty {
            let time_zone = ctx.host.current_time_zone(ctx.reactive);
            let animate_from = self.pending_animate_from.take();
            render_body(
                &mut ctx.ui,
                self.body_slot,
                self.reading,
                animate_from,
                time_zone,
                &ctx.host.language,
            );
            self.body_dirty = false;
        }
    }
}

impl Widget for PentagonPizzaIndexWidget {
    type Config = PentagonPizzaIndexConfig;
    type Warm = PentagonPizzaWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.pentagon_pizza_index"),
        "widget.names.pentagon_pizza_index",
        WidgetCategory::Intelligence,
        IconName::Flame,
        PentagonPizzaIndexConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.pentagon_pizza_index")
    .with_min_size(240.0, 180.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let warm_reading = matching_warm.as_ref().map(|w| w.reading);
        let warm_deadline = matching_warm.and_then(|w| w.next_refresh_at);

        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            data_source: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            reading: warm_reading,
            pending_animate_from: None,
            error: None,
            in_flight: false,
            next_refresh_at: None,
            countdown_label: None,
            toolbar_handles: ToolbarHandles {
                countdown_pill: None,
                countdown_text: None,
            },
            toolbar_dirty: true,
            body_dirty: true,
            status_dirty: true,
        };

        widget.start_for_current_account(ctx, warm_deadline);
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
                self.reading = None;
                self.start_for_current_account(ctx, None);
            }
        }

        if self.data_source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx, None);
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_lang != self.last_language || current_tz != self.last_time_zone {
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
        }

        self.drain_service_events();
        self.sync_countdown_tick(ctx);

        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                UiAction::Refresh => self.trigger_manual_refresh(ctx),
            }
        }

        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.trigger_fetch(ctx);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.toolbar_dirty = true;
        self.body_dirty = true;
        self.status_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        PentagonPizzaIndexConfig
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let reading = self.reading?;
        Some(PentagonPizzaWarm {
            account_id,
            reading,
            next_refresh_at: self.next_refresh_at,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
