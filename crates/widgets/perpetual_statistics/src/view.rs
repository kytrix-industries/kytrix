use std::{
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use market_model::StatisticsTimeFrame;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, IconButton, IconButtonHandle, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        select::{Select, SelectHandle, SelectOption, SelectTone},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextStyle, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::NodeId,
};
use widget::prelude::{LanguageState, WidgetContext};

use crate::{
    config::{StatisticsViewMode, TIMEFRAMES},
    metrics::{BuiltBaseScene, HoverFrameData, HudSnapshot, MAX_HUD_TOKENS, YAxisGeometry},
    model::format_countdown,
    sync::StatisticsError,
    widget::PerpetualStatisticsMetric,
};

pub const LEFT_AXIS_WIDTH_PX: f32 = 54.0;
pub const RIGHT_AXIS_WIDTH_PX: f32 = 62.0;
pub const X_AXIS_HEIGHT_PX: f32 = 24.0;
const TIMEFRAME_SELECT_WIDTH_PX: f32 = 64.0;
const COUNTDOWN_WIDTH_PX: f32 = 40.0;
const COUNTDOWN_HIDE_PANE_WIDTH_PX: f32 = 380.0;
const LEFT_Y_TICK_POOL: usize = 8;
const RIGHT_Y_TICK_POOL: usize = 8;
const X_TICK_POOL: usize = 12;
const X_TICK_WIDTH_PX: f32 = 76.0;
const HOVER_X_PILL_WIDTH_PX: f32 = 96.0;
const PILL_HEIGHT_PX: f32 = 20.0;
const BADGE_HEIGHT_PX: f32 = 20.0;
const Y_TICK_HEIGHT_PX: f32 = 15.0;

pub(crate) static TOOLBAR_REBUILD_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub enum ViewAction {
    SelectMode(usize),
    SelectTimeframe(usize),
    TogglePriceOverlay,
    RefreshNow,
    Retry,
    JumpToLatest,
    PlotPointerMove(LogicalPoint),
    PlotPointerLeave,
    PlotPointerDown(LogicalPoint),
    PlotPointerUp,
    PlotWheel {
        position: LogicalPoint,
        delta_x: f32,
        delta_y: f32,
    },
    XAxisPointerDown {
        position: LogicalPoint,
        click_count: u8,
    },
    XAxisPointerMove(LogicalPoint),
    XAxisPointerUp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusOverlayKind {
    Hidden,
    Connecting,
    Loading,
    NoData,
    Error(StatisticsError),
}

struct HudSlotDom {
    container: NodeId,
    swatch: NodeId,
    label: NodeId,
    value: NodeId,
    active: bool,
    swatch_color: Option<Color>,
    value_color: Option<Color>,
    last_label: SmolStr,
    last_value: SmolStr,
}

pub struct StatsView<M: PerpetualStatisticsMetric> {
    body_root: NodeId,
    top_toolbar: NodeId,
    top_divider: NodeId,
    mode_seg_slot: NodeId,
    mode_seg: SegmentedControlHandle,
    timeframe_select: SelectHandle,
    price_btn: IconButtonHandle,
    countdown_box: NodeId,
    countdown_text: NodeId,
    countdown_visible: bool,
    last_countdown_text: SmolStr,
    refresh_btn: IconButtonHandle,

    left_axis_col: NodeId,
    left_axis_divider: NodeId,
    left_axis_visible: bool,
    left_y_ticks: [NodeId; LEFT_Y_TICK_POOL],
    left_y_tick_y: [f32; LEFT_Y_TICK_POOL],
    hover_left_pill: NodeId,
    hover_left_text: NodeId,
    hover_left_shown: bool,

    plot_canvas_box: NodeId,
    base_chart_node: NodeId,
    hover_chart_node: NodeId,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    crosshair_shown: bool,

    hud_bar: NodeId,
    hud_bar_visible: bool,
    hud_time_text: NodeId,
    hud_time_visible: bool,
    last_hud_time: SmolStr,
    hud_slots: [HudSlotDom; MAX_HUD_TOKENS],

    jump_latest_wrap: NodeId,
    jump_latest_panel: NodeId,
    jump_latest_btn: ButtonHandle,
    jump_latest_visible: bool,

    right_axis_divider: NodeId,
    right_y_ticks: [NodeId; RIGHT_Y_TICK_POOL],
    right_y_tick_y: [f32; RIGHT_Y_TICK_POOL],
    right_y_tick_occluded: [bool; RIGHT_Y_TICK_POOL],
    latest_right_badge: NodeId,
    latest_right_text: NodeId,
    latest_right_shown: bool,
    latest_right_bg: Option<Color>,
    hover_right_pill: NodeId,
    hover_right_text: NodeId,
    hover_right_shown: bool,

    x_axis_divider: NodeId,
    left_axis_corner_spacer: NodeId,
    x_axis_row: NodeId,
    x_ticks: [NodeId; X_TICK_POOL],
    x_tick_x: [f32; X_TICK_POOL],
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
    hover_x_shown: bool,

    chart_status_overlay: NodeId,
    last_status_overlay: StatusOverlayKind,

    last_locale: i18n::Locale,
    toolbar_rebuilds: u64,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    _metric: PhantomData<fn() -> M>,
}

impl<M: PerpetualStatisticsMetric> StatsView<M> {
    pub fn mount(body_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let actions = Rc::new(RefCell::new(Vec::with_capacity(16)));
        let ui = &mut ctx.ui;
        let lang = &ctx.host.language;
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let body_root = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let top_toolbar = ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(theme.chrome.pane_toolbar)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
        );

        let toolbar_left = ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mode_seg_slot = ui.mount_box(
            toolbar_left,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let mode_seg = mount_mode_segmented::<M>(ui, mode_seg_slot, lang, 0, true, &actions);

        let tf_options: Vec<SelectOption> = TIMEFRAMES
            .iter()
            .map(|tf| {
                let lbl = SmolStr::new_static(tf.label());
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let q_tf = Rc::clone(&actions);
        let timeframe_select = Select::new(tf_options, Some(0))
            .tone(SelectTone::Ghost)
            .size(ControlSize::Xs)
            .width(px(TIMEFRAME_SELECT_WIDTH_PX))
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::Start)
            .disabled(true)
            .mount_with(ui, toolbar_left, move |idx| {
                q_tf.borrow_mut().push(ViewAction::SelectTimeframe(idx));
            });
        let tf_lbl = TIMEFRAMES[0].label();
        ui.set_a11y(
            timeframe_select.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {tf_lbl}",
                lang.text("widget.perpetual_statistics.interval")
            ),
            Some(SmolStr::new_static(tf_lbl)),
        );

        let toolbar_right = ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );

        let price_label = lang.text("widget.perpetual_statistics.toggle_price_overlay");
        let q_price = Rc::clone(&actions);
        let price_btn = IconButton::new(IconName::ChartLine, price_label.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .tooltip(price_label)
            .disabled(true)
            .mount_with(ui, toolbar_right, move || {
                q_price.borrow_mut().push(ViewAction::TogglePriceOverlay);
            });

        let countdown_box = ui.mount_box(
            toolbar_right,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            countdown_box,
            accesskit::Role::Status,
            lang.text("widget.perpetual_statistics.countdown"),
            None,
        );
        let cd_style = compact_numeric_style(&theme, p.text_muted, TextAlign::Center);
        let countdown_text = ui.mount_text_styled(
            countdown_box,
            "",
            cd_style,
            LayoutStyle::default().width(px(COUNTDOWN_WIDTH_PX)),
        );
        ui.window.set_pointer_transparent(countdown_text, true);

        let refresh_label = lang.text("widget.perpetual_statistics.refresh_now");
        let q_refresh = Rc::clone(&actions);
        let refresh_btn = IconButton::new(IconName::Refresh, refresh_label.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .tooltip(refresh_label)
            .disabled(true)
            .mount_with(ui, toolbar_right, move || {
                q_refresh.borrow_mut().push(ViewAction::RefreshNow);
            });

        let top_divider = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let chart_region = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_row = ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_col = ui.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let left_y_tick_style = compact_numeric_style(&theme, p.text_secondary, TextAlign::End);
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                left_axis_col,
                "",
                left_y_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ui.window.set_pointer_transparent(n, true);
            n
        });

        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(theme.radius.base);
        let hover_left_pill = ui.mount_box(
            left_axis_col,
            LayoutStyle::default().display_none(),
            pill_vis.clone(),
        );
        ui.window.set_pointer_transparent(hover_left_pill, true);
        ui.set_local_layer(hover_left_pill, LocalLayer::Overlay);
        ui.window
            .set_motion_scalar(hover_left_pill, PropertyKind::Opacity, 0.0);
        let hover_left_text = ui.mount_text_styled(
            hover_left_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::End),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(hover_left_text, true);

        let left_axis_divider = ui.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.divider),
        );

        let plot_canvas_box = ui.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_cursor(plot_canvas_box, Cursor::Crosshair);
        ui.set_a11y(
            plot_canvas_box,
            accesskit::Role::Canvas,
            lang.text("widget.perpetual_statistics.chart"),
            None,
        );

        let base_chart_node = ui.mount_chart(
            plot_canvas_box,
            ChartContent::default(),
            LayoutStyle::default().fill(),
        );
        ui.set_local_layer(base_chart_node, LocalLayer::Base);
        ui.window.set_pointer_transparent(base_chart_node, true);

        let hover_chart_node = ui.mount_chart(
            plot_canvas_box,
            ChartContent::default(),
            LayoutStyle::default().absolute().inset_all(px(0.0)),
        );
        ui.set_local_layer(hover_chart_node, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_chart_node, true);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let crosshair_v = ui.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            ch_vis.clone(),
        );
        ui.set_local_layer(crosshair_v, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(crosshair_v, true);
        ui.window
            .set_motion_scalar(crosshair_v, PropertyKind::Opacity, 0.0);

        let crosshair_h = ui.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1.0)),
            ch_vis,
        );
        ui.set_local_layer(crosshair_h, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(crosshair_h, true);
        ui.window
            .set_motion_scalar(crosshair_h, PropertyKind::Opacity, 0.0);

        let hud_bar = ui.mount_box(
            plot_canvas_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(hud_bar, LocalLayer::Hud);
        ui.window.set_pointer_transparent(hud_bar, true);

        let hud_row = ui.mount_box(
            hud_bar,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .wrap()
                .align_center()
                .gap(px(8.0), px(2.0)),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(hud_row, true);

        let hud_time_text = ui.mount_text_styled(
            hud_row,
            "",
            compact_numeric_style(&theme, p.text_muted, TextAlign::Start),
            LayoutStyle::default().display_none(),
        );
        ui.window.set_pointer_transparent(hud_time_text, true);

        let hud_label_ts = hud_label_style(&theme, p.text_muted);
        let hud_val_ts = compact_numeric_style(&theme, p.text_primary, TextAlign::Start);
        let hud_slots = std::array::from_fn(|_| {
            let container = ui.mount_box(
                hud_row,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ui.window.set_pointer_transparent(container, true);
            let swatch = ui.mount_box(
                container,
                LayoutStyle::default().display_none(),
                VisualStyle::default().with_radius(theme.radius.base),
            );
            ui.window.set_pointer_transparent(swatch, true);
            let label = ui.mount_text_styled(
                container,
                "",
                hud_label_ts.clone(),
                LayoutStyle::default().flex_shrink(0.0),
            );
            ui.window.set_pointer_transparent(label, true);
            let value = ui.mount_text_styled(
                container,
                "",
                hud_val_ts.clone(),
                LayoutStyle::default().flex_shrink(0.0),
            );
            ui.window.set_pointer_transparent(value, true);
            HudSlotDom {
                container,
                swatch,
                label,
                value,
                active: false,
                swatch_color: None,
                value_color: None,
                last_label: SmolStr::new_static(""),
                last_value: SmolStr::new_static(""),
            }
        });

        let jump_latest_wrap = ui.mount_box(
            plot_canvas_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(jump_latest_wrap, LocalLayer::Hud);
        ui.window.set_pointer_transparent(jump_latest_wrap, true);

        let jump_latest_row = ui.mount_box(
            jump_latest_wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(jump_latest_row, true);

        let jump_latest_panel = ui.mount_box(
            jump_latest_row,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            jump_panel_visual(&theme),
        );
        let jump_label = lang.text("widget.perpetual_statistics.jump_to_latest");
        let q_jump = Rc::clone(&actions);
        let jump_latest_btn = Button::new(jump_label.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .trailing_icon(IconName::CaretLineRight)
            .mount_with(ui, jump_latest_panel, move || {
                q_jump.borrow_mut().push(ViewAction::JumpToLatest);
            });
        ui.window
            .set_tooltip(jump_latest_btn.root(), Some(jump_label));

        let right_axis_divider = ui.mount_box(
            plot_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let right_axis_col = ui.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .width(px(RIGHT_AXIS_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let right_y_tick_style = compact_numeric_style(&theme, p.text_secondary, TextAlign::Start);
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                right_axis_col,
                "",
                right_y_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ui.window.set_pointer_transparent(n, true);
            n
        });

        let latest_right_badge = ui.mount_box(
            right_axis_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ui.set_local_layer(latest_right_badge, LocalLayer::Raised);
        ui.window.set_pointer_transparent(latest_right_badge, true);
        let mut badge_ts = compact_numeric_style(&theme, p.on_accent, TextAlign::Start);
        badge_ts.font_weight = 600;
        let latest_right_text = ui.mount_text_styled(
            latest_right_badge,
            "",
            badge_ts,
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(latest_right_text, true);

        let hover_right_pill = ui.mount_box(
            right_axis_col,
            LayoutStyle::default().display_none(),
            pill_vis.clone(),
        );
        ui.set_local_layer(hover_right_pill, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_right_pill, true);
        ui.window
            .set_motion_scalar(hover_right_pill, PropertyKind::Opacity, 0.0);
        let hover_right_text = ui.mount_text_styled(
            hover_right_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::Start),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(hover_right_text, true);

        let x_axis_divider = ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let xaxis_and_corner = ui.mount_box(
            chart_region,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_corner_spacer = ui.mount_box(
            xaxis_and_corner,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let x_axis_row = ui.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_cursor(x_axis_row, Cursor::ResizeEw);

        let x_tick_style = compact_numeric_style(&theme, p.text_muted, TextAlign::Center);
        let x_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                x_axis_row,
                "",
                x_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ui.window.set_pointer_transparent(n, true);
            n
        });

        let hover_x_pill =
            ui.mount_box(x_axis_row, LayoutStyle::default().display_none(), pill_vis);
        ui.set_local_layer(hover_x_pill, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_x_pill, true);
        ui.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);
        let hover_x_text = ui.mount_text_styled(
            hover_x_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::Center),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(hover_x_text, true);

        let _right_axis_corner_spacer = ui.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .width(px(RIGHT_AXIS_WIDTH_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let chart_status_overlay = ui.mount_box(
            chart_region,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(chart_status_overlay, LocalLayer::Hud);

        wire_plot_events(ui, plot_canvas_box, Rc::clone(&actions));
        wire_xaxis_events(ui, x_axis_row, Rc::clone(&actions));

        Self {
            body_root,
            top_toolbar,
            top_divider,
            mode_seg_slot,
            mode_seg,
            timeframe_select,
            price_btn,
            countdown_box,
            countdown_text,
            countdown_visible: false,
            last_countdown_text: SmolStr::new_static(""),
            refresh_btn,
            left_axis_col,
            left_axis_divider,
            left_axis_visible: false,
            left_y_ticks,
            left_y_tick_y: [f32::NAN; LEFT_Y_TICK_POOL],
            hover_left_pill,
            hover_left_text,
            hover_left_shown: false,
            plot_canvas_box,
            base_chart_node,
            hover_chart_node,
            crosshair_v,
            crosshair_h,
            crosshair_shown: false,
            hud_bar,
            hud_bar_visible: false,
            hud_time_text,
            hud_time_visible: false,
            last_hud_time: SmolStr::new_static(""),
            hud_slots,
            jump_latest_wrap,
            jump_latest_panel,
            jump_latest_btn,
            jump_latest_visible: false,
            right_axis_divider,
            right_y_ticks,
            right_y_tick_y: [f32::NAN; RIGHT_Y_TICK_POOL],
            right_y_tick_occluded: [false; RIGHT_Y_TICK_POOL],
            latest_right_badge,
            latest_right_text,
            latest_right_shown: false,
            latest_right_bg: None,
            hover_right_pill,
            hover_right_text,
            hover_right_shown: false,
            x_axis_divider,
            left_axis_corner_spacer,
            x_axis_row,
            x_ticks,
            x_tick_x: [f32::NAN; X_TICK_POOL],
            hover_x_pill,
            hover_x_text,
            hover_x_shown: false,
            chart_status_overlay,
            last_status_overlay: StatusOverlayKind::Hidden,
            last_locale: lang.current(),
            toolbar_rebuilds: 0,
            actions,
            _metric: PhantomData,
        }
    }

    pub const fn top_toolbar_node(&self) -> NodeId {
        self.top_toolbar
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.base_chart_node
    }

    pub const fn hover_chart_node(&self) -> NodeId {
        self.hover_chart_node
    }

    pub const fn jump_latest_node(&self) -> NodeId {
        self.jump_latest_btn.root()
    }

    pub const fn countdown_box_node(&self) -> NodeId {
        self.countdown_box
    }

    pub const fn left_axis_col_node(&self) -> NodeId {
        self.left_axis_col
    }

    pub const fn plot_canvas_box(&self) -> NodeId {
        self.plot_canvas_box
    }

    pub const fn x_axis_row(&self) -> NodeId {
        self.x_axis_row
    }

    pub const fn toolbar_rebuilds(&self) -> u64 {
        self.toolbar_rebuilds
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    pub fn measure_pane_width(&self, window: &Window) -> f32 {
        window
            .node_geometry(self.body_root)
            .map(|g| g.world_rect.size.width.value())
            .filter(|w| *w > 1.0)
            .unwrap_or_else(|| window.viewport().width.value())
    }

    pub fn measure_plot_size(&self, window: &Window) -> Option<LogicalSize> {
        let geom = window.node_geometry(self.plot_canvas_box)?;
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        (w > 10.0 && h > 10.0).then_some(geom.world_rect.size)
    }

    pub fn estimate_plot_size(&self, window: &Window) -> LogicalSize {
        let vp = window.viewport();
        let left = if self.left_axis_visible {
            LEFT_AXIS_WIDTH_PX + 1.0
        } else {
            0.0
        };
        let right = RIGHT_AXIS_WIDTH_PX + 1.0;
        let w = (vp.width.value() - left - right).max(120.0);
        let h = (vp.height.value() - 32.0 - 33.0 - X_AXIS_HEIGHT_PX - 1.0).max(96.0);
        LogicalSize::new(px(w), px(h))
    }

    pub fn to_canvas_local(&self, window: &Window, screen: LogicalPoint) -> Option<(f32, f32)> {
        let geom = window.node_geometry(self.plot_canvas_box)?;
        let rect = geom.world_rect;
        if rect.size.width.value() <= 10.0 || rect.size.height.value() <= 10.0 {
            return None;
        }
        Some((
            screen.x.value() - rect.origin.x.value(),
            screen.y.value() - rect.origin.y.value(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        has_selection: bool,
        mode_idx: usize,
        mode_disabled: bool,
        timeframe: StatisticsTimeFrame,
        show_price_overlay: bool,
        refresh_in_flight: bool,
        countdown_secs: Option<u64>,
    ) {
        self.mode_seg.set_disabled(window, mode_disabled, theme);
        self.mode_seg.set_selected(window, mode_idx, theme);

        let tf_idx = TIMEFRAMES
            .iter()
            .position(|&tf| tf == timeframe)
            .unwrap_or(0);
        self.timeframe_select
            .set_disabled(window, !has_selection, theme);
        self.timeframe_select
            .set_selected(window, Some(tf_idx), theme);
        let tf_lbl = timeframe.label();
        window.set_a11y_label(
            self.timeframe_select.root(),
            format_smolstr!(
                "{}: {tf_lbl}",
                lang.text("widget.perpetual_statistics.interval")
            ),
        );
        window.set_a11y_value(
            self.timeframe_select.root(),
            Some(SmolStr::new_static(tf_lbl)),
        );

        self.price_btn.set_disabled(window, !has_selection, theme);
        self.price_btn
            .set_active(window, has_selection && show_price_overlay, theme);

        self.refresh_btn
            .set_disabled(window, !has_selection || refresh_in_flight, theme);
        self.refresh_btn
            .set_loading(window, has_selection && refresh_in_flight, theme);

        self.sync_countdown(window, countdown_secs);
    }

    pub fn sync_countdown(&mut self, window: &mut Window, countdown_secs: Option<u64>) {
        let pane_w = self.measure_pane_width(window);
        let want_visible = pane_w >= COUNTDOWN_HIDE_PANE_WIDTH_PX && countdown_secs.is_some();
        if !want_visible {
            if self.countdown_visible {
                self.countdown_visible = false;
                let _ = window
                    .set_layout_style(self.countdown_box, LayoutStyle::default().display_none());
                window.set_text_paint_only(self.countdown_text, "");
                window.set_a11y_value(self.countdown_box, None);
                self.last_countdown_text = SmolStr::new_static("");
            }
            return;
        }
        if !self.countdown_visible {
            self.countdown_visible = true;
            let _ = window.set_layout_style(
                self.countdown_box,
                LayoutStyle::default()
                    .row()
                    .width(px(COUNTDOWN_WIDTH_PX))
                    .flex_shrink(0.0)
                    .align_center()
                    .justify_center(),
            );
        }
        if let Some(secs) = countdown_secs {
            let next = format_countdown(secs);
            if next != self.last_countdown_text {
                self.last_countdown_text = next.clone();
                window.set_text_paint_only(self.countdown_text, next.clone());
                window.set_a11y_value(self.countdown_box, Some(next));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        has_selection: bool,
        mode_idx: usize,
        mode_disabled: bool,
        timeframe: StatisticsTimeFrame,
        show_price_overlay: bool,
        refresh_in_flight: bool,
        countdown_secs: Option<u64>,
    ) {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let r = theme.radius.base;

        ctx.set_visual_style(self.body_root, VisualStyle::default());
        ctx.set_visual_style(self.top_toolbar, theme.surface_visual(SurfaceRole::FlatRow));
        let div_vis = VisualStyle::default().with_background(p.divider);
        ctx.set_visual_style(self.top_divider, div_vis.clone());
        ctx.set_visual_style(self.left_axis_divider, div_vis.clone());
        ctx.set_visual_style(self.right_axis_divider, div_vis.clone());
        ctx.set_visual_style(self.x_axis_divider, div_vis);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        ctx.set_visual_style(self.crosshair_v, ch_vis.clone());
        ctx.set_visual_style(self.crosshair_h, ch_vis);

        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(r);
        ctx.set_visual_style(self.hover_left_pill, pill_vis.clone());
        ctx.set_visual_style(self.hover_right_pill, pill_vis.clone());
        ctx.set_visual_style(self.hover_x_pill, pill_vis);

        ctx.window
            .set_text_color(self.hover_left_text, p.text_primary);
        ctx.window
            .set_text_color(self.hover_right_text, p.text_primary);
        ctx.window.set_text_color(self.hover_x_text, p.text_primary);
        ctx.window
            .set_text_color(self.latest_right_text, p.on_accent);
        self.latest_right_bg = None;

        for &n in &self.right_y_ticks {
            ctx.window.set_text_color(n, p.text_secondary);
        }
        for &n in &self.x_ticks {
            ctx.window.set_text_color(n, p.text_muted);
        }

        ctx.window.set_text_content_paint_only(
            self.countdown_text,
            TextContent::styled(
                self.last_countdown_text.clone(),
                compact_numeric_style(&theme, p.text_muted, TextAlign::Center),
            ),
        );

        ctx.window.set_text_color(self.hud_time_text, p.text_muted);
        for slot in &mut self.hud_slots {
            slot.swatch_color = None;
            slot.value_color = None;
            ctx.window.set_text_color(slot.label, p.text_muted);
        }

        ctx.set_visual_style(self.jump_latest_panel, jump_panel_visual(&theme));

        if lang.current() != self.last_locale {
            self.last_locale = lang.current();
            self.toolbar_rebuilds = self.toolbar_rebuilds.wrapping_add(1);
            TOOLBAR_REBUILD_COUNTER.fetch_add(1, Ordering::Relaxed);

            ctx.clear_children(self.mode_seg_slot);
            self.mode_seg = mount_mode_segmented::<M>(
                ctx,
                self.mode_seg_slot,
                lang,
                mode_idx,
                mode_disabled,
                &self.actions,
            );

            let price_label = lang.text("widget.perpetual_statistics.toggle_price_overlay");
            ctx.window
                .set_tooltip(self.price_btn.root(), Some(price_label.clone()));
            ctx.window
                .set_a11y_label(self.price_btn.root(), price_label);

            let refresh_label = lang.text("widget.perpetual_statistics.refresh_now");
            ctx.window
                .set_tooltip(self.refresh_btn.root(), Some(refresh_label.clone()));
            ctx.window
                .set_a11y_label(self.refresh_btn.root(), refresh_label);

            let jump_label = lang.text("widget.perpetual_statistics.jump_to_latest");
            self.jump_latest_btn
                .set_label(ctx.window, jump_label.clone());
            ctx.window
                .set_tooltip(self.jump_latest_btn.root(), Some(jump_label));

            ctx.window.set_a11y_label(
                self.countdown_box,
                lang.text("widget.perpetual_statistics.countdown"),
            );
            ctx.window.set_a11y_label(
                self.plot_canvas_box,
                lang.text("widget.perpetual_statistics.chart"),
            );
        } else {
            self.mode_seg
                .set_disabled(ctx.window, !mode_disabled, &theme);
            self.mode_seg
                .set_disabled(ctx.window, mode_disabled, &theme);

            self.price_btn
                .set_tone(ctx.window, ButtonTone::Default, &theme);
            self.price_btn
                .set_tone(ctx.window, ButtonTone::Ghost, &theme);

            self.refresh_btn
                .set_tone(ctx.window, ButtonTone::Default, &theme);
            self.refresh_btn
                .set_tone(ctx.window, ButtonTone::Ghost, &theme);

            self.jump_latest_btn
                .set_tone(ctx.window, ButtonTone::Default, &theme);
            self.jump_latest_btn
                .set_tone(ctx.window, ButtonTone::Ghost, &theme);
        }

        self.sync_toolbar(
            ctx.window,
            &theme,
            lang,
            has_selection,
            mode_idx,
            mode_disabled,
            timeframe,
            show_price_overlay,
            refresh_in_flight,
            countdown_secs,
        );
    }

    pub fn sync_status_overlay(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        kind: &StatusOverlayKind,
        force: bool,
    ) {
        if !force && &self.last_status_overlay == kind {
            return;
        }
        self.last_status_overlay = kind.clone();
        ctx.clear_children(self.chart_status_overlay);

        if matches!(kind, StatusOverlayKind::Hidden) {
            ctx.set_layout_style(
                self.chart_status_overlay,
                LayoutStyle::default().display_none(),
            );
            return;
        }

        let p = ctx.theme.palette;
        ctx.set_layout_style(
            self.chart_status_overlay,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(10.0)),
        );
        ctx.set_visual_style(self.chart_status_overlay, VisualStyle::default());

        let (message, show_retry) = match kind {
            StatusOverlayKind::Hidden => return,
            StatusOverlayKind::Connecting => (lang.text("common.connecting"), false),
            StatusOverlayKind::Loading => (lang.text("common.loading"), false),
            StatusOverlayKind::NoData => (lang.text("common.no_data"), false),
            StatusOverlayKind::Error(err) => (
                err.localized_message(lang).resolve(lang),
                err.is_retryable(),
            ),
        };

        let mut ts = ctx.theme.text_style(TextRole::Body, p.text_secondary);
        ts.align = TextAlign::Center;
        ts.wrap = TextWrap::Word;
        ctx.mount_text_styled(
            self.chart_status_overlay,
            message,
            ts,
            LayoutStyle::default(),
        );

        if show_retry {
            let q_retry = Rc::clone(&self.actions);
            Button::new(lang.text("common.retry"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(ctx, self.chart_status_overlay, move || {
                    q_retry.borrow_mut().push(ViewAction::Retry);
                });
        }
    }

    pub fn clear_chart_surface(&mut self, window: &mut Window) {
        window.set_chart(self.base_chart_node, ChartContent::default());
        window.set_chart(self.hover_chart_node, ChartContent::default());
        self.set_left_axis_visible(window, false);
        self.hide_crosshair_and_pills(window);
        self.hide_hud(window);
        self.set_jump_latest_visible(window, false);
        self.hide_latest_right_badge(window);
        self.hide_all_ticks(window);
    }

    pub fn sync_base_scene(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        scene: &BuiltBaseScene,
        canvas_w: f32,
        canvas_h: f32,
        show_jump_latest: bool,
    ) {
        window.set_chart(self.base_chart_node, scene.content.clone());

        self.set_left_axis_visible(window, scene.left_axis.is_some());
        if let Some(left) = &scene.left_axis {
            self.sync_left_axis_ticks(window, left, canvas_h);
        } else {
            self.hide_left_ticks(window);
            self.hide_hover_left_pill(window);
        }

        let badge_span = self.sync_latest_right_badge(
            window,
            theme,
            scene.latest_right_badge.as_ref(),
            canvas_h,
        );
        self.sync_right_axis_ticks(window, &scene.right_axis, canvas_h, badge_span);
        self.sync_x_ticks(window, &scene.x_ticks, canvas_w);
        self.sync_hud(window, theme, &scene.rest_hud);
        self.set_jump_latest_visible(window, show_jump_latest);
    }

    pub fn sync_hover_frame(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        hover: Option<&HoverFrameData>,
        rest_hud: Option<&HudSnapshot>,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        let Some(frame) = hover else {
            window.set_chart(self.hover_chart_node, ChartContent::default());
            self.hide_crosshair_and_pills(window);
            if let Some(hud) = rest_hud {
                self.sync_hud(window, theme, hud);
            }
            return;
        };

        window.set_chart(self.hover_chart_node, frame.hover_content.clone());
        let dpr = window.scale().value().max(1.0);
        let vx = snap_physical(frame.snapped_x, dpr);
        let cy = snap_physical(frame.crosshair_y, dpr);

        window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
        if !self.crosshair_shown {
            self.crosshair_shown = true;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);
        }

        if let Some((ly, label, _)) = &frame.left_pill
            && self.left_axis_visible
        {
            let hy = snap_clamped_physical(
                *ly - PILL_HEIGHT_PX * 0.5,
                (canvas_h - PILL_HEIGHT_PX).max(0.0),
                dpr,
            );
            if !self.hover_left_shown {
                self.hover_left_shown = true;
                let _ = window.set_layout_style(
                    self.hover_left_pill,
                    hover_y_pill_layout(LEFT_AXIS_WIDTH_PX, true),
                );
            }
            window.set_text(self.hover_left_text, label.clone());
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::TranslateY, hy);
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 1.0);
        } else {
            self.hide_hover_left_pill(window);
        }

        let (ry, rlabel, _) = &frame.right_pill;
        let hy = snap_clamped_physical(
            *ry - PILL_HEIGHT_PX * 0.5,
            (canvas_h - PILL_HEIGHT_PX).max(0.0),
            dpr,
        );
        if !self.hover_right_shown {
            self.hover_right_shown = true;
            let _ = window.set_layout_style(
                self.hover_right_pill,
                hover_y_pill_layout(RIGHT_AXIS_WIDTH_PX, false),
            );
        }
        window.set_text(self.hover_right_text, rlabel.clone());
        window.set_motion_scalar(self.hover_right_pill, PropertyKind::TranslateY, hy);
        window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 1.0);

        let (xx, xlabel) = &frame.x_pill;
        let hx = snap_clamped_physical(
            *xx - HOVER_X_PILL_WIDTH_PX * 0.5,
            (canvas_w - HOVER_X_PILL_WIDTH_PX).max(0.0),
            dpr,
        );
        if !self.hover_x_shown {
            self.hover_x_shown = true;
            let _ = window.set_layout_style(self.hover_x_pill, hover_x_pill_layout());
        }
        window.set_text(self.hover_x_text, xlabel.clone());
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, hx);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);

        self.sync_hud(window, theme, &frame.hud);
    }

    pub fn set_jump_latest_visible(&mut self, window: &mut Window, visible: bool) {
        if self.jump_latest_visible == visible {
            return;
        }
        self.jump_latest_visible = visible;
        let layout = if visible {
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .justify_end()
                .padding(LogicalEdges::all(px(10.0)))
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.jump_latest_wrap, layout);
    }

    fn set_left_axis_visible(&mut self, window: &mut Window, visible: bool) {
        if self.left_axis_visible == visible {
            return;
        }
        self.left_axis_visible = visible;
        if visible {
            let _ = window.set_layout_style(
                self.left_axis_col,
                LayoutStyle::default()
                    .column()
                    .width(px(LEFT_AXIS_WIDTH_PX))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                self.left_axis_divider,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
            let _ = window.set_layout_style(
                self.left_axis_corner_spacer,
                LayoutStyle::default()
                    .width(px(LEFT_AXIS_WIDTH_PX + 1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
        } else {
            let _ =
                window.set_layout_style(self.left_axis_col, LayoutStyle::default().display_none());
            let _ = window.set_layout_style(
                self.left_axis_divider,
                LayoutStyle::default().display_none(),
            );
            let _ = window.set_layout_style(
                self.left_axis_corner_spacer,
                LayoutStyle::default().display_none(),
            );
        }
    }

    fn sync_left_axis_ticks(&mut self, window: &mut Window, axis: &YAxisGeometry, canvas_h: f32) {
        let mut used = 0usize;
        let mut last_bot = f32::NEG_INFINITY;
        for tick in &axis.ticks {
            if used >= LEFT_Y_TICK_POOL {
                break;
            }
            let ty = (tick.y - Y_TICK_HEIGHT_PX * 0.5)
                .clamp(0.0, (canvas_h - Y_TICK_HEIGHT_PX).max(0.0))
                .round();
            if ty < last_bot + 2.0 {
                continue;
            }
            last_bot = ty + Y_TICK_HEIGHT_PX;
            let node = self.left_y_ticks[used];
            window.set_text_color(node, axis.accent_color);
            window.set_text(node, tick.label.clone());
            if self.left_y_tick_y[used] != ty {
                self.left_y_tick_y[used] = ty;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(4.0), px(ty))
                        .width(px(LEFT_AXIS_WIDTH_PX - 8.0)),
                );
            }
            used += 1;
        }
        for i in used..LEFT_Y_TICK_POOL {
            if self.left_y_tick_y[i].is_finite() {
                self.left_y_tick_y[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.left_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text(self.left_y_ticks[i], "");
            }
        }
    }

    fn sync_right_axis_ticks(
        &mut self,
        window: &mut Window,
        axis: &YAxisGeometry,
        canvas_h: f32,
        badge_span: Option<(f32, f32)>,
    ) {
        let mut used = 0usize;
        let mut last_bot = f32::NEG_INFINITY;
        for tick in &axis.ticks {
            if used >= RIGHT_Y_TICK_POOL {
                break;
            }
            let ty = (tick.y - Y_TICK_HEIGHT_PX * 0.5)
                .clamp(0.0, (canvas_h - Y_TICK_HEIGHT_PX).max(0.0))
                .round();
            if ty < last_bot + 2.0 {
                continue;
            }
            last_bot = ty + Y_TICK_HEIGHT_PX;
            let occ = badge_span
                .is_some_and(|(b_top, b_bot)| ty < b_bot && (ty + Y_TICK_HEIGHT_PX) > b_top);
            let node = self.right_y_ticks[used];
            if occ {
                if self.right_y_tick_y[used].is_finite() || !self.right_y_tick_occluded[used] {
                    self.right_y_tick_y[used] = ty;
                    self.right_y_tick_occluded[used] = true;
                    let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                    window.set_text(node, "");
                }
            } else {
                window.set_text(node, tick.label.clone());
                if self.right_y_tick_y[used] != ty || self.right_y_tick_occluded[used] {
                    self.right_y_tick_y[used] = ty;
                    self.right_y_tick_occluded[used] = false;
                    let _ = window.set_layout_style(
                        node,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(6.0), px(ty))
                            .width(px(RIGHT_AXIS_WIDTH_PX - 8.0)),
                    );
                }
            }
            used += 1;
        }
        for i in used..RIGHT_Y_TICK_POOL {
            if self.right_y_tick_y[i].is_finite() || self.right_y_tick_occluded[i] {
                self.right_y_tick_y[i] = f32::NAN;
                self.right_y_tick_occluded[i] = false;
                let _ = window
                    .set_layout_style(self.right_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text(self.right_y_ticks[i], "");
            }
        }
    }

    fn sync_latest_right_badge(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        badge: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
    ) -> Option<(f32, f32)> {
        let Some((y, label, bg)) = badge else {
            self.hide_latest_right_badge(window);
            return None;
        };
        if self.latest_right_bg != Some(*bg) {
            self.latest_right_bg = Some(*bg);
            let _ = window.set_visual_style(
                self.latest_right_badge,
                VisualStyle::default()
                    .with_background(*bg)
                    .with_radius(theme.radius.base),
            );
        }
        if !self.latest_right_shown {
            self.latest_right_shown = true;
            let _ = window.set_layout_style(
                self.latest_right_badge,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(RIGHT_AXIS_WIDTH_PX - 4.0))
                    .height(px(BADGE_HEIGHT_PX))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .align_center(),
            );
        }
        window.set_text(self.latest_right_text, label.clone());
        let dpr = window.scale().value().max(1.0);
        let ty = snap_clamped_physical(
            *y - BADGE_HEIGHT_PX * 0.5,
            (canvas_h - BADGE_HEIGHT_PX).max(0.0),
            dpr,
        );
        window.set_motion_scalar(self.latest_right_badge, PropertyKind::TranslateY, ty);
        Some((ty - 1.0, ty + BADGE_HEIGHT_PX + 1.0))
    }

    fn hide_latest_right_badge(&mut self, window: &mut Window) {
        if self.latest_right_shown {
            self.latest_right_shown = false;
            let _ = window.set_layout_style(
                self.latest_right_badge,
                LayoutStyle::default().display_none(),
            );
            window.set_text(self.latest_right_text, "");
            window.set_motion_scalar(self.latest_right_badge, PropertyKind::TranslateY, 0.0);
        }
    }

    fn sync_x_ticks(
        &mut self,
        window: &mut Window,
        x_ticks: &[crate::metrics::XTick],
        canvas_w: f32,
    ) {
        let mut used = 0usize;
        let mut last_right = f32::NEG_INFINITY;
        for tick in x_ticks {
            if used >= X_TICK_POOL {
                break;
            }
            let tx = (tick.x - X_TICK_WIDTH_PX * 0.5)
                .clamp(0.0, (canvas_w - X_TICK_WIDTH_PX).max(0.0))
                .round();
            if tx < last_right + 4.0 {
                continue;
            }
            last_right = tx + X_TICK_WIDTH_PX;
            let node = self.x_ticks[used];
            window.set_text(node, tick.label.clone());
            if self.x_tick_x[used] != tx {
                self.x_tick_x[used] = tx;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(tx), px(4.0))
                        .width(px(X_TICK_WIDTH_PX)),
                );
            }
            used += 1;
        }
        for i in used..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                let _ =
                    window.set_layout_style(self.x_ticks[i], LayoutStyle::default().display_none());
                window.set_text(self.x_ticks[i], "");
            }
        }
    }

    fn sync_hud(&mut self, window: &mut Window, theme: &Theme, hud: &HudSnapshot) {
        if !self.hud_bar_visible {
            self.hud_bar_visible = true;
            let _ = window.set_layout_style(
                self.hud_bar,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_all(px(0.0))
                    .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                    .overflow_hidden(),
            );
        }

        if hud.has_time {
            if !self.hud_time_visible {
                self.hud_time_visible = true;
                let _ = window
                    .set_layout_style(self.hud_time_text, LayoutStyle::default().flex_shrink(0.0));
            }
            if self.last_hud_time != hud.time_label {
                self.last_hud_time = hud.time_label.clone();
                window.set_text(self.hud_time_text, hud.time_label.clone());
            }
        } else if self.hud_time_visible {
            self.hud_time_visible = false;
            self.last_hud_time = SmolStr::new_static("");
            let _ =
                window.set_layout_style(self.hud_time_text, LayoutStyle::default().display_none());
            window.set_text(self.hud_time_text, "");
        }

        let used = hud.len.min(MAX_HUD_TOKENS);
        for (i, token) in hud.tokens.iter().enumerate().take(used) {
            let slot = &mut self.hud_slots[i];
            if !slot.active {
                slot.active = true;
                let _ = window.set_layout_style(
                    slot.container,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(4.0), px(0.0))
                        .flex_shrink(0.0),
                );
            }
            match token.swatch {
                Some(col) => {
                    if slot.swatch_color != Some(col) {
                        let was_none = slot.swatch_color.is_none();
                        slot.swatch_color = Some(col);
                        if was_none {
                            let _ = window.set_layout_style(
                                slot.swatch,
                                LayoutStyle::default()
                                    .size(px(8.0), px(8.0))
                                    .flex_shrink(0.0),
                            );
                        }
                        let _ = window.set_visual_style(
                            slot.swatch,
                            VisualStyle::default()
                                .with_background(col)
                                .with_radius(theme.radius.base),
                        );
                    }
                }
                None => {
                    if slot.swatch_color.take().is_some() {
                        let _ = window
                            .set_layout_style(slot.swatch, LayoutStyle::default().display_none());
                    }
                }
            }
            if slot.last_label != token.label {
                slot.last_label = token.label.clone();
                window.set_text(slot.label, token.label.clone());
            }
            if slot.last_value != token.value {
                slot.last_value = token.value.clone();
                window.set_text(slot.value, token.value.clone());
            }
            if slot.value_color != Some(token.color) {
                slot.value_color = Some(token.color);
                window.set_text_color(slot.value, token.color);
            }
        }

        for slot in self.hud_slots.iter_mut().skip(used) {
            if slot.active {
                slot.active = false;
                slot.swatch_color = None;
                slot.value_color = None;
                slot.last_label = SmolStr::new_static("");
                slot.last_value = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(slot.container, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.swatch, LayoutStyle::default().display_none());
                window.set_text(slot.label, "");
                window.set_text(slot.value, "");
            }
        }
    }

    fn hide_hud(&mut self, window: &mut Window) {
        if self.hud_bar_visible {
            self.hud_bar_visible = false;
            let _ = window.set_layout_style(self.hud_bar, LayoutStyle::default().display_none());
        }
        if self.hud_time_visible {
            self.hud_time_visible = false;
            self.last_hud_time = SmolStr::new_static("");
            let _ =
                window.set_layout_style(self.hud_time_text, LayoutStyle::default().display_none());
            window.set_text(self.hud_time_text, "");
        }
        for slot in &mut self.hud_slots {
            if slot.active {
                slot.active = false;
                slot.swatch_color = None;
                slot.value_color = None;
                slot.last_label = SmolStr::new_static("");
                slot.last_value = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(slot.container, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.swatch, LayoutStyle::default().display_none());
                window.set_text(slot.label, "");
                window.set_text(slot.value, "");
            }
        }
    }

    fn hide_crosshair_and_pills(&mut self, window: &mut Window) {
        if self.crosshair_shown {
            self.crosshair_shown = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }
        self.hide_hover_left_pill(window);
        if self.hover_right_shown {
            self.hover_right_shown = false;
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 0.0);
            let _ = window
                .set_layout_style(self.hover_right_pill, LayoutStyle::default().display_none());
            window.set_text(self.hover_right_text, "");
        }
        if self.hover_x_shown {
            self.hover_x_shown = false;
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            let _ =
                window.set_layout_style(self.hover_x_pill, LayoutStyle::default().display_none());
            window.set_text(self.hover_x_text, "");
        }
    }

    fn hide_hover_left_pill(&mut self, window: &mut Window) {
        if self.hover_left_shown {
            self.hover_left_shown = false;
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 0.0);
            let _ = window
                .set_layout_style(self.hover_left_pill, LayoutStyle::default().display_none());
            window.set_text(self.hover_left_text, "");
        }
    }

    fn hide_left_ticks(&mut self, window: &mut Window) {
        for i in 0..LEFT_Y_TICK_POOL {
            if self.left_y_tick_y[i].is_finite() {
                self.left_y_tick_y[i] = f32::NAN;
                let _ = window
                    .set_layout_style(self.left_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text(self.left_y_ticks[i], "");
            }
        }
    }

    fn hide_all_ticks(&mut self, window: &mut Window) {
        self.hide_left_ticks(window);
        for i in 0..RIGHT_Y_TICK_POOL {
            if self.right_y_tick_y[i].is_finite() || self.right_y_tick_occluded[i] {
                self.right_y_tick_y[i] = f32::NAN;
                self.right_y_tick_occluded[i] = false;
                let _ = window
                    .set_layout_style(self.right_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text(self.right_y_ticks[i], "");
            }
        }
        for i in 0..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                let _ =
                    window.set_layout_style(self.x_ticks[i], LayoutStyle::default().display_none());
                window.set_text(self.x_ticks[i], "");
            }
        }
    }
}

fn mount_mode_segmented<M: PerpetualStatisticsMetric>(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    selected: usize,
    disabled: bool,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SegmentedControlHandle {
    let keys = M::Mode::option_label_keys();
    let options: Vec<SegmentedOption> = keys
        .iter()
        .map(|&key| SegmentedOption::new(key, lang.text(key)))
        .collect();
    let q_mode = Rc::clone(actions);
    SegmentedControl::new(options, selected)
        .size(ControlSize::Xs)
        .disabled(disabled)
        .a11y_label(lang.text("widget.perpetual_statistics.view_mode"))
        .mount_with(ui, parent, move |idx| {
            q_mode.borrow_mut().push(ViewAction::SelectMode(idx));
        })
}

fn wire_plot_events(
    ui: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::PlotPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::PlotPointerDown(position));
                Propagation::Stop
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } => {
                actions.borrow_mut().push(ViewAction::PlotPointerUp);
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                actions.borrow_mut().push(ViewAction::PlotPointerLeave);
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                let mut q = actions.borrow_mut();
                q.push(ViewAction::PlotPointerUp);
                q.push(ViewAction::PlotPointerLeave);
                Propagation::Continue
            }
            RoutedEvent::Scroll {
                position,
                delta_x,
                delta_y,
                ..
            } if delta_x != 0.0 || delta_y != 0.0 => {
                actions.borrow_mut().push(ViewAction::PlotWheel {
                    position,
                    delta_x,
                    delta_y,
                });
                Propagation::Stop
            }
            _ => Propagation::Continue,
        },
    ));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ui.window
            .on_event(plot_node, phase, move |ev, _| (h.borrow_mut())(ev));
    }
}

fn wire_xaxis_events(
    ui: &mut UiContext<'_>,
    xaxis_node: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                click_count,
                ..
            } => {
                actions.borrow_mut().push(ViewAction::XAxisPointerDown {
                    position,
                    click_count,
                });
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::XAxisPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(ViewAction::XAxisPointerUp);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ui.window
            .on_event(xaxis_node, phase, move |ev, _| (h.borrow_mut())(ev));
    }
}

fn compact_numeric_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn hud_label_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn jump_panel_visual(theme: &Theme) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_floating, p.canvas))
        .with_radius(theme.radius.base)
        .with_shadow(p.shadow_tooltip)
}

fn hover_y_pill_layout(col_w: f32, align_end: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .width(px(col_w - 4.0))
        .height(px(PILL_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .align_center();
    if align_end { base.justify_end() } else { base }
}

fn hover_x_pill_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(2.0))
        .width(px(HOVER_X_PILL_WIDTH_PX))
        .height(px(PILL_HEIGHT_PX))
        .align_center()
        .justify_center()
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
