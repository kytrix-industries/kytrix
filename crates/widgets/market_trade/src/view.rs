use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use data_core::{Decimal, UnixMillis};
use i18n::t;
use market_model::TradeSide;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        overlay::{HoverCard, PersistentHoverCardHandle},
        select::{Select, SelectOption, SelectTone},
    },
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, px, scale_logical_length, snap_hairline_px},
    style::{
        Cursor, GradientKind, GradientStyle, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    text::shaper::{TextAlign, TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    config::{MarketTradeDisplayMode, MarketTradeTabConfig, MinNotionalFilter},
    engine::{
        DisplayRow, ListingDisplayMeta, ListingPrecision, QuantityUnitLabel, ScaleMetrics,
        StreamLane, format_ratio_percent, format_trade_amount, format_trade_price,
        format_trade_time_ms, format_trade_time_sec,
    },
    flash::{FlashCandidate, FlashReconcileFlags, SlotFlashAction, TradeFlashTracker},
};

pub const TOP_TOOLBAR_HEIGHT_PX: f32 = 32.0;
pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const PRESSURE_BAR_HEIGHT_PX: f32 = 28.0;
pub const SPLIT_TIME_BREAKPOINT_PX: f32 = 420.0;
const FIXED_BODY_CHROME_PX: f32 =
    TOP_TOOLBAR_HEIGHT_PX + 1.0 + HEADER_HEIGHT_PX + 1.0 + 1.0 + PRESSURE_BAR_HEIGHT_PX;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const MODE_BUTTON_SIZE_PX: f32 = 24.0;
const WHALE_ACCENT_WIDTH_PX: f32 = 2.0;
const HOVER_CARD_WIDTH_PX: f32 = 236.0;
const PRESSURE_BAR_HEIGHT_INNER_PX: f32 = 6.0;
const PRESSURE_GAP_PX: f32 = 1.5;
const PRESSURE_LABEL_WIDTH_PX: f32 = 44.0;
const PRESSURE_SPRING_STIFFNESS: f64 = 300.0;
const HOVER_ROW_OPACITY: f32 = 0.032;
const HOVER_EDGE_LINE_OPACITY: f32 = 0.45;

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug)]
pub struct SyncLaneParams {
    pub lane: StreamLane,
    pub scroll_offset: usize,
    pub missed_live_count: usize,
    pub cap: usize,
    pub precision: Option<ListingPrecision>,
    pub tz_offset: UtcOffset,
    pub scale: ScaleMetrics,
    pub allow_flash: bool,
    pub force_styles: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum ViewAction {
    SelectDisplayMode(MarketTradeDisplayMode),
    ToggleAggregate,
    SelectMinNotional(usize),
    Scroll(StreamLane, f32),
    JumpToLatest(StreamLane),
    HoverMove(StreamLane, LogicalPoint),
    HoverLeave(StreamLane),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub lane: StreamLane,
    pub index: usize,
    pub visible_slot: usize,
    pub row_key: u64,
}

#[derive(Clone, Copy, Debug)]
struct ModeButtonDom {
    mode: MarketTradeDisplayMode,
    root: NodeId,
    left_bars: [NodeId; 4],
    right_bars: [NodeId; 4],
}

#[derive(Clone, Copy, Debug)]
struct HoverOverlayDom {
    row_veil: NodeId,
    edge_line: NodeId,
    visible: bool,
    last_side: Option<TradeSide>,
}

#[derive(Clone, Debug)]
struct JumpPillDom {
    button: NodeId,
    icon: NodeId,
    label: NodeId,
    visible: bool,
    last_text: SmolStr,
}

struct RowSlotDom {
    volume_bar: NodeId,
    flash_bar: NodeId,
    whale_accent: NodeId,
    row_node: NodeId,
    price_node: NodeId,
    amount_node: NodeId,
    time_node: NodeId,
    active: bool,
    bound_key: Option<u64>,
    last_price: Option<Decimal>,
    last_qty: Option<Decimal>,
    last_side: Option<TradeSide>,
    last_ts: Option<UnixMillis>,
    last_whale: bool,
    last_price_places: Option<u32>,
    last_qty_places: Option<u32>,
    last_tz_secs: i32,
    last_compact_time: bool,
    last_bar_side: Option<TradeSide>,
    last_bar_whale: bool,
    last_flash_side: Option<bool>,
    flash_active: bool,
    whale_visible: bool,
    bar_initialized: bool,
    last_y: f32,
    last_h: f32,
    last_bar_x: f32,
    last_bar_w: f32,
}

struct StreamPool {
    lane: StreamLane,
    split_mode: bool,
    slot: NodeId,
    bars_layer: NodeId,
    hover: HoverOverlayDom,
    rows_layer: NodeId,
    jump_pill: JumpPillDom,
    rows: Vec<RowSlotDom>,
    visible_count: usize,
    last_rect: LogicalRect,
    last_logical_row_h: f32,
    last_eff_row_h: f32,
    show_time: bool,
    shown: bool,
    prev_keys_scratch: Vec<Option<u64>>,
    visible_scratch: Vec<DisplayRow>,
    flash_scratch: Vec<SlotFlashAction>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ToolbarSignature {
    disabled: bool,
    min_notional: MinNotionalFilter,
    locale: i18n::Locale,
}

pub struct MarketTradeView {
    body_root: NodeId,
    top_toolbar: NodeId,
    agg_button: NodeId,
    agg_label: NodeId,
    filter_slot: NodeId,
    toolbar_divider: NodeId,
    single_header_row: NodeId,
    single_header_price: NodeId,
    single_header_amount: NodeId,
    single_header_time: NodeId,
    split_header_row: NodeId,
    split_header_divider: NodeId,
    split_buy_header_price: NodeId,
    split_buy_header_amount: NodeId,
    split_buy_header_time: NodeId,
    split_sell_header_price: NodeId,
    split_sell_header_amount: NodeId,
    split_sell_header_time: NodeId,
    header_divider: NodeId,
    primary: StreamPool,
    split_container: NodeId,
    split_buy: StreamPool,
    split_divider: NodeId,
    split_sell: StreamPool,
    bottom_divider: NodeId,
    pressure_bar: NodeId,
    buy_pct_node: NodeId,
    pressure_track: NodeId,
    pressure_buy_bar: NodeId,
    pressure_sell_bar: NodeId,
    sell_pct_node: NodeId,
    mode_buttons: [ModeButtonDom; 4],
    active_mode: MarketTradeDisplayMode,
    aggregate_active: bool,
    split_show_time: bool,
    last_single_headers: (SmolStr, SmolStr, SmolStr),
    last_split_headers: (SmolStr, SmolStr, SmolStr, SmolStr, SmolStr, SmolStr),
    last_agg_text: SmolStr,
    last_buy_pct_text: SmolStr,
    last_sell_pct_text: SmolStr,
    last_pressure_rect: LogicalRect,
    pressure_initialized: bool,
    pressure_buy_w: f32,
    pressure_sell_x: f32,
    pressure_sell_w: f32,
    last_toolbar_sig: Option<ToolbarSignature>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl MarketTradeView {
    pub fn mount(body_slot: NodeId, ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let divider_color = ui.theme.palette.divider;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(16)));

        let body_root = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            body_root,
            accesskit::Role::Grid,
            lang.text("widget.market_trade.table"),
            None,
        );

        let top_toolbar = ui.mount_surface(
            body_root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(px(TOP_TOOLBAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
        );

        let top_left = ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(3.0), px(0.0)),
            VisualStyle::default(),
        );
        ui.set_a11y(
            top_left,
            accesskit::Role::RadioGroup,
            lang.text("widget.market_trade.mode_unified"),
            None,
        );

        let mode_buttons = [
            mount_mode_button(
                ui,
                top_left,
                MarketTradeDisplayMode::Unified,
                true,
                lang,
                Rc::clone(&actions),
            ),
            mount_mode_button(
                ui,
                top_left,
                MarketTradeDisplayMode::Split,
                false,
                lang,
                Rc::clone(&actions),
            ),
            mount_mode_button(
                ui,
                top_left,
                MarketTradeDisplayMode::BuysOnly,
                false,
                lang,
                Rc::clone(&actions),
            ),
            mount_mode_button(
                ui,
                top_left,
                MarketTradeDisplayMode::SellsOnly,
                false,
                lang,
                Rc::clone(&actions),
            ),
        ];

        let top_right = ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );

        let agg_text = lang.text("widget.market_trade.aggregate_short");
        let agg_tip = lang.text("widget.market_trade.aggregate_tooltip");
        let agg_button = ui.mount_box(
            top_right,
            LayoutStyle::default()
                .row()
                .height(px(MODE_BUTTON_SIZE_PX))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            VisualStyle::default().with_radius(ui.theme.radius.sm),
        );
        ui.set_a11y(
            agg_button,
            accesskit::Role::Switch,
            agg_tip.clone(),
            Some(agg_text.clone()),
        );
        ui.set_a11y_toggled(agg_button, Some(accesskit::Toggled::False));
        ui.set_focusable(agg_button, FocusPolicy::TabStop);
        ui.set_cursor(agg_button, Cursor::Pointer);
        ui.window.set_tooltip(agg_button, Some(agg_tip));
        let act_agg = Rc::clone(&actions);
        wire_click_handler(ui, agg_button, false, move || {
            act_agg.borrow_mut().push(ViewAction::ToggleAggregate);
        });
        let agg_label = ui.mount_text_styled(
            agg_button,
            agg_text.clone(),
            header_text_style(
                &ui.theme,
                ui.theme.palette.text_secondary,
                TextAlign::Center,
            ),
            LayoutStyle::default().flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(agg_label, true);
        ui.set_a11y_hidden(agg_label, true);
        let init_theme = ui.theme.clone();
        apply_agg_button_style(
            ui.window,
            &init_theme,
            agg_button,
            agg_label,
            &agg_text,
            false,
        );

        let filter_slot = ui.mount_box(
            top_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );

        let toolbar_divider = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let muted = ui.theme.palette.text_muted;
        let single_header_row = ui.mount_box(
            body_root,
            single_header_row_layout(true),
            VisualStyle::default(),
        );
        let single_header_price = ui.mount_text_styled(
            single_header_row,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::Start),
            single_price_col_layout(),
        );
        ui.set_a11y(
            single_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("common.price"),
            None,
        );
        let single_header_amount = ui.mount_text_styled(
            single_header_row,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            single_amount_col_layout(),
        );
        ui.set_a11y(
            single_header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let single_header_time = ui.mount_text_styled(
            single_header_row,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            single_time_col_layout(),
        );
        ui.set_a11y(
            single_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let split_header_row = ui.mount_box(
            body_root,
            split_header_row_layout(false),
            VisualStyle::default(),
        );
        let split_buy_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_buy_header_price = ui.mount_text_styled(
            split_buy_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            split_price_col_layout(),
        );
        ui.set_a11y(
            split_buy_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("widget.market_trade.buys_stream"),
            None,
        );
        let split_buy_header_amount = ui.mount_text_styled(
            split_buy_hdr,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_amount_col_layout(),
        );
        ui.set_a11y(
            split_buy_header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let split_buy_header_time = ui.mount_text_styled(
            split_buy_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(false),
        );
        ui.set_a11y(
            split_buy_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let split_header_divider = ui.mount_box(
            split_header_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let split_sell_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_sell_header_price = ui.mount_text_styled(
            split_sell_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::Start),
            split_price_col_layout(),
        );
        ui.set_a11y(
            split_sell_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("widget.market_trade.sells_stream"),
            None,
        );
        let split_sell_header_amount = ui.mount_text_styled(
            split_sell_hdr,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_amount_col_layout(),
        );
        ui.set_a11y(
            split_sell_header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let split_sell_header_time = ui.mount_text_styled(
            split_sell_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(false),
        );
        ui.set_a11y(
            split_sell_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let header_divider = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let body_stage = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let primary = mount_stream_pool(
            ui,
            body_stage,
            StreamLane::Primary,
            false,
            true,
            lang,
            Rc::clone(&actions),
        );

        let split_container = ui.mount_box(
            body_stage,
            split_container_layout(false),
            VisualStyle::default(),
        );
        let split_buy = mount_stream_pool(
            ui,
            split_container,
            StreamLane::SplitBuy,
            true,
            false,
            lang,
            Rc::clone(&actions),
        );
        let split_divider = ui.mount_box(
            split_container,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );
        let split_sell = mount_stream_pool(
            ui,
            split_container,
            StreamLane::SplitSell,
            true,
            false,
            lang,
            Rc::clone(&actions),
        );

        let bottom_divider = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let pressure_bar = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(PRESSURE_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            pressure_bar,
            accesskit::Role::Meter,
            lang.text("widget.market_trade.taker_pressure"),
            Some(SmolStr::new_static("50.0% / 50.0%")),
        );

        let buy_pct_node = ui.mount_text_styled(
            pressure_bar,
            SmolStr::new_static("50.0%"),
            pressure_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            LayoutStyle::default()
                .width(px(PRESSURE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        let pressure_track = ui.mount_box(
            pressure_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(24.0))
                .height(px(PRESSURE_BAR_HEIGHT_INNER_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(ui.theme.palette.divider)
                .with_radius(ui.theme.radius.xs),
        );
        ui.window.set_pointer_transparent(pressure_track, true);
        let pressure_buy_bar =
            mount_pressure_segment(ui, pressure_track, ui.theme.market_color(true));
        let pressure_sell_bar =
            mount_pressure_segment(ui, pressure_track, ui.theme.market_color(false));

        let sell_pct_node = ui.mount_text_styled(
            pressure_bar,
            SmolStr::new_static("50.0%"),
            pressure_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            LayoutStyle::default()
                .width(px(PRESSURE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        let p_lbl = lang.text("common.price");
        let a_lbl = lang.text("common.amount");
        let t_lbl = lang.text("common.time");

        Self {
            body_root,
            top_toolbar,
            agg_button,
            agg_label,
            filter_slot,
            toolbar_divider,
            single_header_row,
            single_header_price,
            single_header_amount,
            single_header_time,
            split_header_row,
            split_header_divider,
            split_buy_header_price,
            split_buy_header_amount,
            split_buy_header_time,
            split_sell_header_price,
            split_sell_header_amount,
            split_sell_header_time,
            header_divider,
            primary,
            split_container,
            split_buy,
            split_divider,
            split_sell,
            bottom_divider,
            pressure_bar,
            buy_pct_node,
            pressure_track,
            pressure_buy_bar,
            pressure_sell_bar,
            sell_pct_node,
            mode_buttons,
            active_mode: MarketTradeDisplayMode::Unified,
            aggregate_active: false,
            split_show_time: false,
            last_single_headers: (p_lbl.clone(), a_lbl.clone(), t_lbl.clone()),
            last_split_headers: (
                p_lbl.clone(),
                a_lbl.clone(),
                t_lbl.clone(),
                p_lbl,
                a_lbl,
                t_lbl,
            ),
            last_agg_text: agg_text,
            last_buy_pct_text: SmolStr::new_static("50.0%"),
            last_sell_pct_text: SmolStr::new_static("50.0%"),
            last_pressure_rect: LogicalRect::ZERO,
            pressure_initialized: false,
            pressure_buy_w: 0.0,
            pressure_sell_x: 0.0,
            pressure_sell_w: 0.0,
            last_toolbar_sig: None,
            actions,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn top_toolbar(&self) -> NodeId {
        self.top_toolbar
    }

    pub const fn agg_button(&self) -> NodeId {
        self.agg_button
    }

    pub const fn pressure_bars(&self) -> (NodeId, NodeId) {
        (self.pressure_buy_bar, self.pressure_sell_bar)
    }

    pub const fn single_header_nodes(&self) -> (NodeId, NodeId, NodeId) {
        (
            self.single_header_price,
            self.single_header_amount,
            self.single_header_time,
        )
    }

    pub const fn split_header_nodes(&self, is_buy: bool) -> (NodeId, NodeId, NodeId) {
        if is_buy {
            (
                self.split_buy_header_price,
                self.split_buy_header_amount,
                self.split_buy_header_time,
            )
        } else {
            (
                self.split_sell_header_price,
                self.split_sell_header_amount,
                self.split_sell_header_time,
            )
        }
    }

    pub const fn split_show_time(&self) -> bool {
        self.split_show_time
    }

    pub fn lane_slot(&self, lane: StreamLane) -> NodeId {
        self.pool(lane).slot
    }

    pub fn lane_jump_pill(&self, lane: StreamLane) -> NodeId {
        self.pool(lane).jump_pill.button
    }

    pub fn lane_row_cells(
        &self,
        lane: StreamLane,
        slot: usize,
    ) -> Option<(NodeId, NodeId, NodeId)> {
        self.pool(lane)
            .rows
            .get(slot)
            .map(|r| (r.price_node, r.amount_node, r.time_node))
    }

    pub fn lane_row_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.row_node)
    }

    pub fn lane_flash_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.flash_bar)
    }

    pub fn lane_volume_bar_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.volume_bar)
    }

    pub fn lane_whale_accent_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        self.pool(lane).rows.get(slot).map(|r| r.whale_accent)
    }

    pub fn mode_button_node(&self, mode: MarketTradeDisplayMode) -> NodeId {
        self.mode_buttons
            .iter()
            .find(|b| b.mode == mode)
            .map(|b| b.root)
            .unwrap_or(self.mode_buttons[0].root)
    }

    fn pool(&self, lane: StreamLane) -> &StreamPool {
        match lane {
            StreamLane::Primary => &self.primary,
            StreamLane::SplitBuy => &self.split_buy,
            StreamLane::SplitSell => &self.split_sell,
        }
    }

    fn pool_mut(&mut self, lane: StreamLane) -> &mut StreamPool {
        match lane {
            StreamLane::Primary => &mut self.primary,
            StreamLane::SplitBuy => &mut self.split_buy,
            StreamLane::SplitSell => &mut self.split_sell,
        }
    }

    pub fn set_display_mode(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        mode: MarketTradeDisplayMode,
    ) {
        let changed = self.active_mode != mode;
        self.active_mode = mode;
        for btn in self.mode_buttons {
            apply_mode_button_style(window, theme, btn, btn.mode == mode);
        }
        if !changed {
            return;
        }
        let is_split = mode.is_split();
        let _ =
            window.set_layout_style(self.single_header_row, single_header_row_layout(!is_split));
        let _ = window.set_layout_style(self.split_header_row, split_header_row_layout(is_split));
        let _ = window.set_layout_style(self.primary.slot, stream_slot_layout(!is_split));
        let _ = window.set_layout_style(self.split_container, split_container_layout(is_split));
        self.primary.shown = !is_split;
        self.split_buy.shown = is_split;
        self.split_sell.shown = is_split;
        if is_split {
            hide_hover_overlay(window, &mut self.primary.hover);
            hide_jump_pill(window, theme, &mut self.primary.jump_pill);
        } else {
            hide_hover_overlay(window, &mut self.split_buy.hover);
            hide_hover_overlay(window, &mut self.split_sell.hover);
            hide_jump_pill(window, theme, &mut self.split_buy.jump_pill);
            hide_jump_pill(window, theme, &mut self.split_sell.jump_pill);
        }
    }

    pub fn sync_split_time_visibility(&mut self, window: &mut Window) -> bool {
        let measured_w = window.node_screen_rect(self.body_root).size.width.value();
        let effective_w = if measured_w > 1.0 {
            measured_w
        } else {
            window.viewport().width.value()
        };
        let next = effective_w >= SPLIT_TIME_BREAKPOINT_PX;
        if next == self.split_show_time {
            return false;
        }
        self.split_show_time = next;
        let col_lay = split_time_col_layout(next);
        let _ = window.set_layout_style(self.split_buy_header_time, col_lay.clone());
        let _ = window.set_layout_style(self.split_sell_header_time, col_lay.clone());
        self.split_buy.show_time = next;
        self.split_sell.show_time = next;
        for slot in &self.split_buy.rows {
            let _ = window.set_layout_style(slot.time_node, col_lay.clone());
        }
        for slot in &self.split_sell.rows {
            let _ = window.set_layout_style(slot.time_node, col_lay.clone());
        }
        true
    }

    pub fn sync_toolbar(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &MarketTradeTabConfig,
        disabled: bool,
        force: bool,
    ) {
        self.set_display_mode(ui.window, &ui.theme, config.display_mode);

        let agg_text = lang.text("widget.market_trade.aggregate_short");
        let agg_tip = lang.text("widget.market_trade.aggregate_tooltip");
        if force
            || self.aggregate_active != config.aggregate_trades
            || self.last_agg_text != agg_text
        {
            self.aggregate_active = config.aggregate_trades;
            self.last_agg_text = agg_text.clone();
            let theme = ui.theme.clone();
            apply_agg_button_style(
                ui.window,
                &theme,
                self.agg_button,
                self.agg_label,
                &agg_text,
                config.aggregate_trades,
            );
            ui.set_a11y(
                self.agg_button,
                accesskit::Role::Switch,
                agg_tip.clone(),
                Some(agg_text),
            );
            ui.window.set_tooltip(self.agg_button, Some(agg_tip));
        }

        let sig = ToolbarSignature {
            disabled,
            min_notional: config.min_notional,
            locale: lang.current(),
        };
        if !force && self.last_toolbar_sig == Some(sig) {
            return;
        }
        self.last_toolbar_sig = Some(sig);
        ui.clear_children(self.filter_slot);

        let all_label = lang.text("widget.market_trade.filter_all");
        let options: Vec<SelectOption> = MinNotionalFilter::ALL
            .iter()
            .map(|&f| {
                let label = match f.compact_threshold_label() {
                    Some(lbl) => SmolStr::new_static(lbl),
                    None => all_label.clone(),
                };
                SelectOption::new(SmolStr::new_static(f.key_str()), label)
            })
            .collect();
        let selected = MinNotionalFilter::ALL
            .iter()
            .position(|&f| f == config.min_notional)
            .or(Some(0));
        let cur_label = selected
            .and_then(|idx| options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| all_label.clone());

        let q_filter = Rc::clone(&self.actions);
        let trigger = Select::new(options, selected)
            .size(ControlSize::Xs)
            .tone(SelectTone::Default)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .disabled(disabled)
            .mount_with(ui, self.filter_slot, move |idx| {
                q_filter
                    .borrow_mut()
                    .push(ViewAction::SelectMinNotional(idx));
            });
        ui.set_a11y(
            trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {cur_label}",
                lang.text("widget.market_trade.filter_notional")
            ),
            Some(cur_label),
        );
    }

    pub fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
        force: bool,
    ) {
        let price_label = price_column_label(meta, lang);
        let amount_label = amount_column_label(meta, lang);
        let time_label = lang.text("common.time");
        let muted = theme.palette.text_muted;

        if force || self.last_single_headers.0 != price_label {
            self.last_single_headers.0 = price_label.clone();
            window.set_text_content_paint_only(
                self.single_header_price,
                TextContent::styled(
                    price_label.clone(),
                    header_text_style(theme, muted, TextAlign::Start),
                ),
            );
            window.set_a11y(
                self.single_header_price,
                accesskit::Role::ColumnHeader,
                price_label.clone(),
                None,
            );
        }
        if force || self.last_single_headers.1 != amount_label {
            self.last_single_headers.1 = amount_label.clone();
            window.set_text_content_paint_only(
                self.single_header_amount,
                TextContent::styled(
                    amount_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.single_header_amount,
                accesskit::Role::ColumnHeader,
                amount_label.clone(),
                None,
            );
        }
        if force || self.last_single_headers.2 != time_label {
            self.last_single_headers.2 = time_label.clone();
            window.set_text_content_paint_only(
                self.single_header_time,
                TextContent::styled(
                    time_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.single_header_time,
                accesskit::Role::ColumnHeader,
                time_label.clone(),
                None,
            );
        }

        let buy_price = format_smolstr!(
            "{} · {}",
            lang.text("widget.market_trade.buy_short"),
            lang.text("common.price")
        );
        let sell_price = format_smolstr!(
            "{} · {}",
            lang.text("widget.market_trade.sell_short"),
            lang.text("common.price")
        );
        let split_amount = lang.text("common.amount");
        let up = theme.market_color(true);
        let down = theme.market_color(false);

        if force || self.last_split_headers.0 != buy_price {
            self.last_split_headers.0 = buy_price.clone();
            window.set_text_content_paint_only(
                self.split_buy_header_price,
                TextContent::styled(buy_price, header_text_style(theme, up, TextAlign::Start)),
            );
        }
        if force || self.last_split_headers.1 != split_amount {
            self.last_split_headers.1 = split_amount.clone();
            window.set_text_content_paint_only(
                self.split_buy_header_amount,
                TextContent::styled(
                    split_amount.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
        }
        if force || self.last_split_headers.2 != time_label {
            self.last_split_headers.2 = time_label.clone();
            window.set_text_content_paint_only(
                self.split_buy_header_time,
                TextContent::styled(
                    time_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
        }
        if force || self.last_split_headers.3 != sell_price {
            self.last_split_headers.3 = sell_price.clone();
            window.set_text_content_paint_only(
                self.split_sell_header_price,
                TextContent::styled(sell_price, header_text_style(theme, down, TextAlign::Start)),
            );
        }
        if force || self.last_split_headers.4 != split_amount {
            self.last_split_headers.4 = split_amount.clone();
            window.set_text_content_paint_only(
                self.split_sell_header_amount,
                TextContent::styled(
                    split_amount,
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
        }
        if force || self.last_split_headers.5 != time_label {
            self.last_split_headers.5 = time_label.clone();
            window.set_text_content_paint_only(
                self.split_sell_header_time,
                TextContent::styled(time_label, header_text_style(theme, muted, TextAlign::End)),
            );
        }
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
    ) {
        let theme = ui.theme.clone();
        let divider_color = theme.palette.divider;
        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            lang.text("widget.market_trade.table"),
            None,
        );
        ui.set_visual_style(self.top_toolbar, theme.surface_visual(SurfaceRole::FlatRow));
        for div in [
            self.toolbar_divider,
            self.split_header_divider,
            self.header_divider,
            self.split_divider,
            self.bottom_divider,
        ] {
            ui.set_visual_style(div, VisualStyle::default().with_background(divider_color));
        }
        ui.set_visual_style(
            self.pressure_track,
            VisualStyle::default()
                .with_background(divider_color)
                .with_radius(theme.radius.xs),
        );
        ui.set_visual_style(
            self.pressure_buy_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.xs),
        );
        ui.set_visual_style(
            self.pressure_sell_bar,
            VisualStyle::default()
                .with_background(theme.market_color(false))
                .with_radius(theme.radius.xs),
        );
        for btn in self.mode_buttons {
            let label = lang.text(btn.mode.label_key());
            ui.set_a11y(btn.root, accesskit::Role::RadioButton, label.clone(), None);
            ui.window.set_tooltip(btn.root, Some(label));
            apply_mode_button_style(ui.window, &theme, btn, btn.mode == self.active_mode);
        }
        let agg_text = lang.text("widget.market_trade.aggregate_short");
        self.last_agg_text = agg_text.clone();
        apply_agg_button_style(
            ui.window,
            &theme,
            self.agg_button,
            self.agg_label,
            &agg_text,
            self.aggregate_active,
        );
        let row_h = logical_row_height(&theme);
        restyle_stream_pool(ui.window, &theme, &mut self.primary, row_h);
        restyle_stream_pool(ui.window, &theme, &mut self.split_buy, row_h);
        restyle_stream_pool(ui.window, &theme, &mut self.split_sell, row_h);
        self.sync_header(ui.window, &theme, lang, meta, true);
        ui.window.set_text_content_paint_only(
            self.buy_pct_node,
            TextContent::styled(
                self.last_buy_pct_text.clone(),
                pressure_text_style(&theme, theme.market_color(true), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.sell_pct_node,
            TextContent::styled(
                self.last_sell_pct_text.clone(),
                pressure_text_style(&theme, theme.market_color(false), TextAlign::End),
            ),
        );
        ui.set_a11y(
            self.pressure_bar,
            accesskit::Role::Meter,
            lang.text("widget.market_trade.taker_pressure"),
            Some(format_smolstr!(
                "{} / {}",
                self.last_buy_pct_text,
                self.last_sell_pct_text
            )),
        );
    }

    pub fn compute_lane_capacity(
        &self,
        window: &Window,
        theme: &Theme,
        lane: StreamLane,
        has_banner: bool,
    ) -> usize {
        let logical_h = logical_row_height(theme);
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let slot_h = window
            .node_screen_rect(self.pool(lane).slot)
            .size
            .height
            .value();
        if slot_h > 1.0 {
            let phys_h = (slot_h * dpr).round();
            return ((phys_h / row_phys_h).floor() as usize).max(1);
        }
        let viewport = window.viewport();
        let banner_pad = if has_banner { BANNER_ALLOWANCE_PX } else { 0.0 };
        let pane_header = theme.chrome.pane_header.value() + 1.0;
        let est_body = (viewport.height.value() - pane_header - FIXED_BODY_CHROME_PX - banner_pad)
            .max(eff_row_h);
        ((est_body / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let logical_h = logical_row_height(theme);
        let eff_row_h = effective_row_height(window, theme);
        let inset = row_inset_logical(window);
        let pressure_rect = window.node_screen_rect(self.pressure_track);
        let active_changed = if self.active_mode.is_split() {
            pool_geometry_changed(window, &self.split_buy, logical_h, eff_row_h, inset)
                || pool_geometry_changed(window, &self.split_sell, logical_h, eff_row_h, inset)
        } else {
            pool_geometry_changed(window, &self.primary, logical_h, eff_row_h, inset)
        };
        active_changed || !rects_close(pressure_rect, self.last_pressure_rect)
    }

    pub fn sync_lane(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        rows: &VecDeque<DisplayRow>,
        params: SyncLaneParams,
        flash: &mut TradeFlashTracker,
        candidates: &[FlashCandidate],
    ) {
        let theme = ui.theme.clone();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let side_filter = match params.lane {
            StreamLane::Primary => self.active_mode.side_filter().map(|s| s == TradeSide::Buy),
            StreamLane::SplitBuy => Some(true),
            StreamLane::SplitSell => Some(false),
        };
        let split_show_time = self.split_show_time;
        let pool = self.pool_mut(params.lane);
        if pool.split_mode {
            pool.show_time = split_show_time;
        }
        let flash_flags = FlashReconcileFlags {
            now_s,
            allow_trigger: params.allow_flash && params.scroll_offset == 0,
            reduce_motion,
            side_filter,
        };
        let ctx = PoolSyncContext {
            theme: &theme,
            lang,
            params,
            flash_flags,
            candidates,
        };
        sync_stream_pool(ui, pool, rows, flash, ctx);
    }

    pub fn sync_pressure_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        buy_ratio: f32,
        sell_ratio: f32,
        snap: bool,
    ) {
        let buy_text = format_ratio_percent(buy_ratio);
        let sell_text = format_ratio_percent(sell_ratio);
        let text_changed =
            self.last_buy_pct_text != buy_text || self.last_sell_pct_text != sell_text;
        if self.last_buy_pct_text != buy_text {
            self.last_buy_pct_text = buy_text.clone();
            window.set_text_content_paint_only(
                self.buy_pct_node,
                TextContent::styled(
                    buy_text.clone(),
                    pressure_text_style(theme, theme.market_color(true), TextAlign::Start),
                ),
            );
        }
        if self.last_sell_pct_text != sell_text {
            self.last_sell_pct_text = sell_text.clone();
            window.set_text_content_paint_only(
                self.sell_pct_node,
                TextContent::styled(
                    sell_text.clone(),
                    pressure_text_style(theme, theme.market_color(false), TextAlign::End),
                ),
            );
        }
        if text_changed {
            window.set_a11y(
                self.pressure_bar,
                accesskit::Role::Meter,
                lang.text("widget.market_trade.taker_pressure"),
                Some(format_smolstr!("{buy_text} / {sell_text}")),
            );
        }

        let track_rect = window.node_screen_rect(self.pressure_track);
        let rect_changed = !rects_close(track_rect, self.last_pressure_rect);
        self.last_pressure_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if tw <= 1.0 || th <= 1.0 {
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::Opacity, 0.0);
            self.pressure_initialized = false;
            return;
        }

        let r = buy_ratio.clamp(0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            PRESSURE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let buy_w = avail * r;
        let sell_w = (avail - buy_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let sell_x = tx + buy_w + gap;

        window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.pressure_initialized {
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectW, buy_w);
            window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectX, sell_x);
            window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectW, sell_w);
            self.pressure_initialized = true;
            self.pressure_buy_w = buy_w;
            self.pressure_sell_x = sell_x;
            self.pressure_sell_w = sell_w;
        } else if (self.pressure_buy_w - buy_w).abs() > 0.2
            || (self.pressure_sell_x - sell_x).abs() > 0.2
            || (self.pressure_sell_w - sell_w).abs() > 0.2
        {
            let curve = pixel_spring(PRESSURE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.pressure_buy_bar),
                PropertyKind::RectW,
                self.pressure_buy_w,
                buy_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.pressure_sell_bar),
                PropertyKind::RectX,
                self.pressure_sell_x,
                sell_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.pressure_sell_bar),
                PropertyKind::RectW,
                self.pressure_sell_w,
                sell_w,
                curve,
                0.0,
            );
            self.pressure_buy_w = buy_w;
            self.pressure_sell_x = sell_x;
            self.pressure_sell_w = sell_w;
        }
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        clear_stream_pool(window, theme, &mut self.primary);
        clear_stream_pool(window, theme, &mut self.split_buy);
        clear_stream_pool(window, theme, &mut self.split_sell);
        self.sync_pressure_bar(window, theme, lang, 0.5, 0.5, true);
    }

    pub fn hit_test_hover(
        &self,
        window: &Window,
        theme: &Theme,
        lane: StreamLane,
        position: LogicalPoint,
        scroll_offset: usize,
        rows: &VecDeque<DisplayRow>,
    ) -> Option<(HoverTarget, LogicalRect)> {
        let pool = self.pool(lane);
        if !pool.shown || pool.visible_count == 0 {
            return None;
        }
        let rect = window.node_screen_rect(pool.slot);
        if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
            return None;
        }
        let px_x = position.x.value();
        let px_y = position.y.value();
        if px_x < rect.origin.x.value()
            || px_x > rect.origin.x.value() + rect.size.width.value()
            || px_y < rect.origin.y.value()
            || px_y > rect.origin.y.value() + rect.size.height.value()
        {
            return None;
        }
        let eff_row_h = effective_row_height(window, theme);
        let slot_f = (px_y - rect.origin.y.value()) / eff_row_h;
        if slot_f < 0.0 {
            return None;
        }
        let mut visible_slot = slot_f.floor() as usize;
        if visible_slot >= pool.visible_count {
            return None;
        }
        if let Some(slot) = pool.rows.get(visible_slot) {
            let r = window.node_screen_rect(slot.row_node);
            if r.size.height.value() > 1.0 {
                let top = r.origin.y.value();
                let bot = top + r.size.height.value();
                if px_y >= bot && visible_slot + 1 < pool.visible_count {
                    visible_slot += 1;
                } else if px_y < top && visible_slot > 0 {
                    visible_slot -= 1;
                }
            }
        }
        let index = scroll_offset + visible_slot;
        let row = rows.get(index)?;
        let (y, h) = row_node_vertical_span(
            window,
            pool.rows.get(visible_slot).map(|s| s.row_node),
            rect,
            eff_row_h,
            visible_slot,
        );
        let row_rect = LogicalRect::new(rect.origin.x, px(y), rect.size.width, px(h));
        Some((
            HoverTarget {
                lane,
                index,
                visible_slot,
                row_key: row.key,
            },
            row_rect,
        ))
    }

    pub fn sync_hover_overlays(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: Option<(HoverTarget, TradeSide)>,
    ) {
        let eff_row_h = effective_row_height(window, theme);
        let hairline = row_inset_logical(window);
        sync_lane_hover_overlay(
            window,
            theme,
            &mut self.primary,
            target,
            eff_row_h,
            hairline,
        );
        sync_lane_hover_overlay(
            window,
            theme,
            &mut self.split_buy,
            target,
            eff_row_h,
            hairline,
        );
        sync_lane_hover_overlay(
            window,
            theme,
            &mut self.split_sell,
            target,
            eff_row_h,
            hairline,
        );
    }
}

fn mount_stream_pool(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lane: StreamLane,
    split_mode: bool,
    shown: bool,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> StreamPool {
    let slot = ui.mount_box(
        parent,
        if split_mode {
            split_lane_slot_layout()
        } else {
            stream_slot_layout(shown)
        },
        VisualStyle::default(),
    );
    ui.set_a11y(
        slot,
        accesskit::Role::List,
        match lane {
            StreamLane::Primary => lang.text("widget.market_trade.table"),
            StreamLane::SplitBuy => lang.text("widget.market_trade.buys_stream"),
            StreamLane::SplitSell => lang.text("widget.market_trade.sells_stream"),
        },
        None,
    );

    let act_target = Rc::clone(&actions);
    ui.window
        .on_event(slot, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerMove { position, .. }
            | RoutedEvent::PointerEnter { position, .. } => {
                act_target
                    .borrow_mut()
                    .push(ViewAction::HoverMove(lane, position));
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                act_target.borrow_mut().push(ViewAction::HoverLeave(lane));
                Propagation::Continue
            }
            RoutedEvent::Scroll { delta_y, .. } if delta_y.is_finite() && delta_y != 0.0 => {
                act_target
                    .borrow_mut()
                    .push(ViewAction::Scroll(lane, delta_y));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });
    let act_bubble = Rc::clone(&actions);
    ui.window.on_event(slot, EventPhase::Bubble, move |ev, _| {
        if let RoutedEvent::Scroll { delta_y, .. } = ev.event
            && delta_y.is_finite()
            && delta_y != 0.0
        {
            act_bubble
                .borrow_mut()
                .push(ViewAction::Scroll(lane, delta_y));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    let bars_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(bars_layer, true);
    ui.set_a11y_hidden(bars_layer, true);

    let hover_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(hover_layer, true);
    ui.set_a11y_hidden(hover_layer, true);
    let hover = mount_hover_overlay(ui, hover_layer);

    let rows_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(rows_layer, true);

    let jump_pill = mount_jump_pill(ui, slot, lane, split_mode, lang, actions);

    StreamPool {
        lane,
        split_mode,
        slot,
        bars_layer,
        hover,
        rows_layer,
        jump_pill,
        rows: Vec::with_capacity(32),
        visible_count: 0,
        last_rect: LogicalRect::ZERO,
        last_logical_row_h: logical_row_height(&ui.theme),
        last_eff_row_h: effective_row_height(ui.window, &ui.theme),
        show_time: !split_mode,
        shown,
        prev_keys_scratch: Vec::with_capacity(32),
        visible_scratch: Vec::with_capacity(32),
        flash_scratch: Vec::with_capacity(32),
    }
}

fn mount_jump_pill(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lane: StreamLane,
    split_mode: bool,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> JumpPillDom {
    let wrap = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .column()
            .align_center()
            .padding(LogicalEdges::xy(px(0.0), px(6.0)))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.set_local_layer(wrap, LocalLayer::Hud);
    ui.window.set_pointer_transparent(wrap, true);
    ui.set_a11y_hidden(wrap, true);

    let pill_w = if split_mode { 104.0 } else { 124.0 };
    let button = ui.mount_box(
        wrap,
        LayoutStyle::default()
            .row()
            .width(px(pill_w))
            .height(ControlSize::Xs.height())
            .flex_shrink(0.0)
            .align_center()
            .justify_center()
            .gap(px(4.0), px(0.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .overflow_hidden(),
        jump_pill_visual(&ui.theme, false),
    );
    ui.set_local_layer(button, LocalLayer::Hud);
    ui.set_cursor(button, Cursor::Pointer);
    ui.set_focusable(button, FocusPolicy::TabStop);
    ui.window.set_pointer_transparent(button, true);
    ui.set_a11y(
        button,
        accesskit::Role::Button,
        lang.text("widget.market_trade.jump_latest"),
        None,
    );
    ui.set_a11y_hidden(button, true);
    wire_click_handler(ui, button, false, move || {
        actions.borrow_mut().push(ViewAction::JumpToLatest(lane));
    });

    let icon = Icon::new(IconName::ArrowLineUp)
        .size(IconSize::Xs.px())
        .color(ui.theme.palette.accent)
        .mount(ui, button);
    ui.window.set_pointer_transparent(icon, true);
    ui.set_a11y_hidden(icon, true);

    let label = ui.mount_text_styled(
        button,
        SmolStr::new_static(""),
        header_text_style(&ui.theme, ui.theme.palette.text_primary, TextAlign::Center),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    JumpPillDom {
        button,
        icon,
        label,
        visible: false,
        last_text: SmolStr::new_static(""),
    }
}

fn mount_hover_overlay(ui: &mut UiContext<'_>, parent: NodeId) -> HoverOverlayDom {
    let row_veil = mount_motion_quad(
        ui,
        parent,
        VisualStyle::default().with_background(Color::WHITE.with_opacity(HOVER_ROW_OPACITY)),
    );
    let edge_line = mount_motion_quad(
        ui,
        parent,
        VisualStyle::default().with_background(
            ui.theme
                .market_color(true)
                .with_opacity(HOVER_EDGE_LINE_OPACITY),
        ),
    );
    HoverOverlayDom {
        row_veil,
        edge_line,
        visible: false,
        last_side: None,
    }
}

fn mount_motion_quad(ui: &mut UiContext<'_>, parent: NodeId, vis: VisualStyle) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0)),
        vis,
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    ui.window.set_motion_scalar(node, PropertyKind::RectX, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectY, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectW, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectH, 0.0);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    node
}

fn mount_pressure_segment(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    mount_motion_quad(
        ui,
        parent,
        VisualStyle::default()
            .with_background(color)
            .with_radius(ui.theme.radius.xs),
    )
}

fn ensure_pool_capacity(
    ui: &mut UiContext<'_>,
    theme: &Theme,
    pool: &mut StreamPool,
    required: usize,
    row_h: f32,
) {
    if pool.rows.len() >= required {
        return;
    }
    let default_side = match pool.lane {
        StreamLane::SplitSell => TradeSide::Sell,
        StreamLane::Primary | StreamLane::SplitBuy => TradeSide::Buy,
    };
    let side_col = theme.market_color(default_side == TradeSide::Buy);
    let bar_vis = volume_bar_visual(side_col, false);
    let flash_vis = VisualStyle::default().with_background(side_col);
    let whale_vis = VisualStyle::default().with_background(side_col);
    let price_ts = numeric_text_style(theme, side_col, TextAlign::Start);
    let amount_ts = numeric_text_style(theme, theme.palette.text_primary, TextAlign::End);
    let time_ts = numeric_text_style(theme, theme.palette.text_secondary, TextAlign::End);
    let (price_lay, amount_lay, time_lay) = if pool.split_mode {
        (
            split_price_col_layout(),
            split_amount_col_layout(),
            split_time_col_layout(pool.show_time),
        )
    } else {
        (
            single_price_col_layout(),
            single_amount_col_layout(),
            single_time_col_layout(),
        )
    };
    let row_lay = data_row_layout(row_h, pool.split_mode);

    while pool.rows.len() < required {
        let volume_bar = mount_motion_quad(ui, pool.bars_layer, bar_vis.clone());
        let flash_bar = mount_motion_quad(ui, pool.bars_layer, flash_vis.clone());
        let whale_accent = mount_motion_quad(ui, pool.bars_layer, whale_vis.clone());

        let row_node = ui.mount_box(
            pool.rows_layer,
            row_lay.clone(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.window.set_pointer_transparent(row_node, true);
        ui.set_a11y_hidden(row_node, true);

        let price_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            price_ts.clone(),
            price_lay.clone(),
        );
        ui.window.set_pointer_transparent(price_node, true);
        ui.set_a11y_hidden(price_node, true);

        let amount_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            amount_ts.clone(),
            amount_lay.clone(),
        );
        ui.window.set_pointer_transparent(amount_node, true);
        ui.set_a11y_hidden(amount_node, true);

        let time_node = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            time_ts.clone(),
            time_lay.clone(),
        );
        ui.window.set_pointer_transparent(time_node, true);
        ui.set_a11y_hidden(time_node, true);

        pool.rows.push(RowSlotDom {
            volume_bar,
            flash_bar,
            whale_accent,
            row_node,
            price_node,
            amount_node,
            time_node,
            active: false,
            bound_key: None,
            last_price: None,
            last_qty: None,
            last_side: None,
            last_ts: None,
            last_whale: false,
            last_price_places: None,
            last_qty_places: None,
            last_tz_secs: i32::MIN,
            last_compact_time: pool.split_mode,
            last_bar_side: Some(default_side),
            last_bar_whale: false,
            last_flash_side: Some(default_side == TradeSide::Buy),
            flash_active: false,
            whale_visible: false,
            bar_initialized: false,
            last_y: 0.0,
            last_h: 0.0,
            last_bar_x: 0.0,
            last_bar_w: 0.0,
        });
    }
}

struct PoolSyncContext<'a> {
    theme: &'a Theme,
    lang: &'a LanguageState,
    params: SyncLaneParams,
    flash_flags: FlashReconcileFlags,
    candidates: &'a [FlashCandidate],
}

fn sync_stream_pool(
    ui: &mut UiContext<'_>,
    pool: &mut StreamPool,
    rows: &VecDeque<DisplayRow>,
    flash: &mut TradeFlashTracker,
    ctx: PoolSyncContext<'_>,
) {
    let PoolSyncContext {
        theme,
        lang,
        params,
        flash_flags,
        candidates,
    } = ctx;
    let SyncLaneParams {
        scroll_offset,
        missed_live_count,
        cap,
        precision,
        tz_offset,
        scale,
        force_styles,
        ..
    } = params;
    let logical_h = logical_row_height(theme);
    let eff_row_h = effective_row_height(ui.window, theme);
    let bar_inset = row_inset_logical(ui.window);
    ensure_pool_capacity(ui, theme, pool, cap, logical_h);

    let slot_rect = ui.window.node_screen_rect(pool.slot);
    let logical_h_changed = (logical_h - pool.last_logical_row_h).abs() > 0.05;
    pool.last_rect = slot_rect;
    pool.last_logical_row_h = logical_h;
    pool.last_eff_row_h = eff_row_h;

    if logical_h_changed {
        let lay = data_row_layout(logical_h, pool.split_mode);
        for slot in &pool.rows {
            let _ = ui.window.set_layout_style(slot.row_node, lay.clone());
        }
    }

    let visible_end = (scroll_offset.saturating_add(cap)).min(rows.len());
    pool.visible_scratch.clear();
    if scroll_offset < visible_end {
        for idx in scroll_offset..visible_end {
            if let Some(&row) = rows.get(idx) {
                pool.visible_scratch.push(row);
            }
        }
    }

    pool.prev_keys_scratch.clear();
    for slot in pool.rows.iter().take(pool.visible_scratch.len()) {
        pool.prev_keys_scratch.push(slot.bound_key);
    }

    flash.reconcile_lane(
        pool.lane,
        &pool.visible_scratch,
        &pool.prev_keys_scratch,
        candidates,
        flash_flags,
        &mut pool.flash_scratch,
    );

    let buy_col = theme.market_color(true);
    let sell_col = theme.market_color(false);
    let buy_price_ts = numeric_text_style(theme, buy_col, TextAlign::Start);
    let sell_price_ts = numeric_text_style(theme, sell_col, TextAlign::Start);
    let amount_ts = numeric_text_style(theme, theme.palette.text_primary, TextAlign::End);
    let time_ts = numeric_text_style(theme, theme.palette.text_secondary, TextAlign::End);
    let dim_col = theme.palette.text_dim;

    let price_places = precision.map(|p| p.price_decimals);
    let qty_places = precision.map(|p| p.qty_decimals);
    let tz_secs = tz_offset.whole_seconds();
    let compact_time = pool.split_mode;
    let show_time = pool.show_time;

    let has_rect = slot_rect.size.width.value() > 1.0 && slot_rect.size.height.value() > 1.0;
    let left_edge = slot_rect.origin.x.value();
    let slot_w = slot_rect.size.width.value();
    let right_edge = left_edge + slot_w;

    pool.visible_count = pool.visible_scratch.len();

    for (idx, row) in pool.visible_scratch.iter().enumerate() {
        let slot = &mut pool.rows[idx];
        let is_buy = row.side == TradeSide::Buy;
        let is_whale = scale.is_whale(row.qty_f64);
        let volume_ratio = scale.volume_ratio(row.qty_f64);

        if !slot.active {
            slot.active = true;
            let _ = ui
                .window
                .set_visual_style(slot.row_node, VisualStyle::default());
            ui.window.set_a11y_hidden(slot.row_node, false);
        }

        let price_dirty = force_styles
            || slot.last_price != Some(row.price)
            || slot.last_side != Some(row.side)
            || slot.last_price_places != price_places;
        let amount_dirty = force_styles
            || slot.last_qty != Some(row.quantity)
            || slot.last_qty_places != qty_places;
        let time_dirty = show_time
            && (force_styles
                || slot.last_ts != Some(row.timestamp)
                || slot.last_tz_secs != tz_secs
                || slot.last_compact_time != compact_time);

        if price_dirty {
            let text = format_trade_price(row.price, precision);
            let ts = if is_buy {
                buy_price_ts.clone()
            } else {
                sell_price_ts.clone()
            };
            ui.window
                .set_text_content_paint_only(slot.price_node, TextContent::styled(text, ts));
            slot.last_price = Some(row.price);
            slot.last_price_places = price_places;
        }
        if amount_dirty {
            let text = format_trade_amount(row.quantity, precision);
            let spans = trailing_zero_spans(&text, dim_col);
            ui.window.set_text_content_paint_only(
                slot.amount_node,
                TextContent {
                    text,
                    spans,
                    style_override: Some(amount_ts.clone()),
                    version: 1,
                },
            );
            slot.last_qty = Some(row.quantity);
            slot.last_qty_places = qty_places;
        }
        if time_dirty {
            let text = if compact_time {
                format_trade_time_sec(row.timestamp, tz_offset)
            } else {
                format_trade_time_ms(row.timestamp, tz_offset)
            };
            ui.window.set_text_content_paint_only(
                slot.time_node,
                TextContent::styled(text, time_ts.clone()),
            );
            slot.last_ts = Some(row.timestamp);
            slot.last_tz_secs = tz_secs;
            slot.last_compact_time = compact_time;
        }

        if price_dirty || amount_dirty || slot.bound_key != Some(row.key) {
            ui.window.set_a11y(
                slot.row_node,
                accesskit::Role::Row,
                format_smolstr!("row {}", scroll_offset + idx),
                None,
            );
        }

        slot.bound_key = Some(row.key);
        slot.last_side = Some(row.side);
        slot.last_whale = is_whale;

        if has_rect {
            let (row_y, row_actual_h) =
                row_node_vertical_span(ui.window, Some(slot.row_node), slot_rect, eff_row_h, idx);
            let bar_y = row_y + bar_inset;
            let bar_h = (row_actual_h - bar_inset * 2.0).max(2.0);
            let target_w = if volume_ratio > 0.002 {
                (slot_w * volume_ratio.clamp(0.0, 1.0)).max(2.0)
            } else {
                0.0
            };
            let target_x = right_edge - target_w;
            let side_col = if is_buy { buy_col } else { sell_col };

            if force_styles
                || slot.last_bar_side != Some(row.side)
                || slot.last_bar_whale != is_whale
            {
                let _ = ui
                    .window
                    .set_visual_style(slot.volume_bar, volume_bar_visual(side_col, is_whale));
                let _ = ui.window.set_visual_style(
                    slot.whale_accent,
                    VisualStyle::default().with_background(side_col),
                );
                slot.last_bar_side = Some(row.side);
                slot.last_bar_whale = is_whale;
            }

            let y_changed = (slot.last_y - bar_y).abs() > 0.05 || !slot.bar_initialized;
            let h_changed = (slot.last_h - bar_h).abs() > 0.05 || !slot.bar_initialized;

            if y_changed {
                ui.window
                    .set_motion_scalar(slot.volume_bar, PropertyKind::RectY, bar_y);
                ui.window
                    .set_motion_scalar(slot.flash_bar, PropertyKind::RectY, bar_y);
                ui.window
                    .set_motion_scalar(slot.whale_accent, PropertyKind::RectY, bar_y);
                slot.last_y = bar_y;
            }
            if h_changed {
                ui.window
                    .set_motion_scalar(slot.volume_bar, PropertyKind::RectH, bar_h);
                ui.window
                    .set_motion_scalar(slot.flash_bar, PropertyKind::RectH, bar_h);
                ui.window
                    .set_motion_scalar(slot.whale_accent, PropertyKind::RectH, bar_h);
                slot.last_h = bar_h;
            }

            if !slot.bar_initialized
                || (slot.last_bar_x - target_x).abs() > 0.25
                || (slot.last_bar_w - target_w).abs() > 0.25
            {
                ui.window
                    .set_motion_scalar(slot.volume_bar, PropertyKind::RectX, target_x);
                ui.window
                    .set_motion_scalar(slot.volume_bar, PropertyKind::RectW, target_w);
                ui.window.set_motion_scalar(
                    slot.volume_bar,
                    PropertyKind::Opacity,
                    if target_w > 0.0 { 1.0 } else { 0.0 },
                );
                slot.last_bar_x = target_x;
                slot.last_bar_w = target_w;
            }

            ui.window
                .set_motion_scalar(slot.flash_bar, PropertyKind::RectX, left_edge);
            ui.window
                .set_motion_scalar(slot.flash_bar, PropertyKind::RectW, slot_w);

            if is_whale {
                ui.window
                    .set_motion_scalar(slot.whale_accent, PropertyKind::RectX, left_edge);
                ui.window.set_motion_scalar(
                    slot.whale_accent,
                    PropertyKind::RectW,
                    WHALE_ACCENT_WIDTH_PX,
                );
                if !slot.whale_visible || !slot.bar_initialized {
                    ui.window
                        .set_motion_scalar(slot.whale_accent, PropertyKind::Opacity, 1.0);
                    slot.whale_visible = true;
                }
            } else if slot.whale_visible || !slot.bar_initialized {
                ui.window
                    .set_motion_scalar(slot.whale_accent, PropertyKind::Opacity, 0.0);
                ui.window
                    .set_motion_scalar(slot.whale_accent, PropertyKind::RectW, 0.0);
                slot.whale_visible = false;
            }

            slot.bar_initialized = true;

            let action = pool
                .flash_scratch
                .get(idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            apply_slot_flash(ui.window, theme, slot, action, force_styles);
        } else {
            ui.window
                .set_motion_scalar(slot.volume_bar, PropertyKind::RectW, 0.0);
            ui.window
                .set_motion_scalar(slot.volume_bar, PropertyKind::Opacity, 0.0);
            ui.window
                .set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
            ui.window
                .set_motion_scalar(slot.whale_accent, PropertyKind::Opacity, 0.0);
            slot.bar_initialized = false;
            slot.flash_active = false;
            slot.whale_visible = false;
        }
    }

    for slot in pool.rows.iter_mut().skip(pool.visible_scratch.len()) {
        deactivate_row_slot(ui.window, slot);
    }

    sync_jump_pill(
        ui.window,
        theme,
        lang,
        &mut pool.jump_pill,
        scroll_offset > 0 && !rows.is_empty(),
        missed_live_count,
        force_styles,
    );
}

fn apply_slot_flash(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    action: SlotFlashAction,
    force_styles: bool,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            is_buy,
            peak_opacity,
            duration_s,
        } => {
            if force_styles || slot.last_flash_side != Some(is_buy) {
                let col = theme.market_color(is_buy);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_side = Some(is_buy);
            }
            window.clear_motion_property(slot.flash_bar, PropertyKind::Opacity);
            window.animate_scalar(
                Some(slot.flash_bar),
                PropertyKind::Opacity,
                peak_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
            slot.flash_active = true;
        }
        SlotFlashAction::KeepRunning => {
            slot.flash_active = true;
        }
        SlotFlashAction::TransferRemaining {
            is_buy,
            from_opacity,
            remaining_s,
        } => {
            if force_styles || slot.last_flash_side != Some(is_buy) {
                let col = theme.market_color(is_buy);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_side = Some(is_buy);
            }
            window.clear_motion_property(slot.flash_bar, PropertyKind::Opacity);
            window.animate_scalar(
                Some(slot.flash_bar),
                PropertyKind::Opacity,
                from_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s: remaining_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
            slot.flash_active = true;
        }
        SlotFlashAction::EnsureOff => {
            if slot.flash_active {
                window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
                slot.flash_active = false;
            }
        }
    }
}

fn sync_jump_pill(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    pill: &mut JumpPillDom,
    should_show: bool,
    missed_count: usize,
    force_styles: bool,
) {
    if !should_show {
        hide_jump_pill(window, theme, pill);
        return;
    }
    let text = if missed_count > 0 {
        let display_count = missed_count.min(999);
        t!(
            lang.translate(),
            "widget.market_trade.jump_latest_count",
            count = display_count
        )
    } else {
        lang.text("widget.market_trade.jump_latest")
    };
    if !pill.visible || force_styles {
        pill.visible = true;
        let _ = window.set_visual_style(pill.button, jump_pill_visual(theme, true));
        window.set_pointer_transparent(pill.button, false);
        window.set_a11y_hidden(pill.button, false);
        Icon::new(IconName::ArrowLineUp)
            .size(px(11.0))
            .color(theme.palette.accent)
            .update_node(window, pill.icon, theme.palette.accent);
    }
    if force_styles || pill.last_text != text {
        pill.last_text = text.clone();
        window.set_text_content_paint_only(
            pill.label,
            TextContent::styled(
                text.clone(),
                header_text_style(theme, theme.palette.text_primary, TextAlign::Center),
            ),
        );
        window.set_a11y(pill.button, accesskit::Role::Button, text, None);
    }
}

fn hide_jump_pill(window: &mut Window, theme: &Theme, pill: &mut JumpPillDom) {
    if !pill.visible {
        return;
    }
    pill.visible = false;
    pill.last_text = SmolStr::new_static("");
    let _ = window.set_visual_style(pill.button, jump_pill_visual(theme, false));
    window.set_pointer_transparent(pill.button, true);
    window.set_a11y_hidden(pill.button, true);
    window.set_text_paint_only(pill.label, "");
}

fn deactivate_row_slot(window: &mut Window, slot: &mut RowSlotDom) {
    if !slot.active && !slot.bar_initialized {
        return;
    }
    slot.active = false;
    slot.bound_key = None;
    slot.last_price = None;
    slot.last_qty = None;
    slot.last_side = None;
    slot.last_ts = None;
    slot.last_whale = false;
    slot.bar_initialized = false;
    slot.flash_active = false;
    slot.whale_visible = false;
    slot.last_bar_w = 0.0;
    let _ = window.set_visual_style(slot.row_node, VisualStyle::default().with_opacity(0.0));
    window.set_a11y_hidden(slot.row_node, true);
    window.set_text_paint_only(slot.price_node, "");
    window.set_text_paint_only(slot.amount_node, "");
    window.set_text_paint_only(slot.time_node, "");
    window.set_motion_scalar(slot.volume_bar, PropertyKind::RectW, 0.0);
    window.set_motion_scalar(slot.volume_bar, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(slot.whale_accent, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(slot.whale_accent, PropertyKind::RectW, 0.0);
}

fn clear_stream_pool(window: &mut Window, theme: &Theme, pool: &mut StreamPool) {
    pool.visible_count = 0;
    for slot in &mut pool.rows {
        deactivate_row_slot(window, slot);
    }
    hide_hover_overlay(window, &mut pool.hover);
    hide_jump_pill(window, theme, &mut pool.jump_pill);
}

fn restyle_stream_pool(window: &mut Window, theme: &Theme, pool: &mut StreamPool, row_h: f32) {
    let lay = data_row_layout(row_h, pool.split_mode);
    for slot in &mut pool.rows {
        let _ = window.set_layout_style(slot.row_node, lay.clone());
        slot.last_bar_side = None;
        slot.last_flash_side = None;
    }
    pool.hover.last_side = None;
    if pool.jump_pill.visible {
        let _ = window.set_visual_style(pool.jump_pill.button, jump_pill_visual(theme, true));
        Icon::new(IconName::ArrowLineUp)
            .size(px(11.0))
            .color(theme.palette.accent)
            .update_node(window, pool.jump_pill.icon, theme.palette.accent);
    }
}

fn sync_lane_hover_overlay(
    window: &mut Window,
    theme: &Theme,
    pool: &mut StreamPool,
    target: Option<(HoverTarget, TradeSide)>,
    eff_row_h: f32,
    hairline: f32,
) {
    let Some((t, side)) = target.filter(|(t, _)| t.lane == pool.lane) else {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    };
    if !pool.shown || pool.visible_count == 0 || t.visible_slot >= pool.visible_count {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    }
    let rect = window.node_screen_rect(pool.slot);
    if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
        hide_hover_overlay(window, &mut pool.hover);
        return;
    }

    let (row_y, row_h) = row_node_vertical_span(
        window,
        pool.rows.get(t.visible_slot).map(|s| s.row_node),
        rect,
        eff_row_h,
        t.visible_slot,
    );
    if pool.hover.last_side != Some(side) {
        let col = theme.market_color(side == TradeSide::Buy);
        let _ = window.set_visual_style(
            pool.hover.edge_line,
            VisualStyle::default().with_background(col.with_opacity(HOVER_EDGE_LINE_OPACITY)),
        );
        pool.hover.last_side = Some(side);
    }
    set_motion_rect(
        window,
        pool.hover.row_veil,
        rect.origin.x.value(),
        row_y,
        rect.size.width.value(),
        row_h,
    );
    window.set_motion_scalar(pool.hover.row_veil, PropertyKind::Opacity, 1.0);
    set_motion_rect(
        window,
        pool.hover.edge_line,
        rect.origin.x.value(),
        row_y + row_h - hairline,
        rect.size.width.value(),
        hairline,
    );
    window.set_motion_scalar(pool.hover.edge_line, PropertyKind::Opacity, 1.0);
    pool.hover.visible = true;
}

fn hide_hover_overlay(window: &mut Window, hover: &mut HoverOverlayDom) {
    if !hover.visible {
        return;
    }
    hover.visible = false;
    window.set_motion_scalar(hover.row_veil, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(hover.row_veil, PropertyKind::RectW, 0.0);
    window.set_motion_scalar(hover.edge_line, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(hover.edge_line, PropertyKind::RectW, 0.0);
}

fn set_motion_rect(window: &mut Window, node: NodeId, x: f32, y: f32, w: f32, h: f32) {
    window.set_motion_scalar(node, PropertyKind::RectX, x);
    window.set_motion_scalar(node, PropertyKind::RectY, y);
    window.set_motion_scalar(node, PropertyKind::RectW, w);
    window.set_motion_scalar(node, PropertyKind::RectH, h);
}

fn mount_mode_button(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    mode: MarketTradeDisplayMode,
    active: bool,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> ModeButtonDom {
    let label = lang.text(mode.label_key());
    let root = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .size(px(MODE_BUTTON_SIZE_PX), px(MODE_BUTTON_SIZE_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_center()
            .gap(px(0.0), px(1.5)),
        VisualStyle::default().with_radius(ui.theme.radius.sm),
    );
    ui.set_a11y(root, accesskit::Role::RadioButton, label.clone(), None);
    ui.set_a11y_toggled(
        root,
        Some(if active {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        }),
    );
    ui.set_focusable(root, FocusPolicy::TabStop);
    ui.set_cursor(root, Cursor::Pointer);
    ui.window.set_tooltip(root, Some(label));
    wire_click_handler(ui, root, false, move || {
        actions
            .borrow_mut()
            .push(ViewAction::SelectDisplayMode(mode));
    });

    let mut left_bars = [root; 4];
    let mut right_bars = [root; 4];
    let (lw, rw) = if mode.is_split() {
        (6.0, 6.0)
    } else {
        (5.0, 7.0)
    };
    for idx in 0..4 {
        let row = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(2.0), px(0.0)),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(row, true);
        ui.set_a11y_hidden(row, true);
        let left = ui.mount_box(
            row,
            LayoutStyle::default()
                .size(px(lw), px(2.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_radius(ui.theme.radius.none),
        );
        ui.window.set_pointer_transparent(left, true);
        ui.set_a11y_hidden(left, true);
        let right = ui.mount_box(
            row,
            LayoutStyle::default()
                .size(px(rw), px(2.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_radius(ui.theme.radius.none),
        );
        ui.window.set_pointer_transparent(right, true);
        ui.set_a11y_hidden(right, true);
        left_bars[idx] = left;
        right_bars[idx] = right;
    }

    let dom = ModeButtonDom {
        mode,
        root,
        left_bars,
        right_bars,
    };
    let theme = ui.theme.clone();
    apply_mode_button_style(ui.window, &theme, dom, active);
    let rest_bg = if active {
        theme.palette.control_subtle
    } else {
        Color::TRANSPARENT
    };
    let rest_border = if active {
        Some(theme.palette.accent_border)
    } else {
        Some(Color::TRANSPARENT)
    };
    attach_button_motion(ui, root, rest_bg, rest_border, false);
    dom
}

fn apply_mode_button_style(window: &mut Window, theme: &Theme, dom: ModeButtonDom, active: bool) {
    let p = theme.palette;
    let bg = if active {
        p.control_subtle
    } else {
        Color::TRANSPARENT
    };
    let border = if active {
        p.accent_border
    } else {
        Color::TRANSPARENT
    };
    let _ = window.set_visual_style(
        dom.root,
        VisualStyle::default()
            .with_background(bg)
            .with_border(px(1.0), border)
            .with_radius(theme.radius.sm),
    );
    window.set_a11y_toggled(
        dom.root,
        Some(if active {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        }),
    );

    let up = theme.market_color(true);
    let down = theme.market_color(false);
    let neutral = if active { p.text_secondary } else { p.text_dim };
    let alpha = if active { 1.0 } else { 0.65 };
    for idx in 0..4 {
        let (left_col, right_col) = match dom.mode {
            MarketTradeDisplayMode::Unified => {
                let c = if idx % 2 == 0 { up } else { down };
                (c.with_opacity(alpha), neutral)
            }
            MarketTradeDisplayMode::Split => (up.with_opacity(alpha), down.with_opacity(alpha)),
            MarketTradeDisplayMode::BuysOnly => (up.with_opacity(alpha), neutral),
            MarketTradeDisplayMode::SellsOnly => (down.with_opacity(alpha), neutral),
        };
        let _ = window.set_visual_style(
            dom.left_bars[idx],
            VisualStyle::default()
                .with_background(left_col)
                .with_radius(theme.radius.none),
        );
        let _ = window.set_visual_style(
            dom.right_bars[idx],
            VisualStyle::default()
                .with_background(right_col)
                .with_radius(theme.radius.none),
        );
    }

    let hover_bg = if active {
        blend_over(p.hover_veil, bg)
    } else {
        p.hover_veil
    };
    let press_bg = blend_over(p.active_veil, bg);
    let st = NodeStateStyle::default()
        .with_rest(
            StateStyleTarget::default()
                .with_fill(bg)
                .with_border_color(border)
                .with_scale(1.0),
        )
        .with_hover(
            StateStyleTarget::default()
                .with_fill(hover_bg)
                .with_border_color(border)
                .with_scale(1.0),
        )
        .with_pressed(
            StateStyleTarget::default()
                .with_fill(press_bg)
                .with_border_color(border)
                .with_scale(theme.motion.press_scale),
        )
        .with_focus_ring(theme.focus_ring())
        .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s);
    window.set_state_style(dom.root, st);
}

fn apply_agg_button_style(
    window: &mut Window,
    theme: &Theme,
    button: NodeId,
    label: NodeId,
    text: &SmolStr,
    active: bool,
) {
    let p = theme.palette;
    let bg = if active {
        p.control_subtle
    } else {
        Color::TRANSPARENT
    };
    let border = if active { p.accent_border } else { p.divider };
    let fg = if active { p.accent } else { p.text_secondary };
    let _ = window.set_visual_style(
        button,
        VisualStyle::default()
            .with_background(bg)
            .with_border(px(1.0), border)
            .with_radius(theme.radius.sm),
    );
    window.set_a11y_toggled(
        button,
        Some(if active {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        }),
    );
    window.set_text_content_paint_only(
        label,
        TextContent::styled(
            text.clone(),
            header_text_style(theme, fg, TextAlign::Center),
        ),
    );
    let hover_bg = if active {
        blend_over(p.hover_veil, bg)
    } else {
        p.hover_veil
    };
    let press_bg = blend_over(p.active_veil, bg);
    let st = NodeStateStyle::default()
        .with_rest(
            StateStyleTarget::default()
                .with_fill(bg)
                .with_border_color(border)
                .with_scale(1.0),
        )
        .with_hover(
            StateStyleTarget::default()
                .with_fill(hover_bg)
                .with_border_color(border)
                .with_scale(1.0),
        )
        .with_pressed(
            StateStyleTarget::default()
                .with_fill(press_bg)
                .with_border_color(border)
                .with_scale(theme.motion.press_scale),
        )
        .with_focus_ring(theme.focus_ring())
        .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s);
    window.set_state_style(button, st);
}

fn pool_geometry_changed(
    window: &Window,
    pool: &StreamPool,
    logical_h: f32,
    eff_row_h: f32,
    inset: f32,
) -> bool {
    let rect = window.node_screen_rect(pool.slot);
    !rects_close(rect, pool.last_rect)
        || (logical_h - pool.last_logical_row_h).abs() > 0.05
        || (eff_row_h - pool.last_eff_row_h).abs() > 0.01
        || pool_bar_alignment_stale(window, pool, inset)
}

fn pool_bar_alignment_stale(window: &Window, pool: &StreamPool, inset: f32) -> bool {
    if !pool.shown || pool.visible_count == 0 {
        return false;
    }
    let check = |idx: usize| {
        let Some(slot) = pool.rows.get(idx) else {
            return false;
        };
        if !slot.bar_initialized {
            return false;
        }
        let r = window.node_screen_rect(slot.row_node);
        if r.size.height.value() <= 1.0 {
            return false;
        }
        let expected_y = r.origin.y.value() + inset;
        let expected_h = (r.size.height.value() - inset * 2.0).max(2.0);
        (slot.last_y - expected_y).abs() > 0.05 || (slot.last_h - expected_h).abs() > 0.05
    };
    check(0) || check(pool.visible_count - 1)
}

fn row_node_vertical_span(
    window: &Window,
    row_node: Option<NodeId>,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    slot_idx: usize,
) -> (f32, f32) {
    if let Some(node) = row_node {
        let r = window.node_screen_rect(node);
        if r.size.height.value() > 1.0 {
            return (r.origin.y.value(), r.size.height.value());
        }
    }
    (
        slot_rect.origin.y.value() + slot_idx as f32 * eff_row_h,
        eff_row_h,
    )
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let logical_h = logical_row_height(theme);
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_h, dpr) / dpr
}

fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.compact_row_height.value().max(16.0)
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn volume_bar_visual(side_col: Color, is_whale: bool) -> VisualStyle {
    let (start_alpha, end_alpha) = if is_whale { (0.07, 0.28) } else { (0.03, 0.16) };
    VisualStyle::default().with_gradient(GradientStyle {
        kind: GradientKind::Horizontal,
        start: side_col.with_opacity(start_alpha),
        end: side_col.with_opacity(end_alpha),
    })
}

fn jump_pill_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_floating, p.canvas))
        .with_border(px(1.0), p.accent_border)
        .with_radius(theme.radius.pill)
        .with_shadow(p.shadow_floating)
        .with_opacity(if visible { 1.0 } else { 0.0 })
}

fn single_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_side_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height_percent(1.0)
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn stream_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_height(px(0.0))
        .relative()
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_container_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_height(px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_lane_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height_percent(1.0)
        .min_height(px(0.0))
        .relative()
        .overflow_hidden()
}

fn data_row_layout(row_h: f32, split_mode: bool) -> LayoutStyle {
    let pad_x = if split_mode { 6.0 } else { 8.0 };
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(row_h))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn single_price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn single_amount_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn single_time_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(0.95)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_amount_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_time_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .flex_grow(0.85)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn header_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn numeric_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn pressure_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn trailing_zero_spans(text: &str, dim_color: Color) -> Vec<TextSpan> {
    let Some(dot) = text.find('.') else {
        return Vec::new();
    };
    let frac = &text[dot + 1..];
    let trimmed = frac.trim_end_matches('0').len();
    if trimmed < frac.len() {
        vec![TextSpan {
            start: dot + 1 + trimmed,
            end: text.len(),
            color: Some(dim_color),
            font_weight: None,
            font_slant: None,
            underline: None,
        }]
    } else {
        Vec::new()
    }
}

pub fn price_column_label(meta: Option<&ListingDisplayMeta>, lang: &LanguageState) -> SmolStr {
    match meta.and_then(|m| m.quote_label.as_ref()) {
        Some(unit) => lang
            .translate()
            .format("widget.market_trade.price_with_unit", &[("unit", unit)]),
        None => lang.text("common.price"),
    }
}

pub fn amount_column_label(meta: Option<&ListingDisplayMeta>, lang: &LanguageState) -> SmolStr {
    let unit = meta.and_then(|m| match &m.quantity_unit {
        QuantityUnitLabel::Asset(code) => Some(code.clone()),
        QuantityUnitLabel::Contracts => Some(lang.text("widget.market_trade.contracts")),
        QuantityUnitLabel::OutcomeTokens => Some(lang.text("widget.market_trade.outcome_tokens")),
        QuantityUnitLabel::Unknown => None,
    });
    match unit {
        Some(unit) => lang
            .translate()
            .format("widget.market_trade.amount_with_unit", &[("unit", &unit)]),
        None => lang.text("common.amount"),
    }
}

pub fn notional_column_label(meta: Option<&ListingDisplayMeta>, lang: &LanguageState) -> SmolStr {
    match meta.and_then(|m| m.quote_label.as_ref()) {
        Some(unit) => lang
            .translate()
            .format("widget.market_trade.notional_with_unit", &[("unit", unit)]),
        None => lang.text("widget.market_trade.notional"),
    }
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

#[derive(Clone, Debug)]
pub struct HoverCardLabels {
    pub price: SmolStr,
    pub amount: SmolStr,
    pub notional: SmolStr,
    pub time: SmolStr,
    pub fills: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverCardPayload {
    pub side: TradeSide,
    pub side_text: SmolStr,
    pub is_whale: bool,
    pub whale_badge_text: SmolStr,
    pub price: SmolStr,
    pub amount: SmolStr,
    pub notional: SmolStr,
    pub time: SmolStr,
    pub fills: SmolStr,
}

fn hover_badge_visual(theme: &Theme, side: TradeSide, shown: bool) -> VisualStyle {
    let col = theme.market_color(side == TradeSide::Buy);
    VisualStyle::default()
        .with_background(col.with_opacity(0.18))
        .with_border(px(1.0), col.with_opacity(0.42))
        .with_radius(theme.radius.xs)
        .with_opacity(if shown { 1.0 } else { 0.0 })
}

fn hover_header_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_label_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_value_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn mount_hover_metric_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label_text: SmolStr,
    value_text: SmolStr,
    lbl_ts: &TextStyle,
    val_ts: &TextStyle,
) -> (NodeId, NodeId) {
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(18.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(ui.theme.spacing.sm, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(row, true);
    ui.set_a11y_hidden(row, true);

    let label = ui.mount_text_styled(
        row,
        label_text,
        lbl_ts.clone(),
        LayoutStyle::default()
            .width(px(88.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    let value = ui.mount_text_styled(
        row,
        value_text,
        val_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(value, true);
    ui.set_a11y_hidden(value, true);

    (label, value)
}

pub struct MarketTradeHoverCard {
    handle: PersistentHoverCardHandle,
    side_node: NodeId,
    whale_badge_box: NodeId,
    whale_badge_text: NodeId,
    label_nodes: [NodeId; 5],
    value_nodes: [NodeId; 5],
    last_side: Option<TradeSide>,
    last_side_text: SmolStr,
    last_whale: bool,
    last_whale_text: SmolStr,
    last_labels: [SmolStr; 5],
    applied_labels: [SmolStr; 5],
    last_values: [SmolStr; 5],
}

impl MarketTradeHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let theme = ui.theme.clone();
        let sp = theme.spacing;
        let side_col = theme.market_color(true);
        let lbl_ts = hover_label_style(&theme);
        let prim_ts = hover_value_style(&theme, theme.palette.text_primary);
        let sec_ts = hover_value_style(&theme, theme.palette.text_secondary);
        let price_ts = hover_value_style(&theme, side_col);

        let mut side_node_out = None;
        let mut badge_box_out = None;
        let mut badge_txt_out = None;
        let mut label_nodes_out = None;
        let mut value_nodes_out = None;

        let handle = HoverCard::new()
            .side(PopupSide::Left)
            .align(PopupAlign::Center)
            .offset(8.0)
            .margin(6.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::xy(sp.md, sp.xs))
            .mount_persistent(ui, |c, root| {
                let head = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(20.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(head, true);
                c.set_a11y_hidden(head, true);

                let side_node = c.mount_text_styled(
                    head,
                    SmolStr::new_static(""),
                    hover_header_style(&theme, side_col),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(side_node, true);
                c.set_a11y_hidden(side_node, true);

                let whale_badge_box = c.mount_box(
                    head,
                    LayoutStyle::default()
                        .row()
                        .width(px(48.0))
                        .height(px(16.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_center()
                        .overflow_hidden(),
                    hover_badge_visual(&theme, TradeSide::Buy, false),
                );
                c.window.set_pointer_transparent(whale_badge_box, true);
                c.set_a11y_hidden(whale_badge_box, true);

                let whale_badge_text = c.mount_text_styled(
                    whale_badge_box,
                    SmolStr::new_static(""),
                    hover_badge_text_style(&theme, side_col),
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(whale_badge_text, true);
                c.set_a11y_hidden(whale_badge_text, true);

                let empty = SmolStr::new_static("");
                let (l0, v0) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &price_ts,
                );
                let (l1, v1) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l2, v2) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l3, v3) =
                    mount_hover_metric_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l4, v4) =
                    mount_hover_metric_row(c, root, empty.clone(), empty, &lbl_ts, &sec_ts);

                side_node_out = Some(side_node);
                badge_box_out = Some(whale_badge_box);
                badge_txt_out = Some(whale_badge_text);
                label_nodes_out = Some([l0, l1, l2, l3, l4]);
                value_nodes_out = Some([v0, v1, v2, v3, v4]);
            });

        Self {
            handle,
            side_node: side_node_out.expect("side node"),
            whale_badge_box: badge_box_out.expect("whale badge box"),
            whale_badge_text: badge_txt_out.expect("whale badge text"),
            label_nodes: label_nodes_out.expect("label nodes"),
            value_nodes: value_nodes_out.expect("value nodes"),
            last_side: None,
            last_side_text: SmolStr::new_static(""),
            last_whale: false,
            last_whale_text: SmolStr::new_static(""),
            last_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            applied_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            last_values: std::array::from_fn(|_| SmolStr::new_static("")),
        }
    }

    pub const fn root(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.handle.root())
        } else {
            None
        }
    }

    pub fn update_labels(&mut self, window: &mut Window, theme: &Theme, labels: HoverCardLabels) {
        let next = [
            labels.price,
            labels.amount,
            labels.notional,
            labels.time,
            labels.fills,
        ];
        let lbl_ts = hover_label_style(theme);
        let visible = self.handle.is_visible() && window.is_alive(self.handle.root());
        for (idx, text) in next.into_iter().enumerate() {
            if self.last_labels[idx] != text {
                self.last_labels[idx] = text.clone();
            }
            if visible && self.applied_labels[idx] != text {
                self.applied_labels[idx] = text.clone();
                window.set_text_content_paint_only(
                    self.label_nodes[idx],
                    TextContent::styled(text, lbl_ts.clone()),
                );
            }
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        self.handle.apply_theme(window, theme);
        let side = self.last_side.unwrap_or(TradeSide::Buy);
        let side_col = theme.market_color(side == TradeSide::Buy);
        let _ = window.set_visual_style(
            self.whale_badge_box,
            hover_badge_visual(theme, side, self.last_whale),
        );
        window.set_text_content_paint_only(
            self.side_node,
            TextContent::styled(
                self.last_side_text.clone(),
                hover_header_style(theme, side_col),
            ),
        );
        window.set_text_content_paint_only(
            self.whale_badge_text,
            TextContent::styled(
                self.last_whale_text.clone(),
                hover_badge_text_style(theme, side_col),
            ),
        );
        let lbl_ts = hover_label_style(theme);
        for (idx, node) in self.label_nodes.into_iter().enumerate() {
            if self.handle.is_visible() {
                self.applied_labels[idx] = self.last_labels[idx].clone();
                window.set_text_content_paint_only(
                    node,
                    TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
                );
            } else {
                self.applied_labels[idx] = SmolStr::new_static("");
                window.set_text_paint_only(node, "");
            }
        }
        let prim_ts = hover_value_style(theme, theme.palette.text_primary);
        let sec_ts = hover_value_style(theme, theme.palette.text_secondary);
        let price_ts = hover_value_style(theme, side_col);
        window.set_text_content_paint_only(
            self.value_nodes[0],
            TextContent::styled(self.last_values[0].clone(), price_ts),
        );
        window.set_text_content_paint_only(
            self.value_nodes[1],
            TextContent::styled(self.last_values[1].clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.value_nodes[2],
            TextContent::styled(self.last_values[2].clone(), prim_ts),
        );
        window.set_text_content_paint_only(
            self.value_nodes[3],
            TextContent::styled(self.last_values[3].clone(), sec_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.value_nodes[4],
            TextContent::styled(self.last_values[4].clone(), sec_ts),
        );
    }

    pub fn show(&mut self, ui: &mut UiContext<'_>, anchor: NodeId, payload: HoverCardPayload) {
        let theme = ui.theme.clone();
        let lbl_ts = hover_label_style(&theme);
        for (idx, node) in self.label_nodes.into_iter().enumerate() {
            if self.applied_labels[idx] != self.last_labels[idx] {
                self.applied_labels[idx] = self.last_labels[idx].clone();
                ui.window.set_text_content_paint_only(
                    node,
                    TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
                );
            }
        }
        let badge_text = if payload.is_whale {
            payload.whale_badge_text
        } else {
            SmolStr::new_static("")
        };

        let side_changed = self.last_side != Some(payload.side);
        let side_col = theme.market_color(payload.side == TradeSide::Buy);
        if side_changed || self.last_side_text != payload.side_text {
            self.last_side = Some(payload.side);
            self.last_side_text = payload.side_text.clone();
            ui.window.set_text_content_paint_only(
                self.side_node,
                TextContent::styled(payload.side_text, hover_header_style(&theme, side_col)),
            );
        }
        if side_changed || self.last_whale != payload.is_whale {
            self.last_whale = payload.is_whale;
            let _ = ui.window.set_visual_style(
                self.whale_badge_box,
                hover_badge_visual(&theme, payload.side, payload.is_whale),
            );
        }
        if side_changed || self.last_whale_text != badge_text {
            self.last_whale_text = badge_text.clone();
            ui.window.set_text_content_paint_only(
                self.whale_badge_text,
                TextContent::styled(badge_text, hover_badge_text_style(&theme, side_col)),
            );
        }
        let vals = [
            (payload.price, side_col),
            (payload.amount, theme.palette.text_primary),
            (payload.notional, theme.palette.text_primary),
            (payload.time, theme.palette.text_secondary),
            (payload.fills, theme.palette.text_secondary),
        ];
        for (idx, (text, col)) in vals.into_iter().enumerate() {
            if (idx == 0 && side_changed) || self.last_values[idx] != text {
                self.last_values[idx] = text.clone();
                ui.window.set_text_content_paint_only(
                    self.value_nodes[idx],
                    TextContent::styled(text, hover_value_style(&theme, col)),
                );
            }
        }

        self.handle.show_anchored(ui.window, anchor, &theme);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
    }
}
