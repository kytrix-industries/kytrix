use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{AlertBanner, AlertBannerHandle, AlertTone},
        forms::FormField,
        input::{SecretInput, SecretInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::context::UiContext,
    math::px,
    runtime::types::Dispatcher,
    style::LayoutStyle,
    theme::{ControlSize, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};
use zeroize::Zeroizing;

use crate::app::services::ShellServices;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CredentialsModalEvent {
    Saved {
        auto_connect: bool,
    },
    Error {
        title: SmolStr,
        detail: Option<SmolStr>,
    },
    Closed,
}

enum CredAction {
    DraftAppKey(SmolStr),
    DraftAppSecret(SmolStr),
    DraftAccessToken(SmolStr),
    Save,
    Cancel,
    DismissedExternally(u64),
}

enum CredAsyncResult {
    Loaded {
        op_gen: u64,
        app_key: Option<Zeroizing<String>>,
        app_secret: Option<Zeroizing<String>>,
        access_token: Option<Zeroizing<String>>,
    },
    Saved {
        op_gen: u64,
        error: Option<SmolStr>,
    },
}

pub struct LongbridgeCredentialsModal {
    open: bool,
    auto_connect_on_save: bool,
    loading: bool,
    saving: bool,
    app_key: Zeroizing<String>,
    app_secret: Zeroizing<String>,
    access_token: Zeroizing<String>,
    error: Option<SmolStr>,
    generation: u64,
    async_tx: Sender<CredAsyncResult>,
    async_rx: Receiver<CredAsyncResult>,
    actions: Rc<RefCell<Vec<CredAction>>>,
    pending_events: Vec<CredentialsModalEvent>,
    dispatcher: Option<Dispatcher>,
    modal_handle: Option<ModalHandle>,
    loading_node: Option<NodeId>,
    alert_banner: Option<AlertBannerHandle>,
    app_key_input: Option<SecretInputHandle>,
    app_secret_input: Option<SecretInputHandle>,
    access_token_input: Option<SecretInputHandle>,
    cancel_btn: Option<ButtonHandle>,
    save_btn: Option<ButtonHandle>,
    needs_focus_first: bool,
    last_shell_key: Option<(ThemeConfig, Locale, bool, bool)>,
    last_loading: bool,
    last_error: Option<SmolStr>,
}

impl Default for LongbridgeCredentialsModal {
    fn default() -> Self {
        Self::new()
    }
}

impl LongbridgeCredentialsModal {
    pub fn new() -> Self {
        let (async_tx, async_rx) = mpsc::channel();
        Self {
            open: false,
            auto_connect_on_save: false,
            loading: false,
            saving: false,
            app_key: Zeroizing::new(String::new()),
            app_secret: Zeroizing::new(String::new()),
            access_token: Zeroizing::new(String::new()),
            error: None,
            generation: 0,
            async_tx,
            async_rx,
            actions: Rc::new(RefCell::new(Vec::new())),
            pending_events: Vec::new(),
            dispatcher: None,
            modal_handle: None,
            loading_node: None,
            alert_banner: None,
            app_key_input: None,
            app_secret_input: None,
            access_token_input: None,
            cancel_btn: None,
            save_btn: None,
            needs_focus_first: false,
            last_shell_key: None,
            last_loading: false,
            last_error: None,
        }
    }

    pub fn set_dispatcher(&mut self, dispatcher: Dispatcher) {
        self.dispatcher = Some(dispatcher);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn auto_connect_on_save(&self) -> bool {
        self.auto_connect_on_save
    }

    pub fn active_modal_node(&self) -> Option<NodeId> {
        self.modal_handle.as_ref().map(ModalHandle::panel)
    }

    pub fn active_scrim_node(&self) -> Option<NodeId> {
        self.modal_handle.as_ref().map(ModalHandle::scrim)
    }

    pub fn app_key_node(&self) -> Option<NodeId> {
        self.app_key_input
            .as_ref()
            .map(SecretInputHandle::text_node)
    }

    pub fn app_secret_node(&self) -> Option<NodeId> {
        self.app_secret_input
            .as_ref()
            .map(SecretInputHandle::text_node)
    }

    pub fn access_token_node(&self) -> Option<NodeId> {
        self.access_token_input
            .as_ref()
            .map(SecretInputHandle::text_node)
    }

    pub fn save_button_node(&self) -> Option<NodeId> {
        self.save_btn.as_ref().map(ButtonHandle::root)
    }

    pub fn cancel_button_node(&self) -> Option<NodeId> {
        self.cancel_btn.as_ref().map(ButtonHandle::root)
    }

    pub fn alert_banner_node(&self) -> Option<NodeId> {
        self.alert_banner.as_ref().map(AlertBannerHandle::root)
    }

    pub fn open(&mut self, services: &ShellServices, auto_connect_on_save: bool) {
        self.generation = self.generation.wrapping_add(1).max(1);
        let op_gen = self.generation;
        self.open = true;
        self.auto_connect_on_save = auto_connect_on_save;
        self.saving = false;
        self.error = None;
        self.clear_drafts();
        self.actions.borrow_mut().clear();
        self.needs_focus_first = true;
        self.last_shell_key = None;

        let has_existing = services.config.current().venues.longbridge_has_credentials;
        self.loading = has_existing;
        if has_existing {
            let secrets = Arc::clone(&services.secrets);
            let tx = self.async_tx.clone();
            let disp = self.dispatcher.clone();
            services.runtime.spawn(async move {
                let app_key = secrets
                    .get(&venue_longbridge::credentials::app_key_secret_key())
                    .await
                    .ok()
                    .flatten();
                let app_secret = secrets
                    .get(&venue_longbridge::credentials::app_secret_secret_key())
                    .await
                    .ok()
                    .flatten();
                let access_token = secrets
                    .get(&venue_longbridge::credentials::access_token_secret_key())
                    .await
                    .ok()
                    .flatten();
                let _ = tx.send(CredAsyncResult::Loaded {
                    op_gen,
                    app_key,
                    app_secret,
                    access_token,
                });
                if let Some(d) = disp {
                    d.wake();
                }
            });
        }
    }

    pub fn handle_escape(&mut self) -> bool {
        if !self.open || self.saving {
            return false;
        }
        self.close_internal();
        true
    }

    pub fn drain_events(&mut self) -> Vec<CredentialsModalEvent> {
        self.poll_async(None);
        std::mem::take(&mut self.pending_events)
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        services: &ShellServices,
        tr: &Translate,
    ) {
        self.poll_async(Some(tr));
        self.process_ui_actions(services, tr);

        if !self.open {
            self.generation = self.generation.wrapping_add(1).max(1);
            if let Some(handle) = self.modal_handle.take() {
                let _ = handle.dismiss(window);
            }
            self.clear_handles();
            return;
        }

        let shell_key = (
            theme.config,
            tr.locale(),
            self.auto_connect_on_save,
            self.saving,
        );
        let alive = self
            .modal_handle
            .as_ref()
            .is_some_and(|h| window.is_alive(h.panel()));
        let need_mount = !alive || self.last_shell_key != Some(shell_key);

        if need_mount {
            let is_entering = self.modal_handle.is_none();
            let prev_focused = if is_entering {
                None
            } else {
                let focused = window.focused_node();
                if focused == self.app_key_node() {
                    Some(0usize)
                } else if focused == self.app_secret_node() {
                    Some(1usize)
                } else if focused == self.access_token_node() {
                    Some(2usize)
                } else {
                    None
                }
            };
            if let Some(old) = self.modal_handle.take() {
                let _ = window.close_overlay_immediately(old.id());
            }
            self.clear_handles();
            self.mount_shell(window, theme, tr, is_entering);
            self.last_shell_key = Some(shell_key);
            self.last_loading = self.loading;
            self.last_error = self.error.clone();

            if let Some(idx) = prev_focused {
                let target = match idx {
                    0 => self.app_key_node(),
                    1 => self.app_secret_node(),
                    _ => self.access_token_node(),
                };
                if let Some(node) = target {
                    let _ = window.focus_node(node, false);
                }
            } else if self.needs_focus_first
                && !self.loading
                && let Some(node) = self.app_key_node()
            {
                let _ = window.focus_node(node, false);
                self.needs_focus_first = false;
            }
            window.mark_scene_dirty();
            return;
        }

        let mut dirty = false;

        if self.last_loading != self.loading {
            self.last_loading = self.loading;
            if let Some(node) = self.loading_node
                && window.is_alive(node)
            {
                let lay = if self.loading {
                    LayoutStyle::default()
                } else {
                    LayoutStyle::default().display_none()
                };
                let _ = window.set_layout_style(node, lay);
            }
            if let Some(inp) = &mut self.app_key_input {
                inp.set_loading(window, self.loading, theme);
                if !self.loading && inp.value(window) != self.app_key.as_str() {
                    inp.set_value(window, self.app_key.as_str(), false);
                }
            }
            if let Some(inp) = &mut self.app_secret_input {
                inp.set_loading(window, self.loading, theme);
                if !self.loading && inp.value(window) != self.app_secret.as_str() {
                    inp.set_value(window, self.app_secret.as_str(), false);
                }
            }
            if let Some(inp) = &mut self.access_token_input {
                inp.set_loading(window, self.loading, theme);
                if !self.loading && inp.value(window) != self.access_token.as_str() {
                    inp.set_value(window, self.access_token.as_str(), false);
                }
            }
            if let Some(btn) = &mut self.save_btn {
                btn.set_disabled(window, self.saving || self.loading, theme);
            }
            dirty = true;
        }

        if self.last_error != self.error {
            self.last_error = self.error.clone();
            if let Some(banner) = &mut self.alert_banner
                && window.is_alive(banner.root())
            {
                match &self.error {
                    Some(err) => {
                        let _ = window.set_layout_style(
                            banner.root(),
                            LayoutStyle::default().width_percent(1.0),
                        );
                        banner.set_content(window, AlertTone::Danger, err.clone(), None, theme);
                    }
                    None => {
                        let _ = window
                            .set_layout_style(banner.root(), LayoutStyle::default().display_none());
                    }
                }
            }
            dirty = true;
        }

        if self.needs_focus_first
            && !self.loading
            && let Some(node) = self.app_key_node()
        {
            let _ = window.focus_node(node, false);
            self.needs_focus_first = false;
            dirty = true;
        }

        if dirty {
            window.mark_scene_dirty();
        }
    }

    fn clear_drafts(&mut self) {
        self.app_key = Zeroizing::new(String::new());
        self.app_secret = Zeroizing::new(String::new());
        self.access_token = Zeroizing::new(String::new());
    }

    fn clear_handles(&mut self) {
        self.loading_node = None;
        self.alert_banner = None;
        self.app_key_input = None;
        self.app_secret_input = None;
        self.access_token_input = None;
        self.cancel_btn = None;
        self.save_btn = None;
    }

    fn close_internal(&mut self) {
        if self.open {
            self.open = false;
            self.saving = false;
            self.loading = false;
            self.error = None;
            self.clear_drafts();
            self.pending_events.push(CredentialsModalEvent::Closed);
        }
    }

    fn poll_async(&mut self, tr: Option<&Translate>) {
        while let Ok(res) = self.async_rx.try_recv() {
            match res {
                CredAsyncResult::Loaded {
                    op_gen,
                    app_key,
                    app_secret,
                    access_token,
                } => {
                    if op_gen != self.generation || !self.open {
                        continue;
                    }
                    self.loading = false;
                    if let Some(v) = app_key {
                        self.app_key = v;
                    }
                    if let Some(v) = app_secret {
                        self.app_secret = v;
                    }
                    if let Some(v) = access_token {
                        self.access_token = v;
                    }
                }
                CredAsyncResult::Saved { op_gen, error } => {
                    if op_gen != self.generation {
                        continue;
                    }
                    self.saving = false;
                    if let Some(err) = error {
                        self.error = Some(err.clone());
                        let title = tr.map_or_else(
                            || SmolStr::new_static("Failed to save settings"),
                            |t| t.text("settings_ui.save_failed.title"),
                        );
                        self.pending_events.push(CredentialsModalEvent::Error {
                            title,
                            detail: Some(err),
                        });
                    } else {
                        let auto_connect = self.auto_connect_on_save;
                        self.open = false;
                        self.loading = false;
                        self.error = None;
                        self.clear_drafts();
                        self.pending_events
                            .push(CredentialsModalEvent::Saved { auto_connect });
                    }
                }
            }
        }
    }

    fn process_ui_actions(&mut self, services: &ShellServices, tr: &Translate) {
        let queued: Vec<CredAction> = self.actions.borrow_mut().drain(..).collect();
        for action in queued {
            match action {
                CredAction::DraftAppKey(val) => {
                    self.app_key = Zeroizing::new(val.to_string());
                    self.error = None;
                }
                CredAction::DraftAppSecret(val) => {
                    self.app_secret = Zeroizing::new(val.to_string());
                    self.error = None;
                }
                CredAction::DraftAccessToken(val) => {
                    self.access_token = Zeroizing::new(val.to_string());
                    self.error = None;
                }
                CredAction::Cancel => {
                    if !self.saving {
                        self.close_internal();
                    }
                }
                CredAction::DismissedExternally(op_gen) => {
                    if op_gen == self.generation && self.open && !self.saving {
                        self.close_internal();
                    }
                }
                CredAction::Save => {
                    self.start_save(services, tr);
                }
            }
        }
    }

    fn start_save(&mut self, services: &ShellServices, tr: &Translate) {
        if !self.open || self.saving || self.loading {
            return;
        }
        let app_key = Zeroizing::new(self.app_key.trim().to_owned());
        if app_key.is_empty() {
            self.error = Some(tr.text("settings_ui.market_participants.app_key_required"));
            return;
        }
        let app_secret = Zeroizing::new(self.app_secret.trim().to_owned());
        if app_secret.is_empty() {
            self.error = Some(tr.text("settings_ui.market_participants.app_secret_required"));
            return;
        }
        let access_token = Zeroizing::new(self.access_token.trim().to_owned());
        if access_token.is_empty() {
            self.error = Some(tr.text("settings_ui.market_participants.access_token_required"));
            return;
        }

        self.saving = true;
        self.error = None;
        let op_gen = self.generation;
        let secrets = Arc::clone(&services.secrets);
        let config = Arc::clone(&services.config);
        let tx = self.async_tx.clone();
        let disp = self.dispatcher.clone();
        services.runtime.spawn(async move {
            let save_result: Result<(), SmolStr> = async {
                secrets
                    .set(
                        &venue_longbridge::credentials::app_key_secret_key(),
                        app_key,
                    )
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                secrets
                    .set(
                        &venue_longbridge::credentials::app_secret_secret_key(),
                        app_secret,
                    )
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                secrets
                    .set(
                        &venue_longbridge::credentials::access_token_secret_key(),
                        access_token,
                    )
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                config
                    .update(|cfg| {
                        cfg.venues.longbridge_has_credentials = true;
                        Ok(())
                    })
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                config.bump_longbridge_credentials();
                Ok(())
            }
            .await;
            let _ = tx.send(CredAsyncResult::Saved {
                op_gen,
                error: save_result.err(),
            });
            if let Some(d) = disp {
                d.wake();
            }
        });
    }

    fn mount_shell(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        animate_enter: bool,
    ) {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let my_gen = self.generation;
        let dismiss_actions = Rc::clone(&self.actions);
        let handle = ModalShell::new(tr.text("shell.credentials.longbridge_title"))
            .preset(ModalPreset::Form)
            .width(px(520.0))
            .dismissible(!self.saving)
            .show_close_button(!self.saving)
            .show_footer(true)
            .animate_enter(animate_enter)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    dismiss_actions
                        .borrow_mut()
                        .push(CredAction::DismissedExternally(my_gen));
                })),
            );
        let body = handle.body();
        let footer = handle.footer().expect("credentials modal footer");

        let loading_node = ctx.mount_text(
            body,
            tr.text("common.loading"),
            TextRole::Meta,
            theme.palette.text_muted,
            if self.loading {
                LayoutStyle::default()
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let banner_text = self
            .error
            .clone()
            .unwrap_or_else(|| SmolStr::new_static(""));
        let alert_banner = AlertBanner::new(banner_text, AlertTone::Danger).mount(&mut ctx, body);
        if self.error.is_none() {
            ctx.set_layout_style(alert_banner.root(), LayoutStyle::default().display_none());
        }

        let app_key_field = FormField::new(tr.text("settings_ui.market_participants.app_key"))
            .required(true)
            .mount(&mut ctx, body);
        let ak_change = Rc::clone(&self.actions);
        let ak_submit = Rc::clone(&self.actions);
        let app_key_input = SecretInput::new(self.app_key.as_str())
            .placeholder(tr.text("settings_ui.market_participants.enter_app_key"))
            .size(ControlSize::Sm)
            .loading(self.loading)
            .disabled(self.saving)
            .a11y_label(tr.text("settings_ui.market_participants.app_key"))
            .mount_with(
                &mut ctx,
                app_key_field.slot(),
                move |next| {
                    ak_change.borrow_mut().push(CredAction::DraftAppKey(next));
                },
                move |_| {
                    ak_submit.borrow_mut().push(CredAction::Save);
                },
            );

        let app_secret_field =
            FormField::new(tr.text("settings_ui.market_participants.app_secret"))
                .required(true)
                .mount(&mut ctx, body);
        let as_change = Rc::clone(&self.actions);
        let as_submit = Rc::clone(&self.actions);
        let app_secret_input = SecretInput::new(self.app_secret.as_str())
            .placeholder(tr.text("settings_ui.market_participants.enter_app_secret"))
            .size(ControlSize::Sm)
            .loading(self.loading)
            .disabled(self.saving)
            .a11y_label(tr.text("settings_ui.market_participants.app_secret"))
            .mount_with(
                &mut ctx,
                app_secret_field.slot(),
                move |next| {
                    as_change
                        .borrow_mut()
                        .push(CredAction::DraftAppSecret(next));
                },
                move |_| {
                    as_submit.borrow_mut().push(CredAction::Save);
                },
            );

        let token_field = FormField::new(tr.text("settings_ui.market_participants.access_token"))
            .required(true)
            .mount(&mut ctx, body);
        let at_change = Rc::clone(&self.actions);
        let at_submit = Rc::clone(&self.actions);
        let access_token_input = SecretInput::new(self.access_token.as_str())
            .placeholder(tr.text("settings_ui.market_participants.enter_access_token"))
            .size(ControlSize::Sm)
            .loading(self.loading)
            .disabled(self.saving)
            .a11y_label(tr.text("settings_ui.market_participants.access_token"))
            .mount_with(
                &mut ctx,
                token_field.slot(),
                move |next| {
                    at_change
                        .borrow_mut()
                        .push(CredAction::DraftAccessToken(next));
                },
                move |_| {
                    at_submit.borrow_mut().push(CredAction::Save);
                },
            );

        let cancel_actions = Rc::clone(&self.actions);
        let cancel_btn = Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .disabled(self.saving)
            .mount_with(&mut ctx, footer, move || {
                cancel_actions.borrow_mut().push(CredAction::Cancel);
            });

        let save_label = if self.auto_connect_on_save {
            tr.text("shell.credentials.save_and_connect")
        } else {
            tr.text("common.confirm")
        };
        let save_actions = Rc::clone(&self.actions);
        let save_btn = Button::new(save_label)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .disabled(self.saving || self.loading)
            .loading(self.saving)
            .mount_with(&mut ctx, footer, move || {
                save_actions.borrow_mut().push(CredAction::Save);
            });

        self.modal_handle = Some(handle);
        self.loading_node = Some(loading_node);
        self.alert_banner = Some(alert_banner);
        self.app_key_input = Some(app_key_input);
        self.app_secret_input = Some(app_secret_input);
        self.access_token_input = Some(access_token_input);
        self.cancel_btn = Some(cancel_btn);
        self.save_btn = Some(save_btn);
    }
}
