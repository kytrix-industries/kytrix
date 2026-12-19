use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::{
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::{MarketError, VenueLoadState},
    ports::VenueDirectory,
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonTone, IconButton, IconButtonStyle},
        feedback::{Badge, BadgeTone},
        navigation::ScrollArea,
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{Separator, StatusBeacon},
    },
    math::{LogicalEdges, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};

use crate::app::services::venue_display_name;

pub const CONNECTION_CENTER_WIDTH: f32 = 356.0;
const STATUSBAR_INSET_X_PX: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionCenterAction {
    Connect(VenueId),
    CancelLoad(VenueId),
    Refresh(VenueId),
    Disconnect(VenueId),
    ConfigureCredentials(VenueId),
    OpenNetworkSettings,
    OpenVenueSettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthTone {
    Idle = 0,
    Healthy = 1,
    Warning = 2,
    Danger = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VenueLoadKind {
    Unloaded,
    Loading,
    Loaded,
    Failed,
}

impl VenueLoadKind {
    pub const fn from_state(state: &VenueLoadState) -> Self {
        match state {
            VenueLoadState::Unloaded => Self::Unloaded,
            VenueLoadState::Loading => Self::Loading,
            VenueLoadState::Loaded => Self::Loaded,
            VenueLoadState::Failed(_) => Self::Failed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VenueBarSummary {
    pub load_kind: VenueLoadKind,
    pub has_active_ws: bool,
    pub worst_ws_state: Option<WsConnectionState>,
    pub max_rtt_ms: Option<u32>,
    pub idle_probe_rtt_ms: Option<u32>,
}

impl VenueBarSummary {
    pub const EMPTY: Self = Self {
        load_kind: VenueLoadKind::Unloaded,
        has_active_ws: false,
        worst_ws_state: None,
        max_rtt_ms: None,
        idle_probe_rtt_ms: None,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KytrixCloudSummary {
    pub present: bool,
    pub state: Option<WsConnectionState>,
    pub rtt_ms: Option<u32>,
}

impl KytrixCloudSummary {
    pub const EMPTY: Self = Self {
        present: false,
        state: None,
        rtt_ms: None,
    };
}

pub fn venue_from_metric_id(id: &str) -> Option<VenueId> {
    if id == "binance" || id.starts_with("binance:") {
        Some(VenueId::Binance)
    } else if id == "okx" || id.starts_with("okx:") {
        Some(VenueId::Okx)
    } else if id == "hyperliquid" || id.starts_with("hyperliquid:") {
        Some(VenueId::Hyperliquid)
    } else if id == "longbridge" || id.starts_with("longbridge:") {
        Some(VenueId::Longbridge)
    } else if id == "polymarket" || id.starts_with("polymarket:") {
        Some(VenueId::Polymarket)
    } else {
        None
    }
}

pub const fn brand_icon_for_venue(venue: VenueId) -> IconName {
    match venue {
        VenueId::Binance => IconName::BrandBinance,
        VenueId::Okx => IconName::BrandOkx,
        VenueId::Hyperliquid => IconName::BrandHyperliquid,
        VenueId::Longbridge => IconName::BrandLongbridge,
        VenueId::Polymarket => IconName::BrandPolymarket,
    }
}

fn ws_state_rank(state: WsConnectionState) -> u8 {
    match state {
        WsConnectionState::Connected => 0,
        WsConnectionState::Connecting => 1,
        WsConnectionState::Reconnecting => 2,
    }
}

pub fn ws_health_tone(state: WsConnectionState, rtt_ms: Option<u32>) -> HealthTone {
    match state {
        WsConnectionState::Reconnecting => HealthTone::Danger,
        WsConnectionState::Connecting => HealthTone::Warning,
        WsConnectionState::Connected => match rtt_ms {
            Some(ms) if ms >= 140 => HealthTone::Danger,
            Some(ms) if ms >= 60 => HealthTone::Warning,
            _ => HealthTone::Healthy,
        },
    }
}

pub fn venue_chip_health(summary: &VenueBarSummary) -> HealthTone {
    match summary.worst_ws_state {
        Some(state) => ws_health_tone(state, summary.max_rtt_ms),
        None => HealthTone::Idle,
    }
}

pub fn total_health_tone(
    venues: &[VenueBarSummary; VenueId::ALL.len()],
    kytrix: &KytrixCloudSummary,
) -> HealthTone {
    let mut worst = HealthTone::Idle;
    for summary in venues {
        let load_tone = match summary.load_kind {
            VenueLoadKind::Unloaded => HealthTone::Idle,
            VenueLoadKind::Loading => HealthTone::Warning,
            VenueLoadKind::Loaded => HealthTone::Healthy,
            VenueLoadKind::Failed => HealthTone::Danger,
        };
        worst = worst.max(load_tone);
        if summary.has_active_ws {
            worst = worst.max(venue_chip_health(summary));
        } else if summary.load_kind == VenueLoadKind::Loaded
            && let Some(ms) = summary.idle_probe_rtt_ms
        {
            worst = worst.max(ws_health_tone(WsConnectionState::Connected, Some(ms)));
        }
    }
    if kytrix.present
        && let Some(state) = kytrix.state
    {
        worst = worst.max(ws_health_tone(state, kytrix.rtt_ms));
    }
    worst
}

pub fn health_color(tone: HealthTone, theme: &Theme) -> (Color, bool) {
    let p = theme.palette;
    match tone {
        HealthTone::Idle => (p.text_dim, false),
        HealthTone::Healthy => (p.success, true),
        HealthTone::Warning => (p.warning, true),
        HealthTone::Danger => (p.danger, true),
    }
}

pub fn aggregate_bar_state(
    venue_states: &[(VenueId, VenueLoadState)],
    market_ws: &[WsConnectionMetrics],
    kytrix_ws: Option<&WsConnectionMetrics>,
) -> ([VenueBarSummary; VenueId::ALL.len()], KytrixCloudSummary) {
    let mut venues = [VenueBarSummary::EMPTY; VenueId::ALL.len()];
    for (venue, state) in venue_states {
        venues[*venue as usize].load_kind = VenueLoadKind::from_state(state);
    }

    let mut fallback_kytrix: Option<&WsConnectionMetrics> = None;
    for metric in market_ws {
        if let Some(venue) = venue_from_metric_id(metric.id.as_str()) {
            let entry = &mut venues[venue as usize];
            match metric.kind {
                WsMetricKind::ActiveStream => {
                    entry.has_active_ws = true;
                    entry.worst_ws_state = Some(match entry.worst_ws_state {
                        Some(prev) if ws_state_rank(prev) >= ws_state_rank(metric.state) => prev,
                        _ => metric.state,
                    });
                    if let Some(rtt) = metric.rtt_ms {
                        entry.max_rtt_ms = Some(entry.max_rtt_ms.map_or(rtt, |cur| cur.max(rtt)));
                    }
                }
                WsMetricKind::IdleProbe => {
                    if let Some(rtt) = metric.rtt_ms {
                        entry.idle_probe_rtt_ms =
                            Some(entry.idle_probe_rtt_ms.map_or(rtt, |cur| cur.max(rtt)));
                    }
                }
            }
        } else if kytrix_ws.is_none()
            && (metric.id.as_str() == "kytrix:ws" || metric.id.as_str() == "kytrix:cloud")
        {
            fallback_kytrix = Some(metric);
        }
    }

    let kytrix = kytrix_ws
        .or(fallback_kytrix)
        .map_or(KytrixCloudSummary::EMPTY, |kx| KytrixCloudSummary {
            present: true,
            state: Some(kx.state),
            rtt_ms: kx.rtt_ms,
        });

    (venues, kytrix)
}

pub struct ConnectionCenterInput<'a> {
    pub venue_states: &'a [(VenueId, VenueLoadState)],
    pub market_ws: &'a [WsConnectionMetrics],
    pub kytrix_ws: Option<&'a WsConnectionMetrics>,
    pub venue_directory: &'a dyn VenueDirectory,
    pub network_routes: &'a (dyn Fn(VenueId) -> SmolStr + Send + Sync),
    pub tr: &'a Translate,
    pub animate_enter: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct ConnectionCenterSignature {
    theme: ThemeConfig,
    locale: Locale,
    viewport_h: i32,
    rows: Vec<(VenueId, VenueLoadState, bool, SmolStr)>,
    market_ws: Vec<WsConnectionMetrics>,
    kytrix_ws: Option<WsConnectionMetrics>,
}

pub struct ConnectionCenter {
    popover_handle: Option<PopoverHandle>,
    popover_gen: Rc<Cell<u64>>,
    last_sig: Option<ConnectionCenterSignature>,
    last_shell_theme: Option<ThemeConfig>,
    last_anchor_placement: Option<(NodeId, LogicalRect)>,
    actions: Rc<RefCell<Vec<ConnectionCenterAction>>>,
}

impl Default for ConnectionCenter {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionCenter {
    pub fn new() -> Self {
        Self {
            popover_handle: None,
            popover_gen: Rc::new(Cell::new(0)),
            last_sig: None,
            last_shell_theme: None,
            last_anchor_placement: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        self.popover_handle.map(|h| h.panel())
    }

    pub fn dismiss(&mut self, window: &mut Window) -> bool {
        self.last_sig = None;
        self.last_shell_theme = None;
        self.last_anchor_placement = None;
        if let Some(handle) = self.popover_handle.take() {
            self.popover_gen
                .set(self.popover_gen.get().wrapping_add(1).max(1));
            handle.dismiss(window);
            true
        } else {
            false
        }
    }

    pub fn drain_actions(&self) -> Vec<ConnectionCenterAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        open: bool,
        anchor: NodeId,
        input: ConnectionCenterInput<'_>,
        on_dismiss: impl FnMut() + 'static,
    ) -> bool {
        if !open {
            return self.dismiss(window);
        }

        let mut dirty = false;
        let shell_missing = self
            .popover_handle
            .is_none_or(|h| !window.is_alive(h.panel()));

        let card = if shell_missing {
            self.last_anchor_placement = None;
            if !window.is_alive(anchor) {
                return false;
            }
            if let Some(prev) = self.popover_handle.take() {
                self.popover_gen
                    .set(self.popover_gen.get().wrapping_add(1).max(1));
                prev.dismiss(window);
            }
            let my_gen = self.popover_gen.get().wrapping_add(1).max(1);
            self.popover_gen.set(my_gen);
            let gen_ref = Rc::clone(&self.popover_gen);
            let mut user_dismiss = on_dismiss;
            let anchor_rect = window.node_screen_rect(anchor);
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let handle = Popover::new()
                .side(PopupSide::Top)
                .align(PopupAlign::End)
                .offset(4.0)
                .margin(STATUSBAR_INSET_X_PX)
                .width(px(CONNECTION_CENTER_WIDTH))
                .padding(LogicalEdges::all(theme.spacing.md))
                .trap_focus(false)
                .animate_enter(input.animate_enter)
                .a11y_label(input.tr.text("shell.connection_center.title"))
                .open_anchored(
                    &mut ctx,
                    anchor,
                    |_, _| {},
                    Some(Box::new(move |_, _| {
                        if gen_ref.get() == my_gen {
                            user_dismiss();
                        }
                    })),
                );
            self.popover_handle = Some(handle);
            self.last_shell_theme = Some(theme.config);
            self.last_anchor_placement = Some((anchor, anchor_rect));
            self.last_sig = None;
            dirty = true;
            handle.panel()
        } else {
            let handle = self.popover_handle.expect("alive popover");
            if window.is_alive(anchor) {
                let anchor_rect = window.node_screen_rect(anchor);
                if self.last_anchor_placement != Some((anchor, anchor_rect)) {
                    window.set_overlay_placement(
                        handle.id(),
                        Some(anchor),
                        Some(PopupPlacement {
                            anchor: anchor_rect,
                            side: PopupSide::Top,
                            align: PopupAlign::End,
                            offset: 4.0,
                            margin: STATUSBAR_INSET_X_PX,
                        }),
                    );
                    self.last_anchor_placement = Some((anchor, anchor_rect));
                }
            }
            if self.last_shell_theme != Some(theme.config) {
                self.last_shell_theme = Some(theme.config);
                dirty = true;
            }
            handle.panel()
        };

        let rows: Vec<(VenueId, VenueLoadState, bool, SmolStr)> = VenueId::ALL
            .iter()
            .map(|&venue| {
                let state = input
                    .venue_states
                    .iter()
                    .find(|(v, _)| *v == venue)
                    .map(|(_, s)| s.clone())
                    .unwrap_or(VenueLoadState::Unloaded);
                let needs_creds = input.venue_directory.needs_credentials(venue);
                let route = (input.network_routes)(venue);
                (venue, state, needs_creds, route)
            })
            .collect();

        let effective_kytrix = resolve_effective_kytrix(input.market_ws, input.kytrix_ws)
            .map(|m| normalize_metric(&m));
        let normalized_market_ws: Vec<WsConnectionMetrics> =
            input.market_ws.iter().map(normalize_metric).collect();
        let viewport_h = window.viewport().height.0.round() as i32;
        let sig = ConnectionCenterSignature {
            theme: theme.config,
            locale: input.tr.locale(),
            viewport_h,
            rows,
            market_ws: normalized_market_ws,
            kytrix_ws: effective_kytrix,
        };
        if self.last_sig.as_ref() != Some(&sig) {
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.clear_children(card);
            mount_connection_center_body(&mut ctx, card, &sig, input.tr, &self.actions);
            self.last_sig = Some(sig);
            dirty = true;
        }

        dirty
    }
}

fn normalize_metric(metric: &WsConnectionMetrics) -> WsConnectionMetrics {
    let mut normalized = metric.clone();
    normalized.updated_at = UnixMillis::ZERO;
    normalized
}

fn resolve_effective_kytrix(
    market_ws: &[WsConnectionMetrics],
    kytrix_ws: Option<&WsConnectionMetrics>,
) -> Option<WsConnectionMetrics> {
    if let Some(kx) = kytrix_ws {
        return Some(kx.clone());
    }
    market_ws
        .iter()
        .find(|m| m.id.as_str() == "kytrix:ws" || m.id.as_str() == "kytrix:cloud")
        .cloned()
}

fn mount_connection_center_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    sig: &ConnectionCenterSignature,
    tr: &Translate,
    actions: &Rc<RefCell<Vec<ConnectionCenterAction>>>,
) {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let loaded_count = sig
        .rows
        .iter()
        .filter(|(_, state, _, _)| matches!(state, VenueLoadState::Loaded))
        .count();
    let total_count = VenueId::ALL.len();

    let header = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let header_left = ctx.mount_box(
        header,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    let title_style = ctx
        .theme
        .text_style(TextRole::SectionTitle, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        header_left,
        tr.text("shell.connection_center.title"),
        title_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );
    Badge::new(format_smolstr!("{loaded_count}/{total_count}"))
        .tone(if loaded_count > 0 {
            BadgeTone::Success
        } else {
            BadgeTone::Neutral
        })
        .mount(ctx, header_left);

    let header_right = ctx.mount_box(
        header,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xxs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let q_net = Rc::clone(actions);
    let net_label = tr.text("shell.connection_center.open_network_settings");
    IconButton::new(IconName::Globe, net_label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .tooltip(net_label)
        .mount_with(ctx, header_right, move || {
            q_net
                .borrow_mut()
                .push(ConnectionCenterAction::OpenNetworkSettings);
        });

    let q_ven = Rc::clone(actions);
    let ven_label = tr.text("shell.connection_center.open_venue_settings");
    IconButton::new(IconName::Settings, ven_label.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .tooltip(ven_label)
        .mount_with(ctx, header_right, move || {
            q_ven
                .borrow_mut()
                .push(ConnectionCenterAction::OpenVenueSettings);
        });

    Separator::horizontal().mount(ctx, card);

    let max_body_h = (sig.viewport_h as f32 - 140.0).max(220.0);
    let scroll_vp = ScrollArea::new()
        .layout(
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .max_size(px(CONNECTION_CENTER_WIDTH), px(max_body_h)),
        )
        .mount(ctx, card)
        .viewport();

    let body = ctx.mount_box(
        scroll_vp,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.sm),
        VisualStyle::default(),
    );

    ctx.mount_text(
        body,
        tr.text("shell.connection_center.section_venues"),
        TextRole::Meta,
        p.text_muted,
        LayoutStyle::default(),
    );

    let list = ctx.mount_box(
        body,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );

    for (venue, state, needs_creds, route_label) in &sig.rows {
        mount_venue_card(
            ctx,
            list,
            VenueCardSpec {
                venue: *venue,
                state,
                needs_creds: *needs_creds,
                route_label,
                market_ws: &sig.market_ws,
                tr,
                actions,
            },
        );
    }

    Separator::horizontal().mount(ctx, body);

    ctx.mount_text(
        body,
        tr.text("shell.connection_center.section_system"),
        TextRole::Meta,
        p.text_muted,
        LayoutStyle::default(),
    );

    mount_kytrix_cloud_card(ctx, body, sig.kytrix_ws.as_ref(), tr);
}

struct VenueCardSpec<'a> {
    venue: VenueId,
    state: &'a VenueLoadState,
    needs_creds: bool,
    route_label: &'a SmolStr,
    market_ws: &'a [WsConnectionMetrics],
    tr: &'a Translate,
    actions: &'a Rc<RefCell<Vec<ConnectionCenterAction>>>,
}

fn mount_venue_card(ctx: &mut UiContext<'_>, parent: NodeId, spec: VenueCardSpec<'_>) {
    let VenueCardSpec {
        venue,
        state,
        needs_creds,
        route_label,
        market_ws,
        tr,
        actions,
    } = spec;
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let card = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.xs))
            .gap(px(0.0), sp.xs),
    );

    let top_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );

    let left = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.sm, px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    Icon::new(brand_icon_for_venue(venue))
        .size(IconSize::Sm.px())
        .color(p.text_primary)
        .mount(ctx, left);

    let text_col = ctx.mount_box(
        left,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xxs),
        VisualStyle::default(),
    );

    let name_style = theme
        .text_style(TextRole::ControlLabel, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        text_col,
        venue_display_name(venue, tr),
        name_style,
        LayoutStyle::default().width_percent(1.0),
    );

    let (beacon_color, beacon_glow, status_text, status_color) =
        venue_status_presentation(venue, state, needs_creds, market_ws, &theme, tr);
    let status_row = ctx.mount_box(
        text_col,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    StatusBeacon::new(beacon_color)
        .diameter(px(7.0))
        .radius(2.3)
        .glow_scale(if beacon_glow { 0.60 } else { 0.0 })
        .mount(ctx, status_row);
    let status_style = theme
        .text_style(TextRole::Meta, status_color)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        status_row,
        status_text,
        status_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let right = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    mount_venue_row_actions(ctx, right, venue, state, needs_creds, tr, actions);

    let active_metrics: Vec<&WsConnectionMetrics> = market_ws
        .iter()
        .filter(|m| {
            venue_from_metric_id(m.id.as_str()) == Some(venue)
                && m.kind == WsMetricKind::ActiveStream
        })
        .collect();
    if !active_metrics.is_empty() {
        for metric in active_metrics {
            let scope_label = if metric.scope.is_empty() {
                metric.label.clone()
            } else {
                metric.scope.clone()
            };
            mount_venue_metric_row(ctx, card, scope_label, metric, tr);
        }
    } else if let Some(probe) = market_ws.iter().find(|m| {
        venue_from_metric_id(m.id.as_str()) == Some(venue) && m.kind == WsMetricKind::IdleProbe
    }) {
        mount_venue_metric_row(
            ctx,
            card,
            tr.text("shell.connection_center.probe_scope"),
            probe,
            tr,
        );
    }

    let route_caption = tr.format(
        "shell.connection_center.route_label",
        &[("route", route_label)],
    );
    let route_style = theme
        .text_style(TextRole::Meta, p.text_dim)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        card,
        route_caption,
        route_style,
        LayoutStyle::default().width_percent(1.0),
    );
}

fn mount_venue_metric_row(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    scope_label: SmolStr,
    metric: &WsConnectionMetrics,
    tr: &Translate,
) {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let scope_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let scope_style = theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        scope_row,
        scope_label,
        scope_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let rtt_box = ctx.mount_box(
        scope_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let tone = ws_health_tone(metric.state, metric.rtt_ms);
    let (ws_color, ws_glow) = health_color(tone, &theme);
    StatusBeacon::new(ws_color)
        .diameter(px(6.0))
        .radius(2.0)
        .glow_scale(if ws_glow { 0.55 } else { 0.0 })
        .mount(ctx, rtt_box);
    let rtt_text = match metric.rtt_ms {
        Some(ms) => tr.format("shell.connection_center.rtt_ms", &[("ms", &ms)]),
        None => tr.text("shell.connection_center.rtt_pending"),
    };
    let rtt_style = theme
        .text_style(TextRole::NumericCompact, ws_color)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        rtt_box,
        rtt_text,
        rtt_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn mount_venue_row_actions(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    state: &VenueLoadState,
    needs_creds: bool,
    tr: &Translate,
    actions: &Rc<RefCell<Vec<ConnectionCenterAction>>>,
) {
    match state {
        VenueLoadState::Unloaded => {
            if needs_creds {
                let q = Rc::clone(actions);
                Button::new(tr.text("shell.connection_center.configure_credentials"))
                    .tone(ButtonTone::Secondary)
                    .size(ControlSize::Xs)
                    .mount_with(ctx, parent, move || {
                        q.borrow_mut()
                            .push(ConnectionCenterAction::ConfigureCredentials(venue));
                    });
            } else {
                let q = Rc::clone(actions);
                Button::new(tr.text("shell.connection_center.connect"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ctx, parent, move || {
                        q.borrow_mut().push(ConnectionCenterAction::Connect(venue));
                    });
            }
        }
        VenueLoadState::Loading => {
            let q = Rc::clone(actions);
            Button::new(tr.text("shell.connection_center.cancel"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, parent, move || {
                    q.borrow_mut()
                        .push(ConnectionCenterAction::CancelLoad(venue));
                });
        }
        VenueLoadState::Loaded => {
            let q_ref = Rc::clone(actions);
            let refresh_label = tr.text("shell.connection_center.refresh");
            IconButton::new(IconName::Refresh, refresh_label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .tooltip(refresh_label)
                .mount_with(ctx, parent, move || {
                    q_ref
                        .borrow_mut()
                        .push(ConnectionCenterAction::Refresh(venue));
                });

            let q_disc = Rc::clone(actions);
            Button::new(tr.text("shell.connection_center.disconnect"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, parent, move || {
                    q_disc
                        .borrow_mut()
                        .push(ConnectionCenterAction::Disconnect(venue));
                });
        }
        VenueLoadState::Failed(err) => {
            if matches!(err, MarketError::CredentialsRequired(_)) || needs_creds {
                let q = Rc::clone(actions);
                Button::new(tr.text("shell.connection_center.configure_credentials"))
                    .tone(ButtonTone::Secondary)
                    .size(ControlSize::Xs)
                    .mount_with(ctx, parent, move || {
                        q.borrow_mut()
                            .push(ConnectionCenterAction::ConfigureCredentials(venue));
                    });
            } else {
                let q = Rc::clone(actions);
                Button::new(tr.text("shell.connection_center.retry"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ctx, parent, move || {
                        q.borrow_mut().push(ConnectionCenterAction::Connect(venue));
                    });
            }
        }
    }
}

fn mount_kytrix_cloud_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    kytrix_ws: Option<&WsConnectionMetrics>,
    tr: &Translate,
) {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let row = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.xs))
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
    );

    let left = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.sm, px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );

    Icon::new(IconName::Cloud)
        .size(IconSize::Sm.px())
        .color(p.text_secondary)
        .mount(ctx, left);

    let text_col = ctx.mount_box(
        left,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xxs),
        VisualStyle::default(),
    );
    let title_style = theme
        .text_style(TextRole::ControlLabel, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        text_col,
        tr.text("shell.connection_center.kytrix_cloud"),
        title_style,
        LayoutStyle::default().width_percent(1.0),
    );

    let (dot_color, glow, state_text) = match kytrix_ws {
        Some(kx) => {
            let tone = ws_health_tone(kx.state, kx.rtt_ms);
            let (col, gl) = health_color(tone, &theme);
            let label = match kx.state {
                WsConnectionState::Connected => tr.text("shell.connection_center.status_connected"),
                WsConnectionState::Connecting => {
                    tr.text("shell.connection_center.status_connecting")
                }
                WsConnectionState::Reconnecting => tr.text("shell.ws_status.reconnecting"),
            };
            (col, gl, label)
        }
        None => (
            p.text_muted,
            false,
            tr.text("shell.connection_center.status_disconnected"),
        ),
    };

    let status_row = ctx.mount_box(
        text_col,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    StatusBeacon::new(dot_color)
        .diameter(px(7.0))
        .radius(2.3)
        .glow_scale(if glow { 0.60 } else { 0.0 })
        .mount(ctx, status_row);
    let state_style = theme
        .text_style(TextRole::Meta, dot_color)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        status_row,
        state_text,
        state_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let rtt_text = match kytrix_ws {
        Some(kx) => match kx.rtt_ms {
            Some(ms) => tr.format("shell.connection_center.rtt_ms", &[("ms", &ms)]),
            None => tr.text("shell.connection_center.rtt_pending"),
        },
        None => SmolStr::new_static("—"),
    };
    let rtt_style = theme
        .text_style(TextRole::NumericCompact, dot_color)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        row,
        rtt_text,
        rtt_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn venue_status_presentation(
    venue: VenueId,
    state: &VenueLoadState,
    needs_creds: bool,
    market_ws: &[WsConnectionMetrics],
    theme: &Theme,
    tr: &Translate,
) -> (Color, bool, SmolStr, Color) {
    let p = theme.palette;
    match state {
        VenueLoadState::Loaded => {
            let mut tone = HealthTone::Healthy;
            let mut has_active = false;
            for metric in market_ws.iter().filter(|m| {
                venue_from_metric_id(m.id.as_str()) == Some(venue)
                    && m.kind == WsMetricKind::ActiveStream
            }) {
                has_active = true;
                tone = tone.max(ws_health_tone(metric.state, metric.rtt_ms));
            }
            if !has_active {
                for metric in market_ws.iter().filter(|m| {
                    venue_from_metric_id(m.id.as_str()) == Some(venue)
                        && m.kind == WsMetricKind::IdleProbe
                }) {
                    if let Some(ms) = metric.rtt_ms {
                        tone = tone.max(ws_health_tone(metric.state, Some(ms)));
                    }
                }
            }
            let (col, glow) = health_color(tone, theme);
            (
                col,
                glow,
                tr.text("shell.connection_center.status_connected"),
                p.success,
            )
        }
        VenueLoadState::Loading => (
            p.warning,
            true,
            tr.text("shell.connection_center.status_connecting"),
            p.warning,
        ),
        VenueLoadState::Failed(err) => {
            if matches!(err, MarketError::CredentialsRequired(_)) || needs_creds {
                (
                    p.warning,
                    false,
                    tr.text("shell.connection_center.credentials_required"),
                    p.warning,
                )
            } else {
                (
                    p.danger,
                    true,
                    tr.text("shell.connection_center.status_failed"),
                    p.danger,
                )
            }
        }
        VenueLoadState::Unloaded => {
            if needs_creds {
                (
                    p.warning,
                    false,
                    tr.text("shell.connection_center.credentials_required"),
                    p.warning,
                )
            } else {
                (
                    p.text_muted,
                    false,
                    tr.text("shell.connection_center.status_disconnected"),
                    p.text_muted,
                )
            }
        }
    }
}
