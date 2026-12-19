use config::schema::{NetworkSettings, ProxyRoute};
use data_core::error::LocalizedError;
use i18n::translate::Translate;
use market_model::{
    error::{MarketError, VenueLoadState},
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
        forms::SectionCard,
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::StatusBeacon,
    },
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::pane::chrome::venue_brand_icon;

use crate::app::services::{
    ROUTE_BINANCE, ROUTE_HYPERLIQUID, ROUTE_LONGBRIDGE, ROUTE_OKX, ROUTE_POLYMARKET,
    venue_display_name,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectorShellRequest {
    ConnectVenue(VenueId),
    CancelVenue(VenueId),
    ConfigureCredentials(VenueId),
    OpenProxySettings,
}

pub const fn venue_route_key(venue: VenueId) -> &'static str {
    match venue {
        VenueId::Binance => ROUTE_BINANCE,
        VenueId::Okx => ROUTE_OKX,
        VenueId::Hyperliquid => ROUTE_HYPERLIQUID,
        VenueId::Longbridge => ROUTE_LONGBRIDGE,
        VenueId::Polymarket => ROUTE_POLYMARKET,
    }
}

pub fn resolve_route_label(route_key: &str, network: &NetworkSettings, tr: &Translate) -> SmolStr {
    match network.route_for(route_key) {
        ProxyRoute::Direct => tr.text("shell.selector.route_direct"),
        ProxyRoute::System => tr.text("shell.selector.route_system"),
        ProxyRoute::Named { name } => name.clone(),
    }
}

pub fn resolve_venue_route_label(
    venue: VenueId,
    network: &NetworkSettings,
    tr: &Translate,
) -> SmolStr {
    resolve_route_label(venue_route_key(venue), network, tr)
}

pub fn venue_status_beacon(
    state: &VenueLoadState,
    needs_credentials: bool,
    theme: &Theme,
) -> (Color, bool) {
    let p = theme.palette;
    match state {
        VenueLoadState::Loaded => (p.success, true),
        VenueLoadState::Loading => (p.warning, true),
        VenueLoadState::Failed(_) => (p.danger, false),
        VenueLoadState::Unloaded if needs_credentials => (p.warning, false),
        VenueLoadState::Unloaded => (p.text_muted, false),
    }
}

pub fn format_venue_error(err: &MarketError, venue: VenueId, tr: &Translate) -> SmolStr {
    match err {
        MarketError::CredentialsRequired(v) => {
            let market = venue_display_name(*v, tr);
            tr.try_format(
                "window.market_participants.credentials_required_message",
                &[("market", &market)],
            )
            .unwrap_or_else(|| format_smolstr!("{err}"))
        }
        MarketError::Network { reason, .. } => tr
            .try_format("error.market.network", &[("cause", reason)])
            .unwrap_or_else(|| reason.clone()),
        MarketError::Protocol { reason } => tr
            .try_format("error.market.protocol", &[("operation", reason)])
            .unwrap_or_else(|| reason.clone()),
        MarketError::InvalidRequest { reason } => tr
            .try_format("error.market.invalid_request", &[("operation", reason)])
            .unwrap_or_else(|| reason.clone()),
        MarketError::Timeout => tr
            .try_text("error.transport.timeout")
            .unwrap_or_else(|| format_smolstr!("{err}")),
        MarketError::ServiceClosed => tr
            .try_text("error.market.service_closed")
            .unwrap_or_else(|| format_smolstr!("{err}")),
        MarketError::VenueNotLoaded(_) => {
            let name = venue_display_name(venue, tr);
            tr.format("shell.selector.disconnected_hint", &[("venue", &name)])
        }
        _ => tr
            .try_text(err.i18n_key())
            .unwrap_or_else(|| format_smolstr!("{err}")),
    }
}

pub fn mount_venue_header_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    state: &VenueLoadState,
    needs_credentials: bool,
    tr: &Translate,
) -> NodeId {
    let palette = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::new(sp.sm, sp.sm, sp.sm, sp.xxs))
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );
    Icon::new(venue_brand_icon(venue))
        .icon_size(IconSize::Xs)
        .color(palette.text_secondary)
        .mount(ctx, row);

    let mut label_style = ctx
        .theme
        .text_style(TextRole::ControlLabel, palette.text_secondary);
    label_style.wrap = TextWrap::NoWrap;
    label_style.overflow = TextOverflow::Ellipsis;
    label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        row,
        venue_display_name(venue, tr),
        label_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let (dot_color, glow) = venue_status_beacon(state, needs_credentials, &ctx.theme);
    StatusBeacon::new(dot_color)
        .diameter(px(8.0))
        .radius(2.5)
        .glow_scale(if glow { 0.65 } else { 0.0 })
        .mount(ctx, row);
    row
}

pub fn mount_left_venue_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    state: &VenueLoadState,
    needs_credentials: bool,
    is_active: bool,
    row_height: f32,
    tr: &Translate,
    on_click: impl FnMut() + 'static,
) -> NodeId {
    let palette = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let row_vis = if is_active {
        VisualStyle::default()
            .with_background(palette.accent_soft)
            .with_radius(ctx.theme.radius.base)
    } else {
        ctx.theme.surface_visual(SurfaceRole::FlatRow)
    };

    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(row_height))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        row_vis,
    );
    ctx.set_cursor(row, Cursor::Pointer);
    ctx.set_focusable(row, FocusPolicy::TabStop);
    wire_click_handler(ctx, row, false, on_click);

    Icon::new(venue_brand_icon(venue))
        .icon_size(IconSize::Xs)
        .color(if is_active {
            palette.accent
        } else {
            palette.text_secondary
        })
        .mount(ctx, row);

    let mut label_style = ctx.theme.text_style(
        TextRole::Body,
        if is_active {
            palette.accent
        } else {
            palette.text_primary
        },
    );
    label_style.wrap = TextWrap::NoWrap;
    label_style.overflow = TextOverflow::Ellipsis;
    label_style.max_lines = Some(1);
    ctx.mount_text_styled(
        row,
        venue_display_name(venue, tr),
        label_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let show_lock = !matches!(state, VenueLoadState::Loaded | VenueLoadState::Loading)
        && (needs_credentials
            || matches!(
                state,
                VenueLoadState::Failed(MarketError::CredentialsRequired(_))
            ));
    if show_lock {
        Icon::new(IconName::Lock)
            .icon_size(IconSize::Xs)
            .color(palette.warning)
            .mount(ctx, row);
    }

    let (dot_color, glow) = venue_status_beacon(state, needs_credentials, &ctx.theme);
    StatusBeacon::new(dot_color)
        .diameter(px(8.0))
        .radius(2.5)
        .glow_scale(if glow { 0.65 } else { 0.0 })
        .mount(ctx, row);

    row
}

pub fn mount_venue_connect_panel(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    state: &VenueLoadState,
    needs_credentials: bool,
    network: &NetworkSettings,
    tr: &Translate,
    on_request: impl Fn(SelectorShellRequest) + Clone + 'static,
) -> NodeId {
    let palette = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let venue_name = venue_display_name(venue, tr);
    let is_creds_issue = !matches!(state, VenueLoadState::Loaded | VenueLoadState::Loading)
        && (needs_credentials
            || matches!(
                state,
                VenueLoadState::Failed(MarketError::CredentialsRequired(_))
            ));

    let wrapper = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .align_center()
            .justify_center()
            .padding(LogicalEdges::all(sp.lg))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let card_wrap = ctx.mount_box(
        wrapper,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .max_size(px(420.0), px(600.0)),
        VisualStyle::default(),
    );

    let card = SectionCard::new()
        .padding(LogicalEdges::all(sp.lg))
        .gap(sp.md)
        .mount(ctx, card_wrap);

    let header = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.md, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    Icon::new(venue_brand_icon(venue))
        .icon_size(IconSize::Lg)
        .color(palette.text_primary)
        .mount(ctx, header);

    let title_col = ctx.mount_box(
        header,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xxs),
        VisualStyle::default(),
    );

    let mut title_style = ctx
        .theme
        .text_style(TextRole::ModalTitle, palette.text_primary);
    title_style.wrap = TextWrap::NoWrap;
    title_style.overflow = TextOverflow::Ellipsis;
    title_style.max_lines = Some(1);
    ctx.mount_text_styled(
        title_col,
        venue_name.clone(),
        title_style,
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );

    let status_row = ctx.mount_box(
        title_col,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let (dot_color, glow) = venue_status_beacon(state, needs_credentials, &ctx.theme);
    StatusBeacon::new(dot_color)
        .diameter(px(8.0))
        .radius(2.5)
        .glow_scale(if glow { 0.65 } else { 0.0 })
        .mount(ctx, status_row);

    let (badge_label, badge_tone) = match state {
        VenueLoadState::Loaded => (
            tr.text("shell.connection_center.status_connected"),
            BadgeTone::Success,
        ),
        VenueLoadState::Loading => (
            tr.text("shell.connection_center.status_connecting"),
            BadgeTone::Warning,
        ),
        _ if is_creds_issue => (
            tr.text("shell.connection_center.credentials_required"),
            BadgeTone::Warning,
        ),
        VenueLoadState::Failed(_) => (
            tr.text("shell.connection_center.status_failed"),
            BadgeTone::Danger,
        ),
        VenueLoadState::Unloaded => (
            tr.text("shell.connection_center.status_disconnected"),
            BadgeTone::Neutral,
        ),
    };
    Badge::new(badge_label)
        .tone(badge_tone)
        .mount(ctx, status_row);

    match state {
        VenueLoadState::Failed(err) if !matches!(err, MarketError::CredentialsRequired(_)) => {
            AlertBanner::new(
                tr.text("shell.connection_center.status_failed"),
                AlertTone::Danger,
            )
            .detail(format_venue_error(err, venue, tr))
            .mount(ctx, card);
        }
        _ if is_creds_issue => {
            ctx.mount_text(
                card,
                tr.format("shell.selector.credentials_hint", &[("venue", &venue_name)]),
                TextRole::Body,
                palette.text_secondary,
                LayoutStyle::default().width_percent(1.0),
            );
        }
        VenueLoadState::Loading => {
            ctx.mount_text(
                card,
                tr.format("shell.selector.connecting_venue", &[("venue", &venue_name)]),
                TextRole::Body,
                palette.text_secondary,
                LayoutStyle::default().width_percent(1.0),
            );
        }
        VenueLoadState::Unloaded | VenueLoadState::Loaded | VenueLoadState::Failed(_) => {
            ctx.mount_text(
                card,
                tr.format(
                    "shell.selector.disconnected_hint",
                    &[("venue", &venue_name)],
                ),
                TextRole::Body,
                palette.text_secondary,
                LayoutStyle::default().width_percent(1.0),
            );
        }
    }

    let route_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    Icon::new(IconName::Globe)
        .icon_size(IconSize::Xs)
        .color(palette.text_muted)
        .mount(ctx, route_row);

    let route_label = resolve_venue_route_label(venue, network, tr);
    let route_text = tr.format("shell.selector.current_route", &[("route", &route_label)]);
    let mut route_style = ctx.theme.text_style(TextRole::Meta, palette.text_muted);
    route_style.wrap = TextWrap::NoWrap;
    route_style.overflow = TextOverflow::Ellipsis;
    route_style.max_lines = Some(1);
    ctx.mount_text_styled(
        route_row,
        route_text,
        route_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let actions_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .align_center()
            .gap(sp.sm, sp.xs),
        VisualStyle::default(),
    );

    match state {
        VenueLoadState::Loading => {
            Button::new(tr.format("shell.selector.connecting_venue", &[("venue", &venue_name)]))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .loading(true)
                .disabled(true)
                .mount(ctx, actions_row);

            let cb_cancel = on_request.clone();
            Button::new(tr.text("shell.connection_center.cancel"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, actions_row, move || {
                    cb_cancel(SelectorShellRequest::CancelVenue(venue));
                });
        }
        _ if is_creds_issue => {
            let cb_creds = on_request.clone();
            Button::new(tr.text("shell.selector.configure_credentials"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .leading_icon(IconName::Lock)
                .mount_with(ctx, actions_row, move || {
                    cb_creds(SelectorShellRequest::ConfigureCredentials(venue));
                });
        }
        VenueLoadState::Failed(_) => {
            let cb_retry = on_request.clone();
            Button::new(tr.text("shell.connection_center.retry"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .leading_icon(IconName::Refresh)
                .mount_with(ctx, actions_row, move || {
                    cb_retry(SelectorShellRequest::ConnectVenue(venue));
                });
        }
        VenueLoadState::Unloaded | VenueLoadState::Loaded => {
            let cb_connect = on_request.clone();
            Button::new(tr.format("shell.selector.connect_venue", &[("venue", &venue_name)]))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .leading_icon(IconName::Plug)
                .mount_with(ctx, actions_row, move || {
                    cb_connect(SelectorShellRequest::ConnectVenue(venue));
                });
        }
    }

    Button::new(tr.text("shell.selector.network_settings"))
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Sm)
        .leading_icon(IconName::Globe)
        .mount_with(ctx, actions_row, move || {
            on_request(SelectorShellRequest::OpenProxySettings);
        });

    wrapper
}
