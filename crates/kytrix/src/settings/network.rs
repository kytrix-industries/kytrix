use std::{
    net::Ipv6Addr,
    rc::Rc,
    sync::{Arc, mpsc::Sender},
};

use config::{
    schema::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute},
    secret::SecretKey,
};
use i18n::locale::Locale;
use kytrix_client::endpoints::ROUTE_X_MEDIA;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
        forms::{FormField, SectionCard, SettingRow},
        input::SecretInput,
        overlay::{ConfirmDialog, ModalHandle, ModalPreset, ModalShell},
        select::{Combobox, Select, SelectOption},
        toggle::{RadioGroup, RadioOption, Switch},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};
use zeroize::Zeroizing;

use super::modal::{
    ActionQueue, AsyncResult, FocusRegistry, FocusedField, SettingsAction, SettingsContext,
    SettingsEvent, SubModal, TextFieldSpec, mount_text_field, push_action, strip_html_paragraph,
};
use crate::{
    app::services::{
        ROUTE_BINANCE, ROUTE_GROUP_KYTRIX_CLOUD, ROUTE_GROUP_LONGBRIDGE, ROUTE_HYPERLIQUID,
        ROUTE_MODEL_DOWNLOAD, ROUTE_OKX, ROUTE_POLYMARKET,
    },
    updater::controller::ROUTE_UPDATER,
};

const RESERVED_PROXY_NAMES: [&str; 4] = ["@direct", "@system", "@inherit", "@mixed"];
const COMBOBOX_THRESHOLD: usize = 12;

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
    DraftRemoteDns(bool),
    SaveProxyDraft,
    RequestDeleteProxy(SmolStr),
    ConfirmDeleteProxy(SmolStr),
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
            resolve_dns_at_remote: cfg.resolve_dns_at_remote,
            loading_password: cfg.has_password,
            saving: false,
            error: None,
        }
    }
}

pub fn normalize_proxy_host(raw: &str) -> Option<SmolStr> {
    let normalized = transport::proxy::parse::normalize_host(raw).ok()?;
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

pub(super) fn apply_action(
    action: NetworkAction,
    sub_modal: &mut Option<SubModal>,
    ctx: &SettingsContext<'_>,
    async_tx: &Sender<AsyncResult>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    match action {
        NetworkAction::OpenAddProxy => {
            *sub_modal = Some(SubModal::ProxyEditor(ProxyEditorDraft::new_empty()));
            Ok(())
        }
        NetworkAction::OpenEditProxy(name) => {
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
                    let has_password_to_store = password_to_store.is_some();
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
                    let prev_network = config.current().network.clone();
                    let updated = config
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
                    if has_password_to_store && updated.network == prev_network {
                        config.bump_network_secrets();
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
        NetworkAction::SetDefaultRoute(route) => {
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
    let sp = ui.theme.spacing;
    let card = SectionCard::new()
        .title(tr.text("settings_ui.proxies.server_management"))
        .mount(ui, parent);

    if cfg.network.proxies.is_empty() {
        let empty = EmptyState::new(tr.text("settings_ui.proxies.empty"))
            .icon(Some(IconName::Globe))
            .mount(ui, card);
        let add_actions = actions.clone();
        Button::new(tr.text("settings_ui.proxies.add"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Plus)
            .mount_with(ui, empty, move || {
                push_action(
                    &add_actions,
                    SettingsAction::Network(NetworkAction::OpenAddProxy),
                );
            });
        return;
    }

    Separator::horizontal().mount(ui, card);

    let header = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.xxs))
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.name"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(108.0)).flex_shrink(0.0),
    );
    ui.mount_text(
        header,
        tr.text("shell.settings.protocol"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.address"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().flex_grow(1.0),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.authorization"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(90.0)).flex_shrink(0.0),
    );
    ui.mount_text(
        header,
        tr.text("settings_ui.proxies.dns_mode"),
        TextRole::Meta,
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
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        ui.mount_text(
            row,
            name.clone(),
            TextRole::ControlLabel,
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
                .gap(sp.xs, px(0.0)),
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

    Separator::horizontal().mount(ui, card);
    let footer = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_end(),
        VisualStyle::default(),
    );
    let add_actions = actions.clone();
    Button::new(tr.text("settings_ui.proxies.add"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Sm)
        .leading_icon(IconName::Plus)
        .mount_with(ui, footer, move || {
            push_action(
                &add_actions,
                SettingsAction::Network(NetworkAction::OpenAddProxy),
            );
        });
}

pub(super) fn mount_proxy_routes(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let proxy_names: Vec<SmolStr> = cfg.network.proxies.keys().cloned().collect();

    let default_card = SectionCard::new()
        .title(tr.text("settings_ui.proxies.default_proxy"))
        .mount(ui, parent);
    let (_, default_slot) =
        SettingRow::new(tr.text("settings_ui.proxies.default_proxy")).mount(ui, default_card);

    let mut default_options = Vec::with_capacity(proxy_names.len() + 2);
    let mut default_routes = Vec::with_capacity(proxy_names.len() + 2);
    default_options.push(SelectOption::new(
        "direct",
        tr.text("settings_ui.proxies.no_proxy"),
    ));
    default_routes.push(ProxyRoute::Direct);
    default_options.push(SelectOption::new(
        "system",
        tr.text("settings_ui.proxies.system_proxy"),
    ));
    default_routes.push(ProxyRoute::System);
    for name in &proxy_names {
        let mut opt = SelectOption::new(name.clone(), name.clone());
        if let Some(p) = cfg.network.proxies.get(name) {
            opt = opt.meta(format_host_port(p.host.as_str(), p.port));
        }
        default_options.push(opt);
        default_routes.push(ProxyRoute::Named { name: name.clone() });
    }
    let default_selected = default_routes
        .iter()
        .position(|r| *r == cfg.network.default_route);
    let default_actions = actions.clone();
    if default_options.len() >= COMBOBOX_THRESHOLD {
        Combobox::new(default_options, default_selected)
            .size(ControlSize::Sm)
            .width(px(210.0))
            .popup_min_width(px(250.0))
            .mount_with(ui, default_slot, move |idx| {
                if let Some(route) = default_routes.get(idx).cloned() {
                    push_action(
                        &default_actions,
                        SettingsAction::Network(NetworkAction::SetDefaultRoute(route)),
                    );
                }
            });
    } else {
        Select::new(default_options, default_selected)
            .size(ControlSize::Sm)
            .width(px(210.0))
            .popup_min_width(px(250.0))
            .mount_with(ui, default_slot, move |idx| {
                if let Some(route) = default_routes.get(idx).cloned() {
                    push_action(
                        &default_actions,
                        SettingsAction::Network(NetworkAction::SetDefaultRoute(route)),
                    );
                }
            });
    }

    let market_card = SectionCard::new()
        .title(tr.text("settings_ui.proxies.market_participants_section"))
        .mount(ui, parent);
    for (idx, group) in MARKET_ROUTE_GROUPS.iter().copied().enumerate() {
        if idx > 0 {
            Separator::horizontal().mount(ui, market_card);
        }
        mount_route_group_row(ui, market_card, cfg, &proxy_names, group, tr, actions);
    }

    let kytrix_card = SectionCard::new()
        .title(tr.text("settings_ui.proxies.kytrix_section"))
        .mount(ui, parent);
    for (idx, group) in KYTRIX_ROUTE_GROUPS.iter().copied().enumerate() {
        if idx > 0 {
            Separator::horizontal().mount(ui, kytrix_card);
        }
        mount_route_group_row(ui, kytrix_card, cfg, &proxy_names, group, tr, actions);
    }
}

fn mount_route_group_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    proxy_names: &[SmolStr],
    group: RouteGroupId,
    tr: &i18n::translate::Translate,
    actions: &ActionQueue,
) {
    let (_, slot) = SettingRow::new(tr.text(group.title_key()))
        .description(tr.text(group.desc_key()))
        .mount(ui, parent);
    let current = resolve_group_route(cfg, group);

    let mut options = Vec::with_capacity(proxy_names.len() + 3);
    let mut routes: Vec<Option<ProxyRoute>> = Vec::with_capacity(proxy_names.len() + 3);
    options.push(SelectOption::new(
        "inherit",
        tr.text("settings_ui.proxies.inherit"),
    ));
    routes.push(None);
    options.push(SelectOption::new(
        "direct",
        tr.text("settings_ui.proxies.no_proxy"),
    ));
    routes.push(Some(ProxyRoute::Direct));
    options.push(SelectOption::new(
        "system",
        tr.text("settings_ui.proxies.system_proxy"),
    ));
    routes.push(Some(ProxyRoute::System));
    for name in proxy_names {
        let mut opt = SelectOption::new(name.clone(), name.clone());
        if let Some(p) = cfg.network.proxies.get(name) {
            opt = opt.meta(format_host_port(p.host.as_str(), p.port));
        }
        options.push(opt);
        routes.push(Some(ProxyRoute::Named { name: name.clone() }));
    }

    let selected = match &current {
        GroupRouteDisplay::Inherit => Some(0),
        GroupRouteDisplay::Uniform(ProxyRoute::Direct) => Some(1),
        GroupRouteDisplay::Uniform(ProxyRoute::System) => Some(2),
        GroupRouteDisplay::Uniform(ProxyRoute::Named { name }) => proxy_names
            .iter()
            .position(|n| n == name)
            .map(|pos| pos + 3),
        GroupRouteDisplay::Mixed => None,
    };
    let placeholder = tr.text("settings_ui.proxies.mixed");
    let group_actions = actions.clone();
    if options.len() >= COMBOBOX_THRESHOLD {
        Combobox::new(options, selected)
            .placeholder(placeholder)
            .size(ControlSize::Sm)
            .width(px(210.0))
            .popup_min_width(px(250.0))
            .mount_with(ui, slot, move |idx| {
                if let Some(route_opt) = routes.get(idx).cloned() {
                    push_action(
                        &group_actions,
                        SettingsAction::Network(NetworkAction::SetGroupRoute(group, route_opt)),
                    );
                }
            });
    } else {
        Select::new(options, selected)
            .placeholder(placeholder)
            .size(ControlSize::Sm)
            .width(px(210.0))
            .popup_min_width(px(250.0))
            .mount_with(ui, slot, move |idx| {
                if let Some(route_opt) = routes.get(idx).cloned() {
                    push_action(
                        &group_actions,
                        SettingsAction::Network(NetworkAction::SetGroupRoute(group, route_opt)),
                    );
                }
            });
    }
}

pub(super) fn mount_proxy_editor_dialog(
    ui: &mut UiContext<'_>,
    draft: &ProxyEditorDraft,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let title = if draft.original_name.is_some() {
        tr.text("settings_ui.proxies.edit")
    } else {
        tr.text("settings_ui.proxies.add")
    };
    let dismiss_actions = actions.clone();
    let handle = ModalShell::new(title)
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
    let footer = handle.footer().expect("proxy editor footer");
    mount_proxy_editor_contents(ui, handle.body(), footer, draft, ctx, focus, actions);
    handle
}

pub(super) fn mount_proxy_editor_contents(
    ui: &mut UiContext<'_>,
    body: NodeId,
    footer: NodeId,
    draft: &ProxyEditorDraft,
    ctx: &SettingsContext<'_>,
    focus: &mut FocusRegistry,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;

    if let Some(err) = &draft.error {
        AlertBanner::new(err.clone(), AlertTone::Danger).mount(ui, body);
    }

    let name_field = FormField::new(tr.text("settings_ui.proxies.name"))
        .required(true)
        .mount(ui, body);
    mount_text_field(
        ui,
        name_field.slot(),
        TextFieldSpec {
            field: FocusedField::ProxyName,
            value: draft.name.clone(),
            placeholder: SmolStr::new_static("local-proxy"),
            leading_icon: None,
            width: None,
            invalid: false,
        },
        focus,
        actions,
        |v| SettingsAction::Network(NetworkAction::DraftName(v)),
        None,
    );

    let (_, proto_slot) = SettingRow::new(tr.text("shell.settings.protocol")).mount(ui, body);
    let proto_selected = match draft.protocol {
        ProxyProtocol::Http => 0,
        ProxyProtocol::Socks5 => 1,
    };
    let proto_actions = actions.clone();
    RadioGroup::new(
        vec![
            RadioOption::new("http", tr.text("shell.settings.protocol_http")),
            RadioOption::new("socks5", tr.text("shell.settings.protocol_socks5")),
        ],
        Some(proto_selected),
    )
    .size(ControlSize::Sm)
    .horizontal(true)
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
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let host_col = ui.mount_box(
        addr_row,
        LayoutStyle::default().column().flex_grow(1.0),
        VisualStyle::default(),
    );
    let host_field = FormField::new(tr.text("settings_ui.proxies.address"))
        .required(true)
        .mount(ui, host_col);
    mount_text_field(
        ui,
        host_field.slot(),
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
            .width(px(120.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let port_field = FormField::new(tr.text("settings_ui.proxies.port"))
        .required(true)
        .mount(ui, port_col);
    mount_text_field(
        ui,
        port_field.slot(),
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

    let (_, auth_slot) = SettingRow::new(tr.text("settings_ui.proxies.authorization"))
        .description(tr.text("settings_ui.proxies.username_password"))
        .mount(ui, body);
    let next_use_auth = !draft.use_auth;
    let auth_actions = actions.clone();
    Switch::new(draft.use_auth)
        .size(ControlSize::Sm)
        .mount_with(ui, auth_slot, move || {
            push_action(
                &auth_actions,
                SettingsAction::Network(NetworkAction::DraftUseAuth(next_use_auth)),
            );
        });

    if draft.use_auth {
        let user_field = FormField::new(tr.text("settings_ui.proxies.username"))
            .required(true)
            .mount(ui, body);
        mount_text_field(
            ui,
            user_field.slot(),
            TextFieldSpec {
                field: FocusedField::ProxyUsername,
                value: draft.username.clone(),
                placeholder: tr.text("settings_ui.proxies.username"),
                leading_icon: None,
                width: None,
                invalid: false,
            },
            focus,
            actions,
            |v| SettingsAction::Network(NetworkAction::DraftUsername(v)),
            None,
        );

        let pw_field = FormField::new(tr.text("settings_ui.proxies.password"))
            .required(true)
            .mount(ui, body);
        let pw_placeholder = if draft.loading_password {
            tr.text("common.loading")
        } else {
            tr.text("settings_ui.proxies.password")
        };
        let pw_change_actions = Rc::clone(actions);
        let pw_submit_actions = Rc::clone(actions);
        let pw_handle = SecretInput::new(draft.password.as_str())
            .placeholder(pw_placeholder)
            .size(ControlSize::Sm)
            .loading(draft.loading_password)
            .focused(focus.is_focused(FocusedField::ProxyPassword))
            .mount_with(
                ui,
                pw_field.slot(),
                move |next| {
                    push_action(
                        &pw_change_actions,
                        SettingsAction::FocusField(FocusedField::ProxyPassword),
                    );
                    push_action(
                        &pw_change_actions,
                        SettingsAction::Network(NetworkAction::DraftPassword(next)),
                    );
                },
                move |_| {
                    push_action(
                        &pw_submit_actions,
                        SettingsAction::Network(NetworkAction::SaveProxyDraft),
                    );
                },
            );
        let pw_text = pw_handle.text_node();
        let pw_focus_actions = Rc::clone(actions);
        ui.window
            .on_event(pw_text, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::FocusIn => {
                        push_action(
                            &pw_focus_actions,
                            SettingsAction::FocusField(FocusedField::ProxyPassword),
                        );
                    }
                    RoutedEvent::FocusOut => {
                        push_action(
                            &pw_focus_actions,
                            SettingsAction::BlurField(FocusedField::ProxyPassword),
                        );
                    }
                    _ => {}
                }
                Propagation::Continue
            });
        let pw_click_actions = Rc::clone(actions);
        ui.window
            .on_event(pw_handle.root(), EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                    push_action(
                        &pw_click_actions,
                        SettingsAction::FocusField(FocusedField::ProxyPassword),
                    );
                }
                Propagation::Continue
            });
        focus.register(FocusedField::ProxyPassword, pw_text);
    }

    if draft.protocol == ProxyProtocol::Socks5 {
        let (_, dns_slot) = SettingRow::new(tr.text("settings_ui.proxies.dns_mode"))
            .description(tr.text("settings_ui.proxies.dns_mode_proxy"))
            .mount(ui, body);
        let next_remote = !draft.resolve_dns_at_remote;
        let dns_actions = actions.clone();
        Switch::new(draft.resolve_dns_at_remote)
            .size(ControlSize::Sm)
            .mount_with(ui, dns_slot, move || {
                push_action(
                    &dns_actions,
                    SettingsAction::Network(NetworkAction::DraftRemoteDns(next_remote)),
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
    name: &SmolStr,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let msg =
        strip_html_paragraph(tr.format("settings_ui.proxies.delete_message", &[("name", name)]));
    let target = name.clone();
    let confirm_actions = actions.clone();
    let dismiss_actions = actions.clone();
    ConfirmDialog::new(tr.text("settings_ui.proxies.delete_title"))
        .description(msg)
        .confirm_label(tr.text("settings_ui.ai.delete"), ButtonTone::Danger)
        .cancel_label(tr.text("common.cancel"))
        .mount_with(
            ui,
            move || {
                push_action(
                    &confirm_actions,
                    SettingsAction::Network(NetworkAction::ConfirmDeleteProxy(target.clone())),
                );
            },
            || {},
            Some(Box::new(move |_, _| {
                push_action(&dismiss_actions, SettingsAction::DismissSubModal);
            })),
        )
}
