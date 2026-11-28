use std::{cell::Cell, rc::Rc, sync::Arc};

use app_config::settings::AccountConfig;
use bytes::Bytes;
use i18n::{t_smol, translate::Translate};
use kytrix_service_provider::auth::{constants::ACCOUNT_ORIGIN, model::PlanCode};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    oneshot,
};
use ui_core::{
    a11y::A11yRole,
    app::App,
    error::EngineError,
    event::{Event, InputEvent, KeyCode, KeyState, Modifiers},
    math::{LogicalSize, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope},
    },
    popup::{
        Alignment, Anchor, DismissPolicy, DismissReason, EscapePolicy, FocusPolicy, OutsidePress,
        Placement, PlacementSpec, PopupA11y, PopupAnimation, PopupSpec, RestoreFocus, Side,
    },
    resources::PendingResource,
    window::WindowId,
};
use ui_kit::kit::{
    button::Button,
    dialog::Dialog,
    popup_panel::{PanelWidth, PopupPanel, PopupPanelOptions, PopupSurface},
    size::UnifiedSizable,
    tooltip::{Tooltip, TooltipContent, TooltipOptions},
};
use widget::error::{TranslatedError, dialog_engine_error, popup_engine_error};

use crate::{
    account::SignedInAccount,
    avatar::AvatarError,
    dialogs::{self, AlertAction, AlertContent},
    host::ProfileHost,
    menu::{MenuContent, MenuRequest, MenuShape, MenuSignals, plan_label},
    oauth::{self, AccountFailure, LoginError},
    session::SessionWatch,
};

const TRIGGER_AVATAR_SIZE: f32 = 16.0;

const TRIGGER_ACCOUNT_AVATAR_SIZE: f32 = 24.0;

const TRIGGER_AVATAR_ID: &str = "TEST_PROFILE_TRIGGER_AVATAR";

pub(crate) struct FaceTexture {
    pub pending: PendingResource,
    pub svg: SmolStr,
    pub generation: u64,
}

pub(crate) enum MenuEvent {
    Face {
        wallet: SmolStr,
        generated: bool,
        result: Result<(SmolStr, SmolStr), AvatarError>,
    },
    Plan {
        generation: u64,
        user_id: SmolStr,
        result: Result<Option<PlanCode>, kytrix_service_provider::auth::model::AuthError>,
    },
    SignIn {
        outcome: Option<Result<AccountConfig, LoginError>>,
    },
    Handoff {
        user_id: SmolStr,
        result: Result<String, kytrix_service_provider::auth::model::AuthError>,
    },
    Invalidated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TriggerShape {
    signed_in: bool,
    language: i18n::language::codes::LanguageCode,
    face: Option<u64>,
}

struct Trigger {
    button: Button,
    node: NodeId,
    shape: TriggerShape,
}

struct State {
    window: WindowId,
    parent: NodeId,
    key: SmolStr,
    scope: SignalScope,
    open: Signal<bool>,
    wants_open: bool,
    signals: MenuSignals,
    trigger: Trigger,
    tooltip: Tooltip,
    panel: PopupPanel,
    snapshot: crate::host::AccountSnapshot,
    face: Option<FaceTexture>,
    face_job: Option<SmolStr>,
    face_generation: u64,
    plan: Option<PlanCode>,
    plan_generation: u64,
    plan_query: Option<(u64, SmolStr)>,
    handoff: Option<SmolStr>,
    menu: Option<MenuContent>,
    alert: Option<Dialog>,
    events: UnboundedReceiver<MenuEvent>,
    events_tx: UnboundedSender<MenuEvent>,
    sign_in: Option<oneshot::Sender<()>>,
    awaiting_alert: bool,
    dismissed: Rc<Cell<Option<DismissReason>>>,
    tabbed_out: Rc<Cell<bool>>,
    session: Option<oneshot::Sender<()>>,
}

pub struct ProfileMenu {
    host: ProfileHost,
    state: Option<State>,
}

impl ProfileMenu {
    #[must_use]
    pub fn new(host: ProfileHost) -> Self {
        Self { host, state: None }
    }

    pub fn build(
        &mut self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
    ) -> Result<(), EngineError> {
        if self.state.is_some() {
            return Ok(());
        }
        if app.window(window).is_none() {
            return Err(EngineError::UnknownWindow { window });
        }
        let scope = app.signal_scope();
        let key = format_smolstr!("profile@{}", scope.index());
        let signals = MenuSignals {
            request: app.signal_scoped(scope, None),
            copied: app.signal_scoped(scope, None),
            plan: app.signal_scoped(scope, plan_label(None, self.host.translate())),
        };
        let open = app.signal_scoped(scope, false);
        let snapshot = self.host.settings().read(app);
        let trigger = TriggerBuild {
            host: &self.host,
            window,
            parent,
            key: &key,
            snapshot: &snapshot,
            face: None,
            requests: signals.request,
        }
        .build(app)?;
        let tooltip = Tooltip::new(
            app,
            self.host.theme().clone(),
            format_smolstr!("{key}:hint"),
            TooltipOptions::default(),
        );
        tooltip.attach(app, window, trigger.node);
        let panel = PopupPanel::new(
            app,
            self.host.theme().clone(),
            format_smolstr!("{key}:menu"),
            PopupPanelOptions::new(PopupSurface::menu(), PanelWidth::Auto),
        );
        let dismissed: Rc<Cell<Option<DismissReason>>> = Rc::new(Cell::new(None));
        {
            let dismissed = Rc::clone(&dismissed);
            panel.on_close(move |_, reason| dismissed.set(Some(reason)));
        }
        let (events_tx, events) = unbounded_channel();
        let mut state = State {
            window,
            parent,
            key,
            scope,
            open,
            wants_open: false,
            signals,
            trigger,
            tooltip,
            panel,
            snapshot,
            face: None,
            face_job: None,
            face_generation: 0,
            plan: None,
            plan_generation: 0,
            plan_query: None,
            handoff: None,
            menu: None,
            alert: None,
            events,
            events_tx,
            sign_in: None,
            awaiting_alert: false,
            dismissed,
            tabbed_out: Rc::new(Cell::new(false)),
            session: None,
        };
        self.start_session_watch(app, &mut state);
        if let Some(user_id) = state
            .snapshot
            .account
            .as_ref()
            .map(|account| SmolStr::new(account.user_id.as_str()))
        {
            self.start_plan_query(app, &mut state, user_id);
        }
        self.state = Some(state);
        self.sync(app)
    }

    pub fn sync(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(mut state) = self.state.take() else {
            return Ok(());
        };
        let result = self.sync_state(app, &mut state);
        self.state = Some(state);
        result
    }

    pub fn dispatch(&mut self, app: &mut App, event: &Event) {
        let tab = match event {
            Event::Input(InputEvent::Key {
                code: KeyCode::Tab,
                state: KeyState::Down,
                modifiers,
                ..
            }) => Some(modifiers.contains(Modifiers::SHIFT)),
            _ => None,
        };
        {
            let Some(state) = self.state.as_mut() else {
                return;
            };
            let _ = state.trigger.button.dispatch(app, event);
            if let Some(content) = &state.menu {
                let _ = content.open_account.dispatch(app, event);
                let _ = content.sign_out.dispatch(app, event);
                let _ = content.copy.dispatch(app, event);
            }
        }
        if let Some(backwards) = tab {
            self.close_menu_after_tab(app, backwards);
        }
    }

    fn close_menu_after_tab(&self, app: &mut App, backwards: bool) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        if !state.panel.is_open(app) {
            return;
        }
        let Some(popup) = state.panel.popup_node() else {
            return;
        };
        let window = state.window;
        let focused = {
            let Some(target) = app.window(window) else {
                return;
            };
            let tree = target.tree();
            app.focus(window).node.filter(|node| {
                let mut cursor = Some(*node);
                while let Some(current) = cursor {
                    if current == popup {
                        return true;
                    }
                    cursor = tree.get(current).ok().and_then(|entry| entry.parent());
                }
                false
            })
        };
        if focused.is_some() {
            return;
        }
        state.tabbed_out.set(true);
        state.panel.close_now(app);
        let _ = app.set_focus(window, Some(state.trigger.node));
        if backwards {
            app.focus_prev(window);
        } else {
            app.focus_next(window);
        }
    }

    pub fn release(&mut self, app: &mut App) {
        let Some(mut state) = self.state.take() else {
            return;
        };
        state.sign_in = None;
        state.session = None;
        if let Some(alert) = state.alert.take() {
            alert.release(app);
        }
        self.release_menu_content(app, &mut state);
        state.panel.release(app);
        state.tooltip.release(app);
        state.trigger.button.release(app);
        let _ = app.release_scope(state.scope);
    }

    #[must_use]
    pub fn is_menu_open(&self, app: &App) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.wants_open && state.panel.is_open(app))
    }

    #[must_use]
    pub fn copied_address(&self, app: &App) -> Option<SmolStr> {
        let state = self.state.as_ref()?;
        app.read(&state.signals.copied).clone()
    }

    #[must_use]
    pub fn trigger_node(&self) -> Option<NodeId> {
        self.state.as_ref().map(|state| state.trigger.node)
    }

    #[must_use]
    pub fn account(&self) -> Option<&AccountConfig> {
        self.state
            .as_ref()
            .and_then(|state| state.snapshot.account.as_ref())
    }

    #[must_use]
    pub fn plan(&self) -> Option<PlanCode> {
        self.state.as_ref().and_then(|state| state.plan)
    }

    #[must_use]
    pub fn is_waiting_for_browser(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.sign_in.is_some())
    }

    fn sync_state(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        if app.window(state.window).is_none() {
            return Ok(());
        }
        self.poll_events(app, state)?;
        self.refresh_settings(app, state)?;
        self.apply_requests(app, state)?;
        self.sync_face_job(app, state);
        self.sync_menu(app, state)?;
        self.sync_trigger(app, state)?;
        self.sync_tooltip(app, state);
        self.sync_alert(app, state)?;
        self.sync_plan_label(app, state);

        Ok(())
    }

    fn poll_events(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        while let Ok(event) = state.events.try_recv() {
            match event {
                MenuEvent::Face {
                    wallet,
                    generated,
                    result,
                } => self.apply_face(app, state, wallet, generated, result),
                MenuEvent::Plan {
                    generation,
                    user_id,
                    result,
                } => self.apply_plan(state, generation, &user_id, result),
                MenuEvent::SignIn { outcome } => self.finish_sign_in(app, state, outcome)?,
                MenuEvent::Handoff { user_id, result } => {
                    self.finish_handoff(app, state, &user_id, result)?
                }
                MenuEvent::Invalidated => self.forget_invalidated_account(app, state),
            }
        }

        Ok(())
    }

    fn refresh_settings(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        let carried = self.host.snapshot_signal(app);
        if carried == state.snapshot {
            return Ok(());
        }
        let snapshot = self.host.settings().read(app);
        if snapshot == state.snapshot {
            state.snapshot = snapshot;
            return Ok(());
        }
        let previous_user = state
            .snapshot
            .account
            .as_ref()
            .map(|account| account.user_id.clone());
        let next_user = snapshot
            .account
            .as_ref()
            .map(|account| account.user_id.clone());
        let previous_wallet = state
            .snapshot
            .account
            .as_ref()
            .map(|account| account.wallet_address.clone());
        let next_wallet = snapshot
            .account
            .as_ref()
            .map(|account| account.wallet_address.clone());
        state.snapshot = snapshot;

        if previous_user != next_user {
            self.close_menu(app, state);
            self.clear_plan(state);
            if let Some(user_id) = next_user {
                self.start_plan_query(app, state, SmolStr::new(user_id));
            }
        }
        if previous_wallet != next_wallet {
            state.face = None;
            state.face_job = None;
        }

        Ok(())
    }

    fn apply_requests(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        let Some(request) = *app.read(&state.signals.request) else {
            return Ok(());
        };
        app.write(&state.signals.request, None);
        match request {
            MenuRequest::Trigger => {
                if state.snapshot.account.is_some() {
                    state.wants_open = !state.wants_open;
                    if !state.wants_open {
                        state.panel.close(app);
                    }
                } else {
                    self.start_sign_in(app, state)?;
                }
            }
            MenuRequest::OpenAccount => {
                self.close_menu(app, state);
                self.open_account(app, state);
            }
            MenuRequest::SignOut => {
                self.close_menu(app, state);
                self.confirm_sign_out(app, state)?;
            }
            MenuRequest::CopyAddress => self.copy_address(app, state),
            MenuRequest::CancelSignIn => self.cancel_sign_in(app, state),
            MenuRequest::ConfirmSignOut => self.sign_out(app, state)?,
        }

        Ok(())
    }

    fn copy_address(&self, app: &mut App, state: &mut State) {
        let Some(address) = state
            .snapshot
            .account
            .as_ref()
            .map(|account| SmolStr::new(account.wallet_address.as_str()))
        else {
            return;
        };
        app.write(&state.signals.copied, Some(address.clone()));
        if let Err(error) = app.set_clipboard_text(address.as_str()) {
            log::warn!("failed to copy the account address: {error}");
        }
    }

    fn sync_face_job(&self, app: &mut App, state: &mut State) {
        let Some(account) = state.snapshot.account.as_ref() else {
            return;
        };
        let stored = crate::account::avatar_of(&state.snapshot).cloned();
        let drawn = state.face.as_ref().map(|face| face.svg.clone());
        if stored.is_some() && drawn == stored {
            return;
        }
        let wallet = SmolStr::new(account.wallet_address.as_str());
        let job = face_job_key(&wallet, stored.as_deref());
        if state.face_job.as_ref() == Some(&job) {
            return;
        }
        state.face_job = Some(job);
        let runtime = self.host.runtime().clone();
        let (events, handle, window) = (state.events_tx.clone(), app.handle(), state.window);
        let generated = stored.is_none();
        let job_wallet = wallet;
        self.host.runtime().spawn(async move {
            let result = crate::avatar::render_face(job_wallet.clone(), stored, runtime).await;
            let _ = events.send(MenuEvent::Face {
                wallet: job_wallet,
                generated,
                result,
            });
            handle.send(move |app| {
                let _ = app.request_repaint(window);
            });
        });
    }

    fn apply_face(
        &self,
        app: &mut App,
        state: &mut State,
        wallet: SmolStr,
        generated: bool,
        result: Result<(SmolStr, SmolStr), AvatarError>,
    ) {
        let current = state
            .snapshot
            .account
            .as_ref()
            .is_some_and(|account| account.wallet_address == wallet.as_str());
        if !current {
            log::debug!("a generated avatar no longer belonged to the signed-in account");

            return;
        }
        let (wallet, svg) = match result {
            Ok(face) => face,
            Err(error) => {
                log::warn!("failed to produce the wallet avatar: {error}");

                return;
            }
        };
        state.face_job = None;
        if generated {
            let settings = Rc::clone(self.host.settings());
            if !settings.store_avatar_if_current(app, wallet.as_str(), svg.to_string()) {
                log::warn!("a generated avatar no longer belonged to the signed-in account");

                return;
            }
        }
        state.face_generation = state.face_generation.wrapping_add(1);
        let pending = match app.insert_svg_async_for_window(
            state.window,
            Bytes::copy_from_slice(svg.as_bytes()),
            LogicalSize::new(
                px(crate::menu::ACCOUNT_AVATAR_SIZE),
                px(crate::menu::ACCOUNT_AVATAR_SIZE),
            ),
        ) {
            Ok(pending) => pending,
            Err(error) => {
                log::warn!("failed to register the wallet avatar: {error}");

                return;
            }
        };
        state.face = Some(FaceTexture {
            pending,
            svg,
            generation: state.face_generation,
        });
    }

    fn start_plan_query(&self, app: &mut App, state: &mut State, user_id: SmolStr) {
        let generation = state.plan_generation;
        state.plan_query = Some((generation, user_id.clone()));
        let accounts = Arc::clone(self.host.accounts());
        let (events, handle, window) = (state.events_tx.clone(), app.handle(), state.window);
        self.host.runtime().spawn(async move {
            let result = accounts.current_plan(user_id.as_str()).await;
            let _ = events.send(MenuEvent::Plan {
                generation,
                user_id,
                result,
            });
            handle.send(move |app| {
                let _ = app.request_repaint(window);
            });
        });
    }

    fn apply_plan(
        &self,
        state: &mut State,
        generation: u64,
        user_id: &str,
        result: Result<Option<PlanCode>, kytrix_service_provider::auth::model::AuthError>,
    ) {
        let is_current = state.plan_generation == generation
            && state
                .snapshot
                .account
                .as_ref()
                .is_some_and(|account| account.user_id == user_id);
        if !is_current {
            log::debug!("dropped the answer to a tier query for an account that moved on");

            return;
        }
        state.plan_query = None;
        match result {
            Ok(plan) => state.plan = plan,
            Err(error) => {
                state.plan = None;
                log::warn!("failed to inspect the active account plan: {error}");
            }
        }
    }

    fn clear_plan(&self, state: &mut State) {
        state.plan_generation = state.plan_generation.wrapping_add(1);
        state.plan_query = None;
        state.plan = None;
    }

    fn sync_plan_label(&self, app: &mut App, state: &mut State) {
        let label = plan_label(state.plan, self.host.translate());
        app.write(&state.signals.plan, label);
    }

    fn sync_trigger(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        let language = self.host.language(app);
        let shape = TriggerShape {
            signed_in: state.snapshot.account.is_some(),
            language,
            face: state.face.as_ref().map(|face| face.generation),
        };
        if state.trigger.shape != shape {
            self.rebuild_trigger(app, state)?;
        }
        state.trigger.button.sync(app)?;
        let open = *app.read(&state.open);
        state.trigger.button.set_selected(app, open);

        Ok(())
    }

    fn rebuild_trigger(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        let was_open = state.wants_open && state.panel.is_open(app);
        remove_if_present(app, state.window, state.trigger.node);
        state.trigger.button.release(app);
        state.trigger = TriggerBuild {
            host: &self.host,
            window: state.window,
            parent: state.parent,
            key: &state.key,
            snapshot: &state.snapshot,
            face: state.face.as_ref(),
            requests: state.signals.request,
        }
        .build(app)?;
        state.tooltip.attach(app, state.window, state.trigger.node);
        if was_open {
            let anchor = Anchor::Node {
                node: state.trigger.node,
            };
            if state.panel.is_open(app) {
                if !state.panel.set_anchor(app, anchor) {
                    log::warn!("failed to re-anchor the account menu");
                }
            } else {
                state.wants_open = true;
                self.open_menu(app, state)?;
            }
        }

        Ok(())
    }

    fn open_menu(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        if state.panel.is_open(app) {
            return Ok(());
        }
        let Some(account) = state.snapshot.account.as_ref() else {
            return Ok(());
        };
        let trigger = state.trigger.node;
        let mut spec = PopupSpec::new(Anchor::Node { node: trigger }, menu_placement());
        spec.dismiss = DismissPolicy::Chain {
            outside: OutsidePress::Replay,
            escape: EscapePolicy::CloseTopmost,
            anchor_lost: true,
            focus_lost: true,
        };
        spec.focus = FocusPolicy::Take {
            restore: RestoreFocus::Opener,
        };
        spec.opener = Some(trigger);
        spec.animation = PopupAnimation::Fade;
        spec.a11y = PopupA11y {
            role: Some(A11yRole::Menu),
            label: Some(trigger_a11y_label(&state.snapshot, self.host.translate())),
            ..PopupA11y::default()
        };
        state
            .panel
            .open(app, state.window, spec, |_, _, _| Ok(()))
            .map_err(popup_engine_error)?;
        let Some(panel) = state.panel.body_node() else {
            return Err(EngineError::UnknownWindow {
                window: state.window,
            });
        };
        let account = SignedInAccount::from(account);
        let content = MenuContent::build(
            app,
            &self.host,
            state.window,
            panel,
            &state.key,
            &account,
            state.face.as_ref(),
            &state.signals,
        )?;
        state.menu = Some(content);
        app.write(&state.open, true);

        Ok(())
    }

    fn close_menu(&self, app: &mut App, state: &mut State) {
        state.wants_open = false;
        state.panel.close(app);
    }

    fn release_menu_content(&self, app: &mut App, state: &mut State) {
        if let Some(content) = state.menu.take() {
            remove_if_present(app, state.window, content.root);
            content.release(app);
        }
    }

    fn sync_menu(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        let was_open = state.panel.is_open(app);
        state.panel.sync(app);
        if state.tabbed_out.take() {
            state.wants_open = false;
        }
        if let Some(reason) = state.dismissed.take()
            && reason != DismissReason::Programmatic
        {
            state.wants_open = false;
        }
        if was_open && !state.panel.is_open(app) {
            state.wants_open = false;
        }
        if !state.panel.is_open(app) {
            app.write(&state.open, false);
            if state.panel.id().is_none() {
                if state.wants_open && state.snapshot.account.is_some() {
                    self.open_menu(app, state)?;
                } else {
                    self.release_menu_content(app, state);
                }
            }

            return Ok(());
        }
        app.write(&state.open, true);
        let Some(account) = state.snapshot.account.as_ref() else {
            self.close_menu(app, state);

            return Ok(());
        };
        let shape = MenuShape {
            language: self.host.language(app),
            face: state.face.as_ref().map(|face| face.generation),
        };
        if state
            .menu
            .as_ref()
            .is_some_and(|content| content.shape != shape)
        {
            let account = account.clone();
            self.rebuild_menu_content(app, state, &account)?;
        }
        if let Some(content) = state.menu.as_ref() {
            content.sync(app)?;
        }

        Ok(())
    }

    fn rebuild_menu_content(
        &self,
        app: &mut App,
        state: &mut State,
        account: &AccountConfig,
    ) -> Result<(), EngineError> {
        let Some(panel) = state.panel.body_node() else {
            return Ok(());
        };
        if let Some(previous) = state.menu.take() {
            remove_if_present(app, state.window, previous.root);
            previous.release(app);
        }
        let account = SignedInAccount::from(account);
        let content = MenuContent::build(
            app,
            &self.host,
            state.window,
            panel,
            &state.key,
            &account,
            state.face.as_ref(),
            &state.signals,
        )?;
        state.menu = Some(content);

        Ok(())
    }

    fn sync_tooltip(&self, app: &mut App, state: &mut State) {
        let open = *app.read(&state.open);
        let content = if open {
            None
        } else {
            Some(TooltipContent::new(hint_label(
                &state.snapshot,
                self.host.translate(),
            )))
        };
        state.tooltip.set_content(content);
        state.tooltip.sync(app);
    }

    fn sync_alert(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        let Some(alert) = state.alert.clone() else {
            return Ok(());
        };
        alert.sync(app).map_err(dialog_engine_error)?;
        if !alert.is_open(app) {
            state.alert = None;
            alert.release(app);
        }

        Ok(())
    }

    fn show_alert(
        &self,
        app: &mut App,
        state: &mut State,
        content: AlertContent,
    ) -> Result<(), EngineError> {
        let key = format_smolstr!("{}:alert", state.key);
        let alert = dialogs::build(app, &self.host, key, content);
        alert.open(app, state.window).map_err(dialog_engine_error)?;
        if let Some(previous) = state.alert.replace(alert) {
            previous.release(app);
        }

        Ok(())
    }

    fn dismiss_alert(&self, app: &mut App, state: &mut State) {
        if let Some(alert) = state.alert.as_ref() {
            alert.close(app);
        }
    }

    fn start_sign_in(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        self.cancel_sign_in(app, state);
        let translate = self.host.translate();
        let dpop_key = match self.host.accounts().prepare_login() {
            Ok(dpop_key) => dpop_key,
            Err(error) => {
                return self.show_alert(
                    app,
                    state,
                    AlertContent::Report {
                        title: t_smol!(translate, "window.account.sign_in"),
                        message: AccountFailure::Service(&error).translated_message(translate),
                        confirm: t_smol!(translate, "common.confirm"),
                        on_confirm: None,
                    },
                );
            }
        };
        let attempt = match oauth::prepare_login(dpop_key) {
            Ok(attempt) => attempt,
            Err(error) => {
                return self.show_alert(
                    app,
                    state,
                    AlertContent::Report {
                        title: t_smol!(translate, "window.account.sign_in"),
                        message: error.translated_message(translate),
                        confirm: t_smol!(translate, "common.confirm"),
                        on_confirm: None,
                    },
                );
            }
        };
        let authorization_url = attempt.authorization_url().to_owned();
        let accounts = Arc::clone(self.host.accounts());
        let (cancel, cancelled) = oneshot::channel();
        let (events, handle, window) = (state.events_tx.clone(), app.handle(), state.window);
        self.host.runtime().spawn(async move {
            let exchange = move |dpop_key, code, redirect_uri, code_verifier| {
                let accounts = Arc::clone(&accounts);
                async move {
                    accounts
                        .exchange_authorization_code(dpop_key, code, redirect_uri, code_verifier)
                        .await
                }
            };
            let outcome = tokio::select! {
                result = oauth::run_login(attempt, exchange) => Some(result),
                _ = cancelled => None,
            };
            let _ = events.send(MenuEvent::SignIn { outcome });
            handle.send(move |app| {
                let _ = app.request_repaint(window);
            });
        });
        state.sign_in = Some(cancel);
        let request = state.signals.request;
        let confirm = t_smol!(translate, "window.account.cancel_sign_in");
        let on_confirm: AlertAction = Rc::new(move |app: &mut App| {
            let _ = app.write(&request, Some(MenuRequest::CancelSignIn));
            let _ = app.request_repaint(window);
        });
        self.show_alert(
            app,
            state,
            AlertContent::Report {
                title: t_smol!(translate, "window.account.sign_in"),
                message: t_smol!(translate, "window.account.awaiting_authorization"),
                confirm,
                on_confirm: Some(on_confirm),
            },
        )?;
        state.awaiting_alert = true;
        self.host.open_url(&authorization_url);

        Ok(())
    }

    fn cancel_sign_in(&self, app: &mut App, state: &mut State) {
        state.sign_in = None;
        state.awaiting_alert = false;
        self.dismiss_alert(app, state);
    }

    fn finish_sign_in(
        &self,
        app: &mut App,
        state: &mut State,
        outcome: Option<Result<AccountConfig, LoginError>>,
    ) -> Result<(), EngineError> {
        state.sign_in = None;
        let was_awaiting = std::mem::take(&mut state.awaiting_alert);
        let translate = self.host.translate();
        match outcome {
            Some(Ok(account)) => {
                let wallet = SmolStr::new(account.wallet_address.as_str());
                let kind = crate::account::wallet_kind_label(account.wallet_kind);
                self.host.settings().store_account(app, account);
                self.show_alert(
                    app,
                    state,
                    AlertContent::Report {
                        title: t_smol!(translate, "window.account.authorization_complete"),
                        message: t_smol!(
                            translate,
                            "window.account.authorization_complete_message",
                            wallet = wallet,
                            kind = kind
                        ),
                        confirm: t_smol!(translate, "common.confirm"),
                        on_confirm: None,
                    },
                )
            }
            Some(Err(error)) => self.show_alert(
                app,
                state,
                AlertContent::Report {
                    title: t_smol!(translate, "window.account.sign_in"),
                    message: error.translated_message(translate),
                    confirm: t_smol!(translate, "common.confirm"),
                    on_confirm: None,
                },
            ),
            None => {
                if was_awaiting {
                    self.dismiss_alert(app, state);
                }

                Ok(())
            }
        }
    }

    fn open_account(&self, app: &mut App, state: &mut State) {
        let Some(user_id) = state
            .snapshot
            .account
            .as_ref()
            .map(|account| SmolStr::new(account.user_id.as_str()))
        else {
            return;
        };
        state.handoff = Some(user_id.clone());
        let accounts = Arc::clone(self.host.accounts());
        let (events, handle, window) = (state.events_tx.clone(), app.handle(), state.window);
        self.host.runtime().spawn(async move {
            let result = accounts.create_dashboard_handoff().await;
            let _ = events.send(MenuEvent::Handoff { user_id, result });
            handle.send(move |app| {
                let _ = app.request_repaint(window);
            });
        });
    }

    fn finish_handoff(
        &self,
        app: &mut App,
        state: &mut State,
        user_id: &str,
        result: Result<String, kytrix_service_provider::auth::model::AuthError>,
    ) -> Result<(), EngineError> {
        state.handoff = None;
        let is_current = state
            .snapshot
            .account
            .as_ref()
            .is_some_and(|account| account.user_id == user_id);
        if !is_current {
            log::debug!("dropped a dashboard handoff for an account that moved on");

            return Ok(());
        }
        match result {
            Ok(code) => {
                self.host
                    .open_url(format_smolstr!("{ACCOUNT_ORIGIN}/dashboard#{code}").as_str());

                Ok(())
            }
            Err(error) => {
                let translate = self.host.translate();
                self.show_alert(
                    app,
                    state,
                    AlertContent::Report {
                        title: t_smol!(translate, "window.account.open_account"),
                        message: AccountFailure::Service(&error).translated_message(translate),
                        confirm: t_smol!(translate, "common.confirm"),
                        on_confirm: None,
                    },
                )
            }
        }
    }

    fn confirm_sign_out(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        if state.snapshot.account.is_none() {
            return Ok(());
        }
        let translate = self.host.translate();
        let request = state.signals.request;
        let window = state.window;
        let on_confirm: AlertAction = Rc::new(move |app: &mut App| {
            let _ = app.write(&request, Some(MenuRequest::ConfirmSignOut));
            let _ = app.request_repaint(window);
        });
        self.show_alert(
            app,
            state,
            AlertContent::Question {
                title: t_smol!(translate, "window.account.sign_out"),
                message: t_smol!(translate, "window.account.sign_out_confirm"),
                confirm: t_smol!(translate, "window.account.sign_out"),
                cancel: t_smol!(translate, "common.cancel"),
                on_confirm,
            },
        )
    }

    fn sign_out(&self, app: &mut App, state: &mut State) -> Result<(), EngineError> {
        if state.snapshot.account.is_none() {
            return Ok(());
        }
        self.clear_plan(state);
        self.close_menu(app, state);
        self.cancel_sign_in(app, state);
        let revocation = self.host.accounts().discard_local_session();
        self.host.settings().clear_account(app);
        if let Some(revocation) = revocation {
            let accounts = Arc::clone(self.host.accounts());
            self.host.runtime().spawn(async move {
                accounts.revoke_session(revocation).await;
            });
        }

        Ok(())
    }

    fn forget_invalidated_account(&self, app: &mut App, state: &mut State) {
        if state.snapshot.account.is_none() {
            return;
        }
        self.host.settings().clear_account(app);
    }

    fn start_session_watch(&self, app: &mut App, state: &mut State) {
        let accounts = Arc::clone(self.host.accounts());
        let (cancel, cancelled) = oneshot::channel();
        let (events, handle, window) = (state.events_tx.clone(), app.handle(), state.window);
        self.host.runtime().spawn(async move {
            let queried = accounts.local_session().await;
            let mut watch = SessionWatch::new(accounts.session_changes());
            let mut clears_account = watch.reconcile(queried);
            let mut cancelled = cancelled;
            loop {
                if clears_account {
                    let _ = events.send(MenuEvent::Invalidated);
                    handle.send(move |app| {
                        let _ = app.request_repaint(window);
                    });
                }
                let next = tokio::select! {
                    _ = &mut cancelled => return,
                    next = watch.changed() => next,
                };
                match next {
                    Some(clears) => clears_account = clears,
                    None => return,
                }
            }
        });
        state.session = Some(cancel);
    }

    #[cfg(test)]
    pub(crate) fn hint(&self) -> Option<Tooltip> {
        self.state.as_ref().map(|state| state.tooltip.clone())
    }

    #[cfg(test)]
    pub(crate) fn menu_panel(&self) -> Option<&PopupPanel> {
        self.state.as_ref().map(|state| &state.panel)
    }

    #[cfg(test)]
    pub(crate) fn content(&self) -> Option<&MenuContent> {
        self.state.as_ref().and_then(|state| state.menu.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn alert(&self) -> Option<&Dialog> {
        self.state.as_ref().and_then(|state| state.alert.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn alert_confirm(&self) -> Option<Button> {
        self.alert()?.with_alert(|alert| alert.ok_button().clone())
    }

    #[cfg(test)]
    pub(crate) fn alert_cancel(&self) -> Option<Button> {
        self.alert()?
            .with_alert(|alert| alert.cancel_button().cloned())
            .flatten()
    }

    #[cfg(test)]
    pub(crate) fn face(&self) -> Option<(&SmolStr, u64)> {
        self.state
            .as_ref()
            .and_then(|state| state.face.as_ref())
            .map(|face| (&face.svg, face.generation))
    }

    #[cfg(test)]
    pub(crate) fn plan_label(&self, app: &App) -> Option<SmolStr> {
        self.state
            .as_ref()
            .map(|state| app.read(&state.signals.plan).clone())
    }

    #[cfg(test)]
    pub(crate) fn deliver(&self, event: MenuEvent) {
        if let Some(state) = self.state.as_ref() {
            let _ = state.events_tx.send(event);
        }
    }

    #[cfg(test)]
    pub(crate) fn finish_sign_in_for_test(
        &mut self,
        app: &mut App,
        outcome: Option<Result<AccountConfig, LoginError>>,
    ) {
        self.deliver(MenuEvent::SignIn { outcome });
        let _ = self.sync(app);
    }

    #[cfg(test)]
    pub(crate) fn start_sign_in_for_test(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(mut state) = self.state.take() else {
            return Ok(());
        };
        let result = self.start_sign_in(app, &mut state);
        self.state = Some(state);

        result
    }

    #[cfg(test)]
    pub(crate) fn confirm_sign_out_for_test(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(mut state) = self.state.take() else {
            return Ok(());
        };
        let result = self.confirm_sign_out(app, &mut state);
        self.state = Some(state);

        result
    }

    #[cfg(test)]
    pub(crate) fn sign_out_for_test(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(mut state) = self.state.take() else {
            return Ok(());
        };
        let result = self.sign_out(app, &mut state);
        self.state = Some(state);

        result
    }

    #[cfg(test)]
    pub(crate) fn plan_generation(&self) -> Option<u64> {
        self.state.as_ref().map(|state| state.plan_generation)
    }
}

struct TriggerBuild<'a> {
    host: &'a ProfileHost,
    window: WindowId,
    parent: NodeId,
    key: &'a str,
    snapshot: &'a crate::host::AccountSnapshot,
    face: Option<&'a FaceTexture>,
    requests: Signal<Option<MenuRequest>>,
}

impl TriggerBuild<'_> {
    fn build(&self, app: &mut App) -> Result<Trigger, EngineError> {
        let language = self.host.language(app);
        let button = Button::new(
            app,
            self.host.theme().clone(),
            format_smolstr!("{key}:trigger", key = self.key),
        )
        .ghost()
        .small()
        .a11y_label(trigger_a11y_label(self.snapshot, self.host.translate()))
        .on_click(trigger_on_click(self.requests));
        let node = button.build(app, self.window, self.parent)?;
        let face_size = if self.face.is_some() {
            TRIGGER_ACCOUNT_AVATAR_SIZE
        } else {
            TRIGGER_AVATAR_SIZE
        };
        let face = NodeBuilder::boxed()
            .id(TRIGGER_AVATAR_ID)
            .style(
                ui_core::paint::style_builder::StyleBuilder::new()
                    .size(px(face_size), px(face_size))
                    .items_center()
                    .justify_center()
                    .build(),
            )
            .build(
                app.window_mut(self.window)
                    .ok_or(EngineError::UnknownWindow {
                        window: self.window,
                    })?
                    .tree_mut(),
                node,
            )?;
        match self.face {
            Some(texture) => {
                NodeBuilder::image_pending(texture.pending, ui_core::node::image::ImageFit::Cover)
                    .style(
                        ui_core::paint::style_builder::StyleBuilder::new()
                            .size(px(face_size), px(face_size))
                            .build(),
                    )
                    .build(
                        app.window_mut(self.window)
                            .ok_or(EngineError::UnknownWindow {
                                window: self.window,
                            })?
                            .tree_mut(),
                        face,
                    )?;
            }
            None => {
                ui_kit::kit::icon::IconSpec::new(ui_kit::kit::icon::IconKind::User)
                    .with_size(px(face_size))
                    .build_themed(
                        app,
                        self.window,
                        face,
                        self.host.theme(),
                        ui_kit::theme::role::Role::FgMuted,
                    )
                    .map_err(|error| trigger_icon_error(self.window, error))?;
            }
        }

        Ok(Trigger {
            button,
            node,
            shape: TriggerShape {
                signed_in: self.snapshot.account.is_some(),
                language,
                face: self.face.as_ref().map(|face| face.generation),
            },
        })
    }
}

fn trigger_on_click(
    request: Signal<Option<MenuRequest>>,
) -> impl Fn(&mut ui_core::interaction::ActionCtx<'_>) + 'static {
    move |ctx| {
        ctx.write(&request, Some(MenuRequest::Trigger));
        let window = ctx.window();
        let _ = ctx.app_mut().request_repaint(window);
    }
}

fn trigger_icon_error(window: WindowId, error: ui_kit::kit::icon::IconError) -> EngineError {
    match error {
        ui_kit::kit::icon::IconError::Node(error) => error,
        _ => EngineError::UnknownWindow { window },
    }
}

fn trigger_a11y_label(snapshot: &crate::host::AccountSnapshot, translate: &Translate) -> SmolStr {
    match snapshot.account.as_ref() {
        Some(account) => SignedInAccount::from(account).shortened_address().clone(),
        None => t_smol!(translate, "window.account.sign_in"),
    }
}

fn hint_label(snapshot: &crate::host::AccountSnapshot, translate: &Translate) -> SmolStr {
    trigger_a11y_label(snapshot, translate)
}

fn face_job_key(wallet: &str, stored: Option<&str>) -> SmolStr {
    match stored {
        Some(svg) => format_smolstr!("{wallet}|{svg}"),
        None => format_smolstr!("{wallet}|"),
    }
}

fn remove_if_present(app: &mut App, window: WindowId, node: NodeId) {
    let present = app
        .window(window)
        .is_some_and(|target| target.tree().get(node).is_ok());
    if present && let Err(error) = app.remove_node(window, node) {
        log::warn!("failed to remove an account control node: {error}");
    }
}

fn menu_placement() -> PlacementSpec {
    PlacementSpec {
        side: Side::Bottom,
        align: Alignment::End,
        fallbacks: vec![Placement::new(Side::Top, Alignment::End)].into(),
        ..PlacementSpec::default()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use i18n::{language::codes::LanguageCode, t_smol};
    use kytrix_service_provider::auth::{
        constants::ACCOUNT_ORIGIN,
        model::{PlanCode, SessionAvailability},
    };
    use smol_str::SmolStr;
    use ui_core::{
        event::{KeyCode, Modifiers},
        math::{DevicePixelRatio, LogicalSize, px},
        node::{id::NodeId, image::ImageSource, tree::NodeKind},
        popup::PopupTier,
        resources::ImageResourceKind,
    };
    use ui_kit::kit::size::UnifiedSize;
    use widget::error::TranslatedError;

    use super::{MenuEvent, ProfileMenu};
    use crate::{
        account::shortened_wallet_address,
        host::{AccountSettings, AccountSnapshot},
        menu::{ACCOUNT_AVATAR_SIZE, MENU_WIDTH},
        oauth::{AccountFailure, LoginError},
        profile::TriggerShape,
        test_support::{
            AVATAR_SVG, ETHEREUM, HANDOFF_CODE, Harness, SOLANA, Step, configured,
            ethereum_account, other_account, translate,
        },
    };

    fn en() -> i18n::translate::Translate {
        translate(LanguageCode::En)
    }

    fn zh() -> i18n::translate::Translate {
        translate(LanguageCode::ZhCn)
    }

    fn hint_text(harness: &Harness) -> SmolStr {
        harness
            .menu()
            .hint()
            .expect("the control builds a hint")
            .content()
            .expect("the hint says what pressing the control does")
            .text
    }

    fn drawn(harness: &Harness, prefix: &str) -> String {
        let node = harness
            .find(prefix)
            .unwrap_or_else(|| panic!("nothing draws {prefix}; ids: {:?}", harness.debug_ids()));
        harness.text_of(node)
    }

    fn bounds(harness: &Harness, prefix: &str) -> ui_core::math::LogicalRect {
        let node = harness
            .find(prefix)
            .unwrap_or_else(|| panic!("nothing draws {prefix}; ids: {:?}", harness.debug_ids()));
        harness
            .bounds(node)
            .unwrap_or_else(|| panic!("{prefix} is not laid out"))
    }

    fn centre(rect: ui_core::math::LogicalRect) -> ui_core::math::LogicalPoint {
        ui_core::math::LogicalPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        )
    }

    fn show_menu(harness: &mut Harness) {
        harness.open_menu();
        assert!(
            harness.menu().is_menu_open(harness.app()),
            "the menu opens on a press; ids: {:?}",
            harness.debug_ids()
        );
    }

    fn shortened() -> SmolStr {
        shortened_wallet_address(ETHEREUM, app_config::settings::AccountWalletKind::Ethereum)
    }

    fn signed_out_with(
        configure: impl FnOnce(&crate::test_support::FakeAccountService),
    ) -> Harness {
        let accounts = crate::test_support::FakeAccountService::new(ethereum_account());
        configure(&accounts);

        Harness::with(AccountSnapshot::default(), accounts)
    }

    fn signed_in_with(configure: impl FnOnce(&crate::test_support::FakeAccountService)) -> Harness {
        let accounts = crate::test_support::FakeAccountService::new(ethereum_account());
        configure(&accounts);

        Harness::with(configured(ethereum_account()), accounts)
    }

    #[test]
    fn the_control_should_be_the_title_bars_square() {
        let harness = Harness::new();
        let trigger = harness
            .menu()
            .trigger_node()
            .expect("the control builds a trigger");

        assert_eq!(
            harness
                .bounds(trigger)
                .expect("the trigger is laid out")
                .size
                .height,
            UnifiedSize::Small.h(),
            "the control is the title bar's control height"
        );
        assert_eq!(
            bounds(&harness, "TEST_PROFILE_TRIGGER_AVATAR").size,
            LogicalSize::new(px(16.0), px(16.0)),
            "the placeholder face is the size the title bar's other marks take"
        );
    }

    #[test]
    fn pressing_the_control_with_nobody_signed_in_should_start_a_sign_in() {
        let mut harness = Harness::new();

        harness.click_trigger();
        harness.settle(3);

        assert_eq!(
            harness.accounts().count(|state| state.prepared),
            1,
            "the press asks the account service for a sign-in"
        );
        assert!(
            harness.menu().is_waiting_for_browser(),
            "the control waits for the browser the press opened"
        );
        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the wait is reported where the user is"
        );
        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "a signed-out control opens no menu between the press and the sign-in"
        );
        assert!(
            harness
                .opened_url()
                .is_some_and(|url| url.contains("/login?")),
            "the press opens the authorization page: {:?}",
            harness.opened_url()
        );
    }

    #[test]
    fn the_hint_on_a_signed_out_control_should_be_the_sign_in() {
        let harness = Harness::new();

        assert_eq!(
            hint_text(&harness),
            t_smol!(en(), "window.account.sign_in"),
            "the hint is the sign-in the control performs"
        );
    }

    #[test]
    fn the_hint_on_a_signed_in_control_should_be_the_shortened_address() {
        let harness = Harness::signed_in();

        assert_eq!(
            hint_text(&harness),
            shortened(),
            "the hint names the account the menu is about"
        );
    }

    #[test]
    fn hovering_the_control_should_show_the_hint() {
        let mut harness = Harness::new();
        harness.hover_trigger();
        harness.settle(2);
        let hint = harness.menu().hint().expect("the control builds a hint");
        assert!(
            !hint.is_visible(harness.app()),
            "a hint shows after its delay, not on the frame the pointer arrives"
        );

        harness.advance(Duration::from_millis(600));
        harness.settle(2);

        assert!(
            hint.is_visible(harness.app()),
            "the hint shows once its delay passed"
        );
    }

    #[test]
    fn an_open_menu_should_take_the_hint_away() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);

        assert_eq!(
            harness.menu().hint().expect("a hint").content(),
            None,
            "a hint over the menu's first entry would take the presses meant for it"
        );
    }

    #[test]
    fn the_menu_should_show_the_signed_in_account() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);

        let panel = harness
            .menu()
            .menu_panel()
            .and_then(|panel| panel.panel_node())
            .expect("the menu draws a panel");
        assert_eq!(
            harness
                .bounds(panel)
                .expect("the panel is laid out")
                .size
                .width,
            px(MENU_WIDTH),
            "the menu is the one width the account block is centred on"
        );
        let stack = harness
            .app()
            .popup_stack(harness.window())
            .expect("the window owns a popup stack");
        assert_eq!(
            stack
                .entries
                .iter()
                .map(|entry| entry.tier)
                .collect::<Vec<_>>(),
            [PopupTier::Auto],
            "a menu belongs in the auto tier"
        );
        assert_eq!(
            harness.overlay_count(),
            1,
            "the menu is one popup in the window"
        );
        for (id, what) in [
            ("TEST_PROFILE_MENU", "the menu's content"),
            ("TEST_PROFILE_ACCOUNT", "the account block"),
            ("TEST_PROFILE_ACCOUNT_AVATAR", "the account's face"),
            ("TEST_PROFILE_BRAND", "the wallet family's mark"),
            ("TEST_PROFILE_PLAN", "the subscription tier"),
            ("TEST_PROFILE_ADDRESS", "the account's address"),
        ] {
            assert!(harness.find(id).is_some(), "the menu does not draw {what}");
        }
        let address = harness
            .find("TEST_PROFILE_ADDRESS")
            .expect("the account address is drawn");
        assert_eq!(harness.node_text(address), shortened());
        let menu_root = harness
            .find("TEST_PROFILE_MENU")
            .expect("the menu is drawn");
        assert!(
            harness.has_text(
                menu_root,
                t_smol!(en(), "window.account.open_account").as_str()
            ),
            "the menu offers the account entry"
        );
        assert!(
            harness.has_text(menu_root, t_smol!(en(), "window.account.sign_out").as_str()),
            "the menu offers the sign-out entry"
        );
        assert_eq!(drawn(&harness, "TEST_PROFILE_PLAN"), "Plus");
        let copies = harness
            .debug_ids()
            .into_iter()
            .filter(|id| id.ends_with(":copy:interactive"))
            .count();
        assert_eq!(
            copies, 1,
            "the menu draws one copy control, not one for every place that could build it"
        );
    }

    #[test]
    fn a_signed_in_menu_should_stack_the_account_block_top_to_bottom() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);

        let panel = bounds(&harness, "TEST_PROFILE_ACCOUNT");
        let face = bounds(&harness, "TEST_PROFILE_ACCOUNT_AVATAR");
        let badge = bounds(&harness, "TEST_PROFILE_BRAND");
        let tier = bounds(&harness, "TEST_PROFILE_PLAN");
        let address = bounds(&harness, "TEST_PROFILE_ADDRESS");

        assert_eq!(
            face.size,
            LogicalSize::new(px(ACCOUNT_AVATAR_SIZE), px(ACCOUNT_AVATAR_SIZE)),
            "the face of the account block is the largest thing in it"
        );
        assert!(
            face.origin.y + face.size.height <= tier.origin.y,
            "the tier belongs under the face"
        );
        assert!(
            tier.origin.y + tier.size.height <= address.origin.y,
            "the address belongs under the tier"
        );
        assert_eq!(
            badge.size,
            LogicalSize::new(px(20.0), px(20.0)),
            "the wallet family is a corner mark, not a line of its own"
        );
        assert!(
            centre(badge).x > centre(face).x && centre(badge).y > centre(face).y,
            "the badge belongs on the lower-right corner of the face"
        );
        assert!(
            badge.origin.x + badge.size.width <= panel.origin.x + panel.size.width,
            "a badge on the face may not hang out of the menu"
        );
    }

    #[test]
    fn hovering_the_address_should_offer_the_complete_one() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);
        let hint = harness
            .menu()
            .content()
            .expect("the menu is open")
            .address_hint
            .clone();
        assert_eq!(
            hint.content().map(|content| content.text),
            Some(SmolStr::new(ETHEREUM)),
            "the hint carries the complete address"
        );
        assert!(
            !hint.is_visible(harness.app()),
            "a tooltip nobody hovered is a tooltip in the way of what is behind it"
        );

        let address = harness
            .find("TEST_PROFILE_ADDRESS")
            .expect("the account block draws the shortened address");
        let address = harness.bounds(address).expect("the address is laid out");
        harness.move_pointer(centre(address));
        harness.settle(2);
        harness.advance(Duration::from_millis(600));
        harness.settle(2);

        assert!(
            hint.is_visible(harness.app()),
            "hovering the address shows the complete one"
        );
    }

    #[test]
    fn an_unknown_tier_should_be_shown_as_a_stand_in_rather_than_left_blank() {
        let mut harness = signed_in_with(|accounts| accounts.with(|state| state.plan = Some(None)));
        harness.settle_until(20, |harness| harness.menu().plan().is_none());
        show_menu(&mut harness);

        assert_eq!(
            drawn(&harness, "TEST_PROFILE_PLAN"),
            t_smol!(en(), "window.account.plan_unavailable")
        );
    }

    #[test]
    fn the_copy_entry_should_copy_the_complete_address() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);
        let copy = harness
            .menu()
            .content()
            .expect("the menu is open")
            .copy
            .node()
            .expect("the copy control is built");

        harness.click_node(copy);
        harness.settle(2);

        assert_eq!(
            harness.menu().copied_address(harness.app()),
            Some(SmolStr::new(ETHEREUM)),
            "the copy control asks for the complete address"
        );
        assert_ne!(
            shortened_wallet_address(ETHEREUM, app_config::settings::AccountWalletKind::Ethereum),
            ETHEREUM,
            "the address on the line is not the complete one"
        );
    }

    #[test]
    fn a_menu_left_open_when_the_account_goes_away_should_not_open_for_the_next_one() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);

        harness.clear_account();
        harness.settle(3);
        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "the menu goes with the account it was about"
        );

        harness.store_account(ethereum_account());
        harness.settle(3);
        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "the next account opens with its menu closed"
        );
    }

    #[test]
    fn choosing_the_sign_out_entry_should_close_the_menu_and_ask() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);
        let entry = harness
            .menu()
            .content()
            .expect("the menu is open")
            .sign_out
            .node()
            .expect("the sign-out entry is built");

        harness.click_node(entry);
        harness.settle(3);

        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "choosing an entry closes the menu"
        );
        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the sign-out entry asks for confirmation"
        );
        assert_eq!(
            harness.accounts().count(|state| state.discards),
            0,
            "asking is not signing out"
        );
    }

    #[test]
    fn an_outside_click_should_close_the_menu() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);

        harness.click_at(ui_core::math::LogicalPoint::new(px(4.0), px(4.0)));
        harness.settle(3);

        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "a press outside the menu closes it"
        );
    }

    fn focus_is_in_popup(harness: &Harness, node: NodeId) -> bool {
        let Some(popup) = harness
            .app()
            .popup_stack(harness.window())
            .and_then(|stack| {
                stack
                    .entries
                    .iter()
                    .find(|entry| entry.tier != PopupTier::Scrim)
                    .map(|entry| entry.node)
            })
        else {
            return false;
        };
        let tree = harness
            .app()
            .window(harness.window())
            .expect("the harness window")
            .tree();
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if current == popup {
                return true;
            }
            cursor = tree.get(current).ok().and_then(|entry| entry.parent());
        }
        false
    }

    #[test]
    fn tab_should_close_the_menu_and_move_focus_past_the_trigger() {
        let mut harness = Harness::signed_in();
        let after_one = harness.focus_stop("TEST_PROFILE_AFTER_ONE");
        let after_two = harness.focus_stop("TEST_PROFILE_AFTER_TWO");
        show_menu(&mut harness);
        let focused = harness
            .app()
            .focus(harness.window())
            .node
            .expect("the open menu takes focus");
        assert!(
            focus_is_in_popup(&harness, focused),
            "the menu starts with the focus inside its popup"
        );

        harness.press_key(KeyCode::Tab, Modifiers::empty());
        assert!(
            harness.menu().is_menu_open(harness.app()),
            "Tab moves through the menu's entries before it leaves"
        );
        assert!(
            focus_is_in_popup(
                &harness,
                harness
                    .app()
                    .focus(harness.window())
                    .node
                    .expect("the menu keeps a focused entry")
            ),
            "the menu's own entries stay reachable by Tab"
        );

        let mut tabs = 1;
        while harness.menu().is_menu_open(harness.app()) && tabs < 8 {
            harness.press_key(KeyCode::Tab, Modifiers::empty());
            tabs += 1;
        }

        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "the Tab that leaves the menu closes it instead of leaving it open behind the focus"
        );
        assert!(tabs > 1, "the menu offered more than one Tab stop");
        assert_eq!(
            harness.app().focus(harness.window()).node,
            Some(after_one),
            "leaving by Tab lands on the stop after the trigger"
        );

        show_menu(&mut harness);
        let focused = harness
            .app()
            .focus(harness.window())
            .node
            .expect("the menu takes focus again");
        assert!(
            focus_is_in_popup(&harness, focused),
            "the reopened menu takes the focus back"
        );

        harness.press_key(KeyCode::Tab, Modifiers::SHIFT);

        assert!(
            !harness.menu().is_menu_open(harness.app()),
            "Shift+Tab closes the menu too"
        );
        assert_eq!(
            harness.app().focus(harness.window()).node,
            Some(after_two),
            "Shift+Tab moves by the previous stop of the focus ring"
        );
    }

    #[test]
    fn the_account_entry_should_open_the_dashboard_with_a_one_time_code() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);
        let entry = harness
            .menu()
            .content()
            .expect("the menu is open")
            .open_account
            .node()
            .expect("the account entry is built");

        harness.click_node(entry);
        harness.settle_until(40, |harness| {
            harness.accounts().count(|state| state.handoffs) > 0
        });
        harness.settle(3);

        assert_eq!(
            harness.opened_url(),
            Some(SmolStr::new(format!(
                "{ACCOUNT_ORIGIN}/dashboard#{HANDOFF_CODE}"
            ))),
            "the entry opens the dashboard with the one-time code"
        );
        assert_eq!(harness.accounts().count(|state| state.handoffs), 1);
    }

    #[test]
    fn a_failed_account_handoff_should_not_open_the_browser() {
        let mut harness =
            signed_in_with(|accounts| accounts.with(|state| state.handoff = Step::Fail));
        show_menu(&mut harness);
        let entry = harness
            .menu()
            .content()
            .expect("the menu is open")
            .open_account
            .node()
            .expect("the account entry is built");

        harness.click_node(entry);
        harness.settle_until(40, |harness| {
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app()))
        });
        harness.settle(2);

        assert!(harness.opened_urls().is_empty(), "nothing is opened");
        assert_eq!(harness.accounts().count(|state| state.handoffs), 1);
    }

    #[test]
    fn a_sign_in_that_cannot_be_prepared_should_say_so_in_an_alert() {
        let mut harness =
            signed_out_with(|accounts| accounts.with(|state| state.prepare = Step::Fail));

        harness.click_trigger();
        harness.settle(3);

        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the reason is reported where the user asked"
        );
        assert!(
            !harness.menu().is_waiting_for_browser(),
            "a sign-in that was never opened has nothing to wait for"
        );
        assert!(harness.menu().account().is_none());
        assert_eq!(harness.opened_url(), None, "no browser is opened");
    }

    #[test]
    fn starting_a_sign_in_should_open_the_browser_and_wait_for_it() {
        let mut harness = Harness::new();

        harness.start_sign_in();

        assert_eq!(harness.accounts().count(|state| state.prepared), 1);
        assert!(
            harness.menu().is_waiting_for_browser(),
            "the alert reports a wait, it does not end one"
        );
        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the wait is reported in an alert"
        );
    }

    #[test]
    fn reading_the_waiting_alert_should_end_the_attempt() {
        let mut harness = Harness::new();
        harness.start_sign_in();

        harness.click_alert_confirm();

        assert!(
            harness.settle_until(60, |harness| !harness.menu().is_waiting_for_browser()),
            "the attempt ends where its report was read"
        );
        harness.settle(2);
        assert!(
            !harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the alert goes with the attempt it reported"
        );
        assert_eq!(
            harness.popup_total(),
            0,
            "the closed alert leaves neither a dialog nor a scrim in the popup stack"
        );
        assert!(harness.menu().account().is_none());
    }

    #[test]
    fn a_sign_in_should_be_offered_again_once_its_alert_was_read() {
        let mut harness = Harness::new();
        harness.start_sign_in();
        harness.click_alert_confirm();
        assert!(harness.settle_until(60, |harness| { !harness.menu().is_waiting_for_browser() }));

        harness.start_sign_in();

        assert_eq!(
            harness.accounts().count(|state| state.prepared),
            2,
            "the second sign-in has to be a new attempt, not the first one still running"
        );
        assert!(harness.menu().is_waiting_for_browser());
        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the attempt the second sign-in started reports itself in its own alert"
        );
    }

    #[test]
    fn an_authorized_sign_in_should_store_the_account_and_report_it() {
        let mut harness = Harness::new();
        harness.start_sign_in();

        harness.finish_sign_in(Some(Ok(ethereum_account())));

        assert_eq!(
            harness.settings().read(harness.app()).account.as_ref(),
            Some(&ethereum_account())
        );
        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the account that came back is reported"
        );
        assert!(
            !harness.menu().is_waiting_for_browser(),
            "the alert that reported the account is the end of the wait"
        );
    }

    #[test]
    fn a_rejected_sign_in_should_be_reported_where_the_user_is_watching() {
        let mut harness = Harness::new();
        harness.start_sign_in();

        harness.finish_sign_in(Some(Err(LoginError::Expired)));

        assert!(harness.menu().account().is_none());
        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the reason replaces the alert the user was watching"
        );
        assert!(!harness.menu().is_waiting_for_browser());
    }

    #[test]
    fn a_failure_report_should_be_closed_by_its_button() {
        let mut harness = Harness::new();
        harness.start_sign_in();
        harness.finish_sign_in(Some(Err(LoginError::Expired)));

        harness.click_alert_confirm();
        harness.settle(3);

        assert!(
            !harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "reading the report closes it"
        );
        assert_eq!(
            harness.popup_total(),
            0,
            "the closed report leaves neither a dialog nor a scrim in the popup stack"
        );
    }

    #[test]
    fn signing_out_should_ask_first_and_only_then_forget_the_account() {
        let mut harness = Harness::signed_in();

        harness.confirm_sign_out();

        assert!(
            harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "the sign-out question is asked in an alert"
        );
        assert_eq!(harness.accounts().count(|state| state.discards), 0);

        harness.click_alert_cancel();
        harness.settle(3);

        assert!(
            !harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "declining closes the question"
        );
        assert_eq!(
            harness.popup_total(),
            0,
            "the declined question leaves neither a dialog nor a scrim in the popup stack"
        );
        assert_eq!(
            harness.settings().read(harness.app()).account.as_ref(),
            Some(&ethereum_account())
        );
        assert_eq!(harness.accounts().count(|state| state.discards), 0);
        assert_eq!(harness.accounts().count(|state| state.revocations), 0);
    }

    #[test]
    fn confirming_a_sign_out_should_end_the_session_and_forget_the_account() {
        let mut harness = Harness::signed_in();
        let report = harness.watch_sign_out_report();
        harness.confirm_sign_out();

        harness.click_alert_confirm();
        harness.settle(3);

        assert_eq!(harness.accounts().count(|state| state.discards), 1);
        assert!(harness.settings().read(harness.app()).account.is_none());
        let _ = Harness::wait_for_sign_out_report(report);
        assert_eq!(
            harness.accounts().count(|state| state.revocations),
            1,
            "the service is told about the sign-out it did not have to allow"
        );
    }

    #[test]
    fn a_sign_out_should_report_it_on_the_application_runtime() {
        let mut harness = Harness::signed_in();
        let report = harness.watch_sign_out_report();

        harness.sign_out();
        let driven = harness.settle_until(80, |_harness| true);
        assert!(driven);
        for _ in 0..80 {
            if let Ok(driven) = report.try_recv() {
                assert!(
                    driven,
                    "the report has to be driven by the application runtime"
                );

                return;
            }
            harness.drain();
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the sign-out report was never made");
    }

    #[test]
    fn a_confirmed_sign_out_should_forget_the_account_without_the_service() {
        let mut harness = signed_in_with(|accounts| accounts.with(|state| state.revocation = None));

        harness.sign_out();
        harness.settle(3);

        assert_eq!(harness.accounts().count(|state| state.discards), 1);
        assert!(harness.settings().read(harness.app()).account.is_none());
        assert_eq!(harness.accounts().count(|state| state.revocations), 0);
        assert!(
            !harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "a sign-out reports nothing: there is no failure left for it to report"
        );
        assert_eq!(
            harness.popup_total(),
            0,
            "a sign-out leaves no popup entry behind"
        );
        assert_eq!(
            hint_text(&harness),
            t_smol!(en(), "window.account.sign_in"),
            "the signed-out control offers a sign-in again"
        );
    }

    #[test]
    fn signing_out_should_end_a_sign_in_that_is_still_waiting() {
        let mut harness = Harness::signed_in();
        harness.start_sign_in();
        assert!(harness.menu().is_waiting_for_browser());

        harness.sign_out();

        assert!(harness.settle_until(60, |harness| { !harness.menu().is_waiting_for_browser() }));
        harness.settle(3);
        harness.advance(Duration::from_millis(200));
        assert!(harness.settings().read(harness.app()).account.is_none());
        assert!(
            !harness
                .menu()
                .alert()
                .is_some_and(|alert| alert.is_open(harness.app())),
            "a sign-out the user asked for is not a failed sign-in to report"
        );
        assert_eq!(
            harness.popup_total(),
            0,
            "the ended sign-in leaves neither a dialog nor a scrim in the popup stack"
        );
    }

    #[test]
    fn a_credential_that_is_no_longer_valid_should_forget_the_account() {
        let mut harness = signed_in_with(|accounts| {
            accounts.with(|state| state.local = Some(SessionAvailability::Unavailable));
        });

        assert!(
            harness.settle_until(40, |harness| harness
                .settings()
                .read(harness.app())
                .account
                .is_none()),
            "an invalidated credential forgets the account"
        );
    }

    #[test]
    fn a_credential_query_that_fails_should_keep_the_account() {
        let mut harness = signed_in_with(|accounts| accounts.with(|state| state.local = None));

        harness.settle(5);

        assert_eq!(
            harness.settings().read(harness.app()).account.as_ref(),
            Some(&ethereum_account())
        );
    }

    #[test]
    fn the_tier_of_the_signed_in_account_should_be_read_and_kept() {
        let mut harness = Harness::signed_in();

        assert!(
            harness.settle_until(40, |harness| harness.menu().plan() == Some(PlanCode::Plus)),
            "the tier is read for the signed-in account"
        );
    }

    #[test]
    fn switching_accounts_should_read_the_tier_of_the_new_one() {
        let mut harness = Harness::signed_in();
        assert!(harness.settle_until(40, |harness| harness.menu().plan() == Some(PlanCode::Plus)));

        harness
            .accounts()
            .with(|state| state.plan = Some(Some(PlanCode::Free)));
        harness.store_account(other_account());

        assert!(
            harness.settle_until(40, |harness| harness.menu().plan() == Some(PlanCode::Free)),
            "the new account's tier is the one shown"
        );
        assert_eq!(
            harness
                .menu()
                .account()
                .map(|account| account.wallet_address.as_str()),
            Some(SOLANA)
        );
    }

    #[test]
    fn a_tier_that_could_not_be_read_should_leave_the_menu_saying_it_is_unknown() {
        let mut harness =
            signed_in_with(|accounts| accounts.with(|state| state.plan_step = Step::Fail));

        assert!(harness.settle_until(40, |harness| { harness.menu().plan().is_none() }));
        assert_eq!(
            harness.menu().plan_label(harness.app()),
            Some(t_smol!(en(), "window.account.plan_unavailable"))
        );
    }

    #[test]
    fn a_stale_tier_answer_should_not_label_the_next_account() {
        let mut harness = Harness::signed_in();
        assert!(harness.settle_until(40, |harness| harness.menu().plan() == Some(PlanCode::Plus)));
        let generation = harness
            .menu()
            .plan_generation()
            .expect("the control is built");

        harness.menu().deliver(MenuEvent::Plan {
            generation: generation.wrapping_sub(1),
            user_id: SmolStr::new(ethereum_account().user_id),
            result: Ok(Some(PlanCode::Pro)),
        });
        harness.settle(2);
        assert_eq!(
            harness.menu().plan(),
            Some(PlanCode::Plus),
            "an answer from a superseded query is not applied"
        );

        harness.menu().deliver(MenuEvent::Plan {
            generation,
            user_id: SmolStr::new(other_account().user_id),
            result: Ok(Some(PlanCode::Pro)),
        });
        harness.settle(2);
        assert_eq!(
            harness.menu().plan(),
            Some(PlanCode::Plus),
            "an answer about another account is not applied"
        );
    }

    #[test]
    fn a_stored_avatar_should_be_drawn_at_the_accounts_size() {
        let snapshot = AccountSnapshot {
            account: Some(ethereum_account()),
            avatar: Some(SmolStr::new(AVATAR_SVG)),
        };
        let mut harness = Harness::with(
            snapshot,
            crate::test_support::FakeAccountService::new(ethereum_account()),
        );

        assert!(
            harness.settle_until(200, |harness| harness.menu().face().is_some()),
            "the stored avatar is turned into a resource request"
        );
        harness.settle(3);

        assert_eq!(
            bounds(&harness, "TEST_PROFILE_TRIGGER_AVATAR").size,
            LogicalSize::new(px(24.0), px(24.0)),
            "the account's own picture is drawn larger than the placeholder"
        );
        let face = harness
            .find("TEST_PROFILE_TRIGGER_AVATAR")
            .expect("the trigger draws a face");
        let tree = harness
            .app()
            .window(harness.window())
            .expect("the harness window")
            .tree();
        let child = tree
            .get(face)
            .expect("the face box exists")
            .children()
            .first()
            .copied()
            .expect("the face box holds the picture");
        let source = match tree.get(child).expect("the picture exists").kind() {
            NodeKind::Image(content) => content.source(),
            other => panic!("the face is not an engine image node: {other:?}"),
        };
        let ImageSource::Ready(id) = source else {
            panic!("the engine settles an SVG request in its registering frame: {source:?}");
        };
        let image = harness
            .app()
            .resources()
            .image(id)
            .expect("the face resource is alive");
        assert!(
            matches!(image.kind(), ImageResourceKind::Vector { .. }),
            "the face is an engine-rasterized SVG: {:?}",
            image.kind()
        );
        assert_eq!(
            image.intrinsic(DevicePixelRatio::ONE),
            LogicalSize::new(px(56.0), px(56.0)),
            "the avatar registers its intrinsic size, not the 24 px trigger box"
        );
        assert_eq!(
            harness.menu().face().map(|(svg, _)| svg.as_str()),
            Some(AVATAR_SVG),
            "what the control keeps is the stored SVG, not a rasterized copy"
        );
    }

    #[test]
    fn a_generated_avatar_should_be_stored_for_the_signed_in_account() {
        let mut harness = Harness::signed_in();

        assert!(
            harness.settle_until(200, |harness| harness
                .settings()
                .read(harness.app())
                .avatar
                .is_some()),
            "a face is generated for the signed-in wallet"
        );
        let stored = harness
            .settings()
            .read(harness.app())
            .avatar
            .expect("the generated face is stored");
        assert!(
            stored.starts_with("<svg"),
            "what is stored is the generated SVG"
        );
    }

    #[test]
    fn the_face_should_be_rebuilt_when_the_avatar_changes() {
        let snapshot = AccountSnapshot {
            account: Some(ethereum_account()),
            avatar: Some(SmolStr::new(AVATAR_SVG)),
        };
        let mut harness = Harness::with(
            snapshot,
            crate::test_support::FakeAccountService::new(ethereum_account()),
        );
        assert!(harness.settle_until(200, |harness| harness.menu().face().is_some()));
        let first = harness
            .menu()
            .face()
            .map(|(_, generation)| generation)
            .expect("the first face is ready");

        let other_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#00ff00"/></svg>"##;
        assert!(harness.store_avatar(ETHEREUM, other_svg));
        assert!(
            harness.settle_until(200, |harness| harness
                .menu()
                .face()
                .is_some_and(|(svg, _)| svg.as_str() == other_svg)),
            "the new avatar is turned into a new resource request"
        );
        let second = harness
            .menu()
            .face()
            .map(|(_, generation)| generation)
            .expect("the second face is ready");
        assert!(
            second > first,
            "the control tells the new face from the old one"
        );
    }

    #[test]
    fn the_menu_should_speak_the_language_showing_now() {
        let mut harness = Harness::signed_in();
        show_menu(&mut harness);

        harness.switch_language(LanguageCode::ZhCn);
        harness.settle(4);

        assert!(
            harness.menu().is_menu_open(harness.app()),
            "a language change does not close the menu"
        );
        assert!(
            drawn(&harness, "TEST_PROFILE_MENU")
                .contains(t_smol!(zh(), "window.account.open_account").as_str()),
            "the menu's copy follows the language: {}",
            drawn(&harness, "TEST_PROFILE_MENU")
        );
    }

    #[test]
    fn a_steady_control_should_ask_for_no_frame() {
        let mut harness = Harness::signed_in();
        harness.settle(4);
        let requests = harness.frame_requests();

        harness.settle(4);

        assert_eq!(
            harness.frame_requests(),
            requests,
            "a control whose state did not move asks for no frame"
        );
    }

    #[test]
    fn two_controls_should_live_side_by_side() {
        let mut harness = Harness::signed_in();
        let (mut second, second_slot) = harness.mount_second();
        harness.settle(3);

        let first_trigger = harness.menu().trigger_node().expect("the first trigger");
        let second_trigger = second.trigger_node().expect("the second trigger");
        assert_ne!(first_trigger, second_trigger);
        let keys: Vec<SmolStr> = harness
            .debug_ids()
            .into_iter()
            .filter(|id| id.contains(":trigger"))
            .filter_map(|id| id.split_once(":trigger").map(|(key, _)| SmolStr::new(key)))
            .collect();
        assert_eq!(
            keys.len(),
            2,
            "each control carries its own key prefix: {keys:?}"
        );
        assert_ne!(keys[0], keys[1], "two controls do not share a key prefix");

        let window = harness.window();
        let parent = harness.parent();
        harness
            .build_control(&mut second, window, parent)
            .expect("a second build is a no-op");
        let second_trigger_node = second.trigger_node().expect("the second trigger");
        assert_eq!(second_trigger_node, second_trigger);

        harness
            .remove_node(second_slot)
            .expect("the caller removes the control's node first");
        harness.release_control(&mut second);
        harness.settle(3);

        assert_eq!(
            harness.menu().trigger_node(),
            Some(first_trigger),
            "releasing one control leaves the other's trigger"
        );
        assert!(harness.menu().account().is_some());
    }

    #[test]
    fn releasing_the_control_should_reclaim_what_it_built() {
        let mut harness = Harness::signed_in();
        assert!(harness.settle_until(200, |harness| harness.menu().face().is_some()));
        harness.settle(2);
        let baseline_tree = harness.tree_len();
        let baseline_slots = harness.signal_slots();

        let (mut second, second_slot) = harness.mount_second();
        harness.settle(2);
        assert!(
            harness.tree_len() > baseline_tree,
            "the second control drew nodes"
        );
        assert!(
            harness.signal_slots().live > baseline_slots.live,
            "the second control minted values"
        );

        harness
            .remove_node(second_slot)
            .expect("the caller removes the control's node first");
        harness.release_control(&mut second);

        assert_eq!(
            harness.tree_len(),
            baseline_tree,
            "the released control leaves no nodes behind"
        );
        assert_eq!(
            harness.signal_slots().live,
            baseline_slots.live,
            "the released control gives its value slots back"
        );
    }

    #[test]
    fn releasing_the_control_twice_should_be_harmless() {
        let mut harness = Harness::signed_in();
        let (mut second, second_slot) = harness.mount_second();
        harness
            .remove_node(second_slot)
            .expect("the caller removes the control's node first");

        harness.release_control(&mut second);
        harness.release_control(&mut second);

        assert!(second.trigger_node().is_none());
        assert!(!second.is_menu_open(harness.app()));
    }

    #[test]
    fn every_key_this_feature_reads_should_resolve_to_text() {
        let keys = [
            "window.account.authorization_complete",
            "window.account.authorization_complete_message",
            "window.account.awaiting_authorization",
            "window.account.cancel_sign_in",
            "window.account.copy_wallet_address",
            "window.account.open_account",
            "window.account.plan_unavailable",
            "window.account.sign_in",
            "window.account.sign_out",
            "window.account.sign_out_confirm",
            "common.cancel",
            "common.confirm",
            "error.account.credential_store",
            "error.account.invalid_credential",
            "error.account.invalid_grant",
            "error.account.login_callback",
            "error.account.login_expired",
            "error.account.login_listener",
            "error.account.missing_credential",
            "error.account.refresh_unknown",
            "error.account.request",
            "error.account.response",
            "error.account.route",
            "error.account.secure_random",
            "error.account.sequence_exhausted",
            "error.account.session_closed",
            "error.account.status",
            "error.account.system_time",
        ];
        for translate in [en(), zh()] {
            for key in keys {
                assert!(!t_smol!(translate, key).is_empty(), "{key} has no copy");
            }
            for error in [
                kytrix_service_provider::auth::model::AuthError::CredentialStore,
                kytrix_service_provider::auth::model::AuthError::MissingCredential,
                kytrix_service_provider::auth::model::AuthError::InvalidCredential,
                kytrix_service_provider::auth::model::AuthError::HttpClient,
                kytrix_service_provider::auth::model::AuthError::Route,
                kytrix_service_provider::auth::model::AuthError::Request,
                kytrix_service_provider::auth::model::AuthError::RefreshOutcomeUnknown,
                kytrix_service_provider::auth::model::AuthError::InvalidResponse,
                kytrix_service_provider::auth::model::AuthError::InvalidGrant,
                kytrix_service_provider::auth::model::AuthError::SystemTime,
                kytrix_service_provider::auth::model::AuthError::SecureRandom,
                kytrix_service_provider::auth::model::AuthError::SessionClosed,
                kytrix_service_provider::auth::model::AuthError::SequenceExhausted,
            ] {
                assert!(
                    !AccountFailure::Service(&error)
                        .translated_message(&translate)
                        .is_empty(),
                    "{error:?} has no copy"
                );
            }
            for error in [LoginError::Expired, LoginError::InvalidCallback] {
                assert!(
                    !error.translated_message(&translate).is_empty(),
                    "{error:?} has no copy"
                );
            }
        }
    }

    #[test]
    fn the_authorization_report_should_be_centred_copy_in_both_languages() {
        const KEY: &str = "window.account.authorization_complete_message";

        let wallet = SmolStr::new_static("the-wallet");
        let family = SmolStr::new_static("the-family");
        for translate in [en(), zh()] {
            let filling = t_smol!(translate, KEY, wallet = wallet, kind = family);

            assert!(
                filling.contains("the-family") && filling.contains("the-wallet"),
                "the report writes the account where its placeholders are: {filling}"
            );
            assert!(
                !filling.contains("%{"),
                "the report has no unread placeholder: {filling}"
            );
        }
        for language in [LanguageCode::En, LanguageCode::ZhCn] {
            let translate = translate(language);
            let message = t_smol!(
                translate,
                KEY,
                wallet = SmolStr::new(ETHEREUM),
                kind = crate::account::wallet_kind_label(
                    app_config::settings::AccountWalletKind::Ethereum
                )
            );
            assert!(
                message.starts_with("<p align=\"center\">") && message.ends_with("</p>"),
                "the report of {language:?} should be centred copy: {message}"
            );
        }
    }

    #[test]
    fn the_trigger_s_identity_is_what_it_was_built_from() {
        let shape = TriggerShape {
            signed_in: true,
            language: LanguageCode::En,
            face: None,
        };
        assert_eq!(
            shape,
            TriggerShape {
                signed_in: true,
                language: LanguageCode::En,
                face: None,
            }
        );
        assert_ne!(
            shape,
            TriggerShape {
                signed_in: false,
                language: LanguageCode::En,
                face: None,
            }
        );
        assert_ne!(
            shape,
            TriggerShape {
                signed_in: true,
                language: LanguageCode::ZhCn,
                face: None,
            }
        );
        assert_ne!(
            shape,
            TriggerShape {
                signed_in: true,
                language: LanguageCode::En,
                face: Some(1),
            }
        );
    }

    #[test]
    fn a_control_that_was_never_built_draws_nothing() {
        let harness = Harness::new();
        let menu = ProfileMenu::new(harness.host());

        assert!(!menu.is_menu_open(harness.app()));
        assert_eq!(menu.trigger_node(), None);
        assert_eq!(menu.copied_address(harness.app()), None);
        assert_eq!(menu.account(), None);
        assert_eq!(menu.plan(), None);
        assert!(!menu.is_waiting_for_browser());
    }

    #[test]
    fn building_a_control_twice_should_change_nothing() {
        let mut harness = Harness::signed_in();
        let trigger = harness.menu().trigger_node().expect("the trigger is built");
        let window = harness.window();
        let parent = harness.parent();

        harness
            .rebuild_control(window, parent)
            .expect("a second build is a no-op");

        assert_eq!(harness.menu().trigger_node(), Some(trigger));
    }

    #[test]
    fn releasing_after_the_caller_removed_the_control_should_be_harmless() {
        let mut harness = Harness::signed_in();
        let parent = harness.parent();
        harness
            .remove_node(parent)
            .expect("the caller removes the control's slot");

        harness.release_menu();

        assert!(harness.menu().trigger_node().is_none());
        assert!(!harness.menu().is_menu_open(harness.app()));
    }

    #[test]
    fn the_shell_s_public_read_points_answer() {
        let harness = Harness::signed_in();
        let menu = harness.menu();

        assert!(menu.account().is_some());
        assert!(!menu.is_menu_open(harness.app()));
        assert_eq!(menu.copied_address(harness.app()), None);
        assert!(menu.trigger_node().is_some());
    }

    #[test]
    fn the_sign_out_question_should_offer_both_answers() {
        let mut harness = Harness::signed_in();
        harness.confirm_sign_out();
        let alert = harness.menu().alert().expect("the question is up");

        assert_eq!(
            alert.title(harness.app()),
            t_smol!(en(), "window.account.sign_out")
        );
        assert!(
            harness.menu().alert_cancel().is_some(),
            "the question offers the way of saying no"
        );
    }
}
