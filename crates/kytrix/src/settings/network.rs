use std::{
    net::Ipv6Addr,
    sync::{Arc, mpsc::Sender},
};

use config::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute, SecretKey};
use i18n::Locale;
use kytrix_client::ROUTE_X_MEDIA;
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, SegmentedControl, SegmentedOption},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
    },
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    theme::{ControlSize, TextRole},
};
use zeroize::Zeroizing;

use super::{
    ActionQueue, AsyncResult, DropdownTriggerSpec, FocusRegistry, FocusedField, SecretFieldSpec,
    SettingsAction, SettingsContext, SettingsEvent, SubModal, TextFieldSpec, mount_dropdown_list,
    mount_dropdown_trigger, mount_secret_field, mount_section_card, mount_setting_row,
    mount_submodal_frame, mount_text_field, push_action, strip_html_paragraph,
};
use crate::{
    app::services::{
        ROUTE_BINANCE, ROUTE_GROUP_KYTRIX_CLOUD, ROUTE_GROUP_LONGBRIDGE, ROUTE_HYPERLIQUID,
        ROUTE_MODEL_DOWNLOAD, ROUTE_OKX, ROUTE_POLYMARKET,
    },
    updater::ROUTE_UPDATER,
};

const RESERVED_PROXY_NAMES: [&str; 4] = ["@direct", "@system", "@inherit", "@mixed"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteGroupId {
    Binance,
    Okx,
    Hyperliquid,
    Longbridge,
    Polymarket,
    KytrixCloud,
    AppUpdates,
    AiModelDownloads,
    XMedia,
}

impl RouteGroupId {
    const fn route_keys(self) -> &'static [&'static str] {
        match self {
            Self::Binance => &[ROUTE_BINANCE],
            Self::Okx => &[ROUTE_OKX],
            Self::Hyperliquid => &[ROUTE_HYPERLIQUID],
            Self::Longbridge => ROUTE_GROUP_LONGBRIDGE,
            Self::Polymarket => &[ROUTE_POLYMARKET],
            Self::KytrixCloud => ROUTE_GROUP_KYTRIX_CLOUD,
            Self::AppUpdates => &[ROUTE_UPDATER],
            Self::AiModelDownloads => &[ROUTE_MODEL_DOWNLOAD],
            Self::XMedia => &[ROUTE_X_MEDIA],
        }
    }

    const fn title_key(self) -> &'static str {
        match self {
            Self::Binance => "venue.binance",
            Self::Okx => "venue.okx",
            Self::Hyperliquid => "venue.hyperliquid",
            Self::Longbridge => "venue.longbridge",
            Self::Polymarket => "venue.polymarket",
            Self::KytrixCloud => "settings_ui.proxies.kytrix_cloud",
            Self::AppUpdates => "settings_ui.proxies.app_updates",
            Self::AiModelDownloads => "settings_ui.proxies.ai_model_downloads",
            Self::XMedia => "settings_ui.proxies.x_post_media",
        }
    }

    const fn desc_key(self) -> &'static str {
        match self {
            Self::Binance => "settings_ui.proxies.binance_description",
            Self::Okx => "settings_ui.proxies.okx_description",
            Self::Hyperliquid => "settings_ui.proxies.hyperliquid_description",
            Self::Longbridge => "settings_ui.proxies.longbridge_description",
            Self::Polymarket => "settings_ui.proxies.polymarket_description",
            Self::KytrixCloud => "settings_ui.proxies.kytrix_cloud_description",
            Self::AppUpdates => "settings_ui.proxies.app_updates_description",
            Self::AiModelDownloads => "settings_ui.proxies.ai_model_downloads_description",
            Self::XMedia => "settings_ui.proxies.x_post_media_description",
        }
    }
}

const MARKET_ROUTE_GROUPS: [RouteGroupId; 5] = [
    RouteGroupId::Binance,
    RouteGroupId::Okx,
    RouteGroupId::Hyperliquid,
    RouteGroupId::Longbridge,
    RouteGroupId::Polymarket,
];

const KYTRIX_ROUTE_GROUPS: [RouteGroupId; 4] = [
    RouteGroupId::KytrixCloud,
    RouteGroupId::AppUpdates,
    RouteGroupId::AiModelDownloads,
    RouteGroupId::XMedia,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteDropdownTarget {
    Default,
    Group(RouteGroupId),
}

#[derive(Clone, Debug)]
pub enum NetworkAction {
    OpenAddProxy,
    OpenEditProxy(SmolStr),
    DraftName(SmolStr),
    DraftProtocol(ProxyProtocol),
    DraftHost(SmolStr),
    DraftPort(SmolStr),
    DraftUseAuth(bool),
    DraftUsername(SmolStr),
    DraftPassword(SmolStr),
    DraftTogglePasswordReveal,
    DraftRemoteDns(bool),
    SaveProxyDraft,
    RequestDeleteProxy(SmolStr),
    ConfirmDeleteProxy(SmolStr),
    ToggleRouteDropdown(RouteDropdownTarget),
    SetDefaultRoute(ProxyRoute),
    SetGroupRoute(RouteGroupId, Option<ProxyRoute>),
}

pub struct ProxyEditorDraft {
    pub original_name: Option<SmolStr>,
    pub name: SmolStr,
    pub protocol: ProxyProtocol,
    pub host: SmolStr,
    pub port: SmolStr,
    pub use_auth: bool,
    pub username: SmolStr,
    pub password: Zeroizing<String>,
    pub reveal_password: bool,
    pub resolve_dns_at_remote: bool,
    pub loading_password: bool,
    pub saving: bool,
    pub error: Option<SmolStr>,
}

impl ProxyEditorDraft {
    fn new_empty() -> Self {
        Self {
            original_name: None,
            name: SmolStr::new_static(""),
            protocol: ProxyProtocol::Http,
            host: SmolStr::new_static("127.0.0.1"),
            port: SmolStr::new_static("7890"),
            use_auth: false,
            username: SmolStr::new_static(""),
            password: Zeroizing::new(String::new()),
            reveal_password: false,
            resolve_dns_at_remote: true,
            loading_password: false,
            saving: false,
            error: None,
        }
    }

    fn from_existing(name: SmolStr, cfg: &NamedProxyConfig) -> Self {
        let use_auth = cfg.username.is_some() || cfg.has_password;
        Self {
            original_name: Some(name.clone()),
            name,
            protocol: cfg.protocol,
            host: cfg.host.clone(),
            port: format_smolstr!("{}", cfg.port),
            use_auth,
            username: cfg.username.clone().unwrap_or_default(),
            password: Zeroizing::new(String::new()),
            reveal_password: false,
            resolve_dns_at_remote: cfg.resolve_dns_at_remote,
            loading_password: cfg.has_password,
            saving: false,
            error: None,
        }
    }
}

#[derive(Default)]
pub(super) struct NetworkState {
    pub open_dropdown: Option<RouteDropdownTarget>,
}

pub fn normalize_proxy_host(raw: &str) -> Option<SmolStr> {
    let normalized = transport::parse::normalize_host(raw).ok()?;
    let host = normalized.as_str();
    if host.contains('[') || host.contains(']') {
        return None;
    }
    if host.contains(':') {
        let ipv6: Ipv6Addr = host.parse().ok()?;
        return Some(SmolStr::new(ipv6.to_string()));
    }
    Some(normalized)
}

pub fn format_host_port(host: &str, port: u16) -> SmolStr {
    if host.contains(':') {
        format_smolstr!("[{host}]:{port}")
    } else {
        format_smolstr!("{host}:{port}")
    }
}

fn is_reserved_proxy_name(name: &str) -> bool {
    RESERVED_PROXY_NAMES
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

fn is_valid_proxy_identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

enum GroupRouteDisplay {
    Inherit,
    Uniform(ProxyRoute),
    Mixed,
}

fn resolve_group_route(cfg: &AppConfig, group: RouteGroupId) -> GroupRouteDisplay {
    let keys = group.route_keys();
    let mut iter = keys.iter().map(|k| cfg.network.route_overrides.get(*k));
    let Some(first) = iter.next() else {
        return GroupRouteDisplay::Inherit;
    };
    if iter.all(|next| next == first) {
        match first {
            None => GroupRouteDisplay::Inherit,
            Some(route) => GroupRouteDisplay::Uniform(route.clone()),
        }
    } else {
        GroupRouteDisplay::Mixed
    }
}

fn route_label(route: &ProxyRoute, tr: &i18n::Translate) -> SmolStr {
    match route {
        ProxyRoute::Direct => tr.text("settings_ui.proxies.no_proxy"),
        ProxyRoute::System => tr.text("settings_ui.proxies.system_proxy"),
        ProxyRoute::Named { name } => name.clone(),
    }
}

pub(super) fn apply_action(
    action: NetworkAction,
    state: &mut NetworkState,
    sub_modal: &mut Option<SubModal>,
    ctx: &SettingsContext<'_>,
    async_tx: &Sender<AsyncResult>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    match action {
        NetworkAction::OpenAddProxy => {
            state.open_dropdown = None;
            *sub_modal = Some(SubModal::ProxyEditor(ProxyEditorDraft::new_empty()));
            Ok(())
        }
        NetworkAction::OpenEditProxy(name) => {
            state.open_dropdown = None;
            let cfg = ctx.services.config.current();
            let Some(existing) = cfg.network.proxies.get(&name) else {
                return Ok(());
            };
            let load_pw = existing.has_password;
            *sub_modal = Some(SubModal::ProxyEditor(ProxyEditorDraft::from_existing(
                name.clone(),
                existing,
            )));
            if load_pw {
                let secrets = Arc::clone(&ctx.services.secrets);
                let tx = async_tx.clone();
                ctx.services.runtime.spawn(async move {
                    let password = secrets
                        .get(&SecretKey::ProxyPassword(name.clone()))
                        .await
                        .ok()
                        .flatten();
                    let _ = tx.send(AsyncResult::ProxyPasswordLoaded { name, password });
                });
            }
            Ok(())
        }
        NetworkAction::DraftName(val) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.name = val;
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftProtocol(protocol) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.protocol = protocol;
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftHost(val) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.host = val;
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftPort(val) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.port = val;
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftUseAuth(use_auth) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.use_auth = use_auth;
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftUsername(val) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.username = val;
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftPassword(val) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.password = Zeroizing::new(val.to_string());
                draft.error = None;
            }
            Ok(())
        }
        NetworkAction::DraftTogglePasswordReveal => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.reveal_password = !draft.reveal_password;
            }
            Ok(())
        }
        NetworkAction::DraftRemoteDns(remote) => {
            if let Some(SubModal::ProxyEditor(draft)) = sub_modal {
                draft.resolve_dns_at_remote = remote;
            }
            Ok(())
        }
        NetworkAction::SaveProxyDraft => {
            let Some(SubModal::ProxyEditor(draft)) = sub_modal else {
                return Ok(());
            };
            if draft.saving || draft.loading_password {
                return Ok(());
            }
            let tr = ctx.tr;
            let trimmed_name = draft.name.trim();
            if trimmed_name.is_empty() {
                draft.error = Some(tr.text("settings_ui.proxies.name_required"));
                return Ok(());
            }
            if is_reserved_proxy_name(trimmed_name) {
                draft.error = Some(tr.text("settings_ui.proxies.name_reserved"));
                return Ok(());
            }
            if !is_valid_proxy_identifier(trimmed_name) {
                draft.error = Some(match tr.locale() {
                    Locale::En => {
                        SmolStr::new_static("Name may only contain letters, digits, '.', '-', '_'")
                    }
                    Locale::ZhCn => {
                        SmolStr::new_static("名称仅允许包含字母、数字、点、短横线或下划线")
                    }
                });
                return Ok(());
            }
            let current_cfg = ctx.services.config.current();
            let is_rename = draft.original_name.as_deref() != Some(trimmed_name);
            if is_rename && current_cfg.network.proxies.contains_key(trimmed_name) {
                draft.error = Some(tr.text("settings_ui.proxies.name_exists"));
                return Ok(());
            }
            let Some(normalized_host) = normalize_proxy_host(draft.host.as_str()) else {
                draft.error = Some(tr.text("settings_ui.proxies.invalid_address"));
                return Ok(());
            };
            let Ok(port) = draft.port.trim().parse::<u16>() else {
                draft.error = Some(tr.text("settings_ui.proxies.invalid_port"));
                return Ok(());
            };
            if port == 0 {
                draft.error = Some(tr.text("settings_ui.proxies.invalid_port"));
                return Ok(());
            }

            let (username, password_to_store) = if draft.use_auth {
                let u = draft.username.trim();
                if u.is_empty() {
                    draft.error = Some(tr.text("settings_ui.proxies.username_required"));
                    return Ok(());
                }
                if draft.password.is_empty() {
                    draft.error = Some(tr.text("settings_ui.proxies.password_required"));
                    return Ok(());
                }
                (Some(SmolStr::new(u)), Some(draft.password.clone()))
            } else {
                (None, None)
            };

            let name = SmolStr::new(trimmed_name);
            let old_name = draft.original_name.clone();
            let entry = NamedProxyConfig {
                protocol: draft.protocol,
                host: normalized_host,
                port,
                username,
                has_password: password_to_store.is_some(),
                resolve_dns_at_remote: matches!(draft.protocol, ProxyProtocol::Socks5)
                    && draft.resolve_dns_at_remote,
            };
            draft.saving = true;
            draft.error = None;

            let config = Arc::clone(&ctx.services.config);
            let secrets = Arc::clone(&ctx.services.secrets);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let outcome: Result<(), SmolStr> = async {
                    if let Some(pw) = password_to_store {
                        secrets
                            .set(&SecretKey::ProxyPassword(name.clone()), pw)
                            .await
                            .map_err(|err| SmolStr::new(err.to_string()))?;
                    } else {
                        secrets
                            .delete(&SecretKey::ProxyPassword(name.clone()))
                            .await
                            .map_err(|err| SmolStr::new(err.to_string()))?;
                    }

                    let rename_from = old_name.filter(|prev| prev != &name);
                    config
                        .update(|c| {
                            c.network.upsert_proxy(name.clone(), entry)?;
                            if let Some(prev) = &rename_from {
                                if matches!(&c.network.default_route, ProxyRoute::Named { name: target } if target == prev)
                                {
                                    c.network.default_route = ProxyRoute::Named {
                                        name: name.clone(),
                                    };
                                }
                                for route in c.network.route_overrides.values_mut() {
                                    if matches!(route, ProxyRoute::Named { name: target } if target == prev)
                                    {
                                        *route = ProxyRoute::Named {
                                            name: name.clone(),
                                        };
                                    }
                                }
                                let _ = c.network.remove_proxy(prev.as_str());
                            }
                            Ok(())
                        })
                        .map_err(|err| SmolStr::new(err.to_string()))?;

                    if let Some(prev) = rename_from {
                        let _ = secrets.delete(&SecretKey::ProxyPassword(prev)).await;
                    }
                    Ok(())
                }
                .await;
                let _ = tx.send(AsyncResult::ProxySaved {
                    error: outcome.err(),
                });
            });
            Ok(())
        }
        NetworkAction::RequestDeleteProxy(name) => {
            state.open_dropdown = None;
            *sub_modal = Some(SubModal::DeleteProxyConfirm { name });
            Ok(())
        }
        NetworkAction::ConfirmDeleteProxy(name) => {
            *sub_modal = None;
            ctx.services
                .config
                .update(|c| {
                    if matches!(&c.network.default_route, ProxyRoute::Named { name: target } if target == &name)
                    {
                        c.network.default_route = ProxyRoute::Direct;
                    }
                    for route in c.network.route_overrides.values_mut() {
                        if matches!(route, ProxyRoute::Named { name: target } if target == &name) {
                            *route = ProxyRoute::Direct;
                        }
                    }
                    let _ = c.network.remove_proxy(name.as_str())?;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);

            let secrets = Arc::clone(&ctx.services.secrets);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let err = secrets
                    .delete(&SecretKey::ProxyPassword(name))
                    .await
                    .err()
                    .map(|e| SmolStr::new(e.to_string()));
                let _ = tx.send(AsyncResult::ProxyDeleted { error: err });
            });
            Ok(())
        }
        NetworkAction::ToggleRouteDropdown(target) => {
            state.open_dropdown = if state.open_dropdown == Some(target) {
                None
            } else {
                Some(target)
            };
            Ok(())
        }
        NetworkAction::SetDefaultRoute(route) => {
            state.open_dropdown = None;
            ctx.services
                .config
                .update(|c| {
                    c.network.default_route = route;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        NetworkAction::SetGroupRoute(group, maybe_route) => {
            state.open_dropdown = None;
            ctx.services
                .config
                .update(|c| {
                    for &key in group.route_keys() {
                        match &maybe_route {
                            None => {
                                c.network.route_overrides.remove(key);
                            }
                            Some(route) => {
                                c.network
                                    .route_overrides
                                    .insert(SmolStr::new_static(key), route.clone());
                            }
                        }
                    }
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
    }
}

pub(super) fn mount_proxy_servers(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let card = mount_section_card(ui, parent, None, None);

    let toolbar = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(12.0), px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        toolbar,
        tr.text("settings_ui.proxies.server_management"),
        TextRole::PanelTitle,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    let add_actions = actions.clone();
    Button::new(tr.text("settings_ui.proxies.add"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Sm)
        .leading_icon(IconName::Plus)
        .mount_with(ui, toolbar, move || {
            push_action(
                &add_actions,
                SettingsAction::Network(NetworkAction::OpenAddProxy),
            );
        });

    if cfg.network.proxies.is_empty() {
        Separator::horizontal().mount(ui, card);
        EmptyState::new(tr.text("settings_ui.proxies.empty"))
            .icon(Some(IconName::Globe))
            .mount(ui, card);
        return;
    }

    Separator::horizontal().mount(ui, card);

    let header = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(6.0), px(2.0)))
            .align_center()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.name"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(108.0)).flex_shrink(0.0),
    );
    ui.mount_text(
        header,
        tr.text("shell.settings.protocol"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.address"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().flex_grow(1.0),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.authorization"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(90.0)).flex_shrink(0.0),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.dns_mode"),
        TextRole::Micro,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
    );
    ui.mount_box(
        header,
        LayoutStyle::default().width(px(110.0)).flex_shrink(0.0),
        VisualStyle::default(),
    );

    for (name, entry) in &cfg.network.proxies {
        Separator::horizontal().mount(ui, card);
        let row = ui.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(6.0), px(4.0)))
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ui.mount_text(
            row,
            name.clone(),
            TextRole::Label,
            ui.theme.palette.text_primary,
            LayoutStyle::default().width(px(108.0)).flex_shrink(0.0),
        );

        let proto_box = ui.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .width(px(64.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let (proto_label, proto_tone) = match entry.protocol {
            ProxyProtocol::Http => (tr.text("shell.settings.protocol_http"), BadgeTone::Info),
            ProxyProtocol::Socks5 => (tr.text("shell.settings.protocol_socks5"), BadgeTone::Accent),
        };
        Badge::new(proto_label)
            .tone(proto_tone)
            .mount(ui, proto_box);

        ui.mount_text(
            row,
            format_host_port(entry.host.as_str(), entry.port),
            TextRole::Code,
            ui.theme.palette.text_secondary,
            LayoutStyle::default().flex_grow(1.0),
        );

        let auth_text = match &entry.username {
            Some(user) => user.clone(),
            None => tr.text("settings_ui.proxies.no_authorization"),
        };
        ui.mount_text(
            row,
            auth_text,
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default().width(px(90.0)).flex_shrink(0.0),
        );

        let dns_text = match entry.protocol {
            ProxyProtocol::Http => SmolStr::new_static("—"),
            ProxyProtocol::Socks5 => {
                if entry.resolve_dns_at_remote {
                    tr.text("settings_ui.proxies.dns_mode_proxy")
                } else {
                    tr.text("settings_ui.proxies.dns_mode_local")
                }
            }
        };
        ui.mount_text(
            row,
            dns_text,
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
        );

        let row_actions = ui.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .width(px(110.0))
                .flex_shrink(0.0)
                .justify_end()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let edit_name = name.clone();
        let edit_actions = actions.clone();
        Button::new(tr.text("settings_ui.market_participants.edit_credentials"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ui, row_actions, move || {
                push_action(
                    &edit_actions,
                    SettingsAction::Network(NetworkAction::OpenEditProxy(edit_name.clone())),
                );
            });
        let del_name = name.clone();
        let del_actions = actions.clone();
        Button::new(tr.text("settings_ui.ai.delete"))
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .mount_with(ui, row_actions, move || {
                push_action(
                    &del_actions,
                    SettingsAction::Network(NetworkAction::RequestDeleteProxy(del_name.clone())),
                );
            });
    }
}

pub(super) fn mount_proxy_routes(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    state: &NetworkState,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let proxy_names: Vec<SmolStr> = cfg.network.proxies.keys().cloned().collect();

    let default_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.proxies.default_proxy")),
        None,
    );
    let default_slot = mount_setting_row(
        ui,
        default_card,
        tr.text("settings_ui.proxies.default_proxy"),
        None,
    );
    let default_open = state.open_dropdown == Some(RouteDropdownTarget::Default);
    mount_dropdown_trigger(
        ui,
        default_slot,
        DropdownTriggerSpec {
            label: route_label(&cfg.network.default_route, tr),
            width: px(196.0),
            open: default_open,
            disabled: false,
            on_toggle: SettingsAction::Network(NetworkAction::ToggleRouteDropdown(
                RouteDropdownTarget::Default,
            )),
        },
        actions,
    );
    if default_open {
        let mut opts: Vec<(SmolStr, Option<SmolStr>, bool, SettingsAction)> =
            Vec::with_capacity(proxy_names.len() + 2);
        opts.push((
            tr.text("settings_ui.proxies.no_proxy"),
            None,
            cfg.network.default_route == ProxyRoute::Direct,
            SettingsAction::Network(NetworkAction::SetDefaultRoute(ProxyRoute::Direct)),
        ));
        opts.push((
            tr.text("settings_ui.proxies.system_proxy"),
            None,
            cfg.network.default_route == ProxyRoute::System,
            SettingsAction::Network(NetworkAction::SetDefaultRoute(ProxyRoute::System)),
        ));
        for name in &proxy_names {
            let route = ProxyRoute::Named { name: name.clone() };
            let meta = cfg
                .network
                .proxies
                .get(name)
                .map(|p| format_host_port(p.host.as_str(), p.port));
            opts.push((
                name.clone(),
                meta,
                cfg.network.default_route == route,
                SettingsAction::Network(NetworkAction::SetDefaultRoute(route)),
            ));
        }
        mount_dropdown_list(ui, default_card, &opts, actions);
    }

    let market_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.proxies.market_participants_section")),
        None,
    );
    for (idx, group) in MARKET_ROUTE_GROUPS.iter().copied().enumerate() {
        if idx > 0 {
            Separator::horizontal().mount(ui, market_card);
        }
        mount_route_group_row(
            ui,
            market_card,
            RouteGroupRowSpec {
                cfg,
                proxy_names: &proxy_names,
                state,
                group,
            },
            tr,
            actions,
        );
    }

    let kytrix_card = mount_section_card(
        ui,
        parent,
        Some(tr.text("settings_ui.proxies.kytrix_section")),
        None,
    );
    for (idx, group) in KYTRIX_ROUTE_GROUPS.iter().copied().enumerate() {
        if idx > 0 {
            Separator::horizontal().mount(ui, kytrix_card);
        }
        mount_route_group_row(
            ui,
            kytrix_card,
            RouteGroupRowSpec {
                cfg,
                proxy_names: &proxy_names,
                state,
                group,
            },
            tr,
            actions,
        );
    }
}

struct RouteGroupRowSpec<'a> {
    cfg: &'a AppConfig,
    proxy_names: &'a [SmolStr],
    state: &'a NetworkState,
    group: RouteGroupId,
}

fn mount_route_group_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: RouteGroupRowSpec<'_>,
    tr: &i18n::Translate,
    actions: &ActionQueue,
) {
    let RouteGroupRowSpec {
        cfg,
        proxy_names,
        state,
        group,
    } = spec;
    let slot = mount_setting_row(
        ui,
        parent,
        tr.text(group.title_key()),
        Some(tr.text(group.desc_key())),
    );
    let current = resolve_group_route(cfg, group);
    let current_label = match &current {
        GroupRouteDisplay::Inherit => tr.text("settings_ui.proxies.inherit"),
        GroupRouteDisplay::Uniform(route) => route_label(route, tr),
        GroupRouteDisplay::Mixed => tr.text("settings_ui.proxies.mixed"),
    };
    let target = RouteDropdownTarget::Group(group);
    let is_open = state.open_dropdown == Some(target);
    mount_dropdown_trigger(
        ui,
        slot,
        DropdownTriggerSpec {
            label: current_label,
            width: px(196.0),
            open: is_open,
            disabled: false,
            on_toggle: SettingsAction::Network(NetworkAction::ToggleRouteDropdown(target)),
        },
        actions,
    );

    if is_open {
        let mut opts: Vec<(SmolStr, Option<SmolStr>, bool, SettingsAction)> =
            Vec::with_capacity(proxy_names.len() + 3);
        opts.push((
            tr.text("settings_ui.proxies.inherit"),
            None,
            matches!(current, GroupRouteDisplay::Inherit),
            SettingsAction::Network(NetworkAction::SetGroupRoute(group, None)),
        ));
        opts.push((
            tr.text("settings_ui.proxies.no_proxy"),
            None,
            matches!(current, GroupRouteDisplay::Uniform(ProxyRoute::Direct)),
            SettingsAction::Network(NetworkAction::SetGroupRoute(
                group,
                Some(ProxyRoute::Direct),
            )),
        ));
        opts.push((
            tr.text("settings_ui.proxies.system_proxy"),
            None,
            matches!(current, GroupRouteDisplay::Uniform(ProxyRoute::System)),
            SettingsAction::Network(NetworkAction::SetGroupRoute(
                group,
                Some(ProxyRoute::System),
            )),
        ));
        for name in proxy_names {
            let route = ProxyRoute::Named { name: name.clone() };
            let is_sel = matches!(
                &current,
                GroupRouteDisplay::Uniform(ProxyRoute::Named { name: cur }) if cur == name
            );
            let meta = cfg
                .network
                .proxies
                .get(name)
                .map(|p| format_host_port(p.host.as_str(), p.port));
            opts.push((
                name.clone(),
                meta,
                is_sel,
                SettingsAction::Network(NetworkAction::SetGroupRoute(group, Some(route))),
            ));
        }
        mount_dropdown_list(ui, parent, &opts, actions);
    }
}

pub(super) fn mount_proxy_editor_dialog(
    ui: &mut UiContext<'_>,
    overlay_root: NodeId,
    draft: &ProxyEditorDraft,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let title = if draft.original_name.is_some() {
        tr.text("settings_ui.proxies.edit")
    } else {
        tr.text("settings_ui.proxies.add")
    };
    let (body, footer) =
        mount_submodal_frame(ui, overlay_root, title, px(460.0), !draft.saving, actions);

    if let Some(err) = &draft.error {
        AlertBanner::new(err.clone(), AlertTone::Danger).mount(ui, body);
    }

    mount_labeled_input(
        ui,
        body,
        LabeledInputSpec {
            label: tr.text("settings_ui.proxies.name"),
            field: FocusedField::ProxyName,
            value: draft.name.clone(),
            placeholder: SmolStr::new_static("local-proxy"),
        },
        focus,
        actions,
        |v| SettingsAction::Network(NetworkAction::DraftName(v)),
    );

    let proto_slot = mount_setting_row(ui, body, tr.text("shell.settings.protocol"), None);
    let proto_selected = match draft.protocol {
        ProxyProtocol::Http => 0,
        ProxyProtocol::Socks5 => 1,
    };
    let proto_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("http", tr.text("shell.settings.protocol_http")),
            SegmentedOption::new("socks5", tr.text("shell.settings.protocol_socks5")),
        ],
        proto_selected,
    )
    .size(ControlSize::Sm)
    .mount_with(ui, proto_slot, move |idx| {
        let next = if idx == 0 {
            ProxyProtocol::Http
        } else {
            ProxyProtocol::Socks5
        };
        push_action(
            &proto_actions,
            SettingsAction::Network(NetworkAction::DraftProtocol(next)),
        );
    });

    let addr_row = ui.mount_box(
        body,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    let host_col = ui.mount_box(
        addr_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        host_col,
        tr.text("settings_ui.proxies.address"),
        TextRole::Label,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    mount_text_field(
        ui,
        host_col,
        TextFieldSpec {
            field: FocusedField::ProxyHost,
            value: draft.host.clone(),
            placeholder: SmolStr::new_static("127.0.0.1"),
            leading_icon: None,
            width: None,
            invalid: false,
        },
        focus,
        actions,
        |v| SettingsAction::Network(NetworkAction::DraftHost(v)),
        None,
    );

    let port_col = ui.mount_box(
        addr_row,
        LayoutStyle::default()
            .column()
            .width(px(110.0))
            .flex_shrink(0.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        port_col,
        tr.text("settings_ui.proxies.port"),
        TextRole::Label,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    mount_text_field(
        ui,
        port_col,
        TextFieldSpec {
            field: FocusedField::ProxyPort,
            value: draft.port.clone(),
            placeholder: SmolStr::new_static("7890"),
            leading_icon: None,
            width: None,
            invalid: false,
        },
        focus,
        actions,
        |v| SettingsAction::Network(NetworkAction::DraftPort(v)),
        None,
    );

    let auth_slot = mount_setting_row(ui, body, tr.text("settings_ui.proxies.authorization"), None);
    let auth_actions = actions.clone();
    SegmentedControl::new(
        vec![
            SegmentedOption::new("none", tr.text("settings_ui.proxies.no_authorization")),
            SegmentedOption::new("userpass", tr.text("settings_ui.proxies.username_password")),
        ],
        usize::from(draft.use_auth),
    )
    .size(ControlSize::Sm)
    .mount_with(ui, auth_slot, move |idx| {
        push_action(
            &auth_actions,
            SettingsAction::Network(NetworkAction::DraftUseAuth(idx == 1)),
        );
    });

    if draft.use_auth {
        mount_labeled_input(
            ui,
            body,
            LabeledInputSpec {
                label: tr.text("settings_ui.proxies.username"),
                field: FocusedField::ProxyUsername,
                value: draft.username.clone(),
                placeholder: tr.text("settings_ui.proxies.username"),
            },
            focus,
            actions,
            |v| SettingsAction::Network(NetworkAction::DraftUsername(v)),
        );

        let pw_col = ui.mount_box(
            body,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(4.0)),
            VisualStyle::default(),
        );
        ui.mount_text(
            pw_col,
            tr.text("settings_ui.proxies.password"),
            TextRole::Label,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        mount_secret_field(
            ui,
            pw_col,
            SecretFieldSpec {
                field: FocusedField::ProxyPassword,
                value: draft.password.as_str(),
                revealed: draft.reveal_password,
                placeholder: if draft.loading_password {
                    tr.text("common.loading")
                } else {
                    tr.text("settings_ui.proxies.password")
                },
                invalid: false,
                toggle_reveal: SettingsAction::Network(NetworkAction::DraftTogglePasswordReveal),
            },
            focus,
            actions,
            |v| SettingsAction::Network(NetworkAction::DraftPassword(v)),
        );
    }

    if draft.protocol == ProxyProtocol::Socks5 {
        let dns_slot = mount_setting_row(ui, body, tr.text("settings_ui.proxies.dns_mode"), None);
        let dns_actions = actions.clone();
        SegmentedControl::new(
            vec![
                SegmentedOption::new("local", tr.text("settings_ui.proxies.dns_mode_local")),
                SegmentedOption::new("remote", tr.text("settings_ui.proxies.dns_mode_proxy")),
            ],
            usize::from(draft.resolve_dns_at_remote),
        )
        .size(ControlSize::Sm)
        .mount_with(ui, dns_slot, move |idx| {
            push_action(
                &dns_actions,
                SettingsAction::Network(NetworkAction::DraftRemoteDns(idx == 1)),
            );
        });
    }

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
        .disabled(draft.saving || draft.loading_password)
        .mount_with(ui, footer, move || {
            push_action(
                &save_actions,
                SettingsAction::Network(NetworkAction::SaveProxyDraft),
            );
        });
}

pub(super) fn mount_delete_proxy_dialog(
    ui: &mut UiContext<'_>,
    overlay_root: NodeId,
    name: &SmolStr,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let (body, footer) = mount_submodal_frame(
        ui,
        overlay_root,
        tr.text("settings_ui.proxies.delete_title"),
        px(400.0),
        true,
        actions,
    );

    let msg =
        strip_html_paragraph(tr.format("settings_ui.proxies.delete_message", &[("name", name)]));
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

    let target = name.clone();
    let confirm_actions = actions.clone();
    Button::new(tr.text("settings_ui.ai.delete"))
        .tone(ButtonTone::Danger)
        .size(ControlSize::Sm)
        .mount_with(ui, footer, move || {
            push_action(
                &confirm_actions,
                SettingsAction::Network(NetworkAction::ConfirmDeleteProxy(target.clone())),
            );
        });
}

struct LabeledInputSpec {
    label: SmolStr,
    field: FocusedField,
    value: SmolStr,
    placeholder: SmolStr,
}

fn mount_labeled_input(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    spec: LabeledInputSpec,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
    make_change: impl Fn(SmolStr) -> SettingsAction + 'static,
) {
    let LabeledInputSpec {
        label,
        field,
        value,
        placeholder,
    } = spec;
    let col = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        col,
        label,
        TextRole::Label,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    mount_text_field(
        ui,
        col,
        TextFieldSpec {
            field,
            value,
            placeholder,
            leading_icon: None,
            width: None,
            invalid: false,
        },
        focus,
        actions,
        make_change,
        None,
    );
}
