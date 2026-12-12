use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price},
    },
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextStyle, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

use crate::{
    config::{CandlestickTabConfig, IndicatorKind},
    indicators::IndicatorEngine,
    scene::{BaseSceneOutput, CrosshairOutput, indicator_color},
    store::CandleStore,
};

pub const Y_AXIS_WIDTH: f32 = 86.0;
pub const X_AXIS_HEIGHT: f32 = 26.0;

const Y_TICK_POOL: usize = 20;
const X_TICK_POOL: usize = 20;
const OVERLAY_LEGEND_SLOTS: usize = 12;
const SUB_PLOT_SLOTS: usize = 4;
const SUB_LEGEND_TOKENS: usize = 7;
const X_TICK_WIDTH: f32 = 104.0;
const HOVER_X_PILL_WIDTH: f32 = 140.0;
const PILL_HEIGHT: f32 = 20.0;
const SPLITTER_HIT_HEIGHT: f32 = 8.0;
const SPLITTER_ACTIVE_SCALE_Y: f32 = 3.0;

#[derive(Clone, Copy, Debug)]
pub enum SplitterEvent {
    Hover(usize, bool),
    Down(usize, LogicalPoint),
    Move(usize, LogicalPoint),
    Up(usize),
}

pub struct PersistentChartOverlay {
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    ohlcv_row: NodeId,
    ohlcv_nodes: [NodeId; 7],
    overlay_row: NodeId,
    overlay_nodes: [NodeId; OVERLAY_LEGEND_SLOTS],
    overlay_active_count: usize,
    sub_legend_rows: [NodeId; SUB_PLOT_SLOTS],
    sub_legend_nodes: [[NodeId; SUB_LEGEND_TOKENS]; SUB_PLOT_SLOTS],
    sub_active_counts: [usize; SUB_PLOT_SLOTS],
    sub_row_y: [f32; SUB_PLOT_SLOTS],
    splitter_handles: [NodeId; SUB_PLOT_SLOTS],
    splitter_base_lines: [NodeId; SUB_PLOT_SLOTS],
    splitter_accent_lines: [NodeId; SUB_PLOT_SLOTS],
    splitter_hovered: [bool; SUB_PLOT_SLOTS],
    splitter_active: [bool; SUB_PLOT_SLOTS],
    splitter_dragging: Option<usize>,
    splitter_y: [f32; SUB_PLOT_SLOTS],
    y_tick_nodes: [NodeId; Y_TICK_POOL],
    y_tick_y: [f32; Y_TICK_POOL],
    last_price_box: NodeId,
    last_price_y: f32,
    last_price_text: NodeId,
    countdown_text: NodeId,
    countdown_visible: bool,
    hover_y_pill: NodeId,
    hover_y_text: NodeId,
    x_tick_nodes: [NodeId; X_TICK_POOL],
    x_tick_x: [f32; X_TICK_POOL],
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
}

impl PersistentChartOverlay {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        plot_canvas_box: NodeId,
        yaxis_column: NodeId,
        xaxis_row: NodeId,
        splitter_events: Rc<RefCell<Vec<SplitterEvent>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let crosshair_col = p.text_muted.with_opacity(0.45);

        let crosshair_v = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            VisualStyle::default().with_background(crosshair_col),
        );
        ctx.window.set_pointer_transparent(crosshair_v, true);
        ctx.window
            .set_motion_scalar(crosshair_v, PropertyKind::Opacity, 0.0);

        let crosshair_h = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1.0)),
            VisualStyle::default().with_background(crosshair_col),
        );
        ctx.window.set_pointer_transparent(crosshair_h, true);
        ctx.window
            .set_motion_scalar(crosshair_h, PropertyKind::Opacity, 0.0);

        let legend_layer = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(legend_layer, true);

        let main_legend_col = ctx.mount_box(
            legend_layer,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(8.0), px(4.0))
                .width_percent(1.0)
                .gap(px(0.0), px(2.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(main_legend_col, true);

        let ohlcv_row = ctx.mount_box(
            main_legend_col,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(ohlcv_row, true);
        ctx.window
            .set_motion_scalar(ohlcv_row, PropertyKind::Opacity, 0.0);

        let mono_ts = mono_legend_style(&ctx.theme, p.text_primary);
        let ohlcv_nodes = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                ohlcv_row,
                "",
                mono_ts.clone(),
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let overlay_row = ctx.mount_box(
            main_legend_col,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(overlay_row, true);
        ctx.window
            .set_motion_scalar(overlay_row, PropertyKind::Opacity, 0.0);

        let overlay_nodes = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                overlay_row,
                "",
                mono_ts.clone(),
                LayoutStyle::default().flex_shrink(0.0).display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let mut sub_legend_rows_vec = Vec::with_capacity(SUB_PLOT_SLOTS);
        let mut sub_legend_nodes_vec = Vec::with_capacity(SUB_PLOT_SLOTS);
        for _ in 0..SUB_PLOT_SLOTS {
            let row = ctx.mount_box(
                legend_layer,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(8.0), px(0.0))
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .overflow_hidden()
                    .display_none(),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(row, true);
            sub_legend_rows_vec.push(row);
            let row_nodes: [NodeId; SUB_LEGEND_TOKENS] = std::array::from_fn(|_| {
                let n = ctx.mount_text_styled(
                    row,
                    "",
                    mono_ts.clone(),
                    LayoutStyle::default().flex_shrink(0.0).display_none(),
                );
                ctx.window.set_pointer_transparent(n, true);
                n
            });
            sub_legend_nodes_vec.push(row_nodes);
        }
        let sub_legend_rows: [NodeId; SUB_PLOT_SLOTS] = sub_legend_rows_vec
            .try_into()
            .expect("fixed sub plot slots");
        let sub_legend_nodes: [[NodeId; SUB_LEGEND_TOKENS]; SUB_PLOT_SLOTS] = sub_legend_nodes_vec
            .try_into()
            .expect("fixed sub plot legend nodes");

        let mut splitter_handles_vec = Vec::with_capacity(SUB_PLOT_SLOTS);
        let mut splitter_base_vec = Vec::with_capacity(SUB_PLOT_SLOTS);
        let mut splitter_accent_vec = Vec::with_capacity(SUB_PLOT_SLOTS);
        for idx in 0..SUB_PLOT_SLOTS {
            let handle = ctx.mount_box(
                plot_canvas_box,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width_percent(1.0)
                    .height(px(SPLITTER_HIT_HEIGHT))
                    .display_none(),
                VisualStyle::default(),
            );
            ctx.set_cursor(handle, Cursor::ResizeNs);
            ctx.set_z_index(handle, 12);

            let line_y = (SPLITTER_HIT_HEIGHT - 1.0) * 0.5;
            let base_line = ctx.mount_box(
                handle,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(line_y))
                    .width_percent(1.0)
                    .height(px(1.0)),
                VisualStyle::default().with_background(p.divider),
            );
            ctx.window.set_pointer_transparent(base_line, true);

            let accent_line = ctx.mount_box(
                handle,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(line_y))
                    .width_percent(1.0)
                    .height(px(1.0)),
                VisualStyle::default().with_background(p.accent),
            );
            ctx.window.set_pointer_transparent(accent_line, true);
            ctx.window
                .set_motion_scalar(accent_line, PropertyKind::Opacity, 0.0);
            ctx.window
                .set_motion_scalar(accent_line, PropertyKind::ScaleY, 1.0);

            let ev_q = Rc::clone(&splitter_events);
            ctx.window
                .on_event(handle, EventPhase::Target, move |ev, win| match ev.event {
                    RoutedEvent::PointerEnter { .. } => {
                        ev_q.borrow_mut().push(SplitterEvent::Hover(idx, true));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        ev_q.borrow_mut().push(SplitterEvent::Hover(idx, false));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        win.capture_pointer_with_cursor(handle, Cursor::Grabbing);
                        ev_q.borrow_mut().push(SplitterEvent::Down(idx, position));
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } => {
                        ev_q.borrow_mut().push(SplitterEvent::Move(idx, position));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                    | RoutedEvent::PointerCancel => {
                        ev_q.borrow_mut().push(SplitterEvent::Up(idx));
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                });
            splitter_handles_vec.push(handle);
            splitter_base_vec.push(base_line);
            splitter_accent_vec.push(accent_line);
        }
        let splitter_handles: [NodeId; SUB_PLOT_SLOTS] = splitter_handles_vec
            .try_into()
            .expect("fixed splitter handles");
        let splitter_base_lines: [NodeId; SUB_PLOT_SLOTS] = splitter_base_vec
            .try_into()
            .expect("fixed splitter base lines");
        let splitter_accent_lines: [NodeId; SUB_PLOT_SLOTS] = splitter_accent_vec
            .try_into()
            .expect("fixed splitter accent lines");

        let mut tick_y_ts = mono_legend_style(&ctx.theme, p.text_primary);
        tick_y_ts.align = TextAlign::Start;
        let y_tick_nodes = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                yaxis_column,
                "",
                tick_y_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(6.0), px(0.0))
                    .width(px(Y_AXIS_WIDTH - 8.0))
                    .display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let last_price_box = ctx.mount_box(
            yaxis_column,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(2.0), px(0.0))
                .width(px(Y_AXIS_WIDTH - 4.0))
                .padding(LogicalEdges::xy(px(4.0), px(2.0)))
                .gap(px(0.0), px(1.0))
                .display_none(),
            VisualStyle::default()
                .with_background(p.market_up)
                .with_radius(ctx.theme.radius.micro),
        );
        ctx.window.set_pointer_transparent(last_price_box, true);
        ctx.set_z_index(last_price_box, 6);

        let mut pill_ts = mono_legend_style(&ctx.theme, p.on_accent);
        pill_ts.font_weight = 600;
        let last_price_text = ctx.mount_text_styled(
            last_price_box,
            "",
            pill_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(last_price_text, true);

        let mut cd_ts = mono_legend_style(&ctx.theme, p.on_accent.with_opacity(0.9));
        cd_ts.font_size = px(10.5);
        let countdown_text = ctx.mount_text_styled(
            last_price_box,
            "",
            cd_ts,
            LayoutStyle::default().width_percent(1.0).display_none(),
        );
        ctx.window.set_pointer_transparent(countdown_text, true);

        let hover_y_pill = ctx.mount_box(
            yaxis_column,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(2.0), px(0.0))
                .width(px(Y_AXIS_WIDTH - 4.0))
                .height(px(PILL_HEIGHT))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center(),
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(ctx.theme.radius.micro),
        );
        ctx.window.set_pointer_transparent(hover_y_pill, true);
        ctx.set_z_index(hover_y_pill, 10);
        ctx.window
            .set_motion_scalar(hover_y_pill, PropertyKind::Opacity, 0.0);
        let hover_y_text = ctx.mount_text_styled(
            hover_y_pill,
            "",
            mono_legend_style(&ctx.theme, p.text_primary),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_y_text, true);

        let mut tick_x_ts = mono_legend_style(&ctx.theme, p.text_primary);
        tick_x_ts.align = TextAlign::Center;
        let x_tick_nodes = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                xaxis_row,
                "",
                tick_x_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(5.0))
                    .width(px(X_TICK_WIDTH))
                    .display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let hover_x_pill = ctx.mount_box(
            xaxis_row,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(0.0), px(3.0))
                .width(px(HOVER_X_PILL_WIDTH))
                .height(px(PILL_HEIGHT))
                .align_center()
                .justify_center(),
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(ctx.theme.radius.micro),
        );
        ctx.window.set_pointer_transparent(hover_x_pill, true);
        ctx.set_z_index(hover_x_pill, 10);
        ctx.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);

        let mut hx_ts = mono_legend_style(&ctx.theme, p.text_primary);
        hx_ts.align = TextAlign::Center;
        let hover_x_text = ctx.mount_text_styled(
            hover_x_pill,
            "",
            hx_ts,
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_x_text, true);

        Self {
            crosshair_v,
            crosshair_h,
            ohlcv_row,
            ohlcv_nodes,
            overlay_row,
            overlay_nodes,
            overlay_active_count: 0,
            sub_legend_rows,
            sub_legend_nodes,
            sub_active_counts: [0; SUB_PLOT_SLOTS],
            sub_row_y: [f32::NAN; SUB_PLOT_SLOTS],
            splitter_handles,
            splitter_base_lines,
            splitter_accent_lines,
            splitter_hovered: [false; SUB_PLOT_SLOTS],
            splitter_active: [false; SUB_PLOT_SLOTS],
            splitter_dragging: None,
            splitter_y: [f32::NAN; SUB_PLOT_SLOTS],
            y_tick_nodes,
            y_tick_y: [f32::NAN; Y_TICK_POOL],
            last_price_box,
            last_price_y: f32::NAN,
            last_price_text,
            countdown_text,
            countdown_visible: false,
            hover_y_pill,
            hover_y_text,
            x_tick_nodes,
            x_tick_x: [f32::NAN; X_TICK_POOL],
            hover_x_pill,
            hover_x_text,
        }
    }

    pub fn splitter_node(&self, index: usize) -> Option<NodeId> {
        self.splitter_handles.get(index).copied()
    }

    pub fn splitter_accent_node(&self, index: usize) -> Option<NodeId> {
        self.splitter_accent_lines.get(index).copied()
    }

    pub fn set_splitter_hovered(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        index: usize,
        hovered: bool,
    ) {
        if index >= SUB_PLOT_SLOTS {
            return;
        }
        self.splitter_hovered[index] = hovered;
        self.sync_splitter_visual(window, theme, index);
    }

    pub fn set_splitter_dragging(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        dragging: Option<usize>,
    ) {
        let prev = self.splitter_dragging;
        self.splitter_dragging = dragging;
        if let Some(i) = prev
            && i < SUB_PLOT_SLOTS
        {
            self.sync_splitter_visual(window, theme, i);
        }
        if let Some(i) = dragging
            && i < SUB_PLOT_SLOTS
        {
            self.sync_splitter_visual(window, theme, i);
        }
    }

    fn sync_splitter_visual(&mut self, window: &mut Window, theme: &Theme, index: usize) {
        let want_active = self.splitter_hovered[index] || self.splitter_dragging == Some(index);
        if self.splitter_active[index] == want_active {
            return;
        }
        self.splitter_active[index] = want_active;
        let line = self.splitter_accent_lines[index];
        let target_opacity = if want_active { 1.0 } else { 0.0 };
        let target_scale = if want_active {
            SPLITTER_ACTIVE_SCALE_Y
        } else {
            1.0
        };
        if theme.config.reduce_motion || window.reduce_motion() {
            window.set_motion_scalar(line, PropertyKind::Opacity, target_opacity);
            window.set_motion_scalar(line, PropertyKind::ScaleY, target_scale);
            return;
        }
        let snap = window.node_motion(line);
        let cur_opacity = snap.opacity.unwrap_or(if want_active { 0.0 } else { 1.0 });
        let cur_scale = snap.scale.y;
        let curve = TransitionCurve::Timed {
            duration_s: theme.motion.hover_duration_s,
            easing: Easing::EaseOut,
            repeat: RepeatMode::Once,
        };
        window.animate_scalar(
            Some(line),
            PropertyKind::Opacity,
            cur_opacity,
            target_opacity,
            curve,
            0.0,
        );
        window.animate_scalar(
            Some(line),
            PropertyKind::ScaleY,
            cur_scale,
            target_scale,
            curve,
            0.0,
        );
    }

    pub fn apply_theme(&self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let _ = window.set_visual_style(self.crosshair_v, ch_vis.clone());
        let _ = window.set_visual_style(self.crosshair_h, ch_vis);
        let base_div = VisualStyle::default().with_background(p.divider);
        let accent_div = VisualStyle::default().with_background(p.accent);
        for i in 0..SUB_PLOT_SLOTS {
            let _ = window.set_visual_style(self.splitter_base_lines[i], base_div.clone());
            let _ = window.set_visual_style(self.splitter_accent_lines[i], accent_div.clone());
        }
        for &n in &self.y_tick_nodes {
            window.set_text_color(n, p.text_primary);
        }
        for &n in &self.x_tick_nodes {
            window.set_text_color(n, p.text_primary);
        }
        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(theme.radius.micro);
        let _ = window.set_visual_style(self.hover_y_pill, pill_vis.clone());
        let _ = window.set_visual_style(self.hover_x_pill, pill_vis);
        window.set_text_color(self.hover_y_text, p.text_primary);
        window.set_text_color(self.hover_x_text, p.text_primary);
    }

    pub fn hide_all(&mut self, window: &mut Window) {
        window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.ohlcv_row, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.overlay_row, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
        if self.last_price_y.is_finite() {
            self.last_price_y = f32::NAN;
            let _ =
                window.set_layout_style(self.last_price_box, LayoutStyle::default().display_none());
        }
        for i in 0..Y_TICK_POOL {
            if self.y_tick_y[i].is_finite() {
                self.y_tick_y[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.y_tick_nodes[i], LayoutStyle::default().display_none());
            }
        }
        for i in 0..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.x_tick_nodes[i], LayoutStyle::default().display_none());
            }
        }
        for i in 0..SUB_PLOT_SLOTS {
            if self.sub_row_y[i].is_finite() {
                self.sub_row_y[i] = f32::NAN;
                let _ = window.set_layout_style(
                    self.sub_legend_rows[i],
                    LayoutStyle::default().display_none(),
                );
            }
            if self.splitter_y[i].is_finite() {
                self.splitter_y[i] = f32::NAN;
                let _ = window.set_layout_style(
                    self.splitter_handles[i],
                    LayoutStyle::default().display_none(),
                );
            }
            self.splitter_hovered[i] = false;
            self.splitter_active[i] = false;
            window.set_motion_scalar(self.splitter_accent_lines[i], PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.splitter_accent_lines[i], PropertyKind::ScaleY, 1.0);
        }
        self.splitter_dragging = None;
    }

    pub fn sync_base_axes(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        scene: &BaseSceneOutput,
        plot_w: f32,
        plot_h: f32,
        countdown: Option<&str>,
    ) {
        let mut used_y = 0usize;
        let mut last_placed_y = f32::NEG_INFINITY;
        for tick in &scene.y_ticks {
            if used_y >= Y_TICK_POOL {
                break;
            }
            if tick.y < 8.0 || tick.y > plot_h - 8.0 {
                continue;
            }
            if (tick.y - last_placed_y).abs() < 18.0 {
                continue;
            }
            let node = self.y_tick_nodes[used_y];
            let ty = (tick.y - 7.5).max(0.0).round();
            window.set_text(node, tick.label.clone());
            if self.y_tick_y[used_y] != ty {
                self.y_tick_y[used_y] = ty;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(6.0), px(ty))
                        .width(px(Y_AXIS_WIDTH - 8.0)),
                );
            }
            last_placed_y = tick.y;
            used_y += 1;
        }
        for i in used_y..Y_TICK_POOL {
            if self.y_tick_y[i].is_finite() {
                self.y_tick_y[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.y_tick_nodes[i], LayoutStyle::default().display_none());
            }
        }

        if let Some(marker) = &scene.last_price_marker {
            let bg = theme.market_color(marker.is_up);
            let _ = window.set_visual_style(
                self.last_price_box,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.micro),
            );
            window.set_text(self.last_price_text, marker.label.clone());
            self.update_countdown(window, countdown);
            let box_h = if self.countdown_visible { 34.0 } else { 20.0 };
            let ty = (marker.y - box_h * 0.5)
                .clamp(0.0, (plot_h - box_h).max(0.0))
                .round();
            if self.last_price_y != ty {
                self.last_price_y = ty;
                let _ = window.set_layout_style(
                    self.last_price_box,
                    LayoutStyle::default()
                        .column()
                        .absolute()
                        .inset_xy(px(2.0), px(ty))
                        .width(px(Y_AXIS_WIDTH - 4.0))
                        .padding(LogicalEdges::xy(px(4.0), px(2.0)))
                        .gap(px(0.0), px(1.0)),
                );
            }
        } else if self.last_price_y.is_finite() {
            self.last_price_y = f32::NAN;
            let _ =
                window.set_layout_style(self.last_price_box, LayoutStyle::default().display_none());
        }

        let mut used_x = 0usize;
        let mut last_placed_x = f32::NEG_INFINITY;
        for tick in &scene.x_ticks {
            if used_x >= X_TICK_POOL {
                break;
            }
            let tx = (tick.x - X_TICK_WIDTH * 0.5)
                .clamp(0.0, (plot_w - X_TICK_WIDTH).max(0.0))
                .round();
            if tx - last_placed_x < X_TICK_WIDTH + 4.0 {
                continue;
            }
            let node = self.x_tick_nodes[used_x];
            window.set_text(node, tick.label.clone());
            if self.x_tick_x[used_x] != tx {
                self.x_tick_x[used_x] = tx;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(tx), px(5.0))
                        .width(px(X_TICK_WIDTH)),
                );
            }
            last_placed_x = tx;
            used_x += 1;
        }
        for i in used_x..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.x_tick_nodes[i], LayoutStyle::default().display_none());
            }
        }

        for i in 0..SUB_PLOT_SLOTS {
            if let Some(band) = scene.bands.subs.get(i) {
                let sy = (band.top + 2.0).round();
                if self.sub_row_y[i] != sy {
                    self.sub_row_y[i] = sy;
                    let _ = window.set_layout_style(
                        self.sub_legend_rows[i],
                        LayoutStyle::default()
                            .row()
                            .absolute()
                            .inset_xy(px(8.0), px(sy))
                            .align_center()
                            .gap(px(8.0), px(0.0))
                            .overflow_hidden(),
                    );
                }
            } else if self.sub_row_y[i].is_finite() {
                self.sub_row_y[i] = f32::NAN;
                let _ = window.set_layout_style(
                    self.sub_legend_rows[i],
                    LayoutStyle::default().display_none(),
                );
            }

            if let Some(div) = scene.bands.dividers.get(i) {
                let dy = (div.y - SPLITTER_HIT_HEIGHT * 0.5).max(0.0).round();
                if self.splitter_y[i] != dy {
                    self.splitter_y[i] = dy;
                    let _ = window.set_layout_style(
                        self.splitter_handles[i],
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(0.0), px(dy))
                            .width_percent(1.0)
                            .height(px(SPLITTER_HIT_HEIGHT)),
                    );
                }
            } else if self.splitter_y[i].is_finite() {
                self.splitter_y[i] = f32::NAN;
                self.splitter_hovered[i] = false;
                self.splitter_active[i] = false;
                window.set_motion_scalar(self.splitter_accent_lines[i], PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(self.splitter_accent_lines[i], PropertyKind::ScaleY, 1.0);
                let _ = window.set_layout_style(
                    self.splitter_handles[i],
                    LayoutStyle::default().display_none(),
                );
            }
        }
    }

    pub fn update_countdown(&mut self, window: &mut Window, countdown: Option<&str>) {
        match countdown {
            Some(text) => {
                window.set_text(self.countdown_text, SmolStr::new(text));
                if !self.countdown_visible {
                    self.countdown_visible = true;
                    let _ = window.set_layout_style(
                        self.countdown_text,
                        LayoutStyle::default().width_percent(1.0),
                    );
                }
            }
            None => {
                if self.countdown_visible {
                    self.countdown_visible = false;
                    let _ = window.set_layout_style(
                        self.countdown_text,
                        LayoutStyle::default().width_percent(1.0).display_none(),
                    );
                }
            }
        }
    }

    pub fn sync_crosshair(
        &self,
        window: &mut Window,
        crosshair: Option<&CrosshairOutput>,
        plot_w: f32,
        plot_h: f32,
    ) {
        let Some(ch) = crosshair else {
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            return;
        };

        let dpr = window.scale().value().max(1.0);
        let vx = snap_physical(ch.snapped_x, dpr);
        let cy = snap_physical(ch.cursor_y, dpr);

        window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
        window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);

        let hy = snap_clamped_physical(
            ch.cursor_y - PILL_HEIGHT * 0.5,
            (plot_h - PILL_HEIGHT).max(0.0),
            dpr,
        );
        window.set_text(self.hover_y_text, ch.y_label.clone());
        window.set_motion_scalar(self.hover_y_pill, PropertyKind::TranslateY, hy);
        window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 1.0);

        let hx = snap_clamped_physical(
            ch.snapped_x - HOVER_X_PILL_WIDTH * 0.5,
            (plot_w - HOVER_X_PILL_WIDTH).max(0.0),
            dpr,
        );
        window.set_text(self.hover_x_text, ch.x_label.clone());
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, hx);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_legends(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        store: &CandleStore,
        indicators: &IndicatorEngine,
        config: &CandlestickTabConfig,
        index: Option<usize>,
        price_decimals: usize,
    ) {
        let Some(idx) = index.or_else(|| store.len().checked_sub(1)) else {
            window.set_motion_scalar(self.ohlcv_row, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.overlay_row, PropertyKind::Opacity, 0.0);
            return;
        };
        let Some(pt) = store.point_at(idx) else {
            return;
        };

        let p = theme.palette;
        let dir_col = theme.market_color(pt.is_up());

        window.set_motion_scalar(self.ohlcv_row, PropertyKind::Opacity, 1.0);
        let texts = [
            format_smolstr!("O {}", format_price(pt.open, price_decimals)),
            format_smolstr!("H {}", format_price(pt.high, price_decimals)),
            format_smolstr!("L {}", format_price(pt.low, price_decimals)),
            format_smolstr!("C {}", format_price(pt.close, price_decimals)),
            format_percent(pt.change_pct(), 2, true),
            format_smolstr!("±{}", format_percent(pt.amplitude_pct(), 2, false)),
            format_smolstr!("V {}", format_compact_volume(pt.volume)),
        ];
        let colors = [
            p.text_primary,
            p.text_primary,
            p.text_primary,
            dir_col,
            dir_col,
            p.text_primary,
            p.text_primary,
        ];
        for i in 0..7 {
            window.set_text(self.ohlcv_nodes[i], texts[i].clone());
            window.set_text_color(self.ohlcv_nodes[i], colors[i]);
        }

        let mut ov_used = 0usize;
        if config.indicator.ma.enabled {
            for s in &indicators.ma {
                if ov_used >= OVERLAY_LEGEND_SLOTS {
                    break;
                }
                let val = s.values.get(idx).copied().unwrap_or(f64::NAN);
                let label = if val.is_finite() {
                    format_smolstr!("MA{} {}", s.period, format_price(val, price_decimals))
                } else {
                    format_smolstr!("MA{} --", s.period)
                };
                let n = self.overlay_nodes[ov_used];
                window.set_text(n, label);
                window.set_text_color(n, indicator_color(theme, s.color_index));
                ov_used += 1;
            }
        }
        if config.indicator.ema.enabled {
            for s in &indicators.ema {
                if ov_used >= OVERLAY_LEGEND_SLOTS {
                    break;
                }
                let val = s.values.get(idx).copied().unwrap_or(f64::NAN);
                let label = if val.is_finite() {
                    format_smolstr!("EMA{} {}", s.period, format_price(val, price_decimals))
                } else {
                    format_smolstr!("EMA{} --", s.period)
                };
                let n = self.overlay_nodes[ov_used];
                window.set_text(n, label);
                window.set_text_color(n, indicator_color(theme, s.color_index));
                ov_used += 1;
            }
        }
        if ov_used != self.overlay_active_count {
            self.overlay_active_count = ov_used;
            for i in 0..OVERLAY_LEGEND_SLOTS {
                let lay = if i < ov_used {
                    LayoutStyle::default().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().flex_shrink(0.0).display_none()
                };
                let _ = window.set_layout_style(self.overlay_nodes[i], lay);
            }
        }
        window.set_motion_scalar(
            self.overlay_row,
            PropertyKind::Opacity,
            if ov_used > 0 { 1.0 } else { 0.0 },
        );

        let (sub_kinds, sub_count) = config.indicator.enabled_subplots();
        for (s_idx, &kind) in sub_kinds.iter().enumerate().take(sub_count) {
            let mut tok = 0usize;
            let nodes = &self.sub_legend_nodes[s_idx];
            match kind {
                IndicatorKind::Vol => {
                    set_sub_token(
                        window,
                        nodes[tok],
                        format_smolstr!("VOL {}", format_compact_volume(pt.volume)),
                        dir_col,
                    );
                    tok += 1;
                }
                IndicatorKind::Macd => {
                    let c = config.indicator.macd;
                    set_sub_token(
                        window,
                        nodes[tok],
                        format_smolstr!(
                            "MACD({},{},{})",
                            c.short_period,
                            c.long_period,
                            c.signal_period
                        ),
                        p.text_primary,
                    );
                    tok += 1;
                    if let Some(m) = &indicators.macd {
                        if c.dif {
                            let v = m.dif.get(idx).copied().unwrap_or(f64::NAN);
                            set_sub_token(
                                window,
                                nodes[tok],
                                format_smolstr!("DIF {}", format_price(v, price_decimals.min(4))),
                                indicator_color(theme, 0),
                            );
                            tok += 1;
                        }
                        if c.dea {
                            let v = m.dea.get(idx).copied().unwrap_or(f64::NAN);
                            set_sub_token(
                                window,
                                nodes[tok],
                                format_smolstr!("DEA {}", format_price(v, price_decimals.min(4))),
                                indicator_color(theme, 1),
                            );
                            tok += 1;
                        }
                        let hv = m.hist.get(idx).copied().unwrap_or(f64::NAN);
                        set_sub_token(
                            window,
                            nodes[tok],
                            format_smolstr!("HIST {}", format_price(hv, price_decimals.min(4))),
                            theme.market_color(hv >= 0.0),
                        );
                        tok += 1;
                    }
                }
                IndicatorKind::Rsi => {
                    for s in &indicators.rsi {
                        if tok >= SUB_LEGEND_TOKENS {
                            break;
                        }
                        let v = s.values.get(idx).copied().unwrap_or(f64::NAN);
                        let lbl = if v.is_finite() {
                            format_smolstr!("RSI{} {v:.2}", s.period)
                        } else {
                            format_smolstr!("RSI{} --", s.period)
                        };
                        set_sub_token(
                            window,
                            nodes[tok],
                            lbl,
                            indicator_color(theme, s.color_index),
                        );
                        tok += 1;
                    }
                }
                IndicatorKind::Kdj => {
                    let c = config.indicator.kdj;
                    set_sub_token(
                        window,
                        nodes[tok],
                        format_smolstr!("KDJ({},{},{})", c.period, c.smoothing_1, c.smoothing_2),
                        p.text_primary,
                    );
                    tok += 1;
                    if let Some(k) = &indicators.kdj {
                        if c.k {
                            let v = k.k.get(idx).copied().unwrap_or(f64::NAN);
                            set_sub_token(
                                window,
                                nodes[tok],
                                format_smolstr!("K {v:.2}"),
                                indicator_color(theme, 0),
                            );
                            tok += 1;
                        }
                        if c.d {
                            let v = k.d.get(idx).copied().unwrap_or(f64::NAN);
                            set_sub_token(
                                window,
                                nodes[tok],
                                format_smolstr!("D {v:.2}"),
                                indicator_color(theme, 1),
                            );
                            tok += 1;
                        }
                        if c.j {
                            let v = k.j.get(idx).copied().unwrap_or(f64::NAN);
                            set_sub_token(
                                window,
                                nodes[tok],
                                format_smolstr!("J {v:.2}"),
                                indicator_color(theme, 2),
                            );
                            tok += 1;
                        }
                    }
                }
                IndicatorKind::Ma | IndicatorKind::Ema => {}
            }

            if tok != self.sub_active_counts[s_idx] {
                self.sub_active_counts[s_idx] = tok;
                for (i, &node) in nodes.iter().enumerate().take(SUB_LEGEND_TOKENS) {
                    let lay = if i < tok {
                        LayoutStyle::default().flex_shrink(0.0)
                    } else {
                        LayoutStyle::default().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(node, lay);
                }
            }
        }
    }
}

#[inline]
fn snap_physical(logical: f32, dpr: f32) -> f32 {
    (logical * dpr + 0.5).floor() / dpr
}

#[inline]
fn snap_clamped_physical(logical: f32, max_logical: f32, dpr: f32) -> f32 {
    let max_phys = (max_logical.max(0.0) * dpr).floor();
    (logical * dpr + 0.5).floor().clamp(0.0, max_phys) / dpr
}

fn set_sub_token(window: &mut Window, node: NodeId, text: SmolStr, color: Color) {
    window.set_text(node, text);
    window.set_text_color(node, color);
}

fn mono_legend_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}
