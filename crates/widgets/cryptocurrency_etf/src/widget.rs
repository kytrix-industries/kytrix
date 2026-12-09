use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

use app_config::widget::WidgetConfig;
use i18n::language::codes::LanguageCode;
use kytrix_service_provider::service::connector::KytrixServiceConnector;
use smol_str::SmolStr;
use ui_core::{
    math::{LogicalPoint, LogicalRect, LogicalSize},
    tree::NodeId,
};
use ui_kit::{
    kit::{IconName, UiContext},
    theme::{Appearance, MarketColorScheme},
};
use widget::prelude::*;

use crate::{
    chart::{ChartBuildInput, build_etf_chart, make_plot_rect, resolve_hover_index},
    config::CryptocurrencyEtfConfig,
    model::{
        EtfDataset, EtfError, EtfFundSelection, EtfSnapshot, EtfWarm, EtfWindow, empty_data_notice,
        format_countdown, logged_out_notice,
    },
    service::{EtfPollService, EtfStreamEvent},
    ui::{
        BodyShell, ControlsHandles, ControlsRenderInput, NARROW_BREAKPOINT_PX, OpenSelect,
        ToolbarHandles, UiAction, UiActionQueue, apply_shell_theme,
        clear_children_and_layout_cache, estimate_plot_size, mount_body_shell,
        remove_subtree_clean, render_chart_full, render_chart_hover_only, render_controls,
        render_empty_asset_body, render_kpi_strip, render_toolbar, update_countdown_in_place,
    },
};

pub struct CryptocurrencyEtfWidget {
    body_slot: NodeId,
    toolbar_slot: NodeId,
    shell: BodyShell,
    connector: Option<Arc<KytrixServiceConnector>>,
    service: Option<EtfPollService>,
    actions: UiActionQueue,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: LanguageCode,
    last_appearance: Appearance,
    last_market_scheme: MarketColorScheme,
    last_viewport: LogicalSize,
    last_plot_size: LogicalSize,
    config: CryptocurrencyEtfConfig,
    snapshot: Option<Arc<EtfSnapshot>>,
    hovered_index: Option<usize>,
    hover_local_y: Option<f32>,
    open_select: Option<OpenSelect>,
    error: Option<EtfError>,
    in_flight: bool,
    next_refresh_at: Option<Instant>,
    countdown_label: Option<SmolStr>,
    toolbar_handles: ToolbarHandles,
    controls_handles: ControlsHandles,
    toolbar_dirty: bool,
    controls_dirty: bool,
    kpi_dirty: bool,
    chart_dirty: bool,
    hover_only_dirty: bool,
    status_dirty: bool,
}

impl CryptocurrencyEtfWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.connector.is_none() {
            self.connector = ctx.host.service::<KytrixServiceConnector>();
        }
        if self.service.is_none()
            && let Some(connector) = &self.connector
        {
            self.service = Some(EtfPollService::new(
                Arc::clone(connector),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn current_dataset(&self) -> Option<Arc<EtfDataset>> {
        self.snapshot
            .as_ref()
            .map(|snap| snap.dataset(self.config.asset))
    }

    fn has_any_data(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snap| !snap.is_empty())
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
            let has_content = self.has_any_data() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.in_flight {
            let has_content = self.has_any_data();
            let state = if has_content {
                WidgetStatusState::Loading
            } else {
                WidgetStatusState::Connecting
            };
            return (state, has_content);
        }
        match &self.snapshot {
            Some(snap) if snap.is_empty() => {
                (WidgetStatusState::Waiting(empty_data_notice(lang)), false)
            }
            Some(_) => (WidgetStatusState::Ready, true),
            None => (WidgetStatusState::Connecting, false),
        }
    }

    fn close_active_popup(&mut self, ui: &mut UiContext<'_>) {
        if let Some((node, pid)) = self.controls_handles.active_popup.take() {
            ui.window.interaction.popups.close(pid);
            remove_subtree_clean(ui, node);
        }
    }

    fn reconcile_external_popup_dismiss(&mut self, ui: &mut UiContext<'_>) {
        let Some((node, pid)) = self.controls_handles.active_popup else {
            return;
        };
        let still_open = ui
            .window
            .interaction
            .popups
            .top()
            .is_some_and(|entry| entry.id == pid);
        if !still_open {
            self.controls_handles.active_popup = None;
            self.open_select = None;
            remove_subtree_clean(ui, node);
            self.controls_dirty = true;
        }
    }

    fn start_for_current_account(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        initial_deadline: Option<Instant>,
    ) {
        self.close_active_popup(&mut ctx.ui);
        self.open_select = None;
        self.hovered_index = None;
        self.hover_local_y = None;

        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.error = None;

        if self.account_id.is_none() {
            self.snapshot = None;
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_label = None;
            self.mark_all_dirty();
            return;
        }

        if !self.ensure_service(ctx) {
            self.in_flight = false;
            self.next_refresh_at = None;
            self.countdown_label = None;
            self.error = Some(EtfError::Unavailable);
            self.mark_all_dirty();
            return;
        }

        let live_deadline = initial_deadline.filter(|&d| d > Instant::now());
        if let Some(deadline) = live_deadline {
            self.in_flight = false;
            self.next_refresh_at = Some(deadline);
            let rem_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64;
            self.countdown_label = Some(format_countdown(rem_ms.div_ceil(1_000)));
        } else {
            self.in_flight = true;
            self.next_refresh_at = None;
            self.countdown_label = None;
        }

        if let Some(service) = self.service.as_mut() {
            service.start(live_deadline);
        }

        self.mark_all_dirty();
    }

    fn mark_all_dirty(&mut self) {
        self.toolbar_dirty = true;
        self.controls_dirty = true;
        self.kpi_dirty = true;
        self.chart_dirty = true;
        self.status_dirty = true;
        self.hover_only_dirty = false;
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
            self.error = Some(EtfError::Unavailable);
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

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let events = service.drain_events();
        for event in events {
            match event {
                EtfStreamEvent::Fetching => {
                    self.in_flight = true;
                    self.error = None;
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                EtfStreamEvent::Loaded {
                    snapshot,
                    next_refresh_at,
                } => {
                    let changed = self
                        .snapshot
                        .as_ref()
                        .is_none_or(|prev| prev.as_ref() != snapshot.as_ref());
                    let dataset = snapshot.dataset(self.config.asset);
                    if self.config.sanitize_for_dataset(&dataset) {
                        ctx.mark_config_dirty();
                    }
                    self.snapshot = Some(snapshot);
                    self.error = None;
                    self.in_flight = false;
                    self.next_refresh_at = Some(next_refresh_at);
                    let rem_ms = next_refresh_at
                        .saturating_duration_since(Instant::now())
                        .as_millis() as u64;
                    self.countdown_label = Some(format_countdown(rem_ms.div_ceil(1_000)));
                    if changed {
                        self.hovered_index = None;
                        self.hover_local_y = None;
                        self.controls_dirty = true;
                        self.kpi_dirty = true;
                        self.chart_dirty = true;
                    }
                    self.toolbar_dirty = true;
                    self.status_dirty = true;
                }
                EtfStreamEvent::Failed { error } => {
                    if error.is_entitlement_required() && self.snapshot.take().is_some() {
                        self.close_active_popup(&mut ctx.ui);
                        self.open_select = None;
                        self.hovered_index = None;
                        self.hover_local_y = None;
                        self.controls_dirty = true;
                        self.kpi_dirty = true;
                        self.chart_dirty = true;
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

    fn actual_plot_size(&self, ui: &UiContext<'_>) -> Option<LogicalSize> {
        let geom = ui.window.tree.geometry(self.shell.plot_canvas_box)?;
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        (w > 10.0 && h > 10.0).then_some(geom.world_rect.size)
    }

    fn effective_plot_size(&self, ui: &UiContext<'_>) -> LogicalSize {
        if let Some(actual) = self.actual_plot_size(ui) {
            return actual;
        }
        estimate_plot_size(ui.window.viewport, self.config.fund.is_all())
    }

    fn to_canvas_local(
        &self,
        ui: &UiContext<'_>,
        screen: LogicalPoint,
    ) -> Option<(f32, f32, LogicalSize)> {
        let geom = ui.window.tree.geometry(self.shell.plot_canvas_box)?;
        let rect = geom.world_rect;
        if rect.size.width.value() <= 10.0 || rect.size.height.value() <= 10.0 {
            return None;
        }
        let lx = screen.x.value() - rect.origin.x.value();
        let ly = screen.y.value() - rect.origin.y.value();
        Some((lx, ly, rect.size))
    }

    fn handle_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let actions: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
        for action in actions {
            match action {
                UiAction::Refresh => self.trigger_manual_refresh(ctx),
                UiAction::SelectAsset(asset) => {
                    if asset != self.config.asset {
                        self.close_active_popup(&mut ctx.ui);
                        self.open_select = None;
                        self.config.asset = asset;
                        self.config.fund = EtfFundSelection::All;
                        self.hovered_index = None;
                        self.hover_local_y = None;
                        ctx.mark_config_dirty();
                        self.controls_dirty = true;
                        self.kpi_dirty = true;
                        self.chart_dirty = true;
                    }
                }
                UiAction::ToggleFundPopup => {
                    self.open_select = if self.open_select == Some(OpenSelect::Fund) {
                        None
                    } else {
                        Some(OpenSelect::Fund)
                    };
                    self.controls_dirty = true;
                }
                UiAction::SelectFund(idx) => {
                    self.open_select = None;
                    let next_fund = if idx == 0 {
                        EtfFundSelection::All
                    } else {
                        self.current_dataset()
                            .and_then(|ds| ds.funds.get(idx - 1).cloned())
                            .map_or(EtfFundSelection::All, EtfFundSelection::Named)
                    };
                    if next_fund != self.config.fund {
                        self.config.fund = next_fund;
                        self.hovered_index = None;
                        self.hover_local_y = None;
                        ctx.mark_config_dirty();
                        self.kpi_dirty = true;
                        self.chart_dirty = true;
                    }
                    self.controls_dirty = true;
                }
                UiAction::ToggleWindowPopup => {
                    self.open_select = if self.open_select == Some(OpenSelect::Window) {
                        None
                    } else {
                        Some(OpenSelect::Window)
                    };
                    self.controls_dirty = true;
                }
                UiAction::SelectWindow(idx) => {
                    self.open_select = None;
                    if let Some(&window) = EtfWindow::ALL.get(idx)
                        && window != self.config.window
                    {
                        self.config.window = window;
                        self.hovered_index = None;
                        self.hover_local_y = None;
                        ctx.mark_config_dirty();
                        self.kpi_dirty = true;
                        self.chart_dirty = true;
                    }
                    self.controls_dirty = true;
                }
                UiAction::PointerMove(screen_pos) => {
                    if self.has_any_data()
                        && let Some(dataset) = self.current_dataset()
                        && !dataset.is_empty()
                        && let Some((lx, ly, size)) = self.to_canvas_local(&ctx.ui, screen_pos)
                    {
                        let plot = make_plot_rect(size.width.value(), size.height.value());
                        let next_hover =
                            resolve_hover_index(&dataset, self.config.window, plot, lx);
                        let y_changed = self
                            .hover_local_y
                            .is_none_or(|prev| (prev - ly).abs() > 2.0);
                        if next_hover != self.hovered_index || (next_hover.is_some() && y_changed) {
                            let idx_changed = next_hover != self.hovered_index;
                            self.hovered_index = next_hover;
                            self.hover_local_y = next_hover.map(|_| ly);
                            if idx_changed {
                                self.kpi_dirty = true;
                            }
                            self.hover_only_dirty = true;
                        }
                    }
                }
                UiAction::PointerLeave => {
                    if self.hovered_index.take().is_some() {
                        self.hover_local_y = None;
                        self.kpi_dirty = true;
                        self.hover_only_dirty = true;
                    }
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

        let is_narrow = ctx.ui.window.viewport.width.value() < NARROW_BREAKPOINT_PX;

        if self.controls_dirty {
            let prev_fund_anchor = self
                .controls_handles
                .fund_trigger
                .and_then(|node| ctx.ui.window.tree.geometry(node))
                .map_or(LogicalRect::ZERO, |g| g.world_rect);
            let prev_window_anchor = self
                .controls_handles
                .window_trigger
                .and_then(|node| ctx.ui.window.tree.geometry(node))
                .map_or(LogicalRect::ZERO, |g| g.world_rect);
            self.close_active_popup(&mut ctx.ui);
            let available_funds: Arc<[SmolStr]> = self
                .current_dataset()
                .map_or_else(|| Arc::from([]), |ds| Arc::clone(&ds.funds));
            self.controls_handles = render_controls(
                &mut ctx.ui,
                self.shell.controls_bar,
                ControlsRenderInput {
                    asset: self.config.asset,
                    fund: &self.config.fund,
                    available_funds: available_funds.as_ref(),
                    window: self.config.window,
                    open_select: self.open_select,
                    prev_fund_anchor,
                    prev_window_anchor,
                    is_narrow,
                    selectors_disabled: !self.has_any_data(),
                    actions: &self.actions,
                    dispatcher: &ctx.host.dispatcher,
                    lang: &ctx.host.language,
                },
            );
            self.controls_dirty = false;
        }

        if !self.has_any_data() {
            self.kpi_dirty = false;
            self.chart_dirty = false;
            self.hover_only_dirty = false;
            return;
        }

        let Some(dataset) = self.current_dataset() else {
            return;
        };

        if dataset.is_empty() {
            if self.chart_dirty || self.kpi_dirty {
                render_empty_asset_body(&mut ctx.ui, &self.shell, &ctx.host.language);
                self.kpi_dirty = false;
                self.chart_dirty = false;
                self.hover_only_dirty = false;
            }
            return;
        }

        if self.chart_dirty || self.kpi_dirty || self.hover_only_dirty {
            let plot_size = self.effective_plot_size(&ctx.ui);
            self.last_plot_size = plot_size;
            let canvas_w = plot_size.width.value();
            let canvas_h = plot_size.height.value();
            let built = build_etf_chart(ChartBuildInput {
                dataset: &dataset,
                fund: &self.config.fund,
                window: self.config.window,
                canvas_w,
                canvas_h,
                hovered_index: self.hovered_index,
                hover_local_y: self.hover_local_y,
                theme: &ctx.ui.theme,
                lang: &ctx.host.language,
            });

            if self.kpi_dirty {
                render_kpi_strip(
                    &mut ctx.ui,
                    self.shell.kpi_strip,
                    built.kpi.as_ref(),
                    is_narrow,
                    &ctx.host.language,
                );
                self.kpi_dirty = false;
            }

            if self.chart_dirty {
                render_chart_full(
                    &mut ctx.ui,
                    &self.shell,
                    &built,
                    canvas_w,
                    canvas_h,
                    is_narrow,
                    &ctx.host.language,
                );
                self.chart_dirty = false;
                self.hover_only_dirty = false;
            } else if self.hover_only_dirty {
                render_chart_hover_only(&mut ctx.ui, &self.shell, &built, canvas_w, canvas_h);
                self.hover_only_dirty = false;
            }
        }
    }
}

impl Widget for CryptocurrencyEtfWidget {
    type Config = CryptocurrencyEtfConfig;
    type Warm = EtfWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.cryptocurrency_etf"),
        "widget.names.cryptocurrency_etf",
        WidgetCategory::Statistics,
        IconName::Activity,
        CryptocurrencyEtfConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.cryptocurrency_etf")
    .with_min_size(320.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_appearance = ctx.ui.theme.config.appearance;
        let last_market_scheme = ctx.ui.theme.config.market_scheme;
        let last_viewport = ctx.ui.window.viewport;

        let actions: UiActionQueue = Rc::new(RefCell::new(Vec::new()));
        let shell = mount_body_shell(
            &mut ctx.ui,
            init.body_slot,
            &actions,
            &ctx.host.dispatcher,
            &ctx.host.language,
        );

        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let (mut config, warm_snapshot, warm_deadline) = match matching_warm {
            Some(warm) => (
                CryptocurrencyEtfConfig {
                    asset: warm.asset,
                    fund: warm.fund,
                    window: warm.window,
                },
                Some(warm.snapshot),
                warm.next_refresh_at,
            ),
            None => (init.config, None, None),
        };
        if let Some(snap) = &warm_snapshot {
            let ds = snap.dataset(config.asset);
            config.sanitize_for_dataset(&ds);
        }

        let initial_plot_size = estimate_plot_size(last_viewport, config.fund.is_all());

        let mut widget = Self {
            body_slot: init.body_slot,
            toolbar_slot: init.toolbar_slot,
            shell,
            connector: None,
            service: None,
            actions,
            account_id,
            last_account_gen,
            last_language,
            last_appearance,
            last_market_scheme,
            last_viewport,
            last_plot_size: initial_plot_size,
            config,
            snapshot: warm_snapshot,
            hovered_index: None,
            hover_local_y: None,
            open_select: None,
            error: None,
            in_flight: false,
            next_refresh_at: None,
            countdown_label: None,
            toolbar_handles: ToolbarHandles::default(),
            controls_handles: ControlsHandles::default(),
            toolbar_dirty: true,
            controls_dirty: true,
            kpi_dirty: true,
            chart_dirty: true,
            hover_only_dirty: false,
            status_dirty: true,
        };

        widget.start_for_current_account(ctx, warm_deadline);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.reconcile_external_popup_dismiss(&mut ctx.ui);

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
        let current_appearance = ctx.ui.theme.config.appearance;
        let current_scheme = ctx.ui.theme.config.market_scheme;
        if current_lang != self.last_language
            || current_appearance != self.last_appearance
            || current_scheme != self.last_market_scheme
        {
            self.last_language = current_lang;
            self.last_appearance = current_appearance;
            self.last_market_scheme = current_scheme;
            apply_shell_theme(&mut ctx.ui, &self.shell, &ctx.host.language);
            self.mark_all_dirty();
        }

        self.drain_service_events(ctx);
        self.sync_countdown_tick(ctx);
        self.handle_actions(ctx);

        let viewport = ctx.ui.window.viewport;
        if viewport != self.last_viewport {
            let was_narrow = self.last_viewport.width.value() < NARROW_BREAKPOINT_PX;
            let is_narrow = viewport.width.value() < NARROW_BREAKPOINT_PX;
            self.last_viewport = viewport;
            if was_narrow != is_narrow {
                self.controls_dirty = true;
                self.kpi_dirty = true;
            }
            if self.has_any_data() {
                self.chart_dirty = true;
            }
        }

        if self.has_any_data()
            && let Some(actual) = self.actual_plot_size(&ctx.ui)
        {
            let dw = (actual.width.value() - self.last_plot_size.width.value()).abs();
            let dh = (actual.height.value() - self.last_plot_size.height.value()).abs();
            if dw > 0.5 || dh > 0.5 {
                self.last_plot_size = actual;
                self.chart_dirty = true;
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
        self.last_appearance = ctx.ui.theme.config.appearance;
        self.last_market_scheme = ctx.ui.theme.config.market_scheme;
        apply_shell_theme(&mut ctx.ui, &self.shell, &ctx.host.language);
        self.mark_all_dirty();
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let snapshot = self.snapshot.clone()?;
        Some(EtfWarm {
            account_id,
            snapshot,
            asset: self.config.asset,
            fund: self.config.fund.clone(),
            window: self.config.window,
            next_refresh_at: self.next_refresh_at,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.close_active_popup(&mut ctx.ui);
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        clear_children_and_layout_cache(&mut ctx.ui, self.toolbar_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
