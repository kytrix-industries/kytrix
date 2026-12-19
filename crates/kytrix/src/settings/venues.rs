use std::sync::{Arc, mpsc::Sender};

use config::schema::{
    AppConfig, BinanceSpotHttpOrigin, BinanceSpotWsOrigin, LongbridgeRegion, OkxRegion,
};
use i18n::locale::Locale;
use smol_str::SmolStr;
use ui::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeTone},
        forms::{SectionCard, SettingRow},
        overlay::{ConfirmDialog, ModalHandle},
        select::{Select, SelectOption},
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::px,
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};

use super::modal::{
    ActionQueue, AsyncResult, SettingsAction, SettingsContext, SettingsEvent, SubModal,
    push_action, strip_html_paragraph,
};

#[derive(Clone, Debug)]
pub enum VenueAction {
    SetBinanceSpotHttp(BinanceSpotHttpOrigin),
    SetBinanceSpotWs(BinanceSpotWsOrigin),
    SetOkxRegion(OkxRegion),
    SetLongbridgeRegion(LongbridgeRegion),
    OpenEditLongbridgeCredentials,
    RequestClearLongbridgeCredentials,
    ConfirmClearLongbridgeCredentials,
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
            events.push(SettingsEvent::OpenLongbridgeCredentials);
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
                    config.bump_longbridge_credentials();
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
