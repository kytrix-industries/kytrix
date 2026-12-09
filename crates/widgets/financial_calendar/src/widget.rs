use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

use app_config::widget::WidgetConfig;
use i18n::language::codes::LanguageCode;
use kytrix_service_provider::service::connector::KytrixServiceConnector;
use smol_str::SmolStr;
use time::UtcOffset;
use ui_core::{
    math::{LogicalSize, px},
    tree::NodeId,
};
use ui_kit::{finance::DataGridModel, kit::IconName};
use widget::prelude::*;

use crate::{
    config::FinancialCalendarConfig,
    model::{
        CalendarSnapshot, CalendarTable, CalendarWarm, FinancialCalendarError, logged_out_notice,
    },
    service::{CalendarPollService, CalendarStreamEvent},
    ui::{
        BodySlots, FilterBarHandles, FilterBarRender, GridRender, OpenFilter, ToolbarHandles,
        UiAction, UiActionQueue, clear_children_and_layout_cache, close_popup, is_narrow_width,
        mount_body_slots, refresh_body_slot_theme, render_filter_bar, render_grid, render_toolbar,
        update_countdown_in_place,
    },
};

const DEFAULT_GRID_VIEWPORT_HEIGHT_PX: f32 = 420.0;
const GRID_HEADER_HEIGHT_PX: f32 = 25.0;

pub struct FinancialCalendarWidget {
    body_slot: NodeId,
    toolbar_slot: NodeId,
    body_slots: BodySlots,
    connector: Option<Arc<KytrixServiceConnector>>,
    service: Option<CalendarPollService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: LanguageCode,
    last_time_zone: UtcOffset,
    last_viewport: LogicalSize,
    last_narrow: bool,
    snapshot: Option<Arc<CalendarSnapshot>>,
    table: CalendarTable,
    scroll_y: f32,
    viewport_height: f32,
    open_select: Option<OpenFilter>,
    error: Option<FinancialCalendarError>,
    in_flight: bool,
    next_refresh_at: Option<Instant>,
    countdown_secs: Option<u64>,
    toolbar_handles: ToolbarHandles,
    filter_handles: FilterBarHandles,
    toolbar_dirty: bool,
    filter_dirty: bool,
    grid_dirty: bool,
    status_dirty: bool,
}

impl FinancialCalendarWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.connector.is_none() {
            self.connector = ctx.host.service::<KytrixServiceConnector>();
        }
        if self.service.is_none()
            && let Some(connector) = &self.connector
        {
            self.service = Some(CalendarPollService::new(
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

    fn displayed_countdown(&self) -> Option<u64> {
        if self.account_id.is_none() || self.in_flight || self.error.is_some() {
            return None;
        }
        self.countdown_secs
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = self.snapshot.is_some() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.in_flight {
            let state = if self.snapshot.is_some() {
                WidgetStatusState::Loading
            } else {
                WidgetStatusState::Connecting
            };
            return (state, self.snapshot.is_some());
        }
        if self.snapshot.is_some() {
            (WidgetStatusState::Ready, true)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    fn available_filter_width(&self, ctx: &WidgetContext<'_>) -> f32 {
        ctx.ui
            .window
            .tree
            .geometry(self.body_slots.filter_slot)
            .map(|g| g.world_rect.size.width.value())
            .filter(|&w| w > 1.0)
            .unwrap_or_else(|| ctx.ui.window.viewport.width.value())
    }

    fn measured_grid_viewport_height(&self, ctx: &WidgetContext<'_>) -> f32 {
        ctx.ui
            .window
            .tree
            .geometry(self.body_slots.grid_slot)
            .map(|g| (g.world_rect.size.height.value() - GRID_HEADER_HEIGHT_PX).max(40.0))
            .filter(|&h| h > 40.0)
            .unwrap_or_else(|| {
                let est = ctx.ui.window.viewport.height.value() - 91.0;
                if est > 40.0 {
                    est
                } else {
                    DEFAULT_GRID_VIEWPORT_HEIGHT_PX
                }
            })
    }

    fn clear_data(&mut self, ctx: &mut WidgetContext<'_>) {
        close_popup(&mut ctx.ui, &mut self.filter_handles.active_popup);
        self.open_select = None;
        self.snapshot = None;
        self.table.clear();
        self.scroll_y = 0.0;
        self.filter_dirty = true;
        self.grid_dirty = true;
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
            self.clear_data(ctx);
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_secs = None;
            self.toolbar_dirty = true;
            self.status_dirty = true;
            return;
        }

        if !self.ensure_service(ctx) {
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_secs = None;
            self.error = Some(FinancialCalendarError::Unavailable);
            self.toolbar_dirty = true;
            self.filter_dirty = true;
            self.grid_dirty = true;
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
            self.countdown_secs = Some(rem_ms.div_ceil(1000));
        } else {
            self.in_flight = true;
            self.next_refresh_at = None;
            self.countdown_secs = None;
        }

        if let Some(service) = self.service.as_mut() {
            service.start(live_deadline);
        }

        self.toolbar_dirty = true;
        self.filter_dirty = true;
        self.grid_dirty = true;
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
            self.error = Some(FinancialCalendarError::Unavailable);
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_secs = None;
            self.toolbar_dirty = true;
            self.status_dirty = true;
            return;
        }
        close_popup(&mut ctx.ui, &mut self.filter_handles.active_popup);
        self.open_select = None;
        self.error = None;
        self.in_flight = true;
        self.next_refresh_at = None;
        self.countdown_secs = None;
        self.toolbar_dirty = true;
        self.filter_dirty = true;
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

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let events = service.drain_events();
        let zone = ctx.host.current_time_zone(ctx.reactive);
        for event in events {
            match event {
                CalendarStreamEvent::Fetching => {
                    self.in_flight = true;
                    self.error = None;
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                CalendarStreamEvent::Loaded {
                    snapshot,
                    next_refresh_at,
                } => {
                    self.table.rebuild(Arc::clone(&snapshot), zone);
                    self.snapshot = Some(snapshot);
                    self.error = None;
                    self.in_flight = false;
                    self.next_refresh_at = Some(next_refresh_at);
                    let rem_ms = next_refresh_at
                        .saturating_duration_since(Instant::now())
                        .as_millis() as u64;
                    self.countdown_secs = Some(rem_ms.div_ceil(1000));
                    self.toolbar_dirty = true;
                    self.filter_dirty = true;
                    self.grid_dirty = true;
                    self.status_dirty = true;
                }
                CalendarStreamEvent::Failed { error } => {
                    if error.is_entitlement_required() {
                        self.clear_data(ctx);
                    }
                    self.error = Some(error);
                    self.in_flight = false;
                    self.next_refresh_at = None;
                    self.countdown_secs = None;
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
        if self.countdown_secs != Some(secs) {
            self.countdown_secs = Some(secs);
            if !self.toolbar_dirty
                && !update_countdown_in_place(&mut ctx.ui, self.toolbar_handles, secs)
            {
                self.toolbar_dirty = true;
            }
        }
    }

    fn reconcile_external_popup_dismiss(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some((node, pid)) = self.filter_handles.active_popup else {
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
            self.filter_handles.active_popup = None;
            self.open_select = None;
            crate::ui::clear_subtree_layout_cache(&mut ctx.ui, node);
            ctx.ui.window.remove_node(node);
            self.filter_dirty = true;
        }
    }

    fn apply_ui_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        if actions.is_empty() {
            return;
        }
        let zone = ctx.host.current_time_zone(ctx.reactive);
        let mut scroll_delta = 0.0_f32;
        for action in actions {
            match action {
                UiAction::Refresh => self.trigger_manual_refresh(ctx),
                UiAction::ToggleFilter(target) => {
                    self.open_select = if self.open_select == Some(target) {
                        None
                    } else {
                        Some(target)
                    };
                    self.filter_dirty = true;
                }
                UiAction::SelectImportance(idx) => {
                    let chosen = if idx == 0 {
                        None
                    } else {
                        self.table.available_importances().get(idx - 1).copied()
                    };
                    self.open_select = None;
                    self.table.select_importance(chosen, zone);
                    self.scroll_y = 0.0;
                    self.filter_dirty = true;
                    self.grid_dirty = true;
                }
                UiAction::SelectDate(idx) => {
                    let chosen = if idx == 0 {
                        None
                    } else {
                        self.table.available_dates().get(idx - 1).copied()
                    };
                    self.open_select = None;
                    self.table.select_date(chosen, zone);
                    self.scroll_y = 0.0;
                    self.filter_dirty = true;
                    self.grid_dirty = true;
                }
                UiAction::SelectCountry(idx) => {
                    let chosen = if idx == 0 {
                        None
                    } else {
                        self.table.available_countries().get(idx - 1).cloned()
                    };
                    self.open_select = None;
                    self.table.select_country(chosen, zone);
                    self.scroll_y = 0.0;
                    self.filter_dirty = true;
                    self.grid_dirty = true;
                }
                UiAction::ResetFilters => {
                    self.open_select = None;
                    self.table.reset_filter(zone);
                    self.scroll_y = 0.0;
                    self.filter_dirty = true;
                    self.grid_dirty = true;
                }
                UiAction::ScrollDelta(delta_y) => {
                    scroll_delta += delta_y;
                }
            }
        }

        if scroll_delta.abs() > 1e-3 && !self.table.is_empty() {
            let prev_scroll = self.scroll_y;
            let row_h = ctx.ui.theme.density.row_height;
            let vp_h = self.measured_grid_viewport_height(ctx);
            self.viewport_height = vp_h;
            let mut model = DataGridModel::uniform(self.table.len(), row_h, px(vp_h));
            model.scroll_to(px(self.scroll_y + scroll_delta));
            self.scroll_y = model.scroll_y.value();
            if (self.scroll_y - prev_scroll).abs() > 1e-3 {
                self.grid_dirty = true;
            }
        }
    }

    fn sync_layout_metrics(&mut self, ctx: &mut WidgetContext<'_>) {
        let viewport = ctx.ui.window.viewport;
        let width = self.available_filter_width(ctx);
        let narrow = is_narrow_width(width);
        if viewport != self.last_viewport {
            self.last_viewport = viewport;
            if self.open_select.is_some() {
                close_popup(&mut ctx.ui, &mut self.filter_handles.active_popup);
                self.open_select = None;
                self.filter_dirty = true;
            }
        }
        if narrow != self.last_narrow {
            self.last_narrow = narrow;
            self.filter_dirty = true;
        }
        if let Some(geom) = ctx.ui.window.tree.geometry(self.body_slots.grid_slot) {
            let measured_h =
                (geom.world_rect.size.height.value() - GRID_HEADER_HEIGHT_PX).max(40.0);
            if geom.world_rect.size.height.value() > GRID_HEADER_HEIGHT_PX + 10.0
                && (measured_h - self.viewport_height).abs() > 1.0
            {
                let row_h = ctx.ui.theme.density.row_height;
                let row_count = self.table.len().max(1);
                let mut prev_model =
                    DataGridModel::uniform(row_count, row_h, px(self.viewport_height));
                prev_model.scroll_to(px(self.scroll_y));
                let mut next_model = DataGridModel::uniform(row_count, row_h, px(measured_h));
                next_model.scroll_to(px(self.scroll_y));
                self.viewport_height = measured_h;
                if self.snapshot.is_some()
                    && prev_model.visible_range() != next_model.visible_range()
                {
                    self.grid_dirty = true;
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
            self.toolbar_handles = render_toolbar(
                &mut ctx.ui,
                self.toolbar_slot,
                self.displayed_countdown(),
                self.refresh_disabled(),
                &self.actions,
                &ctx.host.dispatcher,
                &ctx.host.language,
            );
            self.toolbar_dirty = false;
        }
        if self.filter_dirty {
            let width = self.available_filter_width(ctx);
            self.last_narrow = is_narrow_width(width);
            self.filter_handles = render_filter_bar(
                &mut ctx.ui,
                FilterBarRender {
                    filter_slot: self.body_slots.filter_slot,
                    prev: &mut self.filter_handles,
                    table: &self.table,
                    has_snapshot: self.snapshot.is_some(),
                    open_select: self.open_select,
                    available_width: width,
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.filter_dirty = false;
        }
        if self.grid_dirty {
            let time_zone = ctx.host.current_time_zone(ctx.reactive);
            let vp_h = self.measured_grid_viewport_height(ctx);
            self.viewport_height = vp_h;
            render_grid(
                &mut ctx.ui,
                GridRender {
                    grid_slot: self.body_slots.grid_slot,
                    table: &self.table,
                    scroll_y: &mut self.scroll_y,
                    viewport_height: px(vp_h),
                    time_zone,
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.grid_dirty = false;
        }
    }
}

impl Widget for FinancialCalendarWidget {
    type Config = FinancialCalendarConfig;
    type Warm = CalendarWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.financial_calendar"),
        "widget.names.financial_calendar",
        WidgetCategory::Monitoring,
        IconName::Calendar,
        FinancialCalendarConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.financial_calendar")
    .with_min_size(320.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let last_viewport = ctx.ui.window.viewport;
        let last_narrow = is_narrow_width(last_viewport.width.value());
        let body_slots = mount_body_slots(&mut ctx.ui, init.body_slot);

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let mut table = CalendarTable::default();
        let mut snapshot = None;
        let mut scroll_y = 0.0_f32;
        let mut warm_deadline = None;
        if let Some(warm) = matching_warm {
            table.restore(Arc::clone(&warm.snapshot), warm.filter, last_time_zone);
            snapshot = Some(warm.snapshot);
            scroll_y = warm.scroll_y;
            warm_deadline = warm.next_refresh_at;
        }

        let mut widget = Self {
            body_slot: init.body_slot,
            toolbar_slot: init.toolbar_slot,
            body_slots,
            connector: None,
            service: None,
            actions: Rc::new(RefCell::new(Vec::new())),
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_viewport,
            last_narrow,
            snapshot,
            table,
            scroll_y,
            viewport_height: DEFAULT_GRID_VIEWPORT_HEIGHT_PX,
            open_select: None,
            error: None,
            in_flight: false,
            next_refresh_at: None,
            countdown_secs: None,
            toolbar_handles: ToolbarHandles::default(),
            filter_handles: FilterBarHandles::default(),
            toolbar_dirty: true,
            filter_dirty: true,
            grid_dirty: true,
            status_dirty: true,
        };

        widget.start_for_current_account(ctx, warm_deadline);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_external_popup_dismiss(ctx);

        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.clear_data(ctx);
                self.start_for_current_account(ctx, None);
            }
        }

        if self.connector.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx, None);
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_lang != self.last_language || current_tz != self.last_time_zone {
            let tz_changed = current_tz != self.last_time_zone;
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            if tz_changed {
                self.table.regroup(current_tz);
            }
            self.toolbar_dirty = true;
            self.filter_dirty = true;
            self.grid_dirty = true;
            self.status_dirty = true;
        }

        self.drain_service_events(ctx);
        self.sync_countdown_tick(ctx);
        self.apply_ui_actions(ctx);
        self.sync_layout_metrics(ctx);
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.trigger_fetch(ctx);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            self.table.regroup(current_tz);
        }
        self.last_language = ctx.host.language.current();
        close_popup(&mut ctx.ui, &mut self.filter_handles.active_popup);
        self.open_select = None;
        refresh_body_slot_theme(&mut ctx.ui, self.body_slots);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.toolbar_dirty = true;
        self.filter_dirty = true;
        self.grid_dirty = true;
        self.status_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        FinancialCalendarConfig
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let snapshot = self.snapshot.clone()?;
        Some(CalendarWarm {
            account_id,
            snapshot,
            filter: self.table.filter().clone(),
            scroll_y: self.scroll_y,
            next_refresh_at: self.next_refresh_at,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        close_popup(&mut ctx.ui, &mut self.filter_handles.active_popup);
        self.open_select = None;
        clear_children_and_layout_cache(&mut ctx.ui, self.toolbar_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
