use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use data_core::ws_metrics::{WsConnectionMetrics, WsConnectionState};
use i18n::{locale::Locale, translate::Translate};
use jiff::Timestamp;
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
        interactive::wire_click_handler,
        surface::{Separator, StatusBeacon},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

use crate::market_hours::{
    EquityRegion, GlobalSessionsSnapshot, MarketSessionStatus, RegionSessionSnapshot,
    evaluate_global_sessions, format_countdown,
};

pub const STATUSBAR_HEIGHT: f32 = 24.0;
pub const STATUSBAR_INSET_X_PX: f32 = 4.0;

const POPOVER_WIDTH: f32 = 328.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePopover {
    None,
    Sessions,
    Ws,
}

#[derive(Clone, PartialEq, Eq)]
struct SessionsBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    open: bool,
    statuses: [MarketSessionStatus; 3],
}

#[derive(Clone, PartialEq, Eq)]
struct WsBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    open: bool,
    ws_metrics: Vec<WsConnectionMetrics>,
}

#[derive(Clone, PartialEq, Eq)]
struct SessionsPopoverSignature {
    theme: ThemeConfig,
    locale: Locale,
    americas: RegionSessionSnapshot,
    europe: RegionSessionSnapshot,
    asia: RegionSessionSnapshot,
}

#[derive(Clone, PartialEq, Eq)]
struct WsPopoverSignature {
    theme: ThemeConfig,
    locale: Locale,
    ws_metrics: Vec<WsConnectionMetrics>,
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
    pub clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
}

pub struct StatusBar {
    root: NodeId,
    left_slot: NodeId,
    right_slot: NodeId,
    popover_handle: Option<PopoverHandle>,
    popover_gen: Rc<Cell<u64>>,
    sessions_utc_node: Option<NodeId>,
    last_popover: ActivePopover,
    active_popover: Rc<Cell<ActivePopover>>,
    sessions_popover_flag: Arc<AtomicBool>,
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    market_ws_rx: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_rx: watch::Receiver<Option<WsConnectionMetrics>>,
    ws_dirty: Arc<AtomicBool>,
    cached_ws: Vec<WsConnectionMetrics>,
    last_sessions_bar_sig: Option<SessionsBarSignature>,
    last_ws_bar_sig: Option<WsBarSignature>,
    last_sessions_popover_sig: Option<SessionsPopoverSignature>,
    last_ws_popover_sig: Option<WsPopoverSignature>,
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
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let cancel = CancellationToken::new();
        let sessions_popover_flag = Arc::new(AtomicBool::new(false));
        let ws_dirty = Arc::new(AtomicBool::new(true));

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
        let ws_dirty_flag = Arc::clone(&ws_dirty);
        let mut m_rx = market_ws_rx.clone();
        let mut k_rx = kytrix_ws_rx.clone();
        runtime.spawn(async move {
            let mut market_open = true;
            let mut kytrix_open = true;
            while market_open || kytrix_open {
                tokio::select! {
                    () = ws_cancel.cancelled() => break,
                    res = m_rx.changed(), if market_open => {
                        if res.is_ok() {
                            ws_dirty_flag.store(true, Ordering::Release);
                            dispatcher.wake();
                        } else {
                            market_open = false;
                        }
                    }
                    res = k_rx.changed(), if kytrix_open => {
                        if res.is_ok() {
                            ws_dirty_flag.store(true, Ordering::Release);
                            dispatcher.wake();
                        } else {
                            kytrix_open = false;
                        }
                    }
                }
            }
        });

        Self {
            root,
            left_slot,
            right_slot,
            popover_handle: None,
            popover_gen: Rc::new(Cell::new(0)),
            sessions_utc_node: None,
            last_popover: ActivePopover::None,
            active_popover,
            sessions_popover_flag,
            clock,
            market_ws_rx,
            kytrix_ws_rx,
            ws_dirty,
            cached_ws: Vec::new(),
            last_sessions_bar_sig: None,
            last_ws_bar_sig: None,
            last_sessions_popover_sig: None,
            last_ws_popover_sig: None,
            last_utc_clock: None,
            cancel,
        }
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        let ws_changed = self.ws_dirty.swap(false, Ordering::AcqRel)
            || self.market_ws_rx.has_changed().unwrap_or(false)
            || self.kytrix_ws_rx.has_changed().unwrap_or(false)
            || self.last_ws_bar_sig.is_none();
        if ws_changed {
            let market = self.market_ws_rx.borrow_and_update();
            let kytrix = self.kytrix_ws_rx.borrow_and_update();
            self.cached_ws.clear();
            self.cached_ws.extend(market.iter().cloned());
            if let Some(kx) = kytrix.as_ref() {
                self.cached_ws.push(kx.clone());
            }
        }

        let current_popover = self.active_popover.get();
        self.sessions_popover_flag.store(
            current_popover == ActivePopover::Sessions,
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

        let ws_sig = WsBarSignature {
            theme: theme.config,
            locale: tr.locale(),
            open: current_popover == ActivePopover::Ws,
            ws_metrics: self.cached_ws.clone(),
        };
        if self.last_ws_bar_sig.as_ref() != Some(&ws_sig) {
            self.last_ws_bar_sig = Some(ws_sig);
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.clear_children(self.right_slot);
            let ws_open = current_popover == ActivePopover::Ws;
            if self.cached_ws.is_empty() {
                mount_idle_ws_chip(
                    &mut ctx,
                    self.right_slot,
                    theme,
                    ws_open,
                    tr,
                    &self.active_popover,
                );
            } else {
                for metric in &self.cached_ws {
                    mount_ws_chip(
                        &mut ctx,
                        self.right_slot,
                        theme,
                        metric,
                        ws_open,
                        &self.active_popover,
                    );
                }
            }
            dirty = true;
        }

        if self.sync_popover(window, theme, current_popover, &sessions, tr) {
            dirty = true;
        }
        if dirty {
            window.mark_scene_dirty();
        }
    }

    pub const fn root_node(&self) -> NodeId {
        self.root
    }

    pub const fn left_slot_node(&self) -> NodeId {
        self.left_slot
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        self.popover_handle.map(|h| h.panel())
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

    pub fn toggle_ws_popover(&mut self) {
        let next = match self.active_popover.get() {
            ActivePopover::Ws => ActivePopover::None,
            _ => ActivePopover::Ws,
        };
        self.active_popover.set(next);
    }

    pub fn close_popovers(&mut self) {
        self.active_popover.set(ActivePopover::None);
    }

    pub fn sessions_popover_open(&self) -> bool {
        self.active_popover.get() == ActivePopover::Sessions
    }

    pub fn ws_popover_open(&self) -> bool {
        self.active_popover.get() == ActivePopover::Ws
    }

    pub fn popover_dirty(&self) -> bool {
        self.active_popover.get() != self.last_popover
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

        if popover == ActivePopover::None {
            self.last_sessions_popover_sig = None;
            self.last_ws_popover_sig = None;
            self.last_utc_clock = None;
            self.sessions_utc_node = None;
            if let Some(handle) = self.popover_handle.take() {
                self.popover_gen
                    .set(self.popover_gen.get().wrapping_add(1).max(1));
                handle.dismiss(window);
                return true;
            }
            return false;
        }

        let shell_missing = changed_kind
            || self
                .popover_handle
                .is_none_or(|h| !window.is_alive(h.panel()));

        let mut dirty = false;
        let card = if shell_missing {
            if let Some(prev) = self.popover_handle.take() {
                self.popover_gen
                    .set(self.popover_gen.get().wrapping_add(1).max(1));
                prev.dismiss(window);
            }
            self.sessions_utc_node = None;
            self.last_sessions_popover_sig = None;
            self.last_ws_popover_sig = None;
            self.last_utc_clock = None;

            let my_gen = self.popover_gen.get().wrapping_add(1).max(1);
            self.popover_gen.set(my_gen);
            let gen_ref = Rc::clone(&self.popover_gen);
            let active_ref = Rc::clone(&self.active_popover);

            let (anchor, align, a11y_label) = match popover {
                ActivePopover::Sessions => (
                    self.left_slot,
                    PopupAlign::Start,
                    tr.text("shell.market_hours.title"),
                ),
                ActivePopover::Ws => (
                    self.right_slot,
                    PopupAlign::End,
                    tr.text("shell.ws_status.title"),
                ),
                ActivePopover::None => return false,
            };

            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let handle = Popover::new()
                .side(PopupSide::Top)
                .align(align)
                .offset(4.0)
                .margin(STATUSBAR_INSET_X_PX)
                .width(px(POPOVER_WIDTH))
                .padding(LogicalEdges::all(theme.spacing.md))
                .trap_focus(false)
                .animate_enter(changed_kind)
                .a11y_label(a11y_label)
                .open_anchored(
                    &mut ctx,
                    anchor,
                    |_, _| {},
                    Some(Box::new(move |_, _| {
                        if gen_ref.get() == my_gen {
                            active_ref.set(ActivePopover::None);
                        }
                    })),
                );
            self.popover_handle = Some(handle);
            dirty = true;
            handle.panel()
        } else {
            self.popover_handle.expect("alive popover").panel()
        };

        match popover {
            ActivePopover::Sessions => {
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
                }
            }
            ActivePopover::Ws => {
                let sig = WsPopoverSignature {
                    theme: theme.config,
                    locale: tr.locale(),
                    ws_metrics: self.cached_ws.clone(),
                };
                if self.last_ws_popover_sig.as_ref() != Some(&sig) {
                    self.last_ws_popover_sig = Some(sig);
                    let mut ctx = UiContext::new(window, Arc::clone(theme));
                    ctx.clear_children(card);
                    mount_ws_popover_body(&mut ctx, card, theme, &self.cached_ws, tr);
                    dirty = true;
                }
            }
            ActivePopover::None => {}
        }

        dirty
    }
}

impl Drop for StatusBar {
    fn drop(&mut self) {
        self.cancel.cancel();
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
            .with_border(px(1.0), p.accent_border)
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

fn mount_idle_ws_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    active: bool,
    tr: &Translate,
    popover_state: &Rc<Cell<ActivePopover>>,
) {
    let p = theme.palette;
    let visual = if active {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_border(px(1.0), p.accent_border)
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
            ActivePopover::Ws => ActivePopover::None,
            _ => ActivePopover::Ws,
        };
        state_ref.set(next);
    });

    mount_status_dot(ctx, chip, p.text_dim, false);
    let label_style = theme
        .text_style(TextRole::CompactLabel, p.text_muted)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        chip,
        tr.text("shell.ws_status.no_connections"),
        label_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn mount_ws_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    metric: &WsConnectionMetrics,
    active: bool,
    popover_state: &Rc<Cell<ActivePopover>>,
) {
    let p = theme.palette;
    let visual = if active {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_border(px(1.0), p.accent_border)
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
            ActivePopover::Ws => ActivePopover::None,
            _ => ActivePopover::Ws,
        };
        state_ref.set(next);
    });

    let (dot_color, glow) = ws_metric_dot_color(metric, theme);
    mount_status_dot(ctx, chip, dot_color, glow);

    let rtt_text = match metric.rtt_ms {
        Some(ms) => format_smolstr!("{} {}ms", metric.short_label, ms),
        None => format_smolstr!("{} ...", metric.short_label),
    };
    let text_style = theme
        .text_style(TextRole::NumericCompact, p.text_secondary)
        .with_wrap(TextWrap::NoWrap);
    ctx.mount_text_styled(
        chip,
        rtt_text,
        text_style,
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

fn mount_ws_popover_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    theme: &Theme,
    ws_metrics: &[WsConnectionMetrics],
    tr: &Translate,
) {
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
        tr.text("shell.ws_status.title"),
        TextRole::SectionTitle,
        p.text_primary,
        LayoutStyle::default(),
    );
    if ws_metrics.is_empty() {
        Badge::new(tr.text("shell.ws_status.no_connections"))
            .tone(BadgeTone::Neutral)
            .mount(ctx, header);
    } else {
        let count = ws_metrics.len();
        Badge::new(tr.format("shell.ws_status.active_count", &[("count", &count)]))
            .tone(BadgeTone::Success)
            .mount(ctx, header);
    }

    Separator::horizontal().mount(ctx, card);

    if ws_metrics.is_empty() {
        ctx.mount_text(
            card,
            tr.text("shell.ws_status.no_connections"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().padding(LogicalEdges::xy(sp.xxs, sp.xs)),
        );
        return;
    }

    let list = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );

    for metric in ws_metrics {
        let row = ctx.mount_surface(
            list,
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
        let (dot_color, glow) = ws_metric_dot_color(metric, theme);
        mount_status_dot(ctx, left, dot_color, glow);

        let text_col = ctx.mount_box(
            left,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), sp.xxs),
            VisualStyle::default(),
        );
        let label_style = theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        ctx.mount_text_styled(
            text_col,
            metric.label.clone(),
            label_style,
            LayoutStyle::default().width_percent(1.0),
        );
        let state_label = match metric.state {
            WsConnectionState::Connected => tr.text("shell.ws_status.connected"),
            WsConnectionState::Connecting => tr.text("shell.ws_status.connecting"),
            WsConnectionState::Reconnecting => tr.text("shell.ws_status.reconnecting"),
        };
        let sub_text = if metric.scope.is_empty() {
            state_label
        } else {
            format_smolstr!("{} · {}", metric.scope, state_label)
        };
        let sub_style = theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        ctx.mount_text_styled(
            text_col,
            sub_text,
            sub_style,
            LayoutStyle::default().width_percent(1.0),
        );

        let rtt_display = match metric.rtt_ms {
            Some(ms) => format_smolstr!("{ms} ms"),
            None => SmolStr::new_static("..."),
        };
        ctx.mount_text(
            row,
            rtt_display,
            TextRole::NumericCompact,
            dot_color,
            LayoutStyle::default().flex_shrink(0.0),
        );
    }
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

fn ws_metric_dot_color(metric: &WsConnectionMetrics, theme: &Theme) -> (Color, bool) {
    let p = theme.palette;
    match metric.state {
        WsConnectionState::Reconnecting => (p.danger, true),
        WsConnectionState::Connecting => (p.warning, true),
        WsConnectionState::Connected => match metric.rtt_ms {
            Some(ms) if ms < 60 => (p.success, true),
            Some(ms) if ms < 140 => (p.warning, true),
            Some(_) => (p.danger, true),
            None => (p.success, true),
        },
    }
}
