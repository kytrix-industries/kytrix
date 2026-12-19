use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use config::schema::NetworkSettings;
use data_core::ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind};
use i18n::{locale::Locale, translate::Translate};
use kytrix_client::endpoints::ROUTE_KYTRIX;
use market_model::{
    error::{MarketError, VenueLoadState},
    ports::VenueDirectory,
    venue::{VenueId, VenueMask},
};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{ButtonTone, IconButton, IconButtonStyle},
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};

use crate::{
    app::services::venue_display_name,
    brand::mount_brand_symbol,
    selector::venue_connect::{format_venue_error, resolve_route_label, resolve_venue_route_label},
};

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
pub struct VenueBarSummary {
    pub loaded: bool,
    pub has_active_ws: bool,
    pub worst_ws_state: Option<WsConnectionState>,
    pub max_rtt_ms: Option<u32>,
}

impl VenueBarSummary {
    pub const EMPTY: Self = Self {
        loaded: false,
        has_active_ws: false,
        worst_ws_state: None,
        max_rtt_ms: None,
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

pub fn health_color(tone: HealthTone, theme: &Theme) -> Color {
    let p = theme.palette;
    match tone {
        HealthTone::Idle => p.text_dim,
        HealthTone::Healthy => p.success,
        HealthTone::Warning => p.warning,
        HealthTone::Danger => p.danger,
    }
}

pub fn aggregate_bar_venues(
    venue_states: &[(VenueId, VenueLoadState)],
    market_ws: &[WsConnectionMetrics],
) -> [VenueBarSummary; VenueId::ALL.len()] {
    let mut venues = [VenueBarSummary::EMPTY; VenueId::ALL.len()];
    for (venue, state) in venue_states {
        venues[*venue as usize].loaded = matches!(state, VenueLoadState::Loaded);
    }

    for metric in market_ws {
        if metric.kind == WsMetricKind::ActiveStream
            && let Some(venue) = venue_from_metric_id(metric.id.as_str())
        {
            let entry = &mut venues[venue as usize];
            entry.has_active_ws = true;
            entry.worst_ws_state = Some(match entry.worst_ws_state {
                Some(prev) if ws_state_rank(prev) >= ws_state_rank(metric.state) => prev,
                _ => metric.state,
            });
            if let Some(rtt) = metric.rtt_ms {
                entry.max_rtt_ms = Some(entry.max_rtt_ms.map_or(rtt, |cur| cur.max(rtt)));
            }
        }
    }

    venues
}

pub struct ConnectionCenterInput<'a> {
    pub venue_states: &'a [(VenueId, VenueLoadState)],
    pub market_ws: &'a [WsConnectionMetrics],
    pub kytrix_ws: Option<&'a WsConnectionMetrics>,
    pub venue_directory: &'a dyn VenueDirectory,
    pub network: &'a NetworkSettings,
    pub tr: &'a Translate,
    pub market_ws_gen: u64,
    pub kytrix_ws_gen: u64,
    pub venue_states_gen: u64,
    pub network_gen: u64,
    pub animate_enter: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VenueStatusBadgeKind {
    Unloaded,
    Loading,
    Loaded,
    NeedsCredentials,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VenueActionKind {
    Connect,
    Cancel,
    Loaded,
    ConfigureCredentials,
    Retry,
}

struct EndpointRowNodes {
    id: SmolStr,
    scope_text: SmolStr,
    rtt_node: NodeId,
    last_rtt_ms: Option<u32>,
    last_rtt_color: Color,
}

struct VenueCardNodes {
    card_node: NodeId,
    status_badge: BadgeHandle,
    last_status_kind: VenueStatusBadgeKind,
    actions_slot: NodeId,
    last_action_kind: VenueActionKind,
    error_slot: NodeId,
    error_banner: Option<AlertBannerHandle>,
    last_error_text: Option<SmolStr>,
    endpoints_slot: NodeId,
    endpoint_rows: SmallVec<[EndpointRowNodes; 4]>,
    route_node: NodeId,
    last_route_text: SmolStr,
}

struct KytrixCardNodes {
    card_node: NodeId,
    status_badge: BadgeHandle,
    last_state: Option<WsConnectionState>,
    endpoints_slot: NodeId,
    endpoint_row: Option<EndpointRowNodes>,
    route_node: NodeId,
    last_route_text: SmolStr,
}

struct ConnectionCenterBody {
    theme: ThemeConfig,
    locale: Locale,
    last_viewport_h: i32,
    last_market_ws_gen: u64,
    last_kytrix_ws_gen: u64,
    last_venue_states_gen: u64,
    last_network_gen: u64,
    last_creds_mask: VenueMask,
    header_count_badge: BadgeHandle,
    last_loaded_count: usize,
    scroll_area: ScrollAreaHandle,
    venue_cards: [VenueCardNodes; VenueId::ALL.len()],
    kytrix_card: KytrixCardNodes,
}

pub struct ConnectionCenter {
    popover_handle: Option<PopoverHandle>,
    popover_gen: Rc<Cell<u64>>,
    body: Option<ConnectionCenterBody>,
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
            body: None,
            last_shell_theme: None,
            last_anchor_placement: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        self.popover_handle.map(|h| h.panel())
    }

    pub fn scroll_viewport_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.scroll_area.viewport())
    }

    pub fn venue_card_nodes(&self) -> Option<[NodeId; VenueId::ALL.len()]> {
        self.body
            .as_ref()
            .map(|b| std::array::from_fn(|i| b.venue_cards[i].card_node))
    }

    pub fn kytrix_card_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.kytrix_card.card_node)
    }

    pub fn dismiss(&mut self, window: &mut Window) -> bool {
        self.body = None;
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
            self.body = None;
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

        let viewport_h = window.viewport().height.0.round() as i32;
        let locale = input.tr.locale();
        let mut creds_mask = VenueMask::EMPTY;
        for &venue in &VenueId::ALL {
            if input.venue_directory.needs_credentials(venue) {
                creds_mask.insert(venue);
            }
        }

        if !shell_missing
            && let Some(body) = &self.body
            && body.theme == theme.config
            && body.locale == locale
            && body.last_viewport_h == viewport_h
            && body.last_market_ws_gen == input.market_ws_gen
            && body.last_kytrix_ws_gen == input.kytrix_ws_gen
            && body.last_venue_states_gen == input.venue_states_gen
            && body.last_network_gen == input.network_gen
            && body.last_creds_mask == creds_mask
        {
            return dirty;
        }

        let need_full_rebuild = self.body.as_ref().is_none_or(|b| {
            b.theme != theme.config
                || b.locale != locale
                || !window.is_alive(b.scroll_area.viewport())
        });
        if need_full_rebuild {
            if let Some(prev) = &self.body
                && prev.locale != locale
            {
                window.set_a11y_label(card, input.tr.text("shell.connection_center.title"));
            }
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.clear_children(card);
            self.body = Some(mount_connection_center_body(
                &mut ctx,
                card,
                viewport_h,
                creds_mask,
                &input,
                &self.actions,
            ));
            return true;
        }

        let body = self.body.as_mut().expect("alive body");

        if body.last_viewport_h != viewport_h {
            let max_body_h = (viewport_h as f32 - 140.0).max(220.0);
            let _ = window.set_layout_style(
                body.scroll_area.outer(),
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .max_size(px(CONNECTION_CENTER_WIDTH), px(max_body_h))
                    .relative()
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                body.scroll_area.viewport(),
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_scroll()
                    .max_size(px(CONNECTION_CENTER_WIDTH), px(max_body_h)),
            );
            body.last_viewport_h = viewport_h;
            dirty = true;
        }

        let venue_states_changed = body.last_venue_states_gen != input.venue_states_gen
            || body.last_creds_mask != creds_mask;
        let market_ws_changed = body.last_market_ws_gen != input.market_ws_gen;

        if venue_states_changed {
            let loaded_count = count_loaded_venues(input.venue_states);
            if loaded_count != body.last_loaded_count {
                let total_count = VenueId::ALL.len();
                body.header_count_badge.set_content(
                    window,
                    format_smolstr!("{loaded_count}/{total_count}"),
                    if loaded_count > 0 {
                        BadgeTone::Success
                    } else {
                        BadgeTone::Neutral
                    },
                    theme,
                );
                body.last_loaded_count = loaded_count;
                dirty = true;
            }

            for (idx, &venue) in VenueId::ALL.iter().enumerate() {
                let state = venue_state_for(input.venue_states, venue);
                let needs_creds = creds_mask.contains(venue);
                let (status_kind, action_kind, error_text) =
                    classify_venue_state(venue, state, needs_creds, input.tr);
                let card_nodes = &mut body.venue_cards[idx];

                if status_kind != card_nodes.last_status_kind {
                    let (label, tone) = venue_badge_spec(status_kind, input.tr);
                    card_nodes
                        .status_badge
                        .set_content(window, label, tone, theme);
                    card_nodes.last_status_kind = status_kind;
                    dirty = true;
                }

                if action_kind != card_nodes.last_action_kind {
                    let mut ctx = UiContext::new(window, Arc::clone(theme));
                    ctx.clear_children(card_nodes.actions_slot);
                    mount_venue_row_actions(
                        &mut ctx,
                        card_nodes.actions_slot,
                        venue,
                        action_kind,
                        input.tr,
                        &self.actions,
                    );
                    card_nodes.last_action_kind = action_kind;
                    dirty = true;
                }

                if error_text != card_nodes.last_error_text {
                    match (&error_text, &mut card_nodes.error_banner) {
                        (Some(detail), Some(banner)) => {
                            banner.set_content(
                                window,
                                AlertTone::Danger,
                                input.tr.text("shell.connection_center.status_failed"),
                                Some(detail.clone()),
                                theme,
                            );
                        }
                        (Some(detail), None) => {
                            let _ = window.set_layout_style(
                                card_nodes.error_slot,
                                LayoutStyle::default().column().width_percent(1.0),
                            );
                            let mut ctx = UiContext::new(window, Arc::clone(theme));
                            let banner = AlertBanner::new(
                                input.tr.text("shell.connection_center.status_failed"),
                                AlertTone::Danger,
                            )
                            .detail(detail.clone())
                            .mount(&mut ctx, card_nodes.error_slot);
                            card_nodes.error_banner = Some(banner);
                        }
                        (None, _) => {
                            window.clear_children(card_nodes.error_slot);
                            let _ = window.set_layout_style(
                                card_nodes.error_slot,
                                LayoutStyle::default().display_none(),
                            );
                            card_nodes.error_banner = None;
                        }
                    }
                    card_nodes.last_error_text = error_text;
                    dirty = true;
                }
            }

            body.last_venue_states_gen = input.venue_states_gen;
            body.last_creds_mask = creds_mask;
        }

        if venue_states_changed || market_ws_changed {
            for (idx, &venue) in VenueId::ALL.iter().enumerate() {
                let is_loaded = matches!(
                    venue_state_for(input.venue_states, venue),
                    VenueLoadState::Loaded
                );
                let desired = collect_venue_endpoints(venue, is_loaded, input.market_ws, input.tr);
                if patch_venue_endpoints(
                    window,
                    theme,
                    &mut body.venue_cards[idx],
                    &desired,
                    input.tr,
                ) {
                    dirty = true;
                }
            }
            body.last_market_ws_gen = input.market_ws_gen;
        }

        if body.last_kytrix_ws_gen != input.kytrix_ws_gen {
            let next_state = input.kytrix_ws.map(|m| m.state);
            if next_state != body.kytrix_card.last_state {
                let (label, tone) = kytrix_badge_spec(next_state, input.tr);
                body.kytrix_card
                    .status_badge
                    .set_content(window, label, tone, theme);
                body.kytrix_card.last_state = next_state;
                dirty = true;
            }
            if patch_kytrix_endpoint(
                window,
                theme,
                &mut body.kytrix_card,
                input.kytrix_ws,
                input.tr,
            ) {
                dirty = true;
            }
            body.last_kytrix_ws_gen = input.kytrix_ws_gen;
        }

        if body.last_network_gen != input.network_gen {
            for (idx, &venue) in VenueId::ALL.iter().enumerate() {
                let route_label = resolve_venue_route_label(venue, input.network, input.tr);
                let route_text = input.tr.format(
                    "shell.connection_center.route_label",
                    &[("route", &route_label)],
                );
                let card_nodes = &mut body.venue_cards[idx];
                if route_text != card_nodes.last_route_text {
                    let _ = window.set_text(card_nodes.route_node, route_text.clone());
                    card_nodes.last_route_text = route_text;
                    dirty = true;
                }
            }
            let kx_route_label = resolve_route_label(ROUTE_KYTRIX, input.network, input.tr);
            let kx_route_text = input.tr.format(
                "shell.connection_center.route_label",
                &[("route", &kx_route_label)],
            );
            if kx_route_text != body.kytrix_card.last_route_text {
                let _ = window.set_text(body.kytrix_card.route_node, kx_route_text.clone());
                body.kytrix_card.last_route_text = kx_route_text;
                dirty = true;
            }
            body.last_network_gen = input.network_gen;
        }

        dirty
    }
}

fn venue_state_for(venue_states: &[(VenueId, VenueLoadState)], venue: VenueId) -> &VenueLoadState {
    venue_states
        .iter()
        .find(|(v, _)| *v == venue)
        .map_or(&VenueLoadState::Unloaded, |(_, s)| s)
}

fn count_loaded_venues(venue_states: &[(VenueId, VenueLoadState)]) -> usize {
    VenueId::ALL
        .iter()
        .filter(|&&v| matches!(venue_state_for(venue_states, v), VenueLoadState::Loaded))
        .count()
}

fn classify_venue_state(
    venue: VenueId,
    state: &VenueLoadState,
    needs_creds: bool,
    tr: &Translate,
) -> (VenueStatusBadgeKind, VenueActionKind, Option<SmolStr>) {
    match state {
        VenueLoadState::Loaded => (VenueStatusBadgeKind::Loaded, VenueActionKind::Loaded, None),
        VenueLoadState::Loading => (VenueStatusBadgeKind::Loading, VenueActionKind::Cancel, None),
        VenueLoadState::Failed(err) => {
            if matches!(err, MarketError::CredentialsRequired(_)) || needs_creds {
                (
                    VenueStatusBadgeKind::NeedsCredentials,
                    VenueActionKind::ConfigureCredentials,
                    None,
                )
            } else {
                (
                    VenueStatusBadgeKind::Failed,
                    VenueActionKind::Retry,
                    Some(format_venue_error(err, venue, tr)),
                )
            }
        }
        VenueLoadState::Unloaded => {
            if needs_creds {
                (
                    VenueStatusBadgeKind::NeedsCredentials,
                    VenueActionKind::ConfigureCredentials,
                    None,
                )
            } else {
                (
                    VenueStatusBadgeKind::Unloaded,
                    VenueActionKind::Connect,
                    None,
                )
            }
        }
    }
}

fn venue_badge_spec(kind: VenueStatusBadgeKind, tr: &Translate) -> (SmolStr, BadgeTone) {
    match kind {
        VenueStatusBadgeKind::Loaded => (
            tr.text("shell.connection_center.status_connected"),
            BadgeTone::Success,
        ),
        VenueStatusBadgeKind::Loading => (
            tr.text("shell.connection_center.status_connecting"),
            BadgeTone::Warning,
        ),
        VenueStatusBadgeKind::NeedsCredentials => (
            tr.text("shell.connection_center.credentials_required"),
            BadgeTone::Warning,
        ),
        VenueStatusBadgeKind::Failed => (
            tr.text("shell.connection_center.status_failed"),
            BadgeTone::Danger,
        ),
        VenueStatusBadgeKind::Unloaded => (
            tr.text("shell.connection_center.status_disconnected"),
            BadgeTone::Neutral,
        ),
    }
}

fn kytrix_badge_spec(state: Option<WsConnectionState>, tr: &Translate) -> (SmolStr, BadgeTone) {
    match state {
        Some(WsConnectionState::Connected) => (
            tr.text("shell.connection_center.status_connected"),
            BadgeTone::Success,
        ),
        Some(WsConnectionState::Connecting) => (
            tr.text("shell.connection_center.status_connecting"),
            BadgeTone::Warning,
        ),
        Some(WsConnectionState::Reconnecting) => {
            (tr.text("shell.ws_status.reconnecting"), BadgeTone::Danger)
        }
        None => (
            tr.text("shell.connection_center.status_disconnected"),
            BadgeTone::Neutral,
        ),
    }
}

fn format_endpoint_rtt(rtt_ms: Option<u32>, tr: &Translate) -> SmolStr {
    match rtt_ms {
        Some(ms) => tr.format("shell.connection_center.rtt_ms", &[("ms", &ms)]),
        None => tr.text("shell.connection_center.rtt_pending"),
    }
}

fn collect_venue_endpoints<'a>(
    venue: VenueId,
    is_loaded: bool,
    market_ws: &'a [WsConnectionMetrics],
    tr: &Translate,
) -> SmallVec<[(&'a WsConnectionMetrics, SmolStr); 4]> {
    let mut out = SmallVec::new();
    if !is_loaded {
        return out;
    }
    for metric in market_ws {
        if venue_from_metric_id(metric.id.as_str()) == Some(venue)
            && metric.kind == WsMetricKind::ActiveStream
        {
            let scope_label = if metric.scope.is_empty() {
                metric.label.clone()
            } else {
                metric.scope.clone()
            };
            out.push((metric, scope_label));
        }
    }
    if out.is_empty()
        && let Some(probe) = market_ws.iter().find(|m| {
            venue_from_metric_id(m.id.as_str()) == Some(venue) && m.kind == WsMetricKind::IdleProbe
        })
    {
        out.push((probe, tr.text("shell.connection_center.probe_scope")));
    }
    out
}

fn patch_endpoint_row_leaf(
    window: &mut Window,
    theme: &Theme,
    row: &mut EndpointRowNodes,
    metric: &WsConnectionMetrics,
    tr: &Translate,
) -> bool {
    let mut mutated = false;
    let ws_color = health_color(ws_health_tone(metric.state, metric.rtt_ms), theme);
    if metric.rtt_ms != row.last_rtt_ms {
        let rtt_text = format_endpoint_rtt(metric.rtt_ms, tr);
        let _ = window.set_text(row.rtt_node, rtt_text);
        row.last_rtt_ms = metric.rtt_ms;
        mutated = true;
    }
    if ws_color != row.last_rtt_color {
        window.set_text_color(row.rtt_node, ws_color);
        row.last_rtt_color = ws_color;
        mutated = true;
    }
    mutated
}

fn patch_venue_endpoints(
    window: &mut Window,
    theme: &Arc<Theme>,
    card: &mut VenueCardNodes,
    desired: &[(&WsConnectionMetrics, SmolStr)],
    tr: &Translate,
) -> bool {
    if desired.is_empty() {
        if card.endpoint_rows.is_empty() {
            return false;
        }
        window.clear_children(card.endpoints_slot);
        let _ = window.set_layout_style(card.endpoints_slot, LayoutStyle::default().display_none());
        card.endpoint_rows.clear();
        return true;
    }

    let same_structure = desired.len() == card.endpoint_rows.len()
        && desired
            .iter()
            .zip(card.endpoint_rows.iter())
            .all(|((m, scope), row)| row.id == m.id && row.scope_text == *scope);

    if same_structure {
        let mut mutated = false;
        for ((metric, _), row) in desired.iter().zip(card.endpoint_rows.iter_mut()) {
            if patch_endpoint_row_leaf(window, theme, row, metric, tr) {
                mutated = true;
            }
        }
        return mutated;
    }

    let was_hidden = card.endpoint_rows.is_empty();
    window.clear_children(card.endpoints_slot);
    card.endpoint_rows.clear();
    if was_hidden {
        let _ = window.set_layout_style(
            card.endpoints_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), theme.spacing.xs),
        );
    }
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    for (metric, scope_text) in desired {
        let row = mount_endpoint_row(
            &mut ctx,
            card.endpoints_slot,
            scope_text.clone(),
            metric,
            tr,
        );
        card.endpoint_rows.push(row);
    }
    true
}

fn patch_kytrix_endpoint(
    window: &mut Window,
    theme: &Arc<Theme>,
    card: &mut KytrixCardNodes,
    kytrix_ws: Option<&WsConnectionMetrics>,
    tr: &Translate,
) -> bool {
    let Some(kx) = kytrix_ws else {
        if card.endpoint_row.is_none() {
            return false;
        }
        window.clear_children(card.endpoints_slot);
        let _ = window.set_layout_style(card.endpoints_slot, LayoutStyle::default().display_none());
        card.endpoint_row = None;
        return true;
    };

    let scope_text = if kx.scope.is_empty() {
        kx.label.clone()
    } else {
        kx.scope.clone()
    };

    if let Some(row) = &mut card.endpoint_row
        && row.id == kx.id
        && row.scope_text == scope_text
    {
        return patch_endpoint_row_leaf(window, theme, row, kx, tr);
    }

    let was_hidden = card.endpoint_row.is_none();
    window.clear_children(card.endpoints_slot);
    if was_hidden {
        let _ = window.set_layout_style(
            card.endpoints_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), theme.spacing.xs),
        );
    }
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    let row = mount_endpoint_row(&mut ctx, card.endpoints_slot, scope_text, kx, tr);
    card.endpoint_row = Some(row);
    true
}

fn mount_connection_center_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    viewport_h: i32,
    creds_mask: VenueMask,
    input: &ConnectionCenterInput<'_>,
    actions: &Rc<RefCell<Vec<ConnectionCenterAction>>>,
) -> ConnectionCenterBody {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let tr = input.tr;

    let loaded_count = count_loaded_venues(input.venue_states);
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
    let header_count_badge = Badge::new(format_smolstr!("{loaded_count}/{total_count}"))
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

    let max_body_h = (viewport_h as f32 - 140.0).max(220.0);
    let scroll_area = ScrollArea::new()
        .layout(
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .max_size(px(CONNECTION_CENTER_WIDTH), px(max_body_h)),
        )
        .mount(ctx, card);
    let scroll_vp = scroll_area.viewport();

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

    let venue_cards = std::array::from_fn(|i| {
        let venue = VenueId::ALL[i];
        let state = venue_state_for(input.venue_states, venue);
        let needs_creds = creds_mask.contains(venue);
        mount_venue_card(
            ctx,
            list,
            VenueCardMountSpec {
                venue,
                state,
                needs_creds,
                network: input.network,
                market_ws: input.market_ws,
                tr,
                actions,
            },
        )
    });

    Separator::horizontal().mount(ctx, body);

    ctx.mount_text(
        body,
        tr.text("shell.connection_center.section_system"),
        TextRole::Meta,
        p.text_muted,
        LayoutStyle::default(),
    );

    let kytrix_card = mount_kytrix_cloud_card(ctx, body, input.kytrix_ws, input.network, tr);

    ConnectionCenterBody {
        theme: ctx.theme.config,
        locale: tr.locale(),
        last_viewport_h: viewport_h,
        last_market_ws_gen: input.market_ws_gen,
        last_kytrix_ws_gen: input.kytrix_ws_gen,
        last_venue_states_gen: input.venue_states_gen,
        last_network_gen: input.network_gen,
        last_creds_mask: creds_mask,
        header_count_badge,
        last_loaded_count: loaded_count,
        scroll_area,
        venue_cards,
        kytrix_card,
    }
}

struct VenueCardMountSpec<'a> {
    venue: VenueId,
    state: &'a VenueLoadState,
    needs_creds: bool,
    network: &'a NetworkSettings,
    market_ws: &'a [WsConnectionMetrics],
    tr: &'a Translate,
    actions: &'a Rc<RefCell<Vec<ConnectionCenterAction>>>,
}

fn mount_venue_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: VenueCardMountSpec<'_>,
) -> VenueCardNodes {
    let VenueCardMountSpec {
        venue,
        state,
        needs_creds,
        network,
        market_ws,
        tr,
        actions,
    } = spec;
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let card_node = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(sp.sm))
            .gap(px(0.0), sp.xs),
    );

    let top_row = ctx.mount_box(
        card_node,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_height(ControlSize::Xs.height())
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

    let name_style = theme
        .text_style(TextRole::ControlLabel, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        left,
        venue_display_name(venue, tr),
        name_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );

    let (status_kind, action_kind, error_text) =
        classify_venue_state(venue, state, needs_creds, tr);
    let (badge_label, badge_tone) = venue_badge_spec(status_kind, tr);
    let status_badge = Badge::new(badge_label).tone(badge_tone).mount(ctx, left);

    let actions_slot = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xxs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    mount_venue_row_actions(ctx, actions_slot, venue, action_kind, tr, actions);

    let (error_slot, error_banner) = if let Some(detail) = &error_text {
        let slot = ctx.mount_box(
            card_node,
            LayoutStyle::default().column().width_percent(1.0),
            VisualStyle::default(),
        );
        let banner = AlertBanner::new(
            tr.text("shell.connection_center.status_failed"),
            AlertTone::Danger,
        )
        .detail(detail.clone())
        .mount(ctx, slot);
        (slot, Some(banner))
    } else {
        let slot = ctx.mount_box(
            card_node,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        (slot, None)
    };

    let is_loaded = matches!(state, VenueLoadState::Loaded);
    let desired_endpoints = collect_venue_endpoints(venue, is_loaded, market_ws, tr);
    let endpoints_slot = ctx.mount_box(
        card_node,
        if desired_endpoints.is_empty() {
            LayoutStyle::default().display_none()
        } else {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs)
        },
        VisualStyle::default(),
    );
    let mut endpoint_rows = SmallVec::new();
    for (metric, scope_text) in desired_endpoints {
        endpoint_rows.push(mount_endpoint_row(
            ctx,
            endpoints_slot,
            scope_text,
            metric,
            tr,
        ));
    }

    let route_label = resolve_venue_route_label(venue, network, tr);
    let route_text = tr.format(
        "shell.connection_center.route_label",
        &[("route", &route_label)],
    );
    let route_style = theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    let route_node = ctx.mount_text_styled(
        card_node,
        route_text.clone(),
        route_style,
        LayoutStyle::default().width_percent(1.0),
    );

    VenueCardNodes {
        card_node,
        status_badge,
        last_status_kind: status_kind,
        actions_slot,
        last_action_kind: action_kind,
        error_slot,
        error_banner,
        last_error_text: error_text,
        endpoints_slot,
        endpoint_rows,
        route_node,
        last_route_text: route_text,
    }
}

fn mount_endpoint_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    scope_text: SmolStr,
    metric: &WsConnectionMetrics,
    tr: &Translate,
) -> EndpointRowNodes {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let scope_row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let label_text = tr.format(
        "shell.connection_center.endpoint_label",
        &[("scope", &scope_text)],
    );
    let label_style = theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        scope_row,
        label_text,
        label_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let ws_color = health_color(ws_health_tone(metric.state, metric.rtt_ms), &theme);
    let rtt_text = format_endpoint_rtt(metric.rtt_ms, tr);
    let rtt_style = theme
        .text_style(TextRole::NumericCompact, ws_color)
        .with_wrap(TextWrap::NoWrap);
    let rtt_node = ctx.mount_text_styled(
        scope_row,
        rtt_text,
        rtt_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    EndpointRowNodes {
        id: metric.id.clone(),
        scope_text,
        rtt_node,
        last_rtt_ms: metric.rtt_ms,
        last_rtt_color: ws_color,
    }
}

fn mount_venue_row_actions(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    action_kind: VenueActionKind,
    tr: &Translate,
    actions: &Rc<RefCell<Vec<ConnectionCenterAction>>>,
) {
    match action_kind {
        VenueActionKind::Connect => {
            let q = Rc::clone(actions);
            let label = tr.text("shell.connection_center.connect");
            IconButton::new(IconName::Link, label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .tooltip(label)
                .mount_with(ctx, parent, move || {
                    q.borrow_mut().push(ConnectionCenterAction::Connect(venue));
                });
        }
        VenueActionKind::Cancel => {
            let q = Rc::clone(actions);
            let label = tr.text("shell.connection_center.cancel");
            IconButton::new(IconName::Close, label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .tooltip(label)
                .mount_with(ctx, parent, move || {
                    q.borrow_mut()
                        .push(ConnectionCenterAction::CancelLoad(venue));
                });
        }
        VenueActionKind::Loaded => {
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
            let disc_label = tr.text("shell.connection_center.disconnect");
            IconButton::new(IconName::LinkBreak, disc_label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .tone(ButtonTone::Danger)
                .tooltip(disc_label)
                .mount_with(ctx, parent, move || {
                    q_disc
                        .borrow_mut()
                        .push(ConnectionCenterAction::Disconnect(venue));
                });
        }
        VenueActionKind::ConfigureCredentials => {
            let q = Rc::clone(actions);
            let label = tr.text("shell.connection_center.configure_credentials");
            IconButton::new(IconName::PencilSimpleLine, label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .tooltip(label)
                .mount_with(ctx, parent, move || {
                    q.borrow_mut()
                        .push(ConnectionCenterAction::ConfigureCredentials(venue));
                });
        }
        VenueActionKind::Retry => {
            let q = Rc::clone(actions);
            let label = tr.text("shell.connection_center.retry");
            IconButton::new(IconName::ArrowClockwise, label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .icon_color(ctx.theme.palette.danger)
                .tooltip(label)
                .mount_with(ctx, parent, move || {
                    q.borrow_mut().push(ConnectionCenterAction::Connect(venue));
                });
        }
    }
}

fn mount_kytrix_cloud_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    kytrix_ws: Option<&WsConnectionMetrics>,
    network: &NetworkSettings,
    tr: &Translate,
) -> KytrixCardNodes {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;

    let card_node = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(sp.sm))
            .gap(px(0.0), sp.xs),
    );

    let top_row = ctx.mount_box(
        card_node,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .min_height(ControlSize::Xs.height())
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

    mount_brand_symbol(ctx, left, IconSize::Sm.px());

    let title_style = theme
        .text_style(TextRole::ControlLabel, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        left,
        tr.text("shell.connection_center.kytrix_cloud"),
        title_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );

    let state = kytrix_ws.map(|m| m.state);
    let (badge_label, badge_tone) = kytrix_badge_spec(state, tr);
    let status_badge = Badge::new(badge_label).tone(badge_tone).mount(ctx, left);

    let endpoints_slot = ctx.mount_box(
        card_node,
        if kytrix_ws.is_some() {
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs)
        } else {
            LayoutStyle::default().display_none()
        },
        VisualStyle::default(),
    );
    let endpoint_row = kytrix_ws.map(|kx| {
        let scope_text = if kx.scope.is_empty() {
            kx.label.clone()
        } else {
            kx.scope.clone()
        };
        mount_endpoint_row(ctx, endpoints_slot, scope_text, kx, tr)
    });

    let route_label = resolve_route_label(ROUTE_KYTRIX, network, tr);
    let route_text = tr.format(
        "shell.connection_center.route_label",
        &[("route", &route_label)],
    );
    let route_style = theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    let route_node = ctx.mount_text_styled(
        card_node,
        route_text.clone(),
        route_style,
        LayoutStyle::default().width_percent(1.0),
    );

    KytrixCardNodes {
        card_node,
        status_badge,
        last_state: state,
        endpoints_slot,
        endpoint_row,
        route_node,
        last_route_text: route_text,
    }
}
