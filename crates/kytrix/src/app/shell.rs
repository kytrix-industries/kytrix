use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use config::{
    hub::VenuesSnapshot,
    schema::{AccountMeta, AccountWalletKind, AppConfig},
};
use data_core::download::DownloadTask;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::session::{AuthSessionState, SessionEntitlements, WalletKind};
use market_model::{
    error::VenueLoadState,
    venue::{VenueId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    app::{LocalLayer, Window},
    controls::{
        button::{Button, ButtonTone},
        feedback::{ToastHost, ToastItem, ToastTone},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::{InputKind, KeyCode, KeyState, Modifiers},
    kit::context::UiContext,
    math::{LogicalEdges, px},
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{TextRole, ThemeSignal},
    tree::NodeId,
};
use widget::{
    follow::FollowMissingTabPolicy,
    pane::workspace::WorkspaceManager,
    persistence::{WorkspaceId, WorkspaceStore, WorkspacesDocument},
    registry::WidgetRegistry,
    services::{
        InstrumentPickedCallback, InstrumentPickerRequest, PickerHandle, VenueHostRequest,
        WidgetHost,
    },
};

use crate::{
    app::{
        ai_runtime::AiModelRuntimeState,
        services::{ShellServices, theme_config_from_app_config},
    },
    chrome::{
        backdrop::CircadianBackdropController,
        connection_center::ConnectionCenterAction,
        credentials_modal::{CredentialsModalEvent, LongbridgeCredentialsModal},
        statusbar::{STATUSBAR_HEIGHT, StatusBar, StatusBarSources},
        titlebar::{TITLEBAR_HEIGHT, TitleBar, TitleBarAction, TitleBarState},
        workspace_popover::{WorkspacePopover, WorkspacePopoverAction, WorkspacePopoverInput},
    },
    selector::{
        modal::InstrumentSelectorModal,
        venue_connect::{SelectorShellRequest, resolve_venue_route_label},
    },
    settings::{
        modal::{SettingsContext, SettingsEvent, SettingsModal},
        search::SettingsPageId,
    },
    updater::{
        controller::UpdaterPhase,
        dialog::{UpdaterDialog, UpdaterDialogEvent},
    },
};

const WORKSPACE_SAVE_DEBOUNCE: Duration = Duration::from_millis(350);
pub const WORKSPACE_INSET_X_PX: f32 = 4.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellHostCommand {
    OpenUrl(SmolStr),
    CopyClipboard(SmolStr),
    Minimize,
    ToggleMaximize,
    CloseWindow,
}

struct PendingPickerRequest {
    request: InstrumentPickerRequest,
    callback: InstrumentPickedCallback,
    cancelled: Arc<AtomicBool>,
}

type PendingPickerQueue = Rc<RefCell<Vec<PendingPickerRequest>>>;
type PendingCommandQueue = Arc<parking_lot::Mutex<Vec<ShellHostCommand>>>;
type PendingVenueRequestQueue = Rc<RefCell<Vec<VenueHostRequest>>>;

pub struct ShellApp {
    services: ShellServices,
    registry: WidgetRegistry,
    host: WidgetHost,
    workspace_store: Arc<WorkspaceStore>,
    manager: WorkspaceManager,
    titlebar: TitleBar,
    workspace_popover: WorkspacePopover,
    statusbar: StatusBar,
    backdrop: CircadianBackdropController,
    settings_modal: SettingsModal,
    selector_modal: InstrumentSelectorModal,
    credentials_modal: LongbridgeCredentialsModal,
    active_picker_handle: Option<(PickerHandle, Arc<AtomicBool>)>,
    updater_dialog: UpdaterDialog,
    toast_host: ToastHost,
    recovery_modal: Option<ModalHandle>,
    recovery_dismiss_requested: Rc<Cell<bool>>,
    canvas_node: NodeId,
    workspace_slot_node: NodeId,
    pending_pickers: PendingPickerQueue,
    pending_commands: PendingCommandQueue,
    venue_requests: PendingVenueRequestQueue,
    venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    venues_cfg_rx: watch::Receiver<Arc<VenuesSnapshot>>,
    catalog_gen_rx: watch::Receiver<u64>,
    auth_rx: watch::Receiver<AuthSessionState>,
    entitlements_rx: watch::Receiver<Option<SessionEntitlements>>,
    downloads_rx: watch::Receiver<Arc<[DownloadTask]>>,
    updater_rx: watch::Receiver<UpdaterPhase>,
    ai_state_rx: watch::Receiver<AiModelRuntimeState>,
    manually_disconnected: VenueMask,
    auto_connect_attempted: VenueMask,
    active_workspace_id: WorkspaceId,
    is_maximized: bool,
    macos_traffic_light_inset: Option<u16>,
    workspace_slot_raised: bool,
    last_cursor: ui::style::Cursor,
}

impl ShellApp {
    pub fn mount(
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        services: ShellServices,
        dispatcher: Dispatcher,
        macos_traffic_light_inset: Option<u16>,
    ) -> Self {
        let i18n_store = i18n_locales::catalog::embedded();
        let initial_cfg = services.config.current();
        window.set_locale(Some(initial_cfg.locale.as_str()));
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
            .insert::<dyn market_model::ports::VenueDirectory>(Arc::clone(
                &services.venue_directory,
            ));
        host.services
            .insert::<dyn market_model::ports::CatalogReader>(Arc::clone(&services.catalog));
        host.services
            .insert::<dyn market_model::ports::MarketDataSource>(Arc::clone(&services.market_data));
        host.services
            .insert::<dyn market_model::ports::HyperliquidWalletSource>(Arc::clone(
                &services.hl_wallet,
            ));
        host.services
            .insert::<dyn kytrix_model::ports::KytrixDataSource>(Arc::clone(&services.kytrix_data));
        host.services
            .insert::<dyn kytrix_model::ports::MediaStore>(Arc::clone(&services.media_store));
        host.venue_states
            .sync_from_directory(services.venue_directory.as_ref());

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

        let pending_pickers: PendingPickerQueue = Rc::new(RefCell::new(Vec::new()));
        let pick_q = Rc::clone(&pending_pickers);
        host.set_instrument_picker(move |request, callback| {
            let cancelled = Arc::new(AtomicBool::new(false));
            let cancel_flag = Arc::clone(&cancelled);
            pick_q.borrow_mut().push(PendingPickerRequest {
                request,
                callback,
                cancelled,
            });
            PickerHandle::new(move || {
                cancel_flag.store(true, Ordering::Release);
            })
        });

        let venue_requests: PendingVenueRequestQueue = Rc::new(RefCell::new(Vec::new()));
        let venue_q = Rc::clone(&venue_requests);
        host.set_venue_action_handler(move |request| {
            venue_q.borrow_mut().push(request);
        });

        let registry = widget_registry::catalogue::build_registry().expect("widget registry");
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

        let theme = host.current_theme(reactive);
        let mut backdrop = CircadianBackdropController::new(
            &services.runtime,
            host.dispatcher.clone(),
            Arc::clone(&services.clock),
            services.local_time_zone.clone(),
        );
        backdrop.sync(window, &theme);
        let (canvas_node, titlebar, workspace_slot_node, statusbar, toast_host) = {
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
            let workspace_slot = ui.mount_box(
                canvas,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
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
            let toasts = ToastHost::mount(&mut ui);
            drop(ui);

            let tb = TitleBar::mount(window, title_slot, &theme);
            let net_cfg = Arc::clone(&services.config);
            let net_tr = host.language.translate().clone();
            let network_routes: Arc<dyn Fn(VenueId) -> SmolStr + Send + Sync> =
                Arc::new(move |venue| {
                    let cfg = net_cfg.current();
                    resolve_venue_route_label(venue, &cfg.network, &net_tr)
                });
            let sb = StatusBar::mount(
                window,
                status_slot,
                &theme,
                StatusBarSources {
                    runtime: services.runtime.clone(),
                    dispatcher: host.dispatcher.clone(),
                    market_ws_rx: services.market_ws_metrics.clone(),
                    kytrix_ws_rx: services.kytrix_ws_metrics.clone(),
                    venue_states_rx: services.venue_directory.subscribe_states(),
                    venue_directory: Arc::clone(&services.venue_directory),
                    network_routes,
                    clock: Arc::clone(&services.clock),
                },
            );
            (canvas, tb, workspace_slot, sb, toasts)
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

        let active_workspace_id = manager.active_id().clone();
        let workspace_popover = WorkspacePopover::mount();
        let settings_modal = SettingsModal::new();
        let selector_modal = InstrumentSelectorModal::new();
        let mut credentials_modal = LongbridgeCredentialsModal::new();
        credentials_modal.set_dispatcher(host.dispatcher.clone());
        let updater_dialog = UpdaterDialog::new();

        let venue_states_rx = services.venue_directory.subscribe_states();
        let venues_cfg_rx = services.config.subscribe_venues();
        let catalog_gen_rx = services.catalog.subscribe_generation();
        let auth_rx = services.auth.subscribe_session();
        let entitlements_rx = services.kytrix_data.subscribe_entitlements();
        let downloads_rx = services.downloads.subscribe();
        let updater_rx = services.updater.subscribe();
        let ai_state_rx = services.ai_translator.subscribe();

        let mut app = Self {
            services,
            registry,
            host,
            workspace_store,
            manager,
            titlebar,
            workspace_popover,
            statusbar,
            backdrop,
            settings_modal,
            selector_modal,
            credentials_modal,
            active_picker_handle: None,
            updater_dialog,
            toast_host,
            recovery_modal: None,
            recovery_dismiss_requested: Rc::new(Cell::new(false)),
            canvas_node,
            workspace_slot_node,
            pending_pickers,
            pending_commands,
            venue_requests,
            venue_states_rx,
            venues_cfg_rx,
            catalog_gen_rx,
            auth_rx,
            entitlements_rx,
            downloads_rx,
            updater_rx,
            ai_state_rx,
            manually_disconnected: VenueMask::EMPTY,
            auto_connect_attempted: VenueMask::EMPTY,
            active_workspace_id,
            is_maximized: false,
            macos_traffic_light_inset,
            workspace_slot_raised: false,
            last_cursor: ui::style::Cursor::Default,
        };

        if app.services.config_recovery.is_some() {
            app.mount_recovery_dialog(window, reactive);
        }
        app.reconcile_workspace_venues();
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

    pub fn workspace_popover(&self) -> &WorkspacePopover {
        &self.workspace_popover
    }

    pub fn workspace_popover_mut(&mut self) -> &mut WorkspacePopover {
        &mut self.workspace_popover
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

    pub fn credentials_modal(&self) -> &LongbridgeCredentialsModal {
        &self.credentials_modal
    }

    pub fn credentials_modal_mut(&mut self) -> &mut LongbridgeCredentialsModal {
        &mut self.credentials_modal
    }

    pub const fn manually_disconnected(&self) -> VenueMask {
        self.manually_disconnected
    }

    pub const fn auto_connect_attempted(&self) -> VenueMask {
        self.auto_connect_attempted
    }

    pub fn titlebar(&self) -> &TitleBar {
        &self.titlebar
    }

    pub const fn workspace_slot_node(&self) -> NodeId {
        self.workspace_slot_node
    }

    pub fn has_recovery_alert(&self) -> bool {
        self.recovery_modal.is_some()
    }

    pub fn dismiss_recovery_alert(&mut self, window: &mut Window) {
        if let Some(handle) = self.recovery_modal.take() {
            let _ = handle.dismiss(window);
        }
    }

    pub fn current_cursor(&self) -> ui::style::Cursor {
        self.last_cursor
    }

    pub fn has_blocking_overlay(&self) -> bool {
        self.workspace_popover.is_open()
            || self.statusbar.sessions_popover_open()
            || self.statusbar.connection_popover_open()
            || self.settings_modal.is_open()
            || self.selector_modal.is_open()
            || self.credentials_modal.is_open()
            || self.updater_dialog.is_open()
            || self.recovery_modal.is_some()
    }

    pub fn set_maximized(&mut self, maximized: bool) {
        self.is_maximized = maximized;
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
        match input {
            InputKind::PointerMove { .. }
            | InputKind::PointerEnter { .. }
            | InputKind::PointerDown { .. }
            | InputKind::PointerUp { .. }
            | InputKind::PointerCancel => {
                self.last_cursor = outcome.cursor;
            }
            InputKind::PointerLeave if window.pointer_capture().is_none() => {
                self.last_cursor = ui::style::Cursor::Default;
            }
            InputKind::WindowFocusChanged { focused: false } => {
                self.manager
                    .stage_mut()
                    .cancel_active_drag(window, reactive, &self.host);
                self.last_cursor = ui::style::Cursor::Default;
            }
            _ => {}
        }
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
            if self.credentials_modal.handle_escape() {
                return true;
            }
            if window.open_overlay_count() > 1 {
                return false;
            }
            if self.credentials_modal.is_open() {
                return false;
            }
            if self.recovery_modal.is_some() {
                self.dismiss_recovery_alert(window);
                return true;
            }
            if self.updater_dialog.handle_escape() {
                return true;
            }
            if self.selector_modal.is_open() {
                self.selector_modal.handle_key(KeyCode::Escape);
                return true;
            }
            if self.settings_modal.handle_escape() {
                return true;
            }
            if self.workspace_popover.handle_escape() {
                return true;
            }
            if self.statusbar.sessions_popover_open() || self.statusbar.connection_popover_open() {
                self.statusbar.close_popovers();
                return true;
            }
            if self.manager.is_dragging() {
                self.manager
                    .stage_mut()
                    .cancel_active_drag(window, reactive, &self.host);
                self.last_cursor = ui::style::Cursor::Default;
                return true;
            }
            return false;
        }

        if !self.credentials_modal.is_open()
            && !self.settings_modal.is_open()
            && !self.updater_dialog.is_open()
            && self.selector_modal.is_open()
            && self.selector_modal.handle_key(code)
        {
            return true;
        }

        if !self.credentials_modal.is_open()
            && modifiers.primary_command()
            && code == KeyCode::Comma
        {
            if self.settings_modal.is_open() {
                self.settings_modal.close();
            } else {
                self.workspace_popover.close();
                self.statusbar.close_popovers();
                self.settings_modal.open(SettingsPageId::Appearance);
            }
            return true;
        }

        if modifiers.primary_command()
            && !self.credentials_modal.is_open()
            && !self.settings_modal.is_open()
            && !self.selector_modal.is_open()
            && !self.updater_dialog.is_open()
            && !self.workspace_popover.has_active_form()
            && let Some(idx) = digit_shortcut_index(code)
            && let Some(entry) = self.manager.entries().get(idx).cloned()
        {
            self.workspace_popover.close();
            if self.manager.switch_workspace(
                &entry.id,
                window,
                reactive,
                &self.registry,
                &self.host,
            ) {
                self.active_workspace_id = self.manager.active_id().clone();
                self.on_workspace_switched();
            }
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

        let venue_states_changed = self.venue_states_rx.has_changed().unwrap_or(false);
        let venues_cfg_changed = self.venues_cfg_rx.has_changed().unwrap_or(false);
        if venue_states_changed || venues_cfg_changed {
            let _ = self.venue_states_rx.borrow_and_update();
            let _ = self.venues_cfg_rx.borrow_and_update();
            self.sync_venue_tracker();
        }
        if self.catalog_gen_rx.has_changed().unwrap_or(false) {
            let _ = self.catalog_gen_rx.borrow_and_update();
            self.host.catalog.bump();
        }
        if self.auth_rx.has_changed().unwrap_or(false) {
            let auth = self.auth_rx.borrow_and_update().clone();
            self.on_auth_state_updated(&auth);
        }

        self.manager
            .tick_pending(window, reactive, &self.registry, &self.host);

        let current_ws_id = self.manager.active_id().clone();
        if current_ws_id != self.active_workspace_id {
            self.active_workspace_id = current_ws_id;
            self.on_workspace_switched();
        }

        let want_raised = self.manager.is_drag_visual_active();
        if want_raised != self.workspace_slot_raised {
            self.workspace_slot_raised = want_raised;
            window.set_local_layer(
                self.workspace_slot_node,
                if want_raised {
                    LocalLayer::Overlay
                } else {
                    LocalLayer::Base
                },
            );
        }
        if self.manager.drag_state(window).phase.is_dragging() {
            self.last_cursor = ui::style::Cursor::Grabbing;
        }

        if self
            .active_picker_handle
            .as_ref()
            .is_some_and(|(_, cancelled)| cancelled.load(Ordering::Acquire))
        {
            self.active_picker_handle = None;
        }

        let queued_pickers: Vec<_> = self.pending_pickers.borrow_mut().drain(..).collect();
        for pending in queued_pickers {
            if pending.cancelled.load(Ordering::Acquire) {
                continue;
            }
            let tr = self.host.language.translate();
            let handle =
                self.selector_modal
                    .open(pending.request, pending.callback, &self.services, tr);
            self.active_picker_handle = Some((handle, pending.cancelled));
        }

        let mut theme = self.host.current_theme(reactive);
        let tr = self.host.language.translate().clone();

        let _ = self
            .workspace_popover
            .process_events(window, self.manager.entries(), &tr);

        for action in self.titlebar.drain_actions() {
            match action {
                TitleBarAction::ToggleWorkspaces => {
                    let next = !self.workspace_popover.is_open();
                    self.statusbar.close_popovers();
                    self.workspace_popover.set_open(next);
                }
                TitleBarAction::OpenUpdater => {
                    self.workspace_popover.close();
                    self.statusbar.close_popovers();
                    self.updater_dialog.open();
                }
                TitleBarAction::OpenSettings => {
                    if self.settings_modal.is_open() {
                        self.settings_modal.close();
                    } else {
                        self.workspace_popover.close();
                        self.statusbar.close_popovers();
                        self.settings_modal.open(SettingsPageId::Appearance);
                    }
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

        if self.statusbar.popover_dirty()
            && (self.statusbar.sessions_popover_open() || self.statusbar.connection_popover_open())
        {
            self.workspace_popover.close();
        }

        for action in self.statusbar.drain_actions() {
            match action {
                ConnectionCenterAction::Connect(venue) => {
                    self.connect_venue(venue, true);
                }
                ConnectionCenterAction::CancelLoad(venue) => {
                    self.services.venue_directory.cancel_load(venue);
                }
                ConnectionCenterAction::Refresh(venue) => {
                    self.spawn_load_venue(venue);
                }
                ConnectionCenterAction::Disconnect(venue) => {
                    self.disconnect_venue(venue);
                }
                ConnectionCenterAction::ConfigureCredentials(venue) => {
                    self.statusbar.close_popovers();
                    if venue == VenueId::Longbridge {
                        self.credentials_modal.open(&self.services, true);
                    }
                }
                ConnectionCenterAction::OpenNetworkSettings => {
                    self.statusbar.close_popovers();
                    self.settings_modal.open(SettingsPageId::ProxyRoutes);
                }
                ConnectionCenterAction::OpenVenueSettings => {
                    self.statusbar.close_popovers();
                    self.settings_modal.open(SettingsPageId::MarketSources);
                }
            }
        }

        let venue_reqs: Vec<VenueHostRequest> =
            self.venue_requests.borrow_mut().drain(..).collect();
        for req in venue_reqs {
            match req {
                VenueHostRequest::Connect(venue) => {
                    self.connect_venue(venue, false);
                }
                VenueHostRequest::ConfigureCredentials(venue) => {
                    if venue == VenueId::Longbridge {
                        self.credentials_modal.open(&self.services, true);
                    }
                }
                VenueHostRequest::OpenConnectionCenter => {
                    self.workspace_popover.close();
                    if !self.statusbar.connection_popover_open() {
                        self.statusbar.toggle_connection_popover();
                    }
                }
            }
        }

        for action in self.workspace_popover.drain_actions() {
            match action {
                WorkspacePopoverAction::SwitchWorkspace(id) => {
                    if self.manager.switch_workspace(
                        &id,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    ) {
                        self.active_workspace_id = self.manager.active_id().clone();
                        self.on_workspace_switched();
                    }
                }
                WorkspacePopoverAction::AddWorkspace(name) => {
                    if self
                        .manager
                        .add_workspace(name, window, reactive, &self.registry, &self.host)
                        .is_ok()
                    {
                        self.active_workspace_id = self.manager.active_id().clone();
                        self.on_workspace_switched();
                    }
                }
                WorkspacePopoverAction::RenameWorkspace(id, name) => {
                    let _ = self.manager.rename_workspace(&id, name.as_str());
                }
                WorkspacePopoverAction::DeleteWorkspace(id) => {
                    if self.manager.delete_workspace(
                        &id,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    ) {
                        let next_ws = self.manager.active_id().clone();
                        if next_ws != self.active_workspace_id {
                            self.active_workspace_id = next_ws;
                            self.on_workspace_switched();
                        }
                    }
                }
            }
        }

        let updater_phase = self.updater_rx.borrow_and_update().clone();
        let auth_state = self.auth_rx.borrow().clone();
        let entitlements = self.entitlements_rx.borrow_and_update().clone();
        let downloads = self.downloads_rx.borrow_and_update().clone();
        let ai_state = self.ai_state_rx.borrow_and_update().clone();

        let settings_ctx = SettingsContext {
            services: &self.services,
            updater: &self.services.updater,
            updater_phase: &updater_phase,
            auth_state: &auth_state,
            entitlements: entitlements.as_ref(),
            downloads: downloads.as_ref(),
            ai_state: &ai_state,
            tr: &tr,
            viewport: window.viewport(),
        };
        let settings_events = self.settings_modal.drain_events(&settings_ctx);
        for ev in settings_events {
            match ev {
                SettingsEvent::ConfigChanged => {
                    self.sync_theme_and_locale(window, reactive);
                    theme = self.host.current_theme(reactive);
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
                }
                SettingsEvent::OpenLongbridgeCredentials => {
                    self.credentials_modal.open(&self.services, false);
                }
                SettingsEvent::NotifyError { title, detail } => {
                    let mut item = ToastItem::new(ToastTone::Danger, title);
                    if let Some(d) = detail {
                        item = item.detail(d);
                    }
                    self.toast_host.push(window, item, &theme);
                }
                SettingsEvent::Closed => {}
            }
        }

        for ev in self.credentials_modal.drain_events() {
            match ev {
                CredentialsModalEvent::Saved { auto_connect } => {
                    self.services.config.bump_venue_credentials();
                    self.sync_venue_tracker();
                    self.host.venue_states.bump();
                    if auto_connect {
                        self.manually_disconnected.remove(VenueId::Longbridge);
                        self.auto_connect_attempted.insert(VenueId::Longbridge);
                        self.spawn_load_venue(VenueId::Longbridge);
                    }
                }
                CredentialsModalEvent::Error { title, detail } => {
                    let mut item = ToastItem::new(ToastTone::Danger, title);
                    if let Some(d) = detail {
                        item = item.detail(d);
                    }
                    self.toast_host.push(window, item, &theme);
                }
                CredentialsModalEvent::Closed => {}
            }
        }

        for ev in self.updater_dialog.drain_events() {
            match ev {
                UpdaterDialogEvent::OpenReleasePage(url) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::OpenUrl(url));
                }
                UpdaterDialogEvent::Closed => {}
            }
        }

        if self.services.updater.quit_requested() {
            self.pending_commands
                .lock()
                .push(ShellHostCommand::CloseWindow);
        }

        self.backdrop.sync(window, &theme);

        let tr_now = self.host.language.translate().clone();
        let active_ws_name = self
            .manager
            .entries()
            .iter()
            .find(|e| e.id == *self.manager.active_id())
            .map(|e| e.name.clone())
            .unwrap_or_else(|| SmolStr::new_static("Workspace 1"));

        let titlebar_state = TitleBarState {
            active_workspace_name: active_ws_name,
            update_badge: updater_phase
                .shows_titlebar_badge()
                .then(|| updater_phase.version_label())
                .flatten(),
            is_maximized: self.is_maximized,
            macos_traffic_light_inset: self.macos_traffic_light_inset,
            workspaces_open: self.workspace_popover.is_open(),
            settings_open: self.settings_modal.is_open(),
        };

        self.titlebar.sync(window, &theme, &titlebar_state, &tr_now);
        self.statusbar.sync(window, &theme, &tr_now);

        self.workspace_popover.sync(
            window,
            &theme,
            WorkspacePopoverInput {
                viewport: window.viewport(),
                anchor: self.titlebar.workspace_trigger_node(),
                entries: self.manager.entries(),
                active_id: Some(self.manager.active_id()),
                tr: &tr_now,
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
            tr: &tr_now,
            viewport: window.viewport(),
        };
        self.settings_modal
            .sync(window, reactive, &theme, &settings_ctx_render);

        self.selector_modal
            .tick(window, &theme, &self.services, &tr_now, dt_s);
        for req in self.selector_modal.drain_shell_requests() {
            match req {
                SelectorShellRequest::ConnectVenue(venue) => {
                    self.connect_venue(venue, false);
                }
                SelectorShellRequest::CancelVenue(venue) => {
                    self.services.venue_directory.cancel_load(venue);
                }
                SelectorShellRequest::ConfigureCredentials(venue) => {
                    if venue == VenueId::Longbridge {
                        self.credentials_modal.open(&self.services, true);
                    }
                }
                SelectorShellRequest::OpenProxySettings => {
                    self.settings_modal.open(SettingsPageId::ProxyRoutes);
                }
            }
        }
        if !self.selector_modal.is_open() {
            self.active_picker_handle = None;
        }

        self.credentials_modal
            .sync(window, &theme, &self.services, &tr_now);

        self.updater_dialog.rebuild(
            window,
            &theme,
            &self.services.updater,
            &updater_phase,
            window.viewport(),
            &tr_now,
        );

        self.toast_host.tick(window, window.clock_s(), &theme);

        self.manager.is_animating(window)
    }

    pub fn reconcile_workspace_venues(&mut self) {
        let needed = self
            .manager
            .active_referenced_venues()
            .difference(self.manually_disconnected)
            .difference(self.auto_connect_attempted);
        for venue in needed.iter() {
            let state = self.services.venue_directory.venue_state(venue);
            if matches!(state, VenueLoadState::Unloaded)
                && !self.services.venue_directory.needs_credentials(venue)
            {
                self.auto_connect_attempted.insert(venue);
                self.spawn_load_venue(venue);
            }
        }
    }

    fn on_workspace_switched(&mut self) {
        for venue in VenueId::ALL {
            if matches!(
                self.services.venue_directory.venue_state(venue),
                VenueLoadState::Unloaded
            ) {
                self.auto_connect_attempted.remove(venue);
            }
        }
        self.reconcile_workspace_venues();
    }

    fn sync_venue_tracker(&self) {
        let snap = self.venue_states_rx.borrow();
        let dir = &self.services.venue_directory;
        self.host
            .venue_states
            .sync_from_snapshot(snap.as_ref(), |v| dir.needs_credentials(v));
    }

    fn connect_venue(&mut self, venue: VenueId, close_popovers: bool) {
        self.manually_disconnected.remove(venue);
        if self.services.venue_directory.needs_credentials(venue) {
            if close_popovers {
                self.statusbar.close_popovers();
            }
            if venue == VenueId::Longbridge {
                self.credentials_modal.open(&self.services, true);
            }
        } else {
            self.auto_connect_attempted.insert(venue);
            self.spawn_load_venue(venue);
        }
    }

    fn disconnect_venue(&mut self, venue: VenueId) {
        self.manually_disconnected.insert(venue);
        self.spawn_disconnect_venue(venue);
    }

    fn spawn_load_venue(&self, venue: VenueId) {
        let dir = Arc::clone(&self.services.venue_directory);
        let disp = self.host.dispatcher.clone();
        self.services.runtime.spawn(async move {
            let _ = dir.load(venue).await;
            disp.wake();
        });
    }

    fn spawn_disconnect_venue(&self, venue: VenueId) {
        let dir = Arc::clone(&self.services.venue_directory);
        let disp = self.host.dispatcher.clone();
        self.services.runtime.spawn(async move {
            dir.disconnect(venue).await;
            disp.wake();
        });
    }

    pub fn sync_theme_and_locale(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        let cfg = self.services.config.current();
        let next_theme_cfg = theme_config_from_app_config(&cfg);
        self.host.theme.set_config(reactive, next_theme_cfg);
        self.host.language.set_language(reactive, cfg.locale);
        window.set_locale(Some(cfg.locale.as_str()));
        self.host
            .set_time_zone(reactive, cfg.data_time_zone.utc_offset());

        let theme = self.host.current_theme(reactive);
        let _ = window.set_visual_style(self.canvas_node, VisualStyle::default());
        self.backdrop.sync(window, &theme);
        self.manager
            .refresh_theme_or_locale(window, reactive, &self.host);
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

    fn mount_recovery_dialog(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        let Some(info) = self.services.config_recovery.clone() else {
            return;
        };
        let theme = self.host.current_theme(reactive);
        let tr = self.host.language.translate();
        let title = tr.text("startup.config_reset_title");
        let detail = format_smolstr!(
            "{} ({})",
            tr.text("startup.config_reset_title"),
            info.backup_path.display()
        );

        let mut ui = UiContext::new(window, theme);
        let dismiss_on_overlay = Rc::clone(&self.recovery_dismiss_requested);
        let handle = ModalShell::new(title)
            .preset(ModalPreset::Confirm)
            .show_footer(true)
            .mount(
                &mut ui,
                Some(Box::new(move |_, _| {
                    dismiss_on_overlay.set(true);
                })),
            );
        ui.mount_text(
            handle.body(),
            detail,
            TextRole::Body,
            ui.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        let footer = handle.footer().expect("recovery dialog footer");
        let dismiss = Rc::clone(&self.recovery_dismiss_requested);
        Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .mount_with(&mut ui, footer, move || {
                dismiss.set(true);
            });
        self.recovery_modal = Some(handle);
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
