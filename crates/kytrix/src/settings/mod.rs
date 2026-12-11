pub mod about;
pub mod account;
pub mod ai_models;
pub mod appearance;
pub mod network;
pub mod search;
pub mod venues;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use config::AppConfig;
use data_core::DownloadTask;
use i18n::{Locale, Translate};
use kytrix_model::{AccountIdentity, AuthSessionState, SessionEntitlements};
use smol_str::SmolStr;
use ui_core::{
    app::Window,
    event::{KeyCode, Modifiers},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalSize, px},
    reactive::{ReactiveRuntime, ScopeId, Signal},
    style::{Cursor, LayoutStyle, VisualStyle},
    tree::{DirtyFlags, FocusPolicy, NodeId},
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge},
        input::TextInput,
        navigation::ScrollArea,
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{OverlayDirection, OverlayTransition, wire_click_handler},
        surface::{ContentBox, GlassOverlay, Separator},
    },
    theme::{ControlSize, Density, MarketColorScheme, SurfaceRole, TextRole, Theme},
};
use zeroize::Zeroizing;

use crate::{
    app::{ai_runtime::AiModelRuntimeState, services::ShellServices},
    settings::search::{SETTINGS_NAV_ITEMS, SettingsPageId, SettingsSection},
    updater::{UpdaterController, UpdaterPhase},
};

const MODAL_Z_INDEX: i32 = 220;
const SUBMODAL_Z_INDEX: i32 = 230;

const ALL_SECTIONS: [SettingsSection; 5] = [
    SettingsSection::General,
    SettingsSection::Ai,
    SettingsSection::Network,
    SettingsSection::MarketSources,
    SettingsSection::System,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingsEvent {
    ConfigChanged,
    OpenUrl(SmolStr),
    CopyClipboard(SmolStr),
    OpenUpdaterDialog,
    Closed,
}

pub struct SettingsContext<'a> {
    pub services: &'a ShellServices,
    pub updater: &'a UpdaterController,
    pub updater_phase: &'a UpdaterPhase,
    pub auth_state: &'a AuthSessionState,
    pub entitlements: Option<&'a SessionEntitlements>,
    pub downloads: &'a [DownloadTask],
    pub ai_state: &'a AiModelRuntimeState,
    pub tr: &'a Translate,
    pub viewport: LogicalSize,
}

pub(super) type ActionQueue = Rc<RefCell<Vec<SettingsAction>>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FocusedField {
    Search,
    ModelDir,
    ProxyName,
    ProxyHost,
    ProxyPort,
    ProxyUsername,
    ProxyPassword,
    LongbridgeAppKey,
    LongbridgeAppSecret,
    LongbridgeAccessToken,
}

pub(super) struct FocusRegistry {
    pub active: Option<FocusedField>,
    pub nodes: Vec<(FocusedField, NodeId)>,
}

impl FocusRegistry {
    fn new(active: Option<FocusedField>) -> Self {
        Self {
            active,
            nodes: Vec::with_capacity(8),
        }
    }

    pub fn register(&mut self, field: FocusedField, node: NodeId) {
        self.nodes.push((field, node));
    }

    pub fn is_focused(&self, field: FocusedField) -> bool {
        self.active == Some(field)
    }
}

#[derive(Clone, Debug)]
pub(super) enum SettingsAction {
    CloseModal,
    SelectPage(SettingsPageId),
    SetSearchQuery(SmolStr),
    FocusField(FocusedField),
    DismissSubModal,
    Appearance(appearance::AppearanceAction),
    Ai(ai_models::AiAction),
    Network(network::NetworkAction),
    Venue(venues::VenueAction),
    Account(account::AccountAction),
    About(about::AboutAction),
}

pub(super) enum AsyncResult {
    ProxyPasswordLoaded {
        name: SmolStr,
        password: Option<Zeroizing<String>>,
    },
    ProxySaved {
        error: Option<SmolStr>,
    },
    ProxyDeleted {
        error: Option<SmolStr>,
    },
    LongbridgeSecretsLoaded {
        app_key: Option<Zeroizing<String>>,
        app_secret: Option<Zeroizing<String>>,
        access_token: Option<Zeroizing<String>>,
    },
    LongbridgeCredentialsSaved {
        error: Option<SmolStr>,
    },
    LongbridgeCredentialsCleared {
        error: Option<SmolStr>,
    },
    ModelDeleted {
        model_id: SmolStr,
        error: Option<SmolStr>,
    },
    ModelLoadFinished {
        error: Option<SmolStr>,
    },
    ModelDownloadEnqueued {
        error: Option<SmolStr>,
    },
    LoginFlowStarted {
        authorize_url: SmolStr,
    },
    LoginCompleted(Result<AccountIdentity, SmolStr>),
    DashboardUrlReady(Result<SmolStr, SmolStr>),
    SignOutCompleted(Result<(), SmolStr>),
}

pub(super) enum SubModal {
    ProxyEditor(network::ProxyEditorDraft),
    DeleteProxyConfirm { name: SmolStr },
    LongbridgeCredentials(venues::LongbridgeCredentialsDraft),
    ClearLongbridgeConfirm,
    SignInWaiting,
    SignOutConfirm,
    SaveError { message: SmolStr },
}

#[derive(PartialEq)]
struct AccountCardKey {
    selected: bool,
    auth_state: AuthSessionState,
    entitlements: Option<SessionEntitlements>,
    avatar: Option<String>,
}

#[derive(PartialEq)]
enum DynamicPageKey {
    TimeZone(config::DataTimeZone),
    AiTranslation {
        config: AppConfig,
        downloads: Vec<DownloadTask>,
        ai_state: AiModelRuntimeState,
        rev: u64,
    },
    ProxyServers {
        config: AppConfig,
        rev: u64,
    },
    ProxyRoutes {
        config: AppConfig,
        rev: u64,
    },
    MarketSources {
        config: AppConfig,
    },
    Account {
        auth_state: AuthSessionState,
        entitlements: Option<SessionEntitlements>,
        avatar: Option<String>,
        rev: u64,
    },
}

enum ActivePageView {
    Appearance(appearance::AppearanceView),
    About(about::AboutView),
    Dynamic {
        page: SettingsPageId,
        key: DynamicPageKey,
    },
}

struct NavRowHandle {
    page: SettingsPageId,
    section: SettingsSection,
    row: NodeId,
    icon_node: NodeId,
    label_node: NodeId,
}

struct SidebarShellNodes {
    search_input_node: NodeId,
    nav_scroll: NodeId,
    nav_sections: Vec<(SettingsSection, NodeId)>,
    nav_rows: Vec<NavRowHandle>,
    empty_box: NodeId,
    account_card_slot: NodeId,
}

struct SettingsShell {
    scrim: NodeId,
    modal: NodeId,
    shell_key: (MarketColorScheme, Density, Locale),
    viewport_sig: Signal<LogicalSize>,
    active_page_sig: Signal<SettingsPageId>,
    search_query_sig: Signal<SmolStr>,
    reduce_motion_sig: Signal<bool>,
    search_input_node: NodeId,
    nav_scroll: NodeId,
    account_card_slot: NodeId,
    account_card_key: Option<AccountCardKey>,
    body_scroll: NodeId,
    body_inner: NodeId,
    active_view: Option<ActivePageView>,
    submodal_slot: NodeId,
    rendered_submodal_rev: Option<u64>,
}

pub struct SettingsModal {
    root: NodeId,
    open: bool,
    active_page: SettingsPageId,
    search_query: SmolStr,
    actions: ActionQueue,
    pending_events: Vec<SettingsEvent>,
    pending_cancel_login: bool,
    async_tx: Sender<AsyncResult>,
    async_rx: Receiver<AsyncResult>,
    sub_modal: Option<SubModal>,
    ai_state: ai_models::AiModelsState,
    network_state: network::NetworkState,
    account_state: account::AccountState,
    avatar_cache: account::AvatarImageCache,
    focused_field: Option<FocusedField>,
    focus_nodes: Vec<(FocusedField, NodeId)>,
    saved_nav_scroll: LogicalPoint,
    saved_body_scroll: LogicalPoint,
    ai_rev: u64,
    net_rev: u64,
    acc_rev: u64,
    submodal_rev: u64,
    shell: Option<SettingsShell>,
}

impl SettingsModal {
    pub fn mount(window: &mut Window, overlay_root: NodeId) -> Self {
        let root = window
            .tree
            .create_node(
                overlay_root,
                ui_core::tree::NodeKind::Box,
                std::rc::Rc::new(LayoutStyle::default().absolute().inset_all(px(0.0))),
                VisualStyle::default_arc(),
            )
            .expect("settings modal requires live overlay root");
        if let Ok(rare) = window.tree.rare_mut(root) {
            rare.z_index = MODAL_Z_INDEX;
            rare.pointer_transparent = true;
        }
        let (async_tx, async_rx) = mpsc::channel();
        Self {
            root,
            open: false,
            active_page: SettingsPageId::Appearance,
            search_query: SmolStr::new_static(""),
            actions: Rc::new(RefCell::new(Vec::new())),
            pending_events: Vec::new(),
            pending_cancel_login: false,
            async_tx,
            async_rx,
            sub_modal: None,
            ai_state: ai_models::AiModelsState::default(),
            network_state: network::NetworkState::default(),
            account_state: account::AccountState::default(),
            avatar_cache: account::AvatarImageCache::default(),
            focused_field: None,
            focus_nodes: Vec::new(),
            saved_nav_scroll: LogicalPoint::ZERO,
            saved_body_scroll: LogicalPoint::ZERO,
            ai_rev: 0,
            net_rev: 0,
            acc_rev: 0,
            submodal_rev: 0,
            shell: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn active_scrim_node(&self) -> Option<NodeId> {
        self.shell.as_ref().map(|s| s.scrim)
    }

    pub fn active_modal_node(&self) -> Option<NodeId> {
        self.shell.as_ref().map(|s| s.modal)
    }

    pub fn search_input_node(&self) -> Option<NodeId> {
        self.shell.as_ref().map(|s| s.search_input_node)
    }

    pub fn about_spinner_node(&self) -> Option<NodeId> {
        self.shell.as_ref().and_then(|s| match &s.active_view {
            Some(ActivePageView::About(v)) => Some(v.spinner_node()),
            _ => None,
        })
    }

    pub fn open(&mut self, page: SettingsPageId) {
        self.open = true;
        self.active_page = page;
        if page == SettingsPageId::Account {
            self.search_query = SmolStr::new_static("");
        }
        if self.sub_modal.take().is_some() {
            self.submodal_rev = self.submodal_rev.wrapping_add(1);
        }
        if self.ai_state.model_dropdown_open {
            self.ai_state.model_dropdown_open = false;
            self.ai_rev = self.ai_rev.wrapping_add(1);
        }
        if self.network_state.open_dropdown.take().is_some() {
            self.net_rev = self.net_rev.wrapping_add(1);
        }
        if self.account_state.copied_address {
            self.account_state.copied_address = false;
            self.acc_rev = self.acc_rev.wrapping_add(1);
        }
        self.saved_body_scroll = LogicalPoint::ZERO;
    }

    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        if matches!(self.sub_modal, Some(SubModal::SignInWaiting)) {
            self.pending_cancel_login = true;
            self.account_state.login_cancelled = true;
        }
        self.open = false;
        if self.sub_modal.take().is_some() {
            self.submodal_rev = self.submodal_rev.wrapping_add(1);
        }
        self.ai_state.model_dropdown_open = false;
        self.network_state.open_dropdown = None;
        self.focused_field = None;
        self.pending_events.push(SettingsEvent::Closed);
    }

    pub fn active_page(&self) -> SettingsPageId {
        self.active_page
    }

    pub fn set_search_query(&mut self, query: SmolStr) {
        if self.search_query != query {
            self.search_query = query;
        }
    }

    pub fn search_query(&self) -> &str {
        self.search_query.as_str()
    }

    pub fn filtered_pages(&self, tr: &Translate) -> Vec<SettingsPageId> {
        search::filter_nav_items(self.search_query.as_str(), tr)
    }

    pub fn handle_escape(&mut self) -> bool {
        if !self.open {
            return false;
        }
        if let Some(modal) = self.sub_modal.take() {
            if matches!(modal, SubModal::SignInWaiting) {
                self.pending_cancel_login = true;
                self.account_state.login_cancelled = true;
                self.acc_rev = self.acc_rev.wrapping_add(1);
            }
            self.focused_field = None;
            self.submodal_rev = self.submodal_rev.wrapping_add(1);
            return true;
        }
        if self.ai_state.model_dropdown_open {
            self.ai_state.model_dropdown_open = false;
            self.ai_rev = self.ai_rev.wrapping_add(1);
            return true;
        }
        if self.network_state.open_dropdown.is_some() {
            self.network_state.open_dropdown = None;
            self.net_rev = self.net_rev.wrapping_add(1);
            return true;
        }
        self.close();
        true
    }

    pub fn drain_events(&mut self, ctx: &SettingsContext<'_>) -> Vec<SettingsEvent> {
        let mut events = std::mem::take(&mut self.pending_events);

        if self.pending_cancel_login {
            self.pending_cancel_login = false;
            ctx.services.auth.cancel_pending_login();
        }

        self.drain_async_results(&mut events);

        let queued: Vec<SettingsAction> = self.actions.borrow_mut().drain(..).collect();
        for action in queued {
            match action {
                SettingsAction::CloseModal => {
                    self.close();
                    events.append(&mut self.pending_events);
                }
                SettingsAction::SelectPage(page) => {
                    self.active_page = page;
                    if page == SettingsPageId::Account {
                        self.search_query = SmolStr::new_static("");
                    }
                    if self.ai_state.model_dropdown_open {
                        self.ai_state.model_dropdown_open = false;
                        self.ai_rev = self.ai_rev.wrapping_add(1);
                    }
                    if self.network_state.open_dropdown.take().is_some() {
                        self.net_rev = self.net_rev.wrapping_add(1);
                    }
                    if self.account_state.copied_address {
                        self.account_state.copied_address = false;
                        self.acc_rev = self.acc_rev.wrapping_add(1);
                    }
                    self.saved_body_scroll = LogicalPoint::ZERO;
                }
                SettingsAction::SetSearchQuery(query) => {
                    self.search_query = query;
                    self.focused_field = Some(FocusedField::Search);
                    self.sync_active_page_with_filter(ctx.tr);
                }
                SettingsAction::FocusField(field) => {
                    self.focused_field = Some(field);
                }
                SettingsAction::DismissSubModal => {
                    if matches!(self.sub_modal, Some(SubModal::SignInWaiting)) {
                        self.account_state.login_cancelled = true;
                        ctx.services.auth.cancel_pending_login();
                        self.acc_rev = self.acc_rev.wrapping_add(1);
                    }
                    self.sub_modal = None;
                    self.focused_field = None;
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                }
                SettingsAction::Appearance(act) => {
                    if let Err(message) = appearance::apply_action(act, ctx, &mut events) {
                        self.sub_modal = Some(SubModal::SaveError { message });
                        self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    }
                }
                SettingsAction::Ai(act) => {
                    self.ai_rev = self.ai_rev.wrapping_add(1);
                    if let Err(message) = ai_models::apply_action(
                        act,
                        &mut self.ai_state,
                        ctx,
                        &self.async_tx,
                        &mut events,
                    ) {
                        self.sub_modal = Some(SubModal::SaveError { message });
                        self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    }
                }
                SettingsAction::Network(act) => {
                    self.net_rev = self.net_rev.wrapping_add(1);
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Err(message) = network::apply_action(
                        act,
                        &mut self.network_state,
                        &mut self.sub_modal,
                        ctx,
                        &self.async_tx,
                        &mut events,
                    ) {
                        self.sub_modal = Some(SubModal::SaveError { message });
                        self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    }
                }
                SettingsAction::Venue(act) => {
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Err(message) = venues::apply_action(
                        act,
                        &mut self.sub_modal,
                        ctx,
                        &self.async_tx,
                        &mut events,
                    ) {
                        self.sub_modal = Some(SubModal::SaveError { message });
                        self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    }
                }
                SettingsAction::Account(act) => {
                    self.acc_rev = self.acc_rev.wrapping_add(1);
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    account::apply_action(
                        act,
                        &mut self.account_state,
                        &mut self.sub_modal,
                        ctx,
                        &self.async_tx,
                        &mut events,
                    );
                }
                SettingsAction::About(act) => {
                    about::apply_action(act, ctx, &mut events);
                }
            }
        }

        events
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        theme: &Arc<Theme>,
        ctx: &SettingsContext<'_>,
    ) {
        if !self.open {
            if let Some(shell) = self.shell.take() {
                OverlayTransition::animate_scrim_exit_and_remove(
                    window,
                    shell.scrim,
                    Some(shell.modal),
                    theme,
                    OverlayDirection::Center,
                );
                self.focus_nodes.clear();
            }
            return;
        }

        self.sync_active_page_with_filter(ctx.tr);
        let cfg = ctx.services.config.current();
        let next_shell_key = (
            theme.config.market_scheme,
            theme.config.density,
            ctx.tr.locale(),
        );
        let need_shell = self
            .shell
            .as_ref()
            .is_none_or(|s| s.shell_key != next_shell_key || !window.tree.is_alive(s.scrim));

        if need_shell {
            let is_entering = self.shell.is_none();
            if let Some(old) = self.shell.take() {
                self.saved_nav_scroll = window.scroll.offset(old.nav_scroll);
                self.saved_body_scroll = window.scroll.offset(old.body_scroll);
                if window.tree.is_alive(old.scrim) {
                    window.remove_node(old.scrim);
                }
            }
            let shell = self.mount_shell(window, reactive, theme, ctx, next_shell_key, is_entering);
            self.shell = Some(shell);
        }

        let (
            vp_sig,
            page_sig,
            search_sig,
            rm_sig,
            search_input_node,
            account_card_slot,
            body_scroll,
            body_inner,
            submodal_slot,
            need_account_card,
            need_submodal,
        ) = {
            let sh = self.shell.as_ref().expect("live settings shell");
            let next_acc_key = AccountCardKey {
                selected: self.active_page == SettingsPageId::Account,
                auth_state: ctx.auth_state.clone(),
                entitlements: ctx.entitlements.cloned(),
                avatar: cfg.avatar.clone(),
            };
            let need_acc = sh.account_card_key.as_ref() != Some(&next_acc_key);
            let need_sub = sh.rendered_submodal_rev != Some(self.submodal_rev);
            (
                sh.viewport_sig,
                sh.active_page_sig,
                sh.search_query_sig,
                sh.reduce_motion_sig,
                sh.search_input_node,
                sh.account_card_slot,
                sh.body_scroll,
                sh.body_inner,
                sh.submodal_slot,
                need_acc,
                need_sub,
            )
        };

        reactive.write(vp_sig, ctx.viewport);
        reactive.write(page_sig, self.active_page);
        reactive.write(search_sig, self.search_query.clone());
        reactive.write(rm_sig, theme.config.reduce_motion);
        let _ = reactive.flush(window);

        if window.tree.is_alive(search_input_node)
            && window
                .editors
                .get(&search_input_node)
                .is_some_and(|e| e.text() != self.search_query.as_str())
        {
            window.set_editor_text(search_input_node, self.search_query.as_str());
        }

        if need_account_card && window.tree.is_alive(account_card_slot) {
            clear_node_children(window, account_card_slot);
            let mut ui = UiContext::new(window, Arc::clone(theme));
            self.mount_account_card(&mut ui, account_card_slot, cfg.as_ref(), ctx);
            if let Some(sh) = self.shell.as_mut() {
                sh.account_card_key = Some(AccountCardKey {
                    selected: self.active_page == SettingsPageId::Account,
                    auth_state: ctx.auth_state.clone(),
                    entitlements: ctx.entitlements.cloned(),
                    avatar: cfg.avatar.clone(),
                });
            }
        }

        self.sync_active_page_body(window, theme, cfg.as_ref(), ctx, body_scroll, body_inner);

        if need_submodal && window.tree.is_alive(submodal_slot) {
            let cur_focus = window.interaction.focus.focused();
            if let Some(f) = cur_focus
                && let Some((field, _)) = self.focus_nodes.iter().find(|(_, n)| *n == f)
            {
                self.focused_field = Some(*field);
            }
            clear_node_children(window, submodal_slot);
            let mut focus = FocusRegistry::new(self.focused_field);
            {
                let mut ui = UiContext::new(window, Arc::clone(theme));
                self.mount_active_submodal(&mut ui, submodal_slot, ctx, &mut focus);
            }
            self.focus_nodes
                .retain(|(f, n)| *f == FocusedField::Search && window.tree.is_alive(*n));
            self.focus_nodes.extend(focus.nodes.iter().copied());
            if let Some(active_field) = self.focused_field
                && active_field != FocusedField::Search
                && let Some((_, node)) = focus.nodes.iter().find(|(f, _)| *f == active_field)
            {
                let _ = window.interaction.focus.focus(&window.tree, *node, false);
            }
            if let Some(sh) = self.shell.as_mut() {
                sh.rendered_submodal_rev = Some(self.submodal_rev);
            }
        }
    }

    fn mount_shell(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        theme: &Arc<Theme>,
        ctx: &SettingsContext<'_>,
        shell_key: (MarketColorScheme, Density, Locale),
        is_entering: bool,
    ) -> SettingsShell {
        let scope: ScopeId = reactive.create_scope(None);
        let viewport_sig = reactive.create_signal_scoped(ctx.viewport, Some(scope));
        let active_page_sig = reactive.create_signal_scoped(self.active_page, Some(scope));
        let search_query_sig =
            reactive.create_signal_scoped(self.search_query.clone(), Some(scope));
        let reduce_motion_sig =
            reactive.create_signal_scoped(theme.config.reduce_motion, Some(scope));

        if let Ok(rare) = window.tree.rare_mut(self.root) {
            rare.z_index = MODAL_Z_INDEX;
            rare.pointer_transparent = true;
        }

        let mut focus = FocusRegistry::new(self.focused_field);
        let (
            scrim,
            modal,
            search_input_node,
            nav_scroll,
            nav_sections,
            nav_rows,
            empty_box,
            account_card_slot,
            detail_title_node,
            body_scroll,
            body_inner,
            submodal_slot,
        ) = {
            let mut ui = UiContext::new(window, Arc::clone(theme));
            let scrim_color = theme.palette.scrim;
            let scrim = ui.mount_box(
                self.root,
                LayoutStyle::default()
                    .absolute()
                    .inset_all(px(0.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default().with_background(scrim_color),
            );
            ui.set_z_index(scrim, MODAL_Z_INDEX);
            let scrim_actions = Rc::clone(&self.actions);
            ui.window
                .interaction
                .on_event(scrim, EventPhase::Target, move |ev, _| {
                    if matches!(ev.event, RoutedEvent::Click { .. }) && ev.target == scrim {
                        push_action(&scrim_actions, SettingsAction::CloseModal);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });

            let (modal_w, modal_h) = modal_dimensions(ctx.viewport);
            let modal = GlassOverlay::new()
                .layout(
                    LayoutStyle::default()
                        .row()
                        .size(px(modal_w), px(modal_h))
                        .overflow_hidden(),
                )
                .z_index(MODAL_Z_INDEX + 1)
                .mount(&mut ui, scrim);
            ui.set_a11y(
                modal,
                accesskit::Role::Dialog,
                ctx.tr.text("settings_ui.title"),
                None,
            );

            let SidebarShellNodes {
                search_input_node,
                nav_scroll,
                nav_sections,
                nav_rows,
                empty_box,
                account_card_slot,
            } = self.mount_sidebar_shell(&mut ui, modal, ctx, &mut focus);
            Separator::vertical().mount(&mut ui, modal);
            let (detail_title_node, body_scroll, body_inner) =
                self.mount_detail_shell(&mut ui, modal, ctx);

            let submodal_slot = ui.mount_box(
                scrim,
                LayoutStyle::default().absolute().inset_all(px(0.0)),
                VisualStyle::default(),
            );
            ui.set_z_index(submodal_slot, SUBMODAL_Z_INDEX);
            if let Ok(r) = ui.window.tree.rare_mut(submodal_slot) {
                r.pointer_transparent = true;
            }

            if is_entering {
                OverlayTransition::animate_scrim_enter(&mut ui, scrim);
                OverlayTransition::animate_enter(&mut ui, modal, OverlayDirection::Center);
            }
            if let Some(state) = ui.window.scroll.get_mut(nav_scroll) {
                state.offset = self.saved_nav_scroll;
            }
            if let Some(state) = ui.window.scroll.get_mut(body_scroll) {
                state.offset = self.saved_body_scroll;
            }

            (
                scrim,
                modal,
                search_input_node,
                nav_scroll,
                nav_sections,
                nav_rows,
                empty_box,
                account_card_slot,
                detail_title_node,
                body_scroll,
                body_inner,
                submodal_slot,
            )
        };

        window.bind_scope(scrim, scope);
        self.focus_nodes = focus.nodes;

        reactive.create_effect(window, Some(scope), move |rt, win| {
            let vp = *rt.read(viewport_sig).expect("viewport");
            let (w, h) = modal_dimensions(vp);
            let _ = win.tree.set_layout_style(
                modal,
                Rc::new(
                    LayoutStyle::default()
                        .row()
                        .size(px(w), px(h))
                        .overflow_hidden(),
                ),
            );
        });

        reactive.create_effect(window, Some(scope), move |rt, win| {
            let en = *rt.read(reduce_motion_sig).expect("rm");
            win.timeline.set_reduce_motion(en);
        });

        let tr_page = ctx.tr.clone();
        let theme_page = Arc::clone(theme);
        let nav_rows_rc = Rc::new(nav_rows);
        let nav_rows_act = Rc::clone(&nav_rows_rc);
        reactive.create_effect(window, Some(scope), move |rt, win| {
            let active = *rt.read(active_page_sig).expect("active_page");
            if win
                .texts
                .set_plain(detail_title_node, search::page_label(active, &tr_page))
            {
                win.tree
                    .mark_dirty(detail_title_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
            }
            for item in nav_rows_act.iter() {
                let is_active = item.page == active;
                let vis = if is_active {
                    VisualStyle::default()
                        .with_background(theme_page.palette.accent_soft)
                        .with_radius(theme_page.radius.control)
                        .with_border(px(1.0), theme_page.palette.accent_border)
                } else {
                    VisualStyle::default().with_radius(theme_page.radius.control)
                };
                let _ = win.tree.set_visual_style(item.row, Arc::new(vis));
                let ic_col = if is_active {
                    theme_page.palette.accent
                } else {
                    theme_page.palette.text_muted
                };
                Icon::new(nav_icon_for(item.page))
                    .size(px(13.0))
                    .color(ic_col)
                    .update_node(win, item.icon_node, ic_col);
                let fg = if is_active {
                    theme_page.palette.accent
                } else {
                    theme_page.palette.text_primary
                };
                if let Some(mut c) = win.texts.get(item.label_node).cloned() {
                    c.style_override = Some(theme_page.text_style(TextRole::Label, fg));
                    c.version = c.version.wrapping_add(1);
                    win.texts.set(item.label_node, c);
                    win.tree.mark_dirty(item.label_node, DirtyFlags::PAINT);
                }
            }
        });

        let tr_search = ctx.tr.clone();
        let nav_rows_search = Rc::clone(&nav_rows_rc);
        reactive.create_effect(window, Some(scope), move |rt, win| {
            let q = rt.read(search_query_sig).expect("search_query").clone();
            let matched = search::filter_nav_items(q.as_str(), &tr_search);
            let show_empty = matched.is_empty();
            let empty_lay = LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(8.0), px(20.0)))
                .align_center();
            let _ = win.tree.set_layout_style(
                empty_box,
                Rc::new(if show_empty {
                    empty_lay
                } else {
                    empty_lay.display_none()
                }),
            );
            for &(sec, sec_node) in &nav_sections {
                let any_in_sec = nav_rows_search
                    .iter()
                    .any(|r| r.section == sec && matched.contains(&r.page));
                let sec_lay = LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(2.0));
                let _ = win.tree.set_layout_style(
                    sec_node,
                    Rc::new(if any_in_sec {
                        sec_lay
                    } else {
                        sec_lay.display_none()
                    }),
                );
            }
            for item in nav_rows_search.iter() {
                let vis = matched.contains(&item.page);
                let row_lay = LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(28.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .gap(px(8.0), px(0.0));
                let _ = win.tree.set_layout_style(
                    item.row,
                    Rc::new(if vis { row_lay } else { row_lay.display_none() }),
                );
            }
        });

        SettingsShell {
            scrim,
            modal,
            shell_key,
            viewport_sig,
            active_page_sig,
            search_query_sig,
            reduce_motion_sig,
            search_input_node,
            nav_scroll,
            account_card_slot,
            account_card_key: None,
            body_scroll,
            body_inner,
            active_view: None,
            submodal_slot,
            rendered_submodal_rev: None,
        }
    }

    fn sync_active_page_body(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        cfg: &AppConfig,
        ctx: &SettingsContext<'_>,
        body_scroll: NodeId,
        body_inner: NodeId,
    ) {
        if !window.tree.is_alive(body_inner) {
            return;
        }
        match self.active_page {
            SettingsPageId::Appearance => {
                if let Some(ActivePageView::Appearance(v)) =
                    self.shell.as_mut().and_then(|s| s.active_view.as_mut())
                {
                    v.sync(window, cfg, theme);
                    return;
                }
                reset_body_scroll(window, body_scroll);
                clear_node_children(window, body_inner);
                let mut ui = UiContext::new(window, Arc::clone(theme));
                let view =
                    appearance::mount_appearance(&mut ui, body_inner, cfg, ctx, &self.actions);
                if let Some(sh) = self.shell.as_mut() {
                    sh.active_view = Some(ActivePageView::Appearance(view));
                }
            }
            SettingsPageId::About => {
                if let Some(ActivePageView::About(v)) =
                    self.shell.as_mut().and_then(|s| s.active_view.as_mut())
                {
                    v.sync(window, ctx, theme);
                    return;
                }
                reset_body_scroll(window, body_scroll);
                clear_node_children(window, body_inner);
                let mut ui = UiContext::new(window, Arc::clone(theme));
                let view = about::mount_about(&mut ui, body_inner, ctx, &self.actions);
                if let Some(sh) = self.shell.as_mut() {
                    sh.active_view = Some(ActivePageView::About(view));
                }
            }
            other => {
                let next_key = self.dynamic_page_key(other, cfg, ctx);
                let same_page_and_key = self
                    .shell
                    .as_ref()
                    .and_then(|s| s.active_view.as_ref())
                    .is_some_and(|v| {
                        matches!(v, ActivePageView::Dynamic { page, key } if *page == other && *key == next_key)
                    });
                if same_page_and_key {
                    return;
                }
                let page_changed = self
                    .shell
                    .as_ref()
                    .and_then(|s| s.active_view.as_ref())
                    .is_none_or(
                        |v| !matches!(v, ActivePageView::Dynamic { page, .. } if *page == other),
                    );
                if page_changed {
                    reset_body_scroll(window, body_scroll);
                }
                let cur_focus = window.interaction.focus.focused();
                if let Some(f) = cur_focus
                    && let Some((field, _)) = self.focus_nodes.iter().find(|(_, n)| *n == f)
                {
                    self.focused_field = Some(*field);
                }
                clear_node_children(window, body_inner);
                let mut focus = FocusRegistry::new(self.focused_field);
                {
                    let mut ui = UiContext::new(window, Arc::clone(theme));
                    match other {
                        SettingsPageId::TimeZone => {
                            appearance::mount_time_zone(
                                &mut ui,
                                body_inner,
                                cfg,
                                ctx,
                                &self.actions,
                            );
                        }
                        SettingsPageId::AiTranslation => {
                            ai_models::mount_ai_models(
                                &mut ui,
                                body_inner,
                                cfg,
                                &self.ai_state,
                                ctx,
                                &mut focus,
                                &self.actions,
                            );
                        }
                        SettingsPageId::ProxyServers => {
                            network::mount_proxy_servers(
                                &mut ui,
                                body_inner,
                                cfg,
                                ctx,
                                &self.actions,
                            );
                        }
                        SettingsPageId::ProxyRoutes => {
                            network::mount_proxy_routes(
                                &mut ui,
                                body_inner,
                                cfg,
                                &self.network_state,
                                ctx,
                                &self.actions,
                            );
                        }
                        SettingsPageId::MarketSources => {
                            venues::mount_venues(&mut ui, body_inner, cfg, ctx, &self.actions);
                        }
                        SettingsPageId::Account => {
                            account::mount_account(
                                &mut ui,
                                body_inner,
                                cfg,
                                &self.account_state,
                                &mut self.avatar_cache,
                                ctx,
                                &self.actions,
                            );
                        }
                        SettingsPageId::Appearance | SettingsPageId::About => {}
                    }
                }
                self.focus_nodes
                    .retain(|(f, n)| *f == FocusedField::Search && window.tree.is_alive(*n));
                self.focus_nodes.extend(focus.nodes.iter().copied());
                if let Some(active_field) = self.focused_field
                    && active_field != FocusedField::Search
                    && let Some((_, node)) = focus.nodes.iter().find(|(f, _)| *f == active_field)
                {
                    let _ = window.interaction.focus.focus(&window.tree, *node, false);
                }
                if let Some(sh) = self.shell.as_mut() {
                    sh.active_view = Some(ActivePageView::Dynamic {
                        page: other,
                        key: next_key,
                    });
                }
            }
        }
    }

    fn dynamic_page_key(
        &self,
        page: SettingsPageId,
        cfg: &AppConfig,
        ctx: &SettingsContext<'_>,
    ) -> DynamicPageKey {
        match page {
            SettingsPageId::TimeZone => DynamicPageKey::TimeZone(cfg.data_time_zone),
            SettingsPageId::AiTranslation => DynamicPageKey::AiTranslation {
                config: cfg.clone(),
                downloads: ctx.downloads.to_vec(),
                ai_state: ctx.ai_state.clone(),
                rev: self.ai_rev,
            },
            SettingsPageId::ProxyServers => DynamicPageKey::ProxyServers {
                config: cfg.clone(),
                rev: self.net_rev,
            },
            SettingsPageId::ProxyRoutes => DynamicPageKey::ProxyRoutes {
                config: cfg.clone(),
                rev: self.net_rev,
            },
            SettingsPageId::MarketSources => DynamicPageKey::MarketSources {
                config: cfg.clone(),
            },
            SettingsPageId::Account => DynamicPageKey::Account {
                auth_state: ctx.auth_state.clone(),
                entitlements: ctx.entitlements.cloned(),
                avatar: cfg.avatar.clone(),
                rev: self.acc_rev,
            },
            SettingsPageId::Appearance | SettingsPageId::About => {
                DynamicPageKey::TimeZone(cfg.data_time_zone)
            }
        }
    }

    fn sync_active_page_with_filter(&mut self, tr: &Translate) {
        if self.search_query.trim().is_empty() {
            return;
        }
        let filtered = self.filtered_pages(tr);
        if !filtered.is_empty() && !filtered.contains(&self.active_page) {
            self.active_page = filtered[0];
        }
    }

    fn drain_async_results(&mut self, events: &mut Vec<SettingsEvent>) {
        while let Ok(result) = self.async_rx.try_recv() {
            match result {
                AsyncResult::ProxyPasswordLoaded { name, password } => {
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Some(SubModal::ProxyEditor(draft)) = &mut self.sub_modal
                        && draft.original_name.as_ref() == Some(&name)
                    {
                        draft.loading_password = false;
                        if let Some(pw) = password {
                            draft.password = pw;
                        }
                    }
                }
                AsyncResult::ProxySaved { error } => {
                    self.net_rev = self.net_rev.wrapping_add(1);
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Some(err) = error {
                        if let Some(SubModal::ProxyEditor(draft)) = &mut self.sub_modal {
                            draft.saving = false;
                            draft.error = Some(err);
                        } else {
                            self.sub_modal = Some(SubModal::SaveError { message: err });
                        }
                    } else {
                        self.sub_modal = None;
                        self.focused_field = None;
                        events.push(SettingsEvent::ConfigChanged);
                    }
                }
                AsyncResult::ProxyDeleted { error } => {
                    self.net_rev = self.net_rev.wrapping_add(1);
                    if let Some(err) = error {
                        self.sub_modal = Some(SubModal::SaveError { message: err });
                        self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    }
                }
                AsyncResult::LongbridgeSecretsLoaded {
                    app_key,
                    app_secret,
                    access_token,
                } => {
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Some(SubModal::LongbridgeCredentials(draft)) = &mut self.sub_modal {
                        draft.loading = false;
                        if let Some(v) = app_key {
                            draft.app_key = v;
                        }
                        if let Some(v) = app_secret {
                            draft.app_secret = v;
                        }
                        if let Some(v) = access_token {
                            draft.access_token = v;
                        }
                    }
                }
                AsyncResult::LongbridgeCredentialsSaved { error } => {
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Some(err) = error {
                        if let Some(SubModal::LongbridgeCredentials(draft)) = &mut self.sub_modal {
                            draft.saving = false;
                            draft.error = Some(err);
                        } else {
                            self.sub_modal = Some(SubModal::SaveError { message: err });
                        }
                    } else {
                        self.sub_modal = None;
                        self.focused_field = None;
                        events.push(SettingsEvent::ConfigChanged);
                    }
                }
                AsyncResult::LongbridgeCredentialsCleared { error } => {
                    self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    if let Some(err) = error {
                        self.sub_modal = Some(SubModal::SaveError { message: err });
                    } else {
                        events.push(SettingsEvent::ConfigChanged);
                    }
                }
                AsyncResult::ModelDeleted { model_id, error } => {
                    self.ai_rev = self.ai_rev.wrapping_add(1);
                    self.ai_state.deleting.remove(&model_id);
                    if let Some(err) = error {
                        self.ai_state.status_error = Some(err);
                    }
                }
                AsyncResult::ModelLoadFinished { error }
                | AsyncResult::ModelDownloadEnqueued { error } => {
                    self.ai_rev = self.ai_rev.wrapping_add(1);
                    if let Some(err) = error {
                        self.ai_state.status_error = Some(err);
                    }
                }
                AsyncResult::LoginFlowStarted { authorize_url } => {
                    if !self.account_state.login_cancelled {
                        events.push(SettingsEvent::OpenUrl(authorize_url));
                    }
                }
                AsyncResult::LoginCompleted(outcome) => {
                    self.acc_rev = self.acc_rev.wrapping_add(1);
                    if matches!(self.sub_modal, Some(SubModal::SignInWaiting)) {
                        self.sub_modal = None;
                        self.submodal_rev = self.submodal_rev.wrapping_add(1);
                    }
                    match outcome {
                        Ok(_) => {
                            self.account_state.error = None;
                            self.account_state.login_cancelled = false;
                            events.push(SettingsEvent::ConfigChanged);
                        }
                        Err(err) => {
                            if !self.account_state.login_cancelled {
                                self.account_state.error = Some(err);
                            }
                            self.account_state.login_cancelled = false;
                        }
                    }
                }
                AsyncResult::DashboardUrlReady(outcome) => {
                    self.acc_rev = self.acc_rev.wrapping_add(1);
                    self.account_state.dashboard_loading = false;
                    match outcome {
                        Ok(url) => events.push(SettingsEvent::OpenUrl(url)),
                        Err(err) => self.account_state.error = Some(err),
                    }
                }
                AsyncResult::SignOutCompleted(outcome) => {
                    self.acc_rev = self.acc_rev.wrapping_add(1);
                    self.account_state.sign_out_pending = false;
                    match outcome {
                        Ok(()) => {
                            self.account_state.error = None;
                            events.push(SettingsEvent::ConfigChanged);
                        }
                        Err(err) => self.account_state.error = Some(err),
                    }
                }
            }
        }
    }

    fn mount_sidebar_shell(
        &mut self,
        ui: &mut UiContext<'_>,
        parent: NodeId,
        ctx: &SettingsContext<'_>,
        focus: &mut FocusRegistry,
    ) -> SidebarShellNodes {
        let tr = ctx.tr;
        let sidebar = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width(px(228.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default().with_background(ui.theme.palette.content),
        );

        let top = ui.mount_box(
            sidebar,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::new(px(12.0), px(12.0), px(12.0), px(8.0)))
                .gap(px(0.0), px(8.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let title_row = ui.mount_box(
            top,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        ui.mount_text(
            title_row,
            tr.text("settings_ui.title"),
            TextRole::Heading,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        Badge::new("Esc").mount(ui, title_row);

        let search_input_node = mount_text_field(
            ui,
            top,
            TextFieldSpec {
                field: FocusedField::Search,
                value: self.search_query.clone(),
                placeholder: tr.text("settings_ui.search.placeholder"),
                leading_icon: Some(IconName::Search),
                width: None,
                invalid: false,
            },
            focus,
            &self.actions,
            SettingsAction::SetSearchQuery,
            None,
        );

        let (_, nav_scroll) = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0),
            )
            .mount(ui, sidebar);

        let nav_inner = ui.mount_box(
            nav_scroll,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::new(px(8.0), px(4.0), px(8.0), px(10.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );

        let empty_box = ui.mount_box(
            nav_inner,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(8.0), px(20.0)))
                .align_center()
                .display_none(),
            VisualStyle::default(),
        );
        ui.mount_text(
            empty_box,
            tr.text("settings_ui.no_matches"),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let mut nav_sections = Vec::with_capacity(ALL_SECTIONS.len());
        let mut nav_rows = Vec::with_capacity(SETTINGS_NAV_ITEMS.len());
        for section in ALL_SECTIONS {
            let items: Vec<&search::SettingsNavItem> = SETTINGS_NAV_ITEMS
                .iter()
                .filter(|item| item.section == section)
                .collect();
            if items.is_empty() {
                continue;
            }
            let group = ui.mount_box(
                nav_inner,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(2.0)),
                VisualStyle::default(),
            );
            nav_sections.push((section, group));
            ui.mount_text(
                group,
                sidebar_section_label(section, tr),
                TextRole::Micro,
                ui.theme.palette.text_muted,
                LayoutStyle::default().padding(LogicalEdges::new(
                    px(8.0),
                    px(2.0),
                    px(8.0),
                    px(3.0),
                )),
            );
            for item in items {
                let is_active = self.active_page == item.id;
                let item_vis = if is_active {
                    VisualStyle::default()
                        .with_background(ui.theme.palette.accent_soft)
                        .with_radius(ui.theme.radius.control)
                        .with_border(px(1.0), ui.theme.palette.accent_border)
                } else {
                    VisualStyle::default().with_radius(ui.theme.radius.control)
                };
                let row = ui.mount_box(
                    group,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(28.0))
                        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                        .align_center()
                        .gap(px(8.0), px(0.0)),
                    item_vis,
                );
                let label = search::page_label(item.id, tr);
                ui.set_a11y(row, accesskit::Role::Tab, label.clone(), None);
                ui.set_focusable(row, FocusPolicy::TabStop);
                ui.set_cursor(row, Cursor::Pointer);

                let page_id = item.id;
                let nav_actions = Rc::clone(&self.actions);
                wire_click_handler(ui, row, false, move || {
                    push_action(&nav_actions, SettingsAction::SelectPage(page_id));
                });

                let icon_node = Icon::new(nav_icon_for(item.id))
                    .size(px(13.0))
                    .color(if is_active {
                        ui.theme.palette.accent
                    } else {
                        ui.theme.palette.text_muted
                    })
                    .mount(ui, row);
                let label_node = ui.mount_text(
                    row,
                    label,
                    TextRole::Label,
                    if is_active {
                        ui.theme.palette.accent
                    } else {
                        ui.theme.palette.text_primary
                    },
                    LayoutStyle::default().flex_grow(1.0),
                );
                nav_rows.push(NavRowHandle {
                    page: item.id,
                    section,
                    row,
                    icon_node,
                    label_node,
                });
            }
        }

        Separator::horizontal().mount(ui, sidebar);
        let account_card_slot = ui.mount_box(
            sidebar,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        SidebarShellNodes {
            search_input_node,
            nav_scroll,
            nav_sections,
            nav_rows,
            empty_box,
            account_card_slot,
        }
    }

    fn mount_account_card(
        &mut self,
        ui: &mut UiContext<'_>,
        sidebar: NodeId,
        cfg: &AppConfig,
        ctx: &SettingsContext<'_>,
    ) {
        let tr = ctx.tr;
        let is_selected = self.active_page == SettingsPageId::Account;
        let wrap = ui.mount_box(
            sidebar,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(8.0)))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let card_vis = if is_selected {
            VisualStyle::default()
                .with_background(ui.theme.palette.accent_soft)
                .with_radius(ui.theme.radius.control)
                .with_border(px(1.0), ui.theme.palette.accent_border)
        } else {
            VisualStyle::default()
                .with_background(ui.theme.palette.hover_veil)
                .with_radius(ui.theme.radius.control)
                .with_border(px(1.0), ui.theme.palette.divider)
        };
        let card = ui.mount_box(
            wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(8.0), px(8.0)))
                .align_center()
                .gap(px(8.0), px(0.0)),
            card_vis,
        );
        ui.set_a11y(
            card,
            accesskit::Role::Button,
            tr.text("shell.settings.account_title"),
            None,
        );
        ui.set_focusable(card, FocusPolicy::TabStop);
        ui.set_cursor(card, Cursor::Pointer);
        let card_actions = Rc::clone(&self.actions);
        wire_click_handler(ui, card, false, move || {
            push_action(
                &card_actions,
                SettingsAction::SelectPage(SettingsPageId::Account),
            );
        });

        match ctx.auth_state {
            AuthSessionState::SignedIn(identity) => {
                account::mount_avatar_circle(ui, card, identity, cfg, &mut self.avatar_cache, 28.0);
                let col = ui.mount_box(
                    card,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .gap(px(0.0), px(3.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                ui.mount_text(
                    col,
                    account::shorten_wallet_address(
                        identity.wallet_kind,
                        identity.wallet_address.as_str(),
                    ),
                    TextRole::Micro,
                    ui.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
                let plan = ctx.entitlements.map_or(identity.plan, |e| e.plan);
                let (plan_label, plan_tone) = account::plan_badge(plan);
                let badge_row = ui.mount_box(
                    col,
                    LayoutStyle::default().row().align_center(),
                    VisualStyle::default(),
                );
                Badge::new(plan_label).tone(plan_tone).mount(ui, badge_row);
            }
            AuthSessionState::SignedOut
            | AuthSessionState::Invalidated
            | AuthSessionState::RefreshOutcomeUnknown => {
                let icon_box = ui.mount_box(
                    card,
                    LayoutStyle::default()
                        .row()
                        .size(px(28.0), px(28.0))
                        .align_center()
                        .justify_center()
                        .flex_shrink(0.0),
                    VisualStyle::default()
                        .with_background(ui.theme.palette.content)
                        .with_radius(px(14.0))
                        .with_border(px(1.0), ui.theme.palette.divider),
                );
                account::mount_user_silhouette(ui, icon_box, 15.0);
                let col = ui.mount_box(
                    card,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .gap(px(0.0), px(2.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                ui.mount_text(
                    col,
                    tr.text("shell.settings.account_card_signed_out"),
                    TextRole::Label,
                    ui.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
                ui.mount_text(
                    col,
                    tr.text("shell.settings.account_card_signed_out_sub"),
                    TextRole::Micro,
                    ui.theme.palette.text_muted,
                    LayoutStyle::default(),
                );
            }
        }
    }

    fn mount_detail_shell(
        &self,
        ui: &mut UiContext<'_>,
        parent: NodeId,
        ctx: &SettingsContext<'_>,
    ) -> (NodeId, NodeId, NodeId) {
        let tr = ctx.tr;
        let pane = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let top_bar = ui.mount_box(
            pane,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(42.0))
                .padding(LogicalEdges::xy(px(16.0), px(0.0)))
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let detail_title_node = ui.mount_text(
            top_bar,
            search::page_label(self.active_page, tr),
            TextRole::Heading,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        let close_actions = Rc::clone(&self.actions);
        IconButton::new(IconName::Close, tr.text("common.close"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Sm)
            .mount_with(ui, top_bar, move || {
                push_action(&close_actions, SettingsAction::CloseModal);
            });

        Separator::horizontal().mount(ui, pane);

        let (_, body_scroll) = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0),
            )
            .mount(ui, pane);

        let body_inner = ui.mount_box(
            body_scroll,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );

        (detail_title_node, body_scroll, body_inner)
    }

    fn mount_active_submodal(
        &self,
        ui: &mut UiContext<'_>,
        host: NodeId,
        ctx: &SettingsContext<'_>,
        focus: &mut FocusRegistry,
    ) {
        let Some(modal) = &self.sub_modal else {
            return;
        };
        match modal {
            SubModal::ProxyEditor(draft) => {
                network::mount_proxy_editor_dialog(ui, host, draft, ctx, focus, &self.actions);
            }
            SubModal::DeleteProxyConfirm { name } => {
                network::mount_delete_proxy_dialog(ui, host, name, ctx, &self.actions);
            }
            SubModal::LongbridgeCredentials(draft) => {
                venues::mount_longbridge_editor_dialog(ui, host, draft, ctx, focus, &self.actions);
            }
            SubModal::ClearLongbridgeConfirm => {
                venues::mount_clear_longbridge_dialog(ui, host, ctx, &self.actions);
            }
            SubModal::SignInWaiting => {
                account::mount_sign_in_waiting_dialog(ui, host, ctx, &self.actions);
            }
            SubModal::SignOutConfirm => {
                account::mount_sign_out_confirm_dialog(ui, host, ctx, &self.actions);
            }
            SubModal::SaveError { message } => {
                mount_save_error_dialog(ui, host, message, ctx, &self.actions);
            }
        }
    }
}

fn sidebar_section_label(section: SettingsSection, tr: &Translate) -> SmolStr {
    let key = match section {
        SettingsSection::General => "settings_ui.general.title",
        SettingsSection::Ai => "settings_ui.ai.title",
        SettingsSection::Network => "settings_ui.proxies.title",
        SettingsSection::MarketSources => "settings_ui.market_participants.title",
        SettingsSection::System => "settings_ui.about.title",
    };
    tr.try_text(key)
        .unwrap_or_else(|| search::section_label(section, tr))
}

fn nav_icon_for(page: SettingsPageId) -> IconName {
    match page {
        SettingsPageId::Appearance => IconName::Sliders,
        SettingsPageId::TimeZone => IconName::Clock,
        SettingsPageId::AiTranslation => IconName::Terminal,
        SettingsPageId::ProxyServers => IconName::Globe,
        SettingsPageId::ProxyRoutes => IconName::Link,
        SettingsPageId::MarketSources => IconName::Layers,
        SettingsPageId::About => IconName::Info,
        SettingsPageId::Account => IconName::Wallet,
    }
}

fn modal_dimensions(viewport: LogicalSize) -> (f32, f32) {
    (
        (viewport.width.value() * 0.92).clamp(620.0, 940.0),
        (viewport.height.value() * 0.86).clamp(440.0, 620.0),
    )
}

fn clear_node_children(window: &mut Window, parent: NodeId) {
    let kids: Vec<NodeId> = window.tree.children(parent).collect();
    for c in kids {
        window.remove_node(c);
    }
}

fn reset_body_scroll(window: &mut Window, body_scroll: NodeId) {
    if let Some(st) = window.scroll.get_mut(body_scroll) {
        st.offset = LogicalPoint::ZERO;
    }
}

fn mount_save_error_dialog(
    ui: &mut UiContext<'_>,
    overlay_root: NodeId,
    message: &SmolStr,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let (body, footer) = mount_submodal_frame(
        ui,
        overlay_root,
        tr.text("settings_ui.save_failed.title"),
        px(420.0),
        true,
        actions,
    );
    let formatted =
        strip_html_paragraph(tr.format("settings_ui.save_failed.message", &[("reason", message)]));
    AlertBanner::new(formatted, AlertTone::Danger).mount(ui, body);

    let ok_actions = Rc::clone(actions);
    Button::new(tr.text("common.confirm"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Sm)
        .mount_with(ui, footer, move || {
            push_action(&ok_actions, SettingsAction::DismissSubModal);
        });
}

pub(super) fn push_action(queue: &ActionQueue, action: SettingsAction) {
    queue.borrow_mut().push(action);
}

pub(super) fn strip_html_paragraph(text: SmolStr) -> SmolStr {
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("<p align=\"center\">")
        .unwrap_or(trimmed);
    let stripped = stripped.strip_suffix("</p>").unwrap_or(stripped).trim();
    if stripped.len() == text.len() {
        text
    } else {
        SmolStr::new(stripped)
    }
}

pub(super) fn mount_section_card(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    title: Option<SmolStr>,
    subtitle: Option<SmolStr>,
) -> NodeId {
    let card = ContentBox::new()
        .layout(
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(14.0)))
                .gap(px(0.0), px(10.0)),
        )
        .mount(ui, parent);

    if title.is_some() || subtitle.is_some() {
        let header = ui.mount_box(
            card,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        if let Some(t) = title {
            ui.mount_text(
                header,
                t,
                TextRole::PanelTitle,
                ui.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        }
        if let Some(sub) = subtitle {
            ui.mount_text(
                header,
                sub,
                TextRole::Meta,
                ui.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }
        Separator::horizontal().mount(ui, card);
    }

    card
}

pub(super) fn mount_setting_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    title: SmolStr,
    description: Option<SmolStr>,
) -> NodeId {
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(14.0), px(0.0)),
        VisualStyle::default(),
    );
    let left = ui.mount_box(
        row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .gap(px(0.0), px(2.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        left,
        title,
        TextRole::Label,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    if let Some(desc) = description {
        ui.mount_text(
            left,
            desc,
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
    }
    ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(6.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    )
}

pub(super) struct TextFieldSpec {
    pub field: FocusedField,
    pub value: SmolStr,
    pub placeholder: SmolStr,
    pub leading_icon: Option<IconName>,
    pub width: Option<LogicalPx>,
    pub invalid: bool,
}

pub(super) fn mount_text_field(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: TextFieldSpec,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
    make_change: impl Fn(SmolStr) -> SettingsAction + 'static,
    make_submit: Option<Box<dyn Fn(SmolStr) -> SettingsAction>>,
) -> NodeId {
    let TextFieldSpec {
        field,
        value,
        placeholder,
        leading_icon,
        width,
        invalid,
    } = spec;
    let mut input = TextInput::new(value)
        .placeholder(placeholder)
        .size(ControlSize::Sm)
        .focused(focus.is_focused(field))
        .invalid(invalid);
    if let Some(icon) = leading_icon {
        input = input.leading_icon(icon);
    }
    if let Some(w) = width {
        input = input.width(w);
    }

    let change_actions = Rc::clone(actions);
    let submit_actions = Rc::clone(actions);
    let (container, text_node) = input.mount_with(
        ui,
        parent,
        move |next| {
            push_action(&change_actions, SettingsAction::FocusField(field));
            push_action(&change_actions, make_change(next));
        },
        move |submitted| {
            if let Some(f) = &make_submit {
                push_action(&submit_actions, f(submitted));
            }
        },
    );

    let focus_actions = Rc::clone(actions);
    ui.window
        .interaction
        .on_event(text_node, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::FocusIn) {
                push_action(&focus_actions, SettingsAction::FocusField(field));
            }
            Propagation::Continue
        });

    let click_actions = Rc::clone(actions);
    ui.window
        .interaction
        .on_event(container, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                push_action(&click_actions, SettingsAction::FocusField(field));
            }
            Propagation::Continue
        });

    focus.register(field, text_node);
    text_node
}

pub(super) struct SecretFieldSpec<'a> {
    pub field: FocusedField,
    pub value: &'a str,
    pub revealed: bool,
    pub placeholder: SmolStr,
    pub invalid: bool,
    pub toggle_reveal: SettingsAction,
}

pub(super) fn mount_secret_field(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: SecretFieldSpec<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
    make_change: impl Fn(SmolStr) -> SettingsAction + 'static,
) -> NodeId {
    let SecretFieldSpec {
        field,
        value,
        revealed,
        placeholder,
        invalid,
        toggle_reveal,
    } = spec;
    let h = ui.theme.density.control_height(ControlSize::Sm);
    let is_focused = focus.is_focused(field);
    let mut visual = ui.theme.surface_visual(SurfaceRole::Content);
    if invalid {
        visual = visual.with_border(px(1.0), ui.theme.palette.danger);
    } else if is_focused {
        visual = visual.with_border(px(1.0), ui.theme.palette.accent_border);
        visual.focus_ring = Some(ui.theme.focus_ring());
    }

    let container = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(h)
            .padding(LogicalEdges::new(px(8.0), px(0.0), px(4.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        visual,
    );
    ui.set_cursor(container, Cursor::Text);

    let is_empty = value.is_empty();
    let display = if is_empty {
        placeholder
    } else if revealed {
        SmolStr::new(value)
    } else {
        SmolStr::new("•".repeat(value.chars().count().min(32)))
    };
    let fg = if is_empty {
        ui.theme.palette.text_muted
    } else {
        ui.theme.palette.text_primary
    };
    let text_node = ui.mount_text(
        container,
        display,
        TextRole::Code,
        fg,
        LayoutStyle::default().flex_grow(1.0),
    );
    ui.set_a11y(
        text_node,
        accesskit::Role::PasswordInput,
        SmolStr::new_static("secret input"),
        None,
    );
    ui.set_focusable(text_node, FocusPolicy::TabStop);

    let buffer = Rc::new(RefCell::new(value.to_owned()));
    let key_actions = Rc::clone(actions);
    ui.window
        .interaction
        .on_event(text_node, EventPhase::Target, move |ev, _| {
            match &ev.event {
                RoutedEvent::FocusIn => {
                    push_action(&key_actions, SettingsAction::FocusField(field));
                    Propagation::Continue
                }
                RoutedEvent::KeyDown {
                    key,
                    modifiers,
                    text,
                    ..
                } => {
                    let mut buf = buffer.borrow_mut();
                    let mut changed = false;
                    match key {
                        KeyCode::Backspace => {
                            if buf.pop().is_some() {
                                changed = true;
                            }
                        }
                        _ => {
                            if !modifiers.primary_command()
                                && !modifiers.contains(Modifiers::ALT)
                                && let Some(t) = text.as_ref()
                                && !t.is_empty()
                                && !t.chars().all(char::is_control)
                            {
                                buf.push_str(t.as_str());
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        let next = SmolStr::new(buf.as_str());
                        drop(buf);
                        push_action(&key_actions, SettingsAction::FocusField(field));
                        push_action(&key_actions, make_change(next));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            }
        });

    let click_actions = Rc::clone(actions);
    ui.window
        .interaction
        .on_event(container, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                push_action(&click_actions, SettingsAction::FocusField(field));
            }
            Propagation::Continue
        });

    let reveal_actions = Rc::clone(actions);
    let reveal_label = if revealed {
        "Hide secret"
    } else {
        "Show secret"
    };
    IconButton::new(
        if revealed {
            IconName::EyeOff
        } else {
            IconName::Eye
        },
        reveal_label,
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .mount_with(ui, container, move || {
        push_action(&reveal_actions, toggle_reveal.clone());
    });

    focus.register(field, text_node);
    text_node
}

pub(super) struct DropdownTriggerSpec {
    pub label: SmolStr,
    pub width: LogicalPx,
    pub open: bool,
    pub disabled: bool,
    pub on_toggle: SettingsAction,
}

pub(super) fn mount_dropdown_trigger(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: DropdownTriggerSpec,
    actions: &ActionQueue,
) -> NodeId {
    let DropdownTriggerSpec {
        label,
        width,
        open,
        disabled,
        on_toggle,
    } = spec;
    let h = ui.theme.density.control_height(ControlSize::Sm);
    let mut visual = ui.theme.surface_visual(SurfaceRole::Content);
    if open {
        visual = visual.with_border(px(1.0), ui.theme.palette.accent_border);
    }
    if disabled {
        visual = visual.with_opacity(0.45);
    }
    let trigger = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .size(width, h)
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0)),
        visual,
    );
    ui.set_a11y(trigger, accesskit::Role::ComboBox, label.clone(), None);
    ui.set_focusable(
        trigger,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    ui.set_cursor(
        trigger,
        if disabled {
            Cursor::NotAllowed
        } else {
            Cursor::Pointer
        },
    );
    ui.set_enabled(trigger, !disabled);
    let toggle_actions = Rc::clone(actions);
    wire_click_handler(ui, trigger, disabled, move || {
        push_action(&toggle_actions, on_toggle.clone());
    });

    ui.mount_text(
        trigger,
        label,
        TextRole::Body,
        ui.theme.palette.text_primary,
        LayoutStyle::default().flex_grow(1.0),
    );
    Icon::new(if open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    })
    .size(px(11.0))
    .color(ui.theme.palette.text_muted)
    .mount(ui, trigger);
    trigger
}

pub(super) fn mount_dropdown_list(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    options: &[(SmolStr, Option<SmolStr>, bool, SettingsAction)],
    actions: &ActionQueue,
) -> NodeId {
    let list = ui.mount_surface(
        parent,
        SurfaceRole::Content,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(px(4.0)))
            .gap(px(0.0), px(2.0)),
    );
    ui.set_a11y(
        list,
        accesskit::Role::ListBox,
        SmolStr::new_static("options"),
        None,
    );
    for (label, meta, selected, action) in options {
        let row_vis = if *selected {
            VisualStyle::default()
                .with_background(ui.theme.palette.accent_soft)
                .with_radius(ui.theme.radius.control)
        } else {
            VisualStyle::default().with_radius(ui.theme.radius.control)
        };
        let row = ui.mount_box(
            list,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ui.theme.density.row_height)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            row_vis,
        );
        ui.set_a11y(row, accesskit::Role::ListBoxOption, label.clone(), None);
        ui.set_focusable(row, FocusPolicy::TabStop);
        ui.set_cursor(row, Cursor::Pointer);
        let row_actions = Rc::clone(actions);
        let act = action.clone();
        wire_click_handler(ui, row, false, move || {
            push_action(&row_actions, act.clone());
        });

        let left = ui.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        if *selected {
            Icon::new(IconName::Check)
                .size(px(11.0))
                .color(ui.theme.palette.accent)
                .mount(ui, left);
        }
        ui.mount_text(
            left,
            label.clone(),
            TextRole::Body,
            if *selected {
                ui.theme.palette.accent
            } else {
                ui.theme.palette.text_primary
            },
            LayoutStyle::default(),
        );
        if let Some(m) = meta {
            ui.mount_text(
                row,
                m.clone(),
                TextRole::Micro,
                ui.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }
    }
    list
}

pub(super) fn mount_submodal_frame(
    ui: &mut UiContext<'_>,
    overlay_root: NodeId,
    title: SmolStr,
    width: LogicalPx,
    dismissible: bool,
    actions: &ActionQueue,
) -> (NodeId, NodeId) {
    let scrim = ui.mount_box(
        overlay_root,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .align_center()
            .justify_center(),
        VisualStyle::default().with_background(ui.theme.palette.scrim),
    );
    ui.set_z_index(scrim, SUBMODAL_Z_INDEX);
    if dismissible {
        let dismiss_actions = Rc::clone(actions);
        ui.window
            .interaction
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::Click { .. }) && ev.target == scrim {
                    push_action(&dismiss_actions, SettingsAction::DismissSubModal);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
    }

    let modal = GlassOverlay::new()
        .layout(
            LayoutStyle::default()
                .column()
                .width(width)
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        )
        .z_index(SUBMODAL_Z_INDEX + 1)
        .mount(ui, scrim);
    ui.set_a11y(modal, accesskit::Role::Dialog, title.clone(), None);

    let header = ui.mount_box(
        modal,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between(),
        VisualStyle::default(),
    );
    ui.mount_text(
        header,
        title,
        TextRole::Heading,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    if dismissible {
        let close_actions = Rc::clone(actions);
        IconButton::new(IconName::Close, "Close dialog")
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Sm)
            .mount_with(ui, header, move || {
                push_action(&close_actions, SettingsAction::DismissSubModal);
            });
    }

    Separator::horizontal().mount(ui, modal);

    let body = ui.mount_box(
        modal,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(10.0)),
        VisualStyle::default(),
    );

    Separator::horizontal().mount(ui, modal);

    let footer = ui.mount_box(
        modal,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .justify_end()
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );

    (body, footer)
}
