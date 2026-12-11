use std::{cell::Cell, rc::Rc, sync::Arc};

use data_core::{WsConnectionMetrics, WsConnectionState};
use i18n::{Locale, Translate};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance},
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    tree::{FocusPolicy, NodeId},
};
use ui_kit::{
    controls::feedback::{Badge, BadgeTone},
    kit::{
        context::UiContext,
        interactive::{OverlayDirection, OverlayTransition, wire_click_handler},
        surface::{GlassOverlay, Separator},
    },
    theme::{SurfaceRole, TextRole, Theme, ThemeConfig},
};
use widget::status::clear_children;

use crate::market_hours::{
    EquityRegion, GlobalSessionsSnapshot, MarketSessionStatus, RegionSessionSnapshot,
    format_countdown,
};

pub const STATUSBAR_HEIGHT: f32 = 24.0;

const POPOVER_WIDTH: f32 = 328.0;
const POPOVER_BOTTOM_OFFSET: f32 = 28.0;
const POPOVER_EDGE_MARGIN: f32 = 8.0;
const POPOVER_Z_INDEX: i32 = 190;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePopover {
    None,
    Sessions,
    Ws,
}

#[derive(Clone, PartialEq, Eq)]
struct RenderSignature {
    theme: ThemeConfig,
    locale: Locale,
    popover: ActivePopover,
    sessions: GlobalSessionsSnapshot,
    ws_metrics: Vec<WsConnectionMetrics>,
}

pub struct StatusBar {
    root: NodeId,
    divider: NodeId,
    left_slot: NodeId,
    right_slot: NodeId,
    overlay_root: NodeId,
    active_scrim: Option<NodeId>,
    active_card: Option<NodeId>,
    last_popover: ActivePopover,
    active_popover: Rc<Cell<ActivePopover>>,
    last_sig: Option<RenderSignature>,
}

impl StatusBar {
    pub fn mount(
        window: &mut Window,
        bar_parent: NodeId,
        overlay_root: NodeId,
        theme: &Arc<Theme>,
    ) -> Self {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let active_popover = Rc::new(Cell::new(ActivePopover::None));
        let p = theme.palette;

        let root = ctx.mount_box(
            bar_parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(STATUSBAR_HEIGHT))
                .flex_shrink(0.0),
            theme
                .surface_visual(SurfaceRole::FlatRow)
                .with_background(p.titlebar),
        );
        let divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        let row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(STATUSBAR_HEIGHT - 1.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let left_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let right_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        Self {
            root,
            divider,
            left_slot,
            right_slot,
            overlay_root,
            active_scrim: None,
            active_card: None,
            last_popover: ActivePopover::None,
            active_popover,
            last_sig: None,
        }
    }

    pub fn update(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        sessions: &GlobalSessionsSnapshot,
        ws_metrics: &[WsConnectionMetrics],
        tr: &Translate,
    ) {
        let current_popover = self.active_popover.get();
        let sig = RenderSignature {
            theme: theme.config,
            locale: tr.locale(),
            popover: current_popover,
            sessions: sessions.clone(),
            ws_metrics: ws_metrics.to_vec(),
        };
        if self.last_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_sig = Some(sig);

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let p = theme.palette;

        let _ = ctx.window.tree.set_visual_style(
            self.root,
            Arc::new(
                theme
                    .surface_visual(SurfaceRole::FlatRow)
                    .with_background(p.titlebar),
            ),
        );
        let _ = ctx.window.tree.set_visual_style(
            self.divider,
            Arc::new(VisualStyle::default().with_background(p.divider)),
        );

        clear_children(&mut ctx, self.left_slot);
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

        clear_children(&mut ctx, self.right_slot);
        let ws_open = current_popover == ActivePopover::Ws;
        if ws_metrics.is_empty() {
            mount_idle_ws_chip(
                &mut ctx,
                self.right_slot,
                theme,
                ws_open,
                tr,
                &self.active_popover,
            );
        } else {
            for metric in ws_metrics {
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

        self.rebuild_popover(&mut ctx, theme, current_popover, sessions, ws_metrics, tr);
        ctx.window.mark_scene_dirty();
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

    fn rebuild_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        theme: &Theme,
        popover: ActivePopover,
        sessions: &GlobalSessionsSnapshot,
        ws_metrics: &[WsConnectionMetrics],
        tr: &Translate,
    ) {
        let changed_kind = popover != self.last_popover;
        self.last_popover = popover;

        if popover == ActivePopover::None {
            if let Some(scrim) = self.active_scrim.take() {
                OverlayTransition::animate_scrim_exit_and_remove(
                    ctx.window,
                    scrim,
                    self.active_card.take(),
                    theme,
                    OverlayDirection::FromBottom,
                );
            }
            return;
        }

        if changed_kind {
            if let Some(old_scrim) = self.active_scrim.take() {
                OverlayTransition::animate_scrim_exit_and_remove(
                    ctx.window,
                    old_scrim,
                    self.active_card.take(),
                    theme,
                    OverlayDirection::FromBottom,
                );
            }
        } else if let Some(prev) = self.active_scrim.take()
            && ctx.window.tree.is_alive(prev)
        {
            ctx.window.remove_node(prev);
        }
        self.active_card = None;

        let scrim = ctx.mount_box(
            self.overlay_root,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .justify_end()
                .padding(LogicalEdges::new(
                    px(POPOVER_EDGE_MARGIN),
                    px(0.0),
                    px(POPOVER_EDGE_MARGIN),
                    px(POPOVER_BOTTOM_OFFSET),
                )),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_z_index(scrim, POPOVER_Z_INDEX);
        let pop_dismiss = Rc::clone(&self.active_popover);
        ctx.window
            .interaction
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    pop_dismiss.set(ActivePopover::None);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let anchor_layout = match popover {
            ActivePopover::Sessions => LayoutStyle::default().row().width_percent(1.0),
            ActivePopover::Ws => LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end(),
            ActivePopover::None => return,
        };
        let anchor_row = ctx.mount_box(scrim, anchor_layout, VisualStyle::default());
        if let Ok(rare) = ctx.window.tree.rare_mut(anchor_row) {
            rare.pointer_transparent = true;
        }

        let card = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(POPOVER_WIDTH))
                    .padding(LogicalEdges::all(px(10.0)))
                    .gap(px(0.0), px(8.0)),
            )
            .z_index(POPOVER_Z_INDEX + 1)
            .mount(ctx, anchor_row);
        if changed_kind {
            OverlayTransition::animate_enter(ctx, card, OverlayDirection::FromBottom);
        }
        self.active_scrim = Some(scrim);
        self.active_card = Some(card);

        match popover {
            ActivePopover::Sessions => {
                mount_sessions_popover_body(ctx, card, theme, sessions, tr);
            }
            ActivePopover::Ws => {
                mount_ws_popover_body(ctx, card, theme, ws_metrics, tr);
            }
            ActivePopover::None => {}
        }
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
            .with_radius(theme.radius.micro)
    } else {
        VisualStyle::default().with_radius(theme.radius.micro)
    };
    let chip = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(5.0), px(0.0)))
            .align_center()
            .gap(px(4.0), px(0.0))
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
    mount_status_dot(ctx, chip, theme, dot_color, glow);

    let region_key = match snap.region {
        EquityRegion::Americas => "shell.market_hours.americas",
        EquityRegion::Europe => "shell.market_hours.europe",
        EquityRegion::Asia => "shell.market_hours.asia",
    };
    let region_style = theme
        .text_style(TextRole::Micro, p.text_primary)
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
        .text_style(TextRole::Micro, status_color)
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
            .with_radius(theme.radius.micro)
    } else {
        VisualStyle::default().with_radius(theme.radius.micro)
    };
    let chip = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(5.0), px(0.0)))
            .align_center()
            .gap(px(4.0), px(0.0))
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

    mount_status_dot(ctx, chip, theme, p.text_dim, false);
    let label_style = theme
        .text_style(TextRole::Micro, p.text_muted)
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
            .with_radius(theme.radius.micro)
    } else {
        VisualStyle::default().with_radius(theme.radius.micro)
    };
    let chip = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(5.0), px(0.0)))
            .align_center()
            .gap(px(4.0), px(0.0))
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
    mount_status_dot(ctx, chip, theme, dot_color, glow);

    let rtt_text = match metric.rtt_ms {
        Some(ms) => format_smolstr!("{} {}ms", metric.short_label, ms),
        None => format_smolstr!("{} ...", metric.short_label),
    };
    let text_style = theme
        .text_style(TextRole::Micro, p.text_secondary)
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
) {
    let p = theme.palette;
    let header = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    ctx.mount_text(
        header,
        tr.text("shell.market_hours.title"),
        TextRole::PanelTitle,
        p.text_primary,
        LayoutStyle::default(),
    );
    ctx.mount_text(
        header,
        sessions.utc_clock.clone(),
        TextRole::Micro,
        p.text_secondary,
        LayoutStyle::default().flex_shrink(0.0),
    );

    Separator::horizontal().mount(ctx, card);

    let list = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(6.0)),
        VisualStyle::default(),
    );

    for (title_key, snap) in [
        ("shell.market_hours.nyse_nasdaq", &sessions.americas),
        ("shell.market_hours.lse_xetra", &sessions.europe),
        ("shell.market_hours.tse_hkex_sse", &sessions.asia),
    ] {
        let row = ctx.mount_box(
            list,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(8.0), px(6.0)))
                .gap(px(0.0), px(4.0)),
            VisualStyle::default()
                .with_background(p.content)
                .with_border(px(1.0), p.content_border)
                .with_radius(theme.radius.control),
        );

        let top = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let top_left = ctx.mount_box(
            top,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let (dot_color, glow) = session_dot_color(snap.status, theme);
        mount_status_dot(ctx, top_left, theme, dot_color, glow);
        let name_style = theme
            .text_style(TextRole::Label, p.text_primary)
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
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            bottom,
            format_smolstr!("{} {}", snap.local_time, snap.tz_abbr),
            TextRole::Micro,
            p.text_secondary,
            LayoutStyle::default(),
        );
        if let Some(mins) = snap.minutes_until_next {
            ctx.mount_text(
                bottom,
                format_countdown(mins),
                TextRole::Micro,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }
    }
}

fn mount_ws_popover_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    theme: &Theme,
    ws_metrics: &[WsConnectionMetrics],
    tr: &Translate,
) {
    let p = theme.palette;
    let header = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    ctx.mount_text(
        header,
        tr.text("shell.ws_status.title"),
        TextRole::PanelTitle,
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
            .tone(BadgeTone::Up)
            .mount(ctx, header);
    }

    Separator::horizontal().mount(ctx, card);

    if ws_metrics.is_empty() {
        ctx.mount_text(
            card,
            tr.text("shell.ws_status.no_connections"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().padding(LogicalEdges::xy(px(2.0), px(6.0))),
        );
        return;
    }

    let list = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), px(5.0)),
        VisualStyle::default(),
    );

    for metric in ws_metrics {
        let row = ctx.mount_box(
            list,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(8.0), px(6.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default()
                .with_background(p.content)
                .with_border(px(1.0), p.content_border)
                .with_radius(theme.radius.control),
        );
        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(7.0), px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let (dot_color, glow) = ws_metric_dot_color(metric, theme);
        mount_status_dot(ctx, left, theme, dot_color, glow);

        let text_col = ctx.mount_box(
            left,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), px(1.0)),
            VisualStyle::default(),
        );
        let label_style = theme
            .text_style(TextRole::Label, p.text_primary)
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
            .text_style(TextRole::Micro, p.text_muted)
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
            TextRole::Numeric,
            dot_color,
            LayoutStyle::default().flex_shrink(0.0),
        );
    }
}

fn mount_status_dot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    color: Color,
    glow: bool,
) {
    let mut disc = DiscInstance::new(LogicalPoint::new(px(3.5), px(3.5)), 2.3, color);
    if glow {
        disc = disc.with_glow(
            theme.palette.glow.beacon_width * 0.60,
            theme.palette.glow.beacon_alpha,
        );
    }
    let mut chart = ChartContent::default();
    chart.layers.push(ChartLayer::Discs(vec![disc]));
    ctx.mount_chart(
        parent,
        chart,
        LayoutStyle::default()
            .size(px(7.0), px(7.0))
            .flex_shrink(0.0),
    );
}

fn session_dot_color(status: MarketSessionStatus, theme: &Theme) -> (Color, bool) {
    let p = theme.palette;
    match status {
        MarketSessionStatus::Open => (p.market_up, true),
        MarketSessionStatus::Pre
        | MarketSessionStatus::Post
        | MarketSessionStatus::Overnight
        | MarketSessionStatus::Lunch => (p.warning, true),
        MarketSessionStatus::Closed => (p.text_muted, false),
    }
}

const fn session_badge_tone(status: MarketSessionStatus) -> BadgeTone {
    match status {
        MarketSessionStatus::Open => BadgeTone::Up,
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
            Some(ms) if ms < 60 => (p.market_up, true),
            Some(ms) if ms < 140 => (p.warning, true),
            Some(_) => (p.danger, true),
            None => (p.market_up, true),
        },
    }
}
