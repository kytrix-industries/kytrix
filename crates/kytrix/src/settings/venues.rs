use std::sync::{Arc, mpsc::Sender};

use config::{AppConfig, BinanceSpotHttpOrigin, BinanceSpotWsOrigin, LongbridgeRegion, OkxRegion};
use i18n::Locale;
use smol_str::SmolStr;
use ui_core::{
    math::px,
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, SegmentedControl, SegmentedOption},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    theme::{ControlSize, TextRole},
};
use zeroize::Zeroizing;

use super::{
    ActionQueue, AsyncResult, FocusRegistry, FocusedField, SecretFieldSpec, SettingsAction,
    SettingsContext, SettingsEvent, SubModal, mount_secret_field, mount_section_card,
    mount_setting_row, mount_submodal_frame, push_action, strip_html_paragraph,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LongbridgeField {
    AppKey,
    AppSecret,
    AccessToken,
}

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
    LbToggleReveal(LongbridgeField),
    SaveLongbridgeCredentials,
    RequestClearLongbridgeCredentials,
    ConfirmClearLongbridgeCredentials,
}

pub struct LongbridgeCredentialsDraft {
    pub app_key: Zeroizing<String>,
    pub app_secret: Zeroizing<String>,
    pub access_token: Zeroizing<String>,
    pub reveal_app_key: bool,
    pub reveal_app_secret: bool,
    pub reveal_access_token: bool,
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
            reveal_app_key: false,
            reveal_app_secret: false,
            reveal_access_token: false,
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
                        .get(&venue_longbridge::app_key_secret_key())
                        .await
                        .ok()
                        .flatten();
                    let app_secret = secrets
                        .get(&venue_longbridge::app_secret_secret_key())
                        .await
                        .ok()
                        .flatten();
                    let access_token = secrets
                        .get(&venue_longbridge::access_token_secret_key())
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
        VenueAction::LbToggleReveal(field) => {
            if let Some(SubModal::LongbridgeCredentials(draft)) = sub_modal {
                match field {
                    LongbridgeField::AppKey => draft.reveal_app_key = !draft.reveal_app_key,
                    LongbridgeField::AppSecret => {
                        draft.reveal_app_secret = !draft.reveal_app_secret;
                    }
                    LongbridgeField::AccessToken => {
                        draft.reveal_access_token = !draft.reveal_access_token;
                    }
                }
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
                            &venue_longbridge::app_key_secret_key(),
                            Zeroizing::new(app_key),
                        )
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .set(
                            &venue_longbridge::app_secret_secret_key(),
                            Zeroizing::new(app_secret),
                        )
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .set(
                            &venue_longbridge::access_token_secret_key(),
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
                        .delete(&venue_longbridge::app_key_secret_key())
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .delete(&venue_longbridge::app_secret_secret_key())
                        .await
                        .map_err(|err| SmolStr::new(err.to_string()))?;
                    secrets
                        .delete(&venue_longbridge::access_token_secret_key())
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
    let public_note = tr.text("shell.settings.venues_public_note");

    let binance_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("venue.binance")),
        Some(public_note.clone()),
    );
    let http_slot = mount_setting_row(
        ui,
        binance_card,
        tr.text("settings_ui.market_participants.http_api_endpoint"),
        Some(SmolStr::new_static(cfg.venues.binance_spot_http.as_str())),
    );
    let http_selected = match cfg.venues.binance_spot_http {
        BinanceSpotHttpOrigin::Api => 0,
        BinanceSpotHttpOrigin::Api1 => 1,
        BinanceSpotHttpOrigin::Api2 => 2,
        BinanceSpotHttpOrigin::Api3 => 3,
        BinanceSpotHttpOrigin::Api4 => 4,
    };
    let http_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("api", "api"),
            SegmentedOption::new("api1", "api1"),
            SegmentedOption::new("api2", "api2"),
            SegmentedOption::new("api3", "api3"),
            SegmentedOption::new("api4", "api4"),
        ],
        http_selected,
    )
    .size(ControlSize::Xs)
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

    let ws_slot = mount_setting_row(
        ui,
        binance_card,
        tr.text("settings_ui.market_participants.websocket_api_endpoint"),
        Some(SmolStr::new_static(cfg.venues.binance_spot_ws.as_str())),
    );
    let ws_selected = match cfg.venues.binance_spot_ws {
        BinanceSpotWsOrigin::Port9443 => 0,
        BinanceSpotWsOrigin::Port443 => 1,
    };
    let ws_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("9443", ":9443"),
            SegmentedOption::new("443", ":443"),
        ],
        ws_selected,
    )
    .size(ControlSize::Sm)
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

    let okx_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("venue.okx")),
        Some(public_note.clone()),
    );
    let okx_slot = mount_setting_row(
        ui,
        okx_card,
        tr.text("settings_ui.market_participants.service_region"),
        Some(tr.text("settings_ui.market_participants.service_region_description")),
    );
    let okx_selected = match cfg.venues.okx_region {
        OkxRegion::Global => 0,
        OkxRegion::UnitedStatesAustralia => 1,
        OkxRegion::Europe => 2,
    };
    let okx_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new(
                "global",
                tr.text("settings_ui.market_participants.service_region_global"),
            ),
            SegmentedOption::new(
                "us-au",
                tr.text("settings_ui.market_participants.service_region_us_au"),
            ),
            SegmentedOption::new(
                "eu",
                tr.text("settings_ui.market_participants.service_region_eu"),
            ),
        ],
        okx_selected,
    )
    .size(ControlSize::Xs)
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

    let lb_card = mount_section_card(ui, parent, Some(tr.text("venue.longbridge")), None);
    let lb_region_slot = mount_setting_row(
        ui,
        lb_card,
        tr.text("settings_ui.market_participants.service_region"),
        Some(tr.text("settings_ui.market_participants.service_region_description")),
    );
    let lb_selected = match cfg.venues.longbridge_region {
        LongbridgeRegion::Global => 0,
        LongbridgeRegion::China => 1,
    };
    let lb_region_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new(
                "global",
                tr.text("settings_ui.market_participants.service_region_global"),
            ),
            SegmentedOption::new(
                "china",
                tr.text("settings_ui.market_participants.service_region_china"),
            ),
        ],
        lb_selected,
    )
    .size(ControlSize::Sm)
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
    let cred_slot = mount_setting_row(
        ui,
        lb_card,
        tr.text("settings_ui.market_participants.credentials"),
        Some(tr.text("settings_ui.market_participants.longbridge_credentials_title")),
    );
    Badge::new(status_text)
        .tone(if configured {
            BadgeTone::Up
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
        let card = mount_section_card(ui, parent, Some(tr.text(venue_key)), None);
        let row = ui.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(10.0), px(0.0)),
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
        Badge::new(active_label).tone(BadgeTone::Up).mount(ui, row);
    }
}

pub(super) fn mount_longbridge_editor_dialog(
    ui: &mut UiContext<'_>,
    overlay_root: NodeId,
    draft: &LongbridgeCredentialsDraft,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let (body, footer) = mount_submodal_frame(
        ui,
        overlay_root,
        tr.text("settings_ui.market_participants.longbridge_credentials_title"),
        px(440.0),
        !draft.saving,
        actions,
    );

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

    mount_credential_field_block(
        ui,
        body,
        CredentialFieldSpec {
            label: tr.text("settings_ui.market_participants.app_key"),
            secret: SecretFieldSpec {
                field: FocusedField::LongbridgeAppKey,
                value: draft.app_key.as_str(),
                revealed: draft.reveal_app_key,
                placeholder: tr.text("settings_ui.market_participants.enter_app_key"),
                invalid: false,
                toggle_reveal: SettingsAction::Venue(VenueAction::LbToggleReveal(
                    LongbridgeField::AppKey,
                )),
            },
        },
        focus,
        actions,
        |v| SettingsAction::Venue(VenueAction::LbDraftAppKey(v)),
    );

    mount_credential_field_block(
        ui,
        body,
        CredentialFieldSpec {
            label: tr.text("settings_ui.market_participants.app_secret"),
            secret: SecretFieldSpec {
                field: FocusedField::LongbridgeAppSecret,
                value: draft.app_secret.as_str(),
                revealed: draft.reveal_app_secret,
                placeholder: tr.text("settings_ui.market_participants.enter_app_secret"),
                invalid: false,
                toggle_reveal: SettingsAction::Venue(VenueAction::LbToggleReveal(
                    LongbridgeField::AppSecret,
                )),
            },
        },
        focus,
        actions,
        |v| SettingsAction::Venue(VenueAction::LbDraftAppSecret(v)),
    );

    mount_credential_field_block(
        ui,
        body,
        CredentialFieldSpec {
            label: tr.text("settings_ui.market_participants.access_token"),
            secret: SecretFieldSpec {
                field: FocusedField::LongbridgeAccessToken,
                value: draft.access_token.as_str(),
                revealed: draft.reveal_access_token,
                placeholder: tr.text("settings_ui.market_participants.enter_access_token"),
                invalid: false,
                toggle_reveal: SettingsAction::Venue(VenueAction::LbToggleReveal(
                    LongbridgeField::AccessToken,
                )),
            },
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
    overlay_root: NodeId,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let (body, footer) = mount_submodal_frame(
        ui,
        overlay_root,
        tr.text("settings_ui.market_participants.clear_credentials_title"),
        px(400.0),
        true,
        actions,
    );

    let title = tr.text("settings_ui.market_participants.longbridge_credentials_title");
    let msg = strip_html_paragraph(tr.format(
        "settings_ui.market_participants.clear_credentials_message",
        &[("title", &title)],
    ));
    ui.mount_text(
        body,
        msg,
        TextRole::Body,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );

    let cancel_actions = actions.clone();
    Button::new(tr.text("common.cancel"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .mount_with(ui, footer, move || {
            push_action(&cancel_actions, SettingsAction::DismissSubModal);
        });

    let confirm_actions = actions.clone();
    Button::new(tr.text("settings_ui.market_participants.clear_credentials"))
        .tone(ButtonTone::Danger)
        .size(ControlSize::Sm)
        .mount_with(ui, footer, move || {
            push_action(
                &confirm_actions,
                SettingsAction::Venue(VenueAction::ConfirmClearLongbridgeCredentials),
            );
        });
}

struct CredentialFieldSpec<'a> {
    label: SmolStr,
    secret: SecretFieldSpec<'a>,
}

fn mount_credential_field_block(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: CredentialFieldSpec<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
    make_change: impl Fn(SmolStr) -> SettingsAction + 'static,
) {
    let CredentialFieldSpec { label, secret } = spec;
    let block = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        block,
        label,
        TextRole::Label,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    mount_secret_field(ui, block, secret, focus, actions, make_change);
}
