use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{kit::icon::IconName, tree::NodeId};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    config::FearAndGreedConfig,
    model::{
        FearAndGreedError, FearAndGreedSnapshot, FearAndGreedWarm, SentimentLevel,
        logged_out_notice,
    },
    service::{FearAndGreedStreamEvent, FearAndGreedStreamService},
    ui::{
        BodyRenderArgs, InfoExpansion, UiAction, UiActionQueue, clear_children_and_layout_cache,
        render_body,
    },
};

pub struct FearAndGreedWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    data_source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<FearAndGreedStreamService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    snapshot: Option<Arc<FearAndGreedSnapshot>>,
    pending_animate_from: Option<SentimentLevel>,
    info: InfoExpansion,
    error: Option<FearAndGreedError>,
    stream_connecting: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl FearAndGreedWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.data_source.is_none() {
            self.data_source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(data_source) = &self.data_source
        {
            self.service = Some(FearAndGreedStreamService::new(
                Arc::clone(data_source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn has_non_empty_snapshot(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| !s.is_empty())
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = self.has_non_empty_snapshot() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.snapshot.is_some() {
            return (WidgetStatusState::Ready, true);
        }
        if self.stream_connecting {
            (WidgetStatusState::Connecting, false)
        } else {
            (WidgetStatusState::Ready, true)
        }
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.error = None;

        if self.account_id.is_none() {
            self.snapshot = None;
            self.stream_connecting = false;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            self.stream_connecting = false;
            self.error = Some(FearAndGreedError::Unavailable);
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        self.stream_connecting = true;
        if let Some(service) = self.service.as_mut() {
            service.start();
        }

        self.body_dirty = true;
        self.status_dirty = true;
    }

    fn drain_service_events(&mut self) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let events = service.drain_events();
        for event in events {
            match event {
                FearAndGreedStreamEvent::Connecting => {
                    self.stream_connecting = true;
                    self.error = None;
                    self.status_dirty = true;
                }
                FearAndGreedStreamEvent::Active => {
                    self.stream_connecting = false;
                    self.error = None;
                    self.status_dirty = true;
                }
                FearAndGreedStreamEvent::Loaded(snapshot) => {
                    let previous_level = self
                        .snapshot
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(FearAndGreedSnapshot::current_level);
                    let changed = self.snapshot.as_deref() != Some(snapshot.as_ref());
                    self.snapshot = Some(snapshot);
                    self.error = None;
                    self.stream_connecting = false;
                    if changed {
                        self.pending_animate_from = previous_level;
                        self.body_dirty = true;
                    }
                    self.status_dirty = true;
                }
                FearAndGreedStreamEvent::Failed(error) => {
                    if error.is_entitlement_required() && self.snapshot.take().is_some() {
                        self.body_dirty = true;
                    }
                    self.error = Some(error);
                    self.stream_connecting = false;
                    self.status_dirty = true;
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
        if self.body_dirty {
            let time_zone = ctx.host.current_time_zone(ctx.reactive);
            let animate_from = self.pending_animate_from.take();
            render_body(
                &mut ctx.ui,
                self.body_slot,
                BodyRenderArgs {
                    snapshot: self.snapshot.as_deref(),
                    animate_from,
                    info: self.info,
                    time_zone,
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.body_dirty = false;
        }
    }
}

impl Widget for FearAndGreedWidget {
    type Config = FearAndGreedConfig;
    type Warm = FearAndGreedWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.fear_and_greed"),
        "widget.names.fear_and_greed",
        WidgetCategory::Macro,
        IconName::Compass,
        FearAndGreedConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.fear_and_greed")
    .with_min_size(220.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let warm_snapshot = matching_warm.map(|w| w.snapshot);

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            data_source: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            snapshot: warm_snapshot,
            pending_animate_from: None,
            info: InfoExpansion::default(),
            error: None,
            stream_connecting: false,
            body_dirty: true,
            status_dirty: true,
        };

        widget.start_for_current_account(ctx);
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
                self.snapshot = None;
                self.start_for_current_account(ctx);
            }
        }

        if self.data_source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx);
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_lang != self.last_language || current_tz != self.last_time_zone {
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.body_dirty = true;
            self.status_dirty = true;
        }

        self.drain_service_events();

        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                UiAction::ToggleHistoryInfo => {
                    self.info.history = !self.info.history;
                    self.body_dirty = true;
                }
                UiAction::ToggleYearlyInfo => {
                    self.info.yearly = !self.info.yearly;
                    self.body_dirty = true;
                }
            }
        }

        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_current_account(ctx);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.body_dirty = true;
        self.status_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        FearAndGreedConfig
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let snapshot = self.snapshot.as_ref().filter(|s| !s.is_empty())?;
        Some(FearAndGreedWarm {
            account_id,
            snapshot: Arc::clone(snapshot),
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
