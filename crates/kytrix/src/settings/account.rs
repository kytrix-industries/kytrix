use std::sync::{Arc, OnceLock, mpsc::Sender};

use ahash::AHashMap;
use bytes::Bytes;
use config::schema::{AccountMeta, AppConfig, LinkedAccountMeta};
use i18n::translate::Translate;
use kytrix_model::session::{
    AccountIdentity, AuthSessionState, OAuthProvider, PlanCode, PlanFeatures,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::{ChartContent, ChartLayer, PolylineLayer},
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader},
        forms::SectionCard,
        overlay::{ConfirmDialog, ModalHandle, ModalPreset, ModalShell},
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPoint, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId, ResourceManager},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};

use super::modal::{
    ActionQueue, AsyncResult, SettingsAction, SettingsContext, SettingsEvent, SubModal,
    push_action, strip_html_paragraph,
};

const AVATAR_RESOURCE_BASE: u32 = 500_000;

#[derive(Clone, Debug)]
pub enum AccountAction {
    StartSignIn,
    CancelSignIn,
    OpenDashboard,
    RequestSignOut,
    ConfirmSignOut,
}

#[derive(Default)]
pub(super) struct AccountState {
    pub error: Option<SmolStr>,
    pub login_cancelled: bool,
    pub dashboard_loading: bool,
    pub sign_out_pending: bool,
}

pub(super) struct AvatarImageCache {
    resources: ResourceManager,
    svg_seed: Option<SmolStr>,
    svg_id: Option<ResourceId>,
    rasters: AHashMap<u32, (ResourceId, Arc<DecodedImage>)>,
}

impl Default for AvatarImageCache {
    fn default() -> Self {
        Self {
            resources: ResourceManager::new(16 * 1024 * 1024),
            svg_seed: None,
            svg_id: None,
            rasters: AHashMap::with_capacity(4),
        }
    }
}

impl AvatarImageCache {
    pub fn avatar_for(
        &mut self,
        seed: &str,
        stored_svg: Option<&str>,
        size_px: u32,
    ) -> Option<(ResourceId, Arc<DecodedImage>)> {
        let key = SmolStr::new(seed);
        if self.svg_seed.as_ref() != Some(&key) {
            self.rasters.clear();
            let svg = match stored_svg {
                Some(raw) if !raw.trim().is_empty() => raw.to_owned(),
                _ => generate_gaze_avatar_svg(seed),
            };
            self.svg_seed = Some(key);
            self.svg_id = if svg.is_empty() {
                None
            } else {
                self.resources
                    .load_svg_sync(Bytes::from(svg.into_bytes()))
                    .ok()
            };
        }

        if let Some(existing) = self.rasters.get(&size_px) {
            return Some((existing.0, Arc::clone(&existing.1)));
        }

        let svg_id = self.svg_id?;
        let image = self.resources.svg_raster(svg_id, size_px, size_px)?;
        let size_slot = if size_px <= 32 { 0 } else { 1 };
        let gpu_id = ResourceId {
            0: AVATAR_RESOURCE_BASE
                .saturating_add(svg_id.0.saturating_mul(4))
                .saturating_add(size_slot),
        };
        self.rasters.insert(size_px, (gpu_id, Arc::clone(&image)));
        Some((gpu_id, image))
    }
}

pub(crate) fn account_meta_from_identity(identity: &AccountIdentity) -> AccountMeta {
    AccountMeta {
        user_id: identity.user_id.clone(),
        display_name: identity.display_name.clone(),
        plan: SmolStr::new_static(identity.plan.as_str()),
        identities: identity
            .identities
            .iter()
            .map(|id| LinkedAccountMeta {
                provider: SmolStr::new_static(id.provider.as_str()),
                display_handle: id.display_handle.clone(),
            })
            .collect(),
    }
}

pub(super) fn display_name_or_id(identity: &AccountIdentity) -> SmolStr {
    let trimmed = identity.display_name.trim();
    if trimmed.is_empty() {
        identity.user_id.clone()
    } else {
        identity.display_name.clone()
    }
}

pub(super) fn oauth_provider_label(provider: OAuthProvider, tr: &Translate) -> SmolStr {
    let key = match provider {
        OAuthProvider::Google => "shell.settings.oauth_providers.google",
        OAuthProvider::GitHub => "shell.settings.oauth_providers.github",
        OAuthProvider::Microsoft => "shell.settings.oauth_providers.microsoft",
        OAuthProvider::Telegram => "shell.settings.oauth_providers.telegram",
        OAuthProvider::Discord => "shell.settings.oauth_providers.discord",
        OAuthProvider::X => "shell.settings.oauth_providers.x",
    };
    tr.text(key)
}

fn json_escape_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn generate_gaze_avatar_svg(seed: &str) -> String {
    static STYLE: OnceLock<Option<dicebear_core::Style>> = OnceLock::new();
    let style = STYLE
        .get_or_init(|| dicebear_core::Style::from_str(dicebear_styles::GAZE).ok())
        .as_ref();
    let Some(style) = style else {
        return String::new();
    };
    let escaped = json_escape_string(seed);
    let payload = format!("{{\"seed\":{escaped}}}");
    let options = payload.parse().unwrap_or_default();
    dicebear_core::Avatar::new(style, options)
        .map(|avatar| avatar.to_svg().to_owned())
        .unwrap_or_default()
}

pub fn rasterize_svg_rgba(svg: &str, size_px: u32) -> Option<(u32, u32, Vec<u8>)> {
    if size_px == 0 || svg.trim().is_empty() {
        return None;
    }
    let dim = size_px.min(1024);
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let natural = tree.size();
    let nw = natural.width().max(1.0);
    let nh = natural.height().max(1.0);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(dim, dim)?;
    let transform = resvg::tiny_skia::Transform::from_scale(dim as f32 / nw, dim as f32 / nh);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some((dim, dim, pixmap.take()))
}

pub(super) fn plan_badge(plan: PlanCode) -> (SmolStr, BadgeTone) {
    match plan {
        PlanCode::Free => (SmolStr::new_static("Free"), BadgeTone::Neutral),
        PlanCode::Plus => (SmolStr::new_static("Plus"), BadgeTone::Info),
        PlanCode::Pro => (SmolStr::new_static("Pro"), BadgeTone::Accent),
    }
}

fn identity_monogram(identity: &AccountIdentity) -> SmolStr {
    let source = if identity.display_name.trim().is_empty() {
        identity.user_id.as_str()
    } else {
        identity.display_name.trim()
    };
    let chars: String = source.chars().take(2).collect();
    if chars.is_empty() {
        SmolStr::new_static("KX")
    } else {
        SmolStr::new(chars.to_ascii_uppercase())
    }
}

pub(super) fn mount_user_silhouette(ui: &mut UiContext<'_>, parent: NodeId, size: f32) -> NodeId {
    let s = size.max(12.0);
    let color = ui.theme.palette.text_secondary;
    let sw = px((1.4 * (s / 16.0)).clamp(1.1, 2.0));
    let mut content = ChartContent::default();

    let mut head = Vec::with_capacity(14);
    for i in 0..14 {
        let a = (i as f32 / 14.0) * std::f32::consts::TAU;
        head.push(LogicalPoint::new(
            px((0.50 + 0.17 * a.cos()) * s),
            px((0.34 + 0.17 * a.sin()) * s),
        ));
    }
    content.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(head, sw, color).closed(true),
    ));

    let mut shoulders = Vec::with_capacity(11);
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        let angle = std::f32::consts::PI + t * std::f32::consts::PI;
        shoulders.push(LogicalPoint::new(
            px((0.50 + 0.30 * angle.cos()) * s),
            px((0.84 + 0.22 * angle.sin()) * s),
        ));
    }
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        shoulders, sw, color,
    )));

    ui.mount_chart(
        parent,
        content,
        LayoutStyle::default().size(px(s), px(s)).flex_shrink(0.0),
    )
}

pub(super) fn mount_avatar_circle(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    identity: &AccountIdentity,
    cfg: &AppConfig,
    cache: &mut AvatarImageCache,
    size_px: f32,
) -> NodeId {
    let radius = ui.theme.radius.pill;
    let raster_dim = (size_px.round().max(16.0) as u32).saturating_mul(2);
    if let Some((resource_id, image)) =
        cache.avatar_for(identity.user_id.as_str(), cfg.avatar.as_deref(), raster_dim)
    {
        let content = ImageContent::new(resource_id, image).with_fit(ImageFit::Cover);
        return ui.mount_image(
            parent,
            content,
            LayoutStyle::default()
                .size(px(size_px), px(size_px))
                .flex_shrink(0.0),
            radius,
        );
    }

    let badge = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .size(px(size_px), px(size_px))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(ui.theme.palette.accent_soft)
            .with_radius(radius),
    );
    ui.mount_text(
        badge,
        identity_monogram(identity),
        if size_px >= 40.0 {
            TextRole::PanelTitle
        } else {
            TextRole::CompactLabel
        },
        ui.theme.palette.accent,
        LayoutStyle::default(),
    );
    badge
}

pub(super) fn apply_action(
    action: AccountAction,
    state: &mut AccountState,
    sub_modal: &mut Option<SubModal>,
    ctx: &SettingsContext<'_>,
    async_tx: &Sender<AsyncResult>,
    _events: &mut Vec<SettingsEvent>,
) {
    match action {
        AccountAction::StartSignIn => {
            state.error = None;
            state.login_cancelled = false;
            *sub_modal = Some(SubModal::SignInWaiting);
            let auth = Arc::clone(&ctx.services.auth);
            let config = Arc::clone(&ctx.services.config);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                match auth.start_browser_login().await {
                    Ok((started, completion)) => {
                        let _ = tx.send(AsyncResult::LoginFlowStarted {
                            authorize_url: started.authorize_url,
                        });
                        match completion.await {
                            Ok(identity) => {
                                let svg = generate_gaze_avatar_svg(identity.user_id.as_str());
                                let meta = account_meta_from_identity(&identity);
                                let avatar_opt = (!svg.is_empty()).then_some(svg);
                                let _ = config.update(|cfg| {
                                    cfg.account = Some(meta);
                                    cfg.avatar = avatar_opt;
                                    Ok(())
                                });
                                let _ = tx.send(AsyncResult::LoginCompleted(Ok(identity)));
                            }
                            Err(err) => {
                                let _ = tx.send(AsyncResult::LoginCompleted(Err(SmolStr::new(
                                    err.to_string(),
                                ))));
                            }
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::LoginCompleted(Err(SmolStr::new(
                            err.to_string(),
                        ))));
                    }
                }
            });
        }
        AccountAction::CancelSignIn => {
            state.login_cancelled = true;
            ctx.services.auth.cancel_pending_login();
            if matches!(sub_modal, Some(SubModal::SignInWaiting)) {
                *sub_modal = None;
            }
        }
        AccountAction::OpenDashboard => {
            if state.dashboard_loading {
                return;
            }
            state.error = None;
            state.dashboard_loading = true;
            let auth = Arc::clone(&ctx.services.auth);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let outcome = auth
                    .dashboard_handoff_url()
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()));
                let _ = tx.send(AsyncResult::DashboardUrlReady(outcome));
            });
        }
        AccountAction::RequestSignOut => {
            state.error = None;
            *sub_modal = Some(SubModal::SignOutConfirm);
        }
        AccountAction::ConfirmSignOut => {
            if state.sign_out_pending {
                return;
            }
            state.sign_out_pending = true;
            *sub_modal = None;
            let auth = Arc::clone(&ctx.services.auth);
            let config = Arc::clone(&ctx.services.config);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let sign_out_res = auth.sign_out().await;
                let config_res = config.update(|cfg| {
                    cfg.account = None;
                    cfg.avatar = None;
                    Ok(())
                });
                let result = match (sign_out_res, config_res) {
                    (Ok(()), Ok(_)) => Ok(()),
                    (Err(err), _) => Err(SmolStr::new(err.to_string())),
                    (Ok(()), Err(err)) => Err(SmolStr::new(err.to_string())),
                };
                let _ = tx.send(AsyncResult::SignOutCompleted(result));
            });
        }
    }
}

pub(super) fn mount_account(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    state: &AccountState,
    avatar_cache: &mut AvatarImageCache,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    if let Some(err) = &state.error {
        AlertBanner::new(err.clone(), AlertTone::Danger).mount(ui, parent);
    }

    match ctx.auth_state {
        AuthSessionState::SignedIn(identity) => {
            mount_signed_in_panel(
                ui,
                parent,
                SignedInView {
                    identity,
                    cfg,
                    state,
                    ctx,
                },
                avatar_cache,
                actions,
            );
        }
        AuthSessionState::SignedOut
        | AuthSessionState::Invalidated
        | AuthSessionState::RefreshOutcomeUnknown => {
            mount_signed_out_panel(ui, parent, ctx.auth_state, tr, actions);
        }
    }
}

fn mount_signed_out_panel(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    auth_state: &AuthSessionState,
    tr: &i18n::translate::Translate,
    actions: &ActionQueue,
) {
    let sp = ui.theme.spacing;
    match auth_state {
        AuthSessionState::Invalidated => {
            AlertBanner::new(tr.text("error.account.invalid_grant"), AlertTone::Warning)
                .mount(ui, parent);
        }
        AuthSessionState::RefreshOutcomeUnknown => {
            AlertBanner::new(tr.text("error.account.refresh_unknown"), AlertTone::Warning)
                .mount(ui, parent);
        }
        _ => {}
    }

    let card = SectionCard::new().mount(ui, parent);
    let content = ui.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.md))
            .align_center()
            .gap(px(0.0), sp.md),
        VisualStyle::default(),
    );

    let icon_ring = ui.mount_box(
        content,
        LayoutStyle::default()
            .row()
            .size(px(48.0), px(48.0))
            .align_center()
            .justify_center(),
        VisualStyle::default()
            .with_background(ui.theme.palette.control)
            .with_radius(ui.theme.radius.pill),
    );
    mount_user_silhouette(ui, icon_ring, 24.0);

    ui.mount_text(
        content,
        tr.text("shell.settings.account_card_signed_out"),
        TextRole::SectionTitle,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    ui.mount_text(
        content,
        tr.text("shell.settings.account_card_signed_out_sub"),
        TextRole::Body,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );

    let sign_in_actions = actions.clone();
    Button::new(tr.text("shell.settings.sign_in_browser"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Md)
        .leading_icon(IconName::ExternalLink)
        .mount_with(ui, content, move || {
            push_action(
                &sign_in_actions,
                SettingsAction::Account(AccountAction::StartSignIn),
            );
        });
}

struct SignedInView<'a> {
    identity: &'a AccountIdentity,
    cfg: &'a AppConfig,
    state: &'a AccountState,
    ctx: &'a SettingsContext<'a>,
}

fn mount_signed_in_panel(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    view: SignedInView<'_>,
    avatar_cache: &mut AvatarImageCache,
    actions: &ActionQueue,
) {
    let SignedInView {
        identity,
        cfg,
        state,
        ctx,
    } = view;
    let entitlements = ctx.entitlements;
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let profile_card = SectionCard::new().mount(ui, parent);
    let top_row = ui.mount_box(
        profile_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.lg, px(0.0)),
        VisualStyle::default(),
    );
    mount_avatar_circle(ui, top_row, identity, cfg, avatar_cache, 56.0);

    let info_col = ui.mount_box(
        top_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );
    let title_row = ui.mount_box(
        info_col,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let title_style = ui
        .theme
        .text_style(TextRole::SectionTitle, ui.theme.palette.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ui.mount_text_styled(
        title_row,
        display_name_or_id(identity),
        title_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );

    let effective_plan = entitlements.map_or(identity.plan, |ent| ent.plan);
    let (plan_label, plan_tone) = plan_badge(effective_plan);
    Badge::new(plan_label).tone(plan_tone).mount(ui, title_row);

    if !identity.display_name.trim().is_empty() {
        let id_style = ui
            .theme
            .text_style(TextRole::Meta, ui.theme.palette.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        ui.mount_text_styled(
            info_col,
            identity.user_id.clone(),
            id_style,
            LayoutStyle::default().width_percent(1.0),
        );
    }

    Separator::horizontal().mount(ui, profile_card);

    let linked_col = ui.mount_box(
        profile_card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );
    ui.mount_text(
        linked_col,
        tr.text("shell.settings.linked_accounts"),
        TextRole::Meta,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );
    if identity.identities.is_empty() {
        ui.mount_text(
            linked_col,
            tr.text("shell.settings.no_linked_accounts"),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
    } else {
        let badges_wrap = ui.mount_box(
            linked_col,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, sp.xs),
            VisualStyle::default(),
        );
        for linked in &identity.identities {
            let provider_label = oauth_provider_label(linked.provider, tr);
            let label = match linked.display_handle.as_deref().map(str::trim) {
                Some(handle) if !handle.is_empty() => {
                    format_smolstr!("{provider_label}: {handle}")
                }
                _ => provider_label,
            };
            Badge::new(label)
                .tone(BadgeTone::Neutral)
                .tabular(false)
                .mount(ui, badges_wrap);
        }
    }

    Separator::horizontal().mount(ui, profile_card);

    let btn_row = ui.mount_box(
        profile_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let dash_actions = actions.clone();
    Button::new(tr.text("shell.settings.open_dashboard"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .leading_icon(IconName::ExternalLink)
        .disabled(state.dashboard_loading)
        .mount_with(ui, btn_row, move || {
            push_action(
                &dash_actions,
                SettingsAction::Account(AccountAction::OpenDashboard),
            );
        });

    let sign_out_actions = actions.clone();
    Button::new(tr.text("shell.settings.sign_out"))
        .tone(ButtonTone::Danger)
        .size(ControlSize::Sm)
        .disabled(state.sign_out_pending)
        .mount_with(ui, btn_row, move || {
            push_action(
                &sign_out_actions,
                SettingsAction::Account(AccountAction::RequestSignOut),
            );
        });

    let ent_card = SectionCard::new()
        .title(tr.text("shell.settings.entitlements_title"))
        .mount(ui, parent);

    let Some(ent) = entitlements else {
        ui.mount_text(
            ent_card,
            tr.text("window.account.plan_unavailable"),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        return;
    };

    for (idx, spec) in PLAN_FEATURE_SPECS.iter().enumerate() {
        if idx > 0 {
            Separator::horizontal().mount(ui, ent_card);
        }
        let row = ui.mount_box(
            ent_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.md, px(0.0)),
            VisualStyle::default(),
        );
        let label_col = ui.mount_box(
            row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), sp.xxs),
            VisualStyle::default(),
        );
        ui.mount_text(
            label_col,
            tr.text(spec.name_key),
            TextRole::ControlLabel,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ui.mount_text(
            label_col,
            tr.text(spec.desc_key),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        let (val_label, val_tone) = format_feature_value(&ent.features, spec.field, tr);
        Badge::new(val_label).tone(val_tone).mount(ui, row);
    }
}

#[derive(Clone, Copy)]
enum FeatureField {
    Bool(fn(&PlanFeatures) -> bool),
    Limit(fn(&PlanFeatures) -> u32),
}

struct FeatureSpec {
    name_key: &'static str,
    desc_key: &'static str,
    field: FeatureField,
}

const PLAN_FEATURE_SPECS: [FeatureSpec; 10] = [
    FeatureSpec {
        name_key: "shell.settings.features.news.name",
        desc_key: "shell.settings.features.news.desc",
        field: FeatureField::Bool(|f| f.news),
    },
    FeatureSpec {
        name_key: "shell.settings.features.market_indices.name",
        desc_key: "shell.settings.features.market_indices.desc",
        field: FeatureField::Limit(|f| f.market_indices),
    },
    FeatureSpec {
        name_key: "shell.settings.features.crypto_etf.name",
        desc_key: "shell.settings.features.crypto_etf.desc",
        field: FeatureField::Bool(|f| f.crypto_etf),
    },
    FeatureSpec {
        name_key: "shell.settings.features.economic_calendar.name",
        desc_key: "shell.settings.features.economic_calendar.desc",
        field: FeatureField::Bool(|f| f.economic_calendar),
    },
    FeatureSpec {
        name_key: "shell.settings.features.fear_and_greed.name",
        desc_key: "shell.settings.features.fear_and_greed.desc",
        field: FeatureField::Bool(|f| f.fear_and_greed),
    },
    FeatureSpec {
        name_key: "shell.settings.features.pentagon_pizza_index.name",
        desc_key: "shell.settings.features.pentagon_pizza_index.desc",
        field: FeatureField::Bool(|f| f.pentagon_pizza_index),
    },
    FeatureSpec {
        name_key: "shell.settings.features.shipping_chokepoints.name",
        desc_key: "shell.settings.features.shipping_chokepoints.desc",
        field: FeatureField::Bool(|f| f.shipping_chokepoints),
    },
    FeatureSpec {
        name_key: "shell.settings.features.ethereum_wallet.name",
        desc_key: "shell.settings.features.ethereum_wallet.desc",
        field: FeatureField::Limit(|f| f.ethereum_wallet),
    },
    FeatureSpec {
        name_key: "shell.settings.features.solana_wallet.name",
        desc_key: "shell.settings.features.solana_wallet.desc",
        field: FeatureField::Limit(|f| f.solana_wallet),
    },
    FeatureSpec {
        name_key: "shell.settings.features.x_feed.name",
        desc_key: "shell.settings.features.x_feed.desc",
        field: FeatureField::Limit(|f| f.x_feed),
    },
];

fn format_feature_value(
    features: &PlanFeatures,
    field: FeatureField,
    tr: &Translate,
) -> (SmolStr, BadgeTone) {
    match field {
        FeatureField::Bool(get) => {
            if get(features) {
                (tr.text("common.yes"), BadgeTone::Success)
            } else {
                (tr.text("common.no"), BadgeTone::Neutral)
            }
        }
        FeatureField::Limit(get) => {
            let limit = get(features);
            if limit == 0 {
                (SmolStr::new_static("0"), BadgeTone::Neutral)
            } else {
                (format_smolstr!("{limit}"), BadgeTone::Accent)
            }
        }
    }
}

pub(super) fn mount_sign_in_waiting_dialog(
    ui: &mut UiContext<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let handle = ModalShell::new(tr.text("shell.settings.sign_in_browser"))
        .preset(ModalPreset::Confirm)
        .dismissible(false)
        .show_close_button(false)
        .show_footer(true)
        .mount(ui, None);

    let wait_row = ui.mount_box(
        handle.body(),
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.md, px(0.0)),
        VisualStyle::default(),
    );
    BrandLoader::new(px(24.0)).mount(ui, wait_row);
    ui.mount_text(
        wait_row,
        tr.text("shell.settings.sign_in_waiting"),
        TextRole::Body,
        ui.theme.palette.text_secondary,
        LayoutStyle::default().flex_grow(1.0),
    );

    let footer = handle.footer().expect("sign-in waiting footer");
    let cancel_actions = actions.clone();
    Button::new(tr.text("shell.settings.cancel_sign_in"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .mount_with(ui, footer, move || {
            push_action(
                &cancel_actions,
                SettingsAction::Account(AccountAction::CancelSignIn),
            );
        });

    handle
}

pub(super) fn mount_sign_out_confirm_dialog(
    ui: &mut UiContext<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let msg = strip_html_paragraph(tr.text("window.account.sign_out_confirm"));
    let confirm_actions = actions.clone();
    let dismiss_actions = actions.clone();
    ConfirmDialog::new(tr.text("shell.settings.sign_out"))
        .description(msg)
        .confirm_label(tr.text("shell.settings.sign_out"), ButtonTone::Danger)
        .cancel_label(tr.text("common.cancel"))
        .mount_with(
            ui,
            move || {
                push_action(
                    &confirm_actions,
                    SettingsAction::Account(AccountAction::ConfirmSignOut),
                );
            },
            || {},
            Some(Box::new(move |_, _| {
                push_action(&dismiss_actions, SettingsAction::DismissSubModal);
            })),
        )
}
