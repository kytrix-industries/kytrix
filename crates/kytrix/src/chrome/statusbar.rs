use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use config::hub::NetworkSnapshot;
use data_core::ws_metrics::WsConnectionMetrics;
use i18n::{locale::Locale, translate::Translate};
use jiff::Timestamp;
use market_model::{
    error::VenueLoadState,
    ports::VenueDirectory,
    venue::{VenueId, VenueMask},
};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    color::Color,
    controls::{
        feedback::{Badge, BadgeTone},
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupSide},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
        surface::{Separator, StatusBeacon},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{IconSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    chrome::connection_center::{
        ConnectionCenter, ConnectionCenterAction, ConnectionCenterInput, VenueBarSummary,
        aggregate_bar_venues, brand_icon_for_venue, health_color, venue_chip_health,
    },
    market_hours::{
        EquityRegion, GlobalSessionsSnapshot, MarketSessionStatus, RegionSessionSnapshot,
        evaluate_global_sessions, format_countdown,
    },
};

pub const STATUSBAR_HEIGHT: f32 = 24.0;
pub const STATUSBAR_INSET_X_PX: f32 = 4.0;

const SESSIONS_POPOVER_WIDTH: f32 = 328.0;
pub const CHIP_BUDGET_PX: f32 = 58.0;
pub const SUMMARY_AND_DIVIDER_BUDGET_PX: f32 = 64.0;
pub const COMPACT_HYSTERESIS_PX: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePopover {
    None,
    Sessions,
    Connections,
}

#[derive(Clone, PartialEq, Eq)]
struct SessionsBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    open: bool,
    statuses: [MarketSessionStatus; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ConnectionBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    open: bool,
    compact_mode: bool,
    venues: [VenueBarSummary; VenueId::ALL.len()],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RightSlotStructureKey {
    theme: ThemeConfig,
    active_ws_mask: VenueMask,
    compact_mode: bool,
}

struct VenueChipNodes {
    venue: VenueId,
    chip_node: NodeId,
    rtt_node: NodeId,
    last_color: Color,
    last_rtt_ms: Option<u32>,
}

struct RightSlotNodes {
    structure: RightSlotStructureKey,
    chips: SmallVec<[VenueChipNodes; VenueId::ALL.len()]>,
    divider_node: Option<NodeId>,
    summary_group: NodeId,
    summary_icon: NodeId,
    summary_text: NodeId,
    last_loaded_count: usize,
    last_open: bool,
    last_theme: ThemeConfig,
    last_locale: Locale,
}

#[derive(Clone, PartialEq, Eq)]
struct SessionsPopoverSignature {
    theme: ThemeConfig,
    locale: Locale,
    americas: RegionSessionSnapshot,
    europe: RegionSessionSnapshot,
    asia: RegionSessionSnapshot,
}

fn session_statuses(sessions: &GlobalSessionsSnapshot) -> [MarketSessionStatus; 3] {
    [
        sessions.americas.status,
        sessions.europe.status,
        sessions.asia.status,
    ]
}

pub struct StatusBarSources {
    pub runtime: Handle,
    pub dispatcher: Dispatcher,
    pub market_ws_rx: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    pub kytrix_ws_rx: watch::Receiver<Option<WsConnectionMetrics>>,
    pub venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    pub venue_directory: Arc<dyn VenueDirectory>,
    pub network_rx: watch::Receiver<Arc<NetworkSnapshot>>,
    pub clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
}

pub struct StatusBar {
    root: NodeId,
    left_slot: NodeId,
    right_slot: NodeId,
    root_width_px: Rc<Cell<f32>>,
    left_width_px: Rc<Cell<f32>>,
    last_viewport_w: f32,
    compact_mode: bool,
    sessions_popover_handle: Option<PopoverHandle>,
    sessions_popover_gen: Rc<Cell<u64>>,
    sessions_utc_node: Option<NodeId>,
    connection_center: ConnectionCenter,
    last_popover: ActivePopover,
    active_popover: Rc<Cell<ActivePopover>>,
    sessions_popover_flag: Arc<AtomicBool>,
    connections_popover_flag: Arc<AtomicBool>,
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    market_ws_rx: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_rx: watch::Receiver<Option<WsConnectionMetrics>>,
    venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    venue_directory: Arc<dyn VenueDirectory>,
    network_rx: watch::Receiver<Arc<NetworkSnapshot>>,
    telemetry_dirty: Arc<AtomicBool>,
    cached_market_ws: Arc<[WsConnectionMetrics]>,
    cached_kytrix_ws: Option<WsConnectionMetrics>,
    cached_venue_states: Arc<[(VenueId, VenueLoadState)]>,
    cached_network: Arc<NetworkSnapshot>,
    cached_venues: [VenueBarSummary; VenueId::ALL.len()],
    market_ws_gen: u64,
    kytrix_ws_gen: u64,
    venue_states_gen: u64,
    network_gen: u64,
    right_nodes: Option<RightSlotNodes>,
    last_sessions_bar_sig: Option<SessionsBarSignature>,
    last_conn_bar_sig: Option<ConnectionBarSignature>,
    last_sessions_popover_sig: Option<SessionsPopoverSignature>,
    last_utc_clock: Option<SmolStr>,
    cancel: CancellationToken,
}

impl StatusBar {
    pub fn mount(
        window: &mut Window,
        bar_parent: NodeId,
        theme: &Arc<Theme>,
        sources: StatusBarSources,
    ) -> Self {
        let StatusBarSources {
            runtime,
            dispatcher,
            market_ws_rx,
            kytrix_ws_rx,
            venue_states_rx,
            venue_directory,
            network_rx,
            clock,
        } = sources;
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let active_popover = Rc::new(Cell::new(ActivePopover::None));

        let root = ctx.mount_box(
            bar_parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(theme.chrome.status_bar)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(theme.chrome.status_bar)
                .padding(LogicalEdges::xy(px(STATUSBAR_INSET_X_PX), px(0.0)))
                .align_center()
                .justify_between()
                .gap(theme.spacing.sm, px(0.0)),
            VisualStyle::default(),
        );
        let left_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let right_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ctx.set_cursor(right_slot, Cursor::Pointer);
        ctx.set_focusable(right_slot, FocusPolicy::TabStop);
        ctx.set_a11y(
            right_slot,
            accesskit::Role::Button,
            SmolStr::new_static("Connections"),
            None,
        );
        attach_button_motion(&mut ctx, right_slot, Color::TRANSPARENT, None, false);
        let conn_toggle_ref = Rc::clone(&active_popover);
        wire_click_handler(&mut ctx, right_slot, false, move || {
            let next = match conn_toggle_ref.get() {
                ActivePopover::Connections => ActivePopover::None,
                _ => ActivePopover::Connections,
            };
            conn_toggle_ref.set(next);
        });

        let root_width_px = Rc::new(Cell::new(0.0_f32));
        let left_width_px = Rc::new(Cell::new(0.0_f32));
        let rw = Rc::clone(&root_width_px);
        let rw_disp = dispatcher.clone();
        ctx.window.on_layout_change(root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            if (rw.get() - w).abs() > 0.1 {
                rw.set(w);
                rw_disp.wake();
            }
        });
        let lw = Rc::clone(&left_width_px);
        let lw_disp = dispatcher.clone();
        ctx.window.on_layout_change(left_slot, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            if (lw.get() - w).abs() > 0.1 {
                lw.set(w);
                lw_disp.wake();
            }
        });

        let cancel = CancellationToken::new();
        let sessions_popover_flag = Arc::new(AtomicBool::new(false));
        let connections_popover_flag = Arc::new(AtomicBool::new(false));
        let telemetry_dirty = Arc::new(AtomicBool::new(true));

        let sess_cancel = cancel.clone();
        let sess_clock = Arc::clone(&clock);
        let sess_open = Arc::clone(&sessions_popover_flag);
        let sess_disp = dispatcher.clone();
        let init_now = sess_clock();
        let mut last_sec = init_now.as_second();
        let mut last_statuses = session_statuses(&evaluate_global_sessions(init_now));
        runtime.spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    () = sess_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let now = sess_clock();
                        let sec = now.as_second();
                        if sec == last_sec {
                            continue;
                        }
                        last_sec = sec;
                        let statuses = session_statuses(&evaluate_global_sessions(now));
                        if sess_open.load(Ordering::Relaxed) || statuses != last_statuses {
                            last_statuses = statuses;
                            sess_disp.wake();
                        }
                    }
                }
            }
        });

        let ws_cancel = cancel.clone();
        let dirty_flag = Arc::clone(&telemetry_dirty);
        let conn_open = Arc::clone(&connections_popover_flag);
        let mut m_rx = market_ws_rx.clone();
        let mut k_rx = kytrix_ws_rx.clone();
        let mut v_rx = venue_states_rx.clone();
        let mut n_rx = network_rx.clone();
        runtime.spawn(async move {
            let mut market_open = true;
            let mut kytrix_open = true;
            let mut venue_open = true;
            let mut network_open = true;
            while market_open || kytrix_open || venue_open || network_open {
                tokio::select! {
                    () = ws_cancel.cancelled() => break,
                    res = m_rx.changed(), if market_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            dispatcher.wake();
                        } else {
                            market_open = false;
                        }
                    }
                    res = k_rx.changed(), if kytrix_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            if conn_open.load(Ordering::Relaxed) {
                                dispatcher.wake();
                            }
                        } else {
                            kytrix_open = false;
                        }
                    }
                    res = v_rx.changed(), if venue_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            dispatcher.wake();
                        } else {
                            venue_open = false;
                        }
                    }
                    res = n_rx.changed(), if network_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            if conn_open.load(Ordering::Relaxed) {
                                dispatcher.wake();
                            }
                        } else {
                            network_open = false;
                        }
                    }
                }
            }
        });

        let cached_market_ws = market_ws_rx.borrow().clone();
        let cached_kytrix_ws = kytrix_ws_rx.borrow().clone();
        let cached_venue_states = venue_states_rx.borrow().clone();
        let cached_network = network_rx.borrow().clone();
        let cached_venues =
            aggregate_bar_venues(cached_venue_states.as_ref(), cached_market_ws.as_ref());
        let last_viewport_w = window.viewport().width.0;

        Self {
            root,
            left_slot,
            right_slot,
            root_width_px,
            left_width_px,
            last_viewport_w,
            compact_mode: false,
            sessions_popover_handle: None,
            sessions_popover_gen: Rc::new(Cell::new(0)),
            sessions_utc_node: None,
            connection_center: ConnectionCenter::new(),
            last_popover: ActivePopover::None,
            active_popover,
            sessions_popover_flag,
            connections_popover_flag,
            clock,
            market_ws_rx,
            kytrix_ws_rx,
            venue_states_rx,
            venue_directory,
            network_rx,
            telemetry_dirty,
            cached_market_ws,
            cached_kytrix_ws,
            cached_venue_states,
            cached_network,
            cached_venues,
            market_ws_gen: 1,
            kytrix_ws_gen: 1,
            venue_states_gen: 1,
            network_gen: 1,
            right_nodes: None,
            last_sessions_bar_sig: None,
            last_conn_bar_sig: None,
            last_sessions_popover_sig: None,
            last_utc_clock: None,
            cancel,
        }
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) -> bool {
        let _ = self.telemetry_dirty.swap(false, Ordering::AcqRel);
        let first_sync = self.last_conn_bar_sig.is_none();
        let market_changed = self.market_ws_rx.has_changed().unwrap_or(false);
        let kytrix_changed = self.kytrix_ws_rx.has_changed().unwrap_or(false);
        let venue_changed = self.venue_states_rx.has_changed().unwrap_or(false);
        let network_changed = self.network_rx.has_changed().unwrap_or(false);

        if market_changed {
            self.cached_market_ws = self.market_ws_rx.borrow_and_update().clone();
            self.market_ws_gen = self.market_ws_gen.wrapping_add(1).max(1);
        } else if first_sync {
            self.cached_market_ws = self.market_ws_rx.borrow_and_update().clone();
        }
        if kytrix_changed {
            self.cached_kytrix_ws = self.kytrix_ws_rx.borrow_and_update().clone();
            self.kytrix_ws_gen = self.kytrix_ws_gen.wrapping_add(1).max(1);
        } else if first_sync {
            self.cached_kytrix_ws = self.kytrix_ws_rx.borrow_and_update().clone();
        }
        if venue_changed {
            self.cached_venue_states = self.venue_states_rx.borrow_and_update().clone();
            self.venue_states_gen = self.venue_states_gen.wrapping_add(1).max(1);
        } else if first_sync {
            self.cached_venue_states = self.venue_states_rx.borrow_and_update().clone();
        }
        if network_changed || first_sync {
            self.cached_network = self.network_rx.borrow_and_update().clone();
            if network_changed {
                self.network_gen = self.network_gen.wrapping_add(1).max(1);
            }
        }
        if market_changed || venue_changed || first_sync {
            self.cached_venues = aggregate_bar_venues(
                self.cached_venue_states.as_ref(),
                self.cached_market_ws.as_ref(),
            );
        }

        self.update_responsive_tier(window);

        let current_popover = self.active_popover.get();
        self.sessions_popover_flag.store(
            current_popover == ActivePopover::Sessions,
            Ordering::Relaxed,
        );
        self.connections_popover_flag.store(
            current_popover == ActivePopover::Connections,
            Ordering::Relaxed,
        );
        let sessions = evaluate_global_sessions((self.clock)());
        let mut dirty = false;

        let sessions_sig = SessionsBarSignature {
            theme: theme.config,
            locale: tr.locale(),
            open: current_popover == ActivePopover::Sessions,
            statuses: session_statuses(&sessions),
        };
        if self.last_sessions_bar_sig.as_ref() != Some(&sessions_sig) {
            self.last_sessions_bar_sig = Some(sessions_sig);
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.set_visual_style(self.root, VisualStyle::default());
            ctx.clear_children(self.left_slot);
            let sessions_open = current_popover == ActivePopover::Sessions;
            for snap in [&sessions.americas, &sessions.europe, &sessions.asia] {
                mount_session_chip(
                    &mut ctx,
                    self.left_slot,
                    theme,
                    snap,
                    sessions_open,
                    tr,
                    &self.active_popover,
                );
            }
            dirty = true;
        }

        let conn_sig = ConnectionBarSignature {
            theme: theme.config,
            locale: tr.locale(),
            open: current_popover == ActivePopover::Connections,
            compact_mode: self.compact_mode,
            venues: self.cached_venues,
        };
        if self.sync_right_slot(window, theme, tr, &conn_sig) {
            dirty = true;
        }

        if self.sync_popover(window, theme, current_popover, &sessions, tr) {
            dirty = true;
        }
        if dirty {
            window.mark_scene_dirty();
        }
        dirty
    }

    fn update_responsive_tier(&mut self, window: &Window) {
        let viewport_w = window.viewport().width.0;
        let root_w = if (self.last_viewport_w - viewport_w).abs() > 0.1 {
            self.last_viewport_w = viewport_w;
            viewport_w
        } else if self.root_width_px.get() > 0.0 {
            self.root_width_px.get()
        } else {
            viewport_w
        };
        if root_w <= 0.0 {
            return;
        }
        let left_w = self.left_width_px.get();
        let avail_right_w = (root_w - left_w - STATUSBAR_INSET_X_PX * 2.0 - 8.0).max(0.0);
        let active_ws_count = self
            .cached_venues
            .iter()
            .filter(|v| v.has_active_ws)
            .count();
        if active_ws_count == 0 {
            return;
        }
        let expanded_needed_w =
            (active_ws_count as f32) * CHIP_BUDGET_PX + SUMMARY_AND_DIVIDER_BUDGET_PX;
        if !self.compact_mode && avail_right_w < expanded_needed_w {
            self.compact_mode = true;
        } else if self.compact_mode && avail_right_w >= expanded_needed_w + COMPACT_HYSTERESIS_PX {
            self.compact_mode = false;
        }
    }

    fn sync_right_slot(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        sig: &ConnectionBarSignature,
    ) -> bool {
        let nodes_alive = self.right_nodes.as_ref().is_some_and(|n| {
            window.is_alive(n.summary_group)
                && window.is_alive(n.summary_icon)
                && window.is_alive(n.summary_text)
                && n.chips
                    .iter()
                    .all(|c| window.is_alive(c.chip_node) && window.is_alive(c.rtt_node))
        });

        if nodes_alive && self.last_conn_bar_sig == Some(*sig) {
            return false;
        }

        let mut active_ws_mask = VenueMask::EMPTY;
        for &venue in &VenueId::ALL {
            if sig.venues[venue as usize].has_active_ws {
                active_ws_mask.insert(venue);
            }
        }
        let show_expanded_chips = !sig.compact_mode && !active_ws_mask.is_empty();
        let structure = RightSlotStructureKey {
            theme: sig.theme,
            active_ws_mask: if show_expanded_chips {
                active_ws_mask
            } else {
                VenueMask::EMPTY
            },
            compact_mode: sig.compact_mode || active_ws_mask.is_empty(),
        };

        let loaded_count = sig.venues.iter().filter(|v| v.loaded).count();
        let total_count = VenueId::ALL.len();

        let can_patch_in_place = nodes_alive
            && self
                .right_nodes
                .as_ref()
                .is_some_and(|n| n.structure == structure);

        if can_patch_in_place {
            let mut mutated = false;
            let right_slot = self.right_slot;
            let nodes = self.right_nodes.as_mut().expect("alive right slot nodes");

            for chip in &mut nodes.chips {
                let summary = &sig.venues[chip.venue as usize];
                let tone = venue_chip_health(summary);
                let rtt_color = health_color(tone, theme);
                if rtt_color != chip.last_color {
                    window.set_text_color(chip.rtt_node, rtt_color);
                    chip.last_color = rtt_color;
                    mutated = true;
                }
                if summary.max_rtt_ms != chip.last_rtt_ms {
                    let rtt_text = format_chip_rtt(summary.max_rtt_ms);
                    let _ = window.set_text(chip.rtt_node, rtt_text);
                    chip.last_rtt_ms = summary.max_rtt_ms;
                    mutated = true;
                }
            }

            if sig.open != nodes.last_open || theme.config != nodes.last_theme {
                apply_right_slot_button_visual(window, right_slot, theme, sig.open);
                nodes.last_open = sig.open;
                nodes.last_theme = theme.config;
                mutated = true;
            }
            if sig.locale != nodes.last_locale {
                window.set_a11y_label(right_slot, tr.text("shell.connection_center.title"));
                nodes.last_locale = sig.locale;
                mutated = true;
            }
            if loaded_count != nodes.last_loaded_count {
                let was_zero = nodes.last_loaded_count == 0;
                let is_zero = loaded_count == 0;
                let summary_text = format_smolstr!("{loaded_count}/{total_count}");
                let _ = window.set_text(nodes.summary_text, summary_text);
                if was_zero != is_zero {
                    let neutral_color = if is_zero {
                        theme.palette.text_muted
                    } else {
                        theme.palette.text_secondary
                    };
                    Icon::new(IconName::Network)
                        .size(IconSize::Xs.px())
                        .color(neutral_color)
                        .update_node(window, nodes.summary_icon, neutral_color);
                    window.set_text_color(nodes.summary_text, neutral_color);
                }
                nodes.last_loaded_count = loaded_count;
                mutated = true;
            }

            self.last_conn_bar_sig = Some(*sig);
            return mutated;
        }

        apply_right_slot_button_visual(window, self.right_slot, theme, sig.open);
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        ctx.window
            .set_a11y_label(self.right_slot, tr.text("shell.connection_center.title"));
        ctx.clear_children(self.right_slot);

        let mut chips = SmallVec::new();
        let mut divider_node = None;
        if show_expanded_chips {
            for venue in active_ws_mask.iter() {
                let summary = &sig.venues[venue as usize];
                let chip_nodes = mount_venue_ws_chip(&mut ctx, self.right_slot, venue, summary);
                chips.push(chip_nodes);
            }
            let div = ctx.mount_box(
                self.right_slot,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height(px(10.0))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(theme.palette.divider),
            );
            ctx.window.set_pointer_transparent(div, true);
            divider_node = Some(div);
        }

        let summary_group = ctx.mount_box(
            self.right_slot,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(summary_group, true);

        let neutral_color = if loaded_count == 0 {
            theme.palette.text_muted
        } else {
            theme.palette.text_secondary
        };
        let summary_icon = Icon::new(IconName::Network)
            .size(IconSize::Xs.px())
            .color(neutral_color)
            .mount(&mut ctx, summary_group);
        ctx.window.set_pointer_transparent(summary_icon, true);

        let summary_text = format_smolstr!("{loaded_count}/{total_count}");
        let label_style = theme
            .text_style(TextRole::CompactLabel, neutral_color)
            .tabular()
            .with_wrap(TextWrap::NoWrap);
        let summary_text_node = ctx.mount_text_styled(
            summary_group,
            summary_text,
            label_style,
            LayoutStyle::default().flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(summary_text_node, true);

        self.right_nodes = Some(RightSlotNodes {
            structure,
            chips,
            divider_node,
            summary_group,
            summary_icon,
            summary_text: summary_text_node,
            last_loaded_count: loaded_count,
            last_open: sig.open,
            last_theme: theme.config,
            last_locale: sig.locale,
        });
        self.last_conn_bar_sig = Some(*sig);
        true
    }

    pub fn drain_actions(&mut self) -> Vec<ConnectionCenterAction> {
        self.connection_center.drain_actions()
    }

    pub const fn root_node(&self) -> NodeId {
        self.root
    }

    pub const fn left_slot_node(&self) -> NodeId {
        self.left_slot
    }

    pub const fn right_slot_node(&self) -> NodeId {
        self.right_slot
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        match self.active_popover.get() {
            ActivePopover::Sessions => self.sessions_popover_handle.map(|h| h.panel()),
            ActivePopover::Connections => self.connection_center.active_card_node(),
            ActivePopover::None => None,
        }
    }

    pub const fn sessions_utc_node(&self) -> Option<NodeId> {
        self.sessions_utc_node
    }

    pub fn toggle_sessions_popover(&mut self) {
        let next = match self.active_popover.get() {
            ActivePopover::Sessions => ActivePopover::None,
            _ => ActivePopover::Sessions,
        };
        self.active_popover.set(next);
    }

    pub fn toggle_connection_popover(&mut self) {
        let next = match self.active_popover.get() {
            ActivePopover::Connections => ActivePopover::None,
            _ => ActivePopover::Connections,
        };
        self.active_popover.set(next);
    }

    pub fn toggle_ws_popover(&mut self) {
        self.toggle_connection_popover();
    }

    pub fn close_popovers(&mut self) {
        self.active_popover.set(ActivePopover::None);
    }

    pub fn sessions_popover_open(&self) -> bool {
        self.active_popover.get() == ActivePopover::Sessions
    }

    pub fn connection_popover_open(&self) -> bool {
        self.active_popover.get() == ActivePopover::Connections
    }

    pub fn ws_popover_open(&self) -> bool {
        self.connection_popover_open()
    }

    pub fn popover_dirty(&self) -> bool {
        self.active_popover.get() != self.last_popover
    }

    pub const fn is_compact_mode(&self) -> bool {
        self.compact_mode
    }

    pub fn active_ws_venues(&self) -> VenueMask {
        let mut mask = VenueMask::EMPTY;
        for &venue in &VenueId::ALL {
            if self.cached_venues[venue as usize].has_active_ws {
                mask.insert(venue);
            }
        }
        mask
    }

    pub fn loaded_venue_count(&self) -> usize {
        self.cached_venues.iter().filter(|v| v.loaded).count()
    }

    pub fn right_slot_summary_node(&self) -> Option<NodeId> {
        self.right_nodes.as_ref().map(|n| n.summary_group)
    }

    pub fn right_slot_divider_node(&self) -> Option<NodeId> {
        self.right_nodes.as_ref().and_then(|n| n.divider_node)
    }

    pub fn right_slot_chip_nodes(&self) -> Vec<(VenueId, NodeId)> {
        self.right_nodes.as_ref().map_or_else(Vec::new, |n| {
            n.chips.iter().map(|c| (c.venue, c.chip_node)).collect()
        })
    }

    pub fn connection_center_scroll_viewport(&self) -> Option<NodeId> {
        self.connection_center.scroll_viewport_node()
    }

    pub fn connection_center_venue_card_nodes(&self) -> Option<[NodeId; VenueId::ALL.len()]> {
        self.connection_center.venue_card_nodes()
    }

    pub fn connection_center_kytrix_card_node(&self) -> Option<NodeId> {
        self.connection_center.kytrix_card_node()
    }

    fn sync_popover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        popover: ActivePopover,
        sessions: &GlobalSessionsSnapshot,
        tr: &Translate,
    ) -> bool {
        let changed_kind = popover != self.last_popover;
        self.last_popover = popover;

        let mut dirty = false;

        if popover != ActivePopover::Sessions {
            self.last_sessions_popover_sig = None;
            self.last_utc_clock = None;
            self.sessions_utc_node = None;
            if let Some(handle) = self.sessions_popover_handle.take() {
                self.sessions_popover_gen
                    .set(self.sessions_popover_gen.get().wrapping_add(1).max(1));
                handle.dismiss(window);
                dirty = true;
            }
        }

        if popover != ActivePopover::Connections && self.connection_center.dismiss(window) {
            dirty = true;
        }

        match popover {
            ActivePopover::None => dirty,
            ActivePopover::Sessions => {
                if self.sync_sessions_popover(window, theme, changed_kind, sessions, tr) {
                    dirty = true;
                }
                dirty
            }
            ActivePopover::Connections => {
                if changed_kind {
                    self.venue_directory.probe_idle_venues();
                }
                let active_ref = Rc::clone(&self.active_popover);
                let input = ConnectionCenterInput {
                    venue_states: self.cached_venue_states.as_ref(),
                    market_ws: self.cached_market_ws.as_ref(),
                    kytrix_ws: self.cached_kytrix_ws.as_ref(),
                    venue_directory: self.venue_directory.as_ref(),
                    network: &self.cached_network.settings,
                    tr,
                    market_ws_gen: self.market_ws_gen,
                    kytrix_ws_gen: self.kytrix_ws_gen,
                    venue_states_gen: self.venue_states_gen,
                    network_gen: self.network_gen,
                    animate_enter: changed_kind,
                };
                if self.connection_center.sync(
                    window,
                    theme,
                    true,
                    self.right_slot,
                    input,
                    move || {
                        if active_ref.get() == ActivePopover::Connections {
                            active_ref.set(ActivePopover::None);
                        }
                    },
                ) {
                    dirty = true;
                }
                dirty
            }
        }
    }

    fn sync_sessions_popover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        changed_kind: bool,
        sessions: &GlobalSessionsSnapshot,
        tr: &Translate,
    ) -> bool {
        let shell_missing = changed_kind
            || self
                .sessions_popover_handle
                .is_none_or(|h| !window.is_alive(h.panel()));

        let mut dirty = false;
        let card = if shell_missing {
            if let Some(prev) = self.sessions_popover_handle.take() {
                self.sessions_popover_gen
                    .set(self.sessions_popover_gen.get().wrapping_add(1).max(1));
                prev.dismiss(window);
            }
            self.sessions_utc_node = None;
            self.last_sessions_popover_sig = None;
            self.last_utc_clock = None;

            let my_gen = self.sessions_popover_gen.get().wrapping_add(1).max(1);
            self.sessions_popover_gen.set(my_gen);
            let gen_ref = Rc::clone(&self.sessions_popover_gen);
            let active_ref = Rc::clone(&self.active_popover);

            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let handle = Popover::new()
                .side(PopupSide::Top)
                .align(PopupAlign::Start)
                .offset(4.0)
                .margin(STATUSBAR_INSET_X_PX)
                .width(px(SESSIONS_POPOVER_WIDTH))
                .padding(LogicalEdges::all(theme.spacing.md))
                .trap_focus(false)
                .animate_enter(changed_kind)
                .a11y_label(tr.text("shell.market_hours.title"))
                .open_anchored(
                    &mut ctx,
                    self.left_slot,
                    |_, _| {},
                    Some(Box::new(move |_, _| {
                        if gen_ref.get() == my_gen && active_ref.get() == ActivePopover::Sessions {
                            active_ref.set(ActivePopover::None);
                        }
                    })),
                );
            self.sessions_popover_handle = Some(handle);
            dirty = true;
            handle.panel()
        } else {
            self.sessions_popover_handle.expect("alive popover").panel()
        };

        let sig = SessionsPopoverSignature {
            theme: theme.config,
            locale: tr.locale(),
            americas: sessions.americas.clone(),
            europe: sessions.europe.clone(),
            asia: sessions.asia.clone(),
        };
        if self.last_sessions_popover_sig.as_ref() != Some(&sig) {
            self.last_sessions_popover_sig = Some(sig);
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.clear_children(card);
            let utc_node = mount_sessions_popover_body(&mut ctx, card, theme, sessions, tr);
            self.sessions_utc_node = Some(utc_node);
            self.last_utc_clock = Some(sessions.utc_clock.clone());
            dirty = true;
        } else if self.last_utc_clock.as_ref() != Some(&sessions.utc_clock)
            && let Some(utc_node) = self.sessions_utc_node
            && window.is_alive(utc_node)
        {
            window.set_text(utc_node, sessions.utc_clock.clone());
            self.last_utc_clock = Some(sessions.utc_clock.clone());
            dirty = true;
        }

        dirty
    }
}

impl Drop for StatusBar {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn apply_right_slot_button_visual(
    window: &mut Window,
    right_slot: NodeId,
    theme: &Arc<Theme>,
    open: bool,
) {
    let rest_bg = if open {
        theme.palette.accent_soft
    } else {
        Color::TRANSPARENT
    };
    let vis = if open {
        VisualStyle::default()
            .with_background(rest_bg)
            .with_radius(theme.radius.base)
    } else {
        VisualStyle::default().with_radius(theme.radius.base)
    };
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    ctx.set_visual_style(right_slot, vis);
    attach_button_motion(&mut ctx, right_slot, rest_bg, None, false);
}

fn format_chip_rtt(max_rtt_ms: Option<u32>) -> SmolStr {
    match max_rtt_ms {
        Some(ms) => format_smolstr!("{ms}ms"),
        None => SmolStr::new_static("..."),
    }
}

fn mount_venue_ws_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    summary: &VenueBarSummary,
) -> VenueChipNodes {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let chip_node = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(2.0), px(0.0)))
            .align_center()
            .gap(theme.spacing.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(chip_node, true);

    let icon_node = Icon::new(brand_icon_for_venue(venue))
        .size(IconSize::Xs.px())
        .color(p.text_secondary)
        .mount(ctx, chip_node);
    ctx.window.set_pointer_transparent(icon_node, true);

    let tone = venue_chip_health(summary);
    let rtt_color = health_color(tone, &theme);
    let rtt_text = format_chip_rtt(summary.max_rtt_ms);
    let text_style = theme
        .text_style(TextRole::NumericCompact, rtt_color)
        .with_wrap(TextWrap::NoWrap);
    let rtt_node = ctx.mount_text_styled(
        chip_node,
        rtt_text,
        text_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(rtt_node, true);

    VenueChipNodes {
        venue,
        chip_node,
        rtt_node,
        last_color: rtt_color,
        last_rtt_ms: summary.max_rtt_ms,
    }
}

fn mount_session_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    snap: &RegionSessionSnapshot,
    active: bool,
    tr: &Translate,
    popover_state: &Rc<Cell<ActivePopover>>,
) {
    let p = theme.palette;
    let visual = if active {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_radius(theme.radius.base)
    } else {
        VisualStyle::default().with_radius(theme.radius.base)
    };
    let chip = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .gap(theme.spacing.xs, px(0.0))
            .flex_shrink(0.0),
        visual,
    );
    ctx.set_cursor(chip, Cursor::Pointer);
    ctx.set_focusable(chip, FocusPolicy::TabStop);
    let state_ref = Rc::clone(popover_state);
    wire_click_handler(ctx, chip, false, move || {
        let next = match state_ref.get() {
            ActivePopover::Sessions => ActivePopover::None,
            _ => ActivePopover::Sessions,
        };
        state_ref.set(next);
    });

    let (dot_color, glow) = session_dot_color(snap.status, theme);
    mount_status_dot(ctx, chip, dot_color, glow);

    let region_key = match snap.region {
        EquityRegion::Americas => "shell.market_hours.americas",
        EquityRegion::Europe => "shell.market_hours.europe",
        EquityRegion::Asia => "shell.market_hours.asia",
    };
    let region_style = theme
        .text_style(TextRole::CompactLabel, p.text_primary)
        .with_weight(600)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        chip,
        tr.text(region_key),
        region_style,
        LayoutStyle::default().flex_shrink(0.0),
    );

    let status_color = if snap.status == MarketSessionStatus::Closed {
        p.text_muted
    } else {
        dot_color
    };
    let status_style = theme
        .text_style(TextRole::CompactLabel, status_color)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        chip,
        tr.text(snap.status.i18n_key()),
        status_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn mount_sessions_popover_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    theme: &Theme,
    sessions: &GlobalSessionsSnapshot,
    tr: &Translate,
) -> NodeId {
    let p = theme.palette;
    let sp = theme.spacing;
    let header = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    ctx.mount_text(
        header,
        tr.text("shell.market_hours.title"),
        TextRole::SectionTitle,
        p.text_primary,
        LayoutStyle::default(),
    );
    let utc_node = ctx.mount_text(
        header,
        sessions.utc_clock.clone(),
        TextRole::NumericCompact,
        p.text_secondary,
        LayoutStyle::default().flex_shrink(0.0),
    );

    Separator::horizontal().mount(ctx, card);

    let list = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );

    for (title_key, snap) in [
        ("shell.market_hours.nyse_nasdaq", &sessions.americas),
        ("shell.market_hours.lse_xetra", &sessions.europe),
        ("shell.market_hours.tse_hkex_sse", &sessions.asia),
    ] {
        let row = ctx.mount_surface(
            list,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .gap(px(0.0), sp.xs),
        );

        let top = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        let top_left = ctx.mount_box(
            top,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let (dot_color, glow) = session_dot_color(snap.status, theme);
        mount_status_dot(ctx, top_left, dot_color, glow);
        let name_style = theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        ctx.mount_text_styled(
            top_left,
            tr.text(title_key),
            name_style,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        Badge::new(tr.text(snap.status.i18n_key()))
            .tone(session_badge_tone(snap.status))
            .mount(ctx, top);

        let bottom = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            bottom,
            format_smolstr!("{} {}", snap.local_time, snap.tz_abbr),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default(),
        );
        if let Some(mins) = snap.minutes_until_next {
            ctx.mount_text(
                bottom,
                format_countdown(mins),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }
    }
    utc_node
}

fn mount_status_dot(ctx: &mut UiContext<'_>, parent: NodeId, color: Color, glow: bool) {
    StatusBeacon::new(color)
        .diameter(px(7.0))
        .radius(2.3)
        .glow_scale(if glow { 0.60 } else { 0.0 })
        .mount(ctx, parent);
}

fn session_dot_color(status: MarketSessionStatus, theme: &Theme) -> (Color, bool) {
    let p = theme.palette;
    match status {
        MarketSessionStatus::Open => (p.success, true),
        MarketSessionStatus::Pre
        | MarketSessionStatus::Post
        | MarketSessionStatus::Overnight
        | MarketSessionStatus::Lunch => (p.warning, true),
        MarketSessionStatus::Closed => (p.text_muted, false),
    }
}

const fn session_badge_tone(status: MarketSessionStatus) -> BadgeTone {
    match status {
        MarketSessionStatus::Open => BadgeTone::Success,
        MarketSessionStatus::Pre
        | MarketSessionStatus::Post
        | MarketSessionStatus::Overnight
        | MarketSessionStatus::Lunch => BadgeTone::Warning,
        MarketSessionStatus::Closed => BadgeTone::Neutral,
    }
}
