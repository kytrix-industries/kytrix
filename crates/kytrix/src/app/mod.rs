pub mod ai_runtime;
pub mod desktop;
pub mod services;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use config::{AccountMeta, AccountWalletKind, AppConfig};
use data_core::{DownloadTask, WsConnectionMetrics};
use i18n::{Locale, Translate};
use jiff::{Timestamp, tz::TimeZone};
use kytrix_model::{AuthSessionState, PlanCode, SessionEntitlements, WalletKind};
use market_model::{VenueId, VenueLoadState};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    app::Window,
    controls::button::{Button, ButtonTone},
    event::{InputKind, KeyCode, KeyState, Modifiers},
    kit::{context::UiContext, surface::GlassOverlay},
    math::{LogicalEdges, LogicalSize, px},
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{TextRole, ThemeSignal},
    tree::NodeId,
};
use widget::{
    follow::FollowMissingTabPolicy,
    pane::WorkspaceManager,
    persistence::{WorkspaceStore, WorkspacesDocument},
    registry::WidgetRegistry,
    services::{InstrumentPickedCallback, InstrumentPickerRequest, PickerHandle, WidgetHost},
};

use crate::{
    app::{
        ai_runtime::AiModelRuntimeState,
        services::{ShellServices, format_instrument_label, theme_config_from_app_config},
    },
    chrome::{
        BACKDROP_QUANTIZE_SECS, PeekAccountSummary, PeekWorkspaceAction, PeekWorkspaceOverlay,
        STATUSBAR_HEIGHT, StatusBar, TITLEBAR_HEIGHT, TitleBar, TitleBarAction, TitleBarState,
        VenuesPopover, VenuesPopoverAction, evaluate_circadian_backdrop,
    },
    market_hours::{GlobalSessionsSnapshot, evaluate_global_sessions},
    selector::InstrumentSelectorModal,
    settings::{
        SettingsContext, SettingsEvent, SettingsModal, account::shorten_wallet_address,
        search::SettingsPageId,
    },
    updater::{
        UpdaterPhase,
        dialog::{UpdaterDialog, UpdaterDialogEvent},
    },
};

const WORKSPACE_SAVE_DEBOUNCE: Duration = Duration::from_millis(350);
pub const WORKSPACE_INSET_X_PX: f32 = 8.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellHostCommand {
    OpenUrl(SmolStr),
    CopyClipboard(SmolStr),
    Minimize,
    ToggleMaximize,
    CloseWindow,
}

type PendingPickerQueue = Rc<RefCell<Vec<(InstrumentPickerRequest, InstrumentPickedCallback)>>>;
type PendingCommandQueue = Arc<parking_lot::Mutex<Vec<ShellHostCommand>>>;

pub struct ShellApp {
    services: ShellServices,
    registry: WidgetRegistry,
    host: WidgetHost,
    workspace_store: Arc<WorkspaceStore>,
    manager: WorkspaceManager,
    titlebar: TitleBar,
    venues_popover: VenuesPopover,
    peek_overlay: PeekWorkspaceOverlay,
    statusbar: StatusBar,
    settings_modal: SettingsModal,
    selector_modal: InstrumentSelectorModal,
    updater_dialog: UpdaterDialog,
    recovery_modal_node: Option<NodeId>,
    recovery_dismiss_requested: Rc<Cell<bool>>,
    canvas_node: NodeId,
    middle_stage_node: NodeId,
    workspace_slot_node: NodeId,
    overlay_root: NodeId,
    pending_pickers: PendingPickerQueue,
    pending_commands: PendingCommandQueue,
    venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    catalog_gen_rx: watch::Receiver<u64>,
    auth_rx: watch::Receiver<AuthSessionState>,
    entitlements_rx: watch::Receiver<Option<SessionEntitlements>>,
    downloads_rx: watch::Receiver<Arc<[DownloadTask]>>,
    updater_rx: watch::Receiver<UpdaterPhase>,
    ai_state_rx: watch::Receiver<AiModelRuntimeState>,
    market_ws_rx: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_rx: watch::Receiver<Option<WsConnectionMetrics>>,
    is_maximized: bool,
    macos_insets: bool,
    last_cursor: ui::style::Cursor,
    last_sessions_sec: i64,
    last_backdrop_bucket: i64,
    cached_sessions: GlobalSessionsSnapshot,
    now_fn: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    backdrop_tz: TimeZone,
    chrome_dirty: bool,
    last_titlebar_state: Option<TitleBarState>,
}

impl ShellApp {
    pub fn mount(
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        services: ShellServices,
        dispatcher: Dispatcher,
        macos_insets: bool,
    ) -> Self {
        Self::mount_with_clock(
            window,
            reactive,
            services,
            dispatcher,
            macos_insets,
            Arc::new(Timestamp::now),
        )
    }

    pub fn mount_with_clock(
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        services: ShellServices,
        dispatcher: Dispatcher,
        macos_insets: bool,
        now_fn: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    ) -> Self {
        Self::mount_with_clock_and_tz(
            window,
            reactive,
            services,
            dispatcher,
            macos_insets,
            now_fn,
            TimeZone::system(),
        )
    }

    pub fn mount_with_clock_and_tz(
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        services: ShellServices,
        dispatcher: Dispatcher,
        macos_insets: bool,
        now_fn: Arc<dyn Fn() -> Timestamp + Send + Sync>,
        backdrop_tz: TimeZone,
    ) -> Self {
        let i18n_store = Arc::new(i18n_locales::load_embedded().expect("embedded i18n locales"));
        let initial_cfg = services.config.current();
        let translate = Translate::new(i18n_store, initial_cfg.locale);
        let theme_cfg = theme_config_from_app_config(&initial_cfg);
        let theme_signal = ThemeSignal::new(reactive, theme_cfg);

        let mut host = WidgetHost::new(
            reactive,
            services.runtime.clone(),
            dispatcher,
            theme_signal,
            translate,
        );
        host.set_time_zone(reactive, initial_cfg.data_time_zone.utc_offset());
        match services.auth.session_state() {
            AuthSessionState::SignedIn(id) => {
                host.account.set(Some(id.user_id));
            }
            _ => {
                if let Some(acc) = &initial_cfg.account {
                    host.account.set(Some(acc.user_id.clone()));
                }
            }
        }

        host.services
            .insert::<dyn market_model::CatalogReader>(Arc::clone(&services.catalog));
        host.services
            .insert::<dyn market_model::MarketDataSource>(Arc::clone(&services.market_data));
        host.services
            .insert::<dyn market_model::HyperliquidWalletSource>(Arc::clone(&services.hl_wallet));
        host.services
            .insert::<dyn kytrix_model::KytrixDataSource>(Arc::clone(&services.kytrix_data));
        host.services
            .insert::<dyn kytrix_model::MediaStore>(Arc::clone(&services.media_store));

        let pending_commands: PendingCommandQueue = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let cmd_url = Arc::clone(&pending_commands);
        host.set_open_url(move |url| {
            cmd_url
                .lock()
                .push(ShellHostCommand::OpenUrl(SmolStr::new(url)));
        });
        let cmd_clip = Arc::clone(&pending_commands);
        host.set_clipboard_handler(move |text| {
            cmd_clip
                .lock()
                .push(ShellHostCommand::CopyClipboard(SmolStr::new(text)));
        });
        let cat_fmt = Arc::clone(&services.catalog);
        let tr_fmt = host.language.translate().clone();
        host.set_instrument_formatter(move |sel| {
            let snap = cat_fmt.snapshot();
            format_instrument_label(&snap, sel, &tr_fmt)
        });

        let pending_pickers: PendingPickerQueue = Rc::new(RefCell::new(Vec::new()));
        let pick_q = Rc::clone(&pending_pickers);
        host.set_instrument_picker(move |req, cb| {
            pick_q.borrow_mut().push((req, cb));
            PickerHandle::noop()
        });

        let registry = widget_registry::build_registry().expect("widget registry");
        let default_ws_name = match initial_cfg.locale {
            Locale::En => "Workspace 1",
            Locale::ZhCn => "工作区 1",
        };
        let (workspace_store, _ws_recovery) = WorkspaceStore::open_at(
            services.workspaces_path.clone(),
            &services.runtime,
            default_ws_name,
            WORKSPACE_SAVE_DEBOUNCE,
        )
        .unwrap_or_else(|_| {
            let fallback = std::env::temp_dir().join("kytrix-workspaces-fallback.json");
            WorkspaceStore::open_at(
                fallback,
                &services.runtime,
                default_ws_name,
                WORKSPACE_SAVE_DEBOUNCE,
            )
            .expect("fallback workspace store")
        });
        let workspace_store = Arc::new(workspace_store);
        let initial_doc: WorkspacesDocument = workspace_store.current();

        let now_ts = now_fn();
        let theme = host.current_theme(reactive);
        window.set_canvas_backdrop(Some(evaluate_circadian_backdrop(
            now_ts,
            &backdrop_tz,
            theme.palette.canvas,
        )));
        let (
            canvas_node,
            titlebar,
            middle_stage_node,
            workspace_slot_node,
            statusbar,
            overlay_root,
            peek_overlay,
        ) = {
            let mut ui = UiContext::new(window, Arc::clone(&theme));
            let root = ui.root();
            ui.set_layout_style(root, LayoutStyle::default().fill());
            let canvas = ui.mount_box(
                root,
                LayoutStyle::default().column().fill(),
                VisualStyle::default(),
            );
            let title_slot = ui.mount_box(
                canvas,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(TITLEBAR_HEIGHT))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let middle = ui.mount_box(
                canvas,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_size(px(0.0), px(0.0))
                    .relative(),
                VisualStyle::default(),
            );
            let workspace_slot = ui.mount_box(
                middle,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .padding(LogicalEdges::xy(px(WORKSPACE_INSET_X_PX), px(0.0))),
                VisualStyle::default(),
            );
            let status_slot = ui.mount_box(
                canvas,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(STATUSBAR_HEIGHT))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            drop(ui);

            let tb = TitleBar::mount(window, title_slot, &theme);
            let sb = StatusBar::mount(window, status_slot, canvas, &theme);
            let peek = PeekWorkspaceOverlay::mount(window, middle, &theme);
            (canvas, tb, middle, workspace_slot, sb, canvas, peek)
        };

        let mut manager = WorkspaceManager::mount(
            window,
            reactive,
            workspace_slot_node,
            initial_doc,
            &registry,
            &host,
            FollowMissingTabPolicy::PreviewSlot,
        );
        let store_save = Arc::clone(&workspace_store);
        manager.set_on_save(move |doc| {
            let _ = store_save.schedule_save(doc);
        });

        let venues_popover = VenuesPopover::mount(window, overlay_root, &theme);
        let settings_modal = SettingsModal::mount(window, overlay_root);
        let selector_modal = InstrumentSelectorModal::new();
        let mut updater_dialog = UpdaterDialog::new();
        updater_dialog.mount(window, overlay_root);

        let venue_states_rx = services.venue_directory.subscribe_states();
        let catalog_gen_rx = services.catalog.subscribe_generation();
        let auth_rx = services.auth.subscribe_session();
        let entitlements_rx = services.kytrix_data.subscribe_entitlements();
        let downloads_rx = services.downloads.subscribe();
        let updater_rx = services.updater.subscribe();
        let ai_state_rx = services.ai_translator.subscribe();
        let market_ws_rx = services.market_ws_metrics.clone();
        let kytrix_ws_rx = services.kytrix_ws_metrics.clone();

        let cached_sessions = evaluate_global_sessions(now_ts);

        let mut app = Self {
            services,
            registry,
            host,
            workspace_store,
            manager,
            titlebar,
            venues_popover,
            peek_overlay,
            statusbar,
            settings_modal,
            selector_modal,
            updater_dialog,
            recovery_modal_node: None,
            recovery_dismiss_requested: Rc::new(Cell::new(false)),
            canvas_node,
            middle_stage_node,
            workspace_slot_node,
            overlay_root,
            pending_pickers,
            pending_commands,
            venue_states_rx,
            catalog_gen_rx,
            auth_rx,
            entitlements_rx,
            downloads_rx,
            updater_rx,
            ai_state_rx,
            market_ws_rx,
            kytrix_ws_rx,
            is_maximized: false,
            macos_insets,
            last_cursor: ui::style::Cursor::Default,
            last_sessions_sec: now_ts.as_second(),
            last_backdrop_bucket: now_ts.as_second().div_euclid(BACKDROP_QUANTIZE_SECS),
            cached_sessions,
            now_fn,
            backdrop_tz,
            chrome_dirty: true,
            last_titlebar_state: None,
        };

        if app.services.config_recovery.is_some() {
            app.mount_recovery_dialog(window, reactive);
        }
        app.tick_frame(window, reactive, 0.0);
        app
    }

    pub fn services(&self) -> &ShellServices {
        &self.services
    }

    pub fn host(&self) -> &WidgetHost {
        &self.host
    }

    pub fn manager(&self) -> &WorkspaceManager {
        &self.manager
    }

    pub fn manager_mut(&mut self) -> &mut WorkspaceManager {
        &mut self.manager
    }

    pub fn peek_overlay(&self) -> &PeekWorkspaceOverlay {
        &self.peek_overlay
    }

    pub fn peek_overlay_mut(&mut self) -> &mut PeekWorkspaceOverlay {
        &mut self.peek_overlay
    }

    pub fn settings_modal(&self) -> &SettingsModal {
        &self.settings_modal
    }

    pub fn settings_modal_mut(&mut self) -> &mut SettingsModal {
        &mut self.settings_modal
    }

    pub fn selector_modal(&self) -> &InstrumentSelectorModal {
        &self.selector_modal
    }

    pub fn selector_modal_mut(&mut self) -> &mut InstrumentSelectorModal {
        &mut self.selector_modal
    }

    pub fn updater_dialog(&self) -> &UpdaterDialog {
        &self.updater_dialog
    }

    pub fn updater_dialog_mut(&mut self) -> &mut UpdaterDialog {
        &mut self.updater_dialog
    }

    pub fn statusbar(&self) -> &StatusBar {
        &self.statusbar
    }

    pub fn statusbar_mut(&mut self) -> &mut StatusBar {
        &mut self.statusbar
    }

    pub fn venues_popover(&self) -> &VenuesPopover {
        &self.venues_popover
    }

    pub fn venues_popover_mut(&mut self) -> &mut VenuesPopover {
        &mut self.venues_popover
    }

    pub fn titlebar(&self) -> &TitleBar {
        &self.titlebar
    }

    pub const fn workspace_slot_node(&self) -> NodeId {
        self.workspace_slot_node
    }

    pub fn has_recovery_alert(&self) -> bool {
        self.recovery_modal_node.is_some()
    }

    pub fn dismiss_recovery_alert(&mut self, window: &mut Window) {
        if let Some(node) = self.recovery_modal_node.take()
            && window.is_alive(node)
        {
            window.remove_node(node);
        }
    }

    pub fn current_cursor(&self) -> ui::style::Cursor {
        self.last_cursor
    }

    pub fn set_maximized(&mut self, maximized: bool) {
        if self.is_maximized != maximized {
            self.is_maximized = maximized;
            self.chrome_dirty = true;
        }
    }

    pub fn drain_host_commands(&self) -> Vec<ShellHostCommand> {
        self.pending_commands.lock().drain(..).collect()
    }

    pub fn open_instrument_picker(
        &mut self,
        request: InstrumentPickerRequest,
        callback: InstrumentPickedCallback,
    ) -> PickerHandle {
        let tr = self.host.language.translate();
        self.selector_modal
            .open(request, callback, &self.services, tr)
    }

    pub fn handle_input(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        input: &InputKind,
    ) -> bool {
        if let InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            ..
        } = input
            && self.handle_global_shortcut(window, reactive, *code, *modifiers)
        {
            return true;
        }
        let outcome = window.handle_input(input);
        self.last_cursor = outcome.cursor;
        outcome.handled
    }

    fn handle_global_shortcut(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        code: KeyCode,
        modifiers: Modifiers,
    ) -> bool {
        if code == KeyCode::Escape {
            if self.recovery_modal_node.is_some() {
                self.dismiss_recovery_alert(window);
                return true;
            }
            if self.updater_dialog.handle_escape() {
                self.chrome_dirty = true;
                return true;
            }
            if self.selector_modal.is_open() {
                self.selector_modal.handle_key(KeyCode::Escape);
                return true;
            }
            if self.settings_modal.handle_escape() {
                self.chrome_dirty = true;
                return true;
            }
            if self.venues_popover.is_open() {
                self.venues_popover.set_open(false);
                self.chrome_dirty = true;
                return true;
            }
            if self.statusbar.sessions_popover_open() || self.statusbar.ws_popover_open() {
                self.statusbar.close_popovers();
                self.chrome_dirty = true;
                return true;
            }
            if self.peek_overlay.snapshot().phase != crate::chrome::PeekPhase::Collapsed {
                self.peek_overlay.close_immediate();
                return true;
            }
            return false;
        }

        if self.selector_modal.is_open() && self.selector_modal.handle_key(code) {
            return true;
        }

        if modifiers.primary_command() && code == KeyCode::Comma {
            if self.settings_modal.is_open() {
                self.settings_modal.close();
            } else {
                self.venues_popover.set_open(false);
                self.statusbar.close_popovers();
                self.settings_modal.open(SettingsPageId::Appearance);
            }
            self.chrome_dirty = true;
            return true;
        }

        if modifiers.primary_command()
            && !self.settings_modal.is_open()
            && !self.selector_modal.is_open()
            && !self.updater_dialog.is_open()
            && let Some(idx) = digit_shortcut_index(code)
            && let Some(entry) = self.manager.entries().get(idx).cloned()
        {
            self.manager
                .switch_workspace(&entry.id, window, reactive, &self.registry, &self.host);
            self.chrome_dirty = true;
            return true;
        }

        false
    }

    pub fn tick_frame(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        dt_s: f64,
    ) -> bool {
        self.host.dispatcher.run_pending();
        if self.recovery_dismiss_requested.replace(false) {
            self.dismiss_recovery_alert(window);
        }

        if self.catalog_gen_rx.has_changed().unwrap_or(false) {
            let _ = self.catalog_gen_rx.borrow_and_update();
            self.host.catalog.bump();
            self.chrome_dirty = true;
        }
        if self.venue_states_rx.has_changed().unwrap_or(false) {
            let _ = self.venue_states_rx.borrow_and_update();
            self.chrome_dirty = true;
        }
        if self.auth_rx.has_changed().unwrap_or(false) {
            let auth = self.auth_rx.borrow_and_update().clone();
            self.on_auth_state_updated(&auth);
            self.chrome_dirty = true;
        }
        if self.entitlements_rx.has_changed().unwrap_or(false) {
            let _ = self.entitlements_rx.borrow_and_update();
            self.chrome_dirty = true;
        }
        if self.downloads_rx.has_changed().unwrap_or(false) {
            let _ = self.downloads_rx.borrow_and_update();
            self.chrome_dirty = true;
        }
        if self.updater_rx.has_changed().unwrap_or(false) {
            let _ = self.updater_rx.borrow_and_update();
            self.chrome_dirty = true;
        }
        if self.ai_state_rx.has_changed().unwrap_or(false) {
            let _ = self.ai_state_rx.borrow_and_update();
            self.chrome_dirty = true;
        }
        if self.market_ws_rx.has_changed().unwrap_or(false) {
            let _ = self.market_ws_rx.borrow_and_update();
            self.chrome_dirty = true;
        }
        if self.kytrix_ws_rx.has_changed().unwrap_or(false) {
            let _ = self.kytrix_ws_rx.borrow_and_update();
            self.chrome_dirty = true;
        }

        let now_ts = (self.now_fn)();
        if now_ts.as_second() != self.last_sessions_sec {
            self.last_sessions_sec = now_ts.as_second();
            self.cached_sessions = evaluate_global_sessions(now_ts);
            self.chrome_dirty = true;
        }
        let backdrop_bucket = now_ts.as_second().div_euclid(BACKDROP_QUANTIZE_SECS);
        if backdrop_bucket != self.last_backdrop_bucket {
            self.last_backdrop_bucket = backdrop_bucket;
            let base = self.host.current_theme(reactive).palette.canvas;
            window.set_canvas_backdrop(Some(evaluate_circadian_backdrop(
                now_ts,
                &self.backdrop_tz,
                base,
            )));
        }

        self.manager
            .tick_pending(window, reactive, &self.registry, &self.host);

        let queued_pickers: Vec<_> = self.pending_pickers.borrow_mut().drain(..).collect();
        for (req, cb) in queued_pickers {
            let tr = self.host.language.translate();
            let _ = self.selector_modal.open(req, cb, &self.services, tr);
        }

        let mut theme = self.host.current_theme(reactive);
        let tr = self.host.language.translate();

        for action in self.titlebar.drain_actions() {
            match action {
                TitleBarAction::TogglePeek => self.peek_overlay.toggle(),
                TitleBarAction::ToggleVenues => {
                    let next = !self.venues_popover.is_open();
                    self.statusbar.close_popovers();
                    self.venues_popover.set_open(next);
                    self.chrome_dirty = true;
                }
                TitleBarAction::OpenUpdater => {
                    self.venues_popover.set_open(false);
                    self.statusbar.close_popovers();
                    self.updater_dialog.open();
                    self.chrome_dirty = true;
                }
                TitleBarAction::OpenSettings => {
                    if self.settings_modal.is_open() {
                        self.settings_modal.close();
                    } else {
                        self.venues_popover.set_open(false);
                        self.statusbar.close_popovers();
                        self.settings_modal.open(SettingsPageId::Appearance);
                    }
                    self.chrome_dirty = true;
                }
                TitleBarAction::Minimize => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::Minimize);
                }
                TitleBarAction::ToggleMaximize => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::ToggleMaximize);
                }
                TitleBarAction::CloseWindow => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::CloseWindow);
                }
            }
        }

        for action in self.venues_popover.drain_actions() {
            match action {
                VenuesPopoverAction::LoadVenue(venue) => {
                    let dir = Arc::clone(&self.services.venue_directory);
                    self.services.runtime.spawn(async move {
                        let _ = dir.load(venue).await;
                    });
                }
                VenuesPopoverAction::CancelVenue(venue) => {
                    self.services.venue_directory.cancel_load(venue);
                }
                VenuesPopoverAction::OpenVenueSettings => {
                    self.venues_popover.set_open(false);
                    self.settings_modal.open(SettingsPageId::MarketSources);
                    self.chrome_dirty = true;
                }
                VenuesPopoverAction::Dismiss => {
                    self.venues_popover.set_open(false);
                    self.chrome_dirty = true;
                }
            }
        }

        for action in self.peek_overlay.drain_actions() {
            match action {
                PeekWorkspaceAction::SwitchWorkspace(id) => {
                    self.manager.switch_workspace(
                        &id,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    );
                    self.chrome_dirty = true;
                }
                PeekWorkspaceAction::AddWorkspace(name) => {
                    let _ = self.manager.add_workspace(
                        name,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    );
                    self.chrome_dirty = true;
                }
                PeekWorkspaceAction::RenameWorkspace(id, name) => {
                    let _ = self.manager.rename_workspace(&id, name.as_str());
                    self.chrome_dirty = true;
                }
                PeekWorkspaceAction::DeleteWorkspace(id) => {
                    let _ = self.manager.delete_workspace(
                        &id,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    );
                    self.chrome_dirty = true;
                }
                PeekWorkspaceAction::OpenSettings(page) => {
                    self.venues_popover.set_open(false);
                    self.statusbar.close_popovers();
                    self.settings_modal.open(page);
                    self.chrome_dirty = true;
                }
            }
        }

        let updater_phase = self.updater_rx.borrow().clone();
        let auth_state = self.auth_rx.borrow().clone();
        let entitlements = self.entitlements_rx.borrow().clone();
        let downloads = self.downloads_rx.borrow().clone();
        let ai_state = self.ai_state_rx.borrow().clone();

        let settings_ctx = SettingsContext {
            services: &self.services,
            updater: &self.services.updater,
            updater_phase: &updater_phase,
            auth_state: &auth_state,
            entitlements: entitlements.as_ref(),
            downloads: downloads.as_ref(),
            ai_state: &ai_state,
            tr,
            viewport: window.viewport(),
        };
        let settings_events = self.settings_modal.drain_events(&settings_ctx);
        for ev in settings_events {
            match ev {
                SettingsEvent::ConfigChanged => {
                    self.sync_theme_and_locale(window, reactive);
                    theme = self.host.current_theme(reactive);
                    self.chrome_dirty = true;
                }
                SettingsEvent::OpenUrl(url) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::OpenUrl(url));
                }
                SettingsEvent::CopyClipboard(text) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::CopyClipboard(text));
                }
                SettingsEvent::OpenUpdaterDialog => {
                    self.settings_modal.close();
                    self.updater_dialog.open();
                    self.chrome_dirty = true;
                }
                SettingsEvent::Closed => {
                    self.chrome_dirty = true;
                }
            }
        }

        for ev in self.updater_dialog.drain_events() {
            match ev {
                UpdaterDialogEvent::OpenReleasePage(url) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::OpenUrl(url));
                }
                UpdaterDialogEvent::Closed => {
                    self.chrome_dirty = true;
                }
            }
        }

        if self.services.updater.quit_requested() {
            self.pending_commands
                .lock()
                .push(ShellHostCommand::CloseWindow);
        }

        let tr_now = self.host.language.translate();
        let venue_states = self.venue_states_rx.borrow().clone();
        let loaded_venues = venue_states
            .iter()
            .filter(|(_, s)| matches!(s, VenueLoadState::Loaded))
            .count();
        let active_ws_name = self
            .manager
            .entries()
            .iter()
            .find(|e| e.id == *self.manager.active_id())
            .map(|e| e.name.clone())
            .unwrap_or_else(|| SmolStr::new_static("Workspace 1"));

        let titlebar_state = TitleBarState {
            active_workspace_name: active_ws_name,
            loaded_venues,
            total_venues: VenueId::ALL.len(),
            update_badge: updater_phase
                .shows_titlebar_badge()
                .then(|| updater_phase.version_label())
                .flatten(),
            is_maximized: self.is_maximized,
            macos_insets: self.macos_insets,
            venues_open: self.venues_popover.is_open(),
            settings_open: self.settings_modal.is_open(),
        };

        let chrome_rebuilt =
            self.chrome_dirty || self.last_titlebar_state.as_ref() != Some(&titlebar_state);
        if chrome_rebuilt {
            self.titlebar
                .rebuild(window, &theme, &titlebar_state, tr_now);
            self.last_titlebar_state = Some(titlebar_state);
            let dir = Arc::clone(&self.services.venue_directory);
            self.venues_popover.rebuild(
                window,
                &theme,
                venue_states.as_ref(),
                &|v| dir.needs_credentials(v),
                tr_now,
            );
            self.chrome_dirty = false;
        }
        if chrome_rebuilt || self.statusbar.popover_dirty() {
            let combined_ws = self.combined_ws_metrics();
            self.statusbar
                .update(window, &theme, &self.cached_sessions, &combined_ws, tr_now);
        }

        let stage_size = window
            .node_geometry(self.middle_stage_node)
            .map(|g| g.world_rect.size)
            .filter(|s| s.width.value() > 1.0 && s.height.value() > 1.0)
            .unwrap_or_else(|| {
                let vp = window.viewport();
                LogicalSize::new(
                    vp.width,
                    px((vp.height.value() - TITLEBAR_HEIGHT - STATUSBAR_HEIGHT).max(120.0)),
                )
            });

        let account_summary = build_peek_account_summary(&auth_state);
        let peek_animating = self.peek_overlay.tick(
            window,
            &theme,
            crate::chrome::PeekTickInput {
                stage_size,
                dt_s,
                entries: self.manager.entries(),
                active_id: Some(self.manager.active_id()),
                account: &account_summary,
                tr: tr_now,
            },
        );

        let settings_ctx_render = SettingsContext {
            services: &self.services,
            updater: &self.services.updater,
            updater_phase: &updater_phase,
            auth_state: &auth_state,
            entitlements: entitlements.as_ref(),
            downloads: downloads.as_ref(),
            ai_state: &ai_state,
            tr: tr_now,
            viewport: window.viewport(),
        };
        self.settings_modal
            .sync(window, reactive, &theme, &settings_ctx_render);

        self.selector_modal
            .tick(window, &theme, &self.services, tr_now, dt_s);

        self.updater_dialog.rebuild(
            window,
            &theme,
            &self.services.updater,
            &updater_phase,
            window.viewport(),
            tr_now,
        );

        peek_animating || self.manager.gallery_phase().is_animating()
    }

    pub fn sync_theme_and_locale(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        let cfg = self.services.config.current();
        let next_theme_cfg = theme_config_from_app_config(&cfg);
        self.host.theme.set_config(reactive, next_theme_cfg);
        self.host.language.set_language(reactive, cfg.locale);
        self.host
            .set_time_zone(reactive, cfg.data_time_zone.utc_offset());

        let cat_fmt = Arc::clone(&self.services.catalog);
        let tr_fmt = self.host.language.translate().clone();
        self.host.set_instrument_formatter(move |sel| {
            let snap = cat_fmt.snapshot();
            format_instrument_label(&snap, sel, &tr_fmt)
        });
        let theme = self.host.current_theme(reactive);
        let _ = window.set_visual_style(self.canvas_node, VisualStyle::default());
        let now_ts = (self.now_fn)();
        self.last_backdrop_bucket = now_ts.as_second().div_euclid(BACKDROP_QUANTIZE_SECS);
        window.set_canvas_backdrop(Some(evaluate_circadian_backdrop(
            now_ts,
            &self.backdrop_tz,
            theme.palette.canvas,
        )));
        self.manager
            .refresh_theme_or_locale(window, reactive, &self.host);
        self.chrome_dirty = true;
    }

    fn on_auth_state_updated(&self, auth: &AuthSessionState) {
        match auth {
            AuthSessionState::SignedIn(identity) => {
                self.host.account.set(Some(identity.user_id.clone()));
                let wallet_kind = match identity.wallet_kind {
                    WalletKind::Ethereum => AccountWalletKind::Ethereum,
                    WalletKind::Solana => AccountWalletKind::Solana,
                };
                let cur = self.services.config.current();
                let needs_update = cur
                    .account
                    .as_ref()
                    .is_none_or(|a| a.user_id != identity.user_id);
                if needs_update {
                    let meta = AccountMeta {
                        user_id: identity.user_id.clone(),
                        wallet_address: identity.wallet_address.clone(),
                        wallet_kind,
                    };
                    let _ = self.services.config.update(|cfg: &mut AppConfig| {
                        cfg.account = Some(meta);
                        Ok(())
                    });
                }
            }
            AuthSessionState::SignedOut
            | AuthSessionState::Invalidated
            | AuthSessionState::RefreshOutcomeUnknown => {
                self.host.account.set(None);
                if self.services.config.current().account.is_some() {
                    let _ = self.services.config.update(|cfg: &mut AppConfig| {
                        cfg.account = None;
                        cfg.avatar = None;
                        Ok(())
                    });
                }
            }
        }
    }

    fn combined_ws_metrics(&self) -> Vec<WsConnectionMetrics> {
        let market = self.market_ws_rx.borrow();
        let kytrix = self.kytrix_ws_rx.borrow();
        let mut out = Vec::with_capacity(market.len() + usize::from(kytrix.is_some()));
        out.extend(market.iter().cloned());
        if let Some(kx) = kytrix.as_ref() {
            out.push(kx.clone());
        }
        out
    }

    fn mount_recovery_dialog(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        let Some(info) = self.services.config_recovery.clone() else {
            return;
        };
        let cat_fmt = Arc::clone(&self.services.catalog);
        let tr_fmt = self.host.language.translate().clone();
        self.host.set_instrument_formatter(move |sel| {
            let snap = cat_fmt.snapshot();
            format_instrument_label(&snap, sel, &tr_fmt)
        });
        let theme = self.host.current_theme(reactive);
        let tr = self.host.language.translate();
        let title = tr.text("startup.config_reset_title");
        let detail = format_smolstr!(
            "{} ({})",
            tr.text("startup.config_reset_title"),
            info.backup_path.display()
        );

        let mut ui = UiContext::new(window, theme);
        let scrim = ui.mount_box(
            self.overlay_root,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .fill()
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(ui::color::Color::rgba8(4, 5, 8, 138)),
        );
        ui.set_z_index(scrim, 250);
        let card = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(420.0))
                    .padding(LogicalEdges::all(px(16.0)))
                    .gap(px(0.0), px(12.0)),
            )
            .z_index(251)
            .mount(&mut ui, scrim);
        ui.mount_text(
            card,
            title,
            TextRole::Heading,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ui.mount_text(
            card,
            detail,
            TextRole::Body,
            ui.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        let footer = ui.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end(),
            VisualStyle::default(),
        );
        let dismiss = Rc::clone(&self.recovery_dismiss_requested);
        Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .mount_with(&mut ui, footer, move || {
                dismiss.set(true);
            });
        self.recovery_modal_node = Some(scrim);
    }

    pub fn shutdown(&mut self) {
        let doc = self.manager.snapshot_document();
        let _ = self.workspace_store.schedule_save(doc);
        let store = Arc::clone(&self.workspace_store);
        let _ = self.services.runtime.block_on(store.flush());
        self.services.updater.shutdown();
        if let Some(transport) = &self.services.transport {
            let t = Arc::clone(transport);
            self.services
                .runtime
                .block_on(t.shutdown(Duration::from_secs(2)));
        }
    }
}

fn build_peek_account_summary(auth: &AuthSessionState) -> PeekAccountSummary {
    match auth {
        AuthSessionState::SignedIn(id) => PeekAccountSummary {
            signed_in: true,
            short_address: Some(shorten_wallet_address(
                id.wallet_kind,
                id.wallet_address.as_str(),
            )),
            plan_label: Some(match id.plan {
                PlanCode::Free => SmolStr::new_static("Free"),
                PlanCode::Plus => SmolStr::new_static("Plus"),
                PlanCode::Pro => SmolStr::new_static("Pro"),
            }),
        },
        _ => PeekAccountSummary {
            signed_in: false,
            short_address: None,
            plan_label: None,
        },
    }
}

fn digit_shortcut_index(code: KeyCode) -> Option<usize> {
    match code {
        KeyCode::Digit1 => Some(0),
        KeyCode::Digit2 => Some(1),
        KeyCode::Digit3 => Some(2),
        KeyCode::Digit4 => Some(3),
        KeyCode::Digit5 => Some(4),
        KeyCode::Digit6 => Some(5),
        KeyCode::Digit7 => Some(6),
        KeyCode::Digit8 => Some(7),
        KeyCode::Digit9 => Some(8),
        _ => None,
    }
}
