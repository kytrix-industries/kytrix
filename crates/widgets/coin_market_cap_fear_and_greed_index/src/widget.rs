use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

use app_config::widget::WidgetConfig;
use i18n::language::codes::LanguageCode;
use kytrix_service_provider::service::connector::KytrixServiceConnector;
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::tree::NodeId;
use ui_kit::kit::IconName;
use widget::prelude::*;

use crate::{
    config::CoinMarketCapFearAndGreedIndexConfig,
    model::{
        FearAndGreedError, FearAndGreedSnapshot, FearAndGreedWarm, SentimentLevel,
        logged_out_notice,
    },
    service::{FearAndGreedPollService, FearAndGreedStreamEvent},
    ui::{
        BodyRenderArgs, InfoExpansion, UiAction, UiActionQueue, clear_children_and_layout_cache,
        render_body, render_toolbar,
    },
};

pub struct CoinMarketCapFearAndGreedIndexWidget {
    body_slot: NodeId,
    toolbar_slot: NodeId,
    connector: Option<Arc<KytrixServiceConnector>>,
    service: Option<FearAndGreedPollService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: LanguageCode,
    last_time_zone: UtcOffset,
    snapshot: Option<Arc<FearAndGreedSnapshot>>,
    pending_animate_from: Option<SentimentLevel>,
    info: InfoExpansion,
    error: Option<FearAndGreedError>,
    in_flight: bool,
    next_refresh_at: Option<Instant>,
    toolbar_dirty: bool,
    body_dirty: bool,
    status_dirty: bool,
}

impl CoinMarketCapFearAndGreedIndexWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.connector.is_none() {
            self.connector = ctx.host.service::<KytrixServiceConnector>();
        }
        if self.service.is_none()
            && let Some(connector) = &self.connector
        {
            self.service = Some(FearAndGreedPollService::new(
                Arc::clone(connector),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn refresh_disabled(&self) -> bool {
        self.account_id.is_none() || self.in_flight || self.error.is_some()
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
        if self.in_flight {
            let has_content = self.snapshot.is_some();
            let state = if has_content {
                WidgetStatusState::Loading
            } else {
                WidgetStatusState::Connecting
            };
            return (state, has_content);
        }
        if self.snapshot.is_some() {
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
            self.snapshot = None;
            self.in_flight = false;
            self.next_refresh_at = None;
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            self.in_flight = false;
            self.next_refresh_at = None;
            self.error = Some(FearAndGreedError::Unavailable);
            self.toolbar_dirty = true;
            self.body_dirty = true;
            self.status_dirty = true;
            return;
        }

        let live_deadline = initial_deadline.filter(|&d| d > Instant::now());
        if let Some(deadline) = live_deadline {
            self.in_flight = false;
            self.next_refresh_at = Some(deadline);
        } else {
            self.in_flight = true;
            self.next_refresh_at = None;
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
            self.error = Some(FearAndGreedError::Unavailable);
            self.in_flight = false;
            self.next_refresh_at = None;
            self.toolbar_dirty = true;
            self.status_dirty = true;
            return;
        }
        self.error = None;
        self.in_flight = true;
        self.next_refresh_at = None;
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
                FearAndGreedStreamEvent::Fetching => {
                    self.in_flight = true;
                    self.error = None;
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                FearAndGreedStreamEvent::Loaded {
                    snapshot,
                    next_refresh_at,
                } => {
                    let previous_level = self
                        .snapshot
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(FearAndGreedSnapshot::current_level);
                    let changed = self.snapshot.as_deref() != Some(snapshot.as_ref());
                    self.snapshot = Some(snapshot);
                    self.error = None;
                    self.in_flight = false;
                    self.next_refresh_at = Some(next_refresh_at);
                    if changed {
                        self.pending_animate_from = previous_level;
                        self.body_dirty = true;
                    }
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                FearAndGreedStreamEvent::Failed { error } => {
                    if error.is_entitlement_required() && self.snapshot.take().is_some() {
                        self.body_dirty = true;
                    }
                    self.error = Some(error);
                    self.in_flight = false;
                    self.next_refresh_at = None;
                    self.toolbar_dirty = true;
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
        if self.toolbar_dirty {
            render_toolbar(
                &mut ctx.ui,
                self.toolbar_slot,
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

impl Widget for CoinMarketCapFearAndGreedIndexWidget {
    type Config = CoinMarketCapFearAndGreedIndexConfig;
    type Warm = FearAndGreedWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.coin_market_cap_fear_and_greed_index"),
        "widget.names.coin_market_cap_fear_and_greed_index",
        WidgetCategory::Market,
        IconName::Compass,
        CoinMarketCapFearAndGreedIndexConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.coin_market_cap_fear_and_greed_index")
    .with_min_size(220.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let warm_snapshot = matching_warm.as_ref().map(|w| Arc::clone(&w.snapshot));
        let warm_deadline = matching_warm.and_then(|w| w.next_refresh_at);

        let mut widget = Self {
            body_slot: init.body_slot,
            toolbar_slot: init.toolbar_slot,
            connector: None,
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
            in_flight: false,
            next_refresh_at: None,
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
                self.snapshot = None;
                self.start_for_current_account(ctx, None);
            }
        }

        if self.connector.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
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

        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                UiAction::Refresh => self.trigger_manual_refresh(ctx),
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
        CoinMarketCapFearAndGreedIndexConfig
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let snapshot = self.snapshot.as_ref().filter(|s| !s.is_empty())?;
        Some(FearAndGreedWarm {
            account_id,
            snapshot: Arc::clone(snapshot),
            next_refresh_at: self.next_refresh_at,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        clear_children_and_layout_cache(&mut ctx.ui, self.toolbar_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
