use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::button::{
        IconButton, IconButtonNodes, IconButtonStyle, IconTintColors, icon_tint_state_style,
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price},
        icon::IconName,
    },
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{
        CandlestickTabConfig, IndicatorKind, MAX_INDICATOR_LINES, MAX_PANES, MAX_SPLITTERS, PaneId,
    },
    indicators::IndicatorEngine,
    scene::{
        CrosshairOutput, LastPriceMarker, PaneSceneOutput, SUB_BADGE_HEIGHT, XTick, indicator_color,
    },
    store::CandleStore,
    viewport::{ChartViewport, PaneLayout},
};

pub const Y_AXIS_WIDTH: f32 = 86.0;
pub const X_AXIS_HEIGHT: f32 = 26.0;

const PANE_Y_TICK_POOL: usize = 10;
const X_TICK_POOL: usize = 32;
const OVERLAY_LEGEND_SLOTS: usize = 12;
const SUB_LEGEND_TOKENS: usize = 7;
const X_TICK_WIDTH: f32 = 104.0;
const HOVER_X_PILL_WIDTH: f32 = 140.0;
const PILL_HEIGHT: f32 = 20.0;
const ACTION_BTN_DIM: f32 = 20.0;
const SPLITTER_HIT_HEIGHT: f32 = 8.0;
const SPLITTER_ACTIVE_SCALE_Y: f32 = 3.0;

#[derive(Clone, Copy, Debug)]
pub enum SplitterEvent {
    Hover(usize, bool),
    Down(usize, LogicalPoint),
    Move(usize, LogicalPoint),
    Up(usize),
}

#[derive(Clone, Copy, Debug)]
pub enum PaneOverlayEvent {
    WrapperHover(usize, bool),
    ResetAutoY(usize),
    MoveSubplot(usize, isize),
    CloseSubplot(usize),
}

struct SubBadgeDom {
    box_node: NodeId,
    text_node: NodeId,
    y: f32,
    bg: Option<Color>,
    fg: Option<Color>,
}

struct HoverActionsDom {
    container: NodeId,
    move_up: IconButtonNodes,
    move_down: IconButtonNodes,
    close: IconButtonNodes,
    can_move_up: bool,
    can_move_down: bool,
    visible: bool,
}

struct MainLegendDom {
    ohlcv_row: NodeId,
    ohlcv_nodes: [NodeId; 7],
    ohlcv_colors: [Option<Color>; 7],
    overlay_row: NodeId,
    overlay_nodes: [NodeId; OVERLAY_LEGEND_SLOTS],
    overlay_colors: [Option<Color>; OVERLAY_LEGEND_SLOTS],
    overlay_active_count: usize,
}

struct SubLegendDom {
    nodes: [NodeId; SUB_LEGEND_TOKENS],
    colors: [Option<Color>; SUB_LEGEND_TOKENS],
    active_count: usize,
}

enum PaneLegendDom {
    Main(Box<MainLegendDom>),
    Sub(Box<SubLegendDom>),
}

enum PaneBadgeDom {
    Main {
        last_price_box: NodeId,
        last_price_shown: bool,
        last_price_y: f32,
        last_price_bg: Option<Color>,
        last_price_text: NodeId,
        countdown_text: NodeId,
        countdown_visible: bool,
    },
    Sub {
        badges: Box<[SubBadgeDom; MAX_INDICATOR_LINES]>,
    },
}

struct PaneDomSlot {
    row: NodeId,
    plot_box: NodeId,
    chart_node: NodeId,
    live_chart_node: Option<NodeId>,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    legend: PaneLegendDom,
    auto_y_panel: NodeId,
    auto_y_btn: IconButtonNodes,
    auto_y_shown: bool,
    hover_actions: Option<HoverActionsDom>,
    yaxis_divider: NodeId,
    yaxis_box: NodeId,
    y_tick_nodes: [NodeId; PANE_Y_TICK_POOL],
    y_tick_y: [f32; PANE_Y_TICK_POOL],
    y_tick_occluded: [bool; PANE_Y_TICK_POOL],
    badges: PaneBadgeDom,
    hover_y_pill: NodeId,
    hover_y_text: NodeId,
    pane_id: Option<PaneId>,
    visible: bool,
    height: f32,
    is_last: bool,
}

struct SplitterDomSlot {
    handle: NodeId,
    base_line: NodeId,
    accent_line: NodeId,
    hovered: bool,
    active: bool,
    y: f32,
}

pub struct PersistentChartOverlay {
    panes: [PaneDomSlot; MAX_PANES],
    splitters: [SplitterDomSlot; MAX_SPLITTERS],
    splitter_dragging: Option<usize>,
    active_pane_count: usize,
    active_crosshair_slot: Option<usize>,
    hovered_wrapper_slot: Option<usize>,
    x_tick_nodes: [NodeId; X_TICK_POOL],
    x_tick_x: [f32; X_TICK_POOL],
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
}

impl PersistentChartOverlay {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        panes_stack: NodeId,
        xaxis_row: NodeId,
        lang: &LanguageState,
        splitter_events: Rc<RefCell<Vec<SplitterEvent>>>,
        pane_events: Rc<RefCell<Vec<PaneOverlayEvent>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let crosshair_col = p.text_muted.with_opacity(0.45);
        let legend_ts = legend_text_style(&ctx.theme, p.text_primary);
        let reset_y_label = lang.text("widget.candlestick.axis_reset_y");
        let move_up_label = lang.text("widget.candlestick.pane_move_up");
        let move_down_label = lang.text("widget.candlestick.pane_move_down");
        let close_label = lang.text("widget.candlestick.pane_close");

        let mut panes_vec = Vec::with_capacity(MAX_PANES);
        for slot in 0..MAX_PANES {
            let is_main = slot == 0;
            let row = ctx.mount_box(
                panes_stack,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(100.0))
                    .flex_shrink(0.0)
                    .overflow_hidden()
                    .display_none(),
                VisualStyle::default(),
            );

            let plot_wrapper = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .height_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .relative()
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            {
                let pe = Rc::clone(&pane_events);
                ctx.window
                    .on_event(plot_wrapper, EventPhase::Target, move |ev, _| {
                        match ev.event {
                            RoutedEvent::PointerEnter { .. } => {
                                pe.borrow_mut()
                                    .push(PaneOverlayEvent::WrapperHover(slot, true));
                                Propagation::Continue
                            }
                            RoutedEvent::PointerLeave => {
                                pe.borrow_mut()
                                    .push(PaneOverlayEvent::WrapperHover(slot, false));
                                Propagation::Continue
                            }
                            _ => Propagation::Continue,
                        }
                    });
            }

            let plot_box = ctx.mount_box(
                plot_wrapper,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .relative()
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            ctx.set_cursor(plot_box, Cursor::Crosshair);
            ctx.set_a11y(
                plot_box,
                accesskit::Role::Canvas,
                if is_main {
                    lang.text("widget.candlestick.chart")
                } else {
                    SmolStr::new_static("")
                },
                None,
            );

            let chart_node = ctx.mount_chart(
                plot_box,
                ChartContent::default(),
                LayoutStyle::default().fill(),
            );
            ctx.window.set_pointer_transparent(chart_node, true);

            let live_chart_node = is_main.then(|| {
                let live = ctx.mount_chart(
                    plot_box,
                    ChartContent::default(),
                    LayoutStyle::default().absolute().inset_all(px(0.0)),
                );
                ctx.window.set_pointer_transparent(live, true);
                live
            });

            let crosshair_v = ctx.mount_box(
                plot_box,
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
                plot_box,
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
                plot_box,
                LayoutStyle::default()
                    .absolute()
                    .inset_all(px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(legend_layer, true);

            let legend = if is_main {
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

                let ohlcv_nodes = std::array::from_fn(|_| {
                    let n = ctx.mount_text_styled(
                        ohlcv_row,
                        "",
                        legend_ts.clone(),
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
                        legend_ts.clone(),
                        LayoutStyle::default().flex_shrink(0.0).display_none(),
                    );
                    ctx.window.set_pointer_transparent(n, true);
                    n
                });

                PaneLegendDom::Main(Box::new(MainLegendDom {
                    ohlcv_row,
                    ohlcv_nodes,
                    ohlcv_colors: [None; 7],
                    overlay_row,
                    overlay_nodes,
                    overlay_colors: [None; OVERLAY_LEGEND_SLOTS],
                    overlay_active_count: 0,
                }))
            } else {
                let sub_row = ctx.mount_box(
                    legend_layer,
                    LayoutStyle::default()
                        .row()
                        .absolute()
                        .inset_xy(px(8.0), px(2.0))
                        .align_center()
                        .gap(px(8.0), px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                ctx.window.set_pointer_transparent(sub_row, true);
                let nodes: [NodeId; SUB_LEGEND_TOKENS] = std::array::from_fn(|_| {
                    let n = ctx.mount_text_styled(
                        sub_row,
                        "",
                        legend_ts.clone(),
                        LayoutStyle::default().flex_shrink(0.0).display_none(),
                    );
                    ctx.window.set_pointer_transparent(n, true);
                    n
                });
                PaneLegendDom::Sub(Box::new(SubLegendDom {
                    nodes,
                    colors: [None; SUB_LEGEND_TOKENS],
                    active_count: 0,
                }))
            };

            let action_bar = ctx.mount_box(
                plot_wrapper,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_right_top(px(6.0), px(4.0))
                    .align_center()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.set_local_layer(action_bar, LocalLayer::Hud);
            ctx.window.set_pointer_transparent(action_bar, true);

            let group_vis = VisualStyle::default()
                .with_background(blend_over(p.glass_floating, p.canvas))
                .with_radius(ctx.theme.radius.base)
                .with_shadow(p.shadow_tooltip);

            let hover_actions = if is_main {
                None
            } else {
                let container = ctx.mount_box(
                    action_bar,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .padding(LogicalEdges::xy(px(2.0), px(0.0))),
                    group_vis.clone(),
                );
                let _ = ctx.window.set_inherited_patch(
                    container,
                    InheritedPatch {
                        visible: InheritValue::Value(false),
                        ..Default::default()
                    },
                );

                let pe_up = Rc::clone(&pane_events);
                let move_up = IconButton::new(IconName::ChevronUp, move_up_label.clone())
                    .size(ControlSize::Xs)
                    .style(IconButtonStyle::TintOnly)
                    .icon_size(px(12.0))
                    .tooltip(move_up_label.clone())
                    .mount_with_nodes(ctx, container, move || {
                        pe_up
                            .borrow_mut()
                            .push(PaneOverlayEvent::MoveSubplot(slot, -1));
                    });
                let _ = ctx
                    .window
                    .set_layout_style(move_up.button, action_icon_layout(false));

                let pe_dn = Rc::clone(&pane_events);
                let move_down = IconButton::new(IconName::ChevronDown, move_down_label.clone())
                    .size(ControlSize::Xs)
                    .style(IconButtonStyle::TintOnly)
                    .icon_size(px(12.0))
                    .tooltip(move_down_label.clone())
                    .mount_with_nodes(ctx, container, move || {
                        pe_dn
                            .borrow_mut()
                            .push(PaneOverlayEvent::MoveSubplot(slot, 1));
                    });
                let _ = ctx
                    .window
                    .set_layout_style(move_down.button, action_icon_layout(false));

                let pe_cl = Rc::clone(&pane_events);
                let close = IconButton::new(IconName::Trash, close_label.clone())
                    .size(ControlSize::Xs)
                    .style(IconButtonStyle::TintOnly)
                    .icon_size(px(12.0))
                    .tooltip(close_label.clone())
                    .mount_with_nodes(ctx, container, move || {
                        pe_cl
                            .borrow_mut()
                            .push(PaneOverlayEvent::CloseSubplot(slot));
                    });
                let _ = ctx
                    .window
                    .set_layout_style(close.button, action_icon_layout(true));

                Some(HoverActionsDom {
                    container,
                    move_up,
                    move_down,
                    close,
                    can_move_up: false,
                    can_move_down: false,
                    visible: false,
                })
            };

            let auto_y_panel = ctx.mount_box(action_bar, auto_y_panel_layout(false), group_vis);
            let pe_auto = Rc::clone(&pane_events);
            let auto_y_btn = IconButton::new(IconName::LightningA, reset_y_label.clone())
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .icon_size(px(12.0))
                .tooltip(reset_y_label.clone())
                .mount_with_nodes(ctx, auto_y_panel, move || {
                    pe_auto
                        .borrow_mut()
                        .push(PaneOverlayEvent::ResetAutoY(slot));
                });
            let _ = ctx
                .window
                .set_layout_style(auto_y_btn.button, action_icon_layout(true));
            ctx.window.set_a11y_value(
                auto_y_btn.button,
                Some(SmolStr::new_static(if is_main { "MAIN" } else { "" })),
            );

            let yaxis_divider = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(p.divider),
            );

            let yaxis_box = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .column()
                    .width(px(Y_AXIS_WIDTH))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            ctx.set_cursor(yaxis_box, Cursor::ResizeNs);

            let mut tick_y_ts = legend_text_style(&ctx.theme, p.text_primary);
            tick_y_ts.align = TextAlign::Start;
            let y_tick_nodes = std::array::from_fn(|_| {
                let n = ctx.mount_text_styled(
                    yaxis_box,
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

            let badges = if is_main {
                let last_price_box = ctx.mount_box(
                    yaxis_box,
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
                        .with_radius(ctx.theme.radius.base),
                );
                ctx.window.set_pointer_transparent(last_price_box, true);
                ctx.set_local_layer(last_price_box, LocalLayer::Raised);

                let mut pill_ts = legend_text_style(&ctx.theme, p.on_accent);
                pill_ts.font_weight = 600;
                let last_price_text = ctx.mount_text_styled(
                    last_price_box,
                    "",
                    pill_ts,
                    LayoutStyle::default().width_percent(1.0),
                );
                ctx.window.set_pointer_transparent(last_price_text, true);

                let cd_ts = compact_numeric_style(&ctx.theme, p.on_accent.with_opacity(0.9));
                let countdown_text = ctx.mount_text_styled(
                    last_price_box,
                    "",
                    cd_ts,
                    LayoutStyle::default().width_percent(1.0).display_none(),
                );
                ctx.window.set_pointer_transparent(countdown_text, true);

                PaneBadgeDom::Main {
                    last_price_box,
                    last_price_shown: false,
                    last_price_y: f32::NAN,
                    last_price_bg: None,
                    last_price_text,
                    countdown_text,
                    countdown_visible: false,
                }
            } else {
                let mut badge_ts = compact_numeric_style(&ctx.theme, p.on_accent);
                badge_ts.font_weight = 600;
                let sub_badges = std::array::from_fn(|_| {
                    let box_node = ctx.mount_box(
                        yaxis_box,
                        LayoutStyle::default()
                            .row()
                            .absolute()
                            .inset_xy(px(2.0), px(0.0))
                            .width(px(Y_AXIS_WIDTH - 4.0))
                            .height(px(SUB_BADGE_HEIGHT))
                            .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                            .align_center()
                            .display_none(),
                        VisualStyle::default()
                            .with_background(p.control)
                            .with_radius(ctx.theme.radius.base),
                    );
                    ctx.window.set_pointer_transparent(box_node, true);
                    ctx.set_local_layer(box_node, LocalLayer::Raised);

                    let text_node = ctx.mount_text_styled(
                        box_node,
                        "",
                        badge_ts.clone(),
                        LayoutStyle::default().width_percent(1.0),
                    );
                    ctx.window.set_pointer_transparent(text_node, true);

                    SubBadgeDom {
                        box_node,
                        text_node,
                        y: f32::NAN,
                        bg: None,
                        fg: None,
                    }
                });
                PaneBadgeDom::Sub {
                    badges: Box::new(sub_badges),
                }
            };

            let hover_y_pill = ctx.mount_box(
                yaxis_box,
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
                    .with_radius(ctx.theme.radius.base),
            );
            ctx.window.set_pointer_transparent(hover_y_pill, true);
            ctx.set_local_layer(hover_y_pill, LocalLayer::Overlay);
            ctx.window
                .set_motion_scalar(hover_y_pill, PropertyKind::Opacity, 0.0);

            let hover_y_text = ctx.mount_text_styled(
                hover_y_pill,
                "",
                legend_text_style(&ctx.theme, p.text_primary),
                LayoutStyle::default().width_percent(1.0),
            );
            ctx.window.set_pointer_transparent(hover_y_text, true);

            panes_vec.push(PaneDomSlot {
                row,
                plot_box,
                chart_node,
                live_chart_node,
                crosshair_v,
                crosshair_h,
                legend,
                auto_y_panel,
                auto_y_btn,
                auto_y_shown: false,
                hover_actions,
                yaxis_divider,
                yaxis_box,
                y_tick_nodes,
                y_tick_y: [f32::NAN; PANE_Y_TICK_POOL],
                y_tick_occluded: [false; PANE_Y_TICK_POOL],
                badges,
                hover_y_pill,
                hover_y_text,
                pane_id: None,
                visible: false,
                height: f32::NAN,
                is_last: false,
            });
        }
        let panes: [PaneDomSlot; MAX_PANES] = panes_vec.try_into().ok().expect("fixed pane slots");

        let mut splitters_vec = Vec::with_capacity(MAX_SPLITTERS);
        for idx in 0..MAX_SPLITTERS {
            let handle = ctx.mount_box(
                panes_stack,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width_percent(1.0)
                    .height(px(SPLITTER_HIT_HEIGHT))
                    .display_none(),
                VisualStyle::default(),
            );
            ctx.set_cursor(handle, Cursor::RowResize);
            ctx.set_local_layer(handle, LocalLayer::Overlay);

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
                        Propagation::Stop
                    }
                    RoutedEvent::PointerLeave => {
                        ev_q.borrow_mut().push(SplitterEvent::Hover(idx, false));
                        Propagation::Stop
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
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                    | RoutedEvent::PointerCancel => {
                        ev_q.borrow_mut().push(SplitterEvent::Up(idx));
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                });

            splitters_vec.push(SplitterDomSlot {
                handle,
                base_line,
                accent_line,
                hovered: false,
                active: false,
                y: f32::NAN,
            });
        }
        let splitters: [SplitterDomSlot; MAX_SPLITTERS] =
            splitters_vec.try_into().ok().expect("fixed splitter slots");

        let mut tick_x_ts = legend_text_style(&ctx.theme, p.text_primary);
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
                .with_radius(ctx.theme.radius.base),
        );
        ctx.window.set_pointer_transparent(hover_x_pill, true);
        ctx.set_local_layer(hover_x_pill, LocalLayer::Overlay);
        ctx.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);

        let mut hx_ts = legend_text_style(&ctx.theme, p.text_primary);
        hx_ts.align = TextAlign::Center;
        let hover_x_text = ctx.mount_text_styled(
            hover_x_pill,
            "",
            hx_ts,
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_x_text, true);

        Self {
            panes,
            splitters,
            splitter_dragging: None,
            active_pane_count: 0,
            active_crosshair_slot: None,
            hovered_wrapper_slot: None,
            x_tick_nodes,
            x_tick_x: [f32::NAN; X_TICK_POOL],
            hover_x_pill,
            hover_x_text,
        }
    }

    pub fn pane_plot_node(&self, slot: usize) -> NodeId {
        self.panes[slot].plot_box
    }

    pub fn pane_yaxis_node(&self, slot: usize) -> NodeId {
        self.panes[slot].yaxis_box
    }

    pub fn pane_row_node(&self, slot: usize) -> NodeId {
        self.panes[slot].row
    }

    pub fn splitter_node(&self, index: usize) -> Option<NodeId> {
        self.splitters.get(index).map(|s| s.handle)
    }

    pub fn splitter_accent_node(&self, index: usize) -> Option<NodeId> {
        self.splitters.get(index).map(|s| s.accent_line)
    }

    pub fn set_splitter_hovered(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        index: usize,
        hovered: bool,
    ) {
        if index >= MAX_SPLITTERS {
            return;
        }
        self.splitters[index].hovered = hovered;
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
            && i < MAX_SPLITTERS
        {
            self.sync_splitter_visual(window, theme, i);
        }
        if let Some(i) = dragging
            && i < MAX_SPLITTERS
        {
            self.sync_splitter_visual(window, theme, i);
        }
    }

    fn sync_splitter_visual(&mut self, window: &mut Window, theme: &Theme, index: usize) {
        let sp = &mut self.splitters[index];
        let want_active = sp.hovered || self.splitter_dragging == Some(index);
        if sp.active == want_active {
            return;
        }
        sp.active = want_active;
        let line = sp.accent_line;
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

    pub fn hovered_wrapper_slot(&self) -> Option<usize> {
        self.hovered_wrapper_slot
    }

    pub fn sync_wrapper_hover(&mut self, window: &mut Window, hovered_slot: Option<usize>) {
        let next = hovered_slot.filter(|&s| s > 0 && s < self.active_pane_count);
        if self.hovered_wrapper_slot == next {
            return;
        }
        if let Some(prev) = self.hovered_wrapper_slot
            && let Some(ha) = &mut self.panes[prev].hover_actions
            && ha.visible
        {
            ha.visible = false;
            let _ = window.set_inherited_patch(
                ha.container,
                InheritedPatch {
                    visible: InheritValue::Value(false),
                    ..Default::default()
                },
            );
        }
        if let Some(slot) = next
            && let Some(ha) = &mut self.panes[slot].hover_actions
            && !ha.visible
        {
            ha.visible = true;
            let _ = window.set_inherited_patch(
                ha.container,
                InheritedPatch {
                    visible: InheritValue::Value(true),
                    ..Default::default()
                },
            );
        }
        self.hovered_wrapper_slot = next;
    }

    pub fn apply_theme_and_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        let p = ctx.theme.palette;
        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let div_vis = VisualStyle::default().with_background(p.divider);
        let accent_vis = VisualStyle::default().with_background(p.accent);
        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(ctx.theme.radius.base);
        let group_vis = VisualStyle::default()
            .with_background(blend_over(p.glass_floating, p.canvas))
            .with_radius(ctx.theme.radius.base)
            .with_shadow(p.shadow_tooltip);
        let neutral_tint = IconTintColors::neutral(&ctx.theme);

        let chart_label = lang.text("widget.candlestick.chart");
        let reset_y_label = lang.text("widget.candlestick.axis_reset_y");
        let move_up_label = lang.text("widget.candlestick.pane_move_up");
        let move_down_label = lang.text("widget.candlestick.pane_move_down");
        let close_label = lang.text("widget.candlestick.pane_close");

        for (slot, pane) in self.panes.iter_mut().enumerate() {
            let _ = ctx
                .window
                .set_visual_style(pane.crosshair_v, ch_vis.clone());
            let _ = ctx
                .window
                .set_visual_style(pane.crosshair_h, ch_vis.clone());
            let _ = ctx
                .window
                .set_visual_style(pane.yaxis_divider, div_vis.clone());
            let _ = ctx
                .window
                .set_visual_style(pane.hover_y_pill, pill_vis.clone());
            ctx.window.set_text_color(pane.hover_y_text, p.text_primary);
            for &n in &pane.y_tick_nodes {
                ctx.window.set_text_color(n, p.text_primary);
            }

            if slot == 0 {
                ctx.window
                    .set_a11y_label(pane.plot_box, chart_label.clone());
            }
            let _ = ctx
                .window
                .set_visual_style(pane.auto_y_panel, group_vis.clone());
            ctx.window
                .set_a11y_label(pane.auto_y_btn.button, reset_y_label.clone());
            ctx.window
                .set_tooltip(pane.auto_y_btn.button, Some(reset_y_label.clone()));
            ctx.window.set_state_style(
                pane.auto_y_btn.icon,
                icon_tint_state_style(&ctx.theme, pane.auto_y_btn.button, neutral_tint),
            );

            if let Some(ha) = &mut pane.hover_actions {
                let _ = ctx.window.set_visual_style(ha.container, group_vis.clone());
                ctx.window
                    .set_a11y_label(ha.move_up.button, move_up_label.clone());
                ctx.window
                    .set_tooltip(ha.move_up.button, Some(move_up_label.clone()));
                ctx.window.set_state_style(
                    ha.move_up.icon,
                    icon_tint_state_style(&ctx.theme, ha.move_up.button, neutral_tint),
                );
                ctx.window
                    .set_a11y_label(ha.move_down.button, move_down_label.clone());
                ctx.window
                    .set_tooltip(ha.move_down.button, Some(move_down_label.clone()));
                ctx.window.set_state_style(
                    ha.move_down.icon,
                    icon_tint_state_style(&ctx.theme, ha.move_down.button, neutral_tint),
                );
                ctx.window
                    .set_a11y_label(ha.close.button, close_label.clone());
                ctx.window
                    .set_tooltip(ha.close.button, Some(close_label.clone()));
                ctx.window.set_state_style(
                    ha.close.icon,
                    icon_tint_state_style(&ctx.theme, ha.close.button, neutral_tint),
                );
            }

            match &mut pane.legend {
                PaneLegendDom::Main(main) => {
                    main.ohlcv_colors = [None; 7];
                    main.overlay_colors = [None; OVERLAY_LEGEND_SLOTS];
                }
                PaneLegendDom::Sub(sub) => {
                    sub.colors = [None; SUB_LEGEND_TOKENS];
                }
            }
            match &mut pane.badges {
                PaneBadgeDom::Main { last_price_bg, .. } => {
                    *last_price_bg = None;
                }
                PaneBadgeDom::Sub { badges } => {
                    for b in badges.iter_mut() {
                        b.bg = None;
                        b.fg = None;
                    }
                }
            }
        }

        for sp in &self.splitters {
            let _ = ctx.window.set_visual_style(sp.base_line, div_vis.clone());
            let _ = ctx
                .window
                .set_visual_style(sp.accent_line, accent_vis.clone());
        }

        for &n in &self.x_tick_nodes {
            ctx.window.set_text_color(n, p.text_primary);
        }
        let _ = ctx.window.set_visual_style(self.hover_x_pill, pill_vis);
        ctx.window.set_text_color(self.hover_x_text, p.text_primary);
    }

    pub fn hide_all(&mut self, window: &mut Window, keep_empty_frame: bool) {
        self.active_crosshair_slot = None;
        self.hovered_wrapper_slot = None;
        self.splitter_dragging = None;

        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
        for i in 0..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.x_tick_nodes[i], LayoutStyle::default().display_none());
            }
        }

        for (slot, pane) in self.panes.iter_mut().enumerate() {
            window.set_chart(pane.chart_node, ChartContent::default());
            if let Some(live) = pane.live_chart_node {
                window.set_chart(live, ChartContent::default());
            }
            window.set_motion_scalar(pane.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(pane.crosshair_h, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(pane.hover_y_pill, PropertyKind::Opacity, 0.0);

            if pane.auto_y_shown {
                pane.auto_y_shown = false;
                let _ = window.set_layout_style(pane.auto_y_panel, auto_y_panel_layout(false));
            }
            if let Some(ha) = &mut pane.hover_actions
                && ha.visible
            {
                ha.visible = false;
                let _ = window.set_inherited_patch(
                    ha.container,
                    InheritedPatch {
                        visible: InheritValue::Value(false),
                        ..Default::default()
                    },
                );
            }

            match &mut pane.legend {
                PaneLegendDom::Main(main) => {
                    window.set_motion_scalar(main.ohlcv_row, PropertyKind::Opacity, 0.0);
                    window.set_motion_scalar(main.overlay_row, PropertyKind::Opacity, 0.0);
                }
                PaneLegendDom::Sub(sub) => {
                    if sub.active_count > 0 {
                        sub.active_count = 0;
                        for &n in sub.nodes.iter() {
                            let _ = window.set_layout_style(
                                n,
                                LayoutStyle::default().flex_shrink(0.0).display_none(),
                            );
                        }
                    }
                }
            }

            for i in 0..PANE_Y_TICK_POOL {
                if pane.y_tick_y[i].is_finite() {
                    pane.y_tick_y[i] = f32::NAN;
                    let _ = window.set_layout_style(
                        pane.y_tick_nodes[i],
                        LayoutStyle::default().display_none(),
                    );
                }
                if pane.y_tick_occluded[i] {
                    pane.y_tick_occluded[i] = false;
                    window.set_motion_scalar(pane.y_tick_nodes[i], PropertyKind::Opacity, 1.0);
                }
            }

            match &mut pane.badges {
                PaneBadgeDom::Main {
                    last_price_box,
                    last_price_shown,
                    last_price_y,
                    ..
                } => {
                    if *last_price_shown || last_price_y.is_finite() {
                        *last_price_shown = false;
                        *last_price_y = f32::NAN;
                        window.set_motion_scalar(*last_price_box, PropertyKind::TranslateY, 0.0);
                        let _ = window.set_layout_style(
                            *last_price_box,
                            LayoutStyle::default().display_none(),
                        );
                    }
                }
                PaneBadgeDom::Sub { badges } => {
                    for b in badges.iter_mut() {
                        if b.y.is_finite() {
                            b.y = f32::NAN;
                            let _ = window.set_layout_style(
                                b.box_node,
                                LayoutStyle::default().display_none(),
                            );
                        }
                    }
                }
            }

            let show_slot = keep_empty_frame && slot == 0;
            if show_slot {
                if !pane.visible || !pane.is_last || pane.height.is_finite() {
                    pane.visible = true;
                    pane.is_last = true;
                    pane.height = f32::NAN;
                    let _ = window.set_layout_style(pane.row, pane_row_layout_flex());
                }
            } else if pane.visible {
                pane.visible = false;
                pane.is_last = false;
                pane.height = f32::NAN;
                let _ = window.set_layout_style(pane.row, LayoutStyle::default().display_none());
            }
        }

        for sp in &mut self.splitters {
            if sp.y.is_finite() {
                sp.y = f32::NAN;
                let _ = window.set_layout_style(sp.handle, LayoutStyle::default().display_none());
            }
            sp.hovered = false;
            sp.active = false;
            window.set_motion_scalar(sp.accent_line, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(sp.accent_line, PropertyKind::ScaleY, 1.0);
        }

        self.active_pane_count = usize::from(keep_empty_frame);
    }

    pub fn sync_pane_layout(
        &mut self,
        window: &mut Window,
        layout: &PaneLayout,
        viewport: &ChartViewport,
        has_data: bool,
    ) {
        self.active_pane_count = layout.count;
        if let Some(h) = self.hovered_wrapper_slot
            && h >= layout.count
        {
            self.sync_wrapper_hover(window, None);
        }

        for slot in 0..MAX_PANES {
            let pane_dom = &mut self.panes[slot];
            if slot < layout.count {
                let rect = layout.panes[slot];
                let is_last = slot + 1 == layout.count;
                let need_row_layout = !pane_dom.visible
                    || pane_dom.is_last != is_last
                    || (!is_last && (pane_dom.height - rect.height).abs() > 0.25);
                if need_row_layout {
                    pane_dom.visible = true;
                    pane_dom.is_last = is_last;
                    pane_dom.height = rect.height;
                    let style = if is_last {
                        pane_row_layout_flex()
                    } else {
                        pane_row_layout_fixed(rect.height)
                    };
                    let _ = window.set_layout_style(pane_dom.row, style);
                } else {
                    pane_dom.height = rect.height;
                }

                if pane_dom.pane_id != Some(rect.pane) {
                    pane_dom.pane_id = Some(rect.pane);
                    let code = SmolStr::new_static(rect.pane.code());
                    if slot > 0 {
                        window.set_a11y_label(pane_dom.plot_box, code.clone());
                    }
                    window.set_a11y_value(pane_dom.auto_y_btn.button, Some(code.clone()));
                    if let Some(ha) = &pane_dom.hover_actions {
                        window.set_a11y_value(ha.move_up.button, Some(code.clone()));
                        window.set_a11y_value(ha.move_down.button, Some(code.clone()));
                        window.set_a11y_value(ha.close.button, Some(code));
                    }
                }

                let want_auto = has_data && viewport.has_manual_y(rect.pane);
                if pane_dom.auto_y_shown != want_auto {
                    pane_dom.auto_y_shown = want_auto;
                    let _ = window
                        .set_layout_style(pane_dom.auto_y_panel, auto_y_panel_layout(want_auto));
                }

                if let Some(ha) = &mut pane_dom.hover_actions {
                    let can_up = slot > 1;
                    let can_down = slot + 1 < layout.count;
                    if ha.can_move_up != can_up {
                        ha.can_move_up = can_up;
                        let _ =
                            window.set_layout_style(ha.move_up.button, action_icon_layout(can_up));
                    }
                    if ha.can_move_down != can_down {
                        ha.can_move_down = can_down;
                        let _ = window
                            .set_layout_style(ha.move_down.button, action_icon_layout(can_down));
                    }
                }
            } else if pane_dom.visible {
                pane_dom.visible = false;
                pane_dom.is_last = false;
                pane_dom.height = f32::NAN;
                pane_dom.pane_id = None;
                window.set_chart(pane_dom.chart_node, ChartContent::default());
                if let Some(live) = pane_dom.live_chart_node {
                    window.set_chart(live, ChartContent::default());
                }
                window.set_motion_scalar(pane_dom.crosshair_v, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(pane_dom.crosshair_h, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(pane_dom.hover_y_pill, PropertyKind::Opacity, 0.0);
                if pane_dom.auto_y_shown {
                    pane_dom.auto_y_shown = false;
                    let _ =
                        window.set_layout_style(pane_dom.auto_y_panel, auto_y_panel_layout(false));
                }
                if let Some(ha) = &mut pane_dom.hover_actions
                    && ha.visible
                {
                    ha.visible = false;
                    let _ = window.set_inherited_patch(
                        ha.container,
                        InheritedPatch {
                            visible: InheritValue::Value(false),
                            ..Default::default()
                        },
                    );
                }
                let _ =
                    window.set_layout_style(pane_dom.row, LayoutStyle::default().display_none());
            }
        }

        for div_idx in 0..MAX_SPLITTERS {
            let sp = &mut self.splitters[div_idx];
            if div_idx < layout.divider_count {
                let dy = (layout.dividers[div_idx].y - SPLITTER_HIT_HEIGHT * 0.5)
                    .max(0.0)
                    .round();
                if sp.y != dy {
                    sp.y = dy;
                    let _ = window.set_layout_style(
                        sp.handle,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(0.0), px(dy))
                            .width_percent(1.0)
                            .height(px(SPLITTER_HIT_HEIGHT)),
                    );
                }
            } else if sp.y.is_finite() {
                sp.y = f32::NAN;
                sp.hovered = false;
                sp.active = false;
                window.set_motion_scalar(sp.accent_line, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(sp.accent_line, PropertyKind::ScaleY, 1.0);
                let _ = window.set_layout_style(sp.handle, LayoutStyle::default().display_none());
            }
        }
    }

    pub fn sync_auto_y_buttons(
        &mut self,
        window: &mut Window,
        layout: &PaneLayout,
        viewport: &ChartViewport,
        has_data: bool,
    ) {
        for slot in 0..layout.count {
            let pane_dom = &mut self.panes[slot];
            let want_auto = has_data && viewport.has_manual_y(layout.panes[slot].pane);
            if pane_dom.auto_y_shown != want_auto {
                pane_dom.auto_y_shown = want_auto;
                let _ =
                    window.set_layout_style(pane_dom.auto_y_panel, auto_y_panel_layout(want_auto));
            }
        }
    }

    pub fn main_last_price_box_node(&self) -> NodeId {
        match &self.panes[0].badges {
            PaneBadgeDom::Main { last_price_box, .. } => *last_price_box,
            PaneBadgeDom::Sub { .. } => unreachable!("slot 0 is main pane"),
        }
    }

    pub fn sync_main_live_scene(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        live_content: ChartContent,
        last_price_marker: Option<&LastPriceMarker>,
        pane_h: f32,
        countdown: Option<&str>,
    ) {
        let pane_dom = &mut self.panes[0];
        if let Some(live_node) = pane_dom.live_chart_node {
            window.set_chart(live_node, live_content);
        }
        let occ_span = sync_main_last_price_badge(
            window,
            theme,
            &mut pane_dom.badges,
            last_price_marker,
            pane_h,
            countdown,
        );
        sync_main_y_tick_occlusion(
            window,
            &pane_dom.y_tick_nodes,
            &pane_dom.y_tick_y,
            &mut pane_dom.y_tick_occluded,
            occ_span,
        );
    }

    pub fn sync_pane_scene(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        slot: usize,
        scene: PaneSceneOutput,
        pane_h: f32,
        countdown: Option<&str>,
    ) {
        let pane_dom = &mut self.panes[slot];
        window.set_chart(pane_dom.chart_node, scene.content);
        if let Some(live_node) = pane_dom.live_chart_node {
            window.set_chart(live_node, scene.live_content.unwrap_or_default());
        }

        let mut occupied_spans: [(f32, f32); MAX_INDICATOR_LINES] =
            [(0.0, 0.0); MAX_INDICATOR_LINES];
        let mut occupied_count = 0usize;
        let is_main_slot = matches!(pane_dom.badges, PaneBadgeDom::Main { .. });
        let main_occ_span = if is_main_slot {
            sync_main_last_price_badge(
                window,
                theme,
                &mut pane_dom.badges,
                scene.last_price_marker.as_ref(),
                pane_h,
                countdown,
            )
        } else {
            if let PaneBadgeDom::Sub { badges } = &mut pane_dom.badges {
                let used = scene.sub_value_badges.len().min(MAX_INDICATOR_LINES);
                for (i, badge) in scene.sub_value_badges.iter().enumerate().take(used) {
                    let dom = &mut badges[i];
                    if dom.bg != Some(badge.bg) {
                        dom.bg = Some(badge.bg);
                        let _ = window.set_visual_style(
                            dom.box_node,
                            VisualStyle::default()
                                .with_background(badge.bg)
                                .with_radius(theme.radius.base),
                        );
                    }
                    if dom.fg != Some(badge.fg) {
                        dom.fg = Some(badge.fg);
                        window.set_text_color(dom.text_node, badge.fg);
                    }
                    window.set_text(dom.text_node, badge.label.clone());
                    let ty = (badge.y_placed - SUB_BADGE_HEIGHT * 0.5)
                        .clamp(0.0, (pane_h - SUB_BADGE_HEIGHT).max(0.0))
                        .round();
                    occupied_spans[occupied_count] = (ty - 1.0, ty + SUB_BADGE_HEIGHT + 1.0);
                    occupied_count += 1;
                    if dom.y != ty {
                        dom.y = ty;
                        let _ = window.set_layout_style(
                            dom.box_node,
                            LayoutStyle::default()
                                .row()
                                .absolute()
                                .inset_xy(px(2.0), px(ty))
                                .width(px(Y_AXIS_WIDTH - 4.0))
                                .height(px(SUB_BADGE_HEIGHT))
                                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                                .align_center(),
                        );
                    }
                }
                for dom in badges.iter_mut().skip(used) {
                    if dom.y.is_finite() {
                        dom.y = f32::NAN;
                        let _ = window
                            .set_layout_style(dom.box_node, LayoutStyle::default().display_none());
                    }
                }
            }
            None
        };

        let mut used_y = 0usize;
        for tick in &scene.y_ticks {
            if used_y >= PANE_Y_TICK_POOL {
                break;
            }
            let ty = (tick.y - 7.5).clamp(0.0, (pane_h - 15.0).max(0.0)).round();
            if !is_main_slot {
                let tick_bot = ty + 15.0;
                let occluded = occupied_spans[..occupied_count]
                    .iter()
                    .any(|&(b_top, b_bot)| ty < b_bot && tick_bot > b_top);
                if occluded {
                    continue;
                }
            }
            let node = pane_dom.y_tick_nodes[used_y];
            window.set_text(node, tick.label.clone());
            if pane_dom.y_tick_y[used_y] != ty {
                pane_dom.y_tick_y[used_y] = ty;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(6.0), px(ty))
                        .width(px(Y_AXIS_WIDTH - 8.0)),
                );
            }
            used_y += 1;
        }
        for i in used_y..PANE_Y_TICK_POOL {
            if pane_dom.y_tick_y[i].is_finite() {
                pane_dom.y_tick_y[i] = f32::NAN;
                let _ = window.set_layout_style(
                    pane_dom.y_tick_nodes[i],
                    LayoutStyle::default().display_none(),
                );
            }
            if pane_dom.y_tick_occluded[i] {
                pane_dom.y_tick_occluded[i] = false;
                window.set_motion_scalar(pane_dom.y_tick_nodes[i], PropertyKind::Opacity, 1.0);
            }
        }
        if is_main_slot {
            sync_main_y_tick_occlusion(
                window,
                &pane_dom.y_tick_nodes,
                &pane_dom.y_tick_y,
                &mut pane_dom.y_tick_occluded,
                main_occ_span,
            );
        }
    }

    pub fn sync_x_ticks(&mut self, window: &mut Window, x_ticks: &[XTick], plot_w: f32) {
        let mut used_x = 0usize;
        let mut last_placed_x = f32::NEG_INFINITY;
        for tick in x_ticks {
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
    }

    pub fn update_countdown(&mut self, window: &mut Window, countdown: Option<&str>) {
        if let PaneBadgeDom::Main {
            countdown_text,
            countdown_visible,
            ..
        } = &mut self.panes[0].badges
        {
            sync_countdown_node(window, *countdown_text, countdown_visible, countdown);
        }
    }

    pub fn sync_crosshair(
        &mut self,
        window: &mut Window,
        crosshair: Option<&CrosshairOutput>,
        layout: &PaneLayout,
        plot_w: f32,
    ) {
        let Some(ch) = crosshair else {
            for pane in self.panes.iter().take(self.active_pane_count) {
                window.set_motion_scalar(pane.crosshair_v, PropertyKind::Opacity, 0.0);
            }
            if let Some(prev) = self.active_crosshair_slot.take() {
                window.set_motion_scalar(self.panes[prev].crosshair_h, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(self.panes[prev].hover_y_pill, PropertyKind::Opacity, 0.0);
            }
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            return;
        };

        let dpr = window.scale().value().max(1.0);
        let vx = snap_physical(ch.snapped_x, dpr);

        for pane in self.panes.iter().take(layout.count) {
            let cv = pane.crosshair_v;
            window.set_motion_scalar(cv, PropertyKind::TranslateX, vx);
            window.set_motion_scalar(cv, PropertyKind::Opacity, 1.0);
        }

        if let Some(prev) = self.active_crosshair_slot
            && prev != ch.hovered_slot
        {
            window.set_motion_scalar(self.panes[prev].crosshair_h, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.panes[prev].hover_y_pill, PropertyKind::Opacity, 0.0);
        }
        self.active_crosshair_slot = Some(ch.hovered_slot);

        let pane_h = layout.panes[ch.hovered_slot].height;
        let cy = snap_physical(ch.cursor_y_local, dpr);
        let target = &self.panes[ch.hovered_slot];
        window.set_motion_scalar(target.crosshair_h, PropertyKind::TranslateY, cy);
        window.set_motion_scalar(target.crosshair_h, PropertyKind::Opacity, 1.0);

        let hy = snap_clamped_physical(
            ch.cursor_y_local - PILL_HEIGHT * 0.5,
            (pane_h - PILL_HEIGHT).max(0.0),
            dpr,
        );
        window.set_text(target.hover_y_text, ch.y_label.clone());
        window.set_motion_scalar(target.hover_y_pill, PropertyKind::TranslateY, hy);
        window.set_motion_scalar(target.hover_y_pill, PropertyKind::Opacity, 1.0);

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
        layout: &PaneLayout,
        index: Option<usize>,
        price_decimals: usize,
    ) {
        let Some(idx) = index.or_else(|| store.len().checked_sub(1)) else {
            if let PaneLegendDom::Main(main) = &self.panes[0].legend {
                window.set_motion_scalar(main.ohlcv_row, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(main.overlay_row, PropertyKind::Opacity, 0.0);
            }
            return;
        };
        let Some(pt) = store.point_at(idx) else {
            return;
        };

        let p = theme.palette;
        let dir_col = theme.market_color(pt.is_up());

        if let PaneLegendDom::Main(main) = &mut self.panes[0].legend {
            let MainLegendDom {
                ohlcv_row,
                ohlcv_nodes,
                ohlcv_colors,
                overlay_row,
                overlay_nodes,
                overlay_colors,
                overlay_active_count,
            } = main.as_mut();
            window.set_motion_scalar(*ohlcv_row, PropertyKind::Opacity, 1.0);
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
                window.set_text(ohlcv_nodes[i], texts[i].clone());
                set_cached_text_color(window, ohlcv_nodes[i], &mut ohlcv_colors[i], colors[i]);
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
                    let n = overlay_nodes[ov_used];
                    window.set_text(n, label);
                    set_cached_text_color(
                        window,
                        n,
                        &mut overlay_colors[ov_used],
                        indicator_color(theme, s.color_index),
                    );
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
                    let n = overlay_nodes[ov_used];
                    window.set_text(n, label);
                    set_cached_text_color(
                        window,
                        n,
                        &mut overlay_colors[ov_used],
                        indicator_color(theme, s.color_index),
                    );
                    ov_used += 1;
                }
            }
            if ov_used != *overlay_active_count {
                *overlay_active_count = ov_used;
                for (i, &node) in overlay_nodes.iter().enumerate().take(OVERLAY_LEGEND_SLOTS) {
                    let lay = if i < ov_used {
                        LayoutStyle::default().flex_shrink(0.0)
                    } else {
                        LayoutStyle::default().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(node, lay);
                }
            }
            window.set_motion_scalar(
                *overlay_row,
                PropertyKind::Opacity,
                if ov_used > 0 { 1.0 } else { 0.0 },
            );
        }

        for slot in 1..layout.count {
            let Some(kind) = layout.panes[slot].pane.subplot_kind() else {
                continue;
            };
            let PaneLegendDom::Sub(sub) = &mut self.panes[slot].legend else {
                continue;
            };
            let SubLegendDom {
                nodes,
                colors,
                active_count,
            } = sub.as_mut();

            let mut tok = 0usize;
            match kind {
                IndicatorKind::Vol => {
                    set_sub_token(
                        window,
                        nodes[tok],
                        &mut colors[tok],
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
                        &mut colors[tok],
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
                                &mut colors[tok],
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
                                &mut colors[tok],
                                format_smolstr!("DEA {}", format_price(v, price_decimals.min(4))),
                                indicator_color(theme, 1),
                            );
                            tok += 1;
                        }
                        let hv = m.hist.get(idx).copied().unwrap_or(f64::NAN);
                        set_sub_token(
                            window,
                            nodes[tok],
                            &mut colors[tok],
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
                            &mut colors[tok],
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
                        &mut colors[tok],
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
                                &mut colors[tok],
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
                                &mut colors[tok],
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
                                &mut colors[tok],
                                format_smolstr!("J {v:.2}"),
                                indicator_color(theme, 2),
                            );
                            tok += 1;
                        }
                    }
                }
                IndicatorKind::Ma | IndicatorKind::Ema => {}
            }

            if tok != *active_count {
                *active_count = tok;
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

fn pane_row_layout_fixed(height: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(height))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn pane_row_layout_flex() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .flex_grow(1.0)
        .min_height(px(0.0))
        .overflow_hidden()
}

fn auto_y_panel_layout(visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .size(px(ACTION_BTN_DIM), px(ACTION_BTN_DIM))
        .align_center()
        .justify_center()
        .flex_shrink(0.0);
    if visible { base } else { base.display_none() }
}

fn action_icon_layout(visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .size(px(ACTION_BTN_DIM), px(ACTION_BTN_DIM))
        .align_center()
        .justify_center()
        .flex_shrink(0.0);
    if visible { base } else { base.display_none() }
}

fn sync_countdown_node(
    window: &mut Window,
    node: NodeId,
    visible: &mut bool,
    countdown: Option<&str>,
) {
    match countdown {
        Some(text) => {
            window.set_text(node, SmolStr::new(text));
            if !*visible {
                *visible = true;
                let _ = window.set_layout_style(node, LayoutStyle::default().width_percent(1.0));
            }
        }
        None => {
            if *visible {
                *visible = false;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default().width_percent(1.0).display_none(),
                );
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

#[inline]
fn set_cached_text_color(
    window: &mut Window,
    node: NodeId,
    cached: &mut Option<Color>,
    color: Color,
) {
    if *cached != Some(color) {
        *cached = Some(color);
        window.set_text_color(node, color);
    }
}

fn set_sub_token(
    window: &mut Window,
    node: NodeId,
    cached_color: &mut Option<Color>,
    text: SmolStr,
    color: Color,
) {
    window.set_text(node, text);
    set_cached_text_color(window, node, cached_color, color);
}

fn legend_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn compact_numeric_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn sync_main_last_price_badge(
    window: &mut Window,
    theme: &Theme,
    badges: &mut PaneBadgeDom,
    marker_opt: Option<&LastPriceMarker>,
    pane_h: f32,
    countdown: Option<&str>,
) -> Option<(f32, f32)> {
    let PaneBadgeDom::Main {
        last_price_box,
        last_price_shown,
        last_price_y,
        last_price_bg,
        last_price_text,
        countdown_text,
        countdown_visible,
    } = badges
    else {
        return None;
    };

    if let Some(marker) = marker_opt {
        let bg = theme.market_color(marker.is_up);
        if *last_price_bg != Some(bg) {
            *last_price_bg = Some(bg);
            let _ = window.set_visual_style(
                *last_price_box,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.base),
            );
        }
        window.set_text(*last_price_text, marker.label.clone());
        sync_countdown_node(window, *countdown_text, countdown_visible, countdown);
        if !*last_price_shown {
            *last_price_shown = true;
            let _ = window.set_layout_style(
                *last_price_box,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(Y_AXIS_WIDTH - 4.0))
                    .padding(LogicalEdges::xy(px(4.0), px(2.0)))
                    .gap(px(0.0), px(1.0)),
            );
        }
        let box_h = if *countdown_visible { 34.0 } else { 20.0 };
        let dpr = window.scale().value().max(1.0);
        let ty = snap_clamped_physical(marker.y - box_h * 0.5, (pane_h - box_h).max(0.0), dpr);
        if *last_price_y != ty {
            *last_price_y = ty;
            window.set_motion_scalar(*last_price_box, PropertyKind::TranslateY, ty);
        }
        Some((ty - 1.0, ty + box_h + 1.0))
    } else {
        if *last_price_shown || last_price_y.is_finite() {
            *last_price_shown = false;
            *last_price_y = f32::NAN;
            window.set_motion_scalar(*last_price_box, PropertyKind::TranslateY, 0.0);
            let _ = window.set_layout_style(*last_price_box, LayoutStyle::default().display_none());
        }
        None
    }
}

fn sync_main_y_tick_occlusion(
    window: &mut Window,
    y_tick_nodes: &[NodeId; PANE_Y_TICK_POOL],
    y_tick_y: &[f32; PANE_Y_TICK_POOL],
    y_tick_occluded: &mut [bool; PANE_Y_TICK_POOL],
    occ_span: Option<(f32, f32)>,
) {
    for i in 0..PANE_Y_TICK_POOL {
        let ty = y_tick_y[i];
        if !ty.is_finite() {
            continue;
        }
        let occ = occ_span.is_some_and(|(b_top, b_bot)| ty < b_bot && (ty + 15.0) > b_top);
        if y_tick_occluded[i] != occ {
            y_tick_occluded[i] = occ;
            window.set_motion_scalar(
                y_tick_nodes[i],
                PropertyKind::Opacity,
                if occ { 0.0 } else { 1.0 },
            );
        }
    }
}
