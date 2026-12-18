use std::{
    rc::Rc,
    sync::{Arc, mpsc::Sender},
};

use config::schema::{
    AppConfig, BinanceSpotHttpOrigin, BinanceSpotWsOrigin, LongbridgeRegion, OkxRegion,
};
use i18n::locale::Locale;
use smol_str::SmolStr;
use ui::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
        forms::{FormField, SectionCard, SettingRow},
        input::SecretInput,
        overlay::{ConfirmDialog, ModalHandle, ModalPreset, ModalShell},
        select::{Select, SelectOption},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::px,
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};
use zeroize::Zeroizing;

use super::modal::{
    ActionQueue, AsyncResult, FocusRegistry, FocusedField, SettingsAction, SettingsContext,
    SettingsEvent, SubModal, push_action, strip_html_paragraph,
};

#[derive(Clone, Debug)]
pub enum VenueAction {
    SetBinanceSpotHttp(BinanceSpotHttpOrigin),
    SetBinanceSpotWs(BinanceSpotWsOrigin),
    SetOkxRegion(OkxRegion),
    SetLongbridgeRegion(LongbridgeRegion),
    OpenEditLongbridgeCredentials,
    LbDraftAppKey(SmolStr),
    LbDraftAppSecret(SmolStr),
    LbDraftAccessToken(SmolStr),
    SaveLongbridgeCredentials,
    RequestClearLongbridgeCredentials,
    ConfirmClearLongbridgeCredentials,
}

pub struct LongbridgeCredentialsDraft {
    pub app_key: Zeroizing<String>,
    pub app_secret: Zeroizing<String>,
    pub access_token: Zeroizing<String>,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<SmolStr>,
}

impl Default for LongbridgeCredentialsDraft {
    fn default() -> Self {
        Self {
            app_key: Zeroizing::new(String::new()),
            app_secret: Zeroizing::new(String::new()),
            access_token: Zeroizing::new(String::new()),
            loading: false,
            saving: false,
            error: None,
        }
    }
}

pub(super) fn apply_action(
    action: VenueAction,
    sub_modal: &mut Option<SubModal>,
    ctx: &SettingsContext<'_>,
    async_tx: &Sender<AsyncResult>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    match action {
        VenueAction::SetBinanceSpotHttp(origin) => {
            ctx.services
                .config
                .update(|cfg| {
                    cfg.venues.binance_spot_http = origin;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        VenueAction::SetBinanceSpotWs(origin) => {
            ctx.services
                .config
                .update(|cfg| {
                    cfg.venues.binance_spot_ws = origin;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        VenueAction::SetOkxRegion(region) => {
            ctx.services
                .config
                .update(|cfg| {
                    cfg.venues.okx_region = region;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        VenueAction::SetLongbridgeRegion(region) => {
            ctx.services
                .config
                .update(|cfg| {
                    cfg.venues.longbridge_region = region;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        VenueAction::OpenEditLongbridgeCredentials => {
            let has_existing = ctx
                .services
                .config
                .current()
                .venues
                .longbridge_has_credentials;
            *sub_modal = Some(SubModal::LongbridgeCredentials(
                LongbridgeCredentialsDraft {
                    loading: has_existing,
                    ..LongbridgeCredentialsDraft::default()
                },
            ));
            if has_existing {
                let secrets = Arc::clone(&ctx.services.secrets);
                let tx = async_tx.clone();
                ctx.services.runtime.spawn(async move {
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
                    let _ = tx.send(AsyncResult::LongbridgeSecretsLoaded {
                        app_key,
                        app_secret,
                        access_token,
                    });
                });
            }
            Ok(())
        }
        VenueAction::LbDraftAppKey(val) => {
            if let Some(SubModal::LongbridgeCredentials(draft)) = sub_modal {
                draft.app_key = Zeroizing::new(val.to_string());
                draft.error = None;
            }
            Ok(())
        }
        VenueAction::LbDraftAppSecret(val) => {
            if let Some(SubModal::LongbridgeCredentials(draft)) = sub_modal {
                draft.app_secret = Zeroizing::new(val.to_string());
                draft.error = None;
            }
            Ok(())
        }
        VenueAction::LbDraftAccessToken(val) => {
            if let Some(SubModal::LongbridgeCredentials(draft)) = sub_modal {
                draft.access_token = Zeroizing::new(val.to_string());
                draft.error = None;
            }
            Ok(())
        }
        VenueAction::SaveLongbridgeCredentials => {
            let Some(SubModal::LongbridgeCredentials(draft)) = sub_modal else {
                return Ok(());
            };
            if draft.saving {
                return Ok(());
            }
            let app_key = draft.app_key.trim().to_owned();
            if app_key.is_empty() {
                draft.error = Some(
                    ctx.tr
                        .text("settings_ui.market_participants.app_key_required"),
                );
                return Ok(());
            }
            let app_secret = draft.app_secret.trim().to_owned();
            if app_secret.is_empty() {
                draft.error = Some(
                    ctx.tr
                        .text("settings_ui.market_participants.app_secret_required"),
                );
                return Ok(());
            }
            let access_token = draft.access_token.trim().to_owned();
            if access_token.is_empty() {
                draft.error = Some(
                    ctx.tr
                        .text("settings_ui.market_participants.access_token_required"),
                );
                return Ok(());
            }
            draft.saving = true;
            draft.error = None;

            let secrets = Arc::clone(&ctx.services.secrets);
            let config = Arc::clone(&ctx.services.config);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let save_result: Result<(), SmolStr> = async {
                    secrets
                        .set(
                            &venue_longbridge::credentials::app_key_secret_key(),
                            Zeroizing::new(app_key),
                        )
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .set(
                            &venue_longbridge::credentials::app_secret_secret_key(),
                            Zeroizing::new(app_secret),
                        )
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .set(
                            &venue_longbridge::credentials::access_token_secret_key(),
                            Zeroizing::new(access_token),
                        )
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    config
                        .update(|cfg| {
                            cfg.venues.longbridge_has_credentials = true;
                            Ok(())
                        })
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    config.bump_venue_credentials();
                    Ok(())
                }
                .await;
                let _ = tx.send(AsyncResult::LongbridgeCredentialsSaved {
                    error: save_result.err(),
                });
            });
            Ok(())
        }
        VenueAction::RequestClearLongbridgeCredentials => {
            *sub_modal = Some(SubModal::ClearLongbridgeConfirm);
            Ok(())
        }
        VenueAction::ConfirmClearLongbridgeCredentials => {
            let secrets = Arc::clone(&ctx.services.secrets);
            let config = Arc::clone(&ctx.services.config);
            let tx = async_tx.clone();
            *sub_modal = None;
            ctx.services.runtime.spawn(async move {
                let clear_result: Result<(), SmolStr> = async {
                    secrets
                        .delete(&venue_longbridge::credentials::app_key_secret_key())
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .delete(&venue_longbridge::credentials::app_secret_secret_key())
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .delete(&venue_longbridge::credentials::access_token_secret_key())
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    config
                        .update(|cfg| {
                            cfg.venues.longbridge_has_credentials = false;
                            Ok(())
                        })
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    config.bump_venue_credentials();
                    Ok(())
                }
                .await;
                let _ = tx.send(AsyncResult::LongbridgeCredentialsCleared {
                    error: clear_result.err(),
                });
            });
            Ok(())
        }
    }
}

pub(super) fn mount_venues(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let public_note = tr.text("shell.settings.venues_public_note");

    let binance_card = SectionCard::new()
        .title(tr.text("venue.binance"))
        .description(public_note.clone())
        .mount(ui, parent);
    let (_, http_slot) =
        SettingRow::new(tr.text("settings_ui.market_participants.http_api_endpoint"))
            .description(SmolStr::new_static(cfg.venues.binance_spot_http.as_str()))
            .mount(ui, binance_card);
    let http_selected = match cfg.venues.binance_spot_http {
        BinanceSpotHttpOrigin::Api => 0,
        BinanceSpotHttpOrigin::Api1 => 1,
        BinanceSpotHttpOrigin::Api2 => 2,
        BinanceSpotHttpOrigin::Api3 => 3,
        BinanceSpotHttpOrigin::Api4 => 4,
    };
    let http_actions = actions.clone();
    Select::new(
        vec![
            SelectOption::new("api", "api.binance.com"),
            SelectOption::new("api1", "api1.binance.com"),
            SelectOption::new("api2", "api2.binance.com"),
            SelectOption::new("api3", "api3.binance.com"),
            SelectOption::new("api4", "api4.binance.com"),
        ],
        Some(http_selected),
    )
    .size(ControlSize::Sm)
    .width(px(196.0))
    .mount_with(ui, http_slot, move |idx| {
        let next = match idx {
            0 => BinanceSpotHttpOrigin::Api,
            1 => BinanceSpotHttpOrigin::Api1,
            2 => BinanceSpotHttpOrigin::Api2,
            3 => BinanceSpotHttpOrigin::Api3,
            _ => BinanceSpotHttpOrigin::Api4,
        };
        push_action(
            &http_actions,
            SettingsAction::Venue(VenueAction::SetBinanceSpotHttp(next)),
        );
    });

    Separator::horizontal().mount(ui, binance_card);

    let (_, ws_slot) =
        SettingRow::new(tr.text("settings_ui.market_participants.websocket_api_endpoint"))
            .description(SmolStr::new_static(cfg.venues.binance_spot_ws.as_str()))
            .mount(ui, binance_card);
    let ws_selected = match cfg.venues.binance_spot_ws {
        BinanceSpotWsOrigin::Port9443 => 0,
        BinanceSpotWsOrigin::Port443 => 1,
    };
    let ws_actions = actions.clone();
    Select::new(
        vec![
            SelectOption::new("9443", "stream.binance.com:9443"),
            SelectOption::new("443", "stream.binance.com:443"),
        ],
        Some(ws_selected),
    )
    .size(ControlSize::Sm)
    .width(px(196.0))
    .mount_with(ui, ws_slot, move |idx| {
        let next = if idx == 0 {
            BinanceSpotWsOrigin::Port9443
        } else {
            BinanceSpotWsOrigin::Port443
        };
        push_action(
            &ws_actions,
            SettingsAction::Venue(VenueAction::SetBinanceSpotWs(next)),
        );
    });

    let okx_card = SectionCard::new()
        .title(tr.text("venue.okx"))
        .description(public_note.clone())
        .mount(ui, parent);
    let (_, okx_slot) = SettingRow::new(tr.text("settings_ui.market_participants.service_region"))
        .description(tr.text("settings_ui.market_participants.service_region_description"))
        .mount(ui, okx_card);
    let okx_selected = match cfg.venues.okx_region {
        OkxRegion::Global => 0,
        OkxRegion::UnitedStatesAustralia => 1,
        OkxRegion::Europe => 2,
    };
    let okx_actions = actions.clone();
    Select::new(
        vec![
            SelectOption::new(
                "global",
                tr.text("settings_ui.market_participants.service_region_global"),
            ),
            SelectOption::new(
                "us-au",
                tr.text("settings_ui.market_participants.service_region_us_au"),
            ),
            SelectOption::new(
                "eu",
                tr.text("settings_ui.market_participants.service_region_eu"),
            ),
        ],
        Some(okx_selected),
    )
    .size(ControlSize::Sm)
    .width(px(196.0))
    .mount_with(ui, okx_slot, move |idx| {
        let next = match idx {
            0 => OkxRegion::Global,
            1 => OkxRegion::UnitedStatesAustralia,
            _ => OkxRegion::Europe,
        };
        push_action(
            &okx_actions,
            SettingsAction::Venue(VenueAction::SetOkxRegion(next)),
        );
    });

    let lb_card = SectionCard::new()
        .title(tr.text("venue.longbridge"))
        .mount(ui, parent);
    let (_, lb_region_slot) =
        SettingRow::new(tr.text("settings_ui.market_participants.service_region"))
            .description(tr.text("settings_ui.market_participants.service_region_description"))
            .mount(ui, lb_card);
    let lb_selected = match cfg.venues.longbridge_region {
        LongbridgeRegion::Global => 0,
        LongbridgeRegion::China => 1,
    };
    let lb_region_actions = actions.clone();
    Select::new(
        vec![
            SelectOption::new(
                "global",
                tr.text("settings_ui.market_participants.service_region_global"),
            ),
            SelectOption::new(
                "china",
                tr.text("settings_ui.market_participants.service_region_china"),
            ),
        ],
        Some(lb_selected),
    )
    .size(ControlSize::Sm)
    .width(px(196.0))
    .mount_with(ui, lb_region_slot, move |idx| {
        let next = if idx == 0 {
            LongbridgeRegion::Global
        } else {
            LongbridgeRegion::China
        };
        push_action(
            &lb_region_actions,
            SettingsAction::Venue(VenueAction::SetLongbridgeRegion(next)),
        );
    });

    Separator::horizontal().mount(ui, lb_card);

    let configured = cfg.venues.longbridge_has_credentials;
    let status_text = match (configured, tr.locale()) {
        (true, Locale::En) => SmolStr::new_static("Configured"),
        (true, Locale::ZhCn) => SmolStr::new_static("已配置"),
        (false, Locale::En) => SmolStr::new_static("Not configured"),
        (false, Locale::ZhCn) => SmolStr::new_static("未配置"),
    };
    let (_, cred_slot) = SettingRow::new(tr.text("settings_ui.market_participants.credentials"))
        .description(tr.text("settings_ui.market_participants.longbridge_credentials_title"))
        .mount(ui, lb_card);
    Badge::new(status_text)
        .tone(if configured {
            BadgeTone::Success
        } else {
            BadgeTone::Warning
        })
        .mount(ui, cred_slot);

    let edit_actions = actions.clone();
    Button::new(tr.text("settings_ui.market_participants.edit_credentials"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .leading_icon(IconName::Lock)
        .mount_with(ui, cred_slot, move || {
            push_action(
                &edit_actions,
                SettingsAction::Venue(VenueAction::OpenEditLongbridgeCredentials),
            );
        });

    let clear_actions = actions.clone();
    Button::new(tr.text("settings_ui.market_participants.clear_credentials"))
        .tone(ButtonTone::Danger)
        .size(ControlSize::Sm)
        .disabled(!configured)
        .mount_with(ui, cred_slot, move || {
            push_action(
                &clear_actions,
                SettingsAction::Venue(VenueAction::RequestClearLongbridgeCredentials),
            );
        });

    for venue_key in ["venue.hyperliquid", "venue.polymarket"] {
        let card = SectionCard::new()
            .title(tr.text(venue_key))
            .mount(ui, parent);
        let row = ui.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.md, px(0.0)),
            VisualStyle::default(),
        );
        ui.mount_text(
            row,
            public_note.clone(),
            TextRole::Meta,
            ui.theme.palette.text_secondary,
            LayoutStyle::default().flex_grow(1.0),
        );
        let active_label = match tr.locale() {
            Locale::En => SmolStr::new_static("Public API"),
            Locale::ZhCn => SmolStr::new_static("公开行情"),
        };
        Badge::new(active_label)
            .tone(BadgeTone::Success)
            .mount(ui, row);
    }
}

pub(super) fn mount_longbridge_editor_dialog(
    ui: &mut UiContext<'_>,
    draft: &LongbridgeCredentialsDraft,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let dismiss_actions = actions.clone();
    let handle =
        ModalShell::new(tr.text("settings_ui.market_participants.longbridge_credentials_title"))
            .preset(ModalPreset::Form)
            .width(px(520.0))
            .dismissible(!draft.saving)
            .show_close_button(!draft.saving)
            .show_footer(true)
            .mount(
                ui,
                Some(Box::new(move |_, _| {
                    push_action(&dismiss_actions, SettingsAction::DismissSubModal);
                })),
            );
    let footer = handle.footer().expect("longbridge editor footer");
    mount_longbridge_editor_contents(ui, handle.body(), footer, draft, ctx, focus, actions);
    handle
}

pub(super) fn mount_longbridge_editor_contents(
    ui: &mut UiContext<'_>,
    body: NodeId,
    footer: NodeId,
    draft: &LongbridgeCredentialsDraft,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;

    if draft.loading {
        ui.mount_text(
            body,
            tr.text("common.loading"),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
    }

    if let Some(err) = &draft.error {
        AlertBanner::new(err.clone(), AlertTone::Danger).mount(ui, body);
    }

    mount_credential_secret_field(
        ui,
        body,
        CredentialSecretSpec {
            label: tr.text("settings_ui.market_participants.app_key"),
            field: FocusedField::LongbridgeAppKey,
            value: draft.app_key.as_str(),
            placeholder: tr.text("settings_ui.market_participants.enter_app_key"),
            loading: draft.loading,
        },
        focus,
        actions,
        |v| SettingsAction::Venue(VenueAction::LbDraftAppKey(v)),
    );

    mount_credential_secret_field(
        ui,
        body,
        CredentialSecretSpec {
            label: tr.text("settings_ui.market_participants.app_secret"),
            field: FocusedField::LongbridgeAppSecret,
            value: draft.app_secret.as_str(),
            placeholder: tr.text("settings_ui.market_participants.enter_app_secret"),
            loading: draft.loading,
        },
        focus,
        actions,
        |v| SettingsAction::Venue(VenueAction::LbDraftAppSecret(v)),
    );

    mount_credential_secret_field(
        ui,
        body,
        CredentialSecretSpec {
            label: tr.text("settings_ui.market_participants.access_token"),
            field: FocusedField::LongbridgeAccessToken,
            value: draft.access_token.as_str(),
            placeholder: tr.text("settings_ui.market_participants.enter_access_token"),
            loading: draft.loading,
        },
        focus,
        actions,
        |v| SettingsAction::Venue(VenueAction::LbDraftAccessToken(v)),
    );

    let cancel_actions = actions.clone();
    Button::new(tr.text("common.cancel"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .disabled(draft.saving)
        .mount_with(ui, footer, move || {
            push_action(&cancel_actions, SettingsAction::DismissSubModal);
        });

    let save_actions = actions.clone();
    Button::new(tr.text("common.confirm"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Sm)
        .disabled(draft.saving || draft.loading)
        .mount_with(ui, footer, move || {
            push_action(
                &save_actions,
                SettingsAction::Venue(VenueAction::SaveLongbridgeCredentials),
            );
        });
}

pub(super) fn mount_clear_longbridge_dialog(
    ui: &mut UiContext<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let title = tr.text("settings_ui.market_participants.longbridge_credentials_title");
    let msg = strip_html_paragraph(tr.format(
        "settings_ui.market_participants.clear_credentials_message",
        &[("title", &title)],
    ));
    let confirm_actions = actions.clone();
    let dismiss_actions = actions.clone();
    ConfirmDialog::new(tr.text("settings_ui.market_participants.clear_credentials_title"))
        .description(msg)
        .confirm_label(
            tr.text("settings_ui.market_participants.clear_credentials"),
            ButtonTone::Danger,
        )
        .cancel_label(tr.text("common.cancel"))
        .mount_with(
            ui,
            move || {
                push_action(
                    &confirm_actions,
                    SettingsAction::Venue(VenueAction::ConfirmClearLongbridgeCredentials),
                );
            },
            || {},
            Some(Box::new(move |_, _| {
                push_action(&dismiss_actions, SettingsAction::DismissSubModal);
            })),
        )
}

struct CredentialSecretSpec<'a> {
    label: SmolStr,
    field: FocusedField,
    value: &'a str,
    placeholder: SmolStr,
    loading: bool,
}

fn mount_credential_secret_field(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: CredentialSecretSpec<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
    make_change: impl Fn(SmolStr) -> SettingsAction + 'static,
) {
    let form_field = FormField::new(spec.label).required(true).mount(ui, parent);
    let field = spec.field;
    let change_actions = Rc::clone(actions);
    let submit_actions = Rc::clone(actions);
    let handle = SecretInput::new(spec.value)
        .placeholder(spec.placeholder)
        .size(ControlSize::Sm)
        .loading(spec.loading)
        .focused(focus.is_focused(field))
        .mount_with(
            ui,
            form_field.slot(),
            move |next| {
                push_action(&change_actions, SettingsAction::FocusField(field));
                push_action(&change_actions, make_change(next));
            },
            move |_| {
                push_action(
                    &submit_actions,
                    SettingsAction::Venue(VenueAction::SaveLongbridgeCredentials),
                );
            },
        );
    let text_node = handle.text_node();
    let focus_actions = Rc::clone(actions);
    ui.window
        .on_event(text_node, EventPhase::Target, move |ev, _| {
            match ev.event {
                RoutedEvent::FocusIn => {
                    push_action(&focus_actions, SettingsAction::FocusField(field));
                }
                RoutedEvent::FocusOut => {
                    push_action(&focus_actions, SettingsAction::BlurField(field));
                }
                _ => {}
            }
            Propagation::Continue
        });
    let click_actions = Rc::clone(actions);
    ui.window
        .on_event(handle.root(), EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                push_action(&click_actions, SettingsAction::FocusField(field));
            }
            Propagation::Continue
        });
    focus.register(field, text_node);
}
